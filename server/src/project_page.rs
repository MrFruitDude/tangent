//! The project page beyond its properties: saved views as tabs, and the progress graph's data.
//!
//! **View tabs.** A saved view (`views`) is an issue view (`kind = "issues"`, the default) or a
//! project-list view (`kind = "projects"`, its filters use the project fields in
//! docs/sync-protocol.md). An issue view with `project_id` is a tab on that project's page; a
//! project-list view with `pinned` is a tab on its team’s or the workspace Projects page. Tabs are shared with
//! everyone who sees the page, so both force `shared`. `sort_order` orders the tabs of one page;
//! a new tab goes last. A project tab follows its project's visibility (`access.rs`) and is
//! deleted with the project.
//!
//! **Progress graph.** `GET /api/projects/{id}/progress` replays the op log of every issue that
//! was ever in the project and returns one event each time an issue's part in the graph
//! changed: it joined or left the scope (moved in or out, archived, deleted), its estimate
//! changed, or it was started, completed or canceled. The clients bucket the events into weeks
//! (`TangentKit/ProjectGraph.swift`). Which issues were ever in a project comes from
//! `project_issue_history` (server-side, not synced): every issue op that names a project adds
//! the pair (`note_issue_op`, called where ops are written), and a database from before the
//! table fills it once from the op log. The replay then reads only those issues' ops, through
//! the `ops(entity, entity_id, seq)` index, instead of decoding every issue op on each request.

use crate::schema;
use crate::store::{Mutation, MutationError, fail, read_row};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use rusqlite::{Connection, Transaction};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;
use std::sync::Arc;

pub const VIEW_KINDS: &[&str] = &["issues", "projects", "initiatives"];

/// Columns this module adds to `views` on databases created before it.
const VIEW_COLUMNS: &[(&str, &str)] = &[
    ("kind", "TEXT NOT NULL DEFAULT 'issues'"),
    ("project_id", "TEXT REFERENCES projects(id) ON DELETE CASCADE"),
    ("pinned", "INTEGER NOT NULL DEFAULT 0"),
    ("sort_order", "REAL"),
    // VIEW-09: a view scoped to an initiative (initiatives.rs creates that table later; SQLite
    // checks the reference when rows are written).
    ("initiative_id", "TEXT REFERENCES initiatives(id) ON DELETE CASCADE"),
];

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    for (column, decl) in VIEW_COLUMNS {
        let has: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('views') WHERE name = ?1", [column], |r| r.get(0))?;
        if has == 0 {
            conn.execute_batch(&format!("ALTER TABLE views ADD COLUMN {column} {decl}"))?;
        }
    }
    conn.execute_batch("CREATE INDEX IF NOT EXISTS views_project ON views(project_id) WHERE project_id IS NOT NULL;")?;
    let history_is_new: bool = conn.query_row("SELECT COUNT(*) = 0 FROM sqlite_master WHERE type = 'table' AND name = 'project_issue_history'", [], |r| r.get(0))?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_issue_history (
           project_id TEXT NOT NULL,
           issue_id TEXT NOT NULL,
           PRIMARY KEY (project_id, issue_id)
         ) WITHOUT ROWID;",
    )?;
    if history_is_new {
        // Once, for a database from before the table: every project an issue op ever named.
        conn.execute(
            "INSERT OR IGNORE INTO project_issue_history (project_id, issue_id)
             SELECT DISTINCT json_extract(data, '$.project_id'), entity_id FROM ops
             WHERE entity = 'issues' AND json_extract(data, '$.project_id') IS NOT NULL",
            [],
        )?;
    }
    Ok(())
}

/// An issue op was written: remember the project it names, if any (see the module docs).
pub(crate) fn note_issue_op(conn: &Connection, issue_id: &str, data: Option<&Json>) -> rusqlite::Result<()> {
    if let Some(project) = data.and_then(|d| d.get("project_id")).and_then(Json::as_str) {
        conn.prepare_cached("INSERT OR IGNORE INTO project_issue_history (project_id, issue_id) VALUES (?1, ?2)")?.execute([project, issue_id])?;
    }
    Ok(())
}

fn text<'a>(data: &'a Map<String, Json>, before: Option<&'a Json>, key: &str) -> Option<&'a str> {
    match data.get(key) {
        Some(v) => v.as_str(),
        None => before.and_then(|b| b.get(key)).and_then(Json::as_str),
    }
}

