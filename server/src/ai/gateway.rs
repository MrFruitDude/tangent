//! The one path every model call takes: pick the model and the connection, check spend limits,
//! call the provider, record usage.
//!
//! Agent work runs in sessions. A session snapshots (sealed) the connection and model it started
//! with, so changing or switching connections affects only new sessions (AI-21). Each call is
//! checked against the spend limits first; a refused call leaves the session `blocked` with the
//! reason, and a reply or a manual run continues it once the cap allows (BILL-05).
//!
//! In-process features call [`start`] and [`continue_session`]; `POST /api/ai/run` and the
//! session endpoints expose the same to clients.

use super::catalog::{self, Model};
use super::limits::{self, Blocked};
use super::providers::{self, Config, Message, ToolCall, ToolResult, ToolSpec};
use super::usage;
use crate::Store;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value as Json, json};

/// The model and connection new work uses.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub config: Config,
    pub model: Model,
}

/// The connection serving a family: its enabled connection, else the server default for that
/// family. With the connection's default model, if it names one.
fn connection_for(store: &Store, family: &str) -> anyhow::Result<Option<(Config, Option<String>)>> {
    if let Some((id, default_model)) = store.with_conn(|c| providers::enabled_for(c, family))? {
        return Ok(providers::config(store, &id)?.map(|c| (c, default_model)));
    }
    Ok(providers::server_default().filter(|(c, _)| providers::family(&c.kind) == family))
}

/// Families with a connection, in Auto's order.
pub fn available_families(store: &Store) -> Vec<String> {
    providers::FAMILIES.iter().filter(|f| connection_for(store, f).ok().flatten().is_some()).map(|f| f.to_string()).collect()
}

/// Whether any model can answer here: a connection that is on, or the operator's default.
pub fn ready(c: &rusqlite::Connection) -> rusqlite::Result<bool> {
    for family in providers::FAMILIES {
        if providers::enabled_for(c, family)?.is_some() {
            return Ok(true);
        }
    }
    Ok(providers::server_default().is_some())
}

/// Resolve the workspace's coding model choice (or `choice`) to a model and a connection.
pub fn resolve(store: &Store, choice: Option<&str>) -> Result<Resolved, String> {
    let choice = choice.map(str::to_string).unwrap_or_else(|| store.with_conn(catalog::coding_model));
    let models = store.with_conn(catalog::all).map_err(|e| e.to_string())?;
    if choice == "auto" {
        for family in providers::FAMILIES {
            let Some((config, default_model)) = connection_for(store, family).map_err(|e| e.to_string())? else { continue };
            let in_family: Vec<&Model> = models.iter().filter(|m| m.family == *family && m.enabled).collect();
            // The connection's default, when it is still a switched-on model of this family.
            let model = default_model
                .as_deref()
                .and_then(|d| in_family.iter().copied().find(|m| m.id == d))
                .or_else(|| in_family.iter().copied().find(|m| m.recommended))
                .or_else(|| in_family.first().copied());
            if let Some(model) = model {
                return Ok(Resolved { config, model: model.clone() });
            }
        }
        return Err("No AI provider is connected. An admin can connect one in Settings › AI.".into());
    }
    let model = models.iter().find(|m| m.id == choice).ok_or_else(|| format!("The coding model {choice} is not in the model list."))?;
    if !model.enabled {
        return Err(format!("{} is switched off in Settings › AI.", model.label));
    }
    let (config, _) = connection_for(store, &model.family).map_err(|e| e.to_string())?.ok_or_else(|| format!("No connection serves {}. Connect one in Settings › AI.", model.label))?;
    Ok(Resolved { config, model: model.clone() })
}

