//! Origin connector: pull requests on Origin (Grok Build's code host, formerly Cursor's) link to
//! issues, follow the teams' status rules and get linkbacks. An admin enables it with an Origin
//! app (Settings › Integrations › Origin); members then link pull requests.
//!
//! Built against Origin's published API (`https://api.cursor.com/v1/origin`, OpenAPI spec and
//! webhook reference at docs.grok.com/build/agents-window/api/origin):
//!
//! - **App**: the app's ID and an Ed25519 signing key (PKCS#8 PEM). Tangent signs a five-minute
//!   app JWT (EdDSA; `iss` and `kid` the app ID, `aud` `origin-apps`) and trades it per
//!   installation for an installation token (`POST /app/installations/{id}/access_tokens`),
//!   cached until shortly before its `expiresAt`. Enabling checks the key with
//!   `GET /app`. Kept sealed in `integration_connections` (provider `origin`).
//! - **Webhook** (`POST /api/origin/webhook`, the app's webhook URL): each delivery is verified
//!   as Origin documents it: Ed25519 over the lowercase hex SHA-256 of
//!   `<webhook-id>.<webhook-timestamp>.<raw body>`, against Origin's active keys (`GET /keys`,
//!   cached ten minutes, refreshed when no key verifies), with the timestamp within five
//!   minutes. A delivery's `webhook-id` is applied once.
//!   - `pull_request.*` lifecycle events link pull requests by the issue key in the head branch
//!     or the title, or after a keyword in the title or description (`codehost.rs`), and move
//!     issues by the team's pull request rules.
//!   - `pull_request.review.*` and `pull_request.reviewer.*` keep reviewers and their states;
//!     `repository.check_run.*` the checks on the head commit (ready to merge).
//!   - The author's email (in webhooks) names the Tangent person when one has that address.
//! - **Linkbacks** (`codehost_out.rs`): a comment on the pull request
//!   (`POST /repos/{owner}/{repo}/pulls/{number}/comments`) as the app's installation.
//!
//! Every outbound call goes through `outbound.rs`.

use crate::Store;
use crate::audit;
use crate::auth::{error, internal, json_body, reply};
use crate::codehost;
use crate::codehost_out::{LinkbackSettings, encode_segment, valid_segment};
use crate::compat::CompatState;
use crate::gitlab::constant_eq;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use base64::Engine;
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

pub const PROVIDER: &str = "origin";
/// The system user Origin's changes are attributed to.
pub const ORIGIN_USER_ID: &str = "system-origin";
pub const DEFAULT_API: &str = "https://api.cursor.com/v1/origin";
/// Events the app subscribes to in Origin.
pub const EVENTS: &[&str] = &[
    "pull_request.created",
    "pull_request.published",
    "pull_request.unpublished",
    "pull_request.reopened",
    "pull_request.closed",
    "pull_request.merged",
    "pull_request.metadata.updated",
    "pull_request.head_ref.pushed",
    "pull_request.base_ref.updated",
    "pull_request.review.submitted",
    "pull_request.review.dismissed",
    "pull_request.reviewer.added",
    "pull_request.reviewer.removed",
    "pull_request.reviewer.rerequested",
    "repository.check_run.created",
    "repository.check_run.updated",
    "repository.check_run.completed",
];
/// Deliveries older or newer than this (seconds) are refused.
const TOLERANCE_S: i64 = 300;
/// How long Origin's keys are reused.
const KEYS_TTL_S: i64 = 600;

// ---- app ---------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct App {
    pub id: String,
    pub app_id: String,
    pub private_key: String,
    pub api_url: String,
}

impl App {
    fn credentials(&self) -> Json {
        json!({ "app_id": self.app_id, "private_key": self.private_key, "api_url": self.api_url })
    }

    fn public(&self, c: &rusqlite::Connection, public_url: &str) -> Json {
        let row = crate::connections::public_row(c, &self.id).ok().flatten().unwrap_or(Json::Null);
        json!({
            "id": self.id, "app_id": self.app_id, "api_url": self.api_url, "webhook_url": webhook_url(public_url),
            "status": row["status"], "last_error": row["last_error"], "last_success_at": row["last_success_at"], "enabled_at": row["created_at"],
        })
    }
}

