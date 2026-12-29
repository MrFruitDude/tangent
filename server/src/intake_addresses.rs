//! Team and template intake email (ISS-04, ISS-05).
//!
//! A team turns on "Create issues by email" in its settings and gets a generated address
//! (`<team key>-<random>@<TANGENT_INBOUND_EMAIL_DOMAIN>`). An issue template can get its own
//! address too: mail sent there files an issue with the template's properties (status,
//! priority, assignee, labels, project, estimate, due date and sub-issues), while the email's
//! subject and text replace the template's title and description.
//!
//! Both are ordinary inbound addresses underneath (`inbound_tokens` plus
//! `inbound_token_settings`, inbound.rs), marked with `intake_kind` (`team` or `template`) and,
//! for a template, `template_id`. Mail reaches them through the provider webhooks
//! (email_intake.rs) or the built-in SMTP listener (smtp_intake.rs). Nothing is ever sent back
//! to the sender: no confirmation, no reply when the issue changes.
//!
//! Routes (signed in, with the `manage_integrations` permission and access to the team):
//! - `GET /api/intake-email`: every team and template address, plus how mail gets in.
//! - `PUT /api/teams/{id}/intake-email` `{enabled}`: turn the team's address on or off.
//! - `PUT /api/templates/{id}/intake-email` `{enabled, team_id?}`: the same for a template
//!   (a workspace template needs `team_id`, the team its issues are filed in).

use crate::compat::CompatState;
use crate::store::hash_token;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};

/// The largest email the intake accepts, attachments included.
pub const MAX_EMAIL_BYTES: usize = 25 * 1024 * 1024;
/// The longest description an email fills; the rest is cut with a note.
pub const MAX_BODY_CHARS: usize = 250_000;

fn reply(status: StatusCode, body: Json) -> Response {
    (status, axum::Json(body)).into_response()
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    reply(status, json!({ "error": { "message": message.into() } }))
}

fn manager(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    match st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", &user)) {
        Ok(true) => Ok(user),
        Ok(false) => Err(error(StatusCode::FORBIDDEN, "your role cannot manage intake addresses in this workspace")),
        Err(e) => Err(error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

fn enabled_flag(body: &[u8]) -> Result<Map<String, Json>, Response> {
    match serde_json::from_slice::<Json>(body) {
        Ok(Json::Object(o)) if o.get("enabled").is_some_and(Json::is_boolean) => Ok(o),
        _ => Err(error(StatusCode::BAD_REQUEST, "send a JSON object with `enabled` (true or false)")),
    }
}

/// One address as the API shows it.
fn describe(c: &Connection, config: &crate::compat::Config, token_id: &str) -> rusqlite::Result<Json> {
    c.query_row(
        "SELECT t.id, t.team_id, teams.key, s.intake_kind, s.template_id, s.email_alias, t.created_at, t.last_used_at, tpl.name \
         FROM inbound_tokens t JOIN inbound_token_settings s ON s.token_id = t.id JOIN teams ON teams.id = t.team_id \
         LEFT JOIN templates tpl ON tpl.id = s.template_id WHERE t.id = ?1",
        [token_id],
        |r| {
            let alias: String = r.get(5)?;
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "team_id": r.get::<_, String>(1)?,
                "team_key": r.get::<_, String>(2)?,
                "kind": r.get::<_, Option<String>>(3)?,
                "template_id": r.get::<_, Option<String>>(4)?,
                "template_name": r.get::<_, Option<String>>(8)?,
                "email_alias": alias,
                "email_address": crate::inbound::email_address(config, &alias),
                "created_at": r.get::<_, String>(6)?,
                "last_used_at": r.get::<_, Option<String>>(7)?,
            }))
        },
    )
}

