//! REST hooks for automation platforms (Zapier, Make, n8n, Pipedream and the like).
//!
//! A platform trigger subscribes when a user turns a workflow on and unsubscribes when they
//! turn it off. These endpoints sit on the compat webhooks (`webhooks.rs`): a subscription is a
//! row in `webhooks` (so deliveries are signed, retried and listed in Settings › API like any
//! other), with three differences:
//!
//! - any member can subscribe with a personal API key or an OAuth token (`read` scope); the
//!   workspace webhook list (`webhookCreate`) stays admin-only;
//! - a subscription sees what its subscriber sees (their teams, narrowed to the key's or the
//!   connection's teams), not the outsider view a workspace webhook gets, and stops seeing
//!   anything when the person is suspended or removed;
//! - it can filter by action (`create`, `update`, `remove`) as well as by resource type and team,
//!   so a "New issue" trigger never fires for an edit;
//! - it belongs to the credential that made it (`webhooks.credential`): a personal API key or
//!   session token (`key:<hash>`), an OAuth grant (`grant:<id>`, kept across refreshes) or an
//!   app install (`app:<client id>`, for an app acting as itself). Revoking or deleting that
//!   credential, uninstalling the app, or suspending the person or making them a guest deletes
//!   the hook (`prune`), and every delivery checks again first (`view`), as Zapier's REST hooks
//!   and Linear's OAuth webhooks expect;
//! - it has its own quota (`PER_PERSON`, `PER_WORKSPACE`) and doesn't count against the admin
//!   webhook list's.
//!
//! Routes:
//!
//! - `POST /api/hooks` `{url, event | resourceTypes + actions, teamId?, label?}` → 201 with the
//!   subscription (`id`, `secret`, …). `event` is shorthand: `issue.created`, `issue.updated`,
//!   `comment.created`, `project.created`, `project.updated`, `project_update.created`,
//!   `project_update.updated`, or `<type>.removed`.
//! - `GET /api/hooks`: the caller's subscriptions.
//! - `DELETE /api/hooks/{id}`: unsubscribe (the subscriber, or a workspace admin).
//! - `GET /api/hooks/sample?event=…&teamId=…`: the latest records as a delivery's `data` would
//!   carry them, for a platform's "load sample" and polling fallback.

use super::{CompatState, authenticate, db::plain_rows};
use crate::access::Access;
use crate::store::now;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::collections::HashSet;

/// The resource types a REST hook can follow, with their entity.
const TYPES: &[(&str, &str)] = &[("Issue", "issues"), ("Comment", "comments"), ("Project", "projects"), ("ProjectUpdate", "project_updates")];
const ACTIONS: &[&str] = &["create", "update", "remove"];

/// Columns this module adds to `webhooks`.
const ADDED: &[(&str, &str)] = &[("rest_hook", "INTEGER NOT NULL DEFAULT 0"), ("actions", "TEXT"), ("subscriber_teams", "TEXT"), ("credential", "TEXT")];

/// REST hooks one person may have.
pub const PER_PERSON: i64 = 25;
/// REST hooks the workspace may have, everyone's together.
pub const PER_WORKSPACE: i64 = 500;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    for (column, decl) in ADDED {
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('webhooks') WHERE name = ?1", [column], |r| r.get(0))?;
        if n == 0 {
            conn.execute_batch(&format!("ALTER TABLE webhooks ADD COLUMN {column} {decl}"))?;
        }
    }
    // Hooks made before they were tied to a credential can't be checked: they go.
    conn.execute("DELETE FROM webhooks WHERE rest_hook = 1 AND credential IS NULL", [])?;
    Ok(())
}

