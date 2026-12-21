//! Workflow status rules, the team's default status, the locked Duplicate status, estimates
//! and due dates. A child module of `store` (declared there), so it shares the store's helpers.
//!
//! - Every category a team uses keeps at least one status; a status still used by issues
//!   cannot go (the client moves them first, in the same batch).
//! - Each team has exactly one locked status: "Duplicate", of type canceled. It cannot be
//!   renamed, recategorised or deleted. Marking an issue as a duplicate moves it there.
//! - `teams.default_state_id` is a backlog or unstarted status of the team. New issues that
//!   name no status start in it; without one, the first unstarted, else backlog, status.
//! - Estimates are a team opt-in. Values must belong to the team's scale (`ESTIMATE_SCALES`);
//!   T-shirt sizes are stored as the numbers they stand for, so totals add up directly.

use super::{Ctx, Mutation, MutationError, apply_state_timestamps, fail, friendly_db_error, record, str_field};
use crate::schema;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json};

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

/// The name of the locked duplicate status a team always has.
pub const DUPLICATE_STATE: &str = "Duplicate";

/// Estimate scales: (name, base values, extended values). T-shirt sizes XS, S, M, L, XL and
/// XXL, XXXL are stored as 1, 2, 3, 5, 8 and 13, 21.
pub const ESTIMATE_SCALES: &[(&str, &[i64], &[i64])] = &[
    ("exponential", &[1, 2, 4, 8, 16], &[32, 64]),
    ("fibonacci", &[1, 2, 3, 5, 8], &[13, 21]),
    ("linear", &[1, 2, 3, 4, 5], &[6, 7]),
    ("tshirt", &[1, 2, 3, 5, 8], &[13, 21]),
];