fn flag(data: &Map<String, Json>, before: Option<&Json>, key: &str) -> bool {
    let v = data.get(key).or_else(|| before.and_then(|b| b.get(key)));
    v.is_some_and(|v| v.as_bool().unwrap_or_else(|| v.as_i64() == Some(1)))
}

/// Checks a view create or update (`before`: the row before an update) for the tab rules
/// above, and fills in `kind`, `shared` and `sort_order`.
pub(crate) fn check_view(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: e.to_string() };
    if let Some(b) = before {
        if data.get("kind").is_some_and(|k| k.as_str() != b["kind"].as_str()) {
            return fail(m, "a view's kind cannot change");
        }
    } else {
        match data.get("kind") {
            None | Some(Json::Null) => {
                data.insert("kind".into(), json!("issues"));
            }
            Some(k) if k.as_str().is_some_and(|k| VIEW_KINDS.contains(&k)) => {}
            Some(_) => return fail(m, format!("view kind must be one of {}", VIEW_KINDS.join(", "))),
        }
    }
    let kind = text(data, before, "kind").unwrap_or("issues").to_string();
    let project = text(data, before, "project_id").map(str::to_string);
    let pinned = flag(data, before, "pinned");
    if project.is_some() && kind != "issues" {
        return fail(m, "only an issue view can be a project tab");
    }
    // A team's issue view can be pinned next to the team's issue tabs (saved_views.rs).
    let team = text(data, before, "team_id").map(str::to_string);
    if pinned && kind != "projects" && (team.is_none() || project.is_some()) {
        return fail(m, "only a project-list view can be pinned to the Projects page, or a team's issue view next to its tabs");
    }
    if let Some(pid) = data.get("project_id").and_then(Json::as_str) {
        let row = read_row(tx, &schema::PROJECTS, pid).map_err(db)?;
        if row.as_ref().is_none_or(|p| p["deleted_at"].is_string()) {
            return fail(m, format!("project '{pid}' does not exist"));
        }
    }
    // VIEW-09: a view on an initiative lives there alone (no team, no project, no pin).
    let initiative = text(data, before, "initiative_id").map(str::to_string);
    if let Some(iid) = data.get("initiative_id").and_then(Json::as_str) {
        let n: i64 = tx.query_row("SELECT COUNT(*) FROM initiatives WHERE id = ?1", [iid], |r| r.get(0)).map_err(db)?;
        if n == 0 {
            return fail(m, format!("initiative '{iid}' does not exist"));
        }
    }
    if initiative.is_some() && (team.is_some() || project.is_some() || pinned) {
        return fail(m, "a view on an initiative belongs to the initiative alone: no team, project or pin");
    }
    // INIT-14: a project-list view on an initiative is one of its tabs.
    let initiative_tab = initiative.is_some() && kind == "projects";
    let is_tab = project.is_some() || pinned || initiative_tab;
    if is_tab {
        if data.get("shared").is_some_and(|s| s == &json!(false)) {
            return fail(m, "a view tab is shared with everyone who sees the page");
        }
        let was_shared = before.is_some_and(|b| b["shared"].as_bool() == Some(true));
        if !was_shared {
            data.insert("shared".into(), json!(true));
        }
    }
    // A view that becomes a tab (or moves to another page: a pinned view to another team)
    // goes last unless placed.
    let moved_team = data.get("team_id").is_some_and(|t| before.is_none_or(|b| b["team_id"] != *t));
    let became_tab = data.contains_key("project_id") || data.contains_key("pinned") || data.contains_key("initiative_id") || (pinned && moved_team);
    if is_tab && became_tab && data.get("sort_order").is_none_or(Json::is_null) {
        let max: f64 = match (&project, &team) {
            _ if initiative_tab => tx.query_row(
                "SELECT COALESCE(MAX(sort_order), 0) FROM views WHERE initiative_id = ?1 AND kind = 'projects' AND id != ?2",
                [initiative.as_deref().unwrap_or_default(), m.id.as_str()],
                |r| r.get(0),
            ),
            (Some(p), _) => tx.query_row("SELECT COALESCE(MAX(sort_order), 0) FROM views WHERE project_id = ?1 AND id != ?2", [p, &m.id], |r| r.get(0)),
            (None, Some(t)) => tx.query_row(
                "SELECT COALESCE(MAX(sort_order), 0) FROM views WHERE team_id = ?1 AND kind = ?2 AND pinned = 1 AND id != ?3",
                rusqlite::params![t, kind, m.id], |r| r.get(0),
            ),
            _ => tx.query_row("SELECT COALESCE(MAX(sort_order), 0) FROM views WHERE team_id IS NULL AND kind = 'projects' AND pinned = 1 AND id != ?1", [&m.id], |r| r.get(0)),
        }
        .map_err(db)?;
        data.insert("sort_order".into(), json!(max + 1.0));
    }
    Ok(())
}

