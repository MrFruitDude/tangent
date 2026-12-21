//! Agent-drafted project updates (PROJ-59): "Write with agent" in the update composer.
//!
//! `POST /api/projects/{id}/update-draft {instruction?, draft?}` → `{body, health, model, since, sources}`.
//!
//! The agent reads what changed since the project's previous update (or since it was made):
//! the progress summary the server keeps for updates (`project_updates::diff`), the project's
//! activity (status, lead, dates, milestones), the issues created, started, completed or
//! canceled in it that the person can see, and the messages in the project's linked Slack
//! channels (the channel Tangent made for it, INT-17, and channels that follow it). Only public
//! channels are read: a private channel, a channel shared with another organization (Slack
//! Connect), or one Slack can't describe is skipped and named in `sources.problems`, because the
//! draft goes to anyone who can see the project, not only the channel's members. It answers
//! with a suggested health and a Markdown body. Nothing is posted: the draft goes into the
//! composer for the lead to edit, or to send back with a follow-up instruction (`draft` +
//! `instruction`), and is posted as an ordinary update.

use super::ask;
use crate::access::Access;
use crate::auth::{error, internal};
use crate::compat::CompatState;
use crate::schema;
use crate::store::read_row;
use crate::time::{format_ts, parse_ts};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value as Json, json};

/// Feature id for usage.
pub const FEATURE: &str = "update_draft";
const MAX_INSTRUCTION: usize = 2_000;
const MAX_MESSAGES: usize = 150;
const MAX_CHATTER: usize = 16_000;

const SYSTEM: &str = "You draft a project update in Tangent, an issue tracker, for the project's lead to edit before posting. \
Write from what the context shows happened since the previous update: progress, what shipped, what started, \
decisions and concerns raised in the linked channel, date changes and risks. Be specific and brief; name issues by \
their identifiers. Never invent work, dates or people. \
Answer in exactly this shape: a first line `Health: on_track`, `Health: at_risk` or `Health: off_track` (your \
suggestion from the evidence), a blank line, then the update body in Markdown (short paragraphs or a few bullet \
lists, at most about 200 words, no title heading).";

pub struct Context {
    pub project_name: String,
    pub team: Option<String>,
    pub since: String,
    pub text: String,
    pub changes: usize,
    pub issues: usize,
    pub channels: Vec<(String, String, String)>, // provider workspace, channel id, name
}

fn name_of(c: &Connection, id: Option<&str>) -> String {
    id.and_then(|id| c.query_row("SELECT name FROM users WHERE id = ?1", [id], |r| r.get::<_, String>(0)).ok()).unwrap_or_else(|| "Someone".into())
}

