//! Model providers an admin connects, and the HTTP calls that reach them.
//!
//! Four kinds, each over plain HTTP with a configurable base URL (so tests and self-hosters can
//! point them anywhere):
//!
//! - `openai`: the OpenAI Responses API (`POST {base}/responses`), or any endpoint that speaks it
//!   (AI-18). Base defaults to `https://api.openai.com/v1`.
//! - `anthropic`: the Anthropic Messages API (`POST {base}/v1/messages`) with the workspace's own
//!   key, so usage bills to its own Anthropic organization and spend caps stay there (AI-19); with
//!   another base URL, any Messages-compatible endpoint (AI-20). Base defaults to
//!   `https://api.anthropic.com`.
//! - `bedrock`: Claude in Amazon Bedrock, the Messages API at
//!   `https://bedrock-mantle.{region}.api.aws/anthropic/v1/messages` with an Amazon Bedrock API key
//!   as a bearer token; model ids get the `anthropic.` prefix (AI-20).
//! - `openai_compatible`: chat completions (`POST {base}/chat/completions`), the shape open-weight
//!   model servers speak (vLLM, Ollama, hosted GLM); the key is optional (AI-58).
//!
//! Each kind serves one model family: `openai`, `anthropic` (anthropic and bedrock) or
//! `open_weight`. At most one connection per family is enabled; with none, the family falls back
//! to the server operator's default from the environment (`TANGENT_AI_*`), the self-hosted
//! equivalent of platform billing (AI-21).
//!
//! Keys are sealed with the connector key (`connections::seal`, bound to the row id), live only
//! here and in session snapshots, and never leave the server: the API is write-only for them.

use crate::Store;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::time::Duration;

pub const KINDS: &[&str] = &["openai", "anthropic", "bedrock", "openai_compatible"];
pub const FAMILIES: &[&str] = &["anthropic", "openai", "open_weight"];
/// The Messages API version sent to Anthropic, Bedrock and Messages-compatible endpoints.
pub const ANTHROPIC_VERSION: &str = "2026-10-21";

pub fn family(kind: &str) -> &'static str {
    match kind {
        "openai" => "openai",
        "anthropic" | "bedrock" => "anthropic",
        _ => "open_weight",
    }
}

pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        "openai" => "OpenAI (Responses API)",
        "anthropic" => "Anthropic (Messages API)",
        "bedrock" => "Amazon Bedrock",
        "openai_compatible" => "Open-weight (OpenAI-compatible)",
        _ => "Unknown",
    }
}

/// Everything a call needs. Snapshotted (sealed) into each session, so editing or switching a
/// connection only affects sessions started afterwards.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub kind: String,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    /// Where it came from: a connection id, or `server` for the environment default.
    #[serde(default)]
    pub source: String,
}

impl Config {
    pub(crate) fn base(&self) -> Result<String, String> {
        let custom = self.base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|s| s.trim_end_matches('/').to_string());
        Ok(match self.kind.as_str() {
            "openai" => custom.unwrap_or_else(|| "https://api.openai.com/v1".into()),
            "anthropic" => custom.unwrap_or_else(|| "https://api.anthropic.com".into()),
            "bedrock" => match custom {
                Some(b) => b,
                None => {
                    let region = self.region.as_deref().map(str::trim).filter(|r| valid_region(r)).ok_or("Amazon Bedrock needs a region such as us-east-1")?;
                    format!("https://bedrock-mantle.{region}.api.aws/anthropic")
                }
            },
            "openai_compatible" => custom.ok_or("an OpenAI-compatible connection needs a base URL")?,
            k => return Err(format!("unknown provider kind {k}")),
        })
    }

    /// The URL a call goes to.
    pub fn endpoint(&self) -> Result<String, String> {
        let base = self.base()?;
        Ok(match self.kind.as_str() {
            "openai" => format!("{base}/responses"),
            "anthropic" | "bedrock" => format!("{base}/v1/messages"),
            _ => format!("{base}/chat/completions"),
        })
    }

    /// The model id as the provider names it (Bedrock prefixes `anthropic.`).
    pub fn wire_model(&self, model: &str) -> String {
        if self.kind == "bedrock" && !model.starts_with("anthropic.") && !model.contains('.') { format!("anthropic.{model}") } else { model.to_string() }
    }
}

pub fn valid_region(r: &str) -> bool {
    !r.is_empty() && r.len() <= 32 && r.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && r.contains('-')
}

