//! Triage duty: who in a team looks after its triage queue right now.
//!
//! - `teams.triage_owner_ids` names the people on duty (active people who are members of the
//!   team). A new issue that starts in the team's triage state, or an issue moved into it, with
//!   nobody assigned is assigned to them in turn, or they are alerted (`rules.rs`, which also
//!   reads the custom schedule in `triage_shifts`).
//! - `teams.triage_schedule` names the on-call schedule that drives the duty. An incident.io
//!   `schedule.shift_change_v1` webhook for that schedule, posted to one of the team's inbound
//!   addresses (`/api/inbound/<token>/incidentio`), makes the people now on call the team's
//!   triage owners (DIR-172). People on call who are not members of the team are left out and
//!   reported back.
//!
//! Both columns are part of the team row, so they sync to the apps and follow the team's
//! visibility (access.rs): people who cannot see a private team cannot see who is on its duty.

use crate::inbound::{INBOUND_USER_ID, Target};
use crate::store::{Mutation, MutationError, Store};
use axum::http::StatusCode;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value as Json, json};

fn fail(m: &Mutation, message: impl Into<String>) -> Result<(), MutationError> {
    Err(MutationError { mutation_id: m.mutation_id.clone(), message: message.into() })
}

/// Whether `user_id` can be on `team_id`'s triage duty: an active person in the team.
pub(crate) fn eligible(c: &Connection, team_id: &str, user_id: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT COUNT(*) FROM users u JOIN team_members m ON m.user_id = u.id AND m.team_id = ?1 WHERE u.id = ?2 AND u.kind = 'person' AND u.active = 1",
        [team_id, user_id],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
}

/// Check a team write's `triage_owner_ids` and `triage_schedule` (`store::apply`, teams).
pub(crate) fn check_team(c: &Connection, m: &Mutation, team_id: &str, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: e.to_string() };
    match data.get("triage_owner_ids").cloned() {
        None => {}
        Some(Json::Null) => {
            data.insert("triage_owner_ids".into(), json!([]));
        }
        Some(Json::Array(ids)) => {
            // People already on duty who have since left the team or been suspended are dropped
            // quietly, so editing the list from an app that still shows them keeps working.
            let current: Vec<String> = c
                .query_row("SELECT triage_owner_ids FROM teams WHERE id = ?1", [team_id], |r| r.get::<_, Option<String>>(0))
                .optional()
                .map_err(db)?
                .flatten()
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default();
            let mut out: Vec<String> = Vec::new();
            for id in ids {
                let Some(id) = id.as_str() else { return fail(m, "triage_owner_ids must be a list of user ids") };
                if !eligible(c, team_id, id).map_err(db)? {
                    if current.iter().any(|o| o == id) {
                        continue;
                    }
                    return fail(m, "only active members of the team can be on its triage duty");
                }
                if !out.iter().any(|o| o == id) {
                    out.push(id.to_string());
                }
            }
            data.insert("triage_owner_ids".into(), json!(out));
        }
        Some(_) => return fail(m, "triage_owner_ids must be a list of user ids"),
    }
    match data.get("triage_schedule") {
        None | Some(Json::Null) => {}
        Some(Json::String(s)) if s.trim().chars().count() <= 200 => {
            let t = s.trim().to_string();
            data.insert("triage_schedule".into(), if t.is_empty() { Json::Null } else { json!(t) });
        }
        Some(_) => return fail(m, "triage_schedule must be a schedule name of at most 200 characters"),
    }
    Ok(())
}

/// The people on `team_id`'s triage duty who can still be assigned, in order.
pub fn owners(c: &Connection, team_id: &str) -> rusqlite::Result<Vec<String>> {
    let raw: Option<String> = c.query_row("SELECT triage_owner_ids FROM teams WHERE id = ?1", [team_id], |r| r.get(0)).optional()?.flatten();
    let ids: Vec<String> = raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default();
    let mut out = Vec::new();
    for id in ids {
        if eligible(c, team_id, &id)? {
            out.push(id);
        }
    }
    Ok(out)
}

/// incident.io `schedule.shift_change_v1` (docs.incident.io/openapi/webhooks.json): `{schedule:
/// {id, name, …}, current_users: [{email, name, …}], previous_users: [...]}`. When it is the
/// address team's schedule, the people now on call (who are members) take the triage duty.
pub fn apply_shift(store: &Store, target: &Target, shift: &Json) -> Result<(StatusCode, Json), (StatusCode, String)> {
    let internal = |e: rusqlite::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    let schedule = shift.get("schedule").cloned().unwrap_or(Json::Null);
    let (sid, sname) = (schedule["id"].as_str().unwrap_or_default(), schedule["name"].as_str().unwrap_or_default());
    let mine: Option<String> = store
        .with_conn(|c| c.query_row("SELECT triage_schedule FROM teams WHERE id = ?1", [&target.team_id], |r| r.get(0)).optional())
        .map_err(internal)?
        .flatten();
    let Some(mine) = mine.filter(|s| !s.trim().is_empty()) else {
        return Ok((StatusCode::OK, json!({ "skipped": "this team has no on-call schedule set (Team settings › Triage duty)" })));
    };
    let matches = |s: &str| !s.is_empty() && s.trim().eq_ignore_ascii_case(mine.trim());
    if !matches(sid) && !matches(sname) {
        return Ok((StatusCode::OK, json!({ "skipped": format!("schedule '{sname}' is not this team's on-call schedule ('{mine}')") })));
    }
    let emails: Vec<String> = shift.get("current_users").and_then(Json::as_array).into_iter().flatten().filter_map(|u| u["email"].as_str().map(str::to_string)).collect();
    let (ids, left_out, current) = store
        .with_conn(|c| -> rusqlite::Result<_> {
            let (mut ids, mut left_out) = (Vec::new(), Vec::new());
            for e in &emails {
                let id: Option<String> = c.query_row("SELECT id FROM users WHERE kind = 'person' AND lower(email) = lower(?1)", [e.trim()], |r| r.get(0)).optional()?;
                match id {
                    Some(id) if eligible(c, &target.team_id, &id)? => ids.push(id),
                    _ => left_out.push(e.clone()),
                }
            }
            Ok((ids, left_out, owners(c, &target.team_id)?))
        })
        .map_err(internal)?;
    let changed = ids != current;
    if changed {
        store.ensure_system_user(INBOUND_USER_ID, "Inbound", "#8A8F98").map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let mut data = Map::new();
        data.insert("triage_owner_ids".into(), json!(ids));
        let m = Mutation { mutation_id: None, entity: "teams".into(), id: target.team_id.clone(), kind: "update".into(), data };
        store.mutate(INBOUND_USER_ID, Some("inbound"), &[m]).map_err(|e| (StatusCode::BAD_REQUEST, e.message))?;
    }
    let on_duty: Vec<String> = emails.iter().filter(|e| !left_out.contains(e)).cloned().collect();
    Ok((StatusCode::OK, json!({ "schedule": sname, "triage_owners": on_duty, "changed": changed, "ignored": { "not_in_team": left_out } })))
}
