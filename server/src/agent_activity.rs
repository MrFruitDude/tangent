//! Agent activity: what agents did in the workspace, newest first
//! (`GET /api/agent-activity?before=<cursor>&agent=<id>&limit=<n>`).
//!
//! - Read from the op log, so it goes back as far as the log does. It lists what an agent wrote
//!   or changed: issues, comments, documents, projects, initiatives and their updates, teams, and
//!   the teams it joined. Reading and searching leave no trace.
//! - An agent is a person's own (`ops.agent_id`, agent_identity.rs) or an installed one
//!   (`users.agent`, agent_apps/). What people do by hand never appears.
//! - An op whose record looks the same as before in every field listed here is not activity:
//!   `agent_identity::mark_earlier`, sort orders and counters write such ops.
//! - Everything is checked against what the caller may see *now* (`access.rs`), and records that
//!   are gone or in the trash are left out. Guests don't get the feed: they don't learn who the
//!   agents are.
//! - `next` is the cursor for the page after this one, null at the end. A page can hold fewer
//!   entries than asked for, even none, and still have a next one: one request looks at a
//!   limited number of ops.
//!
//! How much agents did over time, for the graph above the list: agent_activity/graph.rs.

use crate::access::Access;
use crate::targets::{COMMENT_TARGETS, Target, target_of};
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::sync::Arc;

pub mod graph;

const PAGE: usize = 60;
const MOST: usize = 200;
/// Ops one request looks at, and how many it reads at a time.
const SCAN: usize = 1000;
const BATCH: usize = 100;
const EXCERPT: usize = 280;

/// The records listed, with the fields whose changes count.
const LISTED: &[(&str, &[&str])] = &[
    ("issues", &["title", "description", "state_id", "assignee_id", "delegate_id", "priority", "project_id", "cycle_id", "parent_id", "label_ids", "team_id", "estimate", "due_date", "archived_at", "trashed_at"]),
    ("comments", &["body", "resolved_at"]),
    ("documents", &["title", "body"]),
    ("projects", &["name", "description", "status", "lead_id", "start_date", "target_date", "member_ids", "team_ids", "priority", "archived_at"]),
    ("project_updates", &["body", "health"]),
    ("initiatives", &["name", "description", "status", "owner_id", "target_date", "priority", "archived_at"]),
    ("initiative_updates", &["body", "health"]),
    ("teams", &["name", "key", "description", "color", "icon"]),
    ("agent_teams", &["role"]),
];
/// Long text: that it changed is listed, not what it was.
const TEXT: &[&str] = &["description", "body"];

pub fn migrate(c: &Connection) -> rusqlite::Result<()> {
    // Finds agents' ops, all of them or one agent's, without reading everyone else's.
    c.execute_batch("CREATE INDEX IF NOT EXISTS ops_by_agents ON ops(seq, agent_id) WHERE agent_id IS NOT NULL;")?;
    graph::migrate(c)
}

pub fn router(store: Arc<crate::Store>) -> Router {
    Router::new().route("/api/agent-activity", get(get_activity)).route("/api/agent-activity/graph", get(graph::get_graph)).with_state(store)
}

#[derive(serde::Deserialize, Default)]
struct Ask {
    before: Option<i64>,
    /// One agent: its profile's id, or an installed agent's user id.
    agent: Option<String>,
    limit: Option<usize>,
}

async fn get_activity(State(store): State<Arc<crate::Store>>, headers: HeaderMap, Query(q): Query<Ask>) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match store.with_conn(|c| page(c, &user, q.before, q.agent.as_deref(), q.limit.unwrap_or(PAGE).clamp(1, MOST))) {
        Ok(Some(p)) => crate::auth::reply(StatusCode::OK, p),
        Ok(None) => crate::auth::error(StatusCode::FORBIDDEN, "guests don't get agent activity"),
        Err(e) => crate::auth::internal(e),
    }
}

struct Change {
    seq: i64,
    entity: String,
    id: String,
    data: Option<Json>,
    actor: Option<String>,
    agent: Option<String>,
    at: String,
}

