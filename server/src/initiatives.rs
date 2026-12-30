//! Initiatives: workspace-level goals that bundle projects for long-range planning.
//!
//! - **Initiatives** (`initiatives`): a name, Markdown description, a five-state `status`
//!   (proposed, planned, active, done, canceled), a `priority` (0-4, like issues), an `owner`
//!   (accountable, and the one reminded to post updates), a `lead_team_id`, a `target_date`
//!   (with the same fuzzy resolutions as projects) and an optional `parent_id`: the first of its
//!   parents (`initiative_tree.rs` holds every parent, labels and update changes). Each gets a sequential identifier, `I-<n>`,
//!   never reused. The row carries the latest update's `health` and time.
//! - **Projects** (`initiative_projects`): which projects an initiative tracks. A project can sit
//!   in several initiatives, once each.
//! - **Updates** (`initiative_updates`): a health and a Markdown body, like project updates.
//!   Only the owner posts them, unless the workspace lets everyone post. Only the author edits
//!   one; the author or an admin deletes it. Comments and reactions on them use the generic
//!   targets (`targets.rs`); alerts go through `inbox::notify_about`.
//! - **Discussions** (PROJ-60): top-level comments on a project or an initiative (`comments.project_id`,
//!   `comments.initiative_id`) are threads in its activity feed, separate from updates. Anyone who
//!   can see a thread resolves it (`resolved_at`, with the server's `resolved_by`) or reopens it.
//! - **Workspace switch** (`GET`/`PUT /api/workspace/initiatives`): admins turn initiatives off
//!   (on by default) and choose whether everyone may post updates. While off, nobody creates
//!   initiatives or posts updates; existing ones stay readable.
//! - **Reminders**: active initiatives follow the workspace update schedule
//!   (`project_updates::workspace_schedule`); `Store::tick` reminds the owner once per due time.
//! - **Activity** (`GET /api/initiatives/{id}/activity`): property changes, projects added and
//!   removed, and updates, from the op log.
//!
//! Guests never see initiatives (their rows fall back to the non-guest scope in `access.rs`).

use crate::inbox::{mentioned_users, notify_about};
use crate::schema::{self, Entity, Kind::*, OnDelete, ro, w};
use crate::store::{Ctx, Mutation, MutationError, fail, read_row, record};
use crate::targets::Target;
use crate::time::{format_ts, parse_ts};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