pub fn router(store: Arc<crate::Store>) -> Router {
    Router::new().route("/api/projects/{id}/progress", get(progress)).with_state(store)
}

/// `GET /api/projects/{id}/progress` → `{ "events": [...] }`, oldest first.
async fn progress(State(store): State<Arc<crate::Store>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let viewer = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match store.with_conn(|c| progress_events(c, &viewer, &id)) {
        Ok(Some(events)) => crate::auth::reply(StatusCode::OK, json!({ "events": events })),
        Ok(None) => crate::auth::error(StatusCode::NOT_FOUND, "no such project"),
        Err(e) => crate::auth::internal(e),
    }
}

/// An issue's part in a project's graph at one moment.
#[derive(Clone, Debug, PartialEq)]
struct Part {
    in_scope: bool,
    estimate: Option<i64>,
    started: bool,
    completed: bool,
    canceled: bool,
}

fn part_of(row: Option<&Json>, project: &str) -> Part {
    let Some(r) = row else { return Part { in_scope: false, estimate: None, started: false, completed: false, canceled: false } };
    let set = |k: &str| r.get(k).is_some_and(Json::is_string);
    Part {
        in_scope: r["project_id"].as_str() == Some(project) && !set("archived_at") && !set("trashed_at"),
        estimate: r["estimate"].as_i64(),
        started: set("started_at"),
        completed: set("completed_at"),
        canceled: set("canceled_at"),
    }
}

/// Every op of every issue that was ever in project `?1`, oldest first. (`+audience` keeps the
/// planner on the per-issue index rather than walking every public op.)
pub const PROGRESS_SQL: &str = "SELECT entity_id, created_at, data FROM ops WHERE entity = 'issues' AND +audience IS NULL AND entity_id IN \
     (SELECT issue_id FROM project_issue_history WHERE project_id = ?1 UNION SELECT id FROM issues WHERE project_id = ?1) ORDER BY seq";

/// The graph events of a project as `viewer` may see them (`None`: hidden or gone). Issues in
/// teams hidden from the viewer are left out.
pub fn progress_events(conn: &Connection, viewer: &str, project: &str) -> rusqlite::Result<Option<Vec<Json>>> {
    let Some(row) = read_row(conn, &schema::PROJECTS, project)? else { return Ok(None) };
    let access = crate::access::Access::for_user(conn, viewer)?;
    if !access.sees_row(conn, "projects", &row)? {
        return Ok(None);
    }
    let mut stmt = conn.prepare(PROGRESS_SQL)?;
    let rows = stmt.query_map([project], |r| {
        let data: Option<String> = r.get(2)?;
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, data.and_then(|d| serde_json::from_str::<Json>(&d).ok())))
    })?;
    let mut last: HashMap<String, Part> = HashMap::new();
    let mut team: HashMap<String, Json> = HashMap::new();
    let mut events: Vec<(String, Json)> = vec![];
    for r in rows {
        let (issue, at, data) = r?;
        if let Some(d) = &data {
            team.insert(issue.clone(), d.clone());
        }
        let part = part_of(data.as_ref(), project);
        let prev = last.get(&issue);
        // Nothing to say until an issue first joins the scope, or when nothing changed.
        if prev == Some(&part) || (prev.is_none() && !part.in_scope) {
            continue;
        }
        events.push((
            issue.clone(),
            json!({
                "issue_id": issue, "at": at, "in_scope": part.in_scope, "estimate": part.estimate,
                "started": part.started, "completed": part.completed, "canceled": part.canceled,
            }),
        ));
        last.insert(issue, part);
    }
    // Only issues the viewer may see (by the team of their latest version).
    let mut visible: HashMap<String, bool> = HashMap::new();
    let mut out = vec![];
    for (issue, e) in events {
        let seen = match visible.get(&issue) {
            Some(s) => *s,
            None => {
                let s = match team.get(&issue) {
                    Some(row) => access.sees_row(conn, "issues", row)?,
                    None => false,
                };
                visible.insert(issue.clone(), s);
                s
            }
        };
        if seen {
            out.push(e);
        }
    }
    Ok(Some(out))
}
