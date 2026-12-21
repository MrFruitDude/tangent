//! The AI gateway: every model call in Tangent goes through here.
//!
//! - `providers`: connections an admin adds (OpenAI or any Responses-API endpoint, Anthropic or
//!   any Messages-compatible endpoint, Amazon Bedrock, open-weight models over OpenAI-compatible
//!   endpoints) and the HTTP calls to them. Keys are sealed and write-only.
//! - `catalog`: the models and prices, the workspace's coding model choice.
//! - `gateway`: sessions, routing, limit checks and usage recording around each call.
//! - `usage`: the usage table, explorer and CSV export.
//! - `limits`: spend limits, reset schedules and blocking.
//!
//! None of it is a sync entity: keys and usage stay on the server and clients read them through
//! the endpoints below (`/api/ai/...`). Admins run providers and models; usage, its CSV and the
//! spend limits are billing, which only owners hold (MEM-07). Limit changes are audited as
//! `billing.*` events, Tangent's subscription events (SEC-18).

pub mod catalog;
mod coding;
pub(crate) use coding::{CODER, automation_repositories, start_from_automation};
pub mod environments;
pub mod gateway;
pub mod limits;
pub mod providers;
pub mod usage;

use crate::Store;
use crate::auth::{error, internal};
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, body::Bytes};
use rusqlite::{Connection, params};
use serde_json::{Value as Json_, json};
use std::collections::HashMap;
use std::sync::Arc;

type S = State<Arc<Store>>;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    environments::migrate(conn)?;
    // Only the requester can replay the original handoff. Keep instructions off sync.
    conn.execute_batch("CREATE TABLE IF NOT EXISTS coding_restarts(
        session_id TEXT PRIMARY KEY REFERENCES agent_sessions(id) ON DELETE CASCADE,
        sealed TEXT NOT NULL);")?;
    providers::migrate(conn)?;
    catalog::migrate(conn)?;
    usage::migrate(conn)?;
    limits::migrate(conn)
}

pub fn router(store: Arc<Store>) -> Router {
    Router::new()
        .merge(environments::routes())
        .merge(coding::routes())
        .route("/api/ai/settings", get(get_settings).put(put_settings))
        .route("/api/ai/providers", post(create_provider))
        .route("/api/ai/providers/test", post(test_draft))
        .route("/api/ai/providers/{id}", axum::routing::patch(update_provider).delete(delete_provider))
        .route("/api/ai/providers/{id}/test", post(test_provider))
        .route("/api/ai/models", post(upsert_model))
        .route("/api/ai/models/delete", post(delete_model))
        .route("/api/ai/usage", get(get_usage))
        .route("/api/ai/usage/sessions", get(get_usage_sessions))
        .route("/api/ai/usage/export.csv", get(export_csv))
        .route("/api/ai/limits", get(get_limits).put(put_limits))
        .route("/api/ai/limits/overrides", put(put_overrides))
        .route("/api/ai/run", post(run))
        .route("/api/ai/sessions/{id}", get(get_session))
        .route("/api/ai/sessions/{id}/reply", post(reply))
        .route("/api/ai/sessions/{id}/run", post(manual_run))
        .with_state(store)
}

fn body_json(bytes: &Bytes) -> Result<Json_, Response> {
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(bytes).map_err(|e| error(StatusCode::BAD_REQUEST, format!("body must be JSON: {e}")))
}

fn admin(store: &Store, headers: &HeaderMap) -> Result<String, Response> {
    crate::auth::admin(store, headers).map_err(|r| {
        if r.status() == StatusCode::FORBIDDEN { error(StatusCode::FORBIDDEN, "only workspace admins can manage AI providers and models") } else { r }
    })
}

/// Usage, its export and spend limits: billing, for owners only.
fn billing(store: &Store, headers: &HeaderMap) -> Result<String, Response> {
    crate::members::owner(store, headers, "see AI usage and change spend limits (billing)")
}

// ---- settings and providers ---------------------------------------------------------------------