fn webhook_url(public_url: &str) -> String {
    format!("{}/api/origin/webhook", public_url.trim_end_matches('/'))
}

pub fn app(store: &Store) -> anyhow::Result<Option<App>> {
    let id: Option<String> = store.with_conn(|c| c.query_row("SELECT id FROM integration_connections WHERE provider = 'origin' AND user_id IS NULL ORDER BY created_at LIMIT 1", [], |r| r.get(0)).optional())?;
    let Some(id) = id else { return Ok(None) };
    let Some(c) = crate::connections::credentials(store, &id)? else { return Ok(None) };
    let s = |k: &str| c[k].as_str().unwrap_or_default().to_string();
    Ok(Some(App { id, app_id: s("app_id"), private_key: s("private_key"), api_url: s("api_url") }))
}

fn signing_key(pem: &str) -> Result<ring::signature::Ed25519KeyPair, String> {
    let b64: String = pem.lines().map(str::trim).filter(|l| !l.starts_with("-----") && !l.is_empty()).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|_| "not PEM".to_string())?;
    ring::signature::Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der).map_err(|_| "not an Ed25519 private key".to_string())
}

fn epoch_s() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or_default()
}

/// The app JWT: EdDSA, five minutes, `iss` and `kid` the app ID, `aud` `origin-apps`. Uses the
/// wall clock (Origin checks it against its own).
pub fn app_jwt(app: &App) -> Result<String, String> {
    let key = signing_key(&app.private_key)?;
    let now = epoch_s();
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header = b64.encode(json!({"alg": "EdDSA", "kid": app.app_id, "typ": "JWT"}).to_string());
    let claims = b64.encode(json!({"iss": app.app_id, "aud": "origin-apps", "iat": now - 30, "exp": now + 270}).to_string());
    let signed = format!("{header}.{claims}");
    Ok(format!("{signed}.{}", b64.encode(key.sign(signed.as_bytes()).as_ref())))
}

fn client(addr: (String, std::net::SocketAddr)) -> reqwest::Client {
    crate::outbound::pinned_client(&addr.0, addr.1, Duration::from_secs(20))
}

async fn send(store: &Store, connection: Option<&str>, method: reqwest::Method, url: &str, bearer: &str, body: Option<Json>) -> Result<Json, String> {
    let c = client(crate::outbound::guard(store, url).await.map_err(|e| e.0)?);
    let res = crate::outbound::send(store, connection, &[Duration::from_millis(300)], || {
        let mut r = c.request(method.clone(), url).bearer_auth(bearer).header("accept", "application/json").header("user-agent", "tangent");
        if let Some(b) = &body {
            r = r.header("content-type", "application/json").body(b.to_string());
        }
        r
    })
    .await
    .map_err(|e| match e.status {
        Some(s) => format!("HTTP {s}"),
        None => "Origin could not be reached".to_string(),
    })?;
    let bytes = res.bytes().await.map_err(|_| "Origin's answer could not be read".to_string())?;
    Ok(serde_json::from_slice(&bytes).unwrap_or(Json::Null))
}

type TokenCache = Mutex<HashMap<(String, String, String), (String, i64)>>;

fn tokens() -> &'static TokenCache {
    static CACHE: std::sync::OnceLock<TokenCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// An installation token, cached until 30 seconds before it expires.
pub async fn installation_token(store: &Store, app: &App, installation: &str) -> Result<String, String> {
    if !valid_id(installation) {
        return Err("bad installation id".into());
    }
    let key = (app.api_url.clone(), app.app_id.clone(), installation.to_string());
    let now = epoch_s();
    if let Some((t, exp)) = tokens().lock().unwrap_or_else(|e| e.into_inner()).get(&key)
        && *exp > now + 30
    {
        return Ok(t.clone());
    }
    let jwt = app_jwt(app)?;
    let url = format!("{}/app/installations/{}/access_tokens", app.api_url, encode_segment(installation));
    let v = send(store, Some(&app.id), reqwest::Method::POST, &url, &jwt, Some(json!({}))).await?;
    let token = v["token"].as_str().ok_or("Origin answered without a token")?.to_string();
    let exp = v["expiresAt"].as_str().and_then(crate::time::parse_ts).map(|ms| ms / 1000).unwrap_or(now + 240);
    tokens().lock().unwrap_or_else(|e| e.into_inner()).insert(key, (token.clone(), exp));
    Ok(token)
}

