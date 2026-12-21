//! Project statuses, project label groups and team labels, and project dependencies
//! (PROJ-23, PROJ-24, PROJ-26, PROJ-27, PROJ-29). A child module of `store`, like `labels`.
//!
//! **Statuses** (`project_statuses`). The workspace has its own set; a team can switch on its
//! own set (`teams.project_statuses_custom`), which starts as a copy of the workspace's. Each
//! status has one of the six fixed types (`schema::PROJECT_STATUSES`: backlog, planned,
//! started, paused, completed, canceled), so everything that reads `projects.status` (closing
//! times, archiving, filters, progress) keeps working: `projects.status` is the type and
//! `projects.status_id` the status itself.
//!
//! - A project uses its lead team's set when that team has its own, else the set of the nearest
//!   parent team (sub-teams, TEAM) that has its own, else the workspace's.
//! - Writing `status_id` sets `status` to its type; writing only `status` picks the first status
//!   of that type in the project's set (keeping the current one when it already has that type).
//!   A status from another set is refused.
//! - Projects are remapped whenever their set changes: a team switching its own set on (a copy of
//!   the set it inherited; its projects and those of sub-teams inheriting through it move to the
//!   copies) or off (to the inherited status of the same name and type, else the first of the
//!   type), a team moving under another parent, a status being deleted (to the first other status
//!   of its type), and a project's lead team changing.
//! - Every set keeps at least one status of each type; a status's type and set never change.
//!   Only admins change the workspace's set; a team's follows the team's configuration rights.
//!
//! **Project labels** (`project_labels`) gain groups (`is_group`, one level of `parent_id`, single-
//! choice when `exclusive`), a `description` and a `team_id`. A team label is offered only to
//! projects of that team and follows the team's visibility (a private team's labels reach only
//! its members). Names are unique within a scope, ignoring case; teams may each have their own
//! "Mobile", and clients merge labels by name. A group is never applied to a project itself, an
//! exclusive group allows one of its labels per project, and a project that leaves a team loses
//! that team's labels.
//!
//! **Dependencies** (`project_relations`): `project_id` blocks `related_project_id` (type
//! `blocks`; "blocked by" is the same row read from the other side). No self links, one link per
//! pair, and no loops. A dependency is violated when the blocking project ends (target date)
//! after the blocked one starts (start date, else target date); clients compute it.

use super::{Ctx, Mutation, MutationError, fail, friendly_db_error, merged, read_row, record, str_field};
use crate::schema::{self, Entity, Kind::*, OnDelete, req, ro, w};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

pub static PROJECT_STATUSES: Entity = Entity {
    name: "project_statuses",
    fields: &[w("team_id", Text), req("name", Text), req("type", Text), w("color", Text), w("description", Text), w("position", Real), ro("created_at", Text)],
};

pub static PROJECT_RELATIONS: Entity = Entity {
    name: "project_relations",
    fields: &[req("project_id", Text), req("related_project_id", Text), w("type", Text), ro("creator_id", Text), ro("created_at", Text)],
};

/// Deleting a status: projects lose `status_id` (they are remapped first; this only covers a
/// team's whole set going with the team) and fall back to their type.
pub static STATUS_DEPS: [(&Entity, &str, OnDelete); 1] = [(&schema::PROJECTS, "status_id", OnDelete::SetNull)];
/// Deleting a project label group leaves its labels, ungrouped.
pub static LABEL_DEPS: [(&Entity, &str, OnDelete); 1] = [(&schema::PROJECT_LABELS, "parent_id", OnDelete::SetNull)];

pub const RELATION_TYPES: &[&str] = &["blocks"];

