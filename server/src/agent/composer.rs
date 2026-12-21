//! The agent project composer (AI-59): shape a new project with the agent before it exists.
//!
//! - **Draft.** `agent_project_drafts` holds one person's project in the making: name, brief,
//!   plan, teams, target date and milestones. It is private to its owner and saved on every edit
//!   (`PUT /api/agent/project-drafts/{id}`, which the Mac composer calls as you type), so it is
//!   there when you come back.
//! - **The agent.** A chat whose context is the draft (`{kind: "project_draft", id}`) sees the
//!   draft's current text in its prompt and gets the `update_project_draft` tool. It pulls in
//!   workspace context with its other tools (projects, issues, documents, people) and writes the
//!   brief and plan into the draft as the person. Every change streams to the owner as a `draft`
//!   event.
//! - **Publish.** `POST /api/agent/project-drafts/{id}/publish` creates the project (the brief and
//!   plan as its description) and its milestones through `Store::mutate` as the person, in one
//!   batch, and retires the draft. Nothing exists in the workspace before that.

use super::{St, body_json, emit};
use crate::Store;
use crate::auth::{error, internal};
use crate::store::Mutation;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get as get_route, post};
use axum::{Json, body::Bytes};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json_, json};

pub const KIND: &str = "project_draft";
const MAX_TEXT: usize = 40_000;
const MAX_MILESTONES: usize = 20;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_project_drafts (
            id TEXT PRIMARY KEY, user_id TEXT NOT NULL, chat_id TEXT, name TEXT NOT NULL DEFAULT '', brief TEXT NOT NULL DEFAULT '',
            plan TEXT NOT NULL DEFAULT '', team_ids TEXT NOT NULL DEFAULT '[]', milestones TEXT NOT NULL DEFAULT '[]', target_date TEXT,
            project_id TEXT, created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS agent_project_drafts_user ON agent_project_drafts (user_id, updated_ms);",
    )
}

fn draft_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Json_> {
    let parse = |s: String| serde_json::from_str::<Json_>(&s).unwrap_or(json!([]));
    Ok(json!({
        "id": r.get::<_, String>(0)?, "chat_id": r.get::<_, Option<String>>(1)?, "name": r.get::<_, String>(2)?, "brief": r.get::<_, String>(3)?,
        "plan": r.get::<_, String>(4)?, "team_ids": parse(r.get(5)?), "milestones": parse(r.get(6)?), "target_date": r.get::<_, Option<String>>(7)?,
        "project_id": r.get::<_, Option<String>>(8)?, "created_at": crate::time::format_ts(r.get(9)?), "updated_at": crate::time::format_ts(r.get(10)?),
    }))
}

const COLUMNS: &str = "id, chat_id, name, brief, plan, team_ids, milestones, target_date, project_id, created_ms, updated_ms";

/// `user`'s draft `id`, published or not; someone else's reads as missing.
pub fn get(c: &Connection, user: &str, id: &str) -> rusqlite::Result<Option<Json_>> {
    c.query_row(&format!("SELECT {COLUMNS} FROM agent_project_drafts WHERE id = ?1 AND user_id = ?2"), [id, user], draft_json).optional()
}

