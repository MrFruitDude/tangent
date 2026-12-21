//! Triage responsibility (`triage_duty.rs`, `rules.rs`) as Linear's `TriageResponsibility`.
//!
//! Tangent keeps a team's triage duty on the team row: `triage_owner_ids` (the people on duty,
//! in turn), `triage_duty_mode` (`assign` round robin, or `alert`) and `triage_rotation_last`.
//! Linear models the same thing as one `TriageResponsibility` per team, which rotation tools
//! (SuperDuty, Pagerly) update when the on-call person changes. So:
//!
//! - A team has a responsibility while it has people on duty. Its id is the team's id.
//! - `action` is `assign` or `notify` (Tangent's `alert`). `manualSelection.userIds` is the duty
//!   list. `currentUser` is who the next triage issue goes to (the one after the last assigned),
//!   without advancing the rotation.
//! - `triageResponsibilityCreate` / `Update` write the team row through `Store::mutate` as the
//!   caller (so team-settings permissions and the eligibility checks of `triage_duty.rs`
//!   apply); `Delete` empties the duty list. A second create for the same team is refused.
//! - On-call schedules (`timeSchedule`, `timeScheduleId`) are not served: Tangent's custom
//!   shifts (`triage_shifts`) belong to one team, not to a named schedule.

use super::model::{Kind, Obj, Out};
use super::mutation::{apply, current_seq, id_arg, input, mutation, need_write, team_id};
use super::query::not_found;
use super::{Env, invalid, unsupported};
use async_graphql::Result;
use serde_json::{Map, Value as Json, json};

pub const TYPE: &str = "TriageResponsibility";

fn owners(team: &Json) -> Vec<String> {
    match &team["triage_owner_ids"] {
        Json::Array(a) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        Json::String(s) => serde_json::from_str(s).unwrap_or_default(),
        _ => vec![],
    }
}

/// The team's responsibility as a `TriageResponsibility` object, if it has one.
fn of_team(team: Json) -> Option<Obj> {
    (!owners(&team).is_empty()).then(|| Obj::Typed(TYPE, team))
}

/// `Team.triageResponsibility`.
pub fn team_field(team: &Json) -> Out {
    of_team(team.clone()).map_or(Out::Null, Out::One)
}

/// Fields of a `TriageResponsibility` (the team row it lives on).
pub fn field(env: &Env, team: &Json, field: &str) -> Result<Option<Out>> {
    let id = team["id"].as_str().unwrap_or_default();
    Ok(Some(match field {
        "id" => Out::Val(json!(id)),
        "action" => Out::Enum(if team["triage_duty_mode"].as_str() == Some("alert") { "notify" } else { "assign" }),
        "manualSelection" => Out::One(Obj::Plain(json!({ "userIds": owners(team) }))),
        "timeSchedule" | "archivedAt" => Out::Null,
        "team" => Out::One(Kind::Team.wrap(team.clone())),
        "createdAt" => Out::Val(team["created_at"].clone()),
        "updatedAt" => Out::Val(json!(env.times(Kind::Team, id)?.1.or_else(|| team["created_at"].as_str().map(str::to_string)))),
        "currentUser" => {
            let now = env.store.now_ms();
            let next: Option<String> = env.db(|c| {
                let people = crate::store::rules::on_duty(c, id, now)?;
                Ok(crate::store::rules::next_in_turn(&people, team["triage_rotation_last"].as_str()))
            })?;
            match next {
                Some(u) => super::model::related(env, Kind::User, Some(u.as_str()))?,
                None => Out::Null,
            }
        }
        _ => return Ok(None),
    }))
}

/// Root queries: `triageResponsibilities`, `triageResponsibility(id)`.
pub fn query(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    match field {
        "triageResponsibilities" => {
            let nodes: Vec<Obj> = env.all(Kind::Team)?.into_iter().filter_map(of_team).collect();
            let n = nodes.len();
            let page = json!({ "hasNextPage": false, "hasPreviousPage": false, "startCursor": Json::Null, "endCursor": Json::Null });
            Ok(Some(Out::One(Obj::Connection { cursors: (0..n).map(|i| i.to_string()).collect(), nodes, page, total: n })))
        }
        "triageResponsibility" => {
            let team = env.row(Kind::Team, id_arg(args)?)?.ok_or_else(|| not_found(TYPE))?;
            Ok(Some(Out::One(of_team(team).ok_or_else(|| not_found(TYPE))?)))
        }
        _ => Ok(None),
    }
}