/// The workspace's starting set: (name, type, color, description).
pub const DEFAULTS: &[(&str, &str, &str, &str)] = &[
    ("Backlog", "backlog", "#95959F", "Ideas and work not yet scheduled."),
    ("Planned", "planned", "#C2C5CC", "Agreed on, waiting to start."),
    ("In Progress", "started", "#F2C94C", "Being worked on."),
    ("Paused", "paused", "#9AA0A6", "On hold for now."),
    ("Completed", "completed", "#6E79D6", "Shipped or otherwise done."),
    ("Canceled", "canceled", "#95959F", "Stopped without finishing."),
];

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS project_statuses (
  id TEXT PRIMARY KEY,
  team_id TEXT,
  name TEXT NOT NULL,
  type TEXT NOT NULL,
  color TEXT,
  description TEXT,
  position REAL NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS project_statuses_team ON project_statuses(team_id);
CREATE TABLE IF NOT EXISTS project_relations (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  related_project_id TEXT NOT NULL,
  type TEXT NOT NULL DEFAULT 'blocks',
  creator_id TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS project_relations_project ON project_relations(project_id);
CREATE INDEX IF NOT EXISTS project_relations_related ON project_relations(related_project_id);
"#;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)
}

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

fn flag(v: Option<&Json>) -> bool {
    v.is_some_and(|v| v.as_bool().unwrap_or_else(|| v.as_i64() == Some(1)))
}

fn ids_of(v: Option<&Json>) -> Vec<String> {
    v.and_then(Json::as_array).into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect()
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// The workspace gets its starting set, and projects without a status get one of their type.
pub(crate) fn backfill(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let n: i64 = tx.query_row("SELECT COUNT(*) FROM project_statuses WHERE team_id IS NULL", [], |r| r.get(0))?;
    if n == 0 {
        for (i, (name, kind, color, description)) in DEFAULTS.iter().enumerate() {
            let id = new_id();
            tx.execute(
                "INSERT INTO project_statuses (id, team_id, name, type, color, description, position, created_at) VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, name, kind, color, description, i as f64, ctx.ts],
            )?;
            record(tx, ctx, &PROJECT_STATUSES, &id, None)?;
        }
    }
    let missing: Vec<String> = tx
        .prepare("SELECT id FROM projects WHERE status_id IS NULL OR status_id NOT IN (SELECT id FROM project_statuses)")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in missing {
        remap_project(tx, ctx, &id, None)?;
    }
    Ok(())
}

// MARK: statuses

/// The team whose set a project with this lead team uses: the team or its nearest parent with
/// its own set (`None`: the workspace's).
fn set_owner(conn: &Connection, lead_team: Option<&str>) -> rusqlite::Result<Option<String>> {
    let Some(team) = lead_team else { return Ok(None) };
    for t in crate::subteams::self_and_ancestors(conn, team)? {
        let custom: Option<bool> = conn.query_row("SELECT project_statuses_custom FROM teams WHERE id = ?1", [&t], |r| r.get(0)).optional()?;
        if custom.unwrap_or(false) {
            return Ok(Some(t));
        }
    }
    Ok(None)
}

/// Projects led by `team` or one of its sub-teams.
fn projects_under(conn: &Connection, team: &str) -> rusqlite::Result<Vec<String>> {
    let mut teams = vec![team.to_string()];
    teams.extend(crate::subteams::descendants(conn, team)?);
    let mut out = vec![];
    for t in teams {
        let ids: Vec<String> = conn.prepare_cached("SELECT id FROM projects WHERE lead_team_id = ?1")?.query_map([&t], |r| r.get(0))?.collect::<Result<_, _>>()?;
        out.extend(ids);
    }
    Ok(out)
}

/// (id, name, type) of a set, in order.
fn statuses_of(conn: &Connection, owner: Option<&str>) -> rusqlite::Result<Vec<(String, String, String)>> {
    conn.prepare_cached("SELECT id, name, type FROM project_statuses WHERE team_id IS ?1 ORDER BY position, created_at, id")?
        .query_map([owner], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect()
}

/// The status a project should have in `owner`'s set: its current one if it is there, else the
/// one with the same name and type, else the first of the type.
fn pick(conn: &Connection, owner: Option<&str>, kind: &str, current: Option<&str>) -> rusqlite::Result<Option<String>> {
    let set = statuses_of(conn, owner)?;
    if let Some(c) = current
        && set.iter().any(|(id, _, t)| id == c && t == kind)
    {
        return Ok(Some(c.to_string()));
    }
    let current_name: Option<String> = match current {
        Some(c) => conn.query_row("SELECT name FROM project_statuses WHERE id = ?1", [c], |r| r.get(0)).optional()?,
        None => None,
    };
    if let Some(name) = current_name
        && let Some((id, _, _)) = set.iter().find(|(_, n, t)| t == kind && n.eq_ignore_ascii_case(&name))
    {
        return Ok(Some(id.clone()));
    }
    Ok(set.iter().find(|(_, _, t)| t == kind).map(|(id, _, _)| id.clone()))
}

/// Give project `id` the right status for its set; `prefer` is a status (from the set before)
/// to match by name. Recorded when it changed.
fn remap_project(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, id: &str, prefer: Option<&str>) -> rusqlite::Result<()> {
    remap_project_as(tx, ctx, id, prefer, None)
}

fn remap_project_as(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, id: &str, prefer: Option<&str>, mid: Option<&str>) -> rusqlite::Result<()> {
    let Some((kind, current, lead)): Option<(String, Option<String>, Option<String>)> =
        tx.query_row("SELECT status, status_id, lead_team_id FROM projects WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?
    else {
        return Ok(());
    };
    let owner = set_owner(tx, lead.as_deref())?;
    let next = pick(tx, owner.as_deref(), &kind, prefer.or(current.as_deref()))?;
    if next != current {
        tx.execute("UPDATE projects SET status_id = ?2 WHERE id = ?1", params![id, next])?;
        record(tx, ctx, &schema::PROJECTS, id, mid)?;
    }
    Ok(())
}

/// Before `check_project`: a written `status_id` decides `status`.
pub(super) fn status_from_id(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match data.get("status_id") {
        Some(Json::String(sid)) => {
            let kind: Option<String> = tx.query_row("SELECT type FROM project_statuses WHERE id = ?1", [sid], |r| r.get(0)).optional().map_err(db(m))?;
            let Some(kind) = kind else { return fail(m, format!("project status '{sid}' does not exist")) };
            if let Some(s) = str_field(data, "status")
                && s != kind
            {
                return fail(m, "status and status_id disagree");
            }
            data.insert("status".into(), json!(kind));
        }
        Some(Json::Null) => {
            data.remove("status_id");
        }
        Some(_) => return fail(m, "status_id must be a project status id"),
        None => {}
    }
    Ok(())
}

/// After `projects::check` (the lead team is final): the status must come from the project's set.
pub(super) fn fill_status_id(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let touches = ["status", "status_id", "lead_team_id", "team_ids"].iter().any(|k| data.contains_key(*k));
    if before.is_some() && !touches {
        return Ok(());
    }
    let lead = merged(data, before, "lead_team_id").and_then(Json::as_str).map(str::to_string);
    let kind = merged(data, before, "status").and_then(Json::as_str).unwrap_or("backlog").to_string();
    let owner = set_owner(tx, lead.as_deref()).map_err(db(m))?;
    if let Some(sid) = str_field(data, "status_id") {
        let in_set: Option<String> = tx.query_row("SELECT team_id FROM project_statuses WHERE id = ?1", [sid], |r| r.get(0)).optional().map_err(db(m))?.flatten();
        if in_set != owner {
            return fail(m, if owner.is_some() { "that status is not one of this project's team's statuses" } else { "that status is a team's own; this project uses the workspace's statuses" });
        }
        return Ok(());
    }
    let current = before.and_then(|b| b["status_id"].as_str());
    let next = pick(tx, owner.as_deref(), &kind, current).map_err(db(m))?;
    if next.as_deref() != current || before.is_none() {
        data.insert("status_id".into(), json!(next));
    }
    Ok(())
}

fn may_edit_workspace_set(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation) -> Result<(), MutationError> {
    if ctx.actor_id.is_empty() {
        return Ok(());
    }
    let role = crate::auth::role_of(tx, ctx.actor_id).map_err(db(m))?;
    if role.as_deref().is_some_and(crate::access::is_admin_role) { Ok(()) } else { fail(m, "only admins can change the workspace's project statuses") }
}

fn status_before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let kind = str_field(data, "type").unwrap_or_default().to_string();
    if !schema::PROJECT_STATUSES.contains(&kind.as_str()) {
        return fail(m, format!("project status type must be one of {}", schema::PROJECT_STATUSES.join(", ")));
    }
    let team = str_field(data, "team_id").map(str::to_string);
    match &team {
        None => may_edit_workspace_set(tx, ctx, m)?,
        Some(t) => {
            let custom: Option<bool> = tx.query_row("SELECT project_statuses_custom FROM teams WHERE id = ?1", [t], |r| r.get(0)).optional().map_err(db(m))?;
            match custom {
                None => return fail(m, format!("team '{t}' does not exist")),
                Some(false) => return fail(m, "this team uses the workspace's project statuses; switch on its own statuses first"),
                Some(true) => {}
            }
        }
    }
    check_status_name(tx, m, &m.id, data, team.as_deref())?;
    if data.get("position").is_none_or(Json::is_null) {
        let max: f64 = tx.query_row("SELECT COALESCE(MAX(position), -1) FROM project_statuses WHERE team_id IS ?1", [&team], |r| r.get(0)).map_err(db(m))?;
        data.insert("position".into(), json!(max + 1.0));
    }
    data.insert("created_at".into(), json!(ctx.ts));
    Ok(())
}

fn check_status_name(tx: &Transaction<'_>, m: &Mutation, id: &str, data: &mut Map<String, Json>, team: Option<&str>) -> Result<(), MutationError> {
    let Some(name) = str_field(data, "name") else { return Ok(()) };
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return fail(m, "a project status needs a name");
    }
    if name.chars().count() > 60 {
        return fail(m, "project status names are at most 60 characters");
    }
    let clash: i64 = tx
        .query_row("SELECT COUNT(*) FROM project_statuses WHERE id != ?1 AND team_id IS ?2 AND lower(name) = lower(?3)", params![id, team, name], |r| r.get(0))
        .map_err(db(m))?;
    if clash > 0 {
        return fail(m, format!("a project status named \"{name}\" already exists"));
    }
    data.insert("name".into(), json!(name));
    if let Some(d) = str_field(data, "description").map(str::trim) {
        let d = if d.is_empty() { Json::Null } else { json!(d.chars().take(255).collect::<String>()) };
        data.insert("description".into(), d);
    }
    Ok(())
}

fn status_before_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if data.get("type").is_some_and(|t| t.as_str() != before["type"].as_str()) {
        return fail(m, "a project status keeps its type; add a status of the other type instead");
    }
    if data.get("team_id").is_some_and(|t| t.as_str() != before["team_id"].as_str()) {
        return fail(m, "a project status cannot move to another set");
    }
    let team = before["team_id"].as_str().map(str::to_string);
    if team.is_none() {
        may_edit_workspace_set(tx, ctx, m)?;
    }
    check_status_name(tx, m, &m.id, data, team.as_deref())
}

fn status_before_delete(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json) -> Result<(), MutationError> {
    let team = before["team_id"].as_str().map(str::to_string);
    if team.is_none() {
        may_edit_workspace_set(tx, ctx, m)?;
    }
    let kind = before["type"].as_str().unwrap_or_default().to_string();
    let others: Vec<String> = statuses_of(tx, team.as_deref())
        .map_err(db(m))?
        .into_iter()
        .filter(|(id, _, t)| *id != m.id && *t == kind)
        .map(|(id, _, _)| id)
        .collect();
    let Some(next) = others.first() else {
        return fail(m, format!("each set keeps at least one {} status", type_title(&kind)));
    };
    let using: Vec<String> = tx.prepare("SELECT id FROM projects WHERE status_id = ?1").map_err(db(m))?.query_map([&m.id], |r| r.get(0)).map_err(db(m))?.collect::<Result<_, _>>().map_err(db(m))?;
    for p in using {
        tx.execute("UPDATE projects SET status_id = ?2 WHERE id = ?1", params![p, next]).map_err(db(m))?;
        record(tx, ctx, &schema::PROJECTS, &p, m.mutation_id.as_deref()).map_err(db(m))?;
    }
    Ok(())
}

fn type_title(kind: &str) -> &'static str {
    match kind {
        "backlog" => "Backlog",
        "planned" => "Planned",
        "started" => "In Progress",
        "paused" => "Paused",
        "completed" => "Completed",
        _ => "Canceled",
    }
}