/// `{"entries": [...], "next": cursor}` for `viewer`; `None` for guests.
pub fn page(c: &Connection, viewer: &str, before: Option<i64>, agent: Option<&str>, limit: usize) -> rusqlite::Result<Option<Json>> {
    let access = Access::for_user(c, viewer)?;
    if access.guest {
        return Ok(None);
    }
    let installed: Vec<String> = c.prepare_cached("SELECT id FROM users WHERE agent IS NOT NULL ORDER BY id")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let mut reader = Reader { c, access, viewer, seen: HashMap::new() };
    let (mut cursor, mut scanned, mut out) = (before.unwrap_or(i64::MAX), 0, vec![]);
    loop {
        let found = ops(c, viewer, cursor, agent, &installed)?;
        let last = found.len() < BATCH;
        for op in &found {
            cursor = op.seq;
            scanned += 1;
            if let Some(entry) = reader.entry(op)? {
                out.push(entry);
                if out.len() == limit {
                    return Ok(Some(json!({ "entries": out, "next": cursor })));
                }
            }
        }
        if last || scanned >= SCAN {
            return Ok(Some(json!({ "entries": out, "next": if last { Json::Null } else { json!(cursor) } })));
        }
    }
}

/// The next ops by agents before `cursor`, newest first.
fn ops(c: &Connection, viewer: &str, cursor: i64, agent: Option<&str>, installed: &[String]) -> rusqlite::Result<Vec<Change>> {
    let names = LISTED.iter().map(|(e, _)| format!("'{e}'")).collect::<Vec<_>>().join(",");
    let columns = "seq, entity, entity_id, data, actor_id, agent_id, created_at";
    // Per-person access ops (a move into a private team) are nobody's work.
    let rest = format!("AND entity IN ({names}) AND (audience IS NULL OR audience = ?2) AND client_id IS NOT 'access' ORDER BY seq DESC LIMIT {BATCH}");
    let read = |r: &rusqlite::Row<'_>| {
        let data: Option<String> = r.get(3)?;
        Ok(Change { seq: r.get(0)?, entity: r.get(1)?, id: r.get(2)?, data: data.and_then(|d| serde_json::from_str(&d).ok()), actor: r.get(4)?, agent: r.get(5)?, at: r.get(6)? })
    };
    let mut out: Vec<Change> = c
        .prepare_cached(&format!("SELECT {columns} FROM ops INDEXED BY ops_by_agents WHERE seq < ?1 AND agent_id IS NOT NULL AND (?3 IS NULL OR agent_id = ?3) {rest}"))?
        .query_map(params![cursor, viewer, agent], read)?
        .collect::<rusqlite::Result<_>>()?;
    for user in installed.iter().filter(|u| agent.is_none_or(|a| a == u.as_str())) {
        let mut q = c.prepare_cached(&format!("SELECT {columns} FROM ops WHERE seq < ?1 AND actor_id = ?3 AND agent_id IS NULL {rest}"))?;
        for op in q.query_map(params![cursor, viewer, user], read)? {
            out.push(op?);
        }
    }
    out.sort_by_key(|o| std::cmp::Reverse(o.seq));
    out.truncate(BATCH);
    Ok(out)
}

/// A record as it is now, when the viewer sees it: what it is on, and its text.
#[derive(Clone)]
struct Now {
    target: Json,
    excerpt: Option<String>,
    /// They reach the issue only because it was shared with them.
    shared_only: bool,
}

struct Reader<'a> {
    c: &'a Connection,
    access: Access,
    viewer: &'a str,
    seen: HashMap<(String, String), Option<Now>>,
}