pub static INITIATIVES: Entity = Entity {
    name: "initiatives",
    fields: &[
        schema::req("name", Text),
        w("description", Text),
        w("summary", Text),
        w("icon", Text),
        w("color", Text),
        ro("number", Int),
        ro("identifier", Text),
        w("status", Text),
        w("priority", Int),
        w("owner_id", Text),
        w("archived_at", Text),
        w("deleted_at", Text),
        w("lead_team_id", Text),
        w("target_date", Text),
        w("target_date_resolution", Text),
        w("parent_id", Text),
        w("sort_order", Real),
        ro("creator_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
        ro("started_at", Text),
        ro("completed_at", Text),
        ro("canceled_at", Text),
        // The latest update's health and time, and the due time the owner was last reminded of.
        ro("health", Text),
        ro("last_update_at", Text),
        ro("update_reminded_at", Text),
        // Initiative labels (initiative_tree.rs, INIT-07).
        w("label_ids", Json),
        // agent_instructions.rs: people and agents on it, and the AGENTS.md its agents get.
        w("member_ids", Json),
        w("agent_ids", Json),
        w("agent_instructions", Text),
    ],
};

/// A project tracked by an initiative.
pub static INITIATIVE_PROJECTS: Entity = Entity {
    name: "initiative_projects",
    fields: &[schema::req("initiative_id", Text), schema::req("project_id", Text), w("sort_order", Real), ro("creator_id", Text), ro("created_at", Text)],
};

/// A status report on an initiative: a health and a Markdown body.
pub static INITIATIVE_UPDATES: Entity = Entity {
    name: "initiative_updates",
    fields: &[
        schema::req("initiative_id", Text),
        ro("user_id", Text),
        w("health", Text),
        w("body", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
        ro("edited_at", Text),
        // Owner, target date and status changes since the previous update (INIT-24,
        // initiative_tree.rs): `[{field, from, to}]`, filled in by the server when posted.
        ro("changes", Json),
        ro("agent_id", Text),
    ],
};

pub static INITIATIVE_DEPS: [(&Entity, &str, OnDelete); 11] = [
    (&schema::REMINDERS, "initiative_id", OnDelete::Cascade),
    (&crate::initiative_tree::INITIATIVE_PARENTS, "initiative_id", OnDelete::Cascade),
    (&crate::initiative_tree::INITIATIVE_PARENTS, "parent_id", OnDelete::Cascade),
    (&schema::PROJECT_LINKS, "initiative_id", OnDelete::Cascade),
    (&crate::documents::DOCUMENTS, "initiative_id", OnDelete::SetNull),
    (&INITIATIVE_PROJECTS, "initiative_id", OnDelete::Cascade),
    (&schema::VIEWS, "initiative_id", OnDelete::Cascade),
    (&INITIATIVE_UPDATES, "initiative_id", OnDelete::Cascade),
    (&schema::COMMENTS, "initiative_id", OnDelete::Cascade),
    (&schema::NOTIFICATIONS, "initiative_id", OnDelete::Cascade),
    (&INITIATIVES, "parent_id", OnDelete::SetNull),
];

pub static INITIATIVE_UPDATE_DEPS: [(&Entity, &str, OnDelete); 3] = [
    (&schema::COMMENTS, "initiative_update_id", OnDelete::Cascade),
    (&schema::REACTIONS, "initiative_update_id", OnDelete::Cascade),
    (&schema::NOTIFICATIONS, "initiative_update_id", OnDelete::Cascade),
];

/// The five states of an initiative, in lifecycle order.
pub const STATUSES: &[&str] = &["proposed", "planned", "active", "done", "canceled"];
/// The `workspace_settings` key of the switch: `{"enabled": bool, "updates_by_anyone": bool}`.
pub const SETTING: &str = "initiatives";
const SEQ_SETTING: &str = "initiative_seq";
/// How deep `parent_id` chains may go (an initiative and four levels of ancestors).
pub const MAX_DEPTH: usize = 5;

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS initiatives (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  icon TEXT,
  color TEXT,
  number INTEGER NOT NULL,
  identifier TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'planned',
  priority INTEGER NOT NULL DEFAULT 0,
  owner_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  lead_team_id TEXT REFERENCES teams(id) ON DELETE SET NULL,
  target_date TEXT,
  target_date_resolution TEXT,
  parent_id TEXT REFERENCES initiatives(id) ON DELETE SET NULL,
  sort_order REAL NOT NULL DEFAULT 0,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  started_at TEXT,
  completed_at TEXT,
  canceled_at TEXT,
  health TEXT,
  last_update_at TEXT,
  update_reminded_at TEXT
);
CREATE TABLE IF NOT EXISTS initiative_projects (
  id TEXT PRIMARY KEY,
  initiative_id TEXT NOT NULL REFERENCES initiatives(id) ON DELETE CASCADE,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  sort_order REAL NOT NULL DEFAULT 0,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  UNIQUE (initiative_id, project_id)
);
CREATE TABLE IF NOT EXISTS initiative_updates (
  id TEXT PRIMARY KEY,
  initiative_id TEXT NOT NULL REFERENCES initiatives(id) ON DELETE CASCADE,
  user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  health TEXT NOT NULL DEFAULT 'on_track',
  body TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  edited_at TEXT
);
CREATE INDEX IF NOT EXISTS initiative_projects_project ON initiative_projects(project_id);
CREATE INDEX IF NOT EXISTS initiative_updates_initiative ON initiative_updates(initiative_id, created_at);
CREATE INDEX IF NOT EXISTS comments_project ON comments(project_id);
CREATE INDEX IF NOT EXISTS comments_initiative ON comments(initiative_id);
CREATE INDEX IF NOT EXISTS comments_initiative_update ON comments(initiative_update_id);
CREATE UNIQUE INDEX IF NOT EXISTS reactions_initiative_update ON reactions(initiative_update_id, user_id, emoji) WHERE initiative_update_id IS NOT NULL;
"#;

/// Tables and indexes; runs after `schema::ADDED_COLUMNS`, which adds the comment, reaction and
/// notification columns the indexes use.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)?;
    crate::agent_instructions::migrate_initiatives(conn)?;
    crate::initiative_tree::migrate(conn)
}

// ---- workspace switch ----------------------------------------------------------------------

/// Whether initiatives are on, and whether anyone (not only the owner) may post updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    pub updates_by_anyone: bool,
}

impl Settings {
    pub fn to_json(self) -> Json {
        json!({ "enabled": self.enabled, "updates_by_anyone": self.updates_by_anyone })
    }
}

pub fn settings(conn: &Connection) -> rusqlite::Result<Settings> {
    let v = crate::audit::setting(conn, SETTING)?.and_then(|s| serde_json::from_str::<Json>(&s).ok()).unwrap_or(Json::Null);
    Ok(Settings { enabled: v["enabled"].as_bool().unwrap_or(true), updates_by_anyone: v["updates_by_anyone"].as_bool().unwrap_or(false) })
}

pub fn set_settings(conn: &Connection, s: Settings) -> rusqlite::Result<()> {
    crate::audit::set_setting(conn, SETTING, Some(&s.to_json().to_string()))
}

// ---- writes ----------------------------------------------------------------------------------

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

fn s<'a>(data: &'a Map<String, Json>, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Json::as_str)
}

fn merged<'a>(data: &'a Map<String, Json>, before: Option<&'a Json>, key: &str) -> Option<&'a Json> {
    match data.get(key) {
        Some(v) => Some(v),
        None => before.and_then(|b| b.get(key)),
    }
}

fn require_enabled(tx: &Connection, m: &Mutation, actor: &str) -> Result<(), MutationError> {
    if actor.is_empty() || settings(tx).map_err(db(m))?.enabled {
        return Ok(());
    }
    fail(m, "initiatives are turned off in this workspace; an admin can turn them on in settings")
}

fn is_admin(tx: &Connection, user: &str) -> rusqlite::Result<bool> {
    Ok(crate::auth::role_of(tx, user)?.as_deref().is_some_and(crate::access::is_admin_role))
}

