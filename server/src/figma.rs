//! Connecting Figma (INT-70): Settings › Integrations › Figma. The connection is what the
//! server uses to take snapshots of Figma links (`embeds.rs`); it is one per workspace, kept
//! sealed in `integration_connections` (provider `figma`), where the person who
//! connected Figma is whose access previews use.
//!
//! - **Figma OAuth** when the operator registered a Figma app (`TANGENT_FIGMA_CLIENT_ID`,
//!   `TANGENT_FIGMA_CLIENT_SECRET`; redirect URL `<public>/api/integrations/figma/callback`,
//!   scopes `file_content:read current_user:read`). `POST …/connect` gives the Figma page to
//!   open; the callback trades the code at `POST /v1/oauth/token` (Basic auth), reads who it is
//!   (`GET /v1/me`) and saves the tokens. Access tokens are refreshed with
//!   `POST /v1/oauth/refresh` before they expire ([`access_token`]).
//! - **A personal access token** otherwise (or by choice): `PUT …/token` checks it with
//!   `GET /v1/me` (`X-Figma-Token`) before saving.
//! - `GET /api/integrations/figma` (members, not guests): whether OAuth is set up, the connected
//!   account (handle and email, never the token), its status, and whether I may change it
//!   (`manage_integrations`). `DELETE` disconnects.

use crate::Store;
use crate::compat::CompatState;
use axum::Json as AxumJson;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post, put};
use base64::Engine;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::time::Duration;

pub const PROVIDER: &str = "figma";
pub const SCOPES: &str = "file_content:read current_user:read";
const STATE_TTL_MS: i64 = 10 * 60 * 1000;
const DEFAULT_API: &str = "https://api.figma.com";

/// The operator's Figma OAuth app, and Figma's addresses (overridable for a test double).
#[derive(Clone, Debug)]
pub struct FigmaConfig {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    /// Figma's authorize page.
    pub auth_url: String,
    /// Figma's REST API base (also where tokens are traded), without a trailing slash.
    pub api_url: String,
}

impl Default for FigmaConfig {
    fn default() -> Self {
        FigmaConfig { client_id: None, client_secret: None, auth_url: "https://www.figma.com/oauth".into(), api_url: DEFAULT_API.into() }
    }
}

impl FigmaConfig {
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let mut c = FigmaConfig { client_id: var("TANGENT_FIGMA_CLIENT_ID"), client_secret: var("TANGENT_FIGMA_CLIENT_SECRET"), ..Default::default() };
        if let Some(v) = var("TANGENT_FIGMA_AUTH_URL") {
            c.auth_url = v;
        }
        if let Some(v) = var("TANGENT_FIGMA_API_URL") {
            c.api_url = v.trim_end_matches('/').to_string();
        }
        c
    }

    /// Figma OAuth is available (an app is registered).
    pub fn configured(&self) -> bool {
        self.client_id.is_some() && self.client_secret.is_some()
    }

    fn basic(&self) -> String {
        let pair = format!("{}:{}", self.client_id.clone().unwrap_or_default(), self.client_secret.clone().unwrap_or_default());
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(pair))
    }
}

pub fn redirect_uri(config: &crate::compat::Config) -> String {
    format!("{}/api/integrations/figma/callback", config.public_url)
}

/// The workspace's Figma connection id, if any.
pub fn connection_id(store: &Store) -> Option<String> {
    store
        .with_conn(|c| c.query_row("SELECT id FROM integration_connections WHERE provider = ?1 AND user_id IS NULL AND status != 'disconnected' ORDER BY created_at LIMIT 1", [PROVIDER], |r| r.get(0)).optional())
        .ok()
        .flatten()
}

// ---- calls to Figma --------------------------------------------------------------------------

