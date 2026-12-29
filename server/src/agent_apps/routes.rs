//! HTTP for people: installed agents (AI-39), acting on a session (reply, choose, stop,
//! dismiss: API-28/31), and agent guidance with its history (AI-41).
//!
//! - `GET /api/agents`: installed agents with their reach (everyone signed in).
//! - `PUT /api/agents/{client_id}/teams {teams: null | [ids]}` (admins, and the person an agent
//!   belongs to): every team, or these.
//! - `PUT /api/agents/{client_id} {paused?, work_from?: "me" | "everyone"}` (the same people, but
//!   only its own person can open it to everyone): pause it, or say who may give it work.
//! - `DELETE /api/agents/{client_id}` (admins, and its person): uninstall.
//! - `POST /api/agent-sessions/{id}/prompt {body}`: reply in the session's thread.
//! - `POST /api/agent-sessions/{id}/select {value}`: answer the agent's option picker.
//! - `POST /api/agent-sessions/{id}/stop`: ask the agent to stop (a `stop` prompt).
//! - `POST /api/agent-sessions/{id}/dismiss`: dismiss the session (and the delegate when no
//!   other open session needs it).
//! - `GET /api/agent-guidance`, `PUT /api/agent-guidance/teams/{team} {body}`,
//!   `GET /api/agent-guidance/revisions?team=<id>` (no team: the workspace's).

use super::{AGENT_SESSIONS, MAX_GUIDANCE, prompt, record_revision, session, team_guidance};
use crate::Store;
use crate::store::{Mutation, record};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value as Json_, json};
use std::collections::HashMap;
use std::sync::Arc;

pub fn router(store: Arc<Store>) -> Router {
    Router::new()
        .route("/api/agent-work", get(super::board::list).post(super::board::publish))
        .route("/api/agent-work/{id}/proof", post(super::board::proof).layer(axum::extract::DefaultBodyLimit::max(store.max_upload())))
        .route("/api/agent-work-proof/{ticket}", post(super::board::redeem).layer(axum::extract::DefaultBodyLimit::max(store.max_upload())))
        .route("/api/agent-work/profiles/{team}", get(super::board::profiles).put(super::board::register))
        .route("/api/agent-work/team", get(super::board::team_work))
        .route("/api/agent-work/{id}", post(super::board::change))
        .route("/api/agent-work/{id}/rounds", get(super::board::get_rounds))
        .route("/api/agent-work/{id}/messages", get(super::board::get_messages).post(super::board::post_message))
        .route("/api/agent-work/{id}/presence", post(super::board::post_presence))
        .route("/api/agent-work/{id}/wait", post(super::board::post_wait))
        .route("/api/agents", get(list_agents))
        .route("/api/agents/{client}/teams", put(set_reach))
        .route("/api/agents/{client}", put(settings).delete(uninstall))
        .route("/api/agent-sessions/{id}/prompt", post(prompt_route))
        .route("/api/agent-sessions/{id}/select", post(select_route))
        .route("/api/agent-sessions/{id}/stop", post(stop_route))
        .route("/api/agent-sessions/{id}/dismiss", post(dismiss_route))
        .route("/api/agent-guidance", get(get_guidance))
        .route("/api/agent-guidance/teams/{team}", put(put_team_guidance))
        .route("/api/agent-guidance/revisions", get(revisions))
        .with_state(store)
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": { "message": message.into() } }))).into_response()
}

