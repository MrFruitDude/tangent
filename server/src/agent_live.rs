//! What a person's agents are working on right now, for each agent's page.
//!
//! Two sources:
//! - The agent itself says in one line what it works on (`set_status`, for every MCP client).
//!   Each of its calls shows that it is still there. One row per agent (`agent_status`), changed
//!   in place: nothing goes through the op log, so history does not grow with it.
//! - A reporter on the person's computer reads the log their agent program writes there anyway,
//!   and sends the latest thoughts and steps (`tangent/live` on `/mcp`). Agents spend nothing
//!   on it. It sends them only while someone has that agent's page open: the page asks here
//!   with a long poll, and the reporter hears from its own long poll who is watched.
//!
//! Everyone in the workspace but guests sees them. They are never written down: they stay in
//! memory, and are dropped once nobody watches.

use crate::agent_identity::{Writer, line};
use crate::store::Store;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub const TOOL: &str = "set_status";
/// The reporter's method on `/mcp`. Not a tool: agents never see it.
pub const REPORT: &str = "tangent/live";

const MAX_TEXT: usize = 160;
/// One thought or step.
const MAX_STEP: usize = 600;
const MAX_STEPS: usize = 8;
const MAX_REPORTS: usize = 50;
const KINDS: &[&str] = &["thought", "edit", "run", "read", "search", "message", "other"];
/// How long one question waits for news.
const WAIT: Duration = Duration::from_secs(25);
/// A page asks again right after each answer. After this long without a question it is closed.
const WATCHED_MS: i64 = 40_000;
/// An agent not heard from for this long is no longer called working. A model can think for
/// minutes between two calls.
const PRESENT_MS: i64 = 5 * 60_000;
/// The same with a reporter, which would have told.
const REPORTED_MS: i64 = 90_000;
/// How often an agent's last sign of life is written down.
const NOTE_MS: i64 = 60_000;
/// Still working this long after it said that it waits: it got its answer.
const ANSWERED_MS: i64 = 20_000;

pub fn migrate(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_status (
           agent_id TEXT PRIMARY KEY REFERENCES agent_identities(id) ON DELETE CASCADE,
           text TEXT,
           issue_id TEXT,
           state TEXT NOT NULL DEFAULT 'idle',
           since_ms INTEGER NOT NULL DEFAULT 0,
           seen_ms INTEGER NOT NULL DEFAULT 0
         );",
    )
}

#[derive(Default)]
struct Now {
    owner: String,
    /// Goes up with every change a page would show.
    version: u64,
    seen_ms: i64,
    /// When `seen_ms` was last written down.
    noted_ms: i64,
    watched_until_ms: i64,
    /// From the reporter.
    reported_ms: i64,
    working: bool,
    branch: Option<String>,
    steps: Vec<Json>,
}

pub struct Live {
    agents: Mutex<HashMap<String, Now>>,
    changed: tokio::sync::watch::Sender<()>,
}

impl Default for Live {
    fn default() -> Self {
        Self { agents: Mutex::default(), changed: tokio::sync::watch::channel(()).0 }
    }
}

impl Live {
    fn agents(&self) -> MutexGuard<'_, HashMap<String, Now>> {
        self.agents.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn tell(&self) {
        self.changed.send_replace(());
    }

    /// Thoughts nobody watches go.
    fn forget(agents: &mut HashMap<String, Now>, now: i64) {
        for a in agents.values_mut().filter(|a| a.watched_until_ms < now) {
            a.steps.clear();
            a.branch = None;
        }
    }

    /// The agents of `owner` whose page someone has open, in a fixed order.
    fn watched(&self, owner: &str, now: i64) -> Vec<String> {
        let mut agents = self.agents();
        Self::forget(&mut agents, now);
        let mut ids: Vec<String> = agents.iter().filter(|(_, a)| a.owner == owner && a.watched_until_ms >= now).map(|(id, _)| id.clone()).collect();
        ids.sort();
        ids
    }
}

/// `agent` made a call: it is there.
pub fn seen(store: &Store, agent: &Writer) {
    let now = store.now_ms();
    let note = {
        let mut agents = store.live.agents();
        let a = agents.entry(agent.id.clone()).or_default();
        a.owner.clone_from(&agent.owner);
        let back = now - a.seen_ms > PRESENT_MS;
        a.seen_ms = now;
        if back {
            a.version += 1;
        }
        let note = back || now - a.noted_ms >= NOTE_MS;
        if note {
            a.noted_ms = now;
        }
        if back {
            store.live.tell();
        }
        note
    };
    if note {
        let _ = store.with_conn(|c| {
            c.execute("INSERT INTO agent_status (agent_id, seen_ms) VALUES (?1, ?2) ON CONFLICT (agent_id) DO UPDATE SET seen_ms = max(seen_ms, excluded.seen_ms)", params![agent.id, now])
        });
    }
}