/// The draft as the agent's prompt sees it.
pub fn describe(c: &Connection, user: &str, id: &str) -> Option<String> {
    let d = get(c, user, id).ok()??;
    if d["project_id"].is_string() {
        return None;
    }
    let n = super::neutralize;
    let teams: Vec<String> = d["team_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| c.query_row("SELECT key FROM teams WHERE id = ?1", [t.as_str().unwrap_or_default()], |r| r.get::<_, String>(0)).ok())
        .collect();
    let milestones: Vec<String> = d["milestones"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| format!("- {}{}", n(m["name"].as_str().unwrap_or_default()), m["target_date"].as_str().map(|t| format!(" (target {t})")).unwrap_or_default()))
        .collect();
    let empty = |s: &str| if s.trim().is_empty() { "(empty)".to_string() } else { n(s) };
    Some(format!(
        "a new project they are shaping with you (a draft, not created yet; publish is their call). Write the brief and the plan into it with \
         update_project_draft; pull in what you need from the workspace first. Draft now:\nName: {}\nTeams: {}\nTarget date: {}\nBrief:\n{}\nPlan:\n{}\nMilestones:\n{}\n",
        empty(d["name"].as_str().unwrap_or_default()),
        if teams.is_empty() { "none".into() } else { teams.join(", ") },
        d["target_date"].as_str().unwrap_or("none"),
        super::tools::clip(&empty(d["brief"].as_str().unwrap_or_default()), 6000),
        super::tools::clip(&empty(d["plan"].as_str().unwrap_or_default()), 8000),
        if milestones.is_empty() { "none".into() } else { milestones.join("\n") },
    ))
}

/// Apply the fields in `b` to `user`'s unpublished draft `id`. Teams are checked against what
/// `user` sees; `teams` (keys or names) is accepted beside `team_ids` for the agent.
pub fn apply(store: &Store, user: &str, id: &str, b: &Map<String, Json_>) -> Result<Json_, String> {
    let now = store.now_ms();
    let d = store.with_conn(|c| -> Result<Json_, String> {
        let before = get(c, user, id).map_err(|e| e.to_string())?.ok_or("no such project draft")?;
        if before["project_id"].is_string() {
            return Err("this draft was already published".into());
        }
        let mut sets: Vec<(&str, rusqlite::types::Value)> = vec![];
        for k in ["name", "brief", "plan"] {
            if let Some(v) = b.get(k) {
                let s = v.as_str().ok_or(format!("{k} must be text"))?;
                if s.chars().count() > MAX_TEXT {
                    return Err(format!("{k} is too long"));
                }
                sets.push((k, rusqlite::types::Value::Text(if k == "name" { s.trim().to_string() } else { s.to_string() })));
            }
        }
        let access = crate::access::Access::for_user(c, user).map_err(|e| e.to_string())?;
        let mut team_ids: Option<Vec<String>> = None;
        if let Some(list) = b.get("team_ids").or_else(|| b.get("teams")) {
            let list = list.as_array().ok_or("teams must be a list")?;
            let mut ids = vec![];
            for t in list {
                let t = t.as_str().ok_or("teams must be a list of team keys")?;
                let row = crate::lookup::team(c, t)?;
                if !access.sees_row(c, "teams", &row).map_err(|e| e.to_string())? {
                    return Err("no team matches that".into());
                }
                ids.push(row["id"].as_str().unwrap_or_default().to_string());
            }
            team_ids = Some(ids);
        }
        if let Some(ids) = team_ids {
            sets.push(("team_ids", rusqlite::types::Value::Text(json!(ids).to_string())));
        }
        if let Some(v) = b.get("target_date") {
            let d = match v {
                Json_::Null => None,
                Json_::String(s) if s.trim().is_empty() => None,
                Json_::String(s) if valid_date(s.trim()) => Some(s.trim().to_string()),
                _ => return Err("target_date must be a date like 2027-03-31".into()),
            };
            sets.push(("target_date", d.map_or(rusqlite::types::Value::Null, rusqlite::types::Value::Text)));
        }
        if let Some(v) = b.get("milestones") {
            let list = v.as_array().ok_or("milestones must be a list")?;
            if list.len() > MAX_MILESTONES {
                return Err(format!("at most {MAX_MILESTONES} milestones"));
            }
            let mut out = vec![];
            for m in list {
                let name = m["name"].as_str().or(m.as_str()).map(str::trim).filter(|n| !n.is_empty()).ok_or("each milestone needs a name")?;
                let target = m["target_date"].as_str().map(str::trim).filter(|t| !t.is_empty());
                if target.is_some_and(|t| !valid_date(t)) {
                    return Err("a milestone's target_date must be a date like 2027-03-31".into());
                }
                out.push(json!({ "name": name, "target_date": target }));
            }
            sets.push(("milestones", rusqlite::types::Value::Text(json!(out).to_string())));
        }
        if sets.is_empty() {
            return Ok(before);
        }
        let sql = format!("UPDATE agent_project_drafts SET {}, updated_ms = ?1 WHERE id = ?2", sets.iter().enumerate().map(|(i, (k, _))| format!("{k} = ?{}", i + 3)).collect::<Vec<_>>().join(", "));
        let mut values: Vec<rusqlite::types::Value> = vec![now.into(), id.to_string().into()];
        values.extend(sets.into_iter().map(|(_, v)| v));
        c.execute(&sql, rusqlite::params_from_iter(values)).map_err(|e| e.to_string())?;
        get(c, user, id).map_err(|e| e.to_string())?.ok_or_else(|| "no such project draft".into())
    })?;
    emit(store, user, json!({ "type": "draft", "draft": d }));
    Ok(d)
}

fn valid_date(d: &str) -> bool {
    d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-' && d.chars().filter(char::is_ascii_digit).count() == 8
}

/// Link a chat to `user`'s draft when it has none yet (the composer's first message).
pub fn attach_chat(c: &Connection, user: &str, draft: &str, chat: &str) -> rusqlite::Result<()> {
    c.execute("UPDATE agent_project_drafts SET chat_id = ?3 WHERE id = ?1 AND user_id = ?2 AND chat_id IS NULL", params![draft, user, chat]).map(|_| ())
}

/// The agent's `update_project_draft` tool spec.
pub fn tool_spec() -> Json_ {
    let s = |d: &str| json!({ "type": "string", "description": d });
    json!({ "name": "update_project_draft", "description": "Write into the project draft the person is shaping with you. Only the fields you pass change; brief and plan are Markdown and replace the old text.", "inputSchema": { "type": "object", "properties": {
        "name": s("Project name."), "brief": s("The brief: problem, goal, scope, success measures."), "plan": s("The plan: phases and steps, in Markdown."),
        "teams": { "type": "array", "items": { "type": "string" }, "description": "Team keys or names." },
        "target_date": s("YYYY-MM-DD."),
        "milestones": { "type": "array", "items": { "type": "object", "properties": { "name": s("Milestone name."), "target_date": s("YYYY-MM-DD.") }, "required": ["name"] }, "description": "The milestones, replacing the old list." }
    } } })
}

/// Publish `user`'s draft: the project and its milestones, created as them. Returns the project id.
pub fn publish(store: &Store, user: &str, id: &str) -> Result<String, (StatusCode, String)> {
    let d = store.with_conn(|c| get(c, user, id)).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?.ok_or((StatusCode::NOT_FOUND, "no such project draft".to_string()))?;
    if d["project_id"].is_string() {
        return Err((StatusCode::CONFLICT, "this draft was already published".into()));
    }
    let name = d["name"].as_str().unwrap_or_default().trim().to_string();
    if name.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "give the project a name before publishing".into()));
    }
    let brief = d["brief"].as_str().unwrap_or_default().trim();
    let plan = d["plan"].as_str().unwrap_or_default().trim();
    let description = match (brief.is_empty(), plan.is_empty()) {
        (true, true) => String::new(),
        (false, true) => brief.to_string(),
        (true, false) => format!("## Plan\n\n{plan}"),
        (false, false) => format!("{brief}\n\n## Plan\n\n{plan}"),
    };
    let project = uuid::Uuid::new_v4().to_string();
    let mut data = Map::new();
    data.insert("name".into(), json!(name));
    data.insert("description".into(), json!(description));
    data.insert("status".into(), json!("planned"));
    data.insert("team_ids".into(), d["team_ids"].clone());
    data.insert("lead_id".into(), json!(user));
    if d["target_date"].is_string() {
        data.insert("target_date".into(), d["target_date"].clone());
    }
    let mut batch = vec![Mutation { mutation_id: None, entity: "projects".into(), id: project.clone(), kind: "create".into(), data }];
    for (i, m) in d["milestones"].as_array().into_iter().flatten().enumerate() {
        let mut md = Map::new();
        md.insert("project_id".into(), json!(project));
        md.insert("name".into(), m["name"].clone());
        md.insert("sort_order".into(), json!(i as f64 + 1.0));
        if m["target_date"].is_string() {
            md.insert("target_date".into(), m["target_date"].clone());
        }
        batch.push(Mutation { mutation_id: None, entity: "milestones".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data: md });
    }
    store.mutate(user, None, &batch).map_err(|e| (StatusCode::BAD_REQUEST, e.message))?;
    let now = store.now_ms();
    let _ = store.with_conn(|c| c.execute("UPDATE agent_project_drafts SET project_id = ?2, updated_ms = ?3 WHERE id = ?1", params![id, project, now]));
    if let Ok(Some(d)) = store.with_conn(|c| get(c, user, id)) {
        emit(store, user, json!({ "type": "draft", "draft": d }));
    }
    Ok(project)
}