/// New agent work.
#[derive(Clone, Debug, Default)]
pub struct Run {
    pub user_id: String,
    pub team_id: Option<String>,
    pub issue_id: Option<String>,
    pub feature: String,
    pub automation_id: Option<String>,
    pub automation_name: Option<String>,
    pub system: Option<String>,
    pub prompt: String,
    /// A specific model instead of the workspace choice.
    pub model: Option<String>,
    /// Tools offered natively, on providers that take them (`providers::native_tools`).
    pub tools: Vec<ToolSpec>,
    /// `low`, `medium` or `high` (`None`: the provider's default), turned into the provider's
    /// own setting on every call of the session (`providers::apply_reasoning`, AUTO-36).
    pub reasoning: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Outcome {
    pub session_id: String,
    pub text: String,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_micros: i64,
    /// Native tool calls the model made (empty when the session has no native tools).
    pub tool_calls: Vec<ToolCall>,
}

impl Outcome {
    pub fn json(&self) -> Json {
        json!({
            "session_id": self.session_id, "status": "active", "text": self.text, "model": self.model,
            "usage": {"input_tokens": self.input_tokens, "output_tokens": self.output_tokens, "cost_micros": self.cost_micros},
        })
    }
}

#[derive(Debug)]
pub enum RunError {
    Invalid(String),
    Unavailable(String),
    NotFound,
    Blocked { session_id: String, blocked: Blocked },
    Provider { session_id: String, message: String },
    Internal(String),
}

impl From<rusqlite::Error> for RunError {
    fn from(e: rusqlite::Error) -> Self {
        RunError::Internal(e.to_string())
    }
}

const MAX_TOKENS: u32 = 4096;

fn valid_feature(f: &str) -> bool {
    !f.is_empty() && f.len() <= 40 && f.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Start a session and make its first call.
pub async fn start(store: &Store, run: Run) -> Result<Outcome, RunError> {
    let id = open_run(store, run)?;
    step(store, &id, &[], None).await
}

/// One CLI request is one metered provider call. The raw Responses output
/// goes only to this editor, never through the public session API.
pub(super) async fn codex_turn(store: &Store, mut run: Run, request: Json) -> Result<Json, RunError> {
    run.prompt = request.to_string();
    let id = open_run(store, run)?;
    let mut response = Json::Null;
    step(store, &id, &[], Some((request, &mut response))).await?;
    Ok(response)
}

fn open_run(store: &Store, run: Run) -> Result<String, RunError> {
    if !valid_feature(&run.feature) {
        return Err(RunError::Invalid("feature must be a short lower-case id such as \"coding\"".into()));
    }
    if run.prompt.trim().is_empty() {
        return Err(RunError::Invalid("prompt is required".into()));
    }
    if run.reasoning.as_deref().is_some_and(|r| !["low", "medium", "high"].contains(&r)) {
        return Err(RunError::Invalid("reasoning must be low, medium or high".into()));
    }
    let resolved = resolve(store, run.model.as_deref()).map_err(RunError::Unavailable)?;
    let id = uuid::Uuid::new_v4().to_string();
    let key = crate::connections::key(store).map_err(|e| RunError::Internal(e.to_string()))?;
    let sealed = crate::connections::seal(&key, &id, serde_json::to_string(&resolved.config).unwrap_or_default().as_bytes()).map_err(|e| RunError::Internal(e.to_string()))?;
    let now = store.now_ms();
    store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute(
            "INSERT INTO ai_sessions (id, user_id, team_id, issue_id, feature, automation_id, automation_name, provider_id, provider_kind, model, config, system, tools, status, created_ms, updated_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'active', ?14, ?14)",
            params![
                id, run.user_id, run.team_id, run.issue_id, run.feature, run.automation_id, run.automation_name,
                resolved.config.source, resolved.config.kind, resolved.model.id, sealed, run.system, tools_json(&run.tools), now
            ],
        )?;
        c.execute("INSERT INTO ai_messages (session_id, role, content, created_ms) VALUES (?1, 'user', ?2, ?3)", params![id, run.prompt, now])?;
        if run.reasoning.is_some() {
            c.execute("UPDATE ai_sessions SET reasoning = ?2 WHERE id = ?1", params![id, run.reasoning])?;
        }
        Ok(())
    })?;
    Ok(id)
}

fn tools_json(tools: &[ToolSpec]) -> Option<String> {
    (!tools.is_empty()).then(|| serde_json::to_string(tools).unwrap_or_default())
}

/// Whether a session started now would get tools natively (the provider kind the workspace's
/// model resolves to takes them).
pub fn native_tools_now(store: &Store, model: Option<&str>) -> bool {
    resolve(store, model).is_ok_and(|r| providers::native_tools(&r.config.kind))
}

