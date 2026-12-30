//! The workspace's default home and welcome message (NAV-14). What a home shows: home/page.rs;
//! which widgets, and where: home/layout.rs.
//!
//! Admins pick where new members land the first time they open Tangent (`default_home`) and an
//! optional welcome note (`welcome_message`, Markdown). Both live in `workspace_settings`.
//! A "new member" is someone whose account was created after the home or the welcome was first
//! set (`welcome_since`); they see the welcome once, until they dismiss it
//! (`POST /api/workspace/home/seen`). Clearing both starts over, and a welcome message set
//! again after it was cleared is new: `welcome_since` moves to that moment.
//!
//! `default_home` is one of `inbox`, `mine`, `projects`, `views`, `team:<team id>`,
//! `project:<project id>` or `view:<shared view id>`. Every member must be able to open it:
//! a public team, a project that is not deleted and that someone in no team sees, or a shared
//! view such a person sees.

use crate::audit::{self, Origin};
use crate::auth::{error, internal, json_body, reply};
use crate::store::Store;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;

pub mod layout;
pub mod page;

pub const WELCOME_MAX: usize = 2000;
const PAGES: &[&str] = &["inbox", "mine", "projects", "views"];

pub fn router(store: Arc<Store>) -> Router {
    Router::new()
        .route("/api/home", get(page::get_page))
        .route("/api/workspace/home", get(get_home).put(put_home))
        .route("/api/workspace/home/seen", post(seen))
        .with_state(store)
}

/// Runs once every table it reads is there.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    layout::migrate(conn)?;
    page::migrate(conn)
}

fn ensure(conn: &Connection) -> rusqlite::Result<()> {
    audit::migrate(conn)?;
    conn.execute_batch("CREATE TABLE IF NOT EXISTS welcome_seen (user_id TEXT PRIMARY KEY, seen_at TEXT NOT NULL)")
}

/// Why `home` is not a place a member can land, if it is not.
fn check_home(conn: &Connection, home: &str) -> rusqlite::Result<Option<String>> {
    if PAGES.contains(&home) {
        return Ok(None);
    }
    let count = |sql: &str, id: &str| -> rusqlite::Result<i64> { conn.query_row(sql, [id], |r| r.get(0)) };
    // Open to every member: what a member who belongs to no team sees.
    let everyone = crate::access::Access::outsider(conn)?;
    let open = |entity: &crate::schema::Entity, id: &str, live: &dyn Fn(&Json) -> bool| -> rusqlite::Result<bool> {
        match crate::store::read_row(conn, entity, id)? {
            Some(row) if live(&row) => everyone.sees_row(conn, entity.name, &row),
            _ => Ok(false),
        }
    };
    let found = match home.split_once(':') {
        Some(("team", id)) => count("SELECT COUNT(*) FROM teams WHERE id = ?1 AND deleted_at IS NULL AND retired_at IS NULL AND private = 0", id)? > 0,
        Some(("project", id)) => open(&crate::schema::PROJECTS, id, &|p| p["deleted_at"].is_null())?,
        Some(("view", id)) => open(&crate::schema::VIEWS, id, &|v| v["shared"].as_bool() == Some(true))?,
        _ => return Ok(Some(format!("default_home must be one of {}, team:<id>, project:<id> or view:<id>", PAGES.join(", ")))),
    };
    Ok((!found).then(|| format!("'{home}' does not exist or is not open to every member")))
}

fn home_json(conn: &Connection, user: &str) -> rusqlite::Result<Json> {
    ensure(conn)?;
    let home = audit::setting(conn, "default_home")?;
    let message = audit::setting(conn, "welcome_message")?;
    let since = audit::setting(conn, "welcome_since")?;
    let role = crate::auth::role_of(conn, user)?.unwrap_or_default();
    let joined: Option<String> = conn.query_row("SELECT created_at FROM users WHERE id = ?1", [user], |r| r.get(0)).optional()?;
    let seen: i64 = conn.query_row("SELECT COUNT(*) FROM welcome_seen WHERE user_id = ?1", [user], |r| r.get(0))?;
    // A new member: joined after the home or the welcome was first set, and has not dismissed it.
    let new_member = matches!((&since, &joined), (Some(s), Some(j)) if j > s) && seen == 0;
    let welcome = if new_member && (home.is_some() || message.is_some()) { json!({ "message": message, "home": home }) } else { Json::Null };
    Ok(json!({
        "default_home": home,
        "welcome_message": message,
        "editable": crate::access::is_admin_role(&role),
        "welcome": welcome,
    }))
}

