//! Sub-teams (TEAM-18 to TEAM-23, MEM-09): teams nest under a parent team to mirror the
//! organisation.
//!
//! - `teams.parent_team_id`: the parent. A hierarchy is at most [`MAX_LEVELS`] teams deep and
//!   never loops. Only owners of the team and workspace admins change it (`teams::OWNER_FIELDS`),
//!   and only someone who manages the new parent may nest a team under it.
//! - Members: a sub-team's members are members of its parent. Adding someone to a sub-team adds
//!   them up the chain; nesting a team adds its members to the new parent; removing someone from a
//!   parent removes them from its sub-teams.
//! - Cycles: a sub-team follows its parent's cycle schedule ([`CYCLE_FIELDS`]), copied on
//!   nesting and whenever the parent changes it; the sub-team cannot change it while nested.
//! - `teams.inherit_estimates`: the sub-team uses its parent's estimate settings the same way.
//! - `teams.inherit_workflow`: the sub-team uses its parent's workflow. Its statuses mirror the
//!   parent's one to one (`workflow_states.inherited_from` names the parent status); the parent's
//!   status changes reach every inheriting sub-team, and the sub-team cannot edit them. Turning
//!   it on (or nesting with it on) maps each of the team's own statuses onto a parent status:
//!   the nest plan's choice, else the same name and category, else the first of the category.
//! - Labels and templates: issues of a sub-team may carry labels of every team above it, and use
//!   their issue templates. A team label may not share its name with a label above or below it in
//!   the hierarchy; nesting resolves such clashes by merging into the parent's label (default) or
//!   renaming (the nest plan).
//! - Un-nesting (clearing the parent, or moving to another parent) detaches: inherited statuses
//!   and labels its issues use become the team's own copies, the rest are dropped; template
//!   defaults pointing above are cleared. Turning `inherit_workflow` off detaches the workflow.
//! - Private parents: a sub-team of a private team is private. `teams.subteam_access` says who
//!   finds it: `restricted` (parent members see the team and may join it) or `private` (hidden;
//!   invite-only). [`discoverable`] feeds `access::Access`.
//!
//! The nest plan is a command field on the team update, never stored:
//! `{"statuses": {own status id: parent status id}, "labels": {label id: {"rename": name} | {"merge": true}}}`.

use crate::schema::{self, Entity};
use crate::store::{Ctx, Mutation, MutationError, delete_cascading, fail, read_row, record};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

/// Teams in one chain, the top-level team included.
pub const MAX_LEVELS: usize = 5;
/// The cycle schedule a sub-team takes from its parent.
pub const CYCLE_FIELDS: &[&str] = &["cycles_enabled", "cycles_off", "cycle_duration_weeks", "cycle_start_day", "cycle_cooldown_weeks", "upcoming_cycle_count", "cycle_first_start", "timezone"];
/// The estimate settings an inheriting sub-team takes from its parent.
pub const ESTIMATE_FIELDS: &[&str] = &["estimates_enabled", "estimate_scale", "estimate_extended", "estimate_allow_zero", "estimate_blank_as_one"];
pub const SUBTEAM_ACCESS: &[&str] = &["restricted", "private"];

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

// ---- the hierarchy -------------------------------------------------------------------------