/// What the agent reads, as `user` sees it, or None when the project isn't theirs to see.
pub fn context(c: &Connection, user: &str, project: &str, now_ms: i64) -> rusqlite::Result<Option<Context>> {
    let Some(p) = read_row(c, &schema::PROJECTS, project)? else { return Ok(None) };
    let access = Access::for_user(c, user)?;
    if p["deleted_at"].is_string() || !access.sees_row(c, "projects", &p)? {
        return Ok(None);
    }
    let prev: Option<(String, String, String, Option<String>)> = c
        .query_row(
            "SELECT created_at, health, body, snapshot FROM project_updates WHERE project_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1",
            [project],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let since = prev.as_ref().map(|p| p.0.clone()).or_else(|| p["created_at"].as_str().map(str::to_string)).unwrap_or_default();
    let now = crate::project_updates::snapshot(c, project)?;
    let prev_snap = prev.as_ref().and_then(|p| p.3.as_deref()).and_then(|s| serde_json::from_str::<Json>(s).ok());
    let diff = crate::project_updates::diff(prev_snap.as_ref().zip(prev.as_ref().map(|p| p.0.as_str())), &now);
    let mut text = String::new();
    let n = |s: &str| crate::agent::neutralize(s);
    text.push_str(&format!(
        "Project: {}\nStatus: {}\nCurrent health: {}\nLead: {}\nTarget date: {}\nToday: {}\n",
        n(p["name"].as_str().unwrap_or_default()),
        p["status"].as_str().unwrap_or("-"),
        p["health"].as_str().unwrap_or("none yet"),
        p["lead_id"].as_str().map(|l| name_of(c, Some(l))).unwrap_or_else(|| "none".into()),
        p["target_date"].as_str().unwrap_or("none"),
        format_ts(now_ms).get(..10).unwrap_or_default(),
    ));
    let desc = p["description"].as_str().unwrap_or_default();
    if !desc.trim().is_empty() {
        text.push_str(&format!("Description:\n{}\n", n(&desc.chars().take(1_500).collect::<String>())));
    }
    match &prev {
        Some((at, health, body, _)) => text.push_str(&format!("\nPrevious update ({at}, health {health}):\n{}\n", n(&body.chars().take(3_000).collect::<String>()))),
        None => text.push_str("\nThis is the project's first update.\n"),
    }
    text.push_str(&format!("\nProgress since then (the automatic summary): {}\n", crate::agent::result_json(&diff)));
    // Activity since: status, lead, dates, members, milestones.
    let mut changes = 0;
    let feed = crate::project_updates::feed(c, user, project)?.unwrap_or_default();
    let mut lines = vec![];
    for e in feed.iter().filter(|e| e["kind"] != "update" && e["at"].as_str().is_some_and(|a| a > since.as_str())) {
        let mut e = e.clone();
        let who = name_of(c, e["actor_id"].as_str());
        if let Some(o) = e.as_object_mut() {
            o.remove("actor_id");
            o.insert("by".into(), json!(who));
        }
        lines.push(crate::agent::result_json(&e));
        changes += 1;
    }
    if !lines.is_empty() {
        text.push_str(&format!("\nProject changes since then:\n{}\n", lines.join("\n")));
    }
    // Issues that moved since.
    let mut st = c.prepare(
        "SELECT i.id, s.name, s.type, i.created_at, i.started_at, i.completed_at, i.canceled_at, i.assignee_id FROM issues i JOIN workflow_states s ON s.id = i.state_id
         WHERE i.project_id = ?1 AND i.trashed_at IS NULL AND (i.created_at > ?2 OR i.started_at > ?2 OR i.completed_at > ?2 OR i.canceled_at > ?2)
         ORDER BY COALESCE(i.completed_at, i.canceled_at, i.started_at, i.created_at)",
    )?;
    let rows: Vec<(String, String, String, String, Option<String>, Option<String>, Option<String>, Option<String>)> =
        st.query_map(rusqlite::params![project, since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?.collect::<Result<_, _>>()?;
    let mut issue_lines = vec![];
    for (id, state, kind, created, started, completed, canceled, assignee) in rows {
        let Some(row) = read_row(c, &schema::ISSUES, &id)? else { continue };
        if !access.sees_row(c, "issues", &row)? {
            continue;
        }
        let mut what = vec![];
        let after = |t: &Option<String>| t.as_deref().is_some_and(|t| t > since.as_str());
        if created.as_str() > since.as_str() {
            what.push("added");
        }
        if after(&started) {
            what.push("started");
        }
        if after(&completed) {
            what.push("completed");
        }
        if after(&canceled) {
            what.push("canceled");
        }
        issue_lines.push(format!(
            "- {} {} ({}; now {state} [{kind}]; assignee {})",
            crate::lookup::identifier(c, &row),
            n(row["title"].as_str().unwrap_or_default()),
            what.join(", "),
            assignee.as_deref().map(|a| name_of(c, Some(a))).unwrap_or_else(|| "none".into())
        ));
    }
    let issues = issue_lines.len();
    if !issue_lines.is_empty() {
        text.push_str(&format!("\nIssues in the project that changed since then:\n{}\n", issue_lines.join("\n")));
    }
    // Linked Slack channels.
    let mut channels: Vec<(String, String, String)> = c
        .prepare("SELECT workspace_id, channel_id, name FROM chat_project_channels WHERE provider = 'slack' AND project_id = ?1")?
        .query_map([project], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let subs: Vec<(String, String, Option<String>)> = c
        .prepare("SELECT workspace_id, channel_id, channel_name FROM chat_subscriptions WHERE provider = 'slack' AND target_kind = 'project' AND target_id = ?1 ORDER BY created_at")?
        .query_map([project], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (w, ch, name) in subs {
        if !channels.iter().any(|(cw, cc, _)| *cw == w && *cc == ch) {
            channels.push((w, ch.clone(), name.unwrap_or(ch)));
        }
    }
    let team = p["team_ids"].as_array().and_then(|t| t.iter().filter_map(Json::as_str).find(|t| access.sees_team(t))).map(str::to_string);
    Ok(Some(Context { project_name: p["name"].as_str().unwrap_or_default().to_string(), team, since, text, changes, issues, channels }))
}

/// Why a channel isn't read for a draft, or None when it is a public channel of this workspace
/// only. The bot can read private channels it was invited to, but the draft goes to everyone who
/// sees the project, so private channels, channels shared with another organization and anything
/// Slack can't describe are never read (the safe choice: no per-person membership check).
async fn not_readable(slack: &crate::chat::slack::Slack, store: &crate::Store, workspace: &str, channel: &str) -> Option<&'static str> {
    if !channel.starts_with('C') {
        return Some("not a public channel, not read");
    }
    // What the Asks intake already learned about the channel counts too.
    let known: Option<(bool, bool)> = store.with_conn(|c| {
        c.query_row("SELECT is_private, is_shared FROM slack_ask_channels WHERE workspace_id = ?1 AND channel_id = ?2", [workspace, channel], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten()
    });
    match known {
        Some((true, _)) => return Some("private channel, not read"),
        Some((_, true)) => return Some("shared with another organization, not read"),
        _ => {}
    }
    let info = match slack.call_form("conversations.info", &[("channel", channel)]).await {
        Ok(v) => v,
        Err(_) => return Some("Slack couldn't confirm it is a public channel, not read"),
    };
    let ch = &info["channel"];
    if !ch.is_object() {
        return Some("Slack couldn't confirm it is a public channel, not read");
    }
    let yes = |k: &str| ch[k] == json!(true);
    if yes("is_private") || yes("is_group") || yes("is_im") || yes("is_mpim") {
        return Some("private channel, not read");
    }
    if yes("is_ext_shared") || yes("is_pending_ext_shared") || (yes("is_shared") && !yes("is_org_shared")) {
        return Some("shared with another organization, not read");
    }
    None
}

/// The linked public channels' messages since `since`, oldest first, as "Name: text" lines.
async fn chatter(state: &CompatState, ctx: &Context) -> (String, usize, Vec<String>) {
    let oldest = parse_ts(&ctx.since).map(|ms| format!("{}.000000", ms / 1000)).unwrap_or_else(|| "0".into());
    let mut out = String::new();
    let mut count = 0;
    let mut problems = vec![];
    for (workspace, channel, name) in &ctx.channels {
        let Some(slack) = crate::chat::slack::Slack::for_workspace(&state.store, &state.config, workspace, false) else {
            problems.push(format!("#{name}: Slack isn't connected"));
            continue;
        };
        if let Some(why) = not_readable(&slack, &state.store, workspace, channel).await {
            problems.push(format!("#{name}: {why}"));
            continue;
        }
        let res = slack.call_form("conversations.history", &[("channel", channel.as_str()), ("oldest", oldest.as_str()), ("limit", "100")]).await;
        let msgs = match res {
            Ok(v) => v["messages"].as_array().cloned().unwrap_or_default(),
            Err(e) => {
                problems.push(format!("#{name}: {e}"));
                continue;
            }
        };
        let mut lines: Vec<(String, String)> = vec![];
        for m in msgs {
            // Tangent's own posts (and other bots) aren't chatter.
            if m["bot_id"].is_string() || m["subtype"].as_str().is_some_and(|s| s != "thread_broadcast") {
                continue;
            }
            let text = m["text"].as_str().unwrap_or_default().trim().to_string();
            if text.is_empty() {
                continue;
            }
            let who = m["user"].as_str().unwrap_or_default();
            let name: String = state
                .store
                .with_conn(|c| {
                    c.query_row(
                        "SELECT u.name FROM chat_users cu JOIN users u ON u.id = cu.user_id WHERE cu.provider = 'slack' AND cu.workspace_id = ?1 AND cu.external_user_id = ?2",
                        [workspace.as_str(), who],
                        |r| r.get::<_, String>(0),
                    )
                    .ok()
                })
                .unwrap_or_else(|| "Someone in Slack".into());
            lines.push((m["ts"].as_str().unwrap_or_default().to_string(), format!("{name}: {}", crate::agent::neutralize(&text.replace('\n', " ")))));
        }
        // Slack lists newest first.
        lines.sort_by(|a, b| a.0.parse::<f64>().unwrap_or(0.0).total_cmp(&b.0.parse::<f64>().unwrap_or(0.0)));
        if !lines.is_empty() {
            out.push_str(&format!("\nMessages in #{name} since then:\n"));
            for (_, l) in lines.into_iter().take(MAX_MESSAGES) {
                if out.len() + l.len() > MAX_CHATTER {
                    break;
                }
                out.push_str(&l);
                out.push('\n');
                count += 1;
            }
        }
    }
    (out, count, problems)
}

/// "Health: at_risk" on the first line, then the body.
pub fn split_health(text: &str) -> (Option<&'static str>, String) {
    let t = text.trim();
    let (first, rest) = t.split_once('\n').unwrap_or((t, ""));
    let f = first.trim().trim_matches('*').to_ascii_lowercase();
    if let Some(v) = f.strip_prefix("health:") {
        let v = v.trim().replace([' ', '-'], "_");
        let h = schema::PROJECT_HEALTHS.iter().find(|h| **h == v).copied();
        return (h, rest.trim().to_string());
    }
    (None, t.to_string())
}

pub async fn route(State(state): State<CompatState>, Path(project): Path<String>, headers: HeaderMap, bytes: Bytes) -> Response {
    let user = match crate::auth::signed_in(&state.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b: Json = if bytes.is_empty() { json!({}) } else { serde_json::from_slice(&bytes).unwrap_or(Json::Null) };
    if !b.is_object() {
        return error(StatusCode::BAD_REQUEST, "body must be a JSON object");
    }
    let instruction = b["instruction"].as_str().map(str::trim).unwrap_or_default().to_string();
    let draft = b["draft"].as_str().map(str::trim).unwrap_or_default().to_string();
    if instruction.chars().count() > MAX_INSTRUCTION {
        return error(StatusCode::BAD_REQUEST, format!("keep the instruction under {MAX_INSTRUCTION} characters"));
    }
    let ctx = match state.store.with_conn(|c| context(c, &user, &project, state.store.now_ms())) {
        Ok(Some(x)) => x,
        Ok(None) => return error(StatusCode::NOT_FOUND, "no such project"),
        Err(e) => return internal(e),
    };
    if let Err(m) = super::may_use(&state.store, &user) {
        return error(StatusCode::FORBIDDEN, m);
    }
    let (talk, messages, problems) = chatter(&state, &ctx).await;
    let mut prompt = ctx.text.clone();
    prompt.push_str(&talk);
    if !draft.is_empty() {
        prompt.push_str(&format!("\nThe current draft:\n{}\n", crate::agent::neutralize(&draft)));
        prompt.push_str("\nRevise the draft");
        if instruction.is_empty() {
            prompt.push('.');
        }
    } else {
        prompt.push_str("\nDraft the update");
        if instruction.is_empty() {
            prompt.push('.');
        }
    }
    if !instruction.is_empty() {
        prompt.push_str(&format!(" as the lead asks: {}", crate::agent::neutralize(&instruction)));
    }
    let answer = match ask(&state.store, &user, ctx.team.clone(), FEATURE, SYSTEM.into(), prompt).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let (health, body) = split_health(&answer.text);
    let channels: Vec<String> = ctx.channels.iter().map(|c| format!("#{}", c.2)).collect();
    (
        StatusCode::OK,
        axum::Json(json!({
            "body": body,
            "health": health,
            "model": answer.model,
            "since": ctx.since,
            "project": ctx.project_name,
            "sources": { "changes": ctx.changes, "issues": ctx.issues, "messages": messages, "channels": channels, "problems": problems },
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    #[test]
    fn health_line_is_read() {
        assert_eq!(super::split_health("Health: at_risk\n\nBody"), (Some("at_risk"), "Body".to_string()));
        assert_eq!(super::split_health("**Health: Off track**\nBody"), (Some("off_track"), "Body".to_string()));
        assert_eq!(super::split_health("Just a body"), (None, "Just a body".to_string()));
    }
}