/// Origin ids (`i_01…`, `app_01…`): letters, digits, `_` and `-`.
fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

// ---- webhook signatures ------------------------------------------------------------------------

type KeyCache = Mutex<Option<(String, i64, Vec<Vec<u8>>)>>;

fn key_cache() -> &'static KeyCache {
    static CACHE: std::sync::OnceLock<KeyCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Origin's active Ed25519 public keys (`GET {api}/keys`), cached [`KEYS_TTL_S`].
async fn keys(store: &Store, api: &str, refresh: bool) -> Vec<Vec<u8>> {
    let now = epoch_s();
    if !refresh
        && let Some((base, at, k)) = key_cache().lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && base == api
        && now - at < KEYS_TTL_S
    {
        return k.clone();
    }
    let url = format!("{api}/keys");
    let Ok(addr) = crate::outbound::guard(store, &url).await else { return vec![] };
    let c = client(addr);
    let Ok(res) = crate::outbound::send(store, None, &[Duration::from_millis(300)], || c.get(&url).header("accept", "application/json")).await else { return vec![] };
    let v: Json = res.bytes().await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Json::Null);
    let list: Vec<Vec<u8>> = v["keys"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|k| k["kty"] == "OKP" && k["crv"] == "Ed25519")
        .filter_map(|k| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(k["x"].as_str()?.trim_end_matches('=')).ok())
        .filter(|x: &Vec<u8>| x.len() == 32)
        .collect();
    if !list.is_empty() {
        *key_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some((api.to_string(), now, list.clone()));
    }
    list
}

/// The bytes Origin signs: the lowercase hex SHA-256 of `<id>.<timestamp>.<body>`.
pub fn signed_digest(id: &str, timestamp: &str, body: &[u8]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(id.as_bytes());
    h.update(b".");
    h.update(timestamp.as_bytes());
    h.update(b".");
    h.update(body);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether any `v1ed,<base64>` signature in the header verifies with any key.
pub fn verify(keys: &[Vec<u8>], id: &str, timestamp: &str, body: &[u8], header: &str) -> bool {
    let digest = signed_digest(id, timestamp, body);
    header.split_whitespace().filter_map(|s| s.strip_prefix("v1ed,")).filter_map(|s| base64::engine::general_purpose::STANDARD.decode(s).ok()).any(|sig| {
        keys.iter().any(|k| ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, k).verify(digest.as_bytes(), &sig).is_ok())
    })
}

// ---- routes ------------------------------------------------------------------------------------

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/origin", get(get_state))
        .route("/api/origin/connection", put(put_connection).delete(delete_connection))
        .route("/api/origin/settings", put(put_settings))
        .route("/api/origin/webhook", post(webhook))
}