fn existing(c: &Connection, kind: &str, key_column: &str, key: &str) -> rusqlite::Result<Option<String>> {
    let sql = match key_column {
        "team" => "SELECT t.id FROM inbound_tokens t JOIN inbound_token_settings s ON s.token_id = t.id WHERE s.intake_kind = ?1 AND t.team_id = ?2 AND s.template_id IS NULL",
        _ => "SELECT t.id FROM inbound_tokens t JOIN inbound_token_settings s ON s.token_id = t.id WHERE s.intake_kind = ?1 AND s.template_id = ?2",
    };
    c.query_row(sql, params![kind, key], |r| r.get(0)).optional()
}

/// A readable piece of a template name for its address: lowercase letters and digits.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 20 {
            break;
        }
    }
    out.trim_end_matches('-').to_string()
}

fn random(n: usize) -> String {
    uuid::Uuid::new_v4().simple().to_string()[..n].to_string()
}

struct NewAddress<'a> {
    team_id: &'a str,
    team_key: &'a str,
    kind: &'a str,
    template: Option<(&'a str, &'a str)>,
    user: &'a str,
}

fn create(c: &Connection, a: &NewAddress<'_>) -> rusqlite::Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    // The token is never shown: these addresses only take email.
    let token = format!("tangent_in_{}", uuid::Uuid::new_v4().simple());
    let key = a.team_key.to_ascii_lowercase();
    let (label, alias) = match a.template {
        None => ("Email intake".to_string(), format!("{key}-{}", random(8))),
        Some((_, name)) => {
            let s = slug(name);
            let alias = if s.is_empty() { format!("{key}-{}", random(8)) } else { format!("{key}-{s}-{}", random(6)) };
            (format!("Email intake: {name}"), alias)
        }
    };
    c.execute(
        "INSERT INTO inbound_tokens (id, token_hash, team_id, label, creator_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, hash_token(&token), a.team_id, label, a.user, crate::store::now()],
    )?;
    c.execute(
        "INSERT INTO inbound_token_settings (token_id, email_alias, template, intake_kind, template_id) VALUES (?1, ?2, '{}', ?3, ?4)",
        params![id, alias, a.kind, a.template.map(|t| t.0)],
    )?;
    Ok(id)
}