fn settings_json(store: &Store) -> Result<Json_, Response> {
    let (list, models, choice) = store
        .with_conn(|c| -> rusqlite::Result<_> { Ok((providers::list(c)?, catalog::all(c)?, catalog::coding_model(c))) })
        .map_err(internal)?;
    let server = providers::server_default();
    let families: Vec<Json_> = providers::FAMILIES
        .iter()
        .map(|f| {
            let conn_id = list.iter().find(|p| p["family"] == *f && p["enabled"] == true).and_then(|p| p["id"].as_str()).map(str::to_string);
            let server_here = server.as_ref().is_some_and(|(c, _)| providers::family(&c.kind) == *f);
            json!({
                "family": f,
                "source": if conn_id.is_some() { "connection" } else if server_here { "server" } else { "none" },
                "provider_id": conn_id,
            })
        })
        .collect();
    let resolved = match gateway::resolve(store, None) {
        Ok(r) => json!({"ok": true, "model": r.model.id, "label": r.model.label, "family": r.model.family, "source": r.config.source, "kind": r.config.kind}),
        Err(e) => json!({"ok": false, "message": e}),
    };
    Ok(json!({
        "providers": list,
        "models": models.iter().map(|m| m.json()).collect::<Vec<_>>(),
        "coding_model": choice,
        "resolved": resolved,
        "families": families,
        "server_default": server.map(|(c, m)| json!({"kind": c.kind, "kind_label": providers::kind_label(&c.kind), "family": providers::family(&c.kind), "model": m})),
        "kinds": providers::KINDS.iter().map(|k| json!({"kind": k, "label": providers::kind_label(k), "family": providers::family(k)})).collect::<Vec<_>>(),
    }))
}

async fn get_settings(State(store): S, headers: HeaderMap) -> Response {
    if let Err(r) = admin(&store, &headers) {
        return r;
    }
    match settings_json(&store) {
        Ok(v) => Json(v).into_response(),
        Err(r) => r,
    }
}

/// `PUT /api/ai/settings {coding_model: "auto" | <model id>}`: applies to new sessions.
async fn put_settings(State(store): S, headers: HeaderMap, bytes: Bytes) -> Response {
    if let Err(r) = admin(&store, &headers) {
        return r;
    }
    let body = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if let Some(choice) = body.get("coding_model").and_then(Json_::as_str) {
        if choice != "auto" {
            match store.with_conn(|c| catalog::get(c, choice)) {
                Ok(Some(m)) if m.enabled => {}
                Ok(Some(m)) => return error(StatusCode::BAD_REQUEST, format!("{} is switched off; enable it first", m.label)),
                Ok(None) => return error(StatusCode::BAD_REQUEST, format!("unknown model {choice}")),
                Err(e) => return internal(e),
            }
        }
        if let Err(e) = store.with_conn(|c| catalog::set_setting(c, "coding_model", choice)) {
            return internal(e);
        }
    }
    get_settings(State(store), headers).await
}

/// What a draft needs beyond its own fields: a base URL the server may call (`check_base`).
async fn check_draft(store: &Store, draft: &providers::Draft, existing: Option<&providers::Config>) -> Result<(), String> {
    let config = draft.config(existing)?;
    providers::check_base(store, &config).await.map(|_| ())
}

