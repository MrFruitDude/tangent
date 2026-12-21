//! Triage suggestions (AI-43 to AI-50): the model proposes a team, project, assignee and labels
//! for issues in triage, and flags likely duplicates and related issues, each with a reason.
//!
//! - `embed`: deterministic text embeddings for similarity (no model needed).
//! - `settings`: workspace switch and guidance, per-team overrides (opt out, "Include
//!   suggestions from", behaviour per property narrowed to values, guidance), inherited by
//!   sub-teams.
//! - `engine`: runs, the model call through the AI gateway, storing and applying suggestions,
//!   and the search-only hints.
//!
//! Not sync entities: suggestions and runs are read through the endpoints below, and applying
//! one is an ordinary write as the person (or as the Triage AI system user for auto-apply).
//!
//! - `GET/PUT /api/triage-ai/settings`: the workspace switch and guidance (PUT: admins).
//! - `GET/PUT /api/teams/{id}/triage-ai`: a team's overrides and what applies after inheritance
//!   (PUT: whoever may change the team's settings).
//! - `GET /api/issues/{id}/suggestions`: the latest run (status, its log so far, reasoning) and
//!   the suggestions waiting for a decision.
//! - `POST /api/issues/{id}/suggestions/run`: "Find suggestions" on any issue (AI-49).
//! - `POST /api/suggestions/{id}/accept`, `/decline`.
//! - `GET /api/triage-ai/hints?team_id=&text=`: quick, search-based hints for the composer and
//!   property menus (AI-50); no model, on whether or not suggestions are switched on.

pub mod embed;
pub mod engine;
pub mod semantic;
pub mod settings;

use crate::Store;
use crate::auth::{error, internal};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Json;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json_, json};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use tokio::sync::Notify;

type S = State<Arc<Store>>;

static KICK: LazyLock<Notify> = LazyLock::new(Notify::new);

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    embed::migrate(conn)?;
    settings::migrate(conn)?;
    engine::migrate(conn)
}

/// Queue runs for new triage arrivals, then process every queued run.
pub async fn tick(store: &Store) {
    let _ = engine::queue_arrivals(store);
    engine::run_pending(store).await;
}

/// Background work: after every write (new triage arrivals), on demand, and every minute.
pub fn spawn(store: Arc<Store>) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    tokio::spawn(async move {
        // Runs a restart cut short start again.
        let _ = store.with_conn(|c| c.execute("UPDATE triage_ai_runs SET status = 'queued' WHERE status = 'processing'", []));
        loop {
            tick(&store).await;
            tokio::select! {
                r = rx.recv() => {
                    if matches!(r, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        return;
                    }
                }
                _ = KICK.notified() => {}
                _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
            }
        }
    })
}

pub fn router(store: Arc<Store>) -> Router {
    Router::new()
        .route("/api/triage-ai/settings", get(get_workspace).put(put_workspace))
        .route("/api/triage-ai/similarity", get(get_similarity).put(put_similarity))
        .route("/api/triage-ai/hints", get(get_hints))
        .route("/api/teams/{id}/triage-ai", get(get_team).put(put_team))
        .route("/api/issues/{id}/suggestions", get(get_suggestions))
        .route("/api/issues/{id}/suggestions/run", post(run_now))
        .route("/api/suggestions/{id}/accept", post(accept))
        .route("/api/suggestions/{id}/decline", post(decline))
        .with_state(store)
}

fn body(bytes: &Bytes) -> Result<Json_, Response> {
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice::<Json_>(bytes).ok().filter(Json_::is_object).ok_or_else(|| error(StatusCode::BAD_REQUEST, "body must be a JSON object"))
}

/// A signed-in person who is not a guest.
fn member(store: &Store, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::auth::signed_in(store, headers)?;
    match store.with_conn(|c| crate::auth::role_of(c, &user)) {
        Ok(Some(r)) if r != "guest" => Ok(user),
        Ok(_) => Err(error(StatusCode::FORBIDDEN, "guests don't get triage suggestions")),
        Err(e) => Err(internal(e)),
    }
}