/// `GET /api/workspace/home`: the settings, whether the caller may change them, and the welcome
/// to show the caller (null unless they are a new member who has not seen it).
async fn get_home(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match store.with_conn(|c| home_json(c, &user)) {
        Ok(j) => reply(StatusCode::OK, j),
        Err(e) => internal(e),
    }
}

/// `PUT /api/workspace/home` `{default_home?, welcome_message?}` (admins). `null` clears one.
async fn put_home(State(store): State<Arc<Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input: Map<String, Json> = match json_body(&body, "send a JSON object with `default_home` and/or `welcome_message`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let origin = Origin::from_headers(&headers);
    let now = store.now_ms();
    let result = store.with_conn(|c| -> rusqlite::Result<Result<Json, (StatusCode, String)>> {
        ensure(c)?;
        let mut changes = Map::new();
        for (k, v) in &input {
            let value = match v {
                Json::Null => None,
                Json::String(s) if s.trim().is_empty() => None,
                Json::String(s) => Some(s.trim().to_string()),
                _ => return Ok(Err((StatusCode::BAD_REQUEST, format!("{k} must be a string or null")))),
            };
            match k.as_str() {
                "default_home" => {
                    if let Some(h) = &value {
                        if let Some(why) = check_home(c, h)? {
                            return Ok(Err((StatusCode::BAD_REQUEST, why)));
                        }
                    }
                }
                "welcome_message" => {
                    if value.as_ref().is_some_and(|m| m.chars().count() > WELCOME_MAX) {
                        return Ok(Err((StatusCode::BAD_REQUEST, format!("welcome_message is at most {WELCOME_MAX} characters"))));
                    }
                }
                _ => return Ok(Err((StatusCode::BAD_REQUEST, format!("unknown setting '{k}'")))),
            }
            let before = audit::setting(c, k)?;
            if before != value {
                changes.insert(k.clone(), json!({ "from": before, "to": value }));
            }
        }
        let tx = c.unchecked_transaction()?;
        for (k, change) in &changes {
            audit::set_setting(&tx, k, change["to"].as_str())?;
        }
        let anything = audit::setting(&tx, "default_home")?.is_some() || audit::setting(&tx, "welcome_message")?.is_some();
        // A welcome message set again after it was cleared is a new welcome: members who join
        // from now on see it. Clearing everything starts over.
        let message_set_again = changes.get("welcome_message").is_some_and(|c| c["from"].is_null() && c["to"].is_string());
        if !anything {
            audit::set_setting(&tx, "welcome_since", None)?;
        } else if message_set_again || audit::setting(&tx, "welcome_since")?.is_none() {
            audit::set_setting(&tx, "welcome_since", Some(&crate::time::format_ts(now)))?;
        }
        if !changes.is_empty() {
            audit::log(&tx, &origin, now, "workspace.home_changed", Some(&user), None, Json::Object(changes))?;
        }
        tx.commit()?;
        Ok(Ok(home_json(c, &user)?))
    });
    match result {
        Ok(Ok(j)) => reply(StatusCode::OK, j),
        Ok(Err((s, m))) => error(s, m),
        Err(e) => internal(e),
    }
}

/// `POST /api/workspace/home/seen`: the caller has read the welcome; it does not show again.
async fn seen(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let now = crate::time::format_ts(store.now_ms());
    let result = store.with_conn(|c| -> rusqlite::Result<Json> {
        ensure(c)?;
        c.execute("INSERT INTO welcome_seen (user_id, seen_at) VALUES (?1, ?2) ON CONFLICT(user_id) DO NOTHING", params![user, now])?;
        home_json(c, &user)
    });
    match result {
        Ok(j) => reply(StatusCode::OK, j),
        Err(e) => internal(e),
    }
}