fn valid_url(u: &str) -> bool {
    (u.starts_with("https://") || u.starts_with("http://")) && u.len() <= 500 && !u.chars().any(char::is_whitespace)
}

// ---- the server's own default (the environment) -----------------------------------------------

/// `TANGENT_AI_PROVIDER` (a kind), `TANGENT_AI_BASE_URL`, `TANGENT_AI_REGION`, `TANGENT_AI_API_KEY`
/// and `TANGENT_AI_MODEL`: the operator's provider every workspace uses until an admin connects
/// its own.
pub fn server_default() -> Option<(Config, Option<String>)> {
    let kind = std::env::var("TANGENT_AI_PROVIDER").ok()?.trim().to_string();
    if !KINDS.contains(&kind.as_str()) {
        return None;
    }
    let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let c = Config { kind, base_url: var("TANGENT_AI_BASE_URL"), region: var("TANGENT_AI_REGION"), api_key: var("TANGENT_AI_API_KEY"), source: "server".into() };
    c.endpoint().ok()?;
    Some((c, var("TANGENT_AI_MODEL")))
}

// ---- connections -------------------------------------------------------------------------------

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_providers (
           id TEXT PRIMARY KEY,
           kind TEXT NOT NULL,
           name TEXT NOT NULL,
           base_url TEXT,
           region TEXT,
           api_key TEXT,
           default_model TEXT,
           enabled INTEGER NOT NULL DEFAULT 1,
           created_by TEXT REFERENCES users(id) ON DELETE SET NULL,
           created_at TEXT NOT NULL,
           updated_at TEXT NOT NULL,
           last_test_at TEXT,
           last_test_ok INTEGER,
           last_test_error TEXT
         );",
    )
}

/// Fields an admin sends to create or change a connection. `api_key` is write-only: absent keeps
/// the stored key, `""` removes it.
#[derive(Debug, Default, Deserialize)]
pub struct Draft {
    pub kind: Option<String>,
    pub name: Option<String>,
    pub base_url: Option<String>,
    pub region: Option<String>,
    pub api_key: Option<String>,
    pub default_model: Option<String>,
    pub enabled: Option<bool>,
}

impl Draft {
    /// The config this draft describes, on top of an existing one.
    pub fn config(&self, existing: Option<&Config>) -> Result<Config, String> {
        let kind = self.kind.clone().or_else(|| existing.map(|c| c.kind.clone())).ok_or("kind is required")?;
        if !KINDS.contains(&kind.as_str()) {
            return Err(format!("kind must be one of {}", KINDS.join(", ")));
        }
        let pick = |new: &Option<String>, old: Option<&Option<String>>| -> Option<String> {
            match new {
                Some(v) => Some(v.trim().to_string()).filter(|v| !v.is_empty()),
                None => old.cloned().flatten(),
            }
        };
        let c = Config {
            base_url: pick(&self.base_url, existing.map(|c| &c.base_url)),
            region: pick(&self.region, existing.map(|c| &c.region)),
            api_key: pick(&self.api_key, existing.map(|c| &c.api_key)),
            source: existing.map(|c| c.source.clone()).unwrap_or_default(),
            kind,
        };
        if let Some(u) = &c.base_url
            && !valid_url(u)
        {
            return Err("base URL must start with https:// or http://".into());
        }
        if let Some(r) = &c.region
            && !valid_region(r)
        {
            return Err("region must look like us-east-1".into());
        }
        c.endpoint()?;
        if c.kind != "openai_compatible" && c.api_key.is_none() {
            return Err(format!("{} needs an API key", kind_label(&c.kind)));
        }
        Ok(c)
    }
}

fn sealed_key(store: &Store, id: &str, key: Option<&str>) -> anyhow::Result<Option<String>> {
    key.map(|k| crate::connections::seal(&crate::connections::key(store)?, id, k.as_bytes())).transpose()
}

/// The full config of a connection (with its decrypted key), for calls and session snapshots.
pub fn config(store: &Store, id: &str) -> anyhow::Result<Option<Config>> {
    let row = store.with_conn(|c| {
        c.query_row("SELECT kind, base_url, region, api_key FROM ai_providers WHERE id = ?1", [id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?))
        })
        .optional()
    })?;
    let Some((kind, base_url, region, sealed)) = row else { return Ok(None) };
    let api_key = match sealed {
        Some(s) => Some(String::from_utf8(crate::connections::open_sealed(&crate::connections::key(store)?, id, &s)?)?),
        None => None,
    };
    Ok(Some(Config { kind, base_url, region, api_key, source: id.to_string() }))
}