enum Auth<'a> {
    Token(&'a str),
    Bearer(&'a str),
    Basic(String),
}

/// One guarded, pinned call. `Err` carries a sentence for people, never Figma's text.
async fn call(store: &Store, method: reqwest::Method, url: &str, auth: Auth<'_>, form: Option<&[(&str, &str)]>) -> Result<Json, (Option<u16>, String)> {
    let (host, addr) = crate::outbound::guard(store, url).await.map_err(|e| (None, format!("Figma can't be called at that address: {e}")))?;
    let http = crate::outbound::pinned_client(&host, addr, Duration::from_secs(20));
    let res = crate::outbound::send(store, None, &[Duration::from_millis(300)], || {
        let mut b = http.request(method.clone(), url).header("accept", "application/json");
        b = match &auth {
            Auth::Token(t) => b.header("x-figma-token", *t),
            Auth::Bearer(t) => b.bearer_auth(t),
            Auth::Basic(v) => b.header("authorization", v.as_str()),
        };
        if let Some(f) = form {
            b = b.header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(f).unwrap_or_default());
        }
        b
    })
    .await
    .map_err(|e| {
        let why = match e.status {
            Some(400 | 401 | 403) => "Figma did not accept the token".to_string(),
            Some(429) => "Figma is limiting requests right now; try again in a minute".to_string(),
            Some(s) => format!("Figma answered HTTP {s}"),
            None => "Figma could not be reached".to_string(),
        };
        (e.status, why)
    })?;
    let bytes = res.bytes().await.map_err(|_| (None, "Figma's answer could not be read".to_string()))?;
    serde_json::from_slice(&bytes).map_err(|_| (None, "Figma's answer was not the JSON Tangent expects".to_string()))
}

/// Who a token belongs to: `(handle, email)` from `GET /v1/me`.
async fn me(store: &Store, api: &str, auth: Auth<'_>) -> Result<(String, Option<String>), String> {
    let v = call(store, reqwest::Method::GET, &format!("{api}/v1/me"), auth, None).await.map_err(|e| e.1)?;
    let handle = v["handle"].as_str().filter(|h| !h.is_empty()).ok_or("Figma did not say who the token belongs to")?.to_string();
    Ok((handle, v["email"].as_str().map(str::to_string)))
}

fn save(store: &Store, user: &str, account: &str, creds: &Json) -> anyhow::Result<String> {
    // One Figma connection per workspace: connecting again replaces it.
    if let Some(old) = connection_id(store) {
        crate::connections::delete(store, &old)?;
    }
    crate::connections::save(store, &crate::connections::NewConnection { provider: PROVIDER, user_id: None, account: Some(account), credentials: creds, created_by: user })
}

/// A usable access token for an OAuth connection: the saved one while it lasts, else a fresh one
/// from the refresh token (saved back). Personal tokens are returned as they are.
pub async fn access_token(store: &Store, config: &FigmaConfig, id: &str, creds: &Json) -> Result<String, String> {
    let token = creds["token"].as_str().unwrap_or_default().to_string();
    if creds["kind"] != "oauth" {
        return Ok(token);
    }
    let now = store.now_ms();
    if creds["expires_at_ms"].as_i64().is_none_or(|t| t > now + 60_000) {
        return Ok(token);
    }
    let refresh = creds["refresh_token"].as_str().ok_or("Figma gave no refresh token: connect Figma again")?;
    let api = creds["api_base"].as_str().unwrap_or(&config.api_url).trim_end_matches('/').to_string();
    let out = call(store, reqwest::Method::POST, &format!("{api}/v1/oauth/refresh"), Auth::Basic(config.basic()), Some(&[("refresh_token", refresh)])).await.map_err(|e| e.1)?;
    let fresh = out["access_token"].as_str().ok_or("Figma sent no access token")?.to_string();
    let mut next = creds.clone();
    next["token"] = json!(fresh);
    next["expires_at_ms"] = json!(now + out["expires_in"].as_i64().unwrap_or(90 * 86_400) * 1000);
    let (account, by): (Option<String>, String) = store
        .with_conn(|c| c.query_row("SELECT account, created_by FROM integration_connections WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))))
        .map_err(|e| e.to_string())?;
    crate::connections::save(store, &crate::connections::NewConnection { provider: PROVIDER, user_id: None, account: account.as_deref(), credentials: &next, created_by: &by }).map_err(|e| e.to_string())?;
    Ok(fresh)
}

// ---- HTTP ------------------------------------------------------------------------------------

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, AxumJson(json!({ "error": { "message": message.into() } }))).into_response()
}