fn sees_team(c: &Connection, user: &str, team: &str) -> rusqlite::Result<bool> {
    let live: bool = c.query_row("SELECT COUNT(*) > 0 FROM teams WHERE id = ?1 AND deleted_at IS NULL", [team], |r| r.get(0))?;
    Ok(live && crate::access::Access::for_user(c, user)?.sees_team(team))
}

fn guidance_ok(g: &str) -> Result<(), Response> {
    if g.chars().count() > settings::GUIDANCE_LIMIT {
        return Err(error(StatusCode::BAD_REQUEST, format!("guidance is limited to {} characters", settings::GUIDANCE_LIMIT)));
    }
    Ok(())
}

// ---- workspace ---------------------------------------------------------------------------------

fn workspace_json(w: &settings::Workspace) -> Json_ {
    json!({"enabled": w.enabled, "enabled_ms": w.enabled_ms, "guidance": w.guidance, "properties": settings::PROPERTIES, "modes": settings::MODES})
}

async fn get_workspace(State(store): S, headers: HeaderMap) -> Response {
    if let Err(r) = member(&store, &headers) {
        return r;
    }
    match store.with_conn(settings::workspace) {
        Ok(w) => Json(workspace_json(&w)).into_response(),
        Err(e) => internal(e),
    }
}