/// A connection's default model must be in the model list, in the connection's family, and
/// switched on.
fn check_default_model(store: &Store, kind: &str, model: Option<&str>) -> Result<(), String> {
    let Some(id) = model.map(str::trim).filter(|m| !m.is_empty()) else { return Ok(()) };
    let found = store.with_conn(|c| crate::ai::catalog::get(c, id)).map_err(|e| e.to_string())?;
    let Some(m) = found else { return Err(format!("unknown model {id}; add it to the model list first")) };
    if m.family != family(kind) {
        return Err(format!("{} is not a model {} serves", m.label, kind_label(kind)));
    }
    if !m.enabled {
        return Err(format!("{} is switched off; enable it first", m.label));
    }
    Ok(())
}

/// Create a connection. Enabling it disables the family's other connections.
pub fn create(store: &Store, actor: &str, d: &Draft) -> Result<String, String> {
    let c = d.config(None)?;
    check_default_model(store, &c.kind, d.default_model.as_deref())?;
    let name = d.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| kind_label(&c.kind).to_string());
    let id = uuid::Uuid::new_v4().to_string();
    let sealed = sealed_key(store, &id, c.api_key.as_deref()).map_err(|e| e.to_string())?;
    let now = crate::time::format_ts(store.now_ms());
    let enabled = d.enabled.unwrap_or(true);
    store
        .with_conn(|conn| -> rusqlite::Result<()> {
            if enabled {
                disable_family(conn, &c.kind, None)?;
            }
            conn.execute(
                "INSERT INTO ai_providers (id, kind, name, base_url, region, api_key, default_model, enabled, created_by, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
                params![id, c.kind, name, c.base_url, c.region, sealed, d.default_model.as_deref().map(str::trim).filter(|m| !m.is_empty()), enabled, actor, now],
            )?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    Ok(id)
}

fn disable_family(conn: &Connection, kind: &str, except: Option<&str>) -> rusqlite::Result<()> {
    let kinds: Vec<&str> = KINDS.iter().copied().filter(|k| family(k) == family(kind)).collect();
    for k in kinds {
        conn.execute("UPDATE ai_providers SET enabled = 0 WHERE kind = ?1 AND id != COALESCE(?2, '')", params![k, except])?;
    }
    Ok(())
}

/// Change a connection. Returns false when it does not exist.
pub fn update(store: &Store, id: &str, d: &Draft) -> Result<bool, String> {
    let Some(existing) = config(store, id).map_err(|e| e.to_string())? else { return Ok(false) };
    if d.kind.as_deref().is_some_and(|k| family(k) != family(&existing.kind)) {
        return Err("a connection cannot change model family; add a new one".into());
    }
    let c = d.config(Some(&existing))?;
    check_default_model(store, &c.kind, d.default_model.as_deref())?;
    let sealed = sealed_key(store, id, c.api_key.as_deref()).map_err(|e| e.to_string())?;
    let now = crate::time::format_ts(store.now_ms());
    store
        .with_conn(|conn| -> rusqlite::Result<()> {
            if d.enabled == Some(true) {
                disable_family(conn, &c.kind, Some(id))?;
            }
            conn.execute(
                "UPDATE ai_providers SET kind = ?2, base_url = ?3, region = ?4, api_key = ?5, updated_at = ?6,
                   name = COALESCE(?7, name), default_model = CASE WHEN ?8 IS NULL THEN default_model WHEN ?8 = '' THEN NULL ELSE ?8 END,
                   enabled = COALESCE(?9, enabled)
                 WHERE id = ?1",
                params![id, c.kind, c.base_url, c.region, sealed, now, d.name.as_deref().map(str::trim).filter(|n| !n.is_empty()), d.default_model.as_deref().map(str::trim), d.enabled],
            )?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    Ok(true)
}

pub fn delete(store: &Store, id: &str) -> bool {
    store.with_conn(|c| c.execute("DELETE FROM ai_providers WHERE id = ?1", [id])).map(|n| n > 0).unwrap_or(false)
}

pub fn record_test(store: &Store, id: &str, result: &Result<(), String>) {
    let now = crate::time::format_ts(store.now_ms());
    let _ = store.with_conn(|c| {
        c.execute(
            "UPDATE ai_providers SET last_test_at = ?2, last_test_ok = ?3, last_test_error = ?4 WHERE id = ?1",
            params![id, now, result.is_ok(), result.as_ref().err().map(|e| e.chars().take(300).collect::<String>())],
        )
    });
}

/// Connections as the admin API shows them: never the key, only whether one is stored.
pub fn list(conn: &Connection) -> rusqlite::Result<Vec<Json>> {
    conn.prepare(
        "SELECT id, kind, name, base_url, region, api_key IS NOT NULL, default_model, enabled, created_at, updated_at, last_test_at, last_test_ok, last_test_error
         FROM ai_providers ORDER BY created_at, id",
    )?
    .query_map([], |r| {
        let kind: String = r.get(1)?;
        Ok(json!({
            "id": r.get::<_, String>(0)?, "kind": kind, "kind_label": kind_label(&kind), "family": family(&kind),
            "name": r.get::<_, String>(2)?, "base_url": r.get::<_, Option<String>>(3)?, "region": r.get::<_, Option<String>>(4)?,
            "has_key": r.get::<_, bool>(5)?, "default_model": r.get::<_, Option<String>>(6)?, "enabled": r.get::<_, bool>(7)?,
            "created_at": r.get::<_, String>(8)?, "updated_at": r.get::<_, String>(9)?,
            "last_test_at": r.get::<_, Option<String>>(10)?, "last_test_ok": r.get::<_, Option<bool>>(11)?, "last_test_error": r.get::<_, Option<String>>(12)?,
        }))
    })?
    .collect()
}

/// The enabled connection serving `family`: (id, default model).
pub fn enabled_for(conn: &Connection, fam: &str) -> rusqlite::Result<Option<(String, Option<String>)>> {
    let kinds: Vec<String> = KINDS.iter().filter(|k| family(k) == fam).map(|k| format!("'{k}'")).collect();
    conn.query_row(
        &format!("SELECT id, default_model FROM ai_providers WHERE enabled = 1 AND kind IN ({}) ORDER BY updated_at DESC LIMIT 1", kinds.join(",")),
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

// ---- calls ---------------------------------------------------------------------------------------

/// Whether calls of this kind carry tools natively (Anthropic Messages `tool_use`, OpenAI
/// Responses function calls). OpenAI-compatible servers differ in whether they accept `tools`, so
/// they get the agent's plain-text protocol instead.
pub fn native_tools(kind: &str) -> bool {
    matches!(kind, "openai" | "anthropic" | "bedrock")
}

/// A tool offered to the model natively.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Json,
}

/// A tool call the model made natively.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The arguments: a JSON object, or `null` when the model sent something else.
    pub input: Json,
}

/// The outcome of one native tool call, sent back to the model.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolResult {
    pub id: String,
    pub name: String,
    pub output: String,
    #[serde(default)]
    pub is_error: bool,
}

/// One message of a conversation. `blocks` carries native tool traffic: on an assistant message
/// `{"tool_calls": [ToolCall], "raw": [provider output items]}`, on a user message
/// `{"tool_results": [ToolResult]}`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<Json>,
}

impl Message {
    pub fn text(role: &str, content: &str) -> Self {
        Message { role: role.into(), content: content.into(), blocks: None }
    }
    pub fn tool_calls(&self) -> Vec<ToolCall> {
        self.blocks.as_ref().and_then(|b| serde_json::from_value(b["tool_calls"].clone()).ok()).unwrap_or_default()
    }
    pub fn tool_results(&self) -> Vec<ToolResult> {
        self.blocks.as_ref().and_then(|b| serde_json::from_value(b["tool_results"].clone()).ok()).unwrap_or_default()
    }
}

/// Every native call needs an answer before the conversation goes on (both APIs refuse a call
/// left unanswered). A turn that stopped before running its calls gets "not run" results here.
pub fn answer_every_call(messages: &[Message]) -> Vec<Message> {
    let not_run = |c: &ToolCall| ToolResult { id: c.id.clone(), name: c.name.clone(), output: "This call was not run.".into(), is_error: true };
    let has_results = |m: &Message| m.blocks.as_ref().is_some_and(|b| b.get("tool_results").is_some());
    let mut out: Vec<Message> = Vec::with_capacity(messages.len());
    for (i, m) in messages.iter().enumerate() {
        let mut m = m.clone();
        if has_results(&m) {
            let calls = out.last().map(Message::tool_calls).unwrap_or_default();
            let mut results = m.tool_results();
            results.extend(calls.iter().filter(|c| !results.iter().any(|r| r.id == c.id)).map(not_run).collect::<Vec<_>>());
            m.blocks = Some(json!({ "tool_results": results }));
        }
        let calls = if m.role == "assistant" { m.tool_calls() } else { vec![] };
        out.push(m);
        if !calls.is_empty() && !messages.get(i + 1).is_some_and(has_results) {
            out.push(Message { role: "user".into(), content: String::new(), blocks: Some(json!({ "tool_results": calls.iter().map(not_run).collect::<Vec<_>>() })) });
        }
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub text: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    /// Native tool calls the model made.
    pub tool_calls: Vec<ToolCall>,
    /// The provider's own output items when the reply has tool calls (replayed as they came:
    /// reasoning and thinking items must go back with the calls).
    pub raw: Option<Json>,
}

pub(crate) fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| reqwest::Client::builder().timeout(Duration::from_secs(300)).build().unwrap_or_default())
}