impl Reader<'_> {
    fn entry(&mut self, op: &Change) -> rusqlite::Result<Option<Json>> {
        let Some(row) = &op.data else { return Ok(None) }; // deleted: nothing left to show
        let Some((_, fields)) = LISTED.iter().find(|(e, _)| *e == op.entity) else { return Ok(None) };
        let key = (op.entity.clone(), op.id.clone());
        let now = match self.seen.get(&key) {
            Some(n) => n.clone(),
            None => {
                let n = self.now(&op.entity, &op.id)?;
                self.seen.insert(key, n.clone());
                n
            }
        };
        let Some(now) = now else { return Ok(None) };
        let before: Option<String> = self
            .c
            .prepare_cached("SELECT data FROM ops WHERE entity = ?1 AND entity_id = ?2 AND seq < ?3 AND (audience IS NULL OR audience = ?4) AND client_id IS NOT 'access' ORDER BY seq DESC LIMIT 1")?
            .query_row(params![op.entity, op.id, op.seq, self.viewer], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten();
        let mut entry = json!({ "seq": op.seq, "at": op.at, "actor_id": op.actor, "agent_id": op.agent, "entity": op.entity, "id": op.id, "target": now.target });
        match before.and_then(|d| serde_json::from_str::<Json>(&d).ok()) {
            None => {
                entry["kind"] = json!("created");
                if row["parent_id"].is_string() && op.entity == "comments" {
                    entry["reply"] = json!(true);
                }
            }
            Some(old) => {
                let (old, new) = (self.trim(&op.entity, old, now.shared_only), self.trim(&op.entity, row.clone(), now.shared_only));
                let changes: Vec<Json> = fields
                    .iter()
                    .filter(|f| old[**f] != new[**f])
                    .map(|f| if TEXT.contains(f) { json!({ "field": f }) } else { json!({ "field": f, "from": old[*f], "to": new[*f] }) })
                    .collect();
                if changes.is_empty() {
                    return Ok(None);
                }
                (entry["kind"], entry["changes"]) = (json!("changed"), json!(changes));
            }
        }
        if let Some(text) = now.excerpt {
            entry["excerpt"] = json!(text);
        }
        if op.entity.ends_with("_updates") {
            entry["health"] = row["health"].clone();
        }
        Ok(Some(entry))
    }

    /// An earlier version of a record as the viewer reads the record itself.
    fn trim(&self, entity: &str, row: Json, shared_only: bool) -> Json {
        if shared_only { crate::issue_sharing::trim_shared(entity, row) } else { self.access.redact(entity, row) }
    }

    fn row(&self, entity: &str, id: &str) -> rusqlite::Result<Option<Json>> {
        let Some(e) = crate::schema::entity(entity) else { return Ok(None) };
        let Some(row) = crate::store::read_row(self.c, e, id)? else { return Ok(None) };
        let gone = row["trashed_at"].is_string() || row["deleted_at"].is_string();
        Ok(if gone || !self.access.sees_row(self.c, entity, &row)? { None } else { Some(row) })
    }

    fn now(&self, entity: &str, id: &str) -> rusqlite::Result<Option<Now>> {
        let Some(row) = self.row(entity, id)? else { return Ok(None) };
        let on = match entity {
            "comments" => target_of(&row, COMMENT_TARGETS),
            "project_updates" => Some(Target::ProjectUpdate(id.into())),
            "initiative_updates" => Some(Target::InitiativeUpdate(id.into())),
            _ => None,
        };
        // An update opens with the project or initiative it is about.
        let team = if entity == "agent_teams" { row["team_id"].as_str().map(str::to_string) } else { None };
        let above = |entity: &str, id: &str, column: &str| -> rusqlite::Result<Option<String>> { Ok(self.row(entity, id)?.and_then(|r| r[column].as_str().map(str::to_string))) };
        let (of, of_id, update) = match on {
            None if entity == "comments" => return Ok(None),
            None if entity == "agent_teams" => match team {
                Some(t) => ("teams", t, None),
                None => return Ok(None),
            },
            None => (entity, id.to_string(), None),
            Some(Target::Issue(i)) => ("issues", i, None),
            Some(Target::Document(d)) => ("documents", d, None),
            Some(Target::Project(p)) => ("projects", p, None),
            Some(Target::Initiative(i)) => ("initiatives", i, None),
            Some(Target::ProjectUpdate(u)) => match above("project_updates", &u, "project_id")? {
                Some(p) => ("projects", p, Some(u)),
                None => return Ok(None),
            },
            Some(Target::InitiativeUpdate(u)) => match above("initiative_updates", &u, "initiative_id")? {
                Some(i) => ("initiatives", i, Some(u)),
                None => return Ok(None),
            },
            Some(Target::Comment(_)) => return Ok(None),
        };
        let Some(target) = self.row(of, &of_id)? else { return Ok(None) };
        let title = if target["title"].is_string() { &target["title"] } else { &target["name"] };
        let mut view = json!({ "entity": of, "id": of_id, "title": title });
        if of == "issues" {
            view["identifier"] = json!(crate::lookup::identifier(self.c, &target));
            view["team_id"] = target["team_id"].clone();
        }
        if let Some(u) = update {
            view["update_id"] = json!(u);
        }
        let excerpt = matches!(entity, "comments" | "project_updates" | "initiative_updates").then(|| excerpt(row["body"].as_str().unwrap_or_default()));
        let shared_only = of == "issues" && crate::issue_sharing::share_only(&self.access, target["team_id"].as_str().unwrap_or_default());
        Ok(Some(Now { target: view, excerpt, shared_only }))
    }
}

fn excerpt(body: &str) -> String {
    let flat = crate::chat::actions::plain_text(body).split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= EXCERPT {
        return flat;
    }
    let cut: String = flat.chars().take(EXCERPT).collect();
    format!("{}…", cut.trim_end())
}
