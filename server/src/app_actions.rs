//! Issue actions of installed apps: buttons a third-party app adds to the issue sidebar (DIR-330,
//! e.g. a test management tool's "Generate tests").
//!
//! - The app's owner (or a workspace admin) sets its actions:
//!   `PUT /api/oauth/apps/{client_id}/issue-actions {actions: [{key, label, description?}]}`
//!   (at most 5; `key` is lower-case letters, digits and dashes). `GET` reads them.
//! - `GET /api/issues/{id}/app-actions`: the actions the caller is offered on that issue, from
//!   apps that are installed for the workspace and whose app user can see the issue. Guests are
//!   offered none.
//! - `POST /api/issues/{id}/app-actions/{client_id}/{key}`: sends the app an `AppIssueAction`
//!   (`action: "triggered"`) webhook delivery on its app webhook, signed like its other
//!   deliveries, with the action, the issue (id, identifier, title, url, team) and who used it.
//!   202 once queued; the app answers through the API (comments, attachments, sub-issues). Each
//!   use is in the audit log as `oauth.app_issue_action_used`.

use crate::Store;
use crate::auth::{error, internal};
use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json_, json};
use std::sync::Arc;

pub const MAX_ACTIONS: usize = 5;

pub fn ensure(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_issue_actions (
           client_id TEXT NOT NULL REFERENCES oauth_apps(client_id) ON DELETE CASCADE,
           key TEXT NOT NULL,
           label TEXT NOT NULL,
           description TEXT,
           position INTEGER NOT NULL DEFAULT 0,
           updated_at TEXT NOT NULL,
           PRIMARY KEY (client_id, key)
         );",
    )
}

pub fn router(store: Arc<Store>, public_url: &str) -> Router {
    let st = St { store, public_url: public_url.trim_end_matches('/').to_string() };
    Router::new()
        .route("/api/oauth/apps/{client_id}/issue-actions", get(get_actions).put(put_actions))
        .route("/api/issues/{id}/app-actions", get(offered))
        .route("/api/issues/{id}/app-actions/{client_id}/{key}", post(trigger))
        .with_state(st)
}

#[derive(Clone)]
struct St {
    store: Arc<Store>,
    public_url: String,
}

fn key_ok(k: &str) -> bool {
    !k.is_empty() && k.len() <= 40 && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn actions_of(c: &Connection, client: &str) -> rusqlite::Result<Vec<Json_>> {
    let mut s = c.prepare("SELECT key, label, description FROM app_issue_actions WHERE client_id = ?1 ORDER BY position, key")?;
    s.query_map([client], |r| Ok(json!({ "key": r.get::<_, String>(0)?, "label": r.get::<_, String>(1)?, "description": r.get::<_, Option<String>>(2)? })))?
        .collect()
}

/// The app's owner or a workspace admin.
fn manager(store: &Store, headers: &HeaderMap, client: &str) -> Result<String, Response> {
    let user = crate::auth::signed_in(store, headers)?;
    let owner: Option<Option<String>> =
        store.with_conn(|c| c.query_row("SELECT owner_id FROM oauth_apps WHERE client_id = ?1", [client], |r| r.get(0)).optional()).map_err(internal)?;
    let Some(owner) = owner else { return Err(error(StatusCode::NOT_FOUND, "no app with that client id")) };
    let admin = store.with_conn(|c| crate::auth::role_of(c, &user)).map_err(internal)?.as_deref().is_some_and(crate::access::is_admin_role);
    if owner.as_deref() == Some(user.as_str()) || admin {
        Ok(user)
    } else {
        Err(error(StatusCode::FORBIDDEN, "only the app's owner and workspace admins can change its issue actions"))
    }
}

async fn get_actions(State(st): State<St>, headers: HeaderMap, Path(client): Path<String>) -> Response {
    if let Err(r) = manager(&st.store, &headers, &client) {
        return r;
    }
    match st.store.with_conn(|c| actions_of(c, &client)) {
        Ok(a) => Json(json!({ "actions": a })).into_response(),
        Err(e) => internal(e),
    }
}

async fn put_actions(State(st): State<St>, headers: HeaderMap, Path(client): Path<String>, body: Bytes) -> Response {
    let user = match manager(&st.store, &headers, &client) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b: Json_ = serde_json::from_slice(&body).unwrap_or(Json_::Null);
    let Some(list) = b["actions"].as_array() else { return error(StatusCode::BAD_REQUEST, "actions must be a list of {key, label, description?}") };
    if list.len() > MAX_ACTIONS {
        return error(StatusCode::BAD_REQUEST, format!("an app offers at most {MAX_ACTIONS} issue actions"));
    }
    let mut rows = vec![];
    for a in list {
        let key = a["key"].as_str().unwrap_or_default().trim().to_string();
        let label = a["label"].as_str().unwrap_or_default().trim().to_string();
        if !key_ok(&key) {
            return error(StatusCode::BAD_REQUEST, "each key is 1-40 lower-case letters, digits or dashes");
        }
        if label.is_empty() || label.chars().count() > 40 {
            return error(StatusCode::BAD_REQUEST, "each label is 1-40 characters");
        }
        let description = a["description"].as_str().map(str::trim).filter(|d| !d.is_empty()).map(str::to_string);
        if description.as_ref().is_some_and(|d| d.chars().count() > 200) {
            return error(StatusCode::BAD_REQUEST, "a description is at most 200 characters");
        }
        if rows.iter().any(|(k, _, _): &(String, String, Option<String>)| *k == key) {
            return error(StatusCode::BAD_REQUEST, format!("{key} is listed twice"));
        }
        rows.push((key, label, description));
    }
    let now = st.store.now_ms();
    let ts = crate::time::format_ts(now);
    let origin = crate::audit::Origin::from_headers(&headers);
    let res = st.store.with_conn(|c| -> rusqlite::Result<Vec<Json_>> {
        let tx = c.unchecked_transaction()?;
        tx.execute("DELETE FROM app_issue_actions WHERE client_id = ?1", [&client])?;
        for (i, (k, l, d)) in rows.iter().enumerate() {
            tx.execute(
                "INSERT INTO app_issue_actions (client_id, key, label, description, position, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![client, k, l, d, i as i64, ts],
            )?;
        }
        crate::audit::log(
            &tx,
            &origin,
            now,
            "oauth.app_updated",
            Some(&user),
            None,
            json!({ "client_id": client, "issue_actions": rows.iter().map(|r| r.0.clone()).collect::<Vec<_>>() }),
        )?;
        tx.commit()?;
        actions_of(c, &client)
    });
    match res {
        Ok(a) => Json(json!({ "actions": a })).into_response(),
        Err(e) => internal(e),
    }
}

/// Check both sides again when the action runs, even if it was visible when the issue opened.
fn visible_issue(c: &Connection, user: &str, reference: &str) -> rusqlite::Result<Option<Json_>> {
    let Ok(row) = crate::lookup::issue(c, reference) else { return Ok(None) };
    let Some(id) = row["id"].as_str() else { return Ok(None) };
    if !row["trashed_at"].is_null() || !crate::access::user_sees_issue(c, user, id)? {
        return Ok(None);
    }
    Ok(Some(row))
}

/// Installed apps with a webhook whose app user sees the issue, and their actions.
fn available(c: &Connection, issue: &str) -> rusqlite::Result<Vec<Json_>> {
    let mut s = c.prepare(
        "SELECT a.client_id, a.name, a.icon_url, i.actor_user_id, x.key, x.label, x.description
         FROM app_issue_actions x JOIN oauth_apps a ON a.client_id = x.client_id JOIN app_installs i ON i.client_id = a.client_id
         WHERE EXISTS (SELECT 1 FROM webhooks w WHERE w.app_client_id = a.client_id AND w.enabled = 1)
         ORDER BY a.name, a.client_id, x.position, x.key",
    )?;
    let rows: Vec<(String, String, Option<String>, String, String, String, Option<String>)> =
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut out = vec![];
    for (client, name, icon, actor, key, label, description) in rows {
        if !crate::access::user_sees_issue(c, &actor, issue)? {
            continue;
        }
        out.push(json!({ "app_id": client, "app": name, "icon_url": icon, "key": key, "label": label, "description": description }));
    }
    Ok(out)
}

async fn offered(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match st.store.with_conn(|c| {
        if crate::auth::role_of(c, &user)?.as_deref() == Some("guest") {
            return Ok(Some(vec![]));
        }
        let Some(row) = visible_issue(c, &user, &id)? else { return Ok(None) };
        available(c, row["id"].as_str().unwrap_or_default()).map(Some)
    }) {
        Ok(Some(a)) => Json(json!({ "actions": a })).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "no such issue"),
        Err(e) => internal(e),
    }
}