/// The signed-in member (not a guest) and whether they may manage integrations.
fn member(st: &CompatState, headers: &HeaderMap) -> Result<(String, bool), Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &user)).ok().flatten();
    match role.as_deref() {
        None | Some("guest") => Err(error(StatusCode::FORBIDDEN, "guests can't see the workspace's Figma settings")),
        Some(_) => {
            let manages = st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", &user)).unwrap_or(false);
            Ok((user, manages))
        }
    }
}

fn manager(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    match member(st, headers)? {
        (u, true) => Ok(u),
        _ => Err(error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace")),
    }
}

pub fn summary(st: &CompatState, editable: bool) -> Json {
    let id = connection_id(&st.store);
    let row = id.as_deref().and_then(|id| st.store.with_conn(|c| crate::connections::public_row(c, id)).ok().flatten());
    let creds = id.as_deref().and_then(|id| crate::connections::credentials(&st.store, id).ok().flatten());
    let connection = row.map(|r| {
        let c = creds.clone().unwrap_or(Json::Null);
        let by = r["created_by"].as_str().and_then(|u| st.store.with_conn(|c| c.query_row("SELECT name FROM users WHERE id = ?1", [u], |r| r.get::<_, String>(0)).optional()).ok().flatten());
        json!({
            "account": r["account"], "email": c["email"], "kind": c["kind"].as_str().unwrap_or("personal"),
            "status": r["status"], "last_error": r["last_error"], "connected_at": r["created_at"], "connected_by": by,
        })
    });
    json!({
        "oauth_available": st.config.figma.configured(),
        "redirect_uri": redirect_uri(&st.config),
        "scopes": SCOPES,
        "connection": connection,
        "editable": editable,
    })
}

pub async fn get_state(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    match member(&st, &headers) {
        Ok((_, editable)) => AxumJson(summary(&st, editable)).into_response(),
        Err(r) => r,
    }
}

fn audit(st: &CompatState, headers: &HeaderMap, user: &str, event: &str, detail: Json) {
    let origin = crate::audit::Origin::from_headers(headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, event, Some(user), None, detail));
}

/// Where tokens and `/v1/me` go: kept in the credentials when it isn't Figma's own API, so
/// snapshots (`embeds.rs`) use the same place.
fn api_base(config: &FigmaConfig, creds: &mut Json) {
    if config.api_url != DEFAULT_API {
        creds["api_base"] = json!(config.api_url);
    }
}