/// Whether `session` gets its tools natively.
pub fn session_native_tools(store: &Store, session: &str) -> bool {
    store
        .with_conn(|c| c.query_row("SELECT provider_kind FROM ai_sessions WHERE id = ?1", [session], |r| r.get::<_, String>(0)).optional())
        .ok()
        .flatten()
        .is_some_and(|k| providers::native_tools(&k))
}

/// Replace a session's system prompt and tools (read afresh for every turn of a chat).
pub fn set_prompt(store: &Store, session: &str, system: &str, tools: &[ToolSpec]) -> rusqlite::Result<()> {
    store.with_conn(|c| c.execute("UPDATE ai_sessions SET system = ?2, tools = ?3 WHERE id = ?1", params![session, system, tools_json(tools)])).map(|_| ())
}

/// Keep sensitive tool output in memory only for this turn. Later prompts, retries
/// and the session explorer see the tool IDs and a placeholder, never the raw result.
#[derive(Default)]
pub(crate) struct TurnResults(Vec<(i64, Message)>);

fn tool_message(results: &[ToolResult], native: bool) -> Message {
    if native {
        let text = results.iter().map(|r| format!("[{} {}] {}", if r.is_error { "error from" } else { "result of" }, r.name, r.output)).collect::<Vec<_>>().join("\n");
        Message { role: "user".into(), content: text, blocks: Some(json!({ "tool_results": results })) }
    } else {
        let text = results.iter().map(|r| {
            let tag = if r.is_error { "error" } else { "result" };
            format!("<{tag} name=\"{}\">{}</{tag}>", r.name, r.output)
        }).collect::<Vec<_>>().join("\n");
        Message::text("user", &text)
    }
}

impl TurnResults {
    pub(crate) async fn send(&mut self, store: &Store, session: &str, results: &[ToolResult], native: bool, private: fn(&ToolResult) -> bool) -> Result<Outcome, RunError> {
        let sensitive = results.iter().any(private);
        let saved = if sensitive {
            let mut filtered = results.to_vec();
            for r in &mut filtered {
                if private(r) {
                    r.output = "Private result omitted. Call the tool again if needed.".into();
                }
            }
            tool_message(&filtered, native)
        } else {
            tool_message(results, native)
        };
        let now = store.now_ms();
        let row = store.with_conn(|c| {
            c.query_row(
                "INSERT INTO ai_messages (session_id, role, content, blocks, created_ms) VALUES (?1, 'user', ?2, ?3, ?4) RETURNING id",
                params![session, saved.content, saved.blocks.map(|b| b.to_string()), now],
                |r| r.get::<_, i64>(0),
            )
        })?;
        if sensitive {
            self.0.push((row, tool_message(results, native)));
        }
        step(store, session, &self.0, None).await
    }
}

/// Send the results of the native tool calls the model made in the session's last reply.
pub async fn continue_with_results(store: &Store, session_id: &str, results: &[ToolResult]) -> Result<Outcome, RunError> {
    let exists: bool = store.with_conn(|c| c.query_row("SELECT COUNT(*) > 0 FROM ai_sessions WHERE id = ?1", [session_id], |r| r.get(0)))?;
    if !exists {
        return Err(RunError::NotFound);
    }
    TurnResults::default().send(store, session_id, results, true, |_| false).await
}

/// A reply (`prompt`) or a manual run (no prompt) on an existing session.
pub async fn continue_session(store: &Store, session_id: &str, prompt: Option<&str>) -> Result<Outcome, RunError> {
    let exists: bool = store.with_conn(|c| c.query_row("SELECT COUNT(*) > 0 FROM ai_sessions WHERE id = ?1", [session_id], |r| r.get(0)))?;
    if !exists {
        return Err(RunError::NotFound);
    }
    let now = store.now_ms();
    store.with_conn(|c| -> rusqlite::Result<()> {
        let last: Option<String> = c.query_row("SELECT role FROM ai_messages WHERE session_id = ?1 ORDER BY id DESC LIMIT 1", [session_id], |r| r.get(0)).optional()?;
        let text = match prompt.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => Some(p.to_string()),
            // A manual run with nothing pending asks the model to carry on.
            None if last.as_deref() != Some("user") => Some("Continue.".to_string()),
            None => None,
        };
        if let Some(t) = text {
            c.execute("INSERT INTO ai_messages (session_id, role, content, created_ms) VALUES (?1, 'user', ?2, ?3)", params![session_id, t, now])?;
        }
        Ok(())
    })?;
    step(store, session_id, &[], None).await
}