pub(crate) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let ts = json!(ctx.ts);
    match entity.name {
        "initiatives" => {
            require_enabled(tx, m, ctx.actor_id)?;
            if ["archived_at", "deleted_at"].iter().any(|k| data.get(*k).is_some_and(|v| !v.is_null())) {
                return fail(m, "Create the initiative before archiving it.");
            }
            if !data.contains_key("status") || data["status"].is_null() {
                data.insert("status".into(), json!("planned"));
            }
            if !data.contains_key("owner_id") && !ctx.actor_id.is_empty() {
                data.insert("owner_id".into(), json!(ctx.actor_id));
            }
            check_initiative(tx, ctx, m, data, None)?;
            crate::agent_instructions::check(tx, ctx, m, "initiative", data, None)?;
            crate::agent_instructions::check_people(tx, m, data)?;
            crate::initiative_tree::check_labels(tx, m, data)?;
            if data.get("label_ids").is_none_or(Json::is_null) {
                data.insert("label_ids".into(), json!([]));
            }
            let seq: i64 = crate::audit::setting(tx, SEQ_SETTING).map_err(db(m))?.and_then(|v| v.parse().ok()).unwrap_or(0);
            // Numbers are never reused: an existing row (an older database, a hand import) moves
            // the counter past it.
            let max: i64 = tx.query_row("SELECT COALESCE(MAX(number), 0) FROM initiatives", [], |r| r.get(0)).map_err(db(m))?;
            let n = seq.max(max) + 1;
            crate::audit::set_setting(tx, SEQ_SETTING, Some(&n.to_string())).map_err(db(m))?;
            data.insert("number".into(), json!(n));
            data.insert("identifier".into(), json!(format!("I-{n}")));
            if data.get("sort_order").is_none_or(Json::is_null) {
                let max: f64 = tx.query_row("SELECT COALESCE(MAX(sort_order), 0) FROM initiatives", [], |r| r.get(0)).map_err(db(m))?;
                data.insert("sort_order".into(), json!(max + 1.0));
            }
            if data.get("description").is_none_or(Json::is_null) {
                data.insert("description".into(), json!(""));
            }
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        "initiative_projects" => {
            let initiative = s(data, "initiative_id").unwrap_or_default().to_string();
            let project = s(data, "project_id").unwrap_or_default().to_string();
            let exists: i64 = tx.query_row("SELECT COUNT(*) FROM initiatives WHERE id = ?1", [&initiative], |r| r.get(0)).map_err(db(m))?;
            if exists == 0 {
                return fail(m, "initiative does not exist");
            }
            let deleted: Option<Option<String>> = tx.query_row("SELECT deleted_at FROM projects WHERE id = ?1", [&project], |r| r.get(0)).optional().map_err(db(m))?;
            match deleted {
                None => return fail(m, "project does not exist"),
                Some(Some(_)) => return fail(m, "that project was deleted; restore it first"),
                Some(None) => {}
            }
            let dup: i64 = tx
                .query_row("SELECT COUNT(*) FROM initiative_projects WHERE initiative_id = ?1 AND project_id = ?2", params![initiative, project], |r| r.get(0))
                .map_err(db(m))?;
            if dup > 0 {
                return fail(m, "that project is already in this initiative");
            }
            if data.get("sort_order").is_none_or(Json::is_null) {
                let max: f64 =
                    tx.query_row("SELECT COALESCE(MAX(sort_order), 0) FROM initiative_projects WHERE initiative_id = ?1", [&initiative], |r| r.get(0)).map_err(db(m))?;
                data.insert("sort_order".into(), json!(max + 1.0));
            }
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts);
        }
        "initiative_updates" => {
            require_enabled(tx, m, ctx.actor_id)?;
            let initiative = s(data, "initiative_id").unwrap_or_default().to_string();
            let Some(row) = read_row(tx, &INITIATIVES, &initiative).map_err(db(m))? else { return fail(m, "initiative does not exist") };
            let owner = row["owner_id"].as_str();
            if !ctx.actor_id.is_empty() && owner != Some(ctx.actor_id) && !settings(tx).map_err(db(m))?.updates_by_anyone {
                return fail(
                    m,
                    if owner.is_none() { "only the initiative's owner posts updates; give it an owner first" } else { "only the initiative's owner posts updates" },
                );
            }
            crate::project_updates::check_health(m, data, true)?;
            if data.get("body").is_none_or(Json::is_null) {
                data.insert("body".into(), json!(""));
            }
            data.insert("changes".into(), crate::initiative_tree::changes_since_last_update(tx, &initiative).map_err(db(m))?);
            data.insert("user_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        "initiative_parents" | "initiative_labels" => crate::initiative_tree::before_create(tx, ctx, m, entity, data)?,
        _ => {}
    }
    Ok(())
}

pub(crate) fn before_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match entity.name {
        "initiatives" => {
            if data.contains_key("archived_at") || data.contains_key("deleted_at") {
                if data.keys().any(|k| !matches!(k.as_str(), "archived_at" | "deleted_at")) {
                    return fail(m, "Restore the initiative separately before editing.");
                }
                if before["deleted_at"].as_str().and_then(parse_ts).is_some_and(|at| at <= ctx.now_ms - RETENTION_MS) {
                    return fail(m, "The 30-day recovery period has ended.");
                }
                if data.values().all(Json::is_null) {
                    data.insert("archived_at".into(), Json::Null);
                    data.insert("deleted_at".into(), Json::Null);
                } else if data.len() == 1 && data.values().all(Json::is_string) {
                    // The server owns both timestamps. A retry never extends retention.
                    if data.contains_key("deleted_at") {
                        data.insert("deleted_at".into(), before["deleted_at"].as_str().map_or_else(|| json!(ctx.ts), |at| json!(at)));
                    }
                    data.insert("archived_at".into(), before["archived_at"].as_str().map_or_else(|| json!(ctx.ts), |at| json!(at)));
                } else {
                    return fail(m, "Archive, delete or restore the initiative separately.");
                }
                data.insert("updated_at".into(), json!(ctx.ts));
                return Ok(());
            }
            if before["archived_at"].is_string() {
                return fail(m, "Restore the archived initiative first.");
            }
            check_initiative(tx, ctx, m, data, Some(before))?;
            crate::agent_instructions::check(tx, ctx, m, "initiative", data, Some(before))?;
            crate::agent_instructions::check_people(tx, m, data)?;
            crate::initiative_tree::check_labels(tx, m, data)?;
            if data.get("description").is_some_and(Json::is_null) {
                data.insert("description".into(), json!(""));
            }
            if !data.is_empty() {
                data.insert("updated_at".into(), json!(ctx.ts));
            }
            Ok(())
        }
        "initiative_projects" => {
            for k in ["initiative_id", "project_id"] {
                if data.contains_key(k) && data[k] != before[k] {
                    return fail(m, "a project link cannot move; remove it and add another");
                }
            }
            Ok(())
        }
        "initiative_updates" => {
            if before["user_id"].as_str() != Some(ctx.actor_id) {
                return fail(m, "only the author can edit an update");
            }
            if data.contains_key("initiative_id") && data["initiative_id"] != before["initiative_id"] {
                return fail(m, "an update cannot move to another initiative");
            }
            crate::project_updates::check_health(m, data, false)?;
            if data.get("body").is_some_and(Json::is_null) {
                data.insert("body".into(), json!(""));
            }
            if ["health", "body"].iter().any(|k| data.get(*k).is_some_and(|v| *v != before[*k])) {
                data.insert("updated_at".into(), json!(ctx.ts));
                data.insert("edited_at".into(), json!(ctx.ts));
            }
            Ok(())
        }
        "initiative_parents" | "initiative_labels" => crate::initiative_tree::before_update(tx, ctx, m, entity, before, data),
        _ => Ok(()),
    }
}