/// Check where an admin's connection points before saving or calling it: a custom base URL
/// must not reach loopback, private or link-local hosts unless the operator allows them
/// (`outbound::guard`). The operator's own default (`source == "server"`) is trusted.
pub async fn check_base(store: &Store, c: &Config) -> Result<Option<(String, std::net::SocketAddr)>, String> {
    if c.source == "server" || c.base_url.as_deref().is_none_or(|b| b.trim().is_empty()) {
        return Ok(None);
    }
    let url = c.endpoint()?;
    crate::outbound::guard(store, &url).await.map(Some).map_err(|e| format!("the base URL can't be used: {e}"))
}

/// The request body for a call: messages (with native tool traffic) and, for kinds that take
/// them, the tools.
pub fn request_body(kind: &str, model: &str, system: Option<&str>, messages: &[Message], tools: &[ToolSpec], max_tokens: u32) -> Json {
    let native = native_tools(kind) && !tools.is_empty();
    let messages = answer_every_call(messages);
    match kind {
        "openai" => {
            let mut input: Vec<Json> = vec![];
            for m in &messages {
                let calls = m.tool_calls();
                let results = m.tool_results();
                if !calls.is_empty() {
                    match m.blocks.as_ref().and_then(|b| b["raw"].as_array()) {
                        Some(raw) => input.extend(raw.iter().cloned()),
                        None => {
                            if !m.content.is_empty() {
                                input.push(json!({"role": "assistant", "content": m.content}));
                            }
                            input.extend(calls.iter().map(|c| json!({"type": "function_call", "call_id": c.id, "name": c.name, "arguments": c.input.to_string()})));
                        }
                    }
                } else if !results.is_empty() {
                    input.extend(results.iter().map(|r| json!({"type": "function_call_output", "call_id": r.id, "output": r.output})));
                } else {
                    input.push(json!({"role": m.role, "content": m.content}));
                }
            }
            let mut b = json!({"model": model, "input": input, "max_output_tokens": max_tokens});
            if let Some(s) = system {
                b["instructions"] = json!(s);
            }
            if native {
                b["tools"] = json!(tools.iter().map(|t| json!({"type": "function", "name": t.name, "description": t.description, "parameters": t.input_schema})).collect::<Vec<_>>());
            }
            b
        }
        "anthropic" | "bedrock" => {
            let list: Vec<Json> = messages
                .iter()
                .map(|m| {
                    let calls = m.tool_calls();
                    let results = m.tool_results();
                    if !calls.is_empty() {
                        let content = m.blocks.as_ref().and_then(|b| b["raw"].as_array().cloned()).unwrap_or_else(|| {
                            let mut c: Vec<Json> = vec![];
                            if !m.content.is_empty() {
                                c.push(json!({"type": "text", "text": m.content}));
                            }
                            c.extend(calls.iter().map(|t| json!({"type": "tool_use", "id": t.id, "name": t.name, "input": if t.input.is_object() { t.input.clone() } else { json!({}) }})));
                            c
                        });
                        json!({"role": "assistant", "content": content})
                    } else if !results.is_empty() {
                        let content: Vec<Json> = results.iter().map(|r| json!({"type": "tool_result", "tool_use_id": r.id, "content": r.output, "is_error": r.is_error})).collect();
                        json!({"role": "user", "content": content})
                    } else {
                        json!({"role": m.role, "content": m.content})
                    }
                })
                .collect();
            let mut b = json!({"model": model, "max_tokens": max_tokens, "messages": list});
            if let Some(s) = system {
                b["system"] = json!(s);
            }
            if native {
                b["tools"] = json!(tools.iter().map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.input_schema})).collect::<Vec<_>>());
            }
            b
        }
        _ => {
            let mut all = vec![];
            if let Some(s) = system {
                all.push(json!({"role": "system", "content": s}));
            }
            all.extend(messages.iter().map(|m| json!({"role": m.role, "content": m.content})));
            json!({"model": model, "messages": all, "max_tokens": max_tokens})
        }
    }
}