/// `teams.project_statuses_custom`: switching it on copies the set the team inherits (its nearest
/// parent's with one, else the workspace's) into the team; switching it off removes the team's
/// set. Runs before the team row is written; `after_team_update` moves the projects.
pub(super) fn before_team_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let Some(v) = data.get("project_statuses_custom") else { return Ok(()) };
    let on = flag(Some(v));
    data.insert("project_statuses_custom".into(), json!(on));
    if flag(before.get("project_statuses_custom")) == on || !on {
        return Ok(());
    }
    let team = m.id.clone();
    let mid = m.mutation_id.as_deref();
    let inherited = match before["parent_team_id"].as_str() {
        Some(p) => set_owner(tx, Some(p)).map_err(db(m))?,
        None => None,
    };
    let rows: Vec<(String, String, Option<String>, Option<String>, f64)> = tx
        .prepare("SELECT name, type, color, description, position FROM project_statuses WHERE team_id IS ?1 ORDER BY position, created_at, id")
        .map_err(db(m))?
        .query_map([&inherited], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .map_err(db(m))?
        .collect::<Result<_, _>>()
        .map_err(db(m))?;
    for (name, kind, color, description, position) in rows {
        let id = new_id();
        tx.execute(
            "INSERT INTO project_statuses (id, team_id, name, type, color, description, position, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![id, team, name, kind, color, description, position, ctx.ts],
        )
        .map_err(db(m))?;
        record(tx, ctx, &PROJECT_STATUSES, &id, mid).map_err(db(m))?;
    }
    Ok(())
}

