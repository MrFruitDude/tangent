//! Insights (INS-04, INS-08): the status history the client's Insights panel needs and its
//! replica does not hold. Counts, estimates, cycle time, lead time and age come from the issue
//! rows every client already has; burn-up charts (work by status over time) and time in triage
//! need each issue's status over time, which only the op log knows.
//!
//! `POST /api/insights/state-history` with `{"issue_ids": [...]}` (at most 5000) returns
//! `{"issues": {"<id>": [{"at", "state_id"}, ...]}}`: for each issue the viewer may see, its
//! status when created and every later change, oldest first. Issues the viewer may not see
//! (a private team they are not in, `access.rs`) or that do not exist are left out. Per-person
//! access ops (a move into a private team) are not versions of the issue and are skipped, as
//! in `history.rs`.

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Map, Value as Json_, json};
use std::sync::Arc;

/// The most issues one request may ask about; the client sends larger views in chunks.
pub const MAX_ISSUES: usize = 5000;

pub fn router(store: Arc<crate::Store>) -> Router {
    Router::new().route("/api/insights/state-history", post(state_history_route)).with_state(store)
}

#[derive(Deserialize)]
struct Request {
    #[serde(default)]
    issue_ids: Vec<String>,
}

async fn state_history_route(State(store): State<Arc<crate::Store>>, headers: HeaderMap, Json(req): Json<Request>) -> Response {
    let viewer = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if req.issue_ids.len() > MAX_ISSUES {
        return crate::auth::error(StatusCode::BAD_REQUEST, format!("ask for at most {MAX_ISSUES} issues at a time"));
    }
    match store.with_conn(|c| state_history(c, &viewer, &req.issue_ids)) {
        Ok(map) => crate::auth::reply(StatusCode::OK, json!({ "issues": map })),
        Err(e) => crate::auth::internal(e),
    }
}

/// Each visible issue's status changes, oldest first: the status it was created with, then one
/// entry whenever `state_id` changed.
pub fn state_history(conn: &Connection, viewer: &str, ids: &[String]) -> rusqlite::Result<Map<String, Json_>> {
    let access = crate::access::Access::for_user(conn, viewer)?;
    let mut stmt = conn.prepare_cached(
        "SELECT created_at, data FROM ops WHERE entity = 'issues' AND entity_id = ?1 \
         AND (audience IS NULL OR audience = ?2) AND client_id IS NOT 'access' ORDER BY seq",
    )?;
    let mut out = Map::new();
    for id in ids {
        if out.contains_key(id) {
            continue;
        }
        let Some(row) = crate::store::read_row(conn, &crate::schema::ISSUES, id)? else { continue };
        if !access.sees_row(conn, "issues", &row)? {
            continue;
        }
        let rows = stmt.query_map(params![id, viewer], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
        let mut steps: Vec<Json_> = vec![];
        let mut last: Option<String> = None;
        for r in rows {
            let (at, data) = r?;
            let Some(data) = data.and_then(|d| serde_json::from_str::<Json_>(&d).ok()) else { break };
            let Some(state) = data.get("state_id").and_then(Json_::as_str) else { continue };
            if last.as_deref() == Some(state) {
                continue;
            }
            steps.push(json!({ "at": at, "state_id": state }));
            last = Some(state.to_string());
        }
        out.insert(id.clone(), Json_::Array(steps));
    }
    Ok(out)
}