struct SessionRow {
    user: String,
    team: Option<String>,
    feature: String,
    automation: Option<String>,
    automation_name: Option<String>,
    model: String,
    config: String,
    system: Option<String>,
    tools: Vec<ToolSpec>,
    reasoning: Option<String>,
}

/// Check the limits, call the session's pinned provider and model, and record the usage.
async fn step(store: &Store, id: &str, private: &[(i64, Message)], editor: Option<(Json, &mut Json)>) -> Result<Outcome, RunError> {
    let s = store
        .with_conn(|c| {
            c.query_row("SELECT user_id, team_id, feature, automation_id, automation_name, model, config, system, tools, reasoning FROM ai_sessions WHERE id = ?1", [id], |r| {
                Ok(SessionRow {
                    user: r.get(0)?,
                    team: r.get(1)?,
                    feature: r.get(2)?,
                    automation: r.get(3)?,
                    automation_name: r.get(4)?,
                    model: r.get(5)?,
                    config: r.get(6)?,
                    system: r.get(7)?,
                    tools: r.get::<_, Option<String>>(8)?.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default(),
                    reasoning: r.get(9)?,
                })
            })
            .optional()
        })?
        .ok_or(RunError::NotFound)?;
    let key = crate::connections::key(store).map_err(|e| RunError::Internal(e.to_string()))?;
    let config: Config = crate::connections::open_sealed(&key, id, &s.config)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(|| RunError::Internal("the session's provider settings do not decrypt with this server's key".into()))?;
    let messages: Vec<Message> = store.with_conn(|c| {
        c.prepare("SELECT role, content, blocks, id FROM ai_messages WHERE session_id = ?1 ORDER BY id")?
            .query_map([id], |r| {
                let row: i64 = r.get(3)?;
                if let Some((_, msg)) = private.iter().find(|(key, _)| *key == row) {
                    return Ok(msg.clone());
                }
                Ok(Message { role: r.get(0)?, content: r.get(1)?, blocks: r.get::<_, Option<String>>(2)?.and_then(|b| serde_json::from_str(&b).ok()) })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
    })?;
    let model = store.with_conn(|c| catalog::get(c, &s.model))?;
    // The most this call can cost: its prompt (about four characters a token) and a full answer.
    let chars: usize = messages.iter().map(|m| m.content.len() + m.blocks.as_ref().map_or(0, |b| b.to_string().len())).sum::<usize>()
        + s.system.as_deref().map_or(0, str::len)
        + s.tools.iter().map(|t| t.description.len() + t.input_schema.to_string().len()).sum::<usize>();
    let estimate = model.as_ref().map(|m| m.cost_micros((chars / 4 + 1) as i64, MAX_TOKENS as i64)).unwrap_or(0).max(1);
    let now = store.now_ms();
    let record = |cost: i64, input: i64, output: i64| usage::Record {
        session_id: Some(id),
        user_id: &s.user,
        team_id: s.team.as_deref(),
        feature: &s.feature,
        automation_id: s.automation.as_deref(),
        automation_name: s.automation_name.as_deref(),
        provider_kind: &config.kind,
        model: &s.model,
        input_tokens: input,
        output_tokens: output,
        cost_micros: cost,
    };
    // Check the limits and reserve the estimate in one transaction (under the connection lock),
    // so calls running at the same time see each other and can't all pass a cap.
    let verdict = store.with_conn(|c| -> rusqlite::Result<Result<String, Blocked>> {
        let tx = c.unchecked_transaction()?;
        if let Err(blocked) = limits::check(&tx, now, &s.user, s.automation.as_deref())? {
            tx.execute("UPDATE ai_sessions SET status = 'blocked', blocked = ?2, updated_ms = ?3 WHERE id = ?1", params![id, blocked.json().to_string(), now])?;
            tx.commit()?;
            return Ok(Err(blocked));
        }
        let reservation = usage::record(&tx, now, &record(estimate, 0, 0))?;
        tx.execute("UPDATE ai_usage SET pending = 1 WHERE id = ?1", [&reservation])?;
        tx.execute("UPDATE ai_sessions SET status = 'running', blocked = NULL, updated_ms = ?2 WHERE id = ?1", params![id, now])?;
        tx.commit()?;
        Ok(Ok(reservation))
    })?;
    let reservation = match verdict {
        Ok(r) => r,
        Err(blocked) => return Err(RunError::Blocked { session_id: id.to_string(), blocked }),
    };
    let tools: &[ToolSpec] = if providers::native_tools(&config.kind) { &s.tools } else { &[] };
    let result = if let Some((mut body, response)) = editor {
        if config.kind != "openai" || body["model"] != s.model {
            Err("The Codex editor requires the selected OpenAI model.".into())
        } else {
            body["max_output_tokens"] = json!(MAX_TOKENS);
            providers::send_body(store, &config, &body).await.and_then(|raw| {
                let reply = providers::parse_reply("openai", &raw)
                    .ok_or_else(|| "Missing Codex response usage.".to_owned())?;
                *response = raw;
                Ok(reply)
            })
        }
    } else {
        providers::complete_with_reasoning(store, &config, &s.model, s.system.as_deref(), &messages, tools, MAX_TOKENS, s.reasoning.as_deref()).await
    };
    match result {
        Ok(reply) => {
            let cost = model.as_ref().map(|m| m.cost_micros(reply.input_tokens, reply.output_tokens)).unwrap_or(0);
            let now = store.now_ms();
            store.with_conn(|c| -> rusqlite::Result<()> {
                let tx = c.unchecked_transaction()?;
                let blocks = (!reply.tool_calls.is_empty()).then(|| json!({ "tool_calls": reply.tool_calls, "raw": reply.raw }).to_string());
                tx.execute("INSERT INTO ai_messages (session_id, role, content, blocks, created_ms) VALUES (?1, 'assistant', ?2, ?3, ?4)", params![id, reply.text, blocks, now])?;
                // Settle the reservation into the call's real usage.
                tx.execute(
                    "UPDATE ai_usage SET pending = 0, created_ms = ?2, input_tokens = ?3, output_tokens = ?4, cost_micros = ?5 WHERE id = ?1",
                    params![reservation, now, reply.input_tokens, reply.output_tokens, cost],
                )?;
                tx.execute("UPDATE ai_sessions SET status = 'active', last_error = NULL, updated_ms = ?2 WHERE id = ?1", params![id, now])?;
                tx.commit()
            })?;
            Ok(Outcome {
                session_id: id.to_string(),
                text: reply.text,
                model: s.model,
                input_tokens: reply.input_tokens,
                output_tokens: reply.output_tokens,
                cost_micros: cost,
                tool_calls: reply.tool_calls,
            })
        }
        Err(message) => {
            store.with_conn(|c| -> rusqlite::Result<()> {
                c.execute("DELETE FROM ai_usage WHERE id = ?1", [&reservation])?;
                c.execute("UPDATE ai_sessions SET status = 'error', last_error = ?2, updated_ms = ?3 WHERE id = ?1", params![id, message, store.now_ms()])?;
                Ok(())
            })?;
            Err(RunError::Provider { session_id: id.to_string(), message })
        }
    }
}

/// A session with its messages and per-call usage (the explorer's session detail), as `viewer`
/// sees it (a block reads "Your …" only for the person it blocks).
pub fn session_detail(store: &Store, id: &str, viewer: Option<&str>) -> rusqlite::Result<Option<Json>> {
    store.with_conn(|c| {
        let Some(mut s) = c
            .query_row(
                "SELECT s.id, s.user_id, p.name, s.team_id, t.name, s.feature, s.automation_id, s.automation_name, s.provider_id, s.provider_kind, s.model, s.status, s.blocked, s.last_error, s.created_ms, s.updated_ms
                 FROM ai_sessions s LEFT JOIN users p ON p.id = s.user_id LEFT JOIN teams t ON t.id = s.team_id WHERE s.id = ?1",
                [id],
                |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?, "user_id": r.get::<_, String>(1)?, "user_name": r.get::<_, Option<String>>(2)?,
                        "team_id": r.get::<_, Option<String>>(3)?, "team_name": r.get::<_, Option<String>>(4)?, "feature": r.get::<_, String>(5)?,
                        "automation_id": r.get::<_, Option<String>>(6)?, "automation_name": r.get::<_, Option<String>>(7)?,
                        "provider_id": r.get::<_, Option<String>>(8)?, "provider_kind": r.get::<_, String>(9)?, "model": r.get::<_, String>(10)?,
                        "status": r.get::<_, String>(11)?,
                        "blocked": r.get::<_, Option<String>>(12)?.and_then(|b| serde_json::from_str::<Json>(&b).ok()).map(|b| Blocked::from_json(&b).map(|x| x.json_for(viewer)).unwrap_or(b)),
                        "last_error": r.get::<_, Option<String>>(13)?,
                        "started_at": crate::time::format_ts(r.get(14)?), "updated_at": crate::time::format_ts(r.get(15)?),
                    }))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        let messages: Vec<Json> = c
            .prepare("SELECT role, content, created_ms FROM ai_messages WHERE session_id = ?1 ORDER BY id")?
            .query_map([id], |r| Ok(json!({"role": r.get::<_, String>(0)?, "content": r.get::<_, String>(1)?, "at": crate::time::format_ts(r.get(2)?)})))?
            .collect::<rusqlite::Result<_>>()?;
        let calls: Vec<Json> = c
            .prepare("SELECT created_ms, model, input_tokens, output_tokens, cost_micros FROM ai_usage WHERE session_id = ?1 AND pending = 0 ORDER BY created_ms")?
            .query_map([id], |r| {
                Ok(json!({"at": crate::time::format_ts(r.get(0)?), "model": r.get::<_, String>(1)?, "input_tokens": r.get::<_, i64>(2)?, "output_tokens": r.get::<_, i64>(3)?, "cost_micros": r.get::<_, i64>(4)?}))
            })?
            .collect::<rusqlite::Result<_>>()?;
        s["spend_micros"] = json!(calls.iter().map(|x| x["cost_micros"].as_i64().unwrap_or(0)).sum::<i64>());
        s["messages"] = json!(messages);
        s["calls"] = json!(calls);
        Ok(Some(s))
    })
}