fn internal(e: impl std::fmt::Display) -> Response {
    error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

fn body_json(bytes: &Bytes) -> Result<Json_, Response> {
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(bytes).map_err(|e| error(StatusCode::BAD_REQUEST, format!("body must be JSON: {e}")))
}

fn is_admin(store: &Store, user: &str) -> bool {
    store.with_conn(|c| crate::auth::role_of(c, user)).ok().flatten().is_some_and(|r| crate::access::is_admin_role(&r))
}

// ---- installed agents ---------------------------------------------------------------------

fn agents_json(store: &Store, viewer: &str) -> rusqlite::Result<Json_> {
    store.with_conn(|c| {
        let access = crate::access::Access::for_user(c, viewer)?;
        let rows: Vec<(String, String, Option<String>, Option<String>, Option<String>, Option<String>, String, Option<String>, Option<String>, String)> = c
            .prepare(
                "SELECT a.client_id, a.actor_user_id, a.description, a.developer, a.icon_url, a.webhook_url, i.scopes, i.team_reach, i.installer_id, i.created_at \
                 FROM app_installs i JOIN oauth_apps a ON a.client_id = i.client_id ORDER BY i.created_at",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut out = vec![];
        for (client, user, description, developer, icon, webhook, scopes, reach, installer, created) in rows {
            let Some(a) = super::connected_agent(c, &user)? else { continue };
            let yours = a.owner.as_deref() == Some(viewer);
            let name: String = c.query_row("SELECT name FROM users WHERE id = ?1", [&user], |r| r.get(0))?;
            let installer_name: Option<String> = installer.as_deref().and_then(|i| c.query_row("SELECT name FROM users WHERE id = ?1", [i], |r| r.get(0)).optional().ok().flatten());
            // Teams the viewer can't see are counted, not named.
            let picked: Option<Vec<String>> = reach.and_then(|r| serde_json::from_str(&r).ok());
            let visible: Option<Vec<String>> = picked.as_ref().map(|t| t.iter().filter(|x| access.sees_team(x)).cloned().collect());
            let hidden = picked.as_ref().map(|t| t.len()).unwrap_or(0) - visible.as_ref().map(|t| t.len()).unwrap_or(0);
            let sessions: i64 = c.query_row("SELECT COUNT(*) FROM agent_sessions WHERE app_user_id = ?1 AND dismissed_at IS NULL AND status IN ('pending','active','awaitingInput','stopping')", [&user], |r| r.get(0))?;
            let delegated: i64 = c.query_row("SELECT COUNT(*) FROM issues WHERE delegate_id = ?1 AND trashed_at IS NULL AND archived_at IS NULL", [&user], |r| r.get(0))?;
            out.push(json!({
                "client_id": client,
                "user_id": a.user_id,
                "name": name,
                "description": description,
                "developer": developer,
                "icon_url": icon,
                "has_webhook": webhook.is_some_and(|w| !w.is_empty()),
                "scopes": scopes.split_whitespace().collect::<Vec<_>>(),
                "mentionable": scopes.split_whitespace().any(|s| s == "app:mentionable"),
                "assignable": scopes.split_whitespace().any(|s| s == "app:assignable"),
                "teams": visible,
                "hidden_teams": hidden,
                "installed_by": installer_name,
                "installed_at": created,
                // Connected by a person through the sign-in page, not installed for the workspace.
                "personal": a.owner.is_some(),
                "yours": yours,
                "can_manage": yours || access.admin,
                "work_from": if a.private { "owner" } else { "everyone" },
                "paused": a.paused,
                // Its person has left or became a guest, so it can do nothing.
                "suspended": a.owner.is_some() && !super::active_owner(c, a.owner.as_deref())?,
                "open_sessions": sessions,
                "delegated_issues": delegated,
            }));
        }
        Ok(json!({ "agents": out, "can_manage": access.admin }))
    })
}

async fn list_agents(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match agents_json(&store, &user) {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

/// Validate a reach: `null` (every team) or team ids the admin can see.
pub fn parse_reach(store: &Store, admin: &str, v: &Json_) -> Result<Option<Vec<String>>, String> {
    match v {
        Json_::Null => Ok(None),
        Json_::Array(list) => {
            let access = store.with_conn(|c| crate::access::Access::for_user(c, admin)).map_err(|e| e.to_string())?;
            let mut out: Vec<String> = vec![];
            for t in list {
                let t = t.as_str().ok_or("teams must be team ids")?;
                let id = store.with_conn(|c| crate::lookup::team(c, t)).map_err(|_| format!("no team matches {t}"))?;
                let id = id["id"].as_str().unwrap_or_default().to_string();
                if !access.sees_team(&id) {
                    return Err("pick only teams you can see".into());
                }
                if !out.contains(&id) {
                    out.push(id);
                }
            }
            if out.is_empty() {
                return Err("pick at least one team, or every team".into());
            }
            Ok(Some(out))
        }
        _ => Err("teams must be null (every team) or a list of team ids".into()),
    }
}

/// Store an install's reach and refresh the agent's user row. Sessions on issues outside the
/// new reach end (`after_reach_change`).
pub fn store_reach(store: &Store, client: &str, reach: Option<&[String]>) -> anyhow::Result<()> {
    let value = reach.map(|r| serde_json::to_string(r).unwrap_or_default());
    store.write_internal("", |tx, ctx| {
        let before = crate::compat::webhook_streams::app_access(tx, client)?;
        tx.execute("UPDATE app_installs SET team_reach = ?1, updated_at = ?2 WHERE client_id = ?3", params![value, ctx.ts, client])?;
        // A person picks private teams for their own agent in the same list as the others. An app
        // for the workspace keeps the private teams an admin gave it when installing it.
        let dynamic: bool = tx.query_row("SELECT dynamic FROM oauth_apps WHERE client_id = ?1", [client], |r| r.get(0)).optional()?.unwrap_or(false);
        if dynamic {
            let mut private = vec![];
            for team in reach.into_iter().flatten() {
                if crate::access::team_is_private(tx, team)? {
                    private.push(team);
                }
            }
            tx.execute("UPDATE app_installs SET team_ids = ?1 WHERE client_id = ?2", params![json!(private).to_string(), client])?;
        }
        super::sync_user_tx(tx, ctx, client)?;
        crate::compat::webhook_streams::app_teams_changed(tx, client, before)?;
        super::after_reach_change(tx, ctx, client)
    })?;
    Ok(())
}

/// Whether `user` may change or remove this agent: an admin, or the person it belongs to.
fn may_manage(store: &Store, user: &str, client: &str) -> bool {
    let yours = |c: &rusqlite::Connection| {
        c.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_installs i JOIN oauth_apps a ON a.client_id = i.client_id WHERE i.client_id = ?1 AND a.dynamic = 1 AND i.installer_id = ?2)",
            [client, user],
            |r| r.get::<_, bool>(0),
        )
        .and_then(|mine| Ok(mine && super::active_owner(c, Some(user))?))
    };
    is_admin(store, user) || store.with_conn(yours).unwrap_or(false)
}

/// Change who may give an agent work, or pause it. `work_from` and `paused` stay as they are when
/// left out.
pub(super) fn change_agent(store: &Store, user: &str, client: &str, paused: Option<bool>, private: Option<bool>, origin: &crate::audit::Origin) -> Result<(), (StatusCode, String)> {
    let fail = |e: anyhow::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    if !may_manage(store, user, client) {
        return Err((StatusCode::FORBIDDEN, "only the person who connected this agent and workspace admins can change it".into()));
    }
    let actor: Option<String> = store
        .with_conn(|c| c.query_row("SELECT actor_user_id FROM app_installs WHERE client_id = ?1", [client], |r| r.get(0)).optional())
        .map_err(|e| fail(e.into()))?;
    let Some(a) = actor.and_then(|id| store.with_conn(|c| super::connected_agent(c, &id)).ok().flatten()) else {
        return Err((StatusCode::NOT_FOUND, "that agent is not installed".into()));
    };
    if private.is_some() && a.owner.is_none() {
        return Err((StatusCode::BAD_REQUEST, "this agent was installed for the whole workspace; limit its teams instead".into()));
    }
    // Everyone's tasks would run on that person's computer, with their model account.
    if private == Some(false) && a.private && a.owner.as_deref() != Some(user) {
        return Err((StatusCode::FORBIDDEN, "only the person who connected this agent can open it to everyone".into()));
    }
    let (paused, private) = (paused.filter(|p| *p != a.paused), private.filter(|p| *p != a.private));
    store
        .write_internal("", |tx, ctx| {
            if let Some(p) = paused {
                tx.execute("UPDATE app_installs SET paused = ?1, updated_at = ?2 WHERE client_id = ?3", params![p, ctx.ts, client])?;
            }
            if let Some(p) = private {
                tx.execute("UPDATE app_installs SET work_from = ?1, updated_at = ?2 WHERE client_id = ?3", params![p.then_some("owner"), ctx.ts, client])?;
            }
            super::sync_user_tx(tx, ctx, client)
        })
        .map_err(fail)?;
    if paused.is_some() || private.is_some() {
        let now = store.now_ms();
        let _ = store.with_conn(|c| crate::audit::log(c, origin, now, "agent.changed", Some(user), None, json!({ "client_id": client, "paused": paused, "only_owner": private })));
        super::board::availability_changed(store, &a.user_id, user, paused == Some(false)).map_err(|e| fail(e.into()))?;
    }
    Ok(())
}

async fn settings(State(store): State<Arc<Store>>, headers: HeaderMap, Path(client): Path<String>, bytes: Bytes) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let private = match &body["work_from"] {
        Json_::Null => None,
        Json_::String(s) if s == "me" || s == "owner" => Some(true),
        Json_::String(s) if s == "everyone" => Some(false),
        _ => return error(StatusCode::BAD_REQUEST, "work_from is me or everyone"),
    };
    let paused = match &body["paused"] {
        Json_::Null => None,
        Json_::Bool(p) => Some(*p),
        _ => return error(StatusCode::BAD_REQUEST, "paused is true or false"),
    };
    if let Err((status, message)) = change_agent(&store, &user, &client, paused, private, &crate::audit::Origin::from_headers(&headers)) {
        return error(status, message);
    }
    match agents_json(&store, &user) {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

async fn set_reach(State(store): State<Arc<Store>>, headers: HeaderMap, Path(client): Path<String>, bytes: Bytes) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !may_manage(&store, &user, &client) {
        return error(StatusCode::FORBIDDEN, "only workspace admins and the person who connected an agent can change which teams it works in");
    }
    let body = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let installed: bool = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM app_installs WHERE client_id = ?1", [&client], |r| r.get::<_, i64>(0))).map(|n| n > 0).unwrap_or(false);
    if !installed {
        return error(StatusCode::NOT_FOUND, "that agent is not installed");
    }
    let reach = match parse_reach(&store, &user, body.get("teams").unwrap_or(&Json_::Null)) {
        Ok(r) => r,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    if let Err(e) = store_reach(&store, &client, reach.as_deref()) {
        return internal(e);
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = store.now_ms();
    let _ = store.with_conn(|c| crate::audit::log(c, &origin, now, "agent.reach_changed", Some(&user), None, json!({ "client_id": client, "teams": reach })));
    match agents_json(&store, &user) {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

async fn uninstall(State(store): State<Arc<Store>>, headers: HeaderMap, Path(client): Path<String>) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !may_manage(&store, &user, &client) {
        return error(StatusCode::FORBIDDEN, "only workspace admins and the person who connected an agent can uninstall it");
    }
    let Some(app) = crate::compat::apps::app(&store, &client) else { return error(StatusCode::NOT_FOUND, "no such app") };
    if let Err(e) = crate::compat::apps::uninstall_app(&store, &app, &user) {
        return internal(e);
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = store.now_ms();
    let _ = store.with_conn(|c| crate::audit::log(c, &origin, now, "oauth.app_uninstalled", Some(&user), None, json!({ "client_id": client })));
    match agents_json(&store, &user) {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

// ---- acting on a session --------------------------------------------------------------------

/// The session, if `user` can see it.
fn visible_session(store: &Store, user: &str, id: &str) -> Result<Json_, Response> {
    let row = store.with_conn(|c| session(c, id)).map_err(internal)?.ok_or_else(|| error(StatusCode::NOT_FOUND, "no such session"))?;
    let sees = store.with_conn(|c| crate::access::Access::for_user(c, user).and_then(|a| a.sees_row(c, AGENT_SESSIONS.name, &row))).unwrap_or(false);
    if !sees {
        return Err(error(StatusCode::NOT_FOUND, "no such session"));
    }
    Ok(row)
}

fn person(store: &Store, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::auth::signed_in(store, headers)?;
    if !store.with_conn(|c| super::is_person(c, &user)).unwrap_or(false) {
        return Err(error(StatusCode::FORBIDDEN, "only people can talk to agents here"));
    }
    Ok(user)
}

fn session_reply(store: &Store, row: &Json_) -> Response {
    let id = row["id"].as_str().unwrap_or_default();
    match store.with_conn(|c| session(c, id)) {
        Ok(Some(s)) => Json(json!({ "session": s })).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "no such session"),
        Err(e) => internal(e),
    }
}

/// Reply in the session's thread as `user`: a comment (which prompts the agent through the
/// write hook), or for a session without a thread yet, a comment that becomes its thread.
fn reply(store: &Store, user: &str, row: &Json_, body: &str) -> Result<(), Response> {
    let sid = row["id"].as_str().unwrap_or_default().to_string();
    let issue = row["issue_id"].as_str().ok_or_else(|| error(StatusCode::BAD_REQUEST, "this session has no issue to reply on"))?.to_string();
    let comment = uuid::Uuid::new_v4().to_string();
    let mut data = Map::new();
    data.insert("issue_id".into(), json!(issue));
    data.insert("body".into(), json!(body));
    let root = row["comment_id"].as_str().map(str::to_string);
    if let Some(r) = &root {
        data.insert("parent_id".into(), json!(r));
    }
    store
        .mutate(user, Some("agent-session"), &[Mutation { mutation_id: None, entity: "comments".into(), id: comment.clone(), kind: "create".into(), data }])
        .map_err(|e| error(StatusCode::BAD_REQUEST, e.message))?;
    if root.is_none() {
        store
            .write_internal(user, |tx, ctx| {
                tx.execute("UPDATE agent_sessions SET comment_id = ?2, updated_at = ?3 WHERE id = ?1", params![sid, comment, ctx.ts])?;
                record(tx, ctx, &AGENT_SESSIONS, &sid, None)?;
                prompt(tx, ctx, &sid, body, Some(&comment), None).map(|_| ())
            })
            .map_err(internal)?;
    }
    Ok(())
}

async fn prompt_route(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    let user = match person(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let row = match visible_session(&store, &user, &id) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let body = body_json(&bytes).ok().and_then(|b| b["body"].as_str().map(str::trim).map(str::to_string)).unwrap_or_default();
    if body.is_empty() {
        return error(StatusCode::BAD_REQUEST, "body is required");
    }
    if row["app_user_id"] == crate::ai::CODER {
        // A coding redirect is session input, not a new public comment or a fresh delegation.
        if row["creator_id"] != user {
            return error(StatusCode::FORBIDDEN, "Only the person who started this coding session can steer it.");
        }
        if body.len() > 8000 {
            return error(StatusCode::BAD_REQUEST, "Shorten the instructions.");
        }
        match store.write_internal(&user, |tx,ctx| prompt(tx, ctx, &id, &body, None, None)) {
            Ok(Some(_)) => return session_reply(&store, &row),
            Ok(None) => return error(StatusCode::CONFLICT, "This coding session is no longer accepting changes."),
            Err(e) => return internal(e),
        }
    }
    if let Err(r) = reply(&store, &user, &row, &body) {
        return r;
    }
    session_reply(&store, &row)
}

/// The options of the session's latest elicitation, if it is an open `select`.
fn open_options(store: &Store, sid: &str) -> Option<Vec<Json_>> {
    let (kind, signal, meta): (String, Option<String>, Option<String>) = store
        .with_conn(|c| {
            c.query_row(
                "SELECT type, signal, signal_metadata FROM agent_activities WHERE session_id = ?1 AND ephemeral = 0 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                [sid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
        })
        .ok()
        .flatten()?;
    if kind != "elicitation" || signal.as_deref() != Some("select") {
        return None;
    }
    let meta: Json_ = serde_json::from_str(&meta?).ok()?;
    meta["options"].as_array().cloned()
}

async fn select_route(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    let user = match person(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let row = match visible_session(&store, &user, &id) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let value = body_json(&bytes).ok().and_then(|b| b["value"].as_str().map(str::to_string)).unwrap_or_default();
    let Some(options) = open_options(&store, &id) else { return error(StatusCode::CONFLICT, "the agent is not waiting for a choice") };
    if !options.iter().any(|o| o["value"].as_str() == Some(value.as_str())) {
        return error(StatusCode::BAD_REQUEST, "pick one of the agent's options");
    }
    if let Err(r) = reply(&store, &user, &row, &value) {
        return r;
    }
    session_reply(&store, &row)
}

async fn stop_route(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match person(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let row = match visible_session(&store, &user, &id) {
        Ok(r) => r,
        Err(r) => return r,
    };
    if matches!(row["status"].as_str(), Some("complete" | "error" | "stale")) || row["dismissed_at"].is_string() {
        return error(StatusCode::CONFLICT, "the agent is not working on this session");
    }
    match store.write_internal(&user, |tx, ctx| prompt(tx, ctx, &id, "Stop", None, Some("stop"))) {
        Ok(None) if row["app_user_id"] == crate::ai::CODER => return error(StatusCode::CONFLICT, "This coding session can no longer be stopped."),
        Err(e) => return internal(e),
        _ => {}
    }
    session_reply(&store, &row)
}

async fn dismiss_route(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match person(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let row = match visible_session(&store, &user, &id) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let app_user = row["app_user_id"].as_str().unwrap_or_default().to_string();
    let issue = row["issue_id"].as_str().map(str::to_string);
    let r = store.write_internal(&user, |tx, ctx| {
        tx.execute("UPDATE agent_sessions SET dismissed_at = ?2, dismissed_by = ?3, updated_at = ?2 WHERE id = ?1 AND dismissed_at IS NULL", params![id, ctx.ts, ctx.actor_id])?;
        record(tx, ctx, &AGENT_SESSIONS, &id, None)?;
        Ok(())
    });
    if let Err(e) = r {
        return internal(e);
    }
    // Dismissing removes the delegate when no other open session of that agent needs it.
    if let Some(issue) = issue {
        let others: i64 = store
            .with_conn(|c| c.query_row("SELECT COUNT(*) FROM agent_sessions WHERE app_user_id = ?1 AND issue_id = ?2 AND dismissed_at IS NULL", [&app_user, &issue], |r| r.get(0)))
            .unwrap_or(0);
        let delegated: bool = store.with_conn(|c| c.query_row("SELECT delegate_id = ?2 FROM issues WHERE id = ?1", [&issue, &app_user], |r| r.get::<_, Option<bool>>(0))).ok().flatten().unwrap_or(false);
        if others == 0 && delegated {
            let mut data = Map::new();
            data.insert("delegate_id".into(), Json_::Null);
            let _ = store.mutate(&user, Some("agent-session"), &[Mutation { mutation_id: None, entity: "issues".into(), id: issue, kind: "update".into(), data }]);
        }
    }
    session_reply(&store, &row)
}

// ---- guidance ---------------------------------------------------------------------------------

fn may_edit_team(store: &Store, user: &str, team: &str) -> bool {
    store
        .with_conn(|c| -> rusqlite::Result<bool> {
            if crate::auth::role_of(c, user)?.is_some_and(|r| crate::access::is_admin_role(&r)) {
                return Ok(true);
            }
            if crate::teams::owned_teams(c, user)?.contains(team) {
                return Ok(true);
            }
            Ok(crate::members::allowed(c, "edit_agent_guidance", user)? && crate::access::is_team_member(c, team, user)?)
        })
        .unwrap_or(false)
}

async fn get_guidance(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let r = store.with_conn(|c| -> rusqlite::Result<Json_> {
        let access = crate::access::Access::for_user(c, &user)?;
        let teams: Vec<(String, String, Option<String>, i64)> = c
            .prepare("SELECT g.team_id, g.body, g.updated_by, g.updated_ms FROM agent_team_guidance g ORDER BY g.team_id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let ws_rev: Option<(Option<String>, i64)> = c.query_row("SELECT author_id, created_ms FROM agent_guidance_revisions WHERE team_id IS NULL ORDER BY created_ms DESC, rowid DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let name = |id: Option<&str>| id.and_then(|i| c.query_row("SELECT name FROM users WHERE id = ?1", [i], |r| r.get::<_, String>(0)).optional().ok().flatten());
        Ok(json!({
            "workspace": {
                "body": crate::agent::workspace_guidance(c),
                "updated_by": name(ws_rev.as_ref().and_then(|r| r.0.as_deref())),
                "updated_at": ws_rev.map(|r| crate::time::format_ts(r.1)),
                "can_edit": crate::members::allowed(c, "edit_agent_guidance", &user)?,
            },
            "teams": teams.iter().filter(|t| access.sees_team(&t.0)).map(|(t, body, by, ms)| json!({
                "team_id": t, "body": body, "updated_by": name(by.as_deref()), "updated_at": crate::time::format_ts(*ms),
            })).collect::<Vec<_>>(),
        }))
    });
    match r {
        Ok(mut v) => {
            // Which teams I may edit, for the editor.
            let editable: Vec<String> = store
                .with_conn(|c| crate::access::Access::for_user(c, &user).map(|a| a.teams.iter().cloned().collect::<Vec<_>>()))
                .unwrap_or_default()
                .into_iter()
                .filter(|t| may_edit_team(&store, &user, t))
                .collect();
            v["editable_teams"] = json!(editable);
            Json(v).into_response()
        }
        Err(e) => internal(e),
    }
}

async fn put_team_guidance(State(store): State<Arc<Store>>, headers: HeaderMap, Path(team): Path<String>, bytes: Bytes) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(row) = store.with_conn(|c| crate::lookup::team(c, &team)) else { return error(StatusCode::NOT_FOUND, "no such team") };
    let team = row["id"].as_str().unwrap_or_default().to_string();
    let sees = store.with_conn(|c| crate::access::Access::for_user(c, &user)).map(|a| a.sees_team(&team)).unwrap_or(false);
    if !sees {
        return error(StatusCode::NOT_FOUND, "no such team");
    }
    if !may_edit_team(&store, &user, &team) {
        return error(StatusCode::FORBIDDEN, "You don't have permission to change this team's agent guidance.");
    }
    let body = match body_json(&bytes).and_then(|b| b["body"].as_str().map(|s| s.trim().to_string()).ok_or_else(|| error(StatusCode::BAD_REQUEST, "body is required (empty to clear)"))) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if body.chars().count() > MAX_GUIDANCE {
        return error(StatusCode::BAD_REQUEST, format!("guidance is limited to {MAX_GUIDANCE} characters"));
    }
    let now = store.now_ms();
    let origin = crate::audit::Origin::from_headers(&headers);
    let r = store.with_conn(|c| -> rusqlite::Result<()> {
        if body.is_empty() {
            c.execute("DELETE FROM agent_team_guidance WHERE team_id = ?1", [&team])?;
        } else {
            c.execute(
                "INSERT INTO agent_team_guidance (team_id, body, updated_by, updated_ms) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(team_id) DO UPDATE SET body = excluded.body, updated_by = excluded.updated_by, updated_ms = excluded.updated_ms",
                params![team, body, user, now],
            )?;
        }
        record_revision(c, Some(&team), &body, &user, now)?;
        crate::audit::log(c, &origin, now, "team.agent_guidance_changed", Some(&user), Some(("team", &team)), json!({ "length": body.chars().count() }))
    });
    match r {
        Ok(()) => Json(json!({ "team_id": team, "body": store.with_conn(|c| team_guidance(c, &team)) })).into_response(),
        Err(e) => internal(e),
    }
}

async fn revisions(State(store): State<Arc<Store>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let team = q.get("team").filter(|t| !t.is_empty()).cloned();
    if let Some(t) = &team {
        let sees = store.with_conn(|c| crate::access::Access::for_user(c, &user)).map(|a| a.sees_team(t)).unwrap_or(false);
        if !sees {
            return error(StatusCode::NOT_FOUND, "no such team");
        }
    }
    let r = store.with_conn(|c| -> rusqlite::Result<Vec<Json_>> {
        let (sql, arg) = match &team {
            Some(t) => ("SELECT r.id, r.body, r.author_id, u.name, r.created_ms FROM agent_guidance_revisions r LEFT JOIN users u ON u.id = r.author_id WHERE r.team_id = ?1 ORDER BY r.created_ms DESC, r.rowid DESC LIMIT 100", t.clone()),
            None => ("SELECT r.id, r.body, r.author_id, u.name, r.created_ms FROM agent_guidance_revisions r LEFT JOIN users u ON u.id = r.author_id WHERE r.team_id IS NULL AND ?1 = ?1 ORDER BY r.created_ms DESC, r.rowid DESC LIMIT 100", String::new()),
        };
        c.prepare(sql)?
            .query_map([arg], |r| {
                Ok(json!({ "id": r.get::<_, String>(0)?, "body": r.get::<_, String>(1)?, "author_id": r.get::<_, Option<String>>(2)?, "author": r.get::<_, Option<String>>(3)?, "created_at": crate::time::format_ts(r.get::<_, i64>(4)?) }))
            })?
            .collect()
    });
    match r {
        Ok(list) => Json(json!({ "revisions": list })).into_response(),
        Err(e) => internal(e),
    }
}

// ---- the install page's team reach ----------------------------------------------------------

/// For an agent install (`app:mentionable` / `app:assignable`): which teams it may work in.
/// Every team by default, or the ones ticked.
pub fn reach_choices(store: &Store, user: &str, client: &str, scopes: &[String]) -> String {
    if !scopes.iter().any(|s| super::AGENT_SCOPES.contains(&s.as_str())) {
        return String::new();
    }
    let Ok(access) = store.access_for(user) else { return String::new() };
    let teams: Vec<(String, String, String)> = store
        .with_conn(|c| c.prepare("SELECT id, key, name FROM teams WHERE deleted_at IS NULL ORDER BY name")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<Vec<_>>>())
        .unwrap_or_default();
    let current: Option<Vec<String>> = store
        .with_conn(|c| c.query_row("SELECT team_reach FROM app_installs WHERE client_id = ?1", [client], |r| r.get::<_, Option<String>>(0)).optional())
        .ok()
        .flatten()
        .flatten()
        .and_then(|t| serde_json::from_str(&t).ok());
    let esc = crate::compat::oauth::escape;
    let boxes: String = teams
        .iter()
        .filter(|(id, ..)| access.sees_team(id))
        .map(|(id, key, name)| {
            let on = current.as_ref().is_some_and(|c| c.contains(id));
            format!(r#"<label class="check"><input type="checkbox" name="reach" value="{}"{}> {} <span>{}</span></label>"#, esc(id), if on { " checked" } else { "" }, esc(name), esc(key))
        })
        .collect();
    let all = current.is_none();
    format!(
        r#"<fieldset><legend>Teams this agent can work in</legend><label class="check"><input type="radio" name="reach_mode" value="all"{}> Every team</label><label class="check"><input type="radio" name="reach_mode" value="some"{}> Only these teams:</label>{boxes}</fieldset>"#,
        if all { " checked" } else { "" },
        if all { "" } else { " checked" }
    )
}

/// Apply the reach the install page sent (`reach_mode`, `reach`), for agent installs.
pub fn apply_reach_form(store: &Store, admin: &str, client: &str, scopes: &[String], body: &[u8]) -> Result<(), String> {
    if !scopes.iter().any(|s| super::AGENT_SCOPES.contains(&s.as_str())) {
        return Ok(());
    }
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(body).unwrap_or_default();
    let mode = pairs.iter().find(|(k, _)| k == "reach_mode").map(|(_, v)| v.as_str()).unwrap_or("all");
    let reach = if mode == "some" {
        let picked: Vec<Json_> = pairs.iter().filter(|(k, _)| k == "reach").map(|(_, v)| json!(v)).collect();
        parse_reach(store, admin, &Json_::Array(picked))?
    } else {
        None
    };
    store_reach(store, client, reach.as_deref()).map_err(|e| e.to_string())
}