/// `PUT /api/triage-ai/settings {enabled?, guidance?}`: admins only.
async fn put_workspace(State(store): S, headers: HeaderMap, bytes: Bytes) -> Response {
    let admin = match crate::auth::admin(&store, &headers) {
        Ok(a) => a,
        Err(r) if r.status() == StatusCode::FORBIDDEN => return error(StatusCode::FORBIDDEN, "only workspace admins can switch triage suggestions on or off"),
        Err(r) => return r,
    };
    let b = match body(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let enabled = match b.get("enabled") {
        None | Some(Json_::Null) => None,
        Some(v) => match v.as_bool() {
            Some(on) => Some(on),
            None => return error(StatusCode::BAD_REQUEST, "enabled must be true or false"),
        },
    };
    let guidance = b.get("guidance").and_then(Json_::as_str);
    if let Some(g) = guidance
        && let Err(r) = guidance_ok(g)
    {
        return r;
    }
    let now = store.now_ms();
    let origin = crate::audit::Origin::from_headers(&headers);
    let result = store.with_conn(|c| -> rusqlite::Result<settings::Workspace> {
        let before = settings::workspace(c)?;
        let w = settings::set_workspace(c, enabled, guidance, now)?;
        if w != before {
            crate::audit::log(c, &origin, now, "workspace.triage_ai_settings_changed", Some(&admin), None, json!({"enabled": w.enabled, "guidance_changed": w.guidance != before.guidance}))?;
        }
        Ok(w)
    });
    match result {
        Ok(w) => {
            KICK.notify_one();
            Json(workspace_json(&w)).into_response()
        }
        Err(e) => internal(e),
    }
}

// ---- similarity by meaning (AI-47) ---------------------------------------------------------------

/// `GET /api/triage-ai/similarity`: which comparison runs (`semantic` with an embeddings model,
/// or `wording`). Any member may read it; the key never leaves the server.
async fn get_similarity(State(store): S, headers: HeaderMap) -> Response {
    if let Err(r) = member(&store, &headers) {
        return r;
    }
    match store.with_conn(semantic::describe) {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

/// `PUT /api/triage-ai/similarity {provider_id, model, min_similarity?}` (admins): compare by
/// meaning with that connection's embeddings model; `provider_id: null` goes back to wording.
async fn put_similarity(State(store): S, headers: HeaderMap, bytes: Bytes) -> Response {
    let admin = match crate::auth::admin(&store, &headers) {
        Ok(a) => a,
        Err(r) if r.status() == StatusCode::FORBIDDEN => return error(StatusCode::FORBIDDEN, "only workspace admins can choose how similar issues are found"),
        Err(r) => return r,
    };
    let b = match body(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let now = store.now_ms();
    let origin = crate::audit::Origin::from_headers(&headers);
    let result = store.with_conn(|c| -> rusqlite::Result<Result<Json_, String>> {
        match semantic::save(c, &b) {
            Ok(choice) => {
                crate::audit::log(c, &origin, now, "workspace.triage_ai_similarity_changed", Some(&admin), None, json!({"semantic": choice.is_some(), "model": choice.as_ref().map(|c| c.model.clone())}))?;
                Ok(Ok(semantic::describe(c)?))
            }
            Err(e) => Ok(Err(e)),
        }
    });
    match result {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => error(StatusCode::BAD_REQUEST, e),
        Err(e) => internal(e),
    }
}

// ---- teams -------------------------------------------------------------------------------------

fn team_json(c: &Connection, user: &str, team: &str) -> rusqlite::Result<Json_> {
    let own = settings::team(c, team)?;
    let eff = settings::effective(c, team)?;
    let parent = crate::subteams::parent_of(c, team)?;
    Ok(json!({
        "team_id": team,
        "parent_team_id": parent,
        "may_edit": settings::may_manage_team(c, user, team)?,
        "own": {"enabled": own.enabled, "scope": own.scope, "guidance": own.guidance, "behaviours": own.behaviours},
        "effective": eff.json(c),
    }))
}

async fn get_team(State(store): S, headers: HeaderMap, Path(team): Path<String>) -> Response {
    let user = match member(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match store.with_conn(|c| -> rusqlite::Result<Option<Json_>> { if !sees_team(c, &user, &team)? { return Ok(None) } team_json(c, &user, &team).map(Some) }) {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "unknown team"),
        Err(e) => internal(e),
    }
}

/// `PUT /api/teams/{id}/triage-ai {enabled?, scope?, guidance?, behaviours?}`. `null` clears an
/// override (back to the parent's); in `behaviours`, `null` for a property does the same.
async fn put_team(State(store): S, headers: HeaderMap, Path(team): Path<String>, bytes: Bytes) -> Response {
    let user = match member(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b = match body(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let allowed = store.with_conn(|c| -> rusqlite::Result<(bool, bool)> { Ok((sees_team(c, &user, &team)?, settings::may_manage_team(c, &user, &team)?)) });
    match allowed {
        Ok((false, _)) => return error(StatusCode::NOT_FOUND, "unknown team"),
        Ok((true, false)) => return error(StatusCode::FORBIDDEN, "only people who may change this team's settings can change its suggestions"),
        Err(e) => return internal(e),
        _ => {}
    }
    let now = store.now_ms();
    let origin = crate::audit::Origin::from_headers(&headers);
    let result = store.with_conn(|c| -> rusqlite::Result<Result<Json_, Response>> {
        let mut own = settings::team(c, &team)?;
        let before = own.clone();
        if let Some(v) = b.get("enabled") {
            own.enabled = match v {
                Json_::Null => None,
                Json_::Bool(on) => Some(*on),
                _ => return Ok(Err(error(StatusCode::BAD_REQUEST, "enabled must be true, false or null"))),
            };
        }
        if let Some(v) = b.get("scope") {
            own.scope = match v {
                Json_::Null => None,
                Json_::String(s) if settings::SCOPES.contains(&s.as_str()) => Some(s.clone()),
                _ => return Ok(Err(error(StatusCode::BAD_REQUEST, "scope must be workspace, team or null"))),
            };
        }
        if let Some(v) = b.get("guidance") {
            let g = v.as_str().unwrap_or("").trim().to_string();
            if let Err(r) = guidance_ok(&g) {
                return Ok(Err(r));
            }
            own.guidance = g;
        }
        if let Some(map) = b.get("behaviours") {
            let Some(map) = map.as_object() else { return Ok(Err(error(StatusCode::BAD_REQUEST, "behaviours must map a property to {mode, values}"))) };
            for (prop, v) in map {
                if !settings::PROPERTIES.contains(&prop.as_str()) {
                    return Ok(Err(error(StatusCode::BAD_REQUEST, format!("unknown property {prop}; use {}", settings::PROPERTIES.join(", ")))));
                }
                if v.is_null() {
                    own.behaviours.remove(prop);
                    continue;
                }
                match settings::valid_behaviour(v) {
                    Ok(b) => {
                        own.behaviours.insert(prop.clone(), b);
                    }
                    Err(m) => return Ok(Err(error(StatusCode::BAD_REQUEST, m))),
                }
            }
        }
        if own != before {
            settings::save_team(c, &team, &own, now)?;
            crate::audit::log(c, &origin, now, "team.triage_ai_settings_changed", Some(&user), Some(("team", &team)), json!({"enabled": own.enabled, "scope": own.scope, "behaviours": own.behaviours, "guidance_changed": own.guidance != before.guidance}))?;
        }
        team_json(c, &user, &team).map(Ok)
    });
    match result {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(r)) => r,
        Err(e) => internal(e),
    }
}

// ---- suggestions -------------------------------------------------------------------------------

fn issue_seen(c: &Connection, user: &str, issue: &str) -> rusqlite::Result<bool> {
    let known: bool = c.query_row("SELECT COUNT(*) > 0 FROM issues WHERE id = ?1 AND trashed_at IS NULL", [issue], |r| r.get(0))?;
    Ok(known && crate::access::user_sees_issue(c, user, issue)?)
}

fn value_label(c: &Connection, kind: &str, id: &str) -> rusqlite::Result<Json_> {
    let row = match kind {
        "team" => c.query_row("SELECT json_object('name', name, 'key', key, 'color', color) FROM teams WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional()?,
        "project" => c.query_row("SELECT json_object('name', name, 'color', color, 'icon', icon) FROM projects WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional()?,
        "assignee" => c.query_row("SELECT json_object('name', name, 'color', color) FROM users WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional()?,
        "label" => c.query_row("SELECT json_object('name', name, 'color', color) FROM labels WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional()?,
        _ => c
            .query_row(
                "SELECT json_object('name', i.title, 'identifier', t.key || '-' || i.number, 'state_type', s.type, 'state', s.name, 'color', s.color)
                 FROM issues i JOIN teams t ON t.id = i.team_id LEFT JOIN workflow_states s ON s.id = i.state_id WHERE i.id = ?1",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()?,
    };
    Ok(row.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Json_::Null))
}

/// Whether `text` names an issue (`KEY-123`) that `viewer` can't see.
fn mentions_hidden_issue(c: &Connection, viewer: &str, text: &str) -> rusqlite::Result<bool> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let starts = bytes[i].is_ascii_uppercase() && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric());
        if !starts {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < bytes.len() && (bytes[j].is_ascii_uppercase() || bytes[j].is_ascii_digit()) {
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b'-' {
            let mut k = j + 1;
            while k < bytes.len() && bytes[k].is_ascii_digit() {
                k += 1;
            }
            if k > j + 1 && (k == bytes.len() || !bytes[k].is_ascii_alphanumeric()) {
                let (key, number) = (&text[i..j], &text[j + 1..k]);
                let found: Option<String> = c
                    .query_row("SELECT i.id FROM issues i JOIN teams t ON t.id = i.team_id WHERE t.key = ?1 AND i.number = ?2", params![key, number.parse::<i64>().unwrap_or(-1)], |r| r.get(0))
                    .optional()?;
                if let Some(id) = found
                    && !crate::access::user_sees_issue(c, viewer, &id)?
                {
                    return Ok(true);
                }
            }
            i = k.max(i + 1);
        } else {
            i = j.max(i + 1);
        }
    }
    Ok(false)
}

/// The issue's suggestions as `viewer` may read them. A run's log and reasoning name the similar
/// issues it compared (identifiers and titles), so:
/// - someone who reaches the issue only through a share (they can't see its team) gets the
///   suggestions they could act on, without the log, the reasoning or the reasons, and without
///   team and project suggestions (places a share never shows them);
/// - everyone else gets the log lines and reasoning that name no issue hidden from them.
pub fn suggestions_json(c: &Connection, viewer: &str, issue: &str) -> rusqlite::Result<Json_> {
    let access = crate::access::Access::for_user(c, viewer)?;
    let team: Option<String> = c.query_row("SELECT team_id FROM issues WHERE id = ?1", [issue], |r| r.get(0)).optional()?;
    let sees_team = team.as_deref().is_some_and(|t| access.sees_team(t));
    let run: Option<Json_> = c
        .query_row(
            "SELECT id, trigger, status, log, reasoning, error, model, created_ms, finished_ms FROM triage_ai_runs WHERE issue_id = ?1 ORDER BY created_ms DESC, rowid DESC LIMIT 1",
            [issue],
            |r| {
                let log: String = r.get(3)?;
                Ok(json!({
                    "id": r.get::<_, String>(0)?, "trigger": r.get::<_, String>(1)?, "status": r.get::<_, String>(2)?,
                    "log": serde_json::from_str::<Json_>(&log).unwrap_or(json!([])),
                    "reasoning": r.get::<_, Option<String>>(4)?, "error": r.get::<_, Option<String>>(5)?, "model": r.get::<_, Option<String>>(6)?,
                    "created_ms": r.get::<_, i64>(7)?, "finished_ms": r.get::<_, Option<i64>>(8)?,
                }))
            },
        )
        .optional()?;
    let run = match run {
        Some(mut r) if !sees_team => {
            r["log"] = json!([]);
            r["reasoning"] = Json_::Null;
            r["details_hidden"] = json!(true);
            Some(r)
        }
        Some(mut r) if !access.sees_all() => {
            let mut kept = vec![];
            for line in r["log"].as_array().cloned().unwrap_or_default() {
                if !mentions_hidden_issue(c, viewer, line.as_str().unwrap_or_default())? {
                    kept.push(line);
                }
            }
            r["log"] = Json_::Array(kept);
            if mentions_hidden_issue(c, viewer, r["reasoning"].as_str().unwrap_or_default())? {
                r["reasoning"] = Json_::Null;
            }
            Some(r)
        }
        other => other,
    };
    let rows: Vec<(String, String, String, String, Option<f64>, String, String, Option<String>)> = c
        .prepare(
            "SELECT id, kind, value_id, reason, score, mode, state, decided_by FROM triage_ai_suggestions
             WHERE issue_id = ?1 AND state IN ('pending', 'accepted', 'declined', 'auto_applied') AND run_id = (SELECT id FROM triage_ai_runs WHERE issue_id = ?1 AND status = 'done' ORDER BY created_ms DESC, rowid DESC LIMIT 1)
             ORDER BY CASE kind WHEN 'duplicate' THEN 0 WHEN 'related' THEN 1 WHEN 'team' THEN 2 WHEN 'project' THEN 3 WHEN 'assignee' THEN 4 ELSE 5 END, created_ms, id",
        )?
        .query_map([issue], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut list = vec![];
    for (id, kind, value, reason, score, mode, state, decided_by) in rows {
        // A related issue the viewer can't see stays hidden from them.
        if (kind == "duplicate" || kind == "related") && !access.sees_all() && !crate::access::user_sees_issue(c, viewer, &value)? {
            continue;
        }
        if !sees_team && (kind == "team" || kind == "project") {
            continue;
        }
        let reason = if !sees_team || (!access.sees_all() && mentions_hidden_issue(c, viewer, &reason)?) { String::new() } else { reason };
        list.push(json!({
            "id": id, "kind": kind, "value_id": value, "value": value_label(c, &kind, &value)?, "reason": reason,
            "score": score, "mode": mode, "state": state, "decided_by": decided_by,
        }));
    }
    let enabled = match team {
        Some(t) => settings::effective(c, &t)?.enabled,
        None => false,
    };
    let ws = settings::workspace(c)?;
    // Whether a run is on its way without anyone asking: the issue is in triage of a team with
    // suggestions on, arrived after they were switched on, and has had no run yet (the worker's
    // `engine::queue_arrivals`). Otherwise only "Find suggestions" starts one.
    let run_expected = enabled
        && run.is_none()
        && match ws.enabled_ms.filter(|_| ws.enabled) {
            Some(since) => c
                .query_row(
                    "SELECT COUNT(*) > 0 FROM issues i JOIN workflow_states s ON s.id = i.state_id AND s.type = 'triage' WHERE i.id = ?1 AND i.created_at >= ?2",
                    params![issue, crate::time::format_ts(since)],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?
                .unwrap_or(false),
            None => false,
        };
    Ok(json!({"issue_id": issue, "enabled": enabled, "workspace_enabled": ws.enabled, "run_expected": run_expected, "run": run, "suggestions": list}))
}

async fn get_suggestions(State(store): S, headers: HeaderMap, Path(issue): Path<String>) -> Response {
    let user = match member(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match store.with_conn(|c| -> rusqlite::Result<Option<Json_>> { if !issue_seen(c, &user, &issue)? { return Ok(None) } suggestions_json(c, &user, &issue).map(Some) }) {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "unknown issue"),
        Err(e) => internal(e),
    }
}

/// "Find suggestions" (AI-49): on any issue, in triage or not, of a team with suggestions on.
async fn run_now(State(store): S, headers: HeaderMap, Path(issue): Path<String>) -> Response {
    let user = match member(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let now = store.now_ms();
    let queued = store.with_conn(|c| -> rusqlite::Result<Result<String, Response>> {
        if !issue_seen(c, &user, &issue)? {
            return Ok(Err(error(StatusCode::NOT_FOUND, "unknown issue")));
        }
        let team: String = c.query_row("SELECT team_id FROM issues WHERE id = ?1", [&issue], |r| r.get(0))?;
        let eff = settings::effective(c, &team)?;
        if !eff.workspace_enabled {
            return Ok(Err(error(StatusCode::CONFLICT, "Triage suggestions are off. An admin can turn them on in Settings › AI.")));
        }
        if !eff.enabled {
            return Ok(Err(error(StatusCode::CONFLICT, "This team has turned triage suggestions off.")));
        }
        engine::queue(c, &issue, "manual", Some(&user), now).map(Ok)
    });
    let run = match queued {
        Ok(Ok(id)) => id,
        Ok(Err(r)) => return r,
        Err(e) => return internal(e),
    };
    // In the background: the answer comes back at once, and the run's log fills in meanwhile.
    let s = store.clone();
    let r = run.clone();
    tokio::spawn(async move { engine::run(&s, &r).await });
    match store.with_conn(|c| suggestions_json(c, &user, &issue)) {
        Ok(v) => (StatusCode::ACCEPTED, Json(v)).into_response(),
        Err(e) => internal(e),
    }
}

async fn decide(store: Arc<Store>, headers: HeaderMap, id: String, accept: bool) -> Response {
    let user = match member(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let row: Result<Option<(String, String)>, _> = store.with_conn(|c| c.query_row("SELECT issue_id, kind FROM triage_ai_suggestions WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?))).optional());
    let (issue, kind) = match row {
        Ok(Some(r)) => r,
        Ok(None) => return error(StatusCode::NOT_FOUND, "unknown suggestion"),
        Err(e) => return internal(e),
    };
    match store.with_conn(|c| issue_seen(c, &user, &issue)) {
        Ok(true) => {}
        Ok(false) => return error(StatusCode::NOT_FOUND, "unknown suggestion"),
        Err(e) => return internal(e),
    }
    // Claim the decision first, in one conditional update: of two people (or two clicks)
    // deciding at once, only one gets the pending suggestion, so it is applied once.
    let now = store.now_ms();
    let new_state = if accept { "accepted" } else { "declined" };
    let claimed = store.with_conn(|c| -> rusqlite::Result<Result<(), String>> {
        let n = c.execute("UPDATE triage_ai_suggestions SET state = ?2, decided_by = ?3, decided_ms = ?4 WHERE id = ?1 AND state = 'pending'", params![id, new_state, user, now])?;
        if n == 1 {
            return Ok(Ok(()));
        }
        let state: String = c.query_row("SELECT state FROM triage_ai_suggestions WHERE id = ?1", [&id], |r| r.get(0))?;
        Ok(Err(state))
    });
    match claimed {
        Ok(Ok(())) => {}
        Ok(Err(state)) if state == "superseded" => return error(StatusCode::CONFLICT, "this suggestion no longer applies"),
        Ok(Err(state)) => return error(StatusCode::CONFLICT, format!("this suggestion was already {}", state.replace('_', " "))),
        Err(e) => return internal(e),
    }
    if accept {
        if let Err(m) = engine::apply(&store, &user, &id) {
            // Not applied: it is still waiting for a decision.
            let _ = store.with_conn(|c| c.execute("UPDATE triage_ai_suggestions SET state = 'pending', decided_by = NULL, decided_ms = NULL WHERE id = ?1 AND state = 'accepted' AND decided_by = ?2 AND decided_ms = ?3", params![id, user, now]));
            return error(StatusCode::BAD_REQUEST, m);
        }
        // Marked a duplicate: nothing else suggested for it applies any more.
        if kind == "duplicate" {
            let _ = store.with_conn(|c| c.execute("UPDATE triage_ai_suggestions SET state = 'superseded' WHERE issue_id = ?1 AND state = 'pending' AND id != ?2", params![issue, id]));
        }
    }
    match store.with_conn(|c| suggestions_json(c, &user, &issue)) {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

async fn accept(State(store): S, headers: HeaderMap, Path(id): Path<String>) -> Response {
    decide(store, headers, id, true).await
}

async fn decline(State(store): S, headers: HeaderMap, Path(id): Path<String>) -> Response {
    decide(store, headers, id, false).await
}

// ---- quick hints (AI-50) -------------------------------------------------------------------------

/// `GET /api/triage-ai/hints?team_id=&text=&issue_id=`: what similar issues the person can see
/// were given, best first, per property. No model call, and not tied to the suggestions switch.
async fn get_hints(State(store): S, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let user = match member(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let text = q.get("text").map(|t| t.trim()).unwrap_or("");
    let team = q.get("team_id").cloned().unwrap_or_default();
    let skip = q.get("issue_id").cloned();
    if text.chars().count() > 20_000 {
        return error(StatusCode::BAD_REQUEST, "text is too long");
    }
    let result = store.with_conn(|c| -> rusqlite::Result<Result<Json_, Response>> {
        if !sees_team(c, &user, &team)? {
            return Ok(Err(error(StatusCode::BAD_REQUEST, "unknown team_id")));
        }
        if embed::tokens(text).is_empty() {
            return Ok(Ok(json!({"hints": [], "similar": []})));
        }
        let access = crate::access::Access::for_user(c, &user)?;
        let teams: std::collections::HashSet<String> =
            c.prepare("SELECT id FROM teams WHERE deleted_at IS NULL")?.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().filter(|t| access.sees_team(t)).collect();
        let vector = embed::embed(&embed::issue_text(text, None));
        let similar = engine::similar(c, skip.as_deref(), &vector, &teams, 10)?;
        let labels: Vec<(String, String)> = c
            .prepare("SELECT id, name FROM labels WHERE (team_id = ?1 OR team_id IS NULL) AND COALESCE(is_group, 0) = 0 AND archived_at IS NULL")?
            .query_map([&team], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let members: std::collections::HashSet<String> = c.prepare("SELECT user_id FROM team_members WHERE team_id = ?1")?.query_map([&team], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let label_ids: std::collections::HashSet<&String> = labels.iter().map(|(id, _)| id).collect();
        let mut out = vec![];
        for h in engine::hints(&similar, text, &labels) {
            // Only values that can be picked for an issue of this team.
            let ok = match h.property.as_str() {
                "assignee" => members.contains(&h.value),
                "label" => label_ids.contains(&h.value),
                _ => true,
            };
            if ok && h.weight >= 0.2 {
                out.push(json!({"property": h.property, "value_id": h.value, "value": value_label(c, &h.property, &h.value)?, "weight": (h.weight * 100.0).round() / 100.0, "count": h.count, "of": h.of}));
            }
        }
        let similar: Vec<Json_> = similar.iter().take(5).map(|s| json!({"issue_id": s.issue.id, "identifier": s.issue.identifier, "title": s.issue.title, "score": (s.score * 100.0).round() / 100.0})).collect();
        Ok(Ok(json!({"hints": out, "similar": similar})))
    });
    match result {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(r)) => r,
        Err(e) => internal(e),
    }
}