/// The team-row fields of a create or update input.
fn translate(input: &Map<String, Json>) -> Result<Map<String, Json>> {
    let mut data = Map::new();
    for (k, v) in input {
        match k.as_str() {
            "action" if !v.is_null() => {
                let mode = match v.as_str() {
                    Some("assign") => "assign",
                    Some("notify") => "alert",
                    _ => return Err(invalid("`action` must be assign or notify")),
                };
                data.insert("triage_duty_mode".into(), json!(mode));
            }
            "manualSelection" if !v.is_null() => {
                let ids = v["userIds"].as_array().ok_or_else(|| invalid("`manualSelection.userIds` must be a list of user ids"))?;
                if ids.is_empty() {
                    return Err(invalid("`manualSelection.userIds` needs at least one user"));
                }
                data.insert("triage_owner_ids".into(), Json::Array(ids.clone()));
            }
            "timeScheduleId" if !v.is_null() => return Err(unsupported("Tangent does not serve on-call schedules (`timeScheduleId`) yet; use `manualSelection`")),
            "teamId" | "id" | "action" | "manualSelection" | "timeScheduleId" => {}
            other => return Err(unsupported(format!("`{other}` is not a TriageResponsibility input field"))),
        }
    }
    Ok(data)
}

fn write(env: &Env, team: &str, data: Map<String, Json>) -> Result<Out> {
    // Checked before writing: a list whose people are all ineligible (not in the team,
    // suspended, not a person) is refused and the current duty list stays as it is. The store
    // would otherwise drop people already on duty who left quietly, and save an empty list.
    if let Some(ids) = data.get("triage_owner_ids").and_then(Json::as_array) {
        let ids: Vec<String> = ids.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
        let any = env.db(|c| {
            for id in &ids {
                if crate::triage_duty::eligible(c, team, id)? {
                    return Ok(true);
                }
            }
            Ok(false)
        })?;
        if !any {
            return Err(invalid("none of the selected users can take this team's triage (they must be active members of the team)"));
        }
    }
    let seq = apply(env, &[mutation("teams", team, "update", data)])?;
    let row = env.row(Kind::Team, team)?.ok_or_else(|| not_found("Team"))?;
    Ok(Out::One(Obj::Payload { sync_id: seq, node: of_team(row).map(Box::new), entity_id: Some(team.to_string()) }))
}

/// Mutations: `triageResponsibilityCreate`, `Update`, `Delete`.
pub fn mutation_root(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    match field {
        "triageResponsibilityCreate" => {
            need_write(env, None)?;
            let input = input(args)?;
            let team = team_id(env, input.get("teamId").and_then(Json::as_str).ok_or_else(|| invalid("`teamId` is required"))?)?;
            let row = env.row(Kind::Team, &team)?.ok_or_else(|| not_found("Team"))?;
            if !owners(&row).is_empty() {
                return Err(invalid("this team already has a triage responsibility; update it instead"));
            }
            let mut data = translate(input)?;
            if !data.contains_key("triage_owner_ids") {
                return Err(invalid("`manualSelection` is required"));
            }
            data.entry("triage_duty_mode").or_insert(json!("assign"));
            write(env, &team, data).map(Some)
        }
        "triageResponsibilityUpdate" => {
            need_write(env, None)?;
            let row = env.row(Kind::Team, id_arg(args)?)?.ok_or_else(|| not_found(TYPE))?;
            let team = row["id"].as_str().unwrap_or_default().to_string();
            if owners(&row).is_empty() {
                return Err(not_found(TYPE));
            }
            let data = translate(input(args)?)?;
            if data.is_empty() {
                return Ok(Some(Out::One(Obj::Payload { sync_id: current_seq(env)?, node: of_team(row).map(Box::new), entity_id: Some(team) })));
            }
            write(env, &team, data).map(Some)
        }
        "triageResponsibilityDelete" => {
            need_write(env, None)?;
            let row = env.row(Kind::Team, id_arg(args)?)?.ok_or_else(|| not_found(TYPE))?;
            if owners(&row).is_empty() {
                return Err(not_found(TYPE));
            }
            let team = row["id"].as_str().unwrap_or_default().to_string();
            let seq = apply(env, &[mutation("teams", &team, "update", Map::from_iter([("triage_owner_ids".to_string(), json!([]))]))])?;
            Ok(Some(super::mutation::deleted(seq, &team)))
        }
        _ => Ok(None),
    }
}
