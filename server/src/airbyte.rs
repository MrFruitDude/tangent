//! Airbyte export (INT-80): the switch in Settings › Integrations › Airbyte that issues the key
//! Tangent's open-source Airbyte source (`integrations/airbyte/`) reads the workspace with.
//!
//! - Only a workspace owner enables it, signed in as themselves: an API key makes no keys.
//!   Enabling mints one read-only API key labelled "Airbyte" for that owner (`compat::keys`,
//!   scope `read`): it reads every table the source syncs, with that owner's access, through the
//!   GraphQL API. The key is shown once; Tangent keeps only its hash.
//! - Enabling again regenerates the key (the old one stops working). Disabling revokes it.
//! - The source is a declarative Airbyte manifest over `/graphql`; Airbyte Open Source runs it
//!   on its own schedule (full refresh). See
//!   `integrations/airbyte/README.md`.
//!
//! ```text
//! GET    /api/integrations/airbyte   {enabled, key: {id, createdAt, userName}?, graphqlUrl}
//! POST   /api/integrations/airbyte   enable (or regenerate): 201 {apiKey, ...state}
//! DELETE /api/integrations/airbyte   disable: the key is revoked
//! ```

use crate::compat::CompatState;
use axum::Json as AxumJson;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value as Json, json};

const SETTINGS_KEY: &str = "airbyte_key_id";
pub const LABEL: &str = "Airbyte";

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, AxumJson(json!({ "error": { "message": message.into() } }))).into_response()
}

fn owner(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    // Turning it on makes a key and turning it off revokes one.
    let user = crate::auth::in_person(&st.store, headers)?;
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &user)).ok().flatten();
    if role.as_deref() == Some("owner") { Ok(user) } else { Err(error(StatusCode::FORBIDDEN, "only a workspace owner can turn on the Airbyte export")) }
}

/// The current key's row, when the export is on and its key still exists.
fn key_row(c: &Connection) -> Option<Json> {
    let id = crate::audit::setting(c, SETTINGS_KEY).ok().flatten()?;
    c.query_row(
        "SELECT k.id, k.created_at, k.user_id, u.name FROM api_keys k JOIN users u ON u.id = k.user_id WHERE k.id = ?1",
        [&id],
        |r| Ok(json!({"id": r.get::<_, String>(0)?, "createdAt": r.get::<_, String>(1)?, "userId": r.get::<_, String>(2)?, "userName": r.get::<_, String>(3)?})),
    )
    .optional()
    .ok()
    .flatten()
}

fn summary(st: &CompatState) -> Json {
    let key = st.store.with_conn(key_row);
    json!({ "enabled": key.is_some(), "key": key, "graphqlUrl": format!("{}/graphql", st.config.public_url) })
}

fn revoke(c: &Connection) -> rusqlite::Result<bool> {
    let Some(id) = crate::audit::setting(c, SETTINGS_KEY)? else { return Ok(false) };
    let hash: Option<String> = c.query_row("SELECT token_hash FROM api_keys WHERE id = ?1", [&id], |r| r.get(0)).optional()?;
    if let Some(h) = hash {
        c.execute("DELETE FROM tokens WHERE token_hash = ?1", [h])?;
    }
    crate::audit::set_setting(c, SETTINGS_KEY, None)?;
    Ok(true)
}

pub async fn get_state(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let Some(user) = crate::api::bearer_user(&st.store, &headers) else { return error(StatusCode::UNAUTHORIZED, "send a Tangent token") };
    let ok = st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", &user)).unwrap_or(false);
    if !ok {
        return error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace");
    }
    AxumJson(summary(&st)).into_response()
}

pub async fn enable(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match owner(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let regenerated = st.store.with_conn(revoke).unwrap_or(false);
    let limits = crate::compat::keys::Limits { scopes: Some(vec!["read".into()]), teams: None };
    let (secret, row) = match crate::compat::keys::create(&st.store, &user, LABEL, &limits) {
        Ok(k) => k,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| -> rusqlite::Result<()> {
        crate::audit::set_setting(c, SETTINGS_KEY, row["id"].as_str())?;
        crate::audit::log(c, &origin, now, "integration.airbyte_enabled", Some(&user), None, json!({ "regenerated": regenerated }))
    });
    let mut out = summary(&st);
    out["apiKey"] = json!(secret);
    out["regenerated"] = json!(regenerated);
    (StatusCode::CREATED, AxumJson(out)).into_response()
}

pub async fn disable(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match owner(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| -> rusqlite::Result<()> {
        if revoke(c)? {
            crate::audit::log(c, &origin, now, "integration.airbyte_disabled", Some(&user), None, json!({}))?;
        }
        Ok(())
    });
    StatusCode::NO_CONTENT.into_response()
}