async fn trigger(State(st): State<St>, headers: HeaderMap, Path((id, client, key)): Path<(String, String, String)>) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let now = st.store.now_ms();
    let origin = crate::audit::Origin::from_headers(&headers);
    let public_url = st.public_url.clone();
    let res = st.store.with_conn(|c| -> rusqlite::Result<Option<String>> {
        let tx = c.unchecked_transaction()?;
        let c = &tx;
        if crate::auth::role_of(c, &user)?.as_deref() == Some("guest") {
            return Ok(None);
        }
        let Some(row) = visible_issue(c, &user, &id)? else { return Ok(None) };
        let id = row["id"].as_str().unwrap_or_default();
        let Some(action) = available(c, id)?.into_iter().find(|a| a["app_id"] == client.as_str() && a["key"] == key.as_str()) else { return Ok(None) };
        let identifier = crate::lookup::identifier(c, &row);
        let name: String = c.query_row("SELECT name FROM users WHERE id = ?1", [&user], |r| r.get(0))?;
        let actor_app: Option<String> = c.query_row("SELECT actor_user_id FROM app_installs WHERE client_id = ?1", [&client], |r| r.get(0)).optional()?;
        let payload = json!({
            "type": "AppIssueAction", "action": "triggered", "createdAt": crate::time::format_ts(now),
            "organizationId": crate::compat::db::organization_id(c).ok(), "oauthClientId": client, "appUserId": actor_app,
            "actionKey": key, "actionLabel": action["label"],
            "issueId": id,
            "issue": { "id": id, "identifier": identifier, "title": row["title"], "url": format!("{public_url}/issue/{identifier}"), "teamId": row["team_id"] },
            "actor": { "id": user, "name": name },
        });
        crate::compat::webhook_streams::app_event(c, &client, &payload)?;
        crate::audit::log(c, &origin, now, "oauth.app_issue_action_used", Some(&user), Some(("issue", id)), json!({ "client_id": client, "key": key }))?;
        tx.commit()?;
        Ok(Some(identifier))
    });
    match res {
        Ok(Some(identifier)) => (StatusCode::ACCEPTED, Json(json!({ "queued": true, "issue": identifier }))).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "that app offers no such action on this issue"),
        Err(e) => internal(e),
    }
}
