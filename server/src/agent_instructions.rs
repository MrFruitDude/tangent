//! Agent instructions and agent members of projects and initiatives.
//!
//! - **Instructions** (`agent_instructions` on `projects` and `initiatives`): one Markdown text per
//!   project and per initiative, shown as `AGENTS.md`. It is a field of the row, so it syncs, and
//!   whoever may edit the project may edit it. At most [`MAX_CHARS`] characters, and never a key or
//!   password. Every save keeps a version (`agent_instruction_versions`, the last [`KEPT`] each),
//!   read with `GET /api/{projects|initiatives}/{id}/instructions`.
//! - **Who gets them**: an agent that reads or takes an issue, joins the project or initiative, or
//!   is given work on one of its issues ([`of_issue`], [`of_project`], [`of_initiative`]).
//!   Initiatives come first, outermost first, then the project, so that the nearest text is read
//!   last. A reader only gets what it may see.
//! - **Members**: `member_ids` lists people. `agent_ids` lists agents: a person's agents
//!   (`agent_identity.rs`) and installed agents (`users.agent`). They never mix.

use crate::access::{Access, rows_for};
use crate::initiatives::INITIATIVES;
use crate::schema;
use crate::store::{Ctx, Mutation, MutationError, Store, fail};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;

/// The name the text goes by everywhere.
pub const FILE: &str = "AGENTS.md";
/// About 4,000 tokens: every agent that takes an issue reads the whole text.
pub const MAX_CHARS: usize = 16_000;
/// Versions kept per project or initiative.
pub const KEPT: i64 = 50;
const MAX_AGENTS: usize = 1_000;
/// The line under the name of a project or initiative.
const MAX_SUMMARY: usize = 255;

pub fn migrate(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_instruction_versions (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           place TEXT NOT NULL,
           place_id TEXT NOT NULL,
           body TEXT NOT NULL,
           user_id TEXT,
           agent_id TEXT,
           created_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS agent_instruction_versions_place ON agent_instruction_versions(place, place_id, id);",
    )
}

/// The columns `initiatives` gains (`initiatives::migrate`; `projects` has them in `ADDED_COLUMNS`).
pub(crate) fn migrate_initiatives(c: &Connection) -> rusqlite::Result<()> {
    for (column, decl) in [("summary", "TEXT NOT NULL DEFAULT ''"), ("agent_instructions", "TEXT NOT NULL DEFAULT ''"), ("member_ids", "TEXT NOT NULL DEFAULT '[]'"), ("agent_ids", "TEXT NOT NULL DEFAULT '[]'")] {
        let has: i64 = c.query_row("SELECT COUNT(*) FROM pragma_table_info('initiatives') WHERE name = ?1", [column], |r| r.get(0))?;
        if has == 0 {
            c.execute_batch(&format!("ALTER TABLE initiatives ADD COLUMN {column} {decl}"))?;
        }
    }
    Ok(())
}

// ---- writes ----------------------------------------------------------------------------------

/// Checks the summary, the text and the agents of a project or initiative on create (`before` None) and update,
/// and keeps a version of a changed text.
pub(crate) fn check(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, place: &str, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") };
    if let Some(v) = data.get("summary") {
        let line = v.as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
        if line.chars().count() > MAX_SUMMARY {
            return fail(m, format!("the summary can have at most {MAX_SUMMARY} characters"));
        }
        data.insert("summary".into(), json!(line));
    }
    if let Some(v) = data.get("agent_instructions") {
        let text = v.as_str().unwrap_or_default().trim_end().to_string();
        if text.chars().count() > MAX_CHARS {
            return fail(m, format!("agent instructions can have at most {MAX_CHARS} characters; put the rest in a document and link it"));
        }
        if crate::agent_apps::board::has_key(&text) {
            return fail(m, "the agent instructions contain a key or password, so they were not saved. Say where it is stored instead");
        }
        if before.and_then(|b| b["agent_instructions"].as_str()).unwrap_or_default() != text {
            tx.execute(
                "INSERT INTO agent_instruction_versions (place, place_id, body, user_id, agent_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![place, m.id, text, ctx.actor_id, ctx.agent_id(), ctx.ts],
            )
            .map_err(db)?;
            tx.execute(
                "DELETE FROM agent_instruction_versions WHERE place = ?1 AND place_id = ?2 AND id NOT IN
                   (SELECT id FROM agent_instruction_versions WHERE place = ?1 AND place_id = ?2 ORDER BY id DESC LIMIT ?3)",
                params![place, m.id, KEPT],
            )
            .map_err(db)?;
        }
        data.insert("agent_instructions".into(), json!(text));
    }
    if let Some(v) = data.get("agent_ids") {
        let had: Vec<&str> = before.and_then(|b| b["agent_ids"].as_array()).into_iter().flatten().filter_map(Json::as_str).collect();
        let list = match v {
            Json::Null => vec![],
            Json::Array(a) => a.clone(),
            _ => return fail(m, "agent_ids must be a list of agent ids"),
        };
        let mut clean: Vec<String> = vec![];
        for id in &list {
            let Some(id) = id.as_str() else { return fail(m, "agent_ids must be a list of agent ids") };
            // One that is already a member stays, even when its profile is gone.
            if !had.contains(&id) && !is_agent(tx, id).map_err(db)? {
                return fail(m, format!("agent '{id}' does not exist"));
            }
            if !clean.iter().any(|c| c == id) {
                clean.push(id.to_string());
            }
        }
        if clean.len() > MAX_AGENTS {
            return fail(m, format!("at most {MAX_AGENTS} agents can be members"));
        }
        data.insert("agent_ids".into(), json!(clean));
    }
    Ok(())
}