/// Whether the credential that made a REST hook still works.
fn credential_alive(c: &Connection, hook: &Json) -> rusqlite::Result<bool> {
    let sql = match hook["credential"].as_str().and_then(|s| s.split_once(':')) {
        Some(("key", _)) => "SELECT EXISTS (SELECT 1 FROM tokens WHERE token_hash = ?1)",
        Some(("grant", _)) => "SELECT EXISTS (SELECT 1 FROM oauth_tokens WHERE grant_id = ?1)",
        Some(("app", _)) => "SELECT EXISTS (SELECT 1 FROM app_installs WHERE client_id = ?1)",
        _ => return Ok(false),
    };
    let reference = hook["credential"].as_str().and_then(|s| s.split_once(':')).map(|(_, r)| r).unwrap_or_default();
    c.query_row(sql, [reference], |r| r.get(0))
}

/// Delete every REST hook that may no longer deliver: its credential was revoked or deleted, its
/// app uninstalled, its subscriber suspended, removed or made a guest. Run after anything that
/// revokes credentials; deliveries check the same thing themselves (`view`).
pub(crate) fn prune(c: &Connection) -> rusqlite::Result<usize> {
    let hooks = plain_rows(c, "SELECT * FROM webhooks WHERE rest_hook = 1", [])?;
    let mut n = 0;
    for hook in hooks {
        if view(c, &hook)?.is_none() {
            n += c.execute("DELETE FROM webhooks WHERE id = ?1", [hook["id"].as_str().unwrap_or_default()])?;
        }
    }
    Ok(n)
}

/// The credential behind a request, as `webhooks.credential` stores it.
fn credential_of(st: &CompatState, headers: &HeaderMap, caller: &super::Caller) -> Option<String> {
    let raw = headers.get(axum::http::header::AUTHORIZATION)?.to_str().ok()?.trim();
    let token = raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")).unwrap_or(raw).trim();
    let hash = crate::store::hash_token(token);
    match &caller.credential {
        super::Credential::OAuth(client) => {
            let row: Option<(String, Option<String>)> = st
                .store
                .with_conn(|c| c.query_row("SELECT grant_id, via FROM oauth_tokens WHERE token_hash = ?1", [&hash], |r| Ok((r.get(0)?, r.get(1)?))).optional())
                .ok()
                .flatten();
            let (grant, via) = row?;
            Some(if via.as_deref() == Some("client_credentials") { format!("app:{client}") } else { format!("grant:{grant}") })
        }
        _ => Some(format!("key:{hash}")),
    }
}

/// What a webhook may see when it receives an event. Workspace and team webhooks get the
/// outsider view (plus their team); a REST hook gets its subscriber's view, narrowed to the
/// teams its credential was limited to and to its own team. `None`: deliver nothing (the
/// subscriber is gone, suspended or now a guest).
pub(crate) fn view(c: &Connection, hook: &Json) -> rusqlite::Result<Option<Access>> {
    if let Some(client) = hook["app_client_id"].as_str() {
        let actor: Option<String> = c.query_row("SELECT actor_user_id FROM app_installs WHERE client_id = ?1", [client], |r| r.get(0)).optional()?;
        return actor.map(|user| Access::for_user(c, &user)).transpose();
    }
    if hook["rest_hook"].as_i64() != Some(1) {
        return Access::outsider_with(c, hook["team_id"].as_str()).map(Some);
    }
    let Some(user) = hook["creator_id"].as_str() else { return Ok(None) };
    if !credential_alive(c, hook)? {
        return Ok(None);
    }
    let active: bool = c.query_row("SELECT active = 1 FROM users WHERE id = ?1", [user], |r| r.get(0)).optional()?.unwrap_or(false);
    if !active {
        return Ok(None);
    }
    let mut access = Access::for_user(c, user)?;
    if access.guest {
        return Ok(None);
    }
    if let Some(teams) = hook["subscriber_teams"].as_str().and_then(|t| serde_json::from_str::<HashSet<String>>(t).ok()) {
        access = access.narrowed(&teams);
    }
    if let Some(team) = hook["team_id"].as_str() {
        access = access.narrowed(&HashSet::from([team.to_string()]));
    }
    Ok(Some(access))
}

