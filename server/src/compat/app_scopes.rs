//! The app-only scopes that guard whole areas (API-09): `customer:read` / `customer:write` and
//! `initiative:read` / `initiative:write`.
//!
//! They exist only for apps acting as themselves (`actor=app`, client credentials): a person's
//! grant can't ask for them (`oauth::check_actor_scopes`), so a person's token reads customers
//! and initiatives with `read` as before. An app's token sees customers only with
//! `customer:read` or `customer:write`, and initiatives only with `initiative:read` or
//! `initiative:write`; it writes them only with the `:write` scope (plain `write` is not
//! enough). Reads outside the scope come back empty, as rows the caller can't see do; writes are
//! refused with the scope they need.
//!
//! The Linear-compatible initiative writes live here too: `initiativeCreate`,
//! `initiativeUpdate` and `initiativeDelete`.

use super::model::{Kind, Out};
use super::mutation::{apply, deleted, id_arg, input, mutation, payload, translate};
use super::query::not_found;
use super::{Credential, Env, forbidden};
use async_graphql::Result;
use serde_json::{Map, Value as Json, json};

/// The guarded area a kind belongs to, if any.
fn area(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::Customer | Kind::CustomerNeed | Kind::CustomerTier | Kind::CustomerStatus => Some("customer"),
        Kind::Initiative | Kind::InitiativeUpdate | Kind::InitiativeRelation => Some("initiative"),
        _ => None,
    }
}

/// Whether the caller is an app acting as itself (its own user, through OAuth).
fn app_actor(env: &Env) -> bool {
    matches!(env.caller.credential, Credential::OAuth(_)) && env.cache.is_app_user(&env.store, &env.caller.user_id).unwrap_or(false)
}

/// Whether the caller may read rows of `kind`.
pub(crate) fn readable(env: &Env, kind: Kind) -> bool {
    let Some(a) = area(kind) else { return true };
    !app_actor(env) || env.caller.has(&format!("{a}:read")) || env.caller.has(&format!("{a}:write"))
}

/// Writes to customers (`customer`) or initiatives (`initiative`): `write` or the area's
/// `:write` scope for a person's token, the `:write` scope for an app acting as itself.
pub(crate) fn need_write(env: &Env, area: &str) -> Result<()> {
    let scope = format!("{area}:write");
    let ok = if app_actor(env) { env.caller.has(&scope) } else { env.caller.can_write(Some(&scope)) };
    if ok { Ok(()) } else { Err(forbidden(format!("this token lacks the `{scope}` scope"))) }
}

const INITIATIVE_FIELDS: &[(&str, &str)] = &[
    ("name", "name"),
    ("description", "description"),
    ("content", "description"),
    ("icon", "icon"),
    ("color", "color"),
    ("ownerId", "owner_id"),
    ("leadTeamId", "lead_team_id"),
    ("priority", "priority"),
    ("targetDate", "target_date"),
    ("targetDateResolution", "target_date_resolution"),
    ("status", "status"),
    ("sortOrder", "sort_order"),
    ("labelIds", "label_ids"),
];

/// Linear's `InitiativeStatus` as Tangent's.
fn status(data: &mut Map<String, Json>) -> Result<()> {
    if let Some(v) = data.get("status").and_then(Json::as_str) {
        let s = match v {
            "Planned" => "planned",
            "Active" => "active",
            "Completed" => "done",
            "Canceled" => "canceled",
            "Proposed" => "proposed",
            other => return Err(super::invalid(format!("unknown initiative status `{other}`"))),
        };
        data.insert("status".into(), Json::from(s));
    }
    Ok(())
}

fn existing(env: &Env, args: &Map<String, Json>) -> Result<String> {
    let id = id_arg(args)?;
    env.row(Kind::Initiative, id)?.and_then(|r| r["id"].as_str().map(str::to_string)).ok_or_else(|| not_found("Initiative"))
}

pub fn mutation_root(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    Ok(Some(match field {
        "initiativeCreate" => {
            need_write(env, "initiative")?;
            let mut fields = INITIATIVE_FIELDS.to_vec();
            fields.push(("id", "id"));
            let mut data = translate("initiativeCreate", input(args)?, &fields, &[])?;
            status(&mut data)?;
            let id = data.remove("id").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            data.retain(|_, v| !v.is_null());
            // An app is not a member who can own it: no owner unless one is named.
            if app_actor(env) && !data.contains_key("owner_id") {
                data.insert("owner_id".into(), Json::Null);
            }
            let seq = apply(env, &[mutation("initiatives", &id, "create", data)])?;
            payload(env, seq, Kind::Initiative, &id)?
        }
        "initiativeUpdate" => {
            need_write(env, "initiative")?;
            let id = existing(env, args)?;
            let mut data = translate("initiativeUpdate", input(args)?, INITIATIVE_FIELDS, &[])?;
            status(&mut data)?;
            let seq = apply(env, &[mutation("initiatives", &id, "update", data)])?;
            payload(env, seq, Kind::Initiative, &id)?
        }
        "initiativeDelete" | "initiativeArchive" | "initiativeUnarchive" => {
            need_write(env, "initiative")?;
            let id = existing(env, args)?;
            let (key, value) = match field {
                "initiativeDelete" => ("deleted_at", json!("now")),
                "initiativeArchive" => ("archived_at", json!("now")),
                _ => ("archived_at", Json::Null),
            };
            let seq = apply(env, &[mutation("initiatives", &id, "update", Map::from_iter([(key.into(), value)]))])?;
            if field == "initiativeDelete" { deleted(seq, &id) } else { payload(env, seq, Kind::Initiative, &id)? }
        }
        _ => return Ok(None),
    }))
}
