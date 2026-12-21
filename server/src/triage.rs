//! The triage queue (TRI-01..07, TRI-15): a team opt-in, routing of new issues into it, and
//! the actions that take an issue out of it. A child module of `store` (declared there), so it
//! shares the store's helpers.
//!
//! - `teams.triage_enabled` mirrors whether the team has its one triage status. Turning it on
//!   adds a "Triage" status at the top of the workflow; turning it off moves every issue still
//!   in triage to the team's default status and removes the triage status. A team made without
//!   statuses gets the default workflow, which includes Triage; `triage_enabled: false` on
//!   create leaves it out. A team has at most one triage status, and only the setting adds or
//!   removes it.
//! - Routing: a new issue that names no status starts in triage when the team has it on and the
//!   issue comes from an integration (a system actor such as Inbound or GitHub, or the `inbound`,
//!   `email` and `github` sources) or from someone who is not a member of the team. An issue made
//!   inside the triage view names the triage status itself, and so does a template that sets one;
//!   a template that sets another status overrides triage the same way.
//! - Accept and decline are status changes the apps send (to the team's default status, or to a
//!   canceled status, each with an optional comment in the same batch). With
//!   `teams.triage_require_priority`, an issue cannot leave triage for anything but a canceled
//!   status while it has no priority.
//! - `{"merge_into": <issue id>}` on an issue (a command, never stored) marks it a duplicate of
//!   that issue: the duplicate relation moves it to the team's Duplicate status (canceled), and
//!   its attachments move to the canonical issue.
//! - `issues.snoozed_until` hides an issue in triage until then, for everyone; `snoozed_by` is
//!   who snoozed it (set by the server). New activity wakes it early: a comment, an attachment, or
//!   any other change to the issue. `Store::tick` clears snoozes whose time has passed, so every
//!   replica sees the wake-up. Leaving triage clears the snooze, by any path: a client's status
//!   change, and server-side moves too (marking a duplicate, parent/child sync, triage turned
//!   off). A trigger (`LEAVE_TRIAGE_TRIGGER`) clears it in the same statement that moves the
//!   issue, so the op every such path records already carries the cleared snooze.

use super::{Ctx, Mutation, MutationError, apply, apply_state_timestamps, delete_cascading, fail, friendly_db_error, normalize_ts, read_row, record, str_field};
use crate::schema::{self, Entity};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

/// Any move of a snoozed issue to a status that is not triage clears the snooze, whichever
/// code path wrote `state_id` (each records the issue right after, so the op carries it).
pub(crate) const LEAVE_TRIAGE_TRIGGER: &str = "CREATE TRIGGER IF NOT EXISTS issues_leave_triage_clears_snooze
    AFTER UPDATE OF state_id ON issues
    WHEN NEW.snoozed_until IS NOT NULL
     AND NOT EXISTS (SELECT 1 FROM workflow_states WHERE id = NEW.state_id AND type = 'triage')
    BEGIN UPDATE issues SET snoozed_until = NULL, snoozed_by = NULL WHERE id = NEW.id; END;";

/// The status turning triage on adds: (name, color).
pub const TRIAGE_STATE: (&str, &str) = ("Triage", "#FC7840");

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

/// The team's triage status, if triage is on.
pub fn triage_state(tx: &rusqlite::Connection, team_id: &str) -> rusqlite::Result<Option<String>> {
    tx.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'triage' ORDER BY position LIMIT 1", [team_id], |r| r.get(0)).optional()
}

fn bool_setting(m: &Mutation, data: &mut Map<String, Json>, field: &str) -> Result<Option<bool>, MutationError> {
    match data.get(field) {
        None => Ok(None),
        Some(Json::Null) => fail(m, format!("field '{field}' cannot be cleared")),
        Some(v) => {
            let on = v.as_bool().unwrap_or_else(|| v.as_i64() == Some(1));
            data.insert(field.into(), Json::Bool(on));
            Ok(Some(on))
        }
    }
}

/// A team write's triage settings. On an update, switching `triage_enabled` adds or removes the
/// triage status right away; a new team is settled in `after_team_created`.
pub(super) fn check_team(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    bool_setting(m, data, "triage_require_priority")?;
    let Some(on) = bool_setting(m, data, "triage_enabled")? else { return Ok(()) };
    if before.is_none() {
        return Ok(());
    }
    let has = triage_state(tx, &m.id).map_err(db(m))?.is_some();
    let mid = m.mutation_id.as_deref();
    if on && !has {
        add_state(tx, ctx, &m.id, mid).map_err(db(m))?;
    } else if !on && has {
        remove_states(tx, ctx, &m.id, mid).map_err(db(m))?;
    }
    Ok(())
}