/// After a team write: when its own set was switched on or off, or it moved under another
/// parent, the projects it and its sub-teams lead move into the set they now use (by name and
/// type, else the first of the type). A set switched off goes once nothing uses it.
pub(crate) fn after_team_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json) -> Result<(), MutationError> {
    let Some(after) = super::read_row(tx, &schema::TEAMS, &m.id).map_err(db(m))? else { return Ok(()) };
    let toggled = flag(before.get("project_statuses_custom")) != flag(after.get("project_statuses_custom"));
    let moved = before["parent_team_id"] != after["parent_team_id"];
    if !toggled && !moved {
        return Ok(());
    }
    let mid = m.mutation_id.as_deref();
    for p in projects_under(tx, &m.id).map_err(db(m))? {
        let current: Option<String> = tx.query_row("SELECT status_id FROM projects WHERE id = ?1", [&p], |r| r.get(0)).map_err(db(m))?;
        remap_project_as(tx, ctx, &p, current.as_deref(), mid).map_err(db(m))?;
    }
    if toggled && !flag(after.get("project_statuses_custom")) {
        let ids: Vec<String> = statuses_of(tx, Some(&m.id)).map_err(db(m))?.into_iter().map(|(id, _, _)| id).collect();
        for id in ids {
            super::delete_cascading(tx, ctx, &PROJECT_STATUSES, &id, mid).map_err(db(m))?;
        }
    }
    Ok(())
}