// ---- HTTP -----------------------------------------------------------------------------------------

pub(super) fn routes() -> Router<St> {
    Router::new()
        .route("/api/agent/project-drafts", get_route(list).post(create))
        .route("/api/agent/project-drafts/{id}", get_route(get_one).put(put_one).delete(delete_one))
        .route("/api/agent/project-drafts/{id}/publish", post(publish_one))
}

/// `GET /api/agent/project-drafts`: the caller's unpublished drafts, newest first.
async fn list(State(st): State<St>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let r = st.store.with_conn(|c| -> rusqlite::Result<Vec<Json_>> {
        c.prepare(&format!("SELECT {COLUMNS} FROM agent_project_drafts WHERE user_id = ?1 AND project_id IS NULL ORDER BY updated_ms DESC LIMIT 100"))?.query_map([&user], draft_json)?.collect()
    });
    match r {
        Ok(v) => Json(json!({ "drafts": v })).into_response(),
        Err(e) => internal(e),
    }
}

/// `POST /api/agent/project-drafts {name?, brief?, team_ids?, …}`: a new, empty or seeded draft.
async fn create(State(st): State<St>, headers: HeaderMap, bytes: Bytes) -> Response {
    let user = match super::agent_user(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b = match body_json(&bytes) {
        Ok(Json_::Object(b)) => b,
        Ok(_) => return error(StatusCode::BAD_REQUEST, "send a JSON object"),
        Err(r) => return r,
    };
    let id = uuid::Uuid::new_v4().to_string();
    let now = st.store.now_ms();
    if let Err(e) = st.store.with_conn(|c| c.execute("INSERT INTO agent_project_drafts (id, user_id, created_ms, updated_ms) VALUES (?1, ?2, ?3, ?3)", params![id, user, now])) {
        return internal(e);
    }
    match apply(&st.store, &user, &id, &b) {
        Ok(d) => (StatusCode::CREATED, Json(d)).into_response(),
        Err(m) => {
            let _ = st.store.with_conn(|c| c.execute("DELETE FROM agent_project_drafts WHERE id = ?1", [&id]));
            error(StatusCode::BAD_REQUEST, m)
        }
    }
}

async fn get_one(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match st.store.with_conn(|c| get(c, &user, &id)) {
        Ok(Some(d)) => Json(d).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "no such project draft"),
        Err(e) => internal(e),
    }
}

/// `PUT /api/agent/project-drafts/{id}`: autosave the fields sent.
async fn put_one(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b = match body_json(&bytes) {
        Ok(Json_::Object(b)) => b,
        Ok(_) => return error(StatusCode::BAD_REQUEST, "send a JSON object"),
        Err(r) => return r,
    };
    match apply(&st.store, &user, &id, &b) {
        Ok(d) => Json(d).into_response(),
        Err(m) if m == "no such project draft" => error(StatusCode::NOT_FOUND, m),
        Err(m) => error(StatusCode::BAD_REQUEST, m),
    }
}

async fn delete_one(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match st.store.with_conn(|c| c.execute("DELETE FROM agent_project_drafts WHERE id = ?1 AND user_id = ?2", [&id, &user])) {
        Ok(0) => error(StatusCode::NOT_FOUND, "no such project draft"),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}

/// `POST /api/agent/project-drafts/{id}/publish`: create the project; answers `{project_id}`.
async fn publish_one(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match publish(&st.store, &user, &id) {
        Ok(p) => (StatusCode::CREATED, Json(json!({ "project_id": p }))).into_response(),
        Err((StatusCode::INTERNAL_SERVER_ERROR, m)) => internal(m),
        Err((s, m)) => error(s, m),
    }
}