// ---- what the agent says ----------------------------------------------------------------------

pub fn tool() -> Json {
    json!({
        "name": TOOL,
        "description": "Say in one line what you are working on now. It is shown on your page. Call it when you start a task, when the task changes, when you need your person (state waiting) and when you are done (state done). Not for every step.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "text": { "type": "string", "description": format!("What you are doing, in plain words, such as 'Finding out why sync drops edits'. When waiting: what you need. Everyone in the workspace can read it, so no keys and nothing private. Up to {MAX_TEXT} characters.") },
                "issue": { "type": "string", "description": "The issue it is about, such as TNG-12." },
                "state": { "type": "string", "enum": ["working", "waiting", "done"], "description": "working (the default), waiting for your person, or done." },
            },
        },
        "annotations": { "title": "Say what you are working on", "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
    })
}

/// `issue` finds an issue the caller sees and gives its id.
pub(crate) fn set_status(store: &Store, agent: &Writer, args: &Map<String, Json>, issue: impl FnOnce(&Connection, &str) -> Result<String, String>) -> Result<Json, String> {
    let state = match args.get("state").and_then(Json::as_str).unwrap_or("working") {
        "working" => "working",
        "waiting" => "waiting",
        "done" => "idle",
        _ => return Err("state must be working, waiting or done".into()),
    };
    let text = line(args, "text", MAX_TEXT)?.flatten();
    if text.is_none() && state != "idle" {
        return Err("text is required: say in one line what you are working on, or what you need".into());
    }
    let now = store.now_ms();
    store.with_conn(|c| {
        let known = crate::agent_teams::introduced(c, &agent.id).map_err(|e| e.to_string())?;
        if !known {
            return Err("your page needs to know who you are. Call introduce_yourself first, then pass the id it returns as `agent`".to_string());
        }
        let issue = match args.get("issue").and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty()) {
            Some(r) => Some(issue(c, r)?),
            None => None,
        };
        // Done keeps what it was about: the page then says what the agent did last. The time
        // counts from when the state began, so a repeated status doesn't start it again.
        c.execute(
            "INSERT INTO agent_status (agent_id, text, issue_id, state, since_ms, seen_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT (agent_id) DO UPDATE SET
               since_ms = CASE WHEN state = excluded.state AND (excluded.text IS NULL OR text IS excluded.text) THEN since_ms ELSE excluded.since_ms END,
               issue_id = CASE WHEN excluded.text IS NULL THEN coalesce(excluded.issue_id, issue_id) ELSE excluded.issue_id END,
               text = coalesce(excluded.text, text),
               state = excluded.state,
               seen_ms = excluded.seen_ms",
            params![agent.id, text, issue, state, now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })?;
    {
        let mut agents = store.live.agents();
        let a = agents.entry(agent.id.clone()).or_default();
        a.owner.clone_from(&agent.owner);
        (a.seen_ms, a.noted_ms) = (now, now);
        a.version += 1;
    }
    store.live.tell();
    Ok(json!({ "text": text, "state": args.get("state").and_then(Json::as_str).unwrap_or("working") }))
}

// ---- what the page asks -----------------------------------------------------------------------

pub fn router(store: Arc<Store>) -> Router {
    Router::new().route("/api/agents/{id}/now", get(get_now)).with_state(store)
}

#[derive(serde::Deserialize)]
struct Ask {
    /// The version the page has: the answer waits for a newer one.
    after: Option<u64>,
}

async fn get_now(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>, Query(q): Query<Ask>) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let mut changed = store.live.changed.subscribe();
    let until = tokio::time::Instant::now() + WAIT;
    loop {
        // Marked as seen before looking, so that a change in between still wakes.
        changed.borrow_and_update();
        let now = match store.with_conn(|c| view(&store, c, &user, &id)) {
            Ok(Some(v)) => v,
            Ok(None) => return crate::auth::error(StatusCode::NOT_FOUND, "no agent matches that"),
            Err(e) => return crate::auth::internal(e),
        };
        if q.after != now["version"].as_u64() || tokio::time::timeout_at(until, changed.changed()).await.is_err() {
            return crate::auth::reply(StatusCode::OK, now);
        }
    }
}