/// Whether a REST hook may still receive a queued delivery: its credential and subscriber still
/// work, and the subscriber still sees the record's team (they may have left a private team
/// since the event was queued).
pub(crate) fn still_sees(c: &Connection, hook: &Json, payload: &Json) -> rusqlite::Result<bool> {
    let Some(access) = view(c, hook)? else {
        return Ok(false);
    };
    let ty = payload["type"].as_str().unwrap_or_default();
    if let Some(client) = hook["app_client_id"].as_str() {
        if matches!(ty, "IssueSLA" | "PermissionChange" | "AppUserNotification") && !super::webhook_streams::subscribed(c, client, ty)? {
            return Ok(false);
        }
        let issue = match ty {
            "AppUserNotification" => &payload["notification"]["issue"],
            "IssueSLA" => &payload["issueData"],
            "Issue" => &payload["data"],
            _ => &Json::Null,
        };
        if !issue.is_null() {
            if issue["teamId"].as_str().is_some_and(|t| !access.sees_team(t)) {
                return Ok(false);
            }
            if payload["action"] != "remove" {
                let team: Option<String> = c.query_row("SELECT team_id FROM issues WHERE id = ?1 AND trashed_at IS NULL", [issue["id"].as_str()], |r| r.get(0)).optional()?;
                return Ok(team.is_some_and(|t| access.sees_team(&t)));
            }
        }
    }
    let data = &payload["data"];
    let mut teams: Vec<&str> = data["teamId"].as_str().into_iter().collect();
    teams.extend(data["teamIds"].as_array().into_iter().flatten().filter_map(Json::as_str));
    if let Some(issue) = data["issueId"].as_str()
        && let Some(team) = c.query_row("SELECT team_id FROM issues WHERE id = ?1", [issue], |r| r.get::<_, String>(0)).optional()?
    {
        return Ok(access.sees_team(&team));
    }
    Ok(teams.is_empty() || teams.iter().any(|t| access.sees_team(t)))
}

/// Whether the webhook wants this payload (a REST hook's action filter).
pub(crate) fn wants(hook: &Json, payload: &Json) -> bool {
    match hook["actions"].as_str().and_then(|a| serde_json::from_str::<Vec<String>>(a).ok()) {
        Some(actions) if !actions.is_empty() => payload["action"].as_str().is_some_and(|a| actions.iter().any(|x| x == a)),
        _ => true,
    }
}

fn reply(status: StatusCode, body: Json) -> Response {
    (status, axum::Json(body)).into_response()
}

fn error(status: StatusCode, message: &str) -> Response {
    reply(status, json!({ "error": { "message": message } }))
}

/// `issue.created` → `("Issue", "create")`.
fn parse_event(event: &str) -> Option<(&'static str, &'static str)> {
    let (ty, action) = event.trim().rsplit_once('.')?;
    let ty = match ty.to_ascii_lowercase().replace(['_', '-'], "").as_str() {
        "issue" => "Issue",
        "comment" => "Comment",
        "project" => "Project",
        "projectupdate" => "ProjectUpdate",
        _ => return None,
    };
    let action = match action.to_ascii_lowercase().as_str() {
        "created" | "create" | "new" => "create",
        "updated" | "update" => "update",
        "removed" | "remove" | "deleted" => "remove",
        _ => return None,
    };
    Some((ty, action))
}

struct Subscriber {
    user: String,
    credential: Option<String>,
    teams: Option<HashSet<String>>,
    access: Access,
    admin: bool,
}

fn subscriber(st: &CompatState, headers: &HeaderMap) -> Result<Subscriber, Response> {
    let caller = authenticate(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a personal API key as `Authorization: <key>` or an OAuth token as `Authorization: Bearer <token>`"))?;
    if !caller.has("read") {
        return Err(error(StatusCode::FORBIDDEN, "this needs the `read` scope"));
    }
    let access = caller.access(&st.store).map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    if access.guest {
        return Err(error(StatusCode::FORBIDDEN, "guests cannot subscribe to events"));
    }
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &caller.user_id)).ok().flatten().unwrap_or_default();
    let admin = crate::access::is_admin_role(&role) && caller.has("admin");
    let credential = credential_of(st, headers, &caller);
    Ok(Subscriber { user: caller.user_id.clone(), credential, teams: caller.teams.clone(), access, admin })
}