async fn create_provider(State(store): S, headers: HeaderMap, bytes: Bytes) -> Response {
    let actor = match admin(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let draft: providers::Draft = match body_json(&bytes).and_then(|b| serde_json::from_value(b).map_err(|e| error(StatusCode::BAD_REQUEST, e.to_string()))) {
        Ok(d) => d,
        Err(r) => return r,
    };
    if let Err(e) = check_draft(&store, &draft, None).await {
        return error(StatusCode::BAD_REQUEST, e);
    }
    match providers::create(&store, &actor, &draft) {
        Ok(id) => (StatusCode::CREATED, Json(json!({"id": id, "settings": settings_json(&store).unwrap_or_default()}))).into_response(),
        Err(e) => error(StatusCode::BAD_REQUEST, e),
    }
}

async fn update_provider(State(store): S, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    if let Err(r) = admin(&store, &headers) {
        return r;
    }
    let draft: providers::Draft = match body_json(&bytes).and_then(|b| serde_json::from_value(b).map_err(|e| error(StatusCode::BAD_REQUEST, e.to_string()))) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let existing = match providers::config(&store, &id) {
        Ok(Some(c)) => c,
        Ok(None) => return error(StatusCode::NOT_FOUND, "no such connection"),
        Err(e) => return internal(e),
    };
    if let Err(e) = check_draft(&store, &draft, Some(&existing)).await {
        return error(StatusCode::BAD_REQUEST, e);
    }
    match providers::update(&store, &id, &draft) {
        Ok(true) => Json(json!({"id": id, "settings": settings_json(&store).unwrap_or_default()})).into_response(),
        Ok(false) => error(StatusCode::NOT_FOUND, "no such connection"),
        Err(e) => error(StatusCode::BAD_REQUEST, e),
    }
}

async fn delete_provider(State(store): S, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if let Err(r) = admin(&store, &headers) {
        return r;
    }
    if providers::delete(&store, &id) { StatusCode::NO_CONTENT.into_response() } else { error(StatusCode::NOT_FOUND, "no such connection") }
}

async fn test_provider(State(store): S, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    let actor = match admin(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let body = body_json(&bytes).unwrap_or_default();
    let (config, default_model) = match providers::config(&store, &id) {
        Ok(Some(c)) => {
            let dm: Option<String> = store.with_conn(|c| c.query_row("SELECT default_model FROM ai_providers WHERE id = ?1", [&id], |r| r.get(0))).ok().flatten();
            (c, dm)
        }
        Ok(None) => return error(StatusCode::NOT_FOUND, "no such connection"),
        Err(e) => return internal(e),
    };
    let model = body["model"].as_str().map(str::to_string).or(default_model);
    let result = gateway::test_connection(&store, &actor, &config, model.as_deref()).await;
    providers::record_test(&store, &id, &result.as_ref().map(|_| ()).map_err(Clone::clone));
    match result {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::OK, Json(json!({"ok": false, "message": e}))).into_response(),
    }
}

/// Test settings before saving them: the same fields as a new connection, plus `model`.
async fn test_draft(State(store): S, headers: HeaderMap, bytes: Bytes) -> Response {
    let actor = match admin(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let body = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let draft: providers::Draft = match serde_json::from_value(body.clone()) {
        Ok(d) => d,
        Err(e) => return error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    // `provider_id` + `use_saved_key`: test the draft's settings with that connection's stored
    // key (the form never holds it). A key typed into the form still wins.
    let saved = if body["use_saved_key"] == true {
        let Some(id) = body["provider_id"].as_str() else { return error(StatusCode::BAD_REQUEST, "use_saved_key needs provider_id") };
        match providers::config(&store, id) {
            Ok(Some(c)) => Some(providers::Config { base_url: None, region: None, ..c }),
            Ok(None) => return error(StatusCode::NOT_FOUND, "no such connection"),
            Err(e) => return internal(e),
        }
    } else {
        None
    };
    let config = match draft.config(saved.as_ref()) {
        Ok(c) => c,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    if let Err(e) = providers::check_base(&store, &config).await {
        return error(StatusCode::BAD_REQUEST, e);
    }
    let model = body["model"].as_str().or(draft.default_model.as_deref()).map(str::to_string);
    match gateway::test_connection(&store, &actor, &config, model.as_deref()).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => Json(json!({"ok": false, "message": e})).into_response(),
    }
}

async fn upsert_model(State(store): S, headers: HeaderMap, bytes: Bytes) -> Response {
    if let Err(r) = admin(&store, &headers) {
        return r;
    }
    let body = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    // Switching off the chosen model sends the workspace back to Auto.
    let result = store.with_conn(|c| -> Result<catalog::Model, String> {
        let m = catalog::upsert(c, &body)?;
        if !m.enabled && catalog::coding_model(c) == m.id {
            catalog::set_setting(c, "coding_model", "auto").map_err(|e| e.to_string())?;
        }
        Ok(m)
    });
    match result {
        Ok(m) => Json(json!({"model": m.json(), "settings": settings_json(&store).unwrap_or_default()})).into_response(),
        Err(e) => error(StatusCode::BAD_REQUEST, e),
    }
}

async fn delete_model(State(store): S, headers: HeaderMap, bytes: Bytes) -> Response {
    if let Err(r) = admin(&store, &headers) {
        return r;
    }
    let id = body_json(&bytes).ok().and_then(|b| b["id"].as_str().map(str::to_string)).unwrap_or_default();
    match store.with_conn(|c| catalog::delete_custom(c, &id)) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => error(StatusCode::NOT_FOUND, "no such custom model (built-in models can only be switched off)"),
        Err(e) => internal(e),
    }
}

// ---- usage ---------------------------------------------------------------------------------------

fn filter(store: &Store, q: &HashMap<String, String>) -> Result<usage::Filter, Response> {
    let tz = store.with_conn(limits::load).reset.time_zone;
    usage::Filter::parse(q, &tz, store.now_ms()).map_err(|e| error(StatusCode::BAD_REQUEST, e))
}

async fn get_usage(State(store): S, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Err(r) = billing(&store, &headers) {
        return r;
    }
    let f = match filter(&store, &q) {
        Ok(f) => f,
        Err(r) => return r,
    };
    match store.with_conn(|c| usage::explore(c, &f)) {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

async fn get_usage_sessions(State(store): S, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Err(r) = billing(&store, &headers) {
        return r;
    }
    let f = match filter(&store, &q) {
        Ok(f) => f,
        Err(r) => return r,
    };
    match store.with_conn(|c| usage::sessions(c, &f)) {
        Ok(v) => Json(json!({"sessions": v})).into_response(),
        Err(e) => internal(e),
    }
}

async fn export_csv(State(store): S, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Err(r) = billing(&store, &headers) {
        return r;
    }
    let f = match filter(&store, &q) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let kind = q.get("kind").map(String::as_str).unwrap_or("grouped");
    if kind != "grouped" && kind != "sessions" {
        return error(StatusCode::BAD_REQUEST, "kind must be grouped or sessions");
    }
    match store.with_conn(|c| usage::csv(c, &f, kind)) {
        Ok(text) => {
            let name = format!("tangent-ai-usage-{kind}-{}-to-{}.csv", f.from, f.to);
            ([(header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))], text).into_response()
        }
        Err(e) => internal(e),
    }
}

// ---- limits --------------------------------------------------------------------------------------

fn limits_json(store: &Store) -> rusqlite::Result<Json_> {
    let now = store.now_ms();
    store.with_conn(|c| {
        let l = limits::load(c);
        let (start, end) = l.reset.period_at(now);
        let people: Vec<(String, String, Option<String>)> = c
            .prepare("SELECT id, name, email FROM users WHERE kind = 'person' AND active = 1 ORDER BY name COLLATE NOCASE")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut people_out = vec![];
        for (id, name, email) in people {
            let ov = limits::override_for(c, "person", &id)?;
            people_out.push(json!({
                "id": id, "name": name, "email": email, "override": ov.is_some(), "limit_micros": ov.flatten(),
                "effective_micros": limits::effective(c, &l, "person", &id)?, "spent_micros": limits::spent(c, start, "person", Some(&id))?,
            }));
        }
        // Automations known from their runs or from an override.
        let autos: Vec<(String, Option<String>)> = c
            .prepare(
                "SELECT id, (SELECT automation_name FROM ai_usage u WHERE u.automation_id = a.id AND automation_name IS NOT NULL ORDER BY created_ms DESC LIMIT 1)
                 FROM (SELECT DISTINCT automation_id AS id FROM ai_usage WHERE automation_id IS NOT NULL
                       UNION SELECT subject_id FROM ai_limit_overrides WHERE scope = 'automation') a ORDER BY 2, 1",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut autos_out = vec![];
        for (id, name) in autos {
            let ov = limits::override_for(c, "automation", &id)?;
            autos_out.push(json!({
                "id": id, "name": name.unwrap_or_else(|| id.clone()), "override": ov.is_some(), "limit_micros": ov.flatten(),
                "effective_micros": limits::effective(c, &l, "automation", &id)?, "spent_micros": limits::spent(c, start, "automation", Some(&id))?,
            }));
        }
        Ok(json!({
            "workspace_micros": l.workspace_micros, "person_default_micros": l.person_default_micros,
            "automation_default_micros": l.automation_default_micros, "reset": l.reset,
            "period": {"start": crate::time::format_ts(start), "end": crate::time::format_ts(end)},
            "workspace_spent_micros": limits::spent(c, start, "workspace", None)?,
            "people": people_out, "automations": autos_out,
        }))
    })
}

async fn get_limits(State(store): S, headers: HeaderMap) -> Response {
    if let Err(r) = billing(&store, &headers) {
        return r;
    }
    match limits_json(&store) {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

/// `PUT /api/ai/limits`: any of `workspace_micros`, `person_default_micros`,
/// `automation_default_micros` (null = no limit) and `reset` (partial).
async fn put_limits(State(store): S, headers: HeaderMap, bytes: Bytes) -> Response {
    let actor = match billing(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let body = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let before = store.with_conn(limits::load);
    let next = match limits::apply(before.clone(), &body) {
        Ok(l) => l,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    // What changed, as `{field: {from, to}}`; nothing changed records nothing (SEC-18).
    let mut changed = serde_json::Map::new();
    for (k, from, to) in [
        ("workspace_micros", json!(before.workspace_micros), json!(next.workspace_micros)),
        ("person_default_micros", json!(before.person_default_micros), json!(next.person_default_micros)),
        ("automation_default_micros", json!(before.automation_default_micros), json!(next.automation_default_micros)),
        ("reset", json!(before.reset), json!(next.reset)),
    ] {
        if from != to {
            changed.insert(k.to_string(), json!({"from": from, "to": to}));
        }
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = store.now_ms();
    if let Err(e) = store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        limits::save(&tx, &next)?;
        if !changed.is_empty() {
            crate::audit::log(&tx, &origin, now, "billing.limits_changed", Some(&actor), None, Json_::Object(changed))?;
        }
        tx.commit()
    }) {
        return internal(e);
    }
    get_limits(State(store), headers).await
}

/// `PUT /api/ai/limits/overrides {scope: person|automation, ids: [...], limit_micros: n|null,
/// clear: bool}`: set many overrides at once (`null` = no limit), or with `clear` return them to
/// the default.
async fn put_overrides(State(store): S, headers: HeaderMap, bytes: Bytes) -> Response {
    let actor = match billing(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let body = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let scope = match body["scope"].as_str() {
        Some(s @ ("person" | "automation")) => s.to_string(),
        _ => return error(StatusCode::BAD_REQUEST, "scope must be person or automation"),
    };
    let ids: Vec<String> = body["ids"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
    if ids.is_empty() || ids.len() > 1000 {
        return error(StatusCode::BAD_REQUEST, "ids must list 1 to 1000 people or automations");
    }
    let clear = body["clear"].as_bool().unwrap_or(false);
    let limit = match &body["limit_micros"] {
        Json_::Null => None,
        v => match v.as_i64().filter(|n| *n >= 0) {
            Some(n) => Some(n),
            None => return error(StatusCode::BAD_REQUEST, "limit_micros must be a whole number of micro-dollars or null"),
        },
    };
    if scope == "person" {
        let known: i64 = store
            .with_conn(|c| {
                let mut n = 0;
                for id in &ids {
                    n += c.query_row("SELECT COUNT(*) FROM users WHERE id = ?1 AND kind = 'person'", params![id], |r| r.get::<_, i64>(0))?;
                }
                Ok::<_, rusqlite::Error>(n)
            })
            .unwrap_or(0);
        if known != ids.len() as i64 {
            return error(StatusCode::BAD_REQUEST, "ids must be people in this workspace");
        }
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = store.now_ms();
    if let Err(e) = store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        let changed = limits::set_overrides(&tx, &scope, &ids, limit, clear)?;
        // Nothing changed records nothing, as for the limits themselves (SEC-18).
        if !changed.is_empty() {
            let data = json!({"scope": scope, "ids": changed, "count": changed.len(), "limit_micros": limit, "clear": clear});
            crate::audit::log(&tx, &origin, now, "billing.limit_overrides_changed", Some(&actor), None, data)?;
        }
        tx.commit()
    }) {
        return internal(e);
    }
    get_limits(State(store), headers).await
}

// ---- agent work ----------------------------------------------------------------------------------

/// An error as `viewer` (the caller) reads it.
fn run_error(e: gateway::RunError, viewer: &str) -> Response {
    match e {
        gateway::RunError::Invalid(m) => error(StatusCode::BAD_REQUEST, m),
        gateway::RunError::Unavailable(m) => error(StatusCode::SERVICE_UNAVAILABLE, m),
        gateway::RunError::NotFound => error(StatusCode::NOT_FOUND, "no such session"),
        gateway::RunError::Blocked { session_id, blocked } => {
            let mut b = blocked.json_for(Some(viewer));
            b["session_id"] = json!(session_id);
            (StatusCode::PAYMENT_REQUIRED, Json(json!({"error": b}))).into_response()
        }
        gateway::RunError::Provider { session_id, message } => {
            (StatusCode::BAD_GATEWAY, Json(json!({"error": {"code": "provider_error", "message": message, "session_id": session_id}}))).into_response()
        }
        gateway::RunError::Internal(m) => internal(m),
    }
}

/// Signed-in people other than guests may start agent work.
fn worker(store: &Store, headers: &HeaderMap) -> Result<(String, bool), Response> {
    let user = crate::auth::signed_in(store, headers)?;
    match store.with_conn(|c| crate::auth::role_of(c, &user)) {
        // Guests follow the workspace's "keep guests away from agents" toggle (agent/, MEM-16).
        Ok(Some(r)) if r == "guest" && store.with_conn(crate::agent::guests_blocked) => Err(error(StatusCode::FORBIDDEN, "guests cannot start agent work")),
        Ok(Some(r)) => Ok((user, crate::access::is_admin_role(&r))),
        Ok(None) => Err(error(StatusCode::FORBIDDEN, "only active people can start agent work")),
        Err(e) => Err(internal(e)),
    }
}

/// `POST /api/ai/run {feature, prompt, system?, team_id?, issue_id?, automation_id?,
/// automation_name?}`: start agent work through the gateway. Attributing work to an automation
/// is for admins (automations run in-process through `gateway::start`).
async fn run(State(store): S, headers: HeaderMap, bytes: Bytes) -> Response {
    let (user, is_admin) = match worker(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let s = |k: &str| b[k].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    if s("automation_id").is_some() && !is_admin {
        return error(StatusCode::FORBIDDEN, "only admins can attribute work to an automation");
    }
    // Only a team or issue the caller can see (an unknown one and a hidden one read the same).
    if let Some(team) = s("team_id") {
        let seen = store.with_conn(|c| -> rusqlite::Result<bool> {
            let known: bool = c.query_row("SELECT COUNT(*) > 0 FROM teams WHERE id = ?1 AND deleted_at IS NULL", [&team], |r| r.get(0))?;
            Ok(known && crate::access::Access::for_user(c, &user)?.sees_team(&team))
        });
        if !seen.unwrap_or(false) {
            return error(StatusCode::BAD_REQUEST, "unknown team_id");
        }
    }
    if let Some(issue) = s("issue_id") {
        let seen = store.with_conn(|c| -> rusqlite::Result<bool> {
            let known: bool = c.query_row("SELECT COUNT(*) > 0 FROM issues WHERE id = ?1", [&issue], |r| r.get(0))?;
            Ok(known && crate::access::user_sees_issue(c, &user, &issue)?)
        });
        if !seen.unwrap_or(false) {
            return error(StatusCode::BAD_REQUEST, "unknown issue_id");
        }
    }
    let viewer = user.clone();
    let r = gateway::Run {
        user_id: user,
        team_id: s("team_id"),
        issue_id: s("issue_id"),
        feature: s("feature").unwrap_or_else(|| "coding".into()),
        automation_id: s("automation_id"),
        automation_name: s("automation_name"),
        system: s("system"),
        prompt: b["prompt"].as_str().unwrap_or_default().to_string(),
        model: None,
        tools: vec![],
        // `low`, `medium` or `high` (AUTO-36); left out: the provider's default.
        reasoning: s("reasoning"),
    };
    match gateway::start(&store, r).await {
        Ok(o) => (StatusCode::CREATED, Json(o.json())).into_response(),
        Err(e) => run_error(e, &viewer),
    }
}

/// The session's owner or an admin. Returns the caller.
fn may_touch(store: &Store, headers: &HeaderMap, id: &str) -> Result<String, Response> {
    let (user, is_admin) = worker(store, headers)?;
    let owner: Option<String> = store.with_conn(|c| c.query_row("SELECT user_id FROM ai_sessions WHERE id = ?1", [id], |r| r.get(0))).ok();
    match owner {
        None => Err(error(StatusCode::NOT_FOUND, "no such session")),
        Some(o) if o == user || is_admin => Ok(user),
        Some(_) => Err(error(StatusCode::FORBIDDEN, "this session belongs to someone else")),
    }
}

async fn get_session(State(store): S, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let viewer = match may_touch(&store, &headers, &id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match gateway::session_detail(&store, &id, Some(&viewer)) {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "no such session"),
        Err(e) => internal(e),
    }
}

/// Reply to a session: continues it (also after it waited at a spend limit).
async fn reply(State(store): S, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    let viewer = match may_touch(&store, &headers, &id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let b = body_json(&bytes).unwrap_or_default();
    let Some(prompt) = b["prompt"].as_str().filter(|p| !p.trim().is_empty()) else {
        return error(StatusCode::BAD_REQUEST, "prompt is required");
    };
    match gateway::continue_session(&store, &id, Some(prompt)).await {
        Ok(o) => Json(o.json()).into_response(),
        Err(e) => run_error(e, &viewer),
    }
}

/// Run a session again by hand, without a new message.
async fn manual_run(State(store): S, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let viewer = match may_touch(&store, &headers, &id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match gateway::continue_session(&store, &id, None).await {
        Ok(o) => Json(o.json()).into_response(),
        Err(e) => run_error(e, &viewer),
    }
}