/// What `viewer` gets to see of `agent` now; `None` for guests and for an agent there isn't.
fn view(store: &Store, c: &Connection, viewer: &str, agent: &str) -> rusqlite::Result<Option<Json>> {
    let access = crate::access::Access::for_user(c, viewer)?;
    let owner: Option<String> = c.query_row("SELECT owner_id FROM agent_identities WHERE id = ?1", [agent], |r| r.get(0)).optional()?;
    let Some(owner) = owner.filter(|_| !access.guest) else { return Ok(None) };
    let saved: Option<(Option<String>, Option<String>, String, i64, i64)> = c
        .query_row("SELECT text, issue_id, state, since_ms, seen_ms FROM agent_status WHERE agent_id = ?1", [agent], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .optional()?;
    let (text, issue, said, since, noted) = saved.unwrap_or((None, None, "idle".into(), 0, 0));
    let issue = match issue {
        Some(id) => crate::store::read_row(c, crate::schema::entity("issues").expect("issues"), &id)?.filter(|i| !i["trashed_at"].is_string()),
        None => None,
    };
    let issue = match issue {
        Some(row) if access.sees_row(c, "issues", &row)? => row["id"].clone(),
        _ => Json::Null,
    };
    let now = store.now_ms();
    let mut agents = store.live.agents();
    Live::forget(&mut agents, now);
    let a = agents.entry(agent.to_string()).or_default();
    a.owner = owner;
    let opened = a.watched_until_ms < now;
    a.watched_until_ms = now + WATCHED_MS;
    if opened {
        store.live.tell(); // the reporter waits to hear who is watched
    }
    let reported = now - a.reported_ms < REPORTED_MS;
    let seen = a.seen_ms.max(noted).max(if a.working { a.reported_ms } else { 0 });
    let state = match said.as_str() {
        // It asked and stopped. Working again without a new line means it got its answer.
        "waiting" if !(reported && a.working && a.reported_ms > since + ANSWERED_MS) => "waiting",
        _ if reported => if a.working { "working" } else { "idle" },
        "idle" => "idle",
        _ if now - seen < PRESENT_MS => "working",
        _ => "idle",
    };
    let time = |ms: i64| if ms > 0 { json!(crate::time::format_ts(ms)) } else { Json::Null };
    Ok(Some(json!({
        "version": a.version, "state": state, "text": text, "issue_id": issue, "since": time(since), "seen_at": time(seen),
        "branch": a.branch, "steps": a.steps,
    })))
}

// ---- what the reporter sends ------------------------------------------------------------------

/// `{"reports": [{agent, working, branch?, steps: [{kind, text, at}]}], "watched": [...]}`.
/// Takes the reports, then answers `{"watched": [agent ids]}`: at once when that differs from the
/// `watched` it was given or there were reports, else when it changes, after 25 seconds at most.
pub async fn report(store: &Store, owner: &str, params: &Json) -> Result<Json, String> {
    let reports = params["reports"].as_array().cloned().unwrap_or_default();
    if reports.len() > MAX_REPORTS {
        return Err(format!("at most {MAX_REPORTS} reports at once"));
    }
    let known: Option<Vec<String>> = params["watched"].as_array().map(|w| {
        let mut ids: Vec<String> = w.iter().filter_map(|i| i.as_str().map(str::to_string)).collect();
        ids.sort();
        ids
    });
    for r in &reports {
        take(store, owner, r)?;
    }
    let mut changed = store.live.changed.subscribe();
    let until = tokio::time::Instant::now() + WAIT;
    loop {
        changed.borrow_and_update();
        let watched = store.live.watched(owner, store.now_ms());
        if !reports.is_empty() || known.as_ref() != Some(&watched) || tokio::time::timeout_at(until, changed.changed()).await.is_err() {
            return Ok(json!({ "watched": watched }));
        }
    }
}

fn take(store: &Store, owner: &str, r: &Json) -> Result<(), String> {
    let agent = crate::agent_identity::resolve(store, owner, r["agent"].as_str().unwrap_or_default())?;
    let clean = |v: &Json, max: usize| {
        let t: String = v.as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
        if crate::agent_apps::board::has_key(&t) { "Not shown: it contained a key or password".to_string() } else { t.chars().take(max).collect() }
    };
    let steps: Vec<Json> = r["steps"]
        .as_array()
        .map(|all| &all[all.len().saturating_sub(MAX_STEPS)..])
        .unwrap_or_default()
        .iter()
        .filter_map(|s| {
            let text = clean(&s["text"], MAX_STEP);
            let kind = s["kind"].as_str().filter(|k| KINDS.contains(k)).unwrap_or("other");
            let at = crate::time::parse_ts(s["at"].as_str()?)?;
            (!text.is_empty()).then(|| json!({ "kind": kind, "text": text, "at": crate::time::format_ts(at) }))
        })
        .collect();
    let branch = Some(clean(&r["branch"], 120)).filter(|b| !b.is_empty());
    let now = store.now_ms();
    let mut agents = store.live.agents();
    let a = agents.entry(agent.id.clone()).or_default();
    a.owner = agent.owner;
    let working = r["working"].as_bool() == Some(true);
    let watched = a.watched_until_ms >= now;
    // Without anyone watching, that it works is all that is kept.
    let (steps, branch) = if watched { (steps, branch) } else { (vec![], None) };
    if a.working != working || a.steps != steps || a.branch != branch {
        a.version += 1;
    }
    (a.working, a.steps, a.branch, a.reported_ms) = (working, steps, branch, now);
    drop(agents);
    store.live.tell();
    Ok(())
}