/// A team by id or key, if the caller sees it.
fn team(st: &CompatState, sub: &Subscriber, key: &str) -> Option<String> {
    let id: Option<String> = st.store.with_conn(|c| c.query_row("SELECT id FROM teams WHERE id = ?1 OR key = ?1", [key], |r| r.get(0)).optional()).ok().flatten();
    id.filter(|t| sub.access.sees_team(t))
}

/// `(resource types, actions)` from a subscribe or sample request.
fn filters(body: &Json) -> Result<(Vec<String>, Vec<String>), String> {
    let mut types: Vec<String> = Vec::new();
    let mut actions: Vec<String> = Vec::new();
    let events: Vec<String> = match &body["event"] {
        Json::String(s) => vec![s.clone()],
        Json::Array(a) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        _ => vec![],
    };
    for e in &events {
        let (t, a) = parse_event(e).ok_or_else(|| format!("unknown event `{e}`: use issue, comment, project or project_update, then .created, .updated or .removed"))?;
        if !types.iter().any(|x| x == t) {
            types.push(t.into());
        }
        if !actions.iter().any(|x| x == a) {
            actions.push(a.into());
        }
    }
    for t in body["resourceTypes"].as_array().into_iter().flatten().filter_map(Json::as_str) {
        if !TYPES.iter().any(|(x, _)| *x == t) {
            return Err(format!("`{t}` is not a resource type REST hooks follow: use Issue, Comment, Project or ProjectUpdate"));
        }
        if !types.iter().any(|x| x == t) {
            types.push(t.into());
        }
    }
    for a in body["actions"].as_array().into_iter().flatten().filter_map(Json::as_str) {
        if !ACTIONS.contains(&a) {
            return Err(format!("`{a}` is not an action: use create, update or remove"));
        }
        if !actions.iter().any(|x| x == a) {
            actions.push(a.into());
        }
    }
    if types.is_empty() {
        return Err("say what to follow: `event` (such as issue.created) or `resourceTypes`".into());
    }
    Ok((types, actions))
}

fn out(hook: &Json, with_secret: bool) -> Json {
    let parse = |k: &str| hook[k].as_str().and_then(|s| serde_json::from_str::<Json>(s).ok()).unwrap_or(json!([]));
    let mut o = json!({
        "id": hook["id"],
        "url": hook["url"],
        "label": hook["label"],
        "resourceTypes": parse("resource_types"),
        "actions": parse("actions"),
        "teamId": hook["team_id"],
        "enabled": hook["enabled"].as_i64() == Some(1),
        "createdAt": hook["created_at"],
    });
    if with_secret {
        o["secret"] = hook["secret"].clone();
    }
    o
}