/// The estimate values a team accepts, or `None` when estimates are off.
pub fn allowed_estimates(tx: &Transaction<'_>, team_id: &str) -> rusqlite::Result<Option<Vec<i64>>> {
    let row: Option<(bool, String, bool, bool)> = tx
        .query_row(
            "SELECT estimates_enabled, estimate_scale, estimate_extended, estimate_allow_zero FROM teams WHERE id = ?1",
            [team_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((on, scale, extended, zero)) = row else { return Ok(None) };
    if !on {
        return Ok(None);
    }
    let (_, base, ext) = ESTIMATE_SCALES.iter().find(|(n, _, _)| *n == scale).unwrap_or(&ESTIMATE_SCALES[1]);
    let mut values = vec![];
    if zero {
        values.push(0);
    }
    values.extend_from_slice(base);
    if extended {
        values.extend_from_slice(ext);
    }
    Ok(Some(values))
}

/// An issue's `estimate` (when sent) must be blank or a value of its team's scale.
pub(super) fn check_estimate(tx: &Transaction<'_>, m: &Mutation, team_id: &str, data: &Map<String, Json>) -> Result<(), MutationError> {
    let Some(v) = data.get("estimate") else { return Ok(()) };
    if v.is_null() {
        return Ok(());
    }
    let Some(n) = v.as_i64() else { return fail(m, "estimate must be a whole number") };
    match allowed_estimates(tx, team_id).map_err(db(m))? {
        None => fail(m, "estimates are turned off for this team"),
        Some(values) if !values.contains(&n) => {
            let list: Vec<String> = values.iter().map(i64::to_string).collect();
            fail(m, format!("estimate must be one of {} for this team", list.join(", ")))
        }
        Some(_) => Ok(()),
    }
}

/// `due_date` is a plain date (YYYY-MM-DD) or blank.
pub(super) fn check_due_date(m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    match str_field(data, "due_date") {
        // The parsed day must print back as the same date (no month 13 or 31 February).
        Some(s) if !crate::time::is_date(s) || crate::time::parse_ts(s).map(|ms| crate::time::format_ts(ms)[..10] != *s) != Some(false) => {
            fail(m, "due_date must be a date (YYYY-MM-DD)")
        }
        _ => Ok(()),
    }
}

/// Team settings for estimates and the default status.
pub(super) fn check_team(tx: &Transaction<'_>, m: &Mutation, team_id: &str, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    for f in ["estimates_enabled", "estimate_extended", "estimate_allow_zero", "estimate_blank_as_one"] {
        if let Some(v) = data.get(f) {
            if v.is_null() {
                return fail(m, format!("field '{f}' cannot be cleared"));
            }
            let on = v.as_bool().unwrap_or_else(|| v.as_i64() == Some(1));
            data.insert(f.into(), Json::Bool(on));
        }
    }
    match data.get("estimate_scale") {
        None => {}
        Some(Json::String(s)) if ESTIMATE_SCALES.iter().any(|(n, _, _)| n == s) => {}
        Some(_) => {
            let names: Vec<&str> = ESTIMATE_SCALES.iter().map(|(n, _, _)| *n).collect();
            return fail(m, format!("estimate_scale must be one of {}", names.join(", ")));
        }
    }
    if let Some(id) = str_field(data, "default_state_id") {
        let st = super::state_type(tx, id).map_err(db(m))?;
        match st {
            Some((t, ty)) if t == team_id && (ty == "backlog" || ty == "unstarted") => {}
            Some((t, _)) if t == team_id => return fail(m, "the default status must be a backlog or unstarted status"),
            _ => return fail(m, "default_state_id must be a status of this team"),
        }
    }
    Ok(())
}

/// The status a new issue of `team_id` starts in when it names none.
pub fn default_state(tx: &rusqlite::Connection, team_id: &str) -> rusqlite::Result<Option<String>> {
    let chosen: Option<Option<String>> = tx
        .query_row(
            "SELECT s.id FROM teams t LEFT JOIN workflow_states s ON s.id = t.default_state_id AND s.team_id = t.id WHERE t.id = ?1",
            [team_id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(Some(id)) = chosen {
        return Ok(Some(id));
    }
    tx.query_row(
        "SELECT id FROM workflow_states WHERE team_id = ?1 AND type IN ('unstarted','backlog') ORDER BY CASE type WHEN 'unstarted' THEN 0 ELSE 1 END, position LIMIT 1",
        [team_id],
        |r| r.get(0),
    )
    .optional()
}

/// The team's locked duplicate status, if it has one.
pub fn duplicate_state(tx: &rusqlite::Connection, team_id: &str) -> rusqlite::Result<Option<String>> {
    tx.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND locked = 1 LIMIT 1", [team_id], |r| r.get(0)).optional()
}

/// Make sure `team_id` has its locked Duplicate status: lock the canceled status named
/// "Duplicate" if there is one, else create it at the end of the canceled category.
/// Idempotent; records an op only when something changed.
pub(crate) fn ensure_duplicate_state(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team_id: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    if duplicate_state(tx, team_id)?.is_some() {
        return Ok(());
    }
    let existing: Option<String> = tx
        .query_row(
            "SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'canceled' AND lower(name) = lower(?2) ORDER BY position LIMIT 1",
            params![team_id, DUPLICATE_STATE],
            |r| r.get(0),
        )
        .optional()?;
    let id = match existing {
        Some(id) => {
            tx.execute("UPDATE workflow_states SET locked = 1 WHERE id = ?1", [&id])?;
            id
        }
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            let pos: f64 = tx.query_row("SELECT COALESCE(MAX(position), 0) + 1 FROM workflow_states WHERE team_id = ?1", [team_id], |r| r.get(0))?;
            tx.execute(
                "INSERT INTO workflow_states (id, team_id, name, type, color, position, locked) VALUES (?1, ?2, ?3, 'canceled', '#8A8F98', ?4, 1)",
                params![id, team_id, DUPLICATE_STATE, pos],
            )?;
            id
        }
    };
    record(tx, ctx, &schema::WORKFLOW_STATES, &id, mid)
}

/// Every team gets its locked Duplicate status (databases from before it existed).
pub(crate) fn backfill(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare("SELECT id FROM teams WHERE NOT EXISTS (SELECT 1 FROM workflow_states s WHERE s.team_id = teams.id AND s.locked = 1)")?;
    let teams: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    drop(stmt);
    for t in teams {
        ensure_duplicate_state(tx, ctx, &t, None)?;
    }
    Ok(())
}

/// Updates to a status: it stays in its team, and the locked one keeps its name and category.
pub(super) fn before_update_state(tx: &Transaction<'_>, m: &Mutation, before: &Json, data: &Map<String, Json>) -> Result<(), MutationError> {
    let changes = |field: &str| data.get(field).is_some_and(|v| *v != before[field]);
    if changes("team_id") {
        return fail(m, "a status cannot move to another team");
    }
    if let Some(name) = str_field(data, "name")
        && name.trim().is_empty()
    {
        return fail(m, "a status needs a name");
    }
    if before["locked"].as_bool() == Some(true) && (changes("name") || changes("type")) {
        return fail(m, "the Duplicate status is reserved: it cannot be renamed or moved to another category");
    }
    if let Some(t) = str_field(data, "type")
        && !schema::STATE_TYPES.contains(&t)
    {
        return fail(m, format!("state type must be one of {}", schema::STATE_TYPES.join(", ")));
    }
    // Moving a status to another category must not leave its old category empty.
    if changes("type") {
        let team = before["team_id"].as_str().unwrap_or_default();
        let ty = before["type"].as_str().unwrap_or_default();
        let same: i64 = tx
            .query_row("SELECT COUNT(*) FROM workflow_states WHERE team_id = ?1 AND type = ?2", params![team, ty], |r| r.get(0))
            .map_err(db(m))?;
        if same <= 1 {
            return fail(m, "each category keeps at least one status");
        }
    }
    Ok(())
}

/// Deleting a status: not the locked one, not the last of its category, not while issues use it.
pub(super) fn before_delete_state(tx: &Transaction<'_>, m: &Mutation, before: &Json) -> Result<(), MutationError> {
    if before["locked"].as_bool() == Some(true) {
        return fail(m, "the Duplicate status is reserved and cannot be deleted");
    }
    let team = before["team_id"].as_str().unwrap_or_default();
    let ty = before["type"].as_str().unwrap_or_default();
    let same: i64 = tx
        .query_row("SELECT COUNT(*) FROM workflow_states WHERE team_id = ?1 AND type = ?2", params![team, ty], |r| r.get(0))
        .map_err(db(m))?;
    if same <= 1 {
        return fail(m, "each category keeps at least one status");
    }
    let used: i64 = tx.query_row("SELECT COUNT(*) FROM issues WHERE state_id = ?1", [&m.id], |r| r.get(0)).map_err(db(m))?;
    if used > 0 {
        return fail(m, format!("{used} issues still use this status; move them first"));
    }
    Ok(())
}

/// Marking `issue_id` as a duplicate moves it to its team's Duplicate status.
pub(super) fn move_to_duplicate(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, issue_id: &str) -> Result<(), MutationError> {
    let row: Option<(String, String)> =
        tx.query_row("SELECT team_id, state_id FROM issues WHERE id = ?1", [issue_id], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db(m))?;
    let Some((team, current)) = row else { return Ok(()) };
    let Some(target) = duplicate_state(tx, &team).map_err(db(m))? else { return Ok(()) };
    if target == current {
        return Ok(());
    }
    let mut data = Map::new();
    apply_state_timestamps(tx, ctx, &target, &mut data).map_err(db(m))?;
    tx.execute(
        "UPDATE issues SET state_id = ?1, completed_at = ?2, canceled_at = ?3, updated_at = ?4 WHERE id = ?5",
        params![target, data["completed_at"].as_str(), data["canceled_at"].as_str(), ctx.ts, issue_id],
    )
    .map_err(db(m))?;
    record(tx, ctx, &schema::ISSUES, issue_id, m.mutation_id.as_deref()).map_err(db(m))?;
    // The Duplicate status is a closed one: blockers resolve and the parent/child sync runs.
    super::relations::issue_closed(tx, ctx, issue_id, m.mutation_id.as_deref()).map_err(db(m))?;
    Ok(())
}