fn add_state(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team_id: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let id = uuid::Uuid::new_v4().to_string();
    let pos: f64 = tx.query_row("SELECT COALESCE(MIN(position), 1) - 1 FROM workflow_states WHERE team_id = ?1", [team_id], |r| r.get(0))?;
    tx.execute(
        "INSERT INTO workflow_states (id, team_id, name, type, color, position) VALUES (?1, ?2, ?3, 'triage', ?4, ?5)",
        params![id, team_id, TRIAGE_STATE.0, TRIAGE_STATE.1, pos],
    )?;
    record(tx, ctx, &schema::WORKFLOW_STATES, &id, mid)
}

/// Triage off: issues still in triage go to the default status, then the triage status goes.
fn remove_states(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team_id: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let target = super::workflow::default_state(tx, team_id)?;
    let states: Vec<String> =
        tx.prepare("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'triage'")?.query_map([team_id], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for state in &states {
        let issues: Vec<String> = tx.prepare("SELECT id FROM issues WHERE state_id = ?1")?.query_map([state], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let Some(target) = target.as_deref() else { continue };
        for issue in issues {
            let mut data = Map::new();
            apply_state_timestamps(tx, ctx, target, &mut data)?;
            tx.execute(
                "UPDATE issues SET state_id = ?1, completed_at = ?2, canceled_at = ?3, updated_at = ?4, snoozed_until = NULL, snoozed_by = NULL WHERE id = ?5",
                params![target, data["completed_at"].as_str(), data["canceled_at"].as_str(), ctx.ts, issue],
            )?;
            record(tx, ctx, &schema::ISSUES, &issue, mid)?;
        }
    }
    for state in states {
        delete_cascading(tx, ctx, &schema::WORKFLOW_STATES, &state, mid)?;
    }
    Ok(())
}

/// A team created in this batch: its flag follows its statuses, unless it asked for triage off.
pub(super) fn after_team_created(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team_id: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let on: bool = tx.query_row("SELECT triage_enabled FROM teams WHERE id = ?1", [team_id], |r| r.get(0))?;
    let has = triage_state(tx, team_id)?.is_some();
    if on && !has {
        tx.execute("UPDATE teams SET triage_enabled = 0 WHERE id = ?1", [team_id])?;
        record(tx, ctx, &schema::TEAMS, team_id, mid)?;
    } else if !on && has {
        remove_states(tx, ctx, team_id, mid)?;
    }
    Ok(())
}

/// Databases from before the setting: every team's flag follows whether it has a triage status.
pub(super) fn backfill(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let teams: Vec<String> = tx
        .prepare(
            "SELECT id FROM teams WHERE triage_enabled != EXISTS (SELECT 1 FROM workflow_states s WHERE s.team_id = teams.id AND s.type = 'triage')",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for t in teams {
        tx.execute("UPDATE teams SET triage_enabled = EXISTS (SELECT 1 FROM workflow_states s WHERE s.team_id = ?1 AND s.type = 'triage') WHERE id = ?1", [&t])?;
        record(tx, ctx, &schema::TEAMS, &t, None)?;
    }
    Ok(())
}

/// Triage statuses come and go only with the team setting (one per team). A team created in the
/// same batch may bring its own.
pub(super) fn check_state_write(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let to_triage = str_field(data, "type") == Some("triage") && before.is_none_or(|b| b["type"].as_str() != Some("triage"));
    if !to_triage {
        return Ok(());
    }
    let team = str_field(data, "team_id").or(before.and_then(|b| b["team_id"].as_str())).unwrap_or_default();
    let new_team = ctx.created_teams.iter().any(|(t, _)| t == team);
    if !new_team || before.is_some() {
        return fail(m, "turn on triage in the team's settings to give it a triage status");
    }
    if triage_state(tx, team).map_err(db(m))?.is_some() {
        return fail(m, "a team has one triage status");
    }
    Ok(())
}

/// Whether a new issue that names no status starts in triage (see the module docs).
pub(super) fn routed_state(tx: &Transaction<'_>, ctx: &Ctx<'_>, team_id: &str, data: &Map<String, Json>) -> rusqlite::Result<Option<String>> {
    let Some(state) = triage_state(tx, team_id)? else { return Ok(None) };
    if ctx.actor_id.is_empty() {
        return Ok(None);
    }
    let integration_source = matches!(str_field(data, "source"), Some("inbound" | "email" | "github"));
    let system: bool = tx.query_row("SELECT COUNT(*) FROM users WHERE id = ?1 AND kind = 'system'", [ctx.actor_id], |r| r.get::<_, i64>(0))? > 0;
    let member: bool =
        tx.query_row("SELECT COUNT(*) FROM team_members WHERE team_id = ?1 AND user_id = ?2", params![team_id, ctx.actor_id], |r| r.get::<_, i64>(0))? > 0;
    Ok((integration_source || system || !member).then_some(state))
}

fn state_kind(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<Option<String>> {
    Ok(super::state_type(tx, id)?.map(|(_, t)| t))
}

/// An issue update: the duplicate-and-merge command, snoozes, require-priority and wake-ups.
/// Runs before the other issue checks; `data` loses `merge_into`.
pub(super) fn before_issue_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if let Some(target) = data.remove("merge_into") {
        if !data.is_empty() {
            return fail(m, "merge_into must be sent on its own");
        }
        merge(tx, ctx, m, &target)?;
        if !before["snoozed_until"].is_null() {
            data.insert("snoozed_until".into(), Json::Null);
            data.insert("snoozed_by".into(), Json::Null);
        }
        return Ok(());
    }
    let team = before["team_id"].as_str().unwrap_or_default().to_string();
    let was = before["state_id"].as_str().unwrap_or_default().to_string();
    let now = str_field(data, "state_id").unwrap_or(&was).to_string();
    let was_triage = state_kind(tx, &was).map_err(db(m))?.as_deref() == Some("triage");
    let now_kind = state_kind(tx, &now).map_err(db(m))?;
    let in_triage = now_kind.as_deref() == Some("triage");

    // Require a priority before an issue leaves triage (declining is still allowed).
    if was_triage && !in_triage && now_kind.as_deref() != Some("canceled") {
        let required: bool =
            tx.query_row("SELECT triage_require_priority FROM teams WHERE id = ?1", [&team], |r| r.get(0)).optional().map_err(db(m))?.unwrap_or(false);
        let priority = data.get("priority").and_then(Json::as_i64).or(before["priority"].as_i64()).unwrap_or(0);
        if required && priority == 0 {
            return fail(m, "this team requires a priority before an issue leaves triage");
        }
    }

    match data.get("snoozed_until") {
        Some(Json::Null) => {
            data.insert("snoozed_by".into(), Json::Null);
        }
        Some(_) => {
            let Some(until) = normalize_ts(m, data, "snoozed_until")? else { return fail(m, "snoozed_until must be a timestamp") };
            if !in_triage {
                return fail(m, "only issues in triage can be snoozed");
            }
            if until <= ctx.now_ms {
                return fail(m, "snoozed_until must be in the future");
            }
            data.insert("snoozed_by".into(), json!(ctx.actor_id));
        }
        // Any other change is new activity: it wakes a snoozed issue, and so does leaving triage.
        None if !before["snoozed_until"].is_null() && (!data.is_empty() || !in_triage) => {
            data.insert("snoozed_until".into(), Json::Null);
            data.insert("snoozed_by".into(), Json::Null);
        }
        None => {}
    }
    Ok(())
}

/// A new comment or attachment on a snoozed issue wakes it.
pub(super) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> rusqlite::Result<()> {
    if before.is_some() || !matches!(entity.name, "comments" | "attachments") {
        return Ok(());
    }
    let Some(row) = read_row(tx, entity, &m.id)? else { return Ok(()) };
    let Some(issue) = row["issue_id"].as_str() else { return Ok(()) };
    if tx.execute("UPDATE issues SET snoozed_until = NULL, snoozed_by = NULL WHERE id = ?1 AND snoozed_until IS NOT NULL", [issue])? > 0 {
        record(tx, ctx, &schema::ISSUES, issue, m.mutation_id.as_deref())?;
    }
    Ok(())
}

/// Snoozes whose time has come (`Store::tick`).
pub(super) fn wake(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let due: Vec<String> = tx
        .prepare("SELECT id, snoozed_until FROM issues WHERE snoozed_until IS NOT NULL")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .filter_map(Result::ok)
        .filter(|(_, until)| crate::time::parse_ts(until).is_none_or(|ms| ms <= ctx.now_ms))
        .map(|(id, _)| id)
        .collect();
    for id in due {
        tx.execute("UPDATE issues SET snoozed_until = NULL, snoozed_by = NULL WHERE id = ?1", [&id])?;
        record(tx, ctx, &schema::ISSUES, &id, None)?;
    }
    Ok(())
}

/// `{"merge_into": canonical}`: mark this issue a duplicate of `canonical` (which moves it to the
/// Duplicate status) and move its attachments over.
fn merge(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, target: &Json) -> Result<(), MutationError> {
    let Some(target) = target.as_str().filter(|t| !t.is_empty()) else { return fail(m, "merge_into needs the id of the issue to merge into") };
    if target == m.id {
        return fail(m, "an issue cannot be merged into itself");
    }
    // An issue the caller cannot see gets the same answer as one that does not exist.
    let missing = || fail(m, format!("issue '{target}' does not exist"));
    let Some(canonical) = read_row(tx, &schema::ISSUES, target).map_err(db(m))? else { return missing() };
    if !ctx.actor_id.is_empty() && !crate::access::user_sees_issue(tx, ctx.actor_id, target).map_err(db(m))? {
        return missing();
    }
    // Both issues change (the copy's status, the canonical issue's attachments), so the caller
    // must be able to write both, whichever path below runs. The copy itself was checked by
    // `store::apply` before this hook.
    let touch = Mutation { mutation_id: m.mutation_id.clone(), entity: "issues".into(), id: target.to_string(), kind: "update".into(), data: Map::new() };
    crate::access::check_write(tx, ctx, &touch, &schema::ISSUES, &Map::new())?;
    if !canonical["archived_at"].is_null() {
        return fail(m, "the issue to merge into is archived");
    }
    if !canonical["trashed_at"].is_null() {
        return missing();
    }
    let exists: bool = tx
        .query_row(
            "SELECT COUNT(*) FROM issue_relations WHERE issue_id = ?1 AND related_issue_id = ?2 AND type = 'duplicate'",
            params![m.id, target],
            |r| r.get::<_, i64>(0),
        )
        .map_err(db(m))?
        > 0;
    if !exists {
        let mut data = Map::new();
        data.insert("issue_id".into(), json!(m.id));
        data.insert("related_issue_id".into(), json!(target));
        data.insert("type".into(), json!("duplicate"));
        let rel = Mutation { mutation_id: m.mutation_id.clone(), entity: "issue_relations".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data };
        apply(tx, ctx, &rel)?;
    } else {
        super::workflow::move_to_duplicate(tx, ctx, m, &m.id)?;
    }
    let attachments: Vec<(String, Option<String>, Option<String>)> = tx
        .prepare("SELECT id, source, external_id FROM attachments WHERE issue_id = ?1")
        .and_then(|mut s| s.query_map([&m.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
        .map_err(db(m))?;
    let mid = m.mutation_id.as_deref();
    for (id, source, external) in attachments {
        // The canonical issue already links the same outside record: the copy's link goes.
        let taken = external.is_some()
            && tx
                .query_row(
                    "SELECT COUNT(*) FROM attachments WHERE issue_id = ?1 AND source IS ?2 AND external_id = ?3",
                    params![target, source, external],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(db(m))?
                > 0;
        if taken {
            delete_cascading(tx, ctx, &schema::ATTACHMENTS, &id, mid).map_err(db(m))?;
        } else {
            tx.execute("UPDATE attachments SET issue_id = ?1 WHERE id = ?2", params![target, id]).map_err(db(m))?;
            record(tx, ctx, &schema::ATTACHMENTS, &id, mid).map_err(db(m))?;
        }
    }
    // Customer requests follow the attachments (TRI-05), each keeping its customer, body and flag.
    let requests: Vec<String> = tx
        .prepare("SELECT id FROM customer_requests WHERE issue_id = ?1")
        .and_then(|mut s| s.query_map([&m.id], |r| r.get(0))?.collect())
        .map_err(db(m))?;
    for id in requests {
        tx.execute("UPDATE customer_requests SET issue_id = ?1, updated_at = ?3 WHERE id = ?2", params![target, id, ctx.ts]).map_err(db(m))?;
        record(tx, ctx, &crate::customers::CUSTOMER_REQUESTS, &id, mid).map_err(db(m))?;
    }
    Ok(())
}

/// `merge_into` is a command for updates only.
pub(super) fn check_issue_create(m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    if data.contains_key("merge_into") {
        return fail(m, "merge_into merges an existing issue; it cannot be used on create");
    }
    if data.get("snoozed_until").is_some_and(|v| !v.is_null()) {
        return fail(m, "snooze an issue after it is created");
    }
    Ok(())
}