/// `POST /api/hooks`: subscribe.
pub async fn subscribe(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let sub = match subscriber(&st, &headers) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let Ok(body) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "the body must be JSON") };
    let url = body["url"].as_str().or_else(|| body["target_url"].as_str()).or_else(|| body["hookUrl"].as_str()).unwrap_or_default().to_string();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return error(StatusCode::BAD_REQUEST, "`url` must be an http(s) URL");
    }
    if let Err(e) = crate::outbound::guard_literal(&st.store, &url) {
        return error(StatusCode::BAD_REQUEST, &format!("`url` can't be used: {e}"));
    }
    let (types, actions) = match filters(&body) {
        Ok(f) => f,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e),
    };
    let team = match body["teamId"].as_str().filter(|t| !t.is_empty()) {
        Some(t) => match team(&st, &sub, t) {
            Some(id) => Some(id),
            None => return error(StatusCode::BAD_REQUEST, &format!("no team `{t}` you can see")),
        },
        None => None,
    };
    // A credential limited to some teams subscribes inside them only.
    if let Some(limit) = &sub.teams
        && team.as_ref().is_none_or(|t| !limit.contains(t))
    {
        return error(StatusCode::BAD_REQUEST, "this credential is limited to some teams: give one of them as `teamId`");
    }
    if sub.credential.is_none() {
        return error(StatusCode::UNAUTHORIZED, "this credential can't hold a subscription");
    }
    let label = body["label"].as_str().map(str::to_string).unwrap_or_else(|| format!("REST hook: {} {}", types.join(", "), if actions.is_empty() { "all".into() } else { actions.join(", ") }));
    let id = uuid::Uuid::new_v4().to_string();
    let secret = super::mutation::new_webhook_secret();
    let ts = now();
    let limit = sub.teams.as_ref().map(|t| serde_json::to_string(&t.iter().collect::<Vec<_>>()).unwrap_or_default());
    let created = st.store.with_conn(|c| -> Result<(), String> {
        let tx = c.unchecked_transaction().map_err(|e| e.to_string())?;
        check_quota(&tx, &sub.user)?;
        tx.execute(
            "INSERT INTO webhooks (id, label, url, secret, team_id, all_public_teams, resource_types, enabled, creator_id, created_at, updated_at, rest_hook, actions, subscriber_teams, credential)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, ?9, ?9, 1, ?10, ?11, ?12)",
            params![id, label, url, secret, team, team.is_none(), json!(types).to_string(), sub.user, ts, if actions.is_empty() { None } else { Some(json!(actions).to_string()) }, limit, sub.credential],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    });
    if let Err(e) = created {
        return error(StatusCode::BAD_REQUEST, &e);
    }
    let hook = st.store.with_conn(|c| plain_rows(c, "SELECT * FROM webhooks WHERE id = ?1", [&id])).ok().and_then(|mut v| v.pop()).unwrap_or_default();
    reply(StatusCode::CREATED, out(&hook, true))
}