async fn get_state(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let (_, admin) = match crate::gitlab::member(&st.store, &headers, "Origin") {
        Ok(u) => u,
        Err(r) => return r,
    };
    let found = match app(&st.store) {
        Ok(a) => a,
        Err(e) => return internal(e),
    };
    let public_url = st.config.public_url.clone();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        Ok(json!({
            "connection": found.as_ref().map(|a| a.public(c, &public_url)),
            "webhook_url": webhook_url(&public_url),
            "events": EVENTS,
            "settings": LinkbackSettings::read(c, PROVIDER)?.to_json(),
            "editable": admin,
        }))
    });
    match out {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

/// `PUT /api/origin/connection` (admins): `{app_id, private_key, api_url?}` enables Origin. The
/// key is checked by reading the app (`GET /app`) with its JWT. A key left out keeps its value.
async fn put_connection(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send {\"app_id\", \"private_key\"}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let s = |k: &str| input.get(k).and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let old = match app(&st.store) {
        Ok(a) => a,
        Err(e) => return internal(e),
    };
    let Some(app_id) = s("app_id").or_else(|| old.as_ref().map(|a| a.app_id.clone())) else { return error(StatusCode::BAD_REQUEST, "the app ID is required") };
    if !valid_id(&app_id) {
        return error(StatusCode::BAD_REQUEST, "the app ID looks like app_01…");
    }
    let Some(private_key) = s("private_key").or_else(|| old.as_ref().map(|a| a.private_key.clone())) else { return error(StatusCode::BAD_REQUEST, "the app's private signing key is required") };
    if signing_key(&private_key).is_err() {
        return error(StatusCode::BAD_REQUEST, "the private key is not an Ed25519 PKCS#8 PEM key");
    }
    let api_url = s("api_url").or_else(|| old.as_ref().map(|a| a.api_url.clone())).unwrap_or_else(|| DEFAULT_API.into()).trim_end_matches('/').to_string();
    if let Err(e) = crate::outbound::guard_literal(&st.store, &api_url) {
        return error(StatusCode::BAD_REQUEST, e.0);
    }
    let candidate = App { id: old.as_ref().map(|a| a.id.clone()).unwrap_or_default(), app_id: app_id.clone(), private_key, api_url };
    let jwt = match app_jwt(&candidate) {
        Ok(j) => j,
        Err(m) => return error(StatusCode::BAD_REQUEST, m),
    };
    match send(&st.store, None, reqwest::Method::GET, &format!("{}/app", candidate.api_url), &jwt, None).await {
        Ok(v) if v["id"].as_str() == Some(app_id.as_str()) => {}
        Ok(_) => return error(StatusCode::BAD_REQUEST, "Origin answered for a different app"),
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("Origin did not accept the app's key ({e})")),
    }
    let saved = crate::connections::save(
        &st.store,
        &crate::connections::NewConnection { provider: PROVIDER, user_id: None, account: Some(&app_id), credentials: &candidate.credentials(), created_by: &user },
    );
    let id = match saved {
        Ok(id) => id,
        Err(e) => return internal(e),
    };
    // One app per workspace: any other is replaced.
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM integration_connections WHERE provider = 'origin' AND user_id IS NULL AND id != ?1", [&id]));
    let origin = audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let public_url = st.config.public_url.clone();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        audit::log(c, &origin, now, "integration.origin_enabled", Some(&user), None, json!({ "app_id": app_id, "api_url": candidate.api_url }))?;
        Ok(App { id, ..candidate.clone() }.public(c, &public_url))
    });
    match out {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

async fn delete_connection(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match crate::auth::admin(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(a) = (match app(&st.store) {
        Ok(a) => a,
        Err(e) => return internal(e),
    }) else {
        return error(StatusCode::NOT_FOUND, "Origin is not enabled");
    };
    if let Err(e) = crate::connections::delete(&st.store, &a.id) {
        return internal(e);
    }
    let origin = audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| audit::log(c, &origin, now, "integration.origin_disabled", Some(&user), None, json!({ "app_id": a.app_id })));
    reply(StatusCode::OK, json!({ "ok": true }))
}

async fn put_settings(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    crate::gitlab::settings_put(&st, &headers, &body, PROVIDER, "integration.origin_settings_changed")
}

// ---- webhook -------------------------------------------------------------------------------------

static APPLYING: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub async fn webhook(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let a = match app(&st.store) {
        Ok(Some(a)) => a,
        Ok(None) => return error(StatusCode::SERVICE_UNAVAILABLE, "Origin is not enabled: an admin enables it in Settings › Integrations › Origin"),
        Err(e) => return internal(e),
    };
    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let (id, timestamp, signature) = (h("webhook-id"), h("webhook-timestamp"), h("webhook-signature"));
    let fresh = timestamp.parse::<i64>().is_ok_and(|t| (epoch_s() - t).abs() <= TOLERANCE_S);
    if id.is_empty() || signature.is_empty() || !fresh {
        return error(StatusCode::UNAUTHORIZED, "missing or stale webhook signature");
    }
    let mut ok = verify(&keys(&st.store, &a.api_url, false).await, &id, &timestamp, &body, &signature);
    if !ok {
        // A key may have rotated since the keys were read.
        ok = verify(&keys(&st.store, &a.api_url, true).await, &id, &timestamp, &body, &signature);
    }
    if !ok {
        return error(StatusCode::UNAUTHORIZED, "signature does not match");
    }
    let envelope: Json = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return error(StatusCode::BAD_REQUEST, "body is not JSON"),
    };
    // Origin always names the app a delivery is for; one without it is not ours to apply.
    if !envelope["appId"].as_str().is_some_and(|x| constant_eq(x, &a.app_id)) {
        return error(StatusCode::BAD_REQUEST, "the delivery is for another app");
    }
    let store = st.store.clone();
    match tokio::task::spawn_blocking(move || handle_delivery(&store, &id, &envelope)).await {
        Ok(Ok(v)) => reply(StatusCode::OK, v),
        Ok(Err(e)) => {
            tracing::warn!("Origin webhook failed: {e}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "the event could not be applied")
        }
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "the event could not be applied"),
    }
}