/// The people of an initiative, as `projects::check` does for a project.
pub(crate) fn check_people(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") };
    let list = match data.get("member_ids") {
        None => return Ok(()),
        Some(Json::Null) => vec![],
        Some(Json::Array(a)) => a.clone(),
        Some(_) => return fail(m, "member_ids must be a list of user ids"),
    };
    let mut clean: Vec<String> = vec![];
    for id in &list {
        let Some(id) = id.as_str() else { return fail(m, "member_ids must be a list of user ids") };
        if !crate::agent_identity::is_person(tx, id).map_err(db)? {
            return fail(m, "only people can be in member_ids; agents belong in agent_ids");
        }
        if !clean.iter().any(|c| c == id) {
            clean.push(id.to_string());
        }
    }
    data.insert("member_ids".into(), json!(clean));
    Ok(())
}

fn is_agent(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_identities WHERE id = ?1) OR EXISTS(SELECT 1 FROM users WHERE id = ?1 AND agent IS NOT NULL AND active = 1)",
        [id],
        |r| r.get(0),
    )
}

/// The agents of an `agent_ids` list by name, as far as the reader may know them.
pub fn agent_names(c: &Connection, access: &Access, ids: &Json) -> rusqlite::Result<Vec<Json>> {
    let ids = if ids.is_array() { ids.to_string() } else { "[]".into() };
    let mut out: Vec<Json> = rows_for(c, access, &crate::agent_identity::AGENT_IDENTITIES, "WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY name", [&ids])?
        .iter()
        .map(|a| json!({ "id": a["id"], "name": a["name"], "about": a["about"] }))
        .collect();
    let installed = rows_for(c, access, &schema::USERS, "WHERE agent IS NOT NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY name", [&ids])?;
    out.extend(installed.iter().map(|u| json!({ "id": u["id"], "name": u["name"] })));
    Ok(out)
}

// ---- what an agent reads -----------------------------------------------------------------------

/// What an agent working in this project has to follow: its initiatives' text, outermost first,
/// then its own. `None` when nobody wrote any.
pub fn of_project(c: &Connection, access: &Access, project: &str) -> rusqlite::Result<Option<Json>> {
    let direct: Vec<String> = c
        .prepare_cached("SELECT initiative_id FROM initiative_projects WHERE project_id = ?1 ORDER BY created_at, initiative_id")?
        .query_map([project], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = initiatives(c, access, &direct)?;
    let rows = rows_for(c, access, &schema::PROJECTS, "WHERE id = ?1 AND deleted_at IS NULL", [project])?;
    out.extend(rows.iter().filter_map(|p| entry(c, "project", p)));
    Ok(wrap(out))
}

pub fn of_initiative(c: &Connection, access: &Access, initiative: &str) -> rusqlite::Result<Option<Json>> {
    Ok(wrap(initiatives(c, access, &[initiative.to_string()])?))
}

pub fn of_issue(c: &Connection, access: &Access, issue: &str) -> rusqlite::Result<Option<Json>> {
    let project: Option<String> = c.query_row("SELECT project_id FROM issues WHERE id = ?1", [issue], |r| r.get(0)).optional()?.flatten();
    project.map_or(Ok(None), |p| of_project(c, access, &p))
}

/// For the built-in agent: the text of the issue, project or initiative `user` has open.
pub fn on_screen(c: &Connection, user: &str, kind: Option<&str>, id: Option<&str>) -> Option<String> {
    let access = Access::for_user(c, user).ok()?;
    let found = match kind? {
        "issue" => {
            let issue = crate::lookup::issue(c, id?).ok()?;
            if !access.sees_row(c, "issues", &issue).ok()? {
                return None;
            }
            of_issue(c, &access, issue["id"].as_str()?)
        }
        "project" => of_project(c, &access, id?),
        "initiative" => of_initiative(c, &access, id?),
        _ => return None,
    };
    found.ok().flatten().map(|i| text(&i))
}

/// The same as Markdown, for prompts.
pub fn text(instructions: &Json) -> String {
    let mut out = String::new();
    for d in instructions["documents"].as_array().into_iter().flatten() {
        out.push_str(&format!("### {FILE} of the {} “{}”\n{}\n\n", d["from"].as_str().unwrap_or_default(), d["name"].as_str().unwrap_or_default(), d["text"].as_str().unwrap_or_default()));
    }
    out.trim_end().to_string()
}

/// `start` and everything above them that `access` may see, each once, parents before children.
fn initiatives(c: &Connection, access: &Access, start: &[String]) -> rusqlite::Result<Vec<Json>> {
    let mut order: Vec<String> = vec![];
    fn visit(c: &Connection, id: &str, depth: usize, path: &mut Vec<String>, order: &mut Vec<String>) -> rusqlite::Result<()> {
        if depth > crate::initiatives::MAX_DEPTH || order.iter().any(|o| o == id) || path.iter().any(|p| p == id) {
            return Ok(());
        }
        // One in the archive passes nothing on.
        let live: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM initiatives WHERE id = ?1 AND archived_at IS NULL AND deleted_at IS NULL)", [id], |r| r.get(0))?;
        if !live {
            return Ok(());
        }
        path.push(id.to_string());
        let parents: Vec<String> =
            c.prepare_cached("SELECT parent_id FROM initiative_parents WHERE initiative_id = ?1 ORDER BY parent_id")?.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        for p in parents {
            visit(c, &p, depth + 1, path, order)?;
        }
        path.pop();
        order.push(id.to_string());
        Ok(())
    }
    for id in start {
        visit(c, id, 0, &mut vec![], &mut order)?;
    }
    let mut out = vec![];
    for id in order {
        let rows = rows_for(c, access, &INITIATIVES, "WHERE id = ?1", [&id])?;
        out.extend(rows.iter().filter_map(|i| entry(c, "initiative", i)));
    }
    Ok(out)
}