/// Refuse a REST hook past its quotas: `PER_PERSON` for the subscriber, `PER_WORKSPACE` for
/// everyone's together. The admin webhook list's quota (`webhook_streams::check_quota`) is
/// separate. Run it in the inserting transaction.
fn check_quota(c: &Connection, user: &str) -> Result<(), String> {
    let (mine, total): (i64, i64) = c
        .query_row("SELECT COALESCE(SUM(creator_id = ?1), 0), COUNT(*) FROM webhooks WHERE rest_hook = 1", [user], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?;
    if mine >= PER_PERSON {
        return Err(format!("you can have at most {PER_PERSON} subscriptions: turn off a workflow you no longer use"));
    }
    if total >= PER_WORKSPACE {
        return Err(format!("the workspace can have at most {PER_WORKSPACE} subscriptions"));
    }
    Ok(())
}

/// `GET /api/hooks`: the caller's subscriptions.
pub async fn list(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let sub = match subscriber(&st, &headers) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let hooks = st.store.with_conn(|c| plain_rows(c, "SELECT * FROM webhooks WHERE rest_hook = 1 AND creator_id = ?1 ORDER BY created_at", [&sub.user])).unwrap_or_default();
    reply(StatusCode::OK, json!({ "hooks": hooks.iter().map(|h| out(h, false)).collect::<Vec<_>>() }))
}

/// `DELETE /api/hooks/{id}`: unsubscribe.
pub async fn unsubscribe(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let sub = match subscriber(&st, &headers) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let n = st
        .store
        .with_conn(|c| c.execute("DELETE FROM webhooks WHERE id = ?1 AND rest_hook = 1 AND (creator_id = ?2 OR ?3)", params![id, sub.user, sub.admin]))
        .unwrap_or(0);
    if n == 0 {
        return error(StatusCode::NOT_FOUND, "no subscription with that id");
    }
    reply(StatusCode::OK, json!({ "id": id, "deleted": true }))
}

#[derive(serde::Deserialize)]
pub struct SampleQuery {
    event: Option<String>,
    #[serde(rename = "teamId")]
    team_id: Option<String>,
    limit: Option<usize>,
}

/// `GET /api/hooks/sample`: recent records shaped as a delivery's `data`, newest first.
pub async fn sample(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<SampleQuery>) -> Response {
    let sub = match subscriber(&st, &headers) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let Some((ty, action)) = q.event.as_deref().and_then(parse_event) else { return error(StatusCode::BAD_REQUEST, "give `event`, such as issue.created") };
    let entity_name = TYPES.iter().find(|(t, _)| *t == ty).map(|(_, e)| *e).unwrap_or("issues");
    let Some(entity) = crate::schema::entity(entity_name) else { return error(StatusCode::INTERNAL_SERVER_ERROR, "unknown entity") };
    let team = match q.team_id.as_deref().filter(|t| !t.is_empty()) {
        Some(t) => match team(&st, &sub, t) {
            Some(id) => Some(id),
            None => return error(StatusCode::BAD_REQUEST, &format!("no team `{t}` you can see")),
        },
        None => None,
    };
    let order = if action == "update" { "updated_at" } else { "created_at" };
    let clause = match entity_name {
        "issues" => format!("WHERE trashed_at IS NULL ORDER BY {order} DESC LIMIT 200"),
        "comments" => format!("WHERE document_id IS NULL ORDER BY {order} DESC LIMIT 200"),
        _ => format!("ORDER BY {order} DESC LIMIT 200"),
    };
    let env = super::Env {
        store: st.store.clone(),
        config: st.config.clone(),
        caller: super::Caller::full(sub.user.clone()),
        access: sub.access.clone(),
        file_url_ttl: None,
        cache: super::RequestCache::per_request(),
    };
    let rows = st.store.with_conn(|c| crate::access::rows_for(c, &sub.access, entity, &clause, [])).unwrap_or_default();
    let limit = q.limit.unwrap_or(3).clamp(1, 50);
    let items: Vec<Json> = rows
        .into_iter()
        .map(|r| super::webhooks::shape_row(&env, entity_name, &sub.access.redact(entity_name, r)))
        .filter(|d| match &team {
            None => true,
            Some(t) => d["teamId"].as_str() == Some(t) || d["teamIds"].as_array().is_some_and(|a| a.iter().any(|x| x.as_str() == Some(t))) || in_team(&st, entity_name, d, t),
        })
        .take(limit)
        .collect();
    reply(StatusCode::OK, json!({ "data": items }))
}

/// Whether a comment or project update belongs to `team` (through its issue or project).
fn in_team(st: &CompatState, entity: &str, d: &Json, team: &str) -> bool {
    st.store
        .with_conn(|c| -> rusqlite::Result<bool> {
            match entity {
                "comments" => c.query_row("SELECT COUNT(*) > 0 FROM issues WHERE id = ?1 AND team_id = ?2", params![d["issueId"].as_str().unwrap_or_default(), team], |r| r.get(0)),
                "project_updates" => c.query_row(
                    "SELECT COUNT(*) > 0 FROM projects p, json_each(p.team_ids) t WHERE p.id = ?1 AND t.value = ?2",
                    params![d["projectId"].as_str().unwrap_or_default(), team],
                    |r| r.get(0),
                ),
                _ => Ok(false),
            }
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_parse() {
        assert_eq!(parse_event("issue.created"), Some(("Issue", "create")));
        assert_eq!(parse_event("project_update.updated"), Some(("ProjectUpdate", "update")));
        assert_eq!(parse_event("Comment.removed"), Some(("Comment", "remove")));
        assert_eq!(parse_event("cycle.created"), None);
        assert_eq!(parse_event("issue"), None);
    }

    #[test]
    fn action_filter() {
        let hook = json!({"actions": "[\"create\"]"});
        assert!(wants(&hook, &json!({"action": "create"})));
        assert!(!wants(&hook, &json!({"action": "update"})));
        assert!(wants(&json!({"actions": null}), &json!({"action": "update"})));
    }
}