/// Apply one verified delivery once (by `webhook-id`).
pub fn handle_delivery(store: &Store, delivery: &str, envelope: &Json) -> anyhow::Result<Json> {
    let _one = APPLYING.lock().unwrap_or_else(|e| e.into_inner());
    let now = crate::time::format_ts(store.now_ms());
    let fresh = store.with_conn(|c| -> rusqlite::Result<bool> {
        c.execute_batch("CREATE TABLE IF NOT EXISTS origin_deliveries (id TEXT PRIMARY KEY, created_at TEXT NOT NULL)")?;
        c.execute("DELETE FROM origin_deliveries WHERE created_at < ?1", [crate::time::format_ts(store.now_ms() - 8 * 86_400_000)])?;
        Ok(c.execute("INSERT OR IGNORE INTO origin_deliveries (id, created_at) VALUES (?1, ?2)", params![delivery, now])? == 1)
    })?;
    if !fresh {
        return Ok(json!({ "ok": true, "ignored": "delivery already applied" }));
    }
    let event = envelope["event"]["type"].as_str().unwrap_or_default();
    let payload = &envelope["event"]["payload"];
    let installation = envelope["installationId"].as_str().filter(|i| valid_id(i)).map(str::to_string);
    let result = handle_event(store, event, payload, installation.as_deref());
    if result.is_err() {
        // Let Origin's retry apply it.
        let _ = store.with_conn(|c| c.execute("DELETE FROM origin_deliveries WHERE id = ?1", [delivery]));
    }
    result
}

pub fn handle_event(store: &Store, event: &str, payload: &Json, installation: Option<&str>) -> anyhow::Result<Json> {
    if event.starts_with("pull_request.") || event.starts_with("repository.check_run.") {
        store.ensure_system_user(ORIGIN_USER_ID, "Origin", "#7C5CFF")?;
    }
    match event {
        "ping" => Ok(json!({ "ok": true, "event": "ping" })),
        "pull_request.review.submitted" | "pull_request.review.dismissed" | "pull_request.reviewer.added" | "pull_request.reviewer.removed" | "pull_request.reviewer.rerequested" => {
            review(store, event, payload)
        }
        e if e.starts_with("repository.check_run.") => check_run(store, event, payload),
        "pull_request.created" | "pull_request.published" | "pull_request.unpublished" | "pull_request.reopened" | "pull_request.closed" | "pull_request.merged"
        | "pull_request.metadata.updated" | "pull_request.head_ref.pushed" | "pull_request.base_ref.updated" | "pull_request.commandeered" => {
            pull_request(store, event, payload, installation)
        }
        other => Ok(json!({ "ok": true, "ignored": other })),
    }
}

fn repo_of(r: &Json) -> Option<String> {
    let owner = r["owner"]["slug"].as_str()?;
    let name = r["name"].as_str()?;
    (valid_segment(owner) && valid_segment(name)).then(|| format!("{owner}/{name}"))
}