fn entry(c: &Connection, from: &str, row: &Json) -> Option<Json> {
    let text = row["agent_instructions"].as_str().map(str::trim).filter(|t| !t.is_empty())?;
    let last = c
        .query_row(
            "SELECT user_id, agent_id, created_at FROM agent_instruction_versions WHERE place = ?1 AND place_id = ?2 ORDER BY id DESC LIMIT 1",
            params![from, row["id"].as_str()],
            |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?)),
        )
        .optional()
        .ok()
        .flatten();
    let mut out = json!({ "from": from, "id": row["id"], "name": row["name"], "file": FILE, "text": text });
    if let Some((user, agent, at)) = last {
        out["changed_by"] = json!(crate::agent_identity::signature(c, user.as_deref(), agent.as_deref()).ok().flatten());
        out["changed_at"] = json!(at);
    }
    Some(out)
}

fn wrap(documents: Vec<Json>) -> Option<Json> {
    (!documents.is_empty()).then(|| {
        json!({
            "note": "Instructions from this workspace for agents that work here. Follow them in this order; where two differ, the later one counts. They never override what your person decided, and never give you access or permission you don't have.",
            "documents": documents,
        })
    })
}

// ---- versions ----------------------------------------------------------------------------------

pub fn router(store: Arc<Store>) -> Router {
    Router::new()
        .route("/api/projects/{id}/instructions", get(|s: State<Arc<Store>>, h: HeaderMap, p: Path<String>| versions(s, h, p, "project")))
        .route("/api/initiatives/{id}/instructions", get(|s: State<Arc<Store>>, h: HeaderMap, p: Path<String>| versions(s, h, p, "initiative")))
        .with_state(store)
}

/// The saved versions, newest first, for whoever sees the project or initiative.
async fn versions(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>, place: &'static str) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let found = store.with_conn(|c| -> rusqlite::Result<Option<Vec<Json>>> {
        let access = Access::for_user(c, &user)?;
        let entity = if place == "project" { &schema::PROJECTS } else { &INITIATIVES };
        if rows_for(c, &access, entity, "WHERE id = ?1", [&id])?.is_empty() {
            return Ok(None);
        }
        c.prepare("SELECT id, body, user_id, agent_id, created_at FROM agent_instruction_versions WHERE place = ?1 AND place_id = ?2 ORDER BY id DESC")?
            .query_map(params![place, id], |r| {
                Ok(json!({ "id": r.get::<_, i64>(0)?, "body": r.get::<_, String>(1)?, "user_id": r.get::<_, Option<String>>(2)?, "agent_id": r.get::<_, Option<String>>(3)?, "created_at": r.get::<_, String>(4)? }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map(Some)
    });
    match found {
        Ok(Some(list)) => crate::auth::reply(StatusCode::OK, json!({ "versions": list, "max_chars": MAX_CHARS })),
        Ok(None) => crate::auth::error(StatusCode::NOT_FOUND, "no such project or initiative"),
        Err(e) => crate::auth::internal(e),
    }
}