/// Send a conversation to the provider and read back the text and token usage. Errors carry
/// the provider's status, never its answer.
pub async fn complete(store: &Store, c: &Config, model: &str, system: Option<&str>, messages: &[Message], max_tokens: u32) -> Result<Reply, String> {
    complete_with_tools(store, c, model, system, messages, &[], max_tokens).await
}

/// [`complete`], offering `tools` natively when the kind takes them.
pub async fn complete_with_tools(store: &Store, c: &Config, model: &str, system: Option<&str>, messages: &[Message], tools: &[ToolSpec], max_tokens: u32) -> Result<Reply, String> {
    complete_with_reasoning(store, c, model, system, messages, tools, max_tokens, None).await
}

/// Thinking budgets for Anthropic-shaped providers, by reasoning level.
fn thinking_budget(level: &str) -> Option<u32> {
    match level {
        "low" => Some(1024),
        "medium" => Some(4096),
        "high" => Some(16_000),
        _ => None,
    }
}

/// Ask the provider for a reasoning level (AUTO-36) in its own terms: an Anthropic thinking
/// budget (the answer's token cap grows by it), OpenAI's `reasoning.effort`, or
/// `reasoning_effort` for chat-completions providers. `None` leaves the provider's default.
pub fn apply_reasoning(kind: &str, body: &mut Json, level: Option<&str>) {
    let Some(level) = level.filter(|l| ["low", "medium", "high"].contains(l)) else { return };
    match kind {
        "anthropic" | "bedrock" => {
            if let Some(budget) = thinking_budget(level) {
                let cap = body["max_tokens"].as_u64().unwrap_or(4096);
                body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
                body["max_tokens"] = json!(cap + budget as u64);
            }
        }
        "openai" => body["reasoning"] = json!({ "effort": level }),
        _ => body["reasoning_effort"] = json!(level),
    }
}