/// Origin numbers are JSON strings.
fn number(v: &Json) -> Option<i64> {
    v.as_str().and_then(|s| s.parse().ok()).or_else(|| v.as_i64())
}

/// A principal's name as Tangent shows it: handle, display name, email, then id.
fn login_of(actor: &Json) -> Option<String> {
    let u = if actor["user"].is_object() { &actor["user"] } else if actor["app"].is_object() { &actor["app"] } else { &actor["serviceAccount"] };
    ["handle", "displayName", "email", "id"].iter().find_map(|k| u[*k].as_str().filter(|s| !s.is_empty()).map(str::to_string))
}

/// The Tangent person whose email the author's matches.
fn person_by_email(store: &Store, actor: &Json) -> anyhow::Result<Option<String>> {
    let Some(email) = actor["user"]["email"].as_str().filter(|e| e.contains('@')) else { return Ok(None) };
    Ok(store.with_conn(|c| c.query_row("SELECT id FROM users WHERE kind = 'person' AND active = 1 AND email = ?1 COLLATE NOCASE LIMIT 1", [email], |r| r.get(0)).optional())?)
}

/// The state from what the metadata holds: merged, closed and draft stay; otherwise changes
/// requested beats approved beats requested.
pub fn derived_state(meta: &Map<String, Json>) -> &'static str {
    match meta.get("state").and_then(Json::as_str) {
        Some("merged") => return "merged",
        Some("closed") => return "closed",
        Some("draft") => return "draft",
        _ => {}
    }
    let people: Vec<&Json> = meta.get("reviewers").and_then(Json::as_array).into_iter().flatten().collect();
    if people.iter().any(|r| r["state"] == "changes_requested") {
        "changes_requested"
    } else if people.iter().any(|r| r["state"] == "approved") {
        "approved"
    } else if !people.is_empty() {
        "review_requested"
    } else {
        "open"
    }
}

fn pull_request(store: &Store, event: &str, payload: &Json, installation: Option<&str>) -> anyhow::Result<Json> {
    let pr = &payload["pullRequest"];
    let repo = repo_of(&payload["repository"]).ok_or_else(|| anyhow::anyhow!("pull request without a valid repository"))?;
    let url = pr["webUrl"].as_str().filter(|u| u.starts_with("https://") || u.starts_with("http://")).ok_or_else(|| anyhow::anyhow!("pull request without a web URL"))?.to_string();
    let n = number(&pr["number"]).ok_or_else(|| anyhow::anyhow!("pull request without a number"))?;
    let author_id = person_by_email(store, &pr["author"])?;
    let info = codehost::PullRequest {
        provider: PROVIDER.into(),
        actor: ORIGIN_USER_ID.into(),
        author_id: author_id.clone(),
        url,
        repo: repo.clone(),
        number: n,
        title: pr["title"].as_str().unwrap_or_default().into(),
        body: pr["body"].as_str().unwrap_or_default().into(),
        branch: pr["head"]["ref"].as_str().unwrap_or_default().trim_start_matches("refs/heads/").into(),
        base: pr["base"]["ref"].as_str().unwrap_or_default().trim_start_matches("refs/heads/").into(),
        author: login_of(&pr["author"]),
        updated_at: pr["updatedAt"].as_str().unwrap_or_default().into(),
        event: event.into(),
        semantic: None,
    };
    let build = |previous: Option<&Map<String, Json>>| -> Map<String, Json> {
        let mut meta = Map::new();
        let head = pr["head"]["sha"].as_str();
        let new_head = matches!((previous.and_then(|p| p.get("head_sha")).and_then(Json::as_str), head), (Some(a), Some(b)) if a != b);
        for key in ["reviewers", "checks", "check_runs"] {
            if new_head && key != "reviewers" {
                meta.insert(key.into(), Json::Null);
            } else if let Some(v) = previous.and_then(|p| p.get(key)) {
                meta.insert(key.into(), v.clone());
            }
        }
        let lifecycle = if pr["merged"].as_bool() == Some(true) || pr["mergedAt"].is_string() {
            "merged"
        } else if pr["state"] == "closed" {
            "closed"
        } else if pr["draft"].as_bool() == Some(true) {
            "draft"
        } else {
            "open"
        };
        meta.insert("state".into(), json!(lifecycle));
        let state = derived_state(&meta);
        for (k, v) in [
            ("provider", json!(PROVIDER)),
            ("repo", json!(repo)),
            ("number", json!(n)),
            ("state", json!(state)),
            ("author", json!(info.author)),
            ("author_id", json!(author_id)),
            ("branch", json!(info.branch)),
            ("base", json!(info.base)),
            ("head_sha", json!(head)),
            ("merge_sha", pr["mergeCommitSha"].clone()),
            ("merged_at", pr["mergedAt"].clone()),
            ("closed_at", pr["closedAt"].clone()),
            ("updated_at", pr["updatedAt"].clone()),
            ("pr_id", pr["id"].clone()),
            ("installation_id", json!(installation.or_else(|| previous.and_then(|p| p.get("installation_id")).and_then(Json::as_str)))),
        ] {
            meta.insert(k.into(), v);
        }
        meta
    };
    codehost::apply_pull_request(store, &info, &build)
}