/// After a project write: a project whose lead team changed moves into its new set. (Writes
/// through `fill_status_id` already pick; this covers the server setting the lead team.)
pub(crate) fn after_lead_team_set(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, project: &str) -> rusqlite::Result<()> {
    remap_project(tx, ctx, project, None)
}

// MARK: project labels

struct PLabel {
    team: Option<String>,
    name: String,
    parent: Option<String>,
    group: bool,
    exclusive: bool,
}

fn plabel(conn: &Connection, id: &str) -> rusqlite::Result<Option<PLabel>> {
    conn.query_row("SELECT team_id, name, parent_id, is_group, exclusive FROM project_labels WHERE id = ?1", [id], |r| {
        Ok(PLabel { team: r.get(0)?, name: r.get(1)?, parent: r.get(2)?, group: r.get::<_, Option<i64>>(3)?.unwrap_or(0) != 0, exclusive: r.get::<_, Option<i64>>(4)?.unwrap_or(0) != 0 })
    })
    .optional()
}

fn projects_with(tx: &Transaction<'_>, label: &str) -> rusqlite::Result<Vec<(String, Vec<String>)>> {
    tx.prepare("SELECT id, label_ids FROM projects WHERE EXISTS (SELECT 1 FROM json_each(projects.label_ids) WHERE value = ?1)")?
        .query_map([label], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .map(|r| r.map(|(id, l)| (id, serde_json::from_str::<Json>(&l).ok().map(|v| ids_of(Some(&v))).unwrap_or_default())))
        .collect()
}

/// Name, scope and group rules for a project label as it will be after this write.
pub(super) fn label_before_write(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    if let Some(b) = before
        && data.get("team_id").is_some_and(|t| t.as_str() != b["team_id"].as_str())
    {
        return fail(m, "a project label cannot move between the workspace and a team");
    }
    for f in ["is_group", "exclusive"] {
        if let Some(v) = data.get(f) {
            let v = flag(Some(v));
            data.insert(f.into(), json!(v));
        } else if before.is_none() {
            // New groups are single-choice unless they say otherwise.
            let default = f == "exclusive" && flag(data.get("is_group"));
            data.insert(f.into(), json!(default));
        }
    }
    if let Some(name) = str_field(data, "name") {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.chars().count() > 60 {
            return fail(m, "project label names are at most 60 characters");
        }
        data.insert("name".into(), json!(name));
    }
    if let Some(d) = str_field(data, "description").map(str::trim) {
        let d = if d.is_empty() { Json::Null } else { json!(d.chars().take(500).collect::<String>()) };
        data.insert("description".into(), d);
    }
    let team = merged(data, before, "team_id").and_then(Json::as_str).map(str::to_string);
    if let Some(t) = &team {
        let n: i64 = tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1", [t], |r| r.get(0)).map_err(db(m))?;
        if n == 0 {
            return fail(m, format!("team '{t}' does not exist"));
        }
    }
    let name = merged(data, before, "name").and_then(Json::as_str).unwrap_or_default().to_string();
    let group = flag(merged(data, before, "is_group"));
    let clash: Option<Option<String>> = tx
        .query_row(
            "SELECT team_id FROM project_labels WHERE id != ?1 AND lower(name) = lower(?2) AND COALESCE(is_group, 0) = ?3 AND team_id IS ?4 LIMIT 1",
            params![m.id, name, group, team],
            |r| r.get(0),
        )
        .optional()
        .map_err(db(m))?;
    if clash.is_some() {
        let what = if group { "project label group" } else { "project label" };
        return fail(m, if team.is_some() { format!("this team already has a {what} named \"{name}\"") } else { format!("a workspace {what} named \"{name}\" already exists") });
    }
    if flag(merged(data, before, "exclusive")) && !group {
        return fail(m, "only a label group can be single-choice");
    }
    let parent = merged(data, before, "parent_id").and_then(Json::as_str).map(str::to_string);
    if let Some(p) = &parent {
        if group {
            return fail(m, "label groups cannot be nested");
        }
        let Some(g) = plabel(tx, p).map_err(db(m))? else { return fail(m, format!("project label '{p}' does not exist")) };
        if !g.group {
            return fail(m, format!("\"{}\" is not a label group", g.name));
        }
        if g.team != team {
            return fail(m, "a label and its group belong to the same team (or both to the workspace)");
        }
    }
    let carried = projects_with(tx, &m.id).map_err(db(m))?;
    if group && before.is_some_and(|b| !flag(b.get("is_group"))) && !carried.is_empty() {
        return fail(m, "projects carry this label; remove it from them before making it a group");
    }
    // A label moving into a single-choice group, or a group turning single-choice, must not leave
    // a project with two of its labels.
    let exclusive_group = match (&parent, group) {
        (_, true) if flag(merged(data, before, "exclusive")) => Some(m.id.clone()),
        (Some(p), false) if plabel(tx, p).map_err(db(m))?.is_some_and(|g| g.exclusive) => Some(p.clone()),
        _ => None,
    };
    if let Some(g) = exclusive_group {
        let mut members: Vec<String> = tx.prepare("SELECT id FROM project_labels WHERE parent_id = ?1").map_err(db(m))?.query_map([&g], |r| r.get(0)).map_err(db(m))?.collect::<Result<_, _>>().map_err(db(m))?;
        if !group && !members.contains(&m.id) {
            members.push(m.id.clone());
        }
        let n: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM projects p WHERE (SELECT COUNT(*) FROM json_each(p.label_ids) j WHERE j.value IN (SELECT value FROM json_each(?1))) > 1",
                [serde_json::to_string(&members).unwrap_or_default()],
                |r| r.get(0),
            )
            .map_err(db(m))?;
        if n > 0 {
            return fail(m, format!("{n} project{} would carry more than one label of a single-choice group", if n == 1 { "" } else { "s" }));
        }
    }
    Ok(())
}