/// [`complete_with_tools`] at a reasoning level (`None`: the provider's default).
#[allow(clippy::too_many_arguments)]
pub async fn complete_with_reasoning(store: &Store, c: &Config, model: &str, system: Option<&str>, messages: &[Message], tools: &[ToolSpec], max_tokens: u32, reasoning: Option<&str>) -> Result<Reply, String> {
    let model = c.wire_model(model);
    let mut body = request_body(&c.kind, &model, system, messages, tools, max_tokens);
    apply_reasoning(&c.kind, &mut body, reasoning);
    let v = send_body(store, c, &body).await?;
    parse_reply(&c.kind, &v).ok_or_else(|| "the provider's answer has no text and token usage in the expected shape".to_string())
}

/// Both the built-in conversation and the isolated CLI use the same pinned
/// provider connection. Only this layer attaches the workspace credential.
pub(super) async fn send_body(store: &Store, c: &Config, body: &Json) -> Result<Json, String> {
    let url = c.endpoint()?;
    let pinned = check_base(store, c).await?.map(|(host, addr)| crate::outbound::pinned_client(&host, addr, Duration::from_secs(300)));
    let http = pinned.as_ref().unwrap_or_else(|| client());
    let body_text = body.to_string();
    let delays = [Duration::from_millis(400), Duration::from_secs(2)];
    let res = crate::outbound::send(store, None, &delays, || {
        let mut r = http.post(&url).header("content-type", "application/json").body(body_text.clone());
        match c.kind.as_str() {
            "anthropic" => {
                r = r.header("anthropic-version", ANTHROPIC_VERSION);
                if let Some(k) = &c.api_key {
                    r = r.header("x-api-key", k);
                }
            }
            "bedrock" => {
                r = r.header("anthropic-version", ANTHROPIC_VERSION);
                if let Some(k) = &c.api_key {
                    r = r.bearer_auth(k);
                }
            }
            _ => {
                if let Some(k) = &c.api_key {
                    r = r.bearer_auth(k);
                }
            }
        }
        r
    })
    .await
    .map_err(|e| format!("the provider call failed: {}", e.status_only()))?;
    let bytes = res.bytes().await.map_err(|_| "the provider's answer did not arrive".to_string())?;
    let v: Json = serde_json::from_slice(&bytes).map_err(|_| "the provider's answer is not JSON".to_string())?;
    Ok(v)
}