fn review(store: &Store, event: &str, payload: &Json) -> anyhow::Result<Json> {
    let pr = &payload["pullRequest"];
    let repo = repo_of(&pr["repository"]).ok_or_else(|| anyhow::anyhow!("review without a valid repository"))?;
    let n = number(&pr["number"]).ok_or_else(|| anyhow::anyhow!("review without a pull request number"))?;
    let (who, state) = match event {
        "pull_request.review.submitted" => {
            let st = match payload["review"]["verdict"].as_str() {
                Some("approve") => "approved",
                Some("request_changes") => "changes_requested",
                _ => "commented",
            };
            (login_of(&payload["review"]["author"]), Some(st))
        }
        "pull_request.review.dismissed" => (login_of(&payload["review"]["author"]), Some("dismissed")),
        "pull_request.reviewer.removed" => (login_of(&payload["reviewer"]), None),
        _ => (login_of(&payload["reviewer"]), Some("requested")),
    };
    let Some(who) = who else { return Ok(json!({ "ok": true, "ignored": "no reviewer" })) };
    let team = payload["reviewer"]["group"].is_object();
    let patch = |m: &mut Map<String, Json>| -> bool {
        let before = Json::Object(m.clone());
        match state {
            Some("requested") => {
                let mut list: Vec<Json> = m.get("reviewers").and_then(Json::as_array).cloned().unwrap_or_default();
                match list.iter_mut().find(|r| r["login"] == who.as_str()) {
                    Some(r) => r["state"] = json!("requested"),
                    None => list.push(json!({ "login": who, "avatar_url": null, "team": team, "state": "requested" })),
                }
                m.insert("reviewers".into(), Json::Array(list));
            }
            Some(s) => codehost::record_review(m, &who, None, s),
            None => {
                let mut list: Vec<Json> = m.get("reviewers").and_then(Json::as_array).cloned().unwrap_or_default();
                list.retain(|r| !(r["login"] == who.as_str() && r["state"] == "requested"));
                m.insert("reviewers".into(), Json::Array(list));
            }
        }
        let st = derived_state(m);
        m.insert("state".into(), json!(st));
        Json::Object(m.clone()) != before
    };
    let event_name = match state {
        Some("approved") => "review.approved".to_string(),
        _ => event.trim_start_matches("pull_request.").to_string(),
    };
    let mut out = codehost::refresh_pull_request(store, ORIGIN_USER_ID, PROVIDER, &repo, codehost::Select::Number(n), true, &patch)?;
    let now = crate::time::format_ts(store.now_ms());
    let ids: Vec<String> = out["issue_ids"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
    store.with_conn(|c| codehost::record_event(c, &now, PROVIDER, &repo, &event_name, Some(n), &ids, json!({ "reviewer": who })))?;
    out["reviewer"] = json!(who);
    Ok(out)
}

/// A check run's state: success, failure or pending.
fn run_state(status: &str, conclusion: Option<&str>) -> &'static str {
    match (status, conclusion) {
        ("completed", Some("success" | "neutral" | "skipped")) => "success",
        ("completed", _) | ("failing", _) => "failure",
        _ => "pending",
    }
}