pub async fn list(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let found = st.store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
        let access = crate::access::Access::for_user(c, &user)?;
        let ids: Vec<(String, String)> = c
            .prepare("SELECT t.id, t.team_id FROM inbound_tokens t JOIN inbound_token_settings s ON s.token_id = t.id WHERE s.intake_kind IS NOT NULL ORDER BY t.created_at")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        ids.into_iter().filter(|(_, team)| access.sees_team(team)).map(|(id, _)| describe(c, &st.config, &id)).collect()
    });
    match found {
        Ok(addresses) => reply(
            StatusCode::OK,
            json!({
                "domain": st.config.inbound_email_domain,
                "webhook": st.config.inbound_email_secret.is_some(),
                "smtp": std::env::var("TANGENT_SMTP_LISTEN").ok().filter(|s| !s.trim().is_empty()),
                "max_bytes": MAX_EMAIL_BYTES,
                "addresses": addresses,
            }),
        ),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn set_team(State(st): State<CompatState>, headers: HeaderMap, Path(team_id): Path<String>, body: Bytes) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match enabled_flag(&body) {
        Ok(o) => o,
        Err(r) => return r,
    };
    let on = input["enabled"].as_bool().unwrap_or(false);
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let result = st.store.with_conn(|c| -> rusqlite::Result<Result<Json, Response>> {
        let team: Option<String> = c.query_row("SELECT key FROM teams WHERE id = ?1", [&team_id], |r| r.get(0)).optional()?;
        let Some(key) = team.filter(|_| crate::access::Access::for_user(c, &user).map(|a| a.sees_team(&team_id)).unwrap_or(false)) else {
            return Ok(Err(error(StatusCode::NOT_FOUND, "no such team")));
        };
        let current = existing(c, "team", "team", &team_id)?;
        let id = match (on, current) {
            (true, Some(id)) => Some(id),
            (true, None) => {
                let id = create(c, &NewAddress { team_id: &team_id, team_key: &key, kind: "team", template: None, user: &user })?;
                crate::audit::log(c, &origin, now, "integration.intake_email_enabled", Some(&user), Some(("team", &team_id)), json!({}))?;
                Some(id)
            }
            (false, Some(id)) => {
                c.execute("DELETE FROM inbound_tokens WHERE id = ?1", [&id])?;
                crate::audit::log(c, &origin, now, "integration.intake_email_disabled", Some(&user), Some(("team", &team_id)), json!({}))?;
                None
            }
            (false, None) => None,
        };
        Ok(Ok(match id {
            Some(id) => json!({ "enabled": true, "address": describe(c, &st.config, &id)? }),
            None => json!({ "enabled": false }),
        }))
    });
    match result {
        Ok(Ok(body)) => reply(StatusCode::OK, body),
        Ok(Err(r)) => r,
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn set_template(State(st): State<CompatState>, headers: HeaderMap, Path(template_id): Path<String>, body: Bytes) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match enabled_flag(&body) {
        Ok(o) => o,
        Err(r) => return r,
    };
    let on = input["enabled"].as_bool().unwrap_or(false);
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let result = st.store.with_conn(|c| -> rusqlite::Result<Result<Json, Response>> {
        let access = crate::access::Access::for_user(c, &user)?;
        let tpl: Option<(String, Option<String>, Option<String>)> =
            c.query_row("SELECT name, team_id, kind FROM templates WHERE id = ?1", [&template_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        let Some((name, tpl_team, kind)) = tpl.filter(|(_, team, _)| team.as_deref().is_none_or(|t| access.sees_team(t))) else {
            return Ok(Err(error(StatusCode::NOT_FOUND, "no such template")));
        };
        if kind.as_deref().is_some_and(|k| k != "standard") {
            return Ok(Err(error(StatusCode::BAD_REQUEST, "only issue templates can have an email address")));
        }
        let current = existing(c, "template", "template", &template_id)?;
        let id = match (on, current) {
            (true, Some(id)) => Some(id),
            (true, None) => {
                // A team template files in its team; a workspace template in the team named.
                let team_id = match (&tpl_team, input.get("team_id").and_then(Json::as_str)) {
                    (Some(t), None) => t.clone(),
                    (Some(t), Some(asked)) if asked == t => t.clone(),
                    (Some(_), Some(_)) => return Ok(Err(error(StatusCode::BAD_REQUEST, "a team template files issues in its own team"))),
                    (None, Some(asked)) => asked.to_string(),
                    (None, None) => return Ok(Err(error(StatusCode::BAD_REQUEST, "a workspace template needs `team_id`: the team its emailed issues go to"))),
                };
                let key: Option<String> = c.query_row("SELECT key FROM teams WHERE id = ?1", [&team_id], |r| r.get(0)).optional()?;
                let Some(key) = key.filter(|_| access.sees_team(&team_id)) else { return Ok(Err(error(StatusCode::BAD_REQUEST, "no such team"))) };
                let id = create(c, &NewAddress { team_id: &team_id, team_key: &key, kind: "template", template: Some((&template_id, &name)), user: &user })?;
                crate::audit::log(c, &origin, now, "integration.intake_email_enabled", Some(&user), Some(("template", &template_id)), json!({ "team_id": team_id }))?;
                Some(id)
            }
            (false, Some(id)) => {
                c.execute("DELETE FROM inbound_tokens WHERE id = ?1", [&id])?;
                crate::audit::log(c, &origin, now, "integration.intake_email_disabled", Some(&user), Some(("template", &template_id)), json!({}))?;
                None
            }
            (false, None) => None,
        };
        Ok(Ok(match id {
            Some(id) => json!({ "enabled": true, "address": describe(c, &st.config, &id)? }),
            None => json!({ "enabled": false }),
        }))
    });
    match result {
        Ok(Ok(body)) => reply(StatusCode::OK, body),
        Ok(Err(r)) => r,
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// Delete the email addresses of template `template_id` (it is being deleted).
pub(crate) fn drop_for_template(c: &Connection, template_id: &str) -> rusqlite::Result<usize> {
    c.execute("DELETE FROM inbound_tokens WHERE id IN (SELECT token_id FROM inbound_token_settings WHERE intake_kind = 'template' AND template_id = ?1)", [template_id])
}

/// Delete template addresses whose template is gone (deleted before addresses went with their
/// template). Run by the server tick.
pub(crate) fn drop_orphaned(c: &Connection) -> rusqlite::Result<usize> {
    c.execute(
        "DELETE FROM inbound_tokens WHERE id IN (SELECT s.token_id FROM inbound_token_settings s WHERE s.intake_kind = 'template' AND s.template_id IS NOT NULL \
           AND NOT EXISTS (SELECT 1 FROM templates t WHERE t.id = s.template_id))",
        [],
    )
}

/// A template applied to an issue create by `apply_template`.
#[derive(Debug, Default)]
pub struct Applied {
    /// The template's sub-issues, each an issue create without its `parent_id`.
    pub subs: Vec<Map<String, Json>>,
    /// Set when the template's preset agent (on the issue or a sub-issue) can no longer be
    /// delegated the issue and was left out, so the issue is still filed. Says which and why.
    pub skipped_agent: Option<String>,
}

/// Apply an issue template's properties to an emailed issue (`data` is the issue create).
/// The template's title and description are not used: the email's own replace them. A preset
/// agent that `by`, who creates the issue, can't hand it to is left out
/// (`Applied::skipped_agent`) rather than failing the whole create.
pub fn apply_template(c: &Connection, by: &str, template_id: &str, data: &mut Map<String, Json>) -> rusqlite::Result<Applied> {
    let row: Option<(Option<String>, Option<String>)> =
        c.query_row("SELECT fields, children FROM templates WHERE id = ?1", [template_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((fields, children)) = row else { return Ok(Applied::default()) }; // deleted since: a plain team address
    let parse = |s: Option<String>| s.and_then(|s| serde_json::from_str::<Json>(&s).ok());
    let team_id = data.get("team_id").cloned().unwrap_or(Json::Null);
    let presets = |target: &mut Map<String, Json>, fields: &Json| {
        let Some(obj) = fields.as_object() else { return };
        for (k, v) in obj {
            if v.is_null() || !crate::store::templates::PRESET_KEYS.contains(&k.as_str()) {
                continue;
            }
            if k == "label_ids" {
                let mut all: Vec<Json> = target.get("label_ids").and_then(Json::as_array).cloned().unwrap_or_default();
                for l in v.as_array().into_iter().flatten() {
                    if !all.contains(l) {
                        all.push(l.clone());
                    }
                }
                target.insert(k.clone(), Json::Array(all));
            } else {
                target.insert(k.clone(), v.clone());
            }
        }
    };
    if let Some(f) = parse(fields) {
        presets(data, &f);
    }
    let mut skipped_agent = crate::agent_apps::skip_unavailable_delegate(c, by, data)?;
    data.insert("template_id".into(), json!(template_id));
    let mut subs = vec![];
    for child in parse(children).and_then(|c| c.as_array().cloned()).unwrap_or_default() {
        let Some(title) = child.get("title").and_then(Json::as_str).filter(|t| !t.trim().is_empty()) else { continue };
        let mut m = Map::new();
        m.insert("team_id".into(), team_id.clone());
        m.insert("title".into(), json!(title));
        if let Some(d) = child.get("description").and_then(Json::as_str) {
            m.insert("description".into(), json!(d));
        }
        if let Some(f) = child.get("fields") {
            presets(&mut m, f);
        }
        if let Some(note) = crate::agent_apps::skip_unavailable_delegate(c, by, &mut m)? {
            skipped_agent.get_or_insert(note);
        }
        subs.push(m);
    }
    Ok(Applied { subs, skipped_agent })
}

#[cfg(test)]
mod tests {
    #[test]
    fn template_names_become_short_slugs() {
        assert_eq!(super::slug("Bug report (customer)"), "bug-report-customer");
        assert_eq!(super::slug("!!"), "");
        assert!(super::slug("A very long template name that keeps going").len() <= 20);
    }
}