/// Text, native tool calls and usage from a provider answer.
pub fn parse_reply(kind: &str, v: &Json) -> Option<Reply> {
    let int = |p: &str| v.pointer(p).and_then(Json::as_i64);
    match kind {
        "openai" => {
            let output = v["output"].as_array()?;
            let text = output
                .iter()
                .flat_map(|item| item["content"].as_array().cloned().unwrap_or_default())
                .filter(|c| c["type"] == "output_text")
                .filter_map(|c| c["text"].as_str().map(str::to_string))
                .collect::<Vec<_>>()
                .join("");
            let tool_calls: Vec<ToolCall> = output
                .iter()
                .filter(|i| i["type"] == "function_call")
                .map(|i| ToolCall {
                    id: i["call_id"].as_str().or(i["id"].as_str()).unwrap_or_default().to_string(),
                    name: i["name"].as_str().unwrap_or_default().to_string(),
                    input: i["arguments"].as_str().and_then(|a| serde_json::from_str::<Json>(a).ok()).filter(Json::is_object).unwrap_or(Json::Null),
                })
                .collect();
            // Replayed without their ids: the conversation is sent whole each time.
            let raw = (!tool_calls.is_empty()).then(|| {
                json!(output
                    .iter()
                    .map(|i| {
                        let mut i = i.clone();
                        if i["type"] == "function_call" && let Some(o) = i.as_object_mut() {
                            o.remove("id");
                            o.remove("status");
                        }
                        i
                    })
                    .collect::<Vec<_>>())
            });
            Some(Reply { text, input_tokens: int("/usage/input_tokens")?, output_tokens: int("/usage/output_tokens")?, tool_calls, raw })
        }
        "anthropic" | "bedrock" => {
            let content = v["content"].as_array()?;
            let text = content.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("");
            let tool_calls: Vec<ToolCall> = content
                .iter()
                .filter(|b| b["type"] == "tool_use")
                .map(|b| ToolCall {
                    id: b["id"].as_str().unwrap_or_default().to_string(),
                    name: b["name"].as_str().unwrap_or_default().to_string(),
                    input: Some(b["input"].clone()).filter(Json::is_object).unwrap_or(Json::Null),
                })
                .collect();
            let raw = (!tool_calls.is_empty()).then(|| json!(content));
            // Cache writes and reads are input too; they are charged at the input rate here.
            let input = int("/usage/input_tokens")? + int("/usage/cache_creation_input_tokens").unwrap_or(0) + int("/usage/cache_read_input_tokens").unwrap_or(0);
            Some(Reply { text, input_tokens: input, output_tokens: int("/usage/output_tokens")?, tool_calls, raw })
        }
        _ => {
            let text = v.pointer("/choices/0/message/content").and_then(Json::as_str).unwrap_or_default().to_string();
            Some(Reply { text, input_tokens: int("/usage/prompt_tokens")?, output_tokens: int("/usage/completion_tokens")?, ..Default::default() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_follow_the_kind() {
        let c = |kind: &str, base: Option<&str>, region: Option<&str>| Config { kind: kind.into(), base_url: base.map(Into::into), region: region.map(Into::into), api_key: None, source: String::new() };
        assert_eq!(c("openai", None, None).endpoint().unwrap(), "https://api.openai.com/v1/responses");
        assert_eq!(c("openai", Some("https://gw.example/v1/"), None).endpoint().unwrap(), "https://gw.example/v1/responses");
        assert_eq!(c("anthropic", None, None).endpoint().unwrap(), "https://api.anthropic.com/v1/messages");
        assert_eq!(c("bedrock", None, Some("eu-west-1")).endpoint().unwrap(), "https://bedrock-mantle.eu-west-1.api.aws/anthropic/v1/messages");
        assert!(c("bedrock", None, None).endpoint().is_err());
        assert!(c("openai_compatible", None, None).endpoint().is_err());
        assert_eq!(c("openai_compatible", Some("http://127.0.0.1:8000/v1"), None).endpoint().unwrap(), "http://127.0.0.1:8000/v1/chat/completions");
        assert_eq!(c("bedrock", None, Some("us-east-1")).wire_model("claude-opus-5-5"), "anthropic.claude-opus-5-5");
        assert_eq!(c("anthropic", None, None).wire_model("claude-opus-5-5"), "claude-opus-5-5");
    }

    #[test]
    fn replies_parse_per_kind() {
        let r = parse_reply("openai", &json!({"output": [{"type": "message", "content": [{"type": "output_text", "text": "hi"}]}], "usage": {"input_tokens": 10, "output_tokens": 3}})).unwrap();
        assert_eq!((r.text.as_str(), r.input_tokens, r.output_tokens), ("hi", 10, 3));
        let r = parse_reply("anthropic", &json!({"content": [{"type": "text", "text": "yo"}], "usage": {"input_tokens": 7, "output_tokens": 2, "cache_read_input_tokens": 5}})).unwrap();
        assert_eq!((r.text.as_str(), r.input_tokens, r.output_tokens), ("yo", 12, 2));
        let r = parse_reply("openai_compatible", &json!({"choices": [{"message": {"content": "ok"}}], "usage": {"prompt_tokens": 4, "completion_tokens": 1}})).unwrap();
        assert_eq!((r.text.as_str(), r.input_tokens, r.output_tokens), ("ok", 4, 1));
        assert!(parse_reply("openai", &json!({"output": []})).is_none());
    }

    #[test]
    fn native_tool_calls_round_trip_per_kind() {
        let spec = ToolSpec { name: "get_issue".into(), description: "One issue.".into(), input_schema: json!({"type": "object"}) };
        // Anthropic: tool_use blocks in, tool_result blocks back.
        let r = parse_reply("anthropic", &json!({"content": [{"type": "text", "text": "Looking."}, {"type": "tool_use", "id": "t1", "name": "get_issue", "input": {"issue": "TNG-1"}}], "usage": {"input_tokens": 1, "output_tokens": 1}})).unwrap();
        assert_eq!(r.tool_calls, vec![ToolCall { id: "t1".into(), name: "get_issue".into(), input: json!({"issue": "TNG-1"}) }]);
        let assistant = Message { role: "assistant".into(), content: r.text.clone(), blocks: Some(json!({"tool_calls": r.tool_calls, "raw": r.raw})) };
        let results = Message { role: "user".into(), content: String::new(), blocks: Some(json!({"tool_results": [ToolResult { id: "t1".into(), name: "get_issue".into(), output: "{}".into(), is_error: false }]})) };
        let b = request_body("anthropic", "m", None, &[Message::text("user", "hi"), assistant.clone(), results], std::slice::from_ref(&spec), 10);
        assert_eq!(b["tools"][0]["input_schema"], json!({"type": "object"}));
        assert_eq!(b["messages"][1]["content"][1]["type"], "tool_use");
        assert_eq!(b["messages"][2]["content"][0], json!({"type": "tool_result", "tool_use_id": "t1", "content": "{}", "is_error": false}));
        // A call left unanswered (a stopped turn) is answered "not run" before the next message.
        let b = request_body("anthropic", "m", None, &[Message::text("user", "hi"), assistant, Message::text("user", "next")], std::slice::from_ref(&spec), 10);
        assert_eq!(b["messages"][2]["content"][0]["tool_use_id"], "t1");
        assert_eq!(b["messages"][2]["content"][0]["is_error"], true);
        assert_eq!(b["messages"][3]["content"], "next");
        // OpenAI Responses: function_call items in, function_call_output items back.
        let r = parse_reply("openai", &json!({"output": [{"type": "function_call", "id": "fc_1", "call_id": "c1", "name": "get_issue", "arguments": "{\"issue\":\"TNG-1\"}", "status": "completed"}], "usage": {"input_tokens": 1, "output_tokens": 1}})).unwrap();
        assert_eq!(r.tool_calls[0].id, "c1");
        assert_eq!(r.tool_calls[0].input["issue"], "TNG-1");
        let assistant = Message { role: "assistant".into(), content: String::new(), blocks: Some(json!({"tool_calls": r.tool_calls, "raw": r.raw})) };
        let b = request_body("openai", "m", Some("sys"), &[Message::text("user", "hi"), assistant], std::slice::from_ref(&spec), 10);
        assert_eq!(b["tools"][0], json!({"type": "function", "name": "get_issue", "description": "One issue.", "parameters": {"type": "object"}}));
        assert_eq!(b["input"][1]["type"], "function_call");
        assert!(b["input"][1].get("id").is_none());
        assert_eq!(b["input"][2], json!({"type": "function_call_output", "call_id": "c1", "output": "This call was not run."}));
        // OpenAI-compatible servers get no tools (the agent's text protocol instead).
        assert!(!native_tools("openai_compatible"));
        assert!(request_body("openai_compatible", "m", None, &[Message::text("user", "hi")], &[spec], 10).get("tools").is_none());
    }
}