pub(crate) fn before_delete(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> Result<(), MutationError> {
    let mine = before["user_id"].as_str() == Some(ctx.actor_id) || ctx.actor_id.is_empty();
    match entity.name {
        "initiative_updates" if !mine && !is_admin(tx, ctx.actor_id).map_err(db(m))? => fail(m, "only the author or an admin can delete an update"),
        _ => Ok(()),
    }
}

/// Status, priority, owner, lead team, target date and parent, on create (`before` None) and update.
fn check_initiative(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    if let Some(name) = data.get("name") {
        match name.as_str().map(str::trim) {
            Some(n) if !n.is_empty() => {
                let n = n.to_string();
                data.insert("name".into(), json!(n));
            }
            _ => return fail(m, "an initiative needs a name"),
        }
    }
    if let Some(v) = data.get("status") {
        let Some(st) = v.as_str().filter(|s| STATUSES.contains(s)).map(str::to_string) else {
            return fail(m, format!("status must be one of {}", STATUSES.join(", ")));
        };
        if before.and_then(|b| b["status"].as_str()) != Some(st.as_str()) {
            // Lifecycle times: started when it turns active (kept after), completed or canceled
            // when it closes (cleared when it reopens).
            let ts = json!(ctx.ts);
            let started = before.and_then(|b| b["started_at"].as_str()).is_some();
            if st == "active" && !started {
                data.insert("started_at".into(), ts.clone());
            }
            data.insert("completed_at".into(), if st == "done" { ts.clone() } else { Json::Null });
            data.insert("canceled_at".into(), if st == "canceled" { ts } else { Json::Null });
        }
    }
    match data.get("priority") {
        None => {}
        Some(Json::Null) => {
            data.insert("priority".into(), json!(0));
        }
        Some(v) if v.as_i64().is_some_and(|p| (0..=4).contains(&p)) => {}
        Some(_) => return fail(m, "priority must be 0-4 (none, urgent, high, medium, low)"),
    }
    if let Some(owner) = s(data, "owner_id") {
        let role: Option<(String, Option<String>)> =
            tx.query_row("SELECT kind, role FROM users WHERE id = ?1", [owner], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db(m))?;
        match role {
            None => return fail(m, format!("user '{owner}' does not exist")),
            Some((kind, _)) if kind != "person" => return fail(m, "only workspace members can own an initiative"),
            Some((_, Some(r))) if r == "guest" => return fail(m, "guests cannot own an initiative"),
            _ => {}
        }
    }
    if let Some(team) = s(data, "lead_team_id") {
        let exists: i64 = tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1 AND deleted_at IS NULL", [team], |r| r.get(0)).map_err(db(m))?;
        if exists == 0 {
            return fail(m, format!("team '{team}' does not exist"));
        }
    }
    // Target date: a day, or a fuzzy month/quarter/half/year snapped to its last day.
    match data.get("target_date_resolution") {
        None | Some(Json::Null) => {}
        Some(Json::String(r)) if schema::DATE_RESOLUTIONS.contains(&r.as_str()) => {}
        Some(_) => return fail(m, format!("target_date_resolution must be one of {}", schema::DATE_RESOLUTIONS.join(", "))),
    }
    if data.contains_key("target_date") || data.contains_key("target_date_resolution") {
        match merged(data, before, "target_date").and_then(Json::as_str).map(str::to_string) {
            None => {
                data.insert("target_date_resolution".into(), Json::Null);
            }
            Some(date) if !crate::time::is_date(&date) => return fail(m, "target_date must be YYYY-MM-DD"),
            Some(date) => {
                let res = merged(data, before, "target_date_resolution").and_then(Json::as_str).unwrap_or("day").to_string();
                if let Some(snapped) = crate::store::projects::snap_in(&date, &res, true, crate::workspace::fiscal_start(tx).map_err(db(m))?) {
                    data.insert("target_date".into(), json!(snapped));
                }
            }
        }
    }
    // Parent: several parents, five levels, no loops (initiative_tree.rs).
    crate::initiative_tree::check_parent_field(tx, m, ctx.actor_id, data, before)?;
    Ok(())
}

/// A comment's discussion fields: replies and comments on other targets are never resolved;
/// resolving stamps the time and who did it. Returns true when the write only resolves or
/// reopens the thread, which anyone who can see it may do (the author check is skipped).
pub(crate) fn check_comment(ctx: &Ctx<'_>, m: &Mutation, before: Option<&Json>, data: &mut Map<String, Json>) -> Result<bool, MutationError> {
    let Some(v) = data.get("resolved_at").cloned() else { return Ok(false) };
    if before.is_none() {
        data.remove("resolved_at"); // a new thread starts open
        return Ok(false);
    }
    let b = before.unwrap_or(&Json::Null);
    if !v.is_null() && b["parent_id"].is_string() {
        return fail(m, "only a thread (a top-level comment) can be resolved");
    }
    if v.is_null() {
        data.insert("resolved_by".into(), Json::Null);
        data.insert("resolved_by_agent_id".into(), Json::Null);
    } else if b["resolved_at"].is_null() {
        data.insert("resolved_at".into(), json!(ctx.ts));
        data.insert("resolved_by".into(), json!(ctx.actor_id));
        data.insert("resolved_by_agent_id".into(), json!(ctx.agent_id()));
    } else {
        // Already resolved: keep who and when.
        data.remove("resolved_at");
    }
    Ok(data.keys().all(|k| matches!(k.as_str(), "resolved_at" | "resolved_by" | "resolved_by_agent_id")))
}

// ---- derived fields and alerts ----------------------------------------------------------------

pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> rusqlite::Result<()> {
    crate::initiative_tree::after_write(tx, ctx, m, entity, before)?;
    let mid = m.mutation_id.as_deref();
    let people = !ctx.actor_id.is_empty();
    match entity.name {
        "initiative_updates" => {
            let Some(after) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let initiative = after["initiative_id"].as_str().unwrap_or_default().to_string();
            refresh(tx, ctx, &initiative, mid)?;
            if !people {
                return Ok(());
            }
            let targets = [Target::Initiative(initiative.clone()), Target::InitiativeUpdate(m.id.clone())];
            let old = mentioned_users(tx, before.and_then(|b| b["body"].as_str()).unwrap_or_default())?;
            let fresh: Vec<String> = mentioned_users(tx, after["body"].as_str().unwrap_or_default())?.into_iter().filter(|u| !old.contains(u)).collect();
            for user in &fresh {
                notify_about(tx, ctx, user, "initiative_update_mention", &targets, None, json!({}), mid)?;
            }
            if before.is_none() {
                for user in followers(tx, &initiative)? {
                    if !fresh.contains(&user) {
                        notify_about(tx, ctx, &user, "initiative_update", &targets, None, json!({ "health": after["health"] }), mid)?;
                    }
                }
            }
        }
        "initiatives" => {
            if !people {
                return Ok(());
            }
            let Some(after) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let owner = after["owner_id"].as_str().unwrap_or_default().to_string();
            if !owner.is_empty() && before.and_then(|b| b["owner_id"].as_str()) != Some(owner.as_str()) {
                notify_about(tx, ctx, &owner, "initiative_owner", &[Target::Initiative(m.id.clone())], None, json!({}), mid)?;
            }
        }
        "comments" => {
            if !people {
                return Ok(());
            }
            let Some(after) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let root = after["parent_id"].as_str().map(str::to_string);
            let (targets, mut audience): (Vec<Target>, Vec<String>) = if let Some(p) = after["project_id"].as_str() {
                (vec![Target::Project(p.to_string())], crate::project_updates::subscribers(tx, p)?)
            } else if let Some(i) = after["initiative_id"].as_str() {
                (vec![Target::Initiative(i.to_string())], followers(tx, i)?)
            } else if let Some(u) = after["initiative_update_id"].as_str() {
                let Some(i) = update_initiative(tx, u)? else { return Ok(()) };
                let author: Option<String> = tx.query_row("SELECT user_id FROM initiative_updates WHERE id = ?1", [u], |r| r.get(0)).optional()?.flatten();
                (vec![Target::Initiative(i), Target::InitiativeUpdate(u.to_string())], author.into_iter().collect())
            } else {
                return Ok(()); // issue and project-update comments: inbox.rs and project_updates.rs
            };
            let kind = if after["initiative_update_id"].is_string() { "initiative_update_comment" } else { "discussion_comment" };
            let data = root.as_ref().map_or_else(|| json!({}), |r| json!({ "thread_id": r }));
            let old = mentioned_users(tx, before.and_then(|b| b["body"].as_str()).unwrap_or_default())?;
            let fresh: Vec<String> = mentioned_users(tx, after["body"].as_str().unwrap_or_default())?.into_iter().filter(|u| !old.contains(u)).collect();
            for user in &fresh {
                notify_about(tx, ctx, user, "discussion_mention", &targets, Some(&m.id), data.clone(), mid)?;
            }
            if before.is_some() {
                return Ok(());
            }
            // Everyone already in the conversation: the thread's people for a reply, everyone
            // who commented on the same target for a new thread.
            let (col, id) = targets.last().map(|t| t.column()).unwrap_or(("", ""));
            let col = if col == "project_id" || col == "initiative_id" || col == "initiative_update_id" { col } else { return Ok(()) };
            let sql = match &root {
                Some(_) => "SELECT user_id FROM comments WHERE (id = ?2 OR parent_id = ?2) AND user_id IS NOT NULL AND id != ?3 ORDER BY created_at".to_string(),
                None => format!("SELECT user_id FROM comments WHERE {col} = ?1 AND user_id IS NOT NULL AND id != ?3 ORDER BY created_at"),
            };
            let mut stmt = tx.prepare(&sql)?;
            let others: Vec<String> = stmt.query_map(params![id, root, m.id], |r| r.get(0))?.collect::<Result<_, _>>()?;
            drop(stmt);
            if root.is_some() {
                audience.clear(); // a reply concerns the thread, not every follower
            }
            for u in others {
                if !audience.contains(&u) {
                    audience.push(u);
                }
            }
            for user in audience {
                if !fresh.contains(&user) {
                    notify_about(tx, ctx, &user, kind, &targets, Some(&m.id), data.clone(), mid)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn after_delete(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> rusqlite::Result<()> {
    crate::initiative_tree::after_delete(tx, ctx, m, entity, before)?;
    if entity.name == "initiative_updates"
        && let Some(i) = before["initiative_id"].as_str()
    {
        refresh(tx, ctx, i, m.mutation_id.as_deref())?;
    }
    Ok(())
}

/// The people an initiative's news goes to: its owner and its creator.
fn followers(tx: &Connection, initiative: &str) -> rusqlite::Result<Vec<String>> {
    let row: Option<(Option<String>, Option<String>)> =
        tx.query_row("SELECT owner_id, creator_id FROM initiatives WHERE id = ?1", [initiative], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let mut out = vec![];
    if let Some((owner, creator)) = row {
        for u in [owner, creator].into_iter().flatten() {
            if !u.is_empty() && !out.contains(&u) {
                out.push(u);
            }
        }
    }
    Ok(out)
}

/// The initiative an initiative update belongs to.
pub fn update_initiative(conn: &Connection, update: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT initiative_id FROM initiative_updates WHERE id = ?1", [update], |r| r.get(0)).optional()
}

/// The latest update's health and time on the initiative row.
fn refresh(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, initiative: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let latest: Option<(String, String)> = tx
        .query_row(
            "SELECT health, created_at FROM initiative_updates WHERE initiative_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1",
            [initiative],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some(current) = read_row(tx, &INITIATIVES, initiative)? else { return Ok(()) };
    let (health, at) = latest.map_or((Json::Null, Json::Null), |(h, a)| (json!(h), json!(a)));
    if current["health"] == health && current["last_update_at"] == at {
        return Ok(());
    }
    tx.execute("UPDATE initiatives SET health = ?2, last_update_at = ?3 WHERE id = ?1", params![initiative, health.as_str(), at.as_str()])?;
    record(tx, ctx, &INITIATIVES, initiative, mid)
}

const RETENTION_MS: i64 = 30 * crate::time::DAY_MS;

/// Server tick: the owner of an active initiative is reminded once per due time of the workspace
/// update schedule, when a full period passed without an update.
pub(crate) fn tick(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    // Retention is independent of workspace settings and update schedules.
    let expired: Vec<String> = tx.prepare("SELECT id FROM initiatives WHERE deleted_at <= ?1 ORDER BY id")?
        .query_map([format_ts(ctx.now_ms - RETENTION_MS)], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in expired {
        let Some(before) = read_row(tx, &INITIATIVES, &id)? else { continue };
        crate::store::delete_cascading(tx, ctx, &INITIATIVES, &id, None)?;
        let m = Mutation { entity: "initiatives".into(), id, kind: "delete".into(), mutation_id: None, data: Map::new() };
        after_delete(tx, ctx, &m, &INITIATIVES, &before)?;
    }
    let workspace = crate::project_updates::workspace_schedule(tx)?;
    if workspace.weeks == 0 || !settings(tx)?.enabled {
        return Ok(());
    }
    let ids: Vec<String> = tx.prepare("SELECT id FROM initiatives WHERE status = 'active' AND archived_at IS NULL AND owner_id IS NOT NULL")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in ids {
        let Some(row) = read_row(tx, &INITIATIVES, &id)? else { continue };
        // The project rules, read through an initiative: "active" is the started state.
        let as_project = json!({ "status": "started", "deleted_at": null, "update_schedule": null, "last_update_at": row["last_update_at"], "created_at": row["created_at"] });
        let (_, owed) = crate::project_updates::standing(&as_project, workspace, ctx.now_ms);
        let (Some(due), Some(owner)) = (owed, row["owner_id"].as_str()) else { continue };
        if row["update_reminded_at"].as_str().and_then(parse_ts).unwrap_or(i64::MIN) >= due {
            continue;
        }
        let due_at = format_ts(due);
        notify_about(tx, ctx, owner, "initiative_update_reminder", &[Target::Initiative(id.clone())], None, json!({ "due_at": due_at }), None)?;
        tx.execute("UPDATE initiatives SET update_reminded_at = ?2 WHERE id = ?1", params![id, due_at])?;
        record(tx, ctx, &INITIATIVES, &id, None)?;
    }
    Ok(())
}

// ---- HTTP ------------------------------------------------------------------------------------

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use std::sync::Arc;

/// Initiative fields the activity feed lists.
pub const FEED_FIELDS: &[&str] = &["status", "owner_id", "target_date", "priority", "lead_team_id", "name", "parent_id", "member_ids", "agent_ids"];

pub fn router(store: Arc<crate::Store>) -> Router {
    Router::new()
        .route("/api/workspace/initiatives", get(get_settings).put(put_settings))
        .route("/api/initiatives/{id}/activity", get(activity))
        .with_state(store)
}

/// `GET /api/workspace/initiatives`: `{"enabled", "updates_by_anyone"}`, for anyone signed in.
async fn get_settings(State(store): State<Arc<crate::Store>>, headers: HeaderMap) -> Response {
    if let Err(r) = crate::auth::signed_in(&store, &headers) {
        return r;
    }
    match store.with_conn(settings) {
        Ok(s) => crate::auth::reply(StatusCode::OK, s.to_json()),
        Err(e) => crate::auth::internal(e),
    }
}

/// `PUT /api/workspace/initiatives` `{"enabled"?: bool, "updates_by_anyone"?: bool}`: admins only.
async fn put_settings(State(store): State<Arc<crate::Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match crate::auth::json_body(&body, "send {\"enabled\": true|false, \"updates_by_anyone\": true|false}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    for k in input.keys() {
        if k != "enabled" && k != "updates_by_anyone" {
            return crate::auth::error(StatusCode::BAD_REQUEST, format!("unknown setting '{k}'"));
        }
        if !input[k].is_boolean() {
            return crate::auth::error(StatusCode::BAD_REQUEST, format!("{k} must be true or false"));
        }
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let result = store.write_internal(&user, |tx, ctx| {
        let before = settings(tx)?;
        let after = Settings {
            enabled: input.get("enabled").and_then(Json::as_bool).unwrap_or(before.enabled),
            updates_by_anyone: input.get("updates_by_anyone").and_then(Json::as_bool).unwrap_or(before.updates_by_anyone),
        };
        if after != before {
            set_settings(tx, after)?;
            crate::audit::log(tx, &origin, ctx.now_ms, "workspace.initiatives_changed", Some(&user), None, json!({ "from": before.to_json(), "to": after.to_json() }))?;
        }
        Ok(after.to_json())
    });
    match result {
        Ok(j) => crate::auth::reply(StatusCode::OK, j),
        Err(e) => crate::auth::internal(e),
    }
}

/// `GET /api/initiatives/{id}/activity` → `{"entries": [...]}`, oldest first.
async fn activity(State(store): State<Arc<crate::Store>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let viewer = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match store.with_conn(|c| feed(c, &viewer, &id)) {
        Ok(Some(entries)) => crate::auth::reply(StatusCode::OK, json!({ "entries": entries })),
        Ok(None) => crate::auth::error(StatusCode::NOT_FOUND, "no such initiative"),
        Err(e) => crate::auth::internal(e),
    }
}

/// An initiative's activity as `viewer` may see it (`None`: hidden or gone): its creation,
/// changes to `FEED_FIELDS`, projects added and removed, and updates posted.
pub fn feed(conn: &Connection, viewer: &str, initiative: &str) -> rusqlite::Result<Option<Vec<Json>>> {
    let Some(row) = read_row(conn, &INITIATIVES, initiative)? else { return Ok(None) };
    let access = crate::access::Access::for_user(conn, viewer)?;
    if !access.sees_row(conn, "initiatives", &row)? {
        return Ok(None);
    }
    let snaps = |sql: &str| -> rusqlite::Result<Vec<(String, crate::history::Snapshot)>> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([initiative], |r| {
            let data: Option<String> = r.get(3)?;
            Ok((r.get::<_, String>(0)?, crate::history::Snapshot { actor_id: r.get(1)?, agent_id: r.get(4)?, at: r.get(2)?, row: data.and_then(|d| serde_json::from_str(&d).ok()) }))
        })?;
        rows.collect()
    };
    let mut out: Vec<Json> = vec![];
    let own: Vec<crate::history::Snapshot> =
        snaps("SELECT entity_id, actor_id, created_at, data, agent_id FROM ops WHERE entity = 'initiatives' AND entity_id = ?1 AND audience IS NULL ORDER BY seq")?.into_iter().map(|(_, s)| s).collect();
    for e in crate::history::entries_for(&own, FEED_FIELDS) {
        out.push(serde_json::to_value(&e).unwrap_or(Json::Null));
    }
    // Projects: each link's first op adds it, its delete removes it. A project the viewer
    // cannot see is left out.
    let links = snaps(
        "SELECT entity_id, actor_id, created_at, data, agent_id FROM ops WHERE entity = 'initiative_projects' AND audience IS NULL AND entity_id IN \
         (SELECT entity_id FROM ops WHERE entity = 'initiative_projects' AND json_extract(data, '$.initiative_id') = ?1) ORDER BY seq",
    )?;
    let mut known: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for (link, s) in links {
        match (&s.row, known.get(&link).cloned()) {
            (Some(r), None) => {
                let project = r["project_id"].as_str().unwrap_or_default().to_string();
                known.insert(link.clone(), project.clone());
                out.push(json!({ "kind": "project", "action": "added", "project_id": project, "at": s.at, "actor_id": s.actor_id, "agent_id": s.agent_id }));
            }
            (None, Some(project)) => {
                known.remove(&link);
                out.push(json!({ "kind": "project", "action": "removed", "project_id": project, "at": s.at, "actor_id": s.actor_id, "agent_id": s.agent_id }));
            }
            _ => {}
        }
    }
    let mut kept = vec![];
    for e in out {
        let hidden = match e["project_id"].as_str() {
            Some(p) => match read_row(conn, &schema::PROJECTS, p)? {
                Some(prow) => !access.sees_row(conn, "projects", &prow)?,
                None => false,
            },
            None => false,
        };
        if !hidden {
            kept.push(e);
        }
    }
    let mut out = kept;
    let mut stmt = conn.prepare("SELECT id, user_id, created_at, health FROM initiative_updates WHERE initiative_id = ?1")?;
    let updates: Vec<Json> = stmt
        .query_map([initiative], |r| {
            Ok(json!({ "kind": "update", "update_id": r.get::<_, String>(0)?, "actor_id": r.get::<_, Option<String>>(1)?, "at": r.get::<_, String>(2)?, "health": r.get::<_, String>(3)? }))
        })?
        .collect::<Result<_, _>>()?;
    out.extend(updates);
    out.sort_by(|a, b| a["at"].as_str().cmp(&b["at"].as_str()));
    Ok(Some(out))
}

// ---- demo data -------------------------------------------------------------------------------

/// Turns initiatives on and adds three to the demo workspace (`seed::demo`): an active one with
/// two projects and an update, a planned one with one project, and a completed one.
pub fn demo(store: &crate::Store, admin: &str, projects: &[String], users: &[String], team: &str) -> anyhow::Result<()> {
    store.with_conn(|c| set_settings(c, Settings { enabled: true, updates_by_anyone: false }))?;
    let id = || uuid::Uuid::new_v4().to_string();
    let mm = |entity: &str, id: &str, data: Json| -> Mutation {
        serde_json::from_value(json!({ "entity": entity, "id": id, "kind": "create", "data": data })).expect("mutation")
    };
    let (native, launch, foundations) = (id(), id(), id());
    let mut muts = vec![
        mm("initiatives", &native, json!({ "name": "Ship native apps", "description": "Mac and iPhone apps that feel instant, on every team's desk by spring.", "status": "active", "priority": 1, "owner_id": admin, "lead_team_id": team, "target_date": "2027-03-01", "target_date_resolution": "quarter" })),
        mm("initiatives", &launch, json!({ "name": "Open-source launch", "description": "Everything a self-hoster needs on day one.", "status": "planned", "priority": 2, "owner_id": users.get(1).map_or(admin, String::as_str), "target_date": "2027-06-30" })),
        mm("initiatives", &foundations, json!({ "name": "Sync foundations", "description": "The op log and replica the rest builds on.", "status": "done", "priority": 3, "owner_id": admin })),
    ];
    for (i, p) in projects.iter().enumerate() {
        let initiative = if i < 2 { &native } else { &launch };
        muts.push(mm("initiative_projects", &id(), json!({ "initiative_id": initiative, "project_id": p })));
    }
    muts.push(mm("initiative_updates", &id(), json!({ "initiative_id": native, "health": "at_risk", "body": "The Mac app is close; iPhone sync needs another pass before the beta." })));
    store.mutate(admin, None, &muts).map_err(|e| anyhow::anyhow!(e.message))?;
    Ok(())
}