/// A project's final `label_ids` (after `structure::check_project_extras`): no groups, labels of
/// the project's teams only, one per single-choice group. Leaving a team drops its labels.
pub(super) fn check_project_labels(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    if !data.contains_key("label_ids") && !data.contains_key("team_ids") {
        return Ok(());
    }
    let explicit = data.contains_key("label_ids");
    let teams = ids_of(merged(data, before, "team_ids"));
    let ids = ids_of(merged(data, before, "label_ids"));
    let mut keep: Vec<String> = vec![];
    let mut picked: Vec<(String, String)> = vec![];
    for id in &ids {
        let Some(l) = plabel(tx, id).map_err(db(m))? else { continue };
        if l.group {
            return fail(m, format!("\"{}\" is a label group; pick one of its labels", l.name));
        }
        if let Some(t) = &l.team
            && !teams.contains(t)
        {
            let newly = explicit && !ids_of(before.and_then(|b| b.get("label_ids"))).contains(id);
            if newly {
                return fail(m, format!("\"{}\" is a team label for a team this project isn't in", l.name));
            }
            // Its team left: a remaining team's ungrouped label of the same name takes its place.
            if l.parent.is_none() {
                let twin: Option<String> = tx
                    .query_row(
                        "SELECT id FROM project_labels WHERE lower(name) = lower(?1) AND parent_id IS NULL AND COALESCE(is_group, 0) = 0 \
                         AND team_id IN (SELECT value FROM json_each(?2)) ORDER BY created_at, id LIMIT 1",
                        params![l.name, serde_json::to_string(&teams).unwrap_or_default()],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(db(m))?;
                if let Some(t) = twin
                    && !keep.contains(&t)
                    && !ids.contains(&t)
                {
                    keep.push(t);
                }
            }
            continue;
        }
        if let Some(p) = &l.parent
            && plabel(tx, p).map_err(db(m))?.is_some_and(|g| g.exclusive)
        {
            if let Some((_, other)) = picked.iter().find(|(g, _)| g == p) {
                let group_name = plabel(tx, p).map_err(db(m))?.map(|g| g.name).unwrap_or_default();
                return fail(m, format!("\"{group_name}\" allows one label per project (\"{other}\" and \"{}\")", l.name));
            }
            picked.push((p.clone(), l.name.clone()));
        }
        keep.push(id.clone());
    }
    if keep != ids || explicit {
        data.insert("label_ids".into(), json!(keep));
    }
    Ok(())
}

// MARK: dependencies

fn relation_before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let kind = str_field(data, "type").unwrap_or("blocks").to_string();
    if !RELATION_TYPES.contains(&kind.as_str()) {
        return fail(m, "a project dependency's type is blocks");
    }
    data.insert("type".into(), json!(kind));
    let a = str_field(data, "project_id").unwrap_or_default().to_string();
    let b = str_field(data, "related_project_id").unwrap_or_default().to_string();
    for p in [&a, &b] {
        let live: Option<bool> = tx.query_row("SELECT deleted_at IS NULL FROM projects WHERE id = ?1", [p], |r| r.get(0)).optional().map_err(db(m))?;
        match live {
            None => return fail(m, format!("project '{p}' does not exist")),
            Some(false) => return fail(m, "that project is in Recently deleted"),
            Some(true) => {}
        }
    }
    if a == b {
        return fail(m, "a project cannot block itself");
    }
    let dup: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM project_relations WHERE (project_id = ?1 AND related_project_id = ?2) OR (project_id = ?2 AND related_project_id = ?1)",
            params![a, b],
            |r| r.get(0),
        )
        .map_err(db(m))?;
    if dup > 0 {
        return fail(m, "these projects already depend on each other");
    }
    // Loop check: following "blocks" from the blocked project must never come back to `a`.
    let mut seen = vec![b.clone()];
    let mut queue = vec![b.clone()];
    while let Some(p) = queue.pop() {
        let next: Vec<String> = tx.prepare_cached("SELECT related_project_id FROM project_relations WHERE project_id = ?1").map_err(db(m))?.query_map([&p], |r| r.get(0)).map_err(db(m))?.collect::<Result<_, _>>().map_err(db(m))?;
        for n in next {
            if n == a {
                return fail(m, "that dependency would make a loop");
            }
            if !seen.contains(&n) {
                seen.push(n.clone());
                queue.push(n);
            }
        }
    }
    data.insert("creator_id".into(), json!(ctx.actor_id));
    data.insert("created_at".into(), json!(ctx.ts));
    Ok(())
}