pub fn parent_of(conn: &Connection, team: &str) -> rusqlite::Result<Option<String>> {
    Ok(conn.query_row("SELECT parent_team_id FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional()?.flatten())
}

/// The teams above `team`, nearest first.
pub fn ancestors(conn: &Connection, team: &str) -> rusqlite::Result<Vec<String>> {
    let mut out = vec![];
    let mut cur = parent_of(conn, team)?;
    while let Some(p) = cur {
        if out.contains(&p) || p == team || out.len() > 32 {
            break;
        }
        cur = parent_of(conn, &p)?;
        out.push(p);
    }
    Ok(out)
}

/// Whether `above` is `team` itself or a team above it.
pub fn is_self_or_ancestor(conn: &Connection, above: &str, team: &str) -> rusqlite::Result<bool> {
    Ok(above == team || ancestors(conn, team)?.iter().any(|a| a == above))
}

pub fn children(conn: &Connection, team: &str) -> rusqlite::Result<Vec<String>> {
    conn.prepare_cached("SELECT id FROM teams WHERE parent_team_id = ?1 ORDER BY name")?.query_map([team], |r| r.get(0))?.collect()
}

/// Every team below `team`, nearest first.
pub fn descendants(conn: &Connection, team: &str) -> rusqlite::Result<Vec<String>> {
    let mut out: Vec<String> = vec![];
    let mut queue = vec![team.to_string()];
    while let Some(t) = queue.pop() {
        for c in children(conn, &t)? {
            if c != team && !out.contains(&c) {
                out.push(c.clone());
                queue.push(c);
            }
        }
    }
    Ok(out)
}

/// Levels from `team` down to its deepest sub-team (1 for a team without sub-teams).
fn height(conn: &Connection, team: &str, guard: usize) -> rusqlite::Result<usize> {
    if guard > 32 {
        return Ok(1);
    }
    let mut best = 0;
    for c in children(conn, team)? {
        best = best.max(height(conn, &c, guard + 1)?);
    }
    Ok(best + 1)
}

/// The teams that rows of `team` may borrow labels and templates from: itself and every team above.
pub fn self_and_ancestors(conn: &Connection, team: &str) -> rusqlite::Result<Vec<String>> {
    let mut v = vec![team.to_string()];
    v.extend(ancestors(conn, team)?);
    Ok(v)
}

/// Restricted sub-teams of private parents that `user` finds without being in them (TEAM-22):
/// they are members of the parent and not guests.
pub fn discoverable(conn: &Connection, user: &str) -> rusqlite::Result<HashSet<String>> {
    if user.is_empty() || crate::auth::role_of(conn, user)?.as_deref().is_none_or(|r| r == "guest") {
        return Ok(HashSet::new());
    }
    let mut stmt = conn.prepare_cached(
        "SELECT c.id FROM teams c JOIN teams p ON p.id = c.parent_team_id \
         WHERE c.private = 1 AND p.private = 1 AND c.deleted_at IS NULL AND COALESCE(c.subteam_access, 'restricted') = 'restricted' \
         AND EXISTS (SELECT 1 FROM team_members m WHERE m.team_id = p.id AND m.user_id = ?1) \
         AND NOT EXISTS (SELECT 1 FROM team_members m WHERE m.team_id = c.id AND m.user_id = ?1)",
    )?;
    stmt.query_map([user], |r| r.get(0))?.collect()
}

fn flag(row: &Json, k: &str) -> bool {
    row.get(k).is_some_and(|v| v.as_bool().unwrap_or_else(|| v.as_i64() == Some(1)))
}

fn after_value<'a>(data: &'a Map<String, Json>, before: Option<&'a Json>, k: &str) -> Option<&'a Json> {
    data.get(k).or_else(|| before.and_then(|b| b.get(k)))
}

fn after_flag(data: &Map<String, Json>, before: Option<&Json>, k: &str) -> bool {
    after_value(data, before, k).is_some_and(|v| v.as_bool().unwrap_or_else(|| v.as_i64() == Some(1)))
}

/// A write the server makes on the actor's behalf (cascades), with every rule of the store but
/// the actor's own permissions.
fn as_server(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, entity: &str, id: &str, kind: &str, data: Json, mid: Option<&str>) -> Result<(), MutationError> {
    let m = Mutation { mutation_id: mid.map(str::to_string), entity: entity.into(), id: id.into(), kind: kind.into(), data: data.as_object().cloned().unwrap_or_default() };
    let saved = ctx.actor_id;
    ctx.actor_id = "";
    let r = crate::store::apply_internal(tx, ctx, &m);
    ctx.actor_id = saved;
    r
}

// ---- statuses ------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct St {
    id: String,
    name: String,
    ty: String,
    color: Option<String>,
    position: f64,
    description: Option<String>,
    locked: bool,
    inherited_from: Option<String>,
}

fn states(conn: &Connection, team: &str) -> rusqlite::Result<Vec<St>> {
    conn.prepare_cached("SELECT id, name, type, color, COALESCE(position, 0), description, COALESCE(locked, 0), inherited_from FROM workflow_states WHERE team_id = ?1 ORDER BY position, name")?
        .query_map([team], |r| {
            Ok(St { id: r.get(0)?, name: r.get(1)?, ty: r.get(2)?, color: r.get(3)?, position: r.get(4)?, description: r.get(5)?, locked: r.get::<_, i64>(6)? != 0, inherited_from: r.get(7)? })
        })?
        .collect()
}

/// Whether `team` takes its workflow from a parent.
pub fn inherits_workflow(conn: &Connection, team: &str) -> rusqlite::Result<bool> {
    Ok(conn.query_row("SELECT parent_team_id IS NOT NULL AND inherit_workflow = 1 FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional()?.unwrap_or(false))
}

/// The parent status each of the team's own statuses goes to: the plan's choice, else the same
/// name and category, else the same name, else the first of the category.
fn status_targets(child: &[St], parent: &[St], plan: Option<&Json>) -> Result<Vec<(String, String)>, String> {
    let mut out = vec![];
    for c in child {
        let chosen = plan.and_then(|p| p.get("statuses")).and_then(|s| s.get(&c.id)).and_then(Json::as_str);
        let target = if c.locked {
            parent.iter().find(|p| p.locked)
        } else if let Some(id) = chosen {
            match parent.iter().find(|p| p.id == id) {
                Some(p) => Some(p),
                None => return Err(format!("the status plan for \"{}\" must name one of the parent team's statuses", c.name)),
            }
        } else {
            let lower = c.name.to_lowercase();
            parent
                .iter()
                .find(|p| !p.locked && p.name.to_lowercase() == lower && p.ty == c.ty)
                .or_else(|| parent.iter().find(|p| !p.locked && p.name.to_lowercase() == lower))
                .or_else(|| parent.iter().find(|p| !p.locked && p.ty == c.ty))
                .or_else(|| parent.iter().find(|p| p.ty == "backlog" || p.ty == "unstarted"))
        };
        let Some(t) = target.or_else(|| parent.first()) else { return Err("the parent team has no statuses".into()) };
        out.push((c.id.clone(), t.id.clone()));
    }
    Ok(out)
}

fn write_mirror(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, mid: Option<&str>, team: &str, existing: Option<&str>, p: &St) -> rusqlite::Result<String> {
    let id = match existing {
        Some(id) => {
            tx.execute(
                "UPDATE workflow_states SET name = ?2, type = ?3, color = ?4, position = ?5, description = ?6, locked = ?7, inherited_from = ?8 WHERE id = ?1",
                params![id, p.name, p.ty, p.color, p.position, p.description, p.locked, p.id],
            )?;
            id.to_string()
        }
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO workflow_states (id, team_id, name, type, color, position, description, locked, inherited_from) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![id, team, p.name, p.ty, p.color, p.position, p.description, p.locked, p.id],
            )?;
            id
        }
    };
    record(tx, ctx, &schema::WORKFLOW_STATES, &id, mid)?;
    Ok(id)
}

fn move_issues(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, mid: Option<&str>, from: &str, to: &str) -> Result<(), MutationError> {
    let m = Mutation { mutation_id: mid.map(str::to_string), entity: "issues".into(), id: String::new(), kind: "update".into(), data: Map::new() };
    let ids: Vec<String> = tx.prepare("SELECT id FROM issues WHERE state_id = ?1").map_err(db(&m))?.query_map([from], |r| r.get(0)).map_err(db(&m))?.collect::<Result<_, _>>().map_err(db(&m))?;
    for id in ids {
        as_server(tx, ctx, "issues", &id, "update", json!({"state_id": to}), mid)?;
    }
    Ok(())
}

/// The team takes its parent's workflow: each own status maps onto a parent status (the first
/// one mapped there turns into its mirror, the others move their issues to it and go), and
/// parent statuses nothing maps to get a new mirror.
fn adopt_workflow(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, team: &str, parent: &str, plan: Option<&Json>) -> Result<(), MutationError> {
    let mid = m.mutation_id.as_deref();
    let ps = states(tx, parent).map_err(db(m))?;
    let cs = states(tx, team).map_err(db(m))?;
    let targets = match status_targets(&cs, &ps, plan) {
        Ok(t) => t,
        Err(e) => return fail(m, e),
    };
    let mut kept: HashMap<String, String> = HashMap::new(); // parent status → the team's mirror
    for (c, p) in &targets {
        if !kept.contains_key(p) {
            kept.insert(p.clone(), c.clone());
        }
    }
    for p in &ps {
        let existing = kept.get(&p.id).cloned();
        let id = write_mirror(tx, ctx, mid, team, existing.as_deref(), p).map_err(db(m))?;
        kept.insert(p.id.clone(), id.clone());
        sync_mirrors(tx, ctx, mid, &id).map_err(db(m))?;
    }
    for (c, p) in &targets {
        let dest = kept[p].clone();
        if *c == dest {
            continue;
        }
        move_issues(tx, ctx, mid, c, &dest)?;
        state_gone(tx, ctx, mid, team, c).map_err(db(m))?;
        delete_cascading(tx, ctx, &schema::WORKFLOW_STATES, c, mid).map_err(db(m))?;
    }
    // The workflow carries the triage queue switch (the parent's triage status came along).
    let triage: bool = tx.query_row("SELECT triage_enabled FROM teams WHERE id = ?1", [parent], |r| r.get(0)).map_err(db(m))?;
    tx.execute("UPDATE teams SET triage_enabled = ?2 WHERE id = ?1", params![team, triage]).map_err(db(m))?;
    Ok(())
}

/// A status used by issues of its team or, through mirrors, of an inheriting sub-team.
fn used_deep(conn: &Connection, state: &str, guard: usize) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM issues WHERE state_id = ?1", [state], |r| r.get(0))?;
    if n > 0 {
        return Ok(true);
    }
    if guard > 8 {
        return Ok(false);
    }
    let mirrors: Vec<String> = conn.prepare_cached("SELECT id FROM workflow_states WHERE inherited_from = ?1")?.query_map([state], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for mm in mirrors {
        if used_deep(conn, &mm, guard + 1)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The team stops inheriting: mirrors that issues use (or that keep a category, the default
/// status or the Duplicate status) become its own statuses; the rest go.
fn detach_workflow(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, team: &str) -> Result<(), MutationError> {
    let mid = m.mutation_id.as_deref();
    let all = states(tx, team).map_err(db(m))?;
    let (default, triage): (Option<String>, bool) = tx.query_row("SELECT default_state_id, triage_enabled FROM teams WHERE id = ?1", [team], |r| Ok((r.get(0)?, r.get(1)?))).map_err(db(m))?;
    let mut keep: HashSet<String> = HashSet::new();
    for s in &all {
        if s.inherited_from.is_none() || s.locked || default.as_deref() == Some(s.id.as_str()) || used_deep(tx, &s.id, 0).map_err(db(m))? {
            keep.insert(s.id.clone());
        }
    }
    // Every category the workflow had keeps one status (triage only while the queue is on).
    for s in &all {
        if s.ty == "triage" && !triage {
            continue;
        }
        if !all.iter().any(|o| o.ty == s.ty && keep.contains(&o.id)) {
            keep.insert(s.id.clone());
        }
    }
    for s in &all {
        if keep.contains(&s.id) {
            if s.inherited_from.is_some() {
                tx.execute("UPDATE workflow_states SET inherited_from = NULL WHERE id = ?1", [&s.id]).map_err(db(m))?;
                record(tx, ctx, &schema::WORKFLOW_STATES, &s.id, mid).map_err(db(m))?;
            }
        } else {
            state_gone(tx, ctx, mid, team, &s.id).map_err(db(m))?;
            delete_cascading(tx, ctx, &schema::WORKFLOW_STATES, &s.id, mid).map_err(db(m))?;
        }
    }
    Ok(())
}

/// Mirrors of `state` in inheriting sub-teams follow it (created where missing), and theirs too.
pub(crate) fn sync_mirrors(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, mid: Option<&str>, state: &str) -> rusqlite::Result<()> {
    let Some(team) = tx.query_row("SELECT team_id FROM workflow_states WHERE id = ?1", [state], |r| r.get::<_, String>(0)).optional()? else { return Ok(()) };
    let Some(src) = states(tx, &team)?.into_iter().find(|s| s.id == state) else { return Ok(()) };
    for c in children(tx, &team)? {
        if !inherits_workflow(tx, &c)? {
            continue;
        }
        let existing: Option<String> = tx.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND inherited_from = ?2", params![c, state], |r| r.get(0)).optional()?;
        let id = write_mirror(tx, ctx, mid, &c, existing.as_deref(), &src)?;
        sync_mirrors(tx, ctx, mid, &id)?;
    }
    Ok(())
}

/// `state` of `team` is about to go (or just went): mirrors of it in inheriting sub-teams go too,
/// their issues moving to the first remaining status of the same category.
fn state_gone(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, mid: Option<&str>, team: &str, state: &str) -> rusqlite::Result<()> {
    for c in children(tx, team)? {
        let mirror: Option<(String, String)> = tx.query_row("SELECT id, type FROM workflow_states WHERE team_id = ?1 AND inherited_from = ?2", params![c, state], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((mirror, ty)) = mirror else { continue };
        let dest: Option<String> = tx
            .query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 AND id != ?3 ORDER BY position LIMIT 1", params![c, ty, mirror], |r| r.get(0))
            .optional()?;
        let dest = match dest {
            Some(d) => Some(d),
            None => tx.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND id != ?2 AND type IN ('backlog','unstarted') ORDER BY position LIMIT 1", params![c, mirror], |r| r.get(0)).optional()?,
        };
        if let Some(dest) = dest {
            move_issues(tx, ctx, mid, &mirror, &dest).map_err(|e| rusqlite::Error::InvalidParameterName(e.message))?;
        }
        state_gone(tx, ctx, mid, &c, &mirror)?;
        delete_cascading(tx, ctx, &schema::WORKFLOW_STATES, &mirror, mid)?;
    }
    Ok(())
}

/// Inheriting sub-teams of `team` match its statuses again (after the server changed them
/// without a status write, such as the triage queue switch).
fn refresh_mirrors(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, team: &str) -> Result<(), MutationError> {
    let mid = m.mutation_id.as_deref();
    let triage: bool = tx.query_row("SELECT triage_enabled FROM teams WHERE id = ?1", [team], |r| r.get(0)).map_err(db(m))?;
    for s in states(tx, team).map_err(db(m))? {
        sync_mirrors(tx, ctx, mid, &s.id).map_err(db(m))?;
    }
    for c in children(tx, team).map_err(db(m))? {
        if !inherits_workflow(tx, &c).map_err(db(m))? {
            continue;
        }
        let stale: Vec<String> = tx
            .prepare("SELECT id FROM workflow_states WHERE team_id = ?1 AND inherited_from IS NOT NULL AND inherited_from NOT IN (SELECT id FROM workflow_states WHERE team_id = ?2)")
            .map_err(db(m))?
            .query_map(params![c, team], |r| r.get(0))
            .map_err(db(m))?
            .collect::<Result<_, _>>()
            .map_err(db(m))?;
        for id in stale {
            let ty: String = tx.query_row("SELECT type FROM workflow_states WHERE id = ?1", [&id], |r| r.get(0)).map_err(db(m))?;
            let dest: Option<String> = tx
                .query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND id != ?2 AND (type = ?3 OR type IN ('backlog','unstarted')) ORDER BY type = ?3 DESC, position LIMIT 1", params![c, id, ty], |r| r.get(0))
                .optional()
                .map_err(db(m))?;
            if let Some(dest) = dest {
                move_issues(tx, ctx, mid, &id, &dest)?;
            }
            state_gone(tx, ctx, mid, &c, &id).map_err(db(m))?;
            delete_cascading(tx, ctx, &schema::WORKFLOW_STATES, &id, mid).map_err(db(m))?;
        }
        tx.execute("UPDATE teams SET triage_enabled = ?2 WHERE id = ?1", params![c, triage]).map_err(db(m))?;
        record(tx, ctx, &schema::TEAMS, &c, mid).map_err(db(m))?;
        refresh_mirrors(tx, ctx, m, &c)?;
    }
    Ok(())
}

// ---- labels --------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Lbl {
    id: String,
    team: Option<String>,
    name: String,
    color: Option<String>,
    description: Option<String>,
    parent: Option<String>,
    group: bool,
}

fn labels_of(conn: &Connection, teams: &[String]) -> rusqlite::Result<Vec<Lbl>> {
    let mut out = vec![];
    let mut stmt = conn.prepare_cached("SELECT id, team_id, name, color, description, parent_id, COALESCE(is_group, 0) FROM labels WHERE team_id = ?1 ORDER BY name")?;
    for t in teams {
        for row in stmt.query_map([t], |r| {
            Ok(Lbl { id: r.get(0)?, team: r.get(1)?, name: r.get(2)?, color: r.get(3)?, description: r.get(4)?, parent: r.get(5)?, group: r.get::<_, i64>(6)? != 0 })
        })? {
            out.push(row?);
        }
    }
    Ok(out)
}

/// Label clashes between the teams being nested (`team` and its sub-teams) and the teams above
/// the new parent (the parent included): same name, both labels or both groups.
fn label_clashes(conn: &Connection, team: &str, parent: &str) -> rusqlite::Result<Vec<(Lbl, Lbl)>> {
    let mut below = vec![team.to_string()];
    below.extend(descendants(conn, team)?);
    let above = self_and_ancestors(conn, parent)?;
    let mine = labels_of(conn, &below)?;
    let theirs = labels_of(conn, &above)?;
    Ok(mine
        .into_iter()
        .filter_map(|l| theirs.iter().find(|t| t.group == l.group && t.name.to_lowercase() == l.name.to_lowercase()).map(|t| (l, t.clone())))
        .collect())
}

fn relabel(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, mid: Option<&str>, from: &str, to: &str, teams: &[String]) -> rusqlite::Result<()> {
    let rows: Vec<(String, String, String)> = tx
        .prepare("SELECT id, team_id, label_ids FROM issues WHERE EXISTS (SELECT 1 FROM json_each(issues.label_ids) WHERE value = ?1)")?
        .query_map([from], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (id, team, list) in rows {
        if !teams.contains(&team) {
            continue;
        }
        let ids: Vec<String> = serde_json::from_str::<Vec<String>>(&list).unwrap_or_default();
        let mut out: Vec<String> = vec![];
        for x in ids {
            let x = if x == from { to.to_string() } else { x };
            if !out.contains(&x) {
                out.push(x);
            }
        }
        tx.execute("UPDATE issues SET label_ids = ?1, updated_at = ?3 WHERE id = ?2", params![json!(out).to_string(), id, ctx.ts])?;
        record(tx, ctx, &schema::ISSUES, &id, mid)?;
    }
    Ok(())
}

fn resolve_label_clashes(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, team: &str, parent: &str, plan: Option<&Json>) -> Result<(), MutationError> {
    let mid = m.mutation_id.as_deref();
    let mut below = vec![team.to_string()];
    below.extend(descendants(tx, team).map_err(db(m))?);
    let above_names: HashSet<String> = labels_of(tx, &self_and_ancestors(tx, parent).map_err(db(m))?).map_err(db(m))?.into_iter().map(|l| l.name.to_lowercase()).collect();
    for (mine, theirs) in label_clashes(tx, team, parent).map_err(db(m))? {
        let choice = plan.and_then(|p| p.get("labels")).and_then(|l| l.get(&mine.id));
        let rename = choice.and_then(|c| c.get("rename")).and_then(Json::as_str).map(|s| s.trim().to_string());
        let rename = match rename {
            Some(r) => Some(r),
            // Groups cannot merge: they keep their labels under a name that says whose they are.
            None if mine.group => {
                let key: String = tx.query_row("SELECT key FROM teams WHERE id = ?1", [mine.team.as_deref().unwrap_or(team)], |r| r.get(0)).map_err(db(m))?;
                Some(format!("{} ({key})", mine.name))
            }
            None => None,
        };
        match rename {
            Some(name) => {
                if name.is_empty() || above_names.contains(&name.to_lowercase()) {
                    return fail(m, format!("\"{}\" still clashes with a label of the parent team; pick another name", if name.is_empty() { &mine.name } else { &name }));
                }
                as_server(tx, ctx, "labels", &mine.id, "update", json!({"name": name}), mid)?;
            }
            None => {
                // Merge: the sub-team's issues carry the parent's label instead.
                relabel(tx, ctx, mid, &mine.id, &theirs.id, &below).map_err(db(m))?;
                delete_cascading(tx, ctx, &schema::LABELS, &mine.id, mid).map_err(db(m))?;
            }
        }
    }
    Ok(())
}

/// Labels of teams above (`above`) that issues of `team` and its sub-teams carry become copies
/// in `team`; the issues carry the copies.
fn copy_used_labels(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, team: &str, above: &[String]) -> Result<(), MutationError> {
    let mid = m.mutation_id.as_deref();
    let mut below = vec![team.to_string()];
    below.extend(descendants(tx, team).map_err(db(m))?);
    let inherited = labels_of(tx, above).map_err(db(m))?;
    let mut groups: HashMap<String, String> = HashMap::new();
    for l in inherited.iter().filter(|l| !l.group) {
        let used: i64 = tx
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM issues WHERE team_id IN ({}) AND EXISTS (SELECT 1 FROM json_each(issues.label_ids) WHERE value = ?1)",
                    below.iter().map(|t| format!("'{}'", t.replace('\'', "''"))).collect::<Vec<_>>().join(",")
                ),
                [&l.id],
                |r| r.get(0),
            )
            .map_err(db(m))?;
        if used == 0 {
            continue;
        }
        let parent_copy = match l.parent.as_ref().and_then(|p| inherited.iter().find(|g| &g.id == p)) {
            Some(g) => {
                if let Some(id) = groups.get(&g.id) {
                    Some(id.clone())
                } else {
                    let id = uuid::Uuid::new_v4().to_string();
                    tx.execute(
                        "INSERT INTO labels (id, team_id, name, color, description, is_group, exclusive, created_at) SELECT ?1, ?2, name, color, description, 1, exclusive, ?3 FROM labels WHERE id = ?4",
                        params![id, team, ctx.ts, g.id],
                    )
                    .map_err(db(m))?;
                    record(tx, ctx, &schema::LABELS, &id, mid).map_err(db(m))?;
                    groups.insert(g.id.clone(), id.clone());
                    Some(id)
                }
            }
            None => None,
        };
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO labels (id, team_id, name, color, description, parent_id, is_group, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
            params![id, team, l.name, l.color, l.description, parent_copy, ctx.ts],
        )
        .map_err(db(m))?;
        record(tx, ctx, &schema::LABELS, &id, mid).map_err(db(m))?;
        relabel(tx, ctx, mid, &l.id, &id, &below).map_err(db(m))?;
    }
    Ok(())
}

// ---- the write hooks -----------------------------------------------------------------------

thread_local! {
    /// Who found which restricted sub-teams before a write that may change it (entity/id → user →
    /// teams), compared once it applied.
    static FOUND: RefCell<HashMap<String, HashMap<String, HashSet<String>>>> = RefCell::new(HashMap::new());
}

fn found_by(conn: &Connection, users: &HashSet<String>) -> rusqlite::Result<HashMap<String, HashSet<String>>> {
    let mut out = HashMap::new();
    for u in users {
        out.insert(u.clone(), discoverable(conn, u)?);
    }
    Ok(out)
}

fn members_of(conn: &Connection, team: &str) -> rusqlite::Result<Vec<String>> {
    conn.prepare_cached("SELECT user_id FROM team_members WHERE team_id = ?1")?.query_map([team], |r| r.get(0))?.collect()
}

/// Snapshots still waiting for their write's `after_write` (none between writes). For tests.
pub fn pending_found() -> usize {
    FOUND.with(|f| f.borrow().len())
}

/// A write is over, whether or not it applied: its snapshot goes (`store::apply`).
pub(crate) fn forget_found(m: &Mutation) {
    FOUND.with(|f| f.borrow_mut().remove(&format!("{}/{}", m.entity, m.id)));
}

fn has_any_hierarchy(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS (SELECT 1 FROM teams WHERE parent_team_id IS NOT NULL)", [], |r| r.get(0))
}

/// Sub-team rules for every write, run from `store::apply` after `teams::before_write`.
pub(crate) fn before_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let actor = ctx.actor_id;
    match (entity.name, m.kind.as_str()) {
        ("teams", "create") => {
            data.remove("nest_plan");
            check_values(m, data)?;
            if let Some(parent) = data.get("parent_team_id").and_then(Json::as_str).map(str::to_string) {
                check_parent(tx, m, None, &parent)?;
                if !actor.is_empty() && !crate::teams::manages(tx, &parent, actor).map_err(db(m))? {
                    return fail(m, "only admins and owners of the parent team can create a sub-team under it");
                }
                take_from_parent(tx, m, &parent, data, None)?;
            } else {
                data.remove("parent_team_id");
            }
        }
        ("teams", "update") => {
            let plan = data.remove("nest_plan");
            check_values(m, data)?;
            let Some(before) = read_row(tx, &schema::TEAMS, &m.id).map_err(db(m))? else { return Ok(()) };
            let old = before["parent_team_id"].as_str().map(str::to_string);
            let new = match data.get("parent_team_id") {
                Some(Json::String(p)) => Some(p.clone()),
                Some(_) => None,
                None => old.clone(),
            };
            let moving = new != old;
            if data.contains_key("parent_team_id") || data.contains_key("private") || data.contains_key("subteam_access") || data.contains_key("deleted_at") {
                remember_found(tx, m, data)?;
            }
            if data.get("deleted_at").is_some_and(Json::is_string) || data.get("retired_at").is_some_and(Json::is_string) {
                let kids = children(tx, &m.id).map_err(db(m))?;
                if !kids.is_empty() && before["deleted_at"].is_null() && before["retired_at"].is_null() {
                    return fail(m, format!("this team has {} sub-team{}: move them out of it first", kids.len(), if kids.len() == 1 { "" } else { "s" }));
                }
            }
            if moving {
                if let Some(p) = &new {
                    check_parent(tx, m, Some(&m.id), p)?;
                    if !actor.is_empty() && !crate::teams::manages(tx, p, actor).map_err(db(m))? {
                        return fail(m, "only admins and owners of the parent team can nest a team under it");
                    }
                }
                if new.is_none() {
                    // A top-level team inherits nothing: a later nest starts unticked, with a preview.
                    for k in ["inherit_workflow", "inherit_estimates"] {
                        if flag(&before, k) || data.contains_key(k) {
                            data.insert(k.into(), json!(false));
                        }
                    }
                }
                if let Some(o) = &old {
                    let above = self_and_ancestors(tx, o).map_err(db(m))?;
                    if flag(&before, "inherit_workflow") {
                        detach_workflow(tx, ctx, m, &m.id)?;
                    }
                    copy_used_labels(tx, ctx, m, &m.id, &above)?;
                    clear_template_defaults(tx, ctx, m, &m.id, &above)?;
                }
                if let Some(p) = &new {
                    add_members_to(tx, ctx, m, &m.id, p)?;
                    take_from_parent(tx, m, p, data, Some(&before))?;
                    resolve_label_clashes(tx, ctx, m, &m.id, p, plan.as_ref())?;
                    if after_flag(data, Some(&before), "inherit_workflow") {
                        adopt_workflow(tx, ctx, m, &m.id, p, plan.as_ref())?;
                    }
                }
            } else if let Some(p) = &new {
                let was_wf = flag(&before, "inherit_workflow");
                let now_wf = after_flag(data, Some(&before), "inherit_workflow");
                if !actor.is_empty() {
                    let parent = read_row(tx, &schema::TEAMS, p).map_err(db(m))?.unwrap_or(Json::Null);
                    if CYCLE_FIELDS.iter().any(|k| data.get(*k).is_some_and(|v| !same(v, &parent[*k]))) {
                        return fail(m, format!("this team follows the cycle schedule of {}; change it there", parent["name"].as_str().unwrap_or("its parent")));
                    }
                    if now_wf == was_wf && after_flag(data, Some(&before), "inherit_estimates") && ESTIMATE_FIELDS.iter().any(|k| data.get(*k).is_some_and(|v| !same(v, &parent[*k]))) {
                        return fail(m, format!("this team uses the estimates of {}; change them there or stop using them", parent["name"].as_str().unwrap_or("its parent")));
                    }
                    if data.get("private").is_some_and(|v| v.as_bool() == Some(false)) && flag(&parent, "private") {
                        return fail(m, "a sub-team of a private team stays private");
                    }
                }
                if !flag(&before, "inherit_estimates") && after_flag(data, Some(&before), "inherit_estimates") {
                    take_from_parent(tx, m, p, data, Some(&before))?;
                }
                if !was_wf && now_wf {
                    adopt_workflow(tx, ctx, m, &m.id, p, plan.as_ref())?;
                } else if was_wf && !now_wf {
                    detach_workflow(tx, ctx, m, &m.id)?;
                }
            }
        }
        ("teams", "delete") => {
            let kids = children(tx, &m.id).map_err(db(m))?;
            if !kids.is_empty() {
                return fail(m, format!("this team has {} sub-team{}: move them out of it first", kids.len(), if kids.len() == 1 { "" } else { "s" }));
            }
            remember_found(tx, m, data)?;
        }
        ("team_members", "create" | "delete") => {
            if has_any_hierarchy(tx).map_err(db(m))? {
                remember_found(tx, m, data)?;
            }
        }
        ("workflow_states", _) if !actor.is_empty() => {
            let before = read_row(tx, entity, &m.id).map_err(db(m))?;
            let team = data.get("team_id").and_then(Json::as_str).or_else(|| before.as_ref().and_then(|b| b["team_id"].as_str())).unwrap_or_default().to_string();
            if inherits_workflow(tx, &team).map_err(db(m))? {
                let parent = parent_of(tx, &team).map_err(db(m))?.unwrap_or_default();
                let name: String = tx.query_row("SELECT name FROM teams WHERE id = ?1", [&parent], |r| r.get(0)).optional().map_err(db(m))?.unwrap_or_default();
                return fail(m, format!("this team uses the workflow of {name}; change statuses there"));
            }
        }
        ("labels", "create" | "update") if data.contains_key("name") || data.contains_key("team_id") => {
            let before = read_row(tx, entity, &m.id).map_err(db(m))?;
            let team = after_value(data, before.as_ref(), "team_id").and_then(Json::as_str).map(str::to_string);
            let name = after_value(data, before.as_ref(), "name").and_then(Json::as_str).map(|n| n.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase());
            let group = after_flag(data, before.as_ref(), "is_group");
            if let (Some(team), Some(name)) = (team, name) {
                let up = ancestors(tx, &team).map_err(db(m))?;
                let down = descendants(tx, &team).map_err(db(m))?;
                for (teams, whose) in [(up, "a parent team"), (down, "a sub-team")] {
                    if labels_of(tx, &teams).map_err(db(m))?.iter().any(|l| l.id != m.id && l.group == group && l.name.to_lowercase() == name) {
                        return fail(m, format!("{whose} already has a label named \"{}\"; sub-teams use their parent's labels", after_value(data, before.as_ref(), "name").and_then(Json::as_str).unwrap_or_default()));
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn same(a: &Json, b: &Json) -> bool {
    a == b || (a.as_bool().is_some() || b.as_bool().is_some()) && a.as_bool().or(a.as_i64().map(|n| n == 1)) == b.as_bool().or(b.as_i64().map(|n| n == 1))
}

fn check_values(m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    match data.get("subteam_access") {
        None => {}
        Some(Json::String(v)) if SUBTEAM_ACCESS.contains(&v.as_str()) => {}
        Some(_) => return fail(m, "subteam_access must be restricted or private"),
    }
    match data.get("parent_team_id") {
        None | Some(Json::Null) | Some(Json::String(_)) => {}
        Some(_) => return fail(m, "parent_team_id must be a team id or null"),
    }
    for k in ["inherit_workflow", "inherit_estimates"] {
        if data.get(k).is_some_and(Json::is_null) {
            return fail(m, format!("field '{k}' cannot be cleared"));
        }
    }
    Ok(())
}

/// The new parent exists and is in use, and nesting there keeps the hierarchy loop-free and at
/// most [`MAX_LEVELS`] deep.
fn check_parent(tx: &Transaction<'_>, m: &Mutation, team: Option<&str>, parent: &str) -> Result<(), MutationError> {
    let row: Option<(bool, bool)> = tx.query_row("SELECT deleted_at IS NOT NULL, retired_at IS NOT NULL FROM teams WHERE id = ?1", [parent], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db(m))?;
    match row {
        None => return fail(m, "the parent team does not exist"),
        Some((true, _)) => return fail(m, "the parent team was deleted"),
        Some((_, true)) => return fail(m, "the parent team is retired"),
        _ => {}
    }
    let above = ancestors(tx, parent).map_err(db(m))?;
    let own_height = match team {
        Some(t) => {
            if t == parent {
                return fail(m, "a team cannot be its own parent");
            }
            if above.iter().any(|a| a == t) {
                return fail(m, "that parent is one of this team's sub-teams; a hierarchy cannot loop");
            }
            height(tx, t, 0).map_err(db(m))?
        }
        None => 1,
    };
    if above.len() + 1 + own_height > MAX_LEVELS {
        return fail(m, format!("teams nest at most {MAX_LEVELS} levels deep"));
    }
    Ok(())
}

/// What a sub-team takes from its parent: the cycle schedule, the estimates when it inherits
/// them, and privacy when the parent is private.
fn take_from_parent(tx: &Transaction<'_>, m: &Mutation, parent: &str, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let Some(p) = read_row(tx, &schema::TEAMS, parent).map_err(db(m))? else { return fail(m, "the parent team does not exist") };
    for k in CYCLE_FIELDS {
        let v = p[*k].clone();
        if before.is_none_or(|b| !same(&b[*k], &v)) {
            data.insert((*k).into(), v);
        }
    }
    if after_flag(data, before, "inherit_estimates") {
        for k in ESTIMATE_FIELDS {
            let v = p[*k].clone();
            if before.is_none_or(|b| !same(&b[*k], &v)) {
                data.insert((*k).into(), v);
            }
        }
    }
    if flag(&p, "private") {
        if data.get("private").is_some_and(|v| v.as_bool() == Some(false)) && before.is_none() {
            return fail(m, "a sub-team of a private team stays private");
        }
        if before.is_none_or(|b| !flag(b, "private")) {
            data.insert("private".into(), json!(true));
        }
    }
    Ok(())
}

/// The team's members join `parent` (and, through it, every team above).
fn add_members_to(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, team: &str, parent: &str) -> Result<(), MutationError> {
    let users: Vec<String> = tx
        .prepare("SELECT m.user_id FROM team_members m JOIN users u ON u.id = m.user_id WHERE m.team_id = ?1 AND u.active = 1 AND NOT EXISTS (SELECT 1 FROM team_members o WHERE o.team_id = ?2 AND o.user_id = m.user_id) ORDER BY m.created_at")
        .map_err(db(m))?
        .query_map([team, parent], |r| r.get(0))
        .map_err(db(m))?
        .collect::<Result<_, _>>()
        .map_err(db(m))?;
    for u in users {
        as_server(tx, ctx, "team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": parent, "user_id": u}), m.mutation_id.as_deref())?;
    }
    Ok(())
}

/// Defaults pointing at templates of teams the team no longer sits under are cleared.
fn clear_template_defaults(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, team: &str, above: &[String]) -> Result<(), MutationError> {
    let mut below = vec![team.to_string()];
    below.extend(descendants(tx, team).map_err(db(m))?);
    for t in below {
        for k in ["default_template_id", "nonmember_template_id"] {
            let tpl: Option<String> = tx.query_row(&format!("SELECT {k} FROM teams WHERE id = ?1"), [&t], |r| r.get(0)).map_err(db(m))?;
            let Some(tpl) = tpl else { continue };
            let owner: Option<Option<String>> = tx.query_row("SELECT team_id FROM templates WHERE id = ?1", [&tpl], |r| r.get(0)).optional().map_err(db(m))?;
            if let Some(Some(owner)) = owner
                && above.contains(&owner)
            {
                tx.execute(&format!("UPDATE teams SET {k} = NULL WHERE id = ?1"), [&t]).map_err(db(m))?;
                if t != m.id {
                    record(tx, ctx, &schema::TEAMS, &t, m.mutation_id.as_deref()).map_err(db(m))?;
                }
            }
        }
    }
    Ok(())
}

/// Who finds which restricted sub-teams before a write that may change it, for the people it can
/// change it for: the person joining or leaving (`team_members`), or the members of the team and
/// of its parents before and after (`teams`). Cascades (members joining a new parent, sub-teams
/// turning private) are writes of their own with their own snapshots.
fn remember_found(tx: &Transaction<'_>, m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    let mut users: HashSet<String> = HashSet::new();
    match m.entity.as_str() {
        "team_members" => {
            let row = read_row(tx, &schema::TEAM_MEMBERS, &m.id).map_err(db(m))?;
            let user = data.get("user_id").and_then(Json::as_str).or_else(|| row.as_ref().and_then(|r| r["user_id"].as_str()));
            users.extend(user.map(str::to_string));
        }
        _ => {
            let mut teams = vec![m.id.clone()];
            teams.extend(parent_of(tx, &m.id).map_err(db(m))?);
            if let Some(Json::String(p)) = data.get("parent_team_id") {
                teams.push(p.clone());
            }
            for t in teams {
                users.extend(members_of(tx, &t).map_err(db(m))?);
            }
        }
    }
    let snap = found_by(tx, &users).map_err(db(m))?;
    FOUND.with(|f| f.borrow_mut().insert(format!("{}/{}", m.entity, m.id), snap));
    Ok(())
}

/// After a write: cascades down and up the hierarchy, and replicas of people who now find (or no
/// longer find) a restricted sub-team.
pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> Result<(), MutationError> {
    let mid = m.mutation_id.as_deref();
    let after = read_row(tx, entity, &m.id).map_err(db(m))?;
    match entity.name {
        "teams" => {
            if let Some(a) = &after {
                if before.is_none() {
                    created(tx, ctx, m, a)?;
                } else if let Some(b) = before {
                    cascade_team(tx, ctx, m, b, a)?;
                }
            }
        }
        "team_members" => {
            let row = after.as_ref().or(before);
            let (Some(team), Some(user)) = (row.and_then(|r| r["team_id"].as_str()).map(str::to_string), row.and_then(|r| r["user_id"].as_str()).map(str::to_string)) else { return Ok(()) };
            // People who find a restricted sub-team see its member count change (TEAM-22).
            if m.kind != "update" && parent_of(tx, &team).map_err(db(m))?.is_some() && crate::access::team_is_private(tx, &team).map_err(db(m))? {
                record(tx, ctx, &schema::TEAMS, &team, mid).map_err(db(m))?;
            }
            if m.kind == "create" {
                if let Some(p) = parent_of(tx, &team).map_err(db(m))?
                    && !crate::access::is_team_member(tx, &p, &user).map_err(db(m))?
                    && crate::auth::role_of(tx, &user).map_err(db(m))?.is_some()
                {
                    join_parent(tx, ctx, m, &p, &user)?;
                }
            } else if m.kind == "delete" {
                for c in children(tx, &team).map_err(db(m))? {
                    let id: Option<String> = tx.query_row("SELECT id FROM team_members WHERE team_id = ?1 AND user_id = ?2", params![c, user], |r| r.get(0)).optional().map_err(db(m))?;
                    if let Some(id) = id {
                        as_server(tx, ctx, "team_members", &id, "delete", json!({}), mid)?;
                    }
                }
            }
        }
        "workflow_states" => {
            if after.is_some() {
                sync_mirrors(tx, ctx, mid, &m.id).map_err(db(m))?;
            } else if let Some(b) = before {
                let team = b["team_id"].as_str().unwrap_or_default().to_string();
                state_gone(tx, ctx, mid, &team, &m.id).map_err(db(m))?;
            }
        }
        _ => {}
    }
    resync_found(tx, ctx, m)?;
    Ok(())
}

/// A sub-team's members belong to its parent. Someone added to a sub-team who
/// isn't in the parent joins it under the parent's own rules, as whoever added them: only people
/// who may add members to the parent (or the person themselves, where they may join it) pull
/// someone in, so a sub-team never opens a private or invite-only parent. A public team anyone may
/// join takes them without asking, as before.
fn join_parent(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, parent: &str, user: &str) -> Result<(), MutationError> {
    let mid = m.mutation_id.as_deref();
    let data = json!({"team_id": parent, "user_id": user});
    let id = uuid::Uuid::new_v4().to_string();
    let (private, policy, parent_name): (bool, String, String) = tx
        .query_row("SELECT COALESCE(private, 0), COALESCE(join_policy, 'open'), name FROM teams WHERE id = ?1", [parent], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(db(m))?;
    if ctx.actor_id.is_empty() || (!private && policy == "open") {
        return as_server(tx, ctx, "team_members", &id, "create", data, mid);
    }
    let pm = Mutation { mutation_id: mid.map(str::to_string), entity: "team_members".into(), id, kind: "create".into(), data: data.as_object().cloned().unwrap_or_default() };
    crate::store::apply_internal(tx, ctx, &pm).map_err(|e| {
        let who: String = tx.query_row("SELECT name FROM users WHERE id = ?1", [user], |r| r.get(0)).unwrap_or_else(|_| "This person".into());
        let me = user == ctx.actor_id;
        let whom = if me { "You aren't".to_string() } else { format!("{who} isn't") };
        let next = if e.message.contains("invite-only") && me {
            format!("{parent_name} is invite-only: ask one of its owners to add you.")
        } else if e.message.contains("add other people") || e.message.contains("invite-only") {
            format!("Ask an owner of {parent_name} to add them there first.")
        } else {
            let mut c = e.message.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        };
        MutationError { mutation_id: m.mutation_id.clone(), message: format!("{whom} a member of {parent_name}, and a sub-team's members belong to its parent team. {next}") }
    })
}

fn created(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, row: &Json) -> Result<(), MutationError> {
    let Some(parent) = row["parent_team_id"].as_str().map(str::to_string) else { return Ok(()) };
    // The creator becomes the new team's first member (end of batch): they join the parent now.
    let actor = ctx.actor_id.to_string();
    if !actor.is_empty() && crate::auth::role_of(tx, &actor).map_err(db(m))?.is_some() && !crate::access::is_team_member(tx, &parent, &actor).map_err(db(m))? {
        as_server(tx, ctx, "team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": parent, "user_id": actor}), m.mutation_id.as_deref())?;
    }
    if flag(row, "inherit_workflow") {
        // No statuses yet: mirrors of the parent's take the place of the default workflow.
        adopt_workflow(tx, ctx, m, &m.id, &parent, None)?;
    }
    Ok(())
}

/// A parent's cycle schedule, estimates and privacy reach its sub-teams.
fn cascade_team(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json, after: &Json) -> Result<(), MutationError> {
    let mid = m.mutation_id.as_deref();
    let changed = |k: &str| !same(&before[k], &after[k]);
    let cycles: Vec<&str> = CYCLE_FIELDS.iter().copied().filter(|k| changed(k)).collect();
    let estimates: Vec<&str> = ESTIMATE_FIELDS.iter().copied().filter(|k| changed(k)).collect();
    let private_on = !flag(before, "private") && flag(after, "private");
    if changed("triage_enabled") {
        refresh_mirrors(tx, ctx, m, &m.id)?;
    }
    if cycles.is_empty() && estimates.is_empty() && !private_on {
        return Ok(());
    }
    for c in children(tx, &m.id).map_err(db(m))? {
        let Some(child) = read_row(tx, &schema::TEAMS, &c).map_err(db(m))? else { continue };
        let mut data = Map::new();
        for k in &cycles {
            // Whether cycles were switched off follows from the switch itself (store.rs).
            let k = if *k == "cycles_off" { "cycles_enabled" } else { *k };
            data.insert(k.into(), after[k].clone());
        }
        if flag(&child, "inherit_estimates") {
            for k in &estimates {
                data.insert((*k).into(), after[*k].clone());
            }
        }
        if private_on && !flag(&child, "private") {
            data.insert("private".into(), json!(true));
        }
        if !data.is_empty() {
            as_server(tx, ctx, "teams", &c, "update", Json::Object(data), mid)?;
        }
    }
    Ok(())
}

fn resync_found(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation) -> Result<(), MutationError> {
    let Some(then) = FOUND.with(|f| f.borrow_mut().remove(&format!("{}/{}", m.entity, m.id))) else { return Ok(()) };
    let now = found_by(tx, &then.keys().cloned().collect()).map_err(db(m))?;
    let mut changes = vec![];
    for (u, was) in then {
        let is = now.get(&u).cloned().unwrap_or_default();
        if was == is {
            continue;
        }
        let after = crate::access::Access::for_user(tx, &u).map_err(db(m))?;
        let mut before = after.clone();
        before.discover = was;
        changes.push((u, before, after));
    }
    crate::access::resync_users(tx, ctx, changes).map_err(db(m))
}

// ---- the nest preview ----------------------------------------------------------------------

/// What nesting `team` under `parent` would do (TEAM-19), as the nest sheet shows it: each own
/// status and the parent status it would map to (when `inherit_workflow`), the label clashes and
/// their default fix, the members who would join the parent, and whether the move is allowed.
pub fn preview(conn: &Connection, team: &str, parent: &str, inherit_workflow: bool) -> rusqlite::Result<Json> {
    let mut problem: Option<String> = None;
    let above = ancestors(conn, parent)?;
    if team == parent {
        problem = Some("a team cannot be its own parent".into());
    } else if above.iter().any(|a| a == team) {
        problem = Some("that parent is one of this team's sub-teams; a hierarchy cannot loop".into());
    } else if above.len() + 1 + height(conn, team, 0)? > MAX_LEVELS {
        problem = Some(format!("teams nest at most {MAX_LEVELS} levels deep"));
    }
    let mut statuses = vec![];
    if inherit_workflow {
        let ps = states(conn, parent)?;
        let cs = states(conn, team)?;
        if let Ok(targets) = status_targets(&cs, &ps, None) {
            for (c, p) in targets {
                let cst = cs.iter().find(|s| s.id == c);
                let pst = ps.iter().find(|s| s.id == p);
                let issues: i64 = conn.query_row("SELECT COUNT(*) FROM issues WHERE state_id = ?1", [&c], |r| r.get(0))?;
                let exact = cst.zip(pst).is_some_and(|(a, b)| a.name.to_lowercase() == b.name.to_lowercase() && a.ty == b.ty);
                statuses.push(json!({"id": c, "name": cst.map(|s| s.name.clone()), "type": cst.map(|s| s.ty.clone()), "to": p, "to_name": pst.map(|s| s.name.clone()), "issues": issues, "clash": !exact}));
            }
        }
    }
    let labels: Vec<Json> = label_clashes(conn, team, parent)?
        .into_iter()
        .map(|(l, t)| json!({"id": l.id, "name": l.name, "group": l.group, "parent_label": t.id, "fix": if l.group { "rename" } else { "merge" }}))
        .collect();
    let joining: Vec<String> = conn
        .prepare("SELECT m.user_id FROM team_members m WHERE m.team_id = ?1 AND NOT EXISTS (SELECT 1 FROM team_members o WHERE o.team_id = ?2 AND o.user_id = m.user_id)")?
        .query_map([team, parent], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(json!({"allowed": problem.is_none(), "problem": problem, "statuses": statuses, "labels": labels, "members_joining_parent": joining}))
}