/// `PUT /api/integrations/figma/token` `{token}`: connect with a personal access token.
pub async fn put_token(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input: Json = serde_json::from_slice(&body).unwrap_or(Json::Null);
    let Some(token) = input["token"].as_str().map(str::trim).filter(|t| !t.is_empty() && t.len() <= 500) else {
        return error(StatusCode::BAD_REQUEST, "paste a Figma personal access token");
    };
    let (handle, email) = match me(&st.store, &st.config.figma.api_url, Auth::Token(token)).await {
        Ok(m) => m,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    let mut creds = json!({ "token": token, "kind": "personal", "email": email, "handle": handle });
    api_base(&st.config.figma, &mut creds);
    if let Err(e) = save(&st.store, &user, &handle, &creds) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    audit(&st, &headers, &user, "integration.figma_connected", json!({ "account": handle, "kind": "personal" }));
    AxumJson(summary(&st, true)).into_response()
}

/// `POST /api/integrations/figma/connect`: the Figma page to open (state kept ten minutes).
pub async fn connect(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let f = &st.config.figma;
    if !f.configured() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Figma sign-in isn't set up on this server: paste a personal access token instead, or the operator sets TANGENT_FIGMA_CLIENT_ID and TANGENT_FIGMA_CLIENT_SECRET");
    }
    let state = uuid::Uuid::new_v4().simple().to_string();
    let now = st.store.now_ms();
    let saved = st.store.with_conn(|c| {
        c.execute("DELETE FROM chat_oauth_states WHERE created_at_ms < ?1", [now - STATE_TTL_MS])?;
        c.execute("INSERT INTO chat_oauth_states (state, provider, user_id, personal, created_at_ms) VALUES (?1, ?2, ?3, 0, ?4)", params![state, PROVIDER, user, now])
    });
    if let Err(e) = saved {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let q = [
        ("client_id", f.client_id.clone().unwrap_or_default()),
        ("redirect_uri", redirect_uri(&st.config)),
        ("scope", SCOPES.into()),
        ("state", state),
        ("response_type", "code".into()),
    ];
    AxumJson(json!({ "url": format!("{}?{}", f.auth_url, serde_urlencoded::to_string(q).unwrap_or_default()) })).into_response()
}

fn page(title: &str, text: &str) -> Response {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    Html(crate::open_in_app::page(title, &format!("<p>{}</p><p class=\"note\">You can close this window and go back to Tangent.</p>", esc(text)))).into_response()
}

#[derive(serde::Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// `GET /api/integrations/figma/callback`: trade Figma's code for tokens and save the connection.
pub async fn callback(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<Callback>) -> Response {
    let fail = "Figma was not connected";
    let now = st.store.now_ms();
    let Some(state) = q.state.as_deref() else { return page(fail, "The link is missing its state. Start again from Tangent's settings.") };
    let row: Option<(String, i64)> = st
        .store
        .with_conn(|c| c.query_row("SELECT user_id, created_at_ms FROM chat_oauth_states WHERE state = ?1 AND provider = ?2", params![state, PROVIDER], |r| Ok((r.get(0)?, r.get(1)?))).optional())
        .ok()
        .flatten();
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM chat_oauth_states WHERE state = ?1", [state]));
    let Some((user, _)) = row.filter(|r| now - r.1 <= STATE_TTL_MS) else {
        return page(fail, "This link has expired or was already used. Start again from Tangent's settings.");
    };
    if q.error.is_some() {
        return page(fail, "Figma did not grant access.");
    }
    let Some(code) = q.code else { return page(fail, "Figma sent no code.") };
    let f = st.config.figma.clone();
    let redirect = redirect_uri(&st.config);
    let form = [("redirect_uri", redirect.as_str()), ("code", code.as_str()), ("grant_type", "authorization_code")];
    let out = match call(&st.store, reqwest::Method::POST, &format!("{}/v1/oauth/token", f.api_url), Auth::Basic(f.basic()), Some(&form)).await {
        Ok(o) => o,
        Err(e) => return page(fail, &e.1),
    };
    let Some(token) = out["access_token"].as_str() else { return page(fail, "Figma sent no access token.") };
    let (handle, email) = match me(&st.store, &f.api_url, Auth::Bearer(token)).await {
        Ok(m) => m,
        Err(e) => return page(fail, &e),
    };
    let mut creds = json!({
        "token": token, "kind": "oauth", "refresh_token": out["refresh_token"], "expires_at_ms": now + out["expires_in"].as_i64().unwrap_or(90 * 86_400) * 1000,
        "figma_user_id": out["user_id_string"], "email": email, "handle": handle,
    });
    api_base(&f, &mut creds);
    if let Err(e) = save(&st.store, &user, &handle, &creds) {
        return page(fail, &e.to_string());
    }
    audit(&st, &headers, &user, "integration.figma_connected", json!({ "account": handle, "kind": "oauth" }));
    page("Figma connected", &format!("Tangent shows previews of Figma links with {handle}'s access."))
}

/// `DELETE /api/integrations/figma`: disconnect. Kept snapshots stay until refreshed.
pub async fn disconnect(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(id) = connection_id(&st.store) else { return error(StatusCode::NOT_FOUND, "Figma is not connected") };
    if let Err(e) = crate::connections::delete(&st.store, &id) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    audit(&st, &headers, &user, "integration.figma_disconnected", json!({}));
    AxumJson(summary(&st, true)).into_response()
}

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/integrations/figma", get(get_state).delete(disconnect))
        .route("/api/integrations/figma/token", put(put_token))
        .route("/api/integrations/figma/connect", post(connect))
        .route("/api/integrations/figma/callback", get(callback))
}