fn check_run(store: &Store, _event: &str, payload: &Json) -> anyhow::Result<Json> {
    let run = &payload["checkRun"];
    let repo = repo_of(&payload["repository"]).ok_or_else(|| anyhow::anyhow!("check run without a valid repository"))?;
    let Some(sha) = run["sha"].as_str() else { return Ok(json!({ "ok": true, "ignored": "no commit" })) };
    let key = run["key"].as_str().or(run["id"].as_str()).unwrap_or("check").to_string();
    let state = run_state(run["status"].as_str().unwrap_or_default(), run["conclusion"].as_str());
    let patch = |m: &mut Map<String, Json>| -> bool {
        let before = Json::Object(m.clone());
        let mut runs = m.get("check_runs").and_then(Json::as_object).cloned().unwrap_or_default();
        runs.insert(key.clone(), json!(state));
        let all: Vec<&str> = runs.values().filter_map(Json::as_str).collect();
        let overall = if all.contains(&"failure") {
            "failure"
        } else if all.contains(&"pending") {
            "pending"
        } else {
            "success"
        };
        m.insert("check_runs".into(), Json::Object(runs));
        m.insert("checks".into(), json!(overall));
        Json::Object(m.clone()) != before
    };
    let mut out = codehost::refresh_pull_request(store, ORIGIN_USER_ID, PROVIDER, &repo, codehost::Select::BranchOrSha { branch: None, sha: Some(sha) }, true, &patch)?;
    out["checks"] = json!(state);
    Ok(out)
}

// ---- linkbacks ---------------------------------------------------------------------------------

pub fn linkback_target(meta: &Json) -> Option<Json> {
    let repo = meta["repo"].as_str()?;
    let (owner, name) = repo.split_once('/')?;
    if !valid_segment(owner) || !valid_segment(name) {
        return None;
    }
    let installation = meta["installation_id"].as_str().filter(|i| valid_id(i))?;
    Some(json!({ "owner": owner, "repo": name, "number": meta["number"].as_i64()?, "installation": installation }))
}

pub async fn post_linkback(store: &Store, target: &Json, body: &str) -> Result<(), String> {
    let a = app(store).map_err(|e| e.to_string())?.ok_or("Origin is not enabled")?;
    let (Some(owner), Some(repo), Some(n), Some(inst)) = (target["owner"].as_str(), target["repo"].as_str(), target["number"].as_i64(), target["installation"].as_str()) else {
        return Err("bad linkback target".into());
    };
    if !valid_segment(owner) || !valid_segment(repo) {
        return Err("bad repository".into());
    }
    let token = installation_token(store, &a, inst).await?;
    let url = format!("{}/repos/{}/{}/pulls/{}/comments", a.api_url, encode_segment(owner), encode_segment(repo), encode_segment(&n.to_string()));
    send(store, Some(&a.id), reqwest::Method::POST, &url, &token, Some(json!({ "body": body }))).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_verify_over_the_hex_digest() {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        use ring::signature::KeyPair;
        let public = pair.public_key().as_ref().to_vec();
        let digest = signed_digest("whd_1", "1700000000", b"{}");
        let sig = base64::engine::general_purpose::STANDARD.encode(pair.sign(digest.as_bytes()).as_ref());
        assert!(verify(&[public.clone()], "whd_1", "1700000000", b"{}", &format!("v1ed,{sig}")));
        assert!(!verify(&[public], "whd_1", "1700000001", b"{}", &format!("v1ed,{sig}")));
    }

    #[test]
    fn states_follow_reviews() {
        let mut m = Map::new();
        m.insert("state".into(), json!("open"));
        m.insert("reviewers".into(), json!([{"login": "a", "state": "requested"}]));
        assert_eq!(derived_state(&m), "review_requested");
        m.insert("reviewers".into(), json!([{"login": "a", "state": "approved"}]));
        assert_eq!(derived_state(&m), "approved");
        m.insert("state".into(), json!("merged"));
        assert_eq!(derived_state(&m), "merged");
    }
}