/// Validate a connection with one tiny call. Records the tokens it used as a connection test.
pub async fn test_connection(store: &Store, actor: &str, config: &Config, model: Option<&str>) -> Result<Json, String> {
    let family = providers::family(&config.kind);
    let models = store.with_conn(catalog::all).map_err(|e| e.to_string())?;
    let model = model
        .filter(|m| !m.is_empty())
        .map(str::to_string)
        .or_else(|| models.iter().find(|m| m.family == family && m.recommended).map(|m| m.id.clone()))
        .or_else(|| models.iter().find(|m| m.family == family).map(|m| m.id.clone()))
        .ok_or("pick a model to test with")?;
    let started = std::time::Instant::now();
    let reply = providers::complete(store, config, &model, None, &[Message::text("user", "Reply with the single word OK.")], 16).await?;
    let cost = models.iter().find(|m| m.id == model).map(|m| m.cost_micros(reply.input_tokens, reply.output_tokens)).unwrap_or(0);
    let now = store.now_ms();
    store
        .with_conn(|c| {
            usage::record(
                c,
                now,
                &usage::Record {
                    session_id: None,
                    user_id: actor,
                    team_id: None,
                    feature: "connection_test",
                    automation_id: None,
                    automation_name: None,
                    provider_kind: &config.kind,
                    model: &model,
                    input_tokens: reply.input_tokens,
                    output_tokens: reply.output_tokens,
                    cost_micros: cost,
                },
            )
        })
        .map_err(|e| e.to_string())?;
    Ok(json!({"ok": true, "model": model, "latency_ms": started.elapsed().as_millis() as i64, "reply": reply.text.chars().take(80).collect::<String>()}))
}