/// A project's (start, target) dates.
pub(crate) type Dates = (Option<String>, Option<String>);

/// A project's dependencies (`project_relations` rows, either side).
pub(crate) fn relations_of(conn: &Connection, project: &str) -> rusqlite::Result<Vec<Json>> {
    crate::compat::db::rows(conn, &PROJECT_RELATIONS, "WHERE project_id = ?1 OR related_project_id = ?1 ORDER BY created_at, id", [project])
}

/// What a project's dependencies say about it, for filters: `any`, `blocking`, `blockedBy` and
/// `violated` (a blocker ends after the blocked project starts). `id` is the project, `edges`
/// its dependencies as (blocker, blocked), `dates` each project's (start, target).
pub(crate) fn facts_from(id: &str, edges: &[(String, String)], dates: &dyn Fn(&str) -> rusqlite::Result<Dates>) -> rusqlite::Result<Vec<String>> {
    let mut out = vec![];
    if edges.is_empty() {
        return Ok(out);
    }
    out.push("any".to_string());
    let mut violated = false;
    for (blocker, blocked) in edges {
        out.push(if blocker == id { "blocking" } else { "blockedBy" }.to_string());
        let (_, end) = dates(blocker)?;
        let (start, target) = dates(blocked)?;
        if let (Some(end), Some(start)) = (end, start.or(target))
            && end > start
        {
            violated = true;
        }
    }
    if violated {
        out.push("violated".to_string());
    }
    out.sort();
    out.dedup();
    Ok(out)
}

// MARK: hooks

pub(super) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match entity.name {
        "project_statuses" => status_before_create(tx, ctx, m, data),
        "project_relations" => relation_before_create(tx, ctx, m, data),
        _ => Ok(()),
    }
}

pub(super) fn before_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match entity.name {
        "project_statuses" => status_before_update(tx, ctx, m, before, data),
        "project_relations" => fail(m, "a dependency cannot be changed; remove it and add another"),
        _ => Ok(()),
    }
}

pub(super) fn before_delete(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> Result<(), MutationError> {
    match entity.name {
        "project_statuses" => status_before_delete(tx, ctx, m, before),
        _ => Ok(()),
    }
}

/// Read a status row (tests and the GraphQL API).
pub fn status_row(conn: &Connection, id: &str) -> rusqlite::Result<Option<Json>> {
    read_row(conn, &PROJECT_STATUSES, id)
}
