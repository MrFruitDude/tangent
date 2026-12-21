//! The Microsoft Teams connector (INT-23 … INT-27), on the shared chat tables (`chat/mod.rs`).
//!
//! - **Tenant connection** (INT-23, INT-27): an admin of this workspace who is also an admin of
//!   the Microsoft tenant grants admin consent (`POST /api/teams/install` gives the consent page;
//!   `GET /api/teams/oauth/callback` records the tenant). A workspace may connect several
//!   tenants. The Teams app itself is a package an admin uploads in the Teams admin center
//!   (`GET /api/teams/app-package`, built here from the server's address and app id); where the
//!   app is installed is learned from Bot Framework's `installationUpdate` and
//!   `conversationUpdate` activities.
//! - **The bot** (INT-24): `POST /api/teams/messages` receives Bot Framework activities, each
//!   carrying a JWT that is checked against Bot Framework's OpenID keys (issuer, audience = the
//!   app id, lifetime, the `serviceUrl` claim, the key's `msteams` endorsement). Mentioned in a
//!   channel or a group chat, or messaged directly, it creates issues and projects as the person
//!   who asked and answers questions with the built-in agent; answers are sent to the asker in a
//!   private chat, never to the channel. It answers only people of this workspace: a linked
//!   Microsoft account, else a matching email in Microsoft Graph.
//! - **Account linking** (INT-25): a person links one Microsoft account (one tenant) with the
//!   Microsoft identity platform's authorization code flow; the bot then knows and acts as them.
//! - **Project channels** (INT-26): a person with a linked account connects a project to a
//!   Teams channel they can see (Graph, with their delegated token; shared channels can't be
//!   picked). New project updates are posted there (through `notify.rs`), and in that channel
//!   the bot files into the project and answers with it as context.
//!
//! Configuration (`TeamsConfig`): `TANGENT_TEAMS_APP_ID`, `TANGENT_TEAMS_APP_PASSWORD` (the
//! Entra app registration behind the bot), and for tests and evidence `TANGENT_TEAMS_OPENID_URL`,
//! `TANGENT_TEAMS_LOGIN_URL` and `TANGENT_TEAMS_GRAPH_URL`.

use super::notify::Planned;
use crate::Store;
use crate::compat::CompatState;
use crate::store::Mutation;
use crate::store::external_links::{ExternalLink, upsert};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use base64::Engine;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PROVIDER: &str = "teams";
/// `client_id` of every write that came from Teams (ops, `issues.source`).
pub const CLIENT_ID: &str = "teams";
/// The bot, when it files for someone without a confirmed link (named in `created_as`).
pub const TEAMS_USER_ID: &str = "system-teams";
/// What the person's own sign-in asks for: who they are, and the teams and channels they see.
pub const USER_SCOPES: &str = "openid profile offline_access User.Read Team.ReadBasic.All Channel.ReadBasic.All";
const STATE_TTL_MS: i64 = 10 * 60 * 1000;
/// Clock skew allowed on a Bot Framework token.
const SKEW_SECS: i64 = 300;
/// How long fetched signing keys are trusted before they are fetched again.
const KEYS_TTL_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Debug)]
pub struct TeamsConfig {
    pub app_id: Option<String>,
    pub app_password: Option<String>,
    /// Bot Framework's OpenID configuration (its `jwks_uri` holds the signing keys).
    pub openid_url: String,
    /// The Microsoft identity platform, without a trailing slash.
    pub login_url: String,
    /// Microsoft Graph, without a trailing slash.
    pub graph_url: String,
    /// The issuer Bot Framework tokens carry.
    pub issuer: String,
    pub retries: Vec<Duration>,
    pub tasks: Arc<super::Tasks>,
    cache: Arc<Mutex<Cache>>,
}

#[derive(Debug, Default)]
struct Cache {
    keys: Option<(i64, Vec<Json>)>,
    /// Access tokens by audience key (`bot`, or `graph:<tenant>`): (token, expires at ms).
    tokens: HashMap<String, (String, i64)>,
}

impl Default for TeamsConfig {
    fn default() -> Self {
        TeamsConfig {
            app_id: None,
            app_password: None,
            openid_url: "https://login.botframework.com/v1/.well-known/openidconfiguration".into(),
            login_url: "https://login.microsoftonline.com".into(),
            graph_url: "https://graph.microsoft.com/v1.0".into(),
            issuer: "https://api.botframework.com".into(),
            retries: vec![Duration::from_secs(1), Duration::from_secs(5)],
            tasks: Default::default(),
            cache: Default::default(),
        }
    }
}

impl TeamsConfig {
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let mut c = TeamsConfig::default();
        c.app_id = var("TANGENT_TEAMS_APP_ID");
        c.app_password = var("TANGENT_TEAMS_APP_PASSWORD");
        if let Some(u) = var("TANGENT_TEAMS_OPENID_URL") {
            c.openid_url = u;
        }
        if let Some(u) = var("TANGENT_TEAMS_LOGIN_URL") {
            c.login_url = u.trim_end_matches('/').to_string();
        }
        if let Some(u) = var("TANGENT_TEAMS_GRAPH_URL") {
            c.graph_url = u.trim_end_matches('/').to_string();
        }
        c
    }

    pub fn configured(&self) -> bool {
        self.app_id.is_some() && self.app_password.is_some()
    }
}

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "-- Teams conversations the bot has seen: where the app is installed, and the service URL
         -- to answer through (Bot Framework names one per region).
         CREATE TABLE IF NOT EXISTS teams_conversations (
           conversation_id TEXT PRIMARY KEY,
           tenant_id TEXT NOT NULL,
           kind TEXT NOT NULL,
           team_id TEXT,
           team_name TEXT,
           channel_name TEXT,
           service_url TEXT NOT NULL,
           updated_at TEXT NOT NULL
         );
         -- A Teams channel a project is connected to: its team, for listing and posting.
         CREATE TABLE IF NOT EXISTS teams_channels (
           tenant_id TEXT NOT NULL,
           channel_id TEXT NOT NULL,
           team_id TEXT NOT NULL,
           team_name TEXT,
           channel_name TEXT,
           PRIMARY KEY (tenant_id, channel_id)
         );",
    )
}

pub fn router(state: CompatState) -> Router {
    Router::new()
        .route("/api/teams/messages", post(messages))
        .route("/api/teams/oauth/callback", get(oauth_callback))
        .route("/api/teams", get(status))
        .route("/api/teams/install", post(start_install).delete(disconnect_tenant))
        .route("/api/teams/connect", post(start_personal))
        .route("/api/teams/me", delete(unlink_me))
        .route("/api/teams/app-package", get(app_package))
        .route("/api/teams/channels", get(channels))
        .route("/api/teams/project-channels", get(list_project_channels).post(save_project_channel))
        .route("/api/teams/project-channels/{id}", delete(delete_project_channel))
        .with_state(state)
}

// ---- small helpers -------------------------------------------------------------------------------

fn reply(status: StatusCode, body: Json) -> Response {
    (status, axum::Json(body)).into_response()
}

fn err(status: StatusCode, message: impl Into<String>) -> Response {
    reply(status, json!({ "error": { "message": message.into() } }))
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn page(title: &str, text: &str) -> Response {
    Html(format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'><title>{t}</title>\
         <body style='font:15px -apple-system,system-ui,sans-serif;max-width:32rem;margin:15vh auto;padding:0 1rem;color:#222'>\
         <h1 style='font-size:20px'>{t}</h1><p>{x}</p><p style='color:#888'>You can close this window and go back to Tangent.</p></body>",
        t = escape_html(title),
        x = escape_html(text)
    ))
    .into_response()
}


fn unb64url(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok()
}

/// Percent-encode one URL path segment (conversation ids carry `:`, `@` and `;`).
fn seg(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

async fn read_json(res: reqwest::Response) -> Json {
    res.bytes().await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Json::Null)
}

fn http() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(10)).build().unwrap_or_default()
}

fn now_ts(store: &Store) -> String {
    crate::time::format_ts(store.now_ms())
}

fn signed_in(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| err(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &user)).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match role.as_deref() {
        Some(r) if r != "guest" => Ok(user),
        _ => Err(err(StatusCode::FORBIDDEN, "guests cannot use the Microsoft Teams integration")),
    }
}

fn manages(st: &CompatState, user: &str) -> bool {
    st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", user)).unwrap_or(false)
}

fn admin(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = signed_in(st, headers)?;
    if !manages(st, &user) {
        return Err(err(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace"));
    }
    Ok(user)
}

fn configured(st: &CompatState) -> Result<(), Response> {
    if st.config.teams.configured() {
        Ok(())
    } else {
        Err(err(StatusCode::SERVICE_UNAVAILABLE, "Microsoft Teams is not configured on this server: set TANGENT_TEAMS_APP_ID and TANGENT_TEAMS_APP_PASSWORD"))
    }
}

/// Connected tenants: (tenant id, name, connected by, connected at).
pub fn tenants(c: &Connection) -> Vec<(String, Option<String>, Option<String>, String)> {
    c.prepare("SELECT workspace_id, workspace_name, installed_by, created_at FROM chat_installs WHERE provider = 'teams' ORDER BY created_at")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default()
}

fn tenant_connected(c: &Connection, tenant: &str) -> bool {
    c.query_row("SELECT 1 FROM chat_installs WHERE provider = 'teams' AND workspace_id = ?1", [tenant], |_| Ok(())).optional().ok().flatten().is_some()
}

/// The service URL Bot Framework last used for this tenant (or conversation).
fn service_url(c: &Connection, tenant: &str, conversation: Option<&str>) -> Option<String> {
    if let Some(conv) = conversation
        && let Some(u) = c.query_row("SELECT service_url FROM teams_conversations WHERE conversation_id = ?1", [conv], |r| r.get(0)).optional().ok().flatten()
    {
        return Some(u);
    }
    c.query_row("SELECT service_url FROM teams_conversations WHERE tenant_id = ?1 ORDER BY updated_at DESC LIMIT 1", [tenant], |r| r.get(0)).optional().ok().flatten()
}

// ---- Microsoft tokens -----------------------------------------------------------------------------

/// A client-credentials token for `scope`, from the tenant's token endpoint (`botframework.com`
/// for the bot), cached until a minute before it expires.
async fn app_token(store: &Store, config: &TeamsConfig, tenant: &str, scope: &str, key: &str) -> anyhow::Result<String> {
    let now = store.now_ms();
    if let Some((t, exp)) = config.cache.lock().unwrap().tokens.get(key).cloned()
        && exp - 60_000 > now
    {
        return Ok(t);
    }
    let form = [
        ("grant_type", "client_credentials"),
        ("client_id", config.app_id.as_deref().unwrap_or_default()),
        ("client_secret", config.app_password.as_deref().unwrap_or_default()),
        ("scope", scope),
    ];
    let url = format!("{}/{tenant}/oauth2/v2.0/token", config.login_url);
    let body = serde_urlencoded::to_string(form).unwrap_or_default();
    let res = crate::outbound::send(store, None, &[], || http().post(&url).header("content-type", "application/x-www-form-urlencoded").body(body.clone())).await.map_err(|e| anyhow::anyhow!("Microsoft sign-in: {e}"))?;
    let out: Json = read_json(res).await;
    let token = out["access_token"].as_str().ok_or_else(|| anyhow::anyhow!("Microsoft returned no access token"))?.to_string();
    let exp = now + out["expires_in"].as_i64().unwrap_or(3600) * 1000;
    config.cache.lock().unwrap().tokens.insert(key.to_string(), (token.clone(), exp));
    Ok(token)
}

async fn bot_token(store: &Store, config: &TeamsConfig) -> anyhow::Result<String> {
    app_token(store, config, "botframework.com", "https://api.botframework.com/.default", "bot").await
}

async fn graph_app_token(store: &Store, config: &TeamsConfig, tenant: &str) -> anyhow::Result<String> {
    app_token(store, config, tenant, "https://graph.microsoft.com/.default", &format!("graph:{tenant}")).await
}

async fn graph_get(store: &Store, config: &TeamsConfig, token: &str, path: &str) -> anyhow::Result<Json> {
    let url = format!("{}{path}", config.graph_url);
    let res = crate::outbound::send(store, None, &[], || http().get(&url).bearer_auth(token)).await.map_err(|e| anyhow::anyhow!("Microsoft Graph {path}: {e}"))?;
    Ok(read_json(res).await)
}

// ---- Bot Framework token check --------------------------------------------------------------------

/// Why an activity's token was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum TokenError {
    Missing,
    Malformed,
    UnknownKey,
    BadSignature,
    WrongIssuer,
    WrongAudience,
    Expired,
    NotYetValid,
    ServiceUrl,
    NotEndorsed,
}

impl TokenError {
    pub fn message(&self) -> &'static str {
        match self {
            TokenError::Missing => "missing bearer token",
            TokenError::Malformed => "the token is not a signed JWT",
            TokenError::UnknownKey => "the token is signed with an unknown key",
            TokenError::BadSignature => "the token's signature does not match",
            TokenError::WrongIssuer => "the token was not issued by Bot Framework",
            TokenError::WrongAudience => "the token is for another app",
            TokenError::Expired => "the token has expired",
            TokenError::NotYetValid => "the token is not valid yet",
            TokenError::ServiceUrl => "the token's serviceUrl does not match the activity",
            TokenError::NotEndorsed => "the signing key is not endorsed for Microsoft Teams",
        }
    }
}

/// Check a Bot Framework JWT against `keys` (a JWKS `keys` array): RS256 signature by the key
/// its `kid` names, issuer, audience, lifetime (with five minutes of skew), the `serviceUrl`
/// claim against the activity's, and that the key is endorsed for the activity's channel.
pub fn verify_token(token: &str, keys: &[Json], issuer: &str, audience: &str, now_secs: i64, service_url: Option<&str>, channel: &str) -> Result<Json, TokenError> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(TokenError::Malformed);
    }
    let header: Json = unb64url(parts[0]).and_then(|b| serde_json::from_slice(&b).ok()).ok_or(TokenError::Malformed)?;
    let claims: Json = unb64url(parts[1]).and_then(|b| serde_json::from_slice(&b).ok()).ok_or(TokenError::Malformed)?;
    let sig = unb64url(parts[2]).ok_or(TokenError::Malformed)?;
    if header["alg"] != "RS256" {
        return Err(TokenError::Malformed);
    }
    let kid = header["kid"].as_str().ok_or(TokenError::UnknownKey)?;
    let key = keys.iter().find(|k| k["kid"] == kid).ok_or(TokenError::UnknownKey)?;
    let (Some(n), Some(e)) = (key["n"].as_str().and_then(unb64url), key["e"].as_str().and_then(unb64url)) else { return Err(TokenError::UnknownKey) };
    let public = ring::signature::RsaPublicKeyComponents { n: &n, e: &e };
    public
        .verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig)
        .map_err(|_| TokenError::BadSignature)?;
    if claims["iss"] != issuer {
        return Err(TokenError::WrongIssuer);
    }
    let aud_ok = match &claims["aud"] {
        Json::String(a) => a == audience,
        Json::Array(a) => a.iter().any(|x| x == audience),
        _ => false,
    };
    if !aud_ok {
        return Err(TokenError::WrongAudience);
    }
    match claims["exp"].as_i64() {
        Some(exp) if exp + SKEW_SECS >= now_secs => {}
        _ => return Err(TokenError::Expired),
    }
    if let Some(nbf) = claims["nbf"].as_i64()
        && nbf - SKEW_SECS > now_secs
    {
        return Err(TokenError::NotYetValid);
    }
    if let Some(claimed) = claims["serviceUrl"].as_str().or(claims["serviceurl"].as_str())
        && service_url.map(|s| s.trim_end_matches('/')) != Some(claimed.trim_end_matches('/'))
    {
        return Err(TokenError::ServiceUrl);
    }
    if let Some(endorsed) = key["endorsements"].as_array()
        && !channel.is_empty()
        && !endorsed.iter().any(|e| e == channel)
    {
        return Err(TokenError::NotEndorsed);
    }
    Ok(claims)
}

/// Bot Framework's signing keys: the OpenID configuration's `jwks_uri`, fetched once a day
/// (or again when a token names a key not seen yet).
async fn signing_keys(store: &Store, config: &TeamsConfig, refresh: bool) -> anyhow::Result<Vec<Json>> {
    let now = store.now_ms();
    if !refresh
        && let Some((at, keys)) = config.cache.lock().unwrap().keys.clone()
        && now - at < KEYS_TTL_MS
    {
        return Ok(keys);
    }
    let openid = crate::outbound::send(store, None, &[], || http().get(&config.openid_url)).await.map_err(|e| anyhow::anyhow!("Bot Framework OpenID configuration: {e}"))?;
    let openid: Json = read_json(openid).await;
    let jwks_uri = openid["jwks_uri"].as_str().ok_or_else(|| anyhow::anyhow!("the OpenID configuration has no jwks_uri"))?.to_string();
    let jwks = crate::outbound::send(store, None, &[], || http().get(&jwks_uri)).await.map_err(|e| anyhow::anyhow!("Bot Framework keys: {e}"))?;
    let jwks: Json = read_json(jwks).await;
    let keys = jwks["keys"].as_array().cloned().unwrap_or_default();
    config.cache.lock().unwrap().keys = Some((now, keys.clone()));
    Ok(keys)
}

async fn check_activity(st: &CompatState, headers: &HeaderMap, activity: &Json) -> Result<(), Response> {
    let config = &st.config.teams;
    let Some(token) = headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).map(str::trim) else {
        return Err(err(StatusCode::UNAUTHORIZED, TokenError::Missing.message()));
    };
    let audience = config.app_id.clone().unwrap_or_default();
    let service = activity["serviceUrl"].as_str();
    let channel = activity["channelId"].as_str().unwrap_or_default();
    let now = st.store.now_ms() / 1000;
    let keys = signing_keys(&st.store, config, false).await.map_err(|e| err(StatusCode::SERVICE_UNAVAILABLE, e.to_string()))?;
    let mut result = verify_token(token, &keys, &config.issuer, &audience, now, service, channel);
    if result == Err(TokenError::UnknownKey) {
        // Keys rotate: fetch them again once.
        let keys = signing_keys(&st.store, config, true).await.map_err(|e| err(StatusCode::SERVICE_UNAVAILABLE, e.to_string()))?;
        result = verify_token(token, &keys, &config.issuer, &audience, now, service, channel);
    }
    result.map(|_| ()).map_err(|e| err(StatusCode::UNAUTHORIZED, e.message()))
}

// ---- the Bot Connector -----------------------------------------------------------------------------

/// Post `text` (Markdown) into a conversation: a reply to `reply_to`, or a new message.
async fn send_to_conversation(store: &Store, config: &TeamsConfig, service: &str, conversation: &str, reply_to: Option<&str>, text: &str) -> anyhow::Result<Json> {
    let token = bot_token(store, config).await?;
    let base = service.trim_end_matches('/');
    let url = match reply_to {
        Some(id) => format!("{base}/v3/conversations/{}/activities/{}", seg(conversation), seg(id)),
        None => format!("{base}/v3/conversations/{}/activities", seg(conversation)),
    };
    let mut body = json!({ "type": "message", "text": text, "textFormat": "markdown" });
    if let Some(id) = reply_to {
        body["replyToId"] = json!(id);
    }
    let res = crate::outbound::send(store, None, &config.retries, || http().post(&url).bearer_auth(&token).header("content-type", "application/json").body(serde_json::to_vec(&body).unwrap_or_default())).await.map_err(|e| anyhow::anyhow!("Bot Connector: {e}"))?;
    Ok(read_json(res).await)
}

/// Start a new conversation: a new post in a channel, or a private chat with one person.
async fn create_conversation(store: &Store, config: &TeamsConfig, service: &str, body: &Json) -> anyhow::Result<String> {
    let token = bot_token(store, config).await?;
    let url = format!("{}/v3/conversations", service.trim_end_matches('/'));
    let res = crate::outbound::send(store, None, &config.retries, || http().post(&url).bearer_auth(&token).header("content-type", "application/json").body(serde_json::to_vec(body).unwrap_or_default())).await.map_err(|e| anyhow::anyhow!("Bot Connector: {e}"))?;
    let out: Json = read_json(res).await;
    Ok(out["id"].as_str().unwrap_or_default().to_string())
}

/// The outbound poster's Teams part (`notify.rs`): a planned channel message (a project update)
/// as a new post in the channel. Returns whether it was posted.
pub async fn post_planned(store: &Arc<Store>, config: &Arc<crate::compat::Config>, p: &Planned) -> bool {
    let cfg = &config.teams;
    if !cfg.configured() {
        return false;
    }
    let Some(service) = store.with_conn(|c| service_url(c, &p.workspace, None)) else {
        tracing::warn!("no Teams service URL known for tenant {}: is the app installed?", p.workspace);
        return false;
    };
    let body = json!({
        "isGroup": true,
        "channelData": { "channel": { "id": p.channel }, "tenant": { "id": p.workspace } },
        "activity": { "type": "message", "text": p.text, "textFormat": "markdown" },
    });
    match create_conversation(store, cfg, &service, &body).await {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!("Teams post to {} failed: {e}", p.channel);
            false
        }
    }
}

// ---- activities ------------------------------------------------------------------------------------

fn tenant_of(a: &Json) -> String {
    a["channelData"]["tenant"]["id"].as_str().or(a["conversation"]["tenantId"].as_str()).unwrap_or_default().to_string()
}

/// Remember the conversation an activity came from (and the team the app is installed in).
fn remember(store: &Store, a: &Json) {
    let tenant = tenant_of(a);
    let conv = a["conversation"]["id"].as_str().unwrap_or_default();
    let service = a["serviceUrl"].as_str().unwrap_or_default();
    if tenant.is_empty() || conv.is_empty() || service.is_empty() {
        return;
    }
    // A channel thread's id carries `;messageid=…`: the channel is the part before.
    let base = conv.split(";messageid=").next().unwrap_or(conv);
    let kind = a["conversation"]["conversationType"].as_str().unwrap_or("personal");
    let team = &a["channelData"]["team"];
    let team_id = team["aadGroupId"].as_str().or(team["id"].as_str());
    let now = now_ts(store);
    let _ = store.with_conn(|c| {
        c.execute(
            "INSERT INTO teams_conversations (conversation_id, tenant_id, kind, team_id, team_name, channel_name, service_url, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(conversation_id) DO UPDATE SET service_url = excluded.service_url, team_name = COALESCE(excluded.team_name, team_name),
               channel_name = COALESCE(excluded.channel_name, channel_name), team_id = COALESCE(excluded.team_id, team_id), updated_at = excluded.updated_at",
            params![base, tenant, kind, team_id, team["name"].as_str(), a["channelData"]["channel"]["name"].as_str(), service, now],
        )
    });
}

/// `POST /api/teams/messages`: Bot Framework activities.
pub async fn messages(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = configured(&st) {
        return r;
    }
    let Ok(activity) = serde_json::from_slice::<Json>(&body) else { return err(StatusCode::BAD_REQUEST, "body is not JSON") };
    if let Err(r) = check_activity(&st, &headers, &activity).await {
        return r;
    }
    let kind = activity["type"].as_str().unwrap_or_default();
    let tenant = tenant_of(&activity);
    match kind {
        "installationUpdate" | "conversationUpdate" if !st.store.with_conn(|c| tenant_connected(c, &tenant)) => {
            // A tenant nobody connected: nothing about it is stored.
            return reply(StatusCode::OK, json!({}));
        }
        "installationUpdate" => {
            if activity["action"].as_str().is_some_and(|a| a.starts_with("remove")) {
                let team = activity["channelData"]["team"]["aadGroupId"].as_str().or(activity["channelData"]["team"]["id"].as_str()).map(str::to_string);
                let conv = activity["conversation"]["id"].as_str().unwrap_or_default().to_string();
                let _ = st.store.with_conn(|c| match team {
                    Some(t) => c.execute("DELETE FROM teams_conversations WHERE team_id = ?1", [t]),
                    None => c.execute("DELETE FROM teams_conversations WHERE conversation_id = ?1", [conv]),
                });
            } else {
                remember(&st.store, &activity);
            }
            return reply(StatusCode::OK, json!({}));
        }
        "conversationUpdate" => {
            remember(&st.store, &activity);
            return reply(StatusCode::OK, json!({}));
        }
        "message" => {}
        _ => return reply(StatusCode::OK, json!({})),
    }
    if !st.store.with_conn(|c| tenant_connected(c, &tenant)) {
        let (store, config) = (st.store.clone(), st.config.clone());
        st.config.teams.tasks.spawn(async move {
            let _ = answer_in_thread(&store, &config.teams, &activity, NOT_CONNECTED).await;
        });
        return reply(StatusCode::OK, json!({}));
    }
    remember(&st.store, &activity);
    let (store, config) = (st.store.clone(), st.config.clone());
    st.config.teams.tasks.spawn(async move {
        if let Err(e) = bot(&store, &config, &activity).await {
            tracing::warn!("Teams message failed: {e}");
            let _ = answer_in_thread(&store, &config.teams, &activity, &format!("Tangent couldn't do that: {e}")).await;
        }
    });
    reply(StatusCode::OK, json!({}))
}

/// What the bot says in a tenant nobody connected.
pub const NOT_CONNECTED: &str = "This Microsoft tenant isn't connected to Tangent yet. A Tangent admin can connect it in Settings › Integrations › Microsoft Teams.";
/// What the bot says to someone it can't match to a person in the workspace.
pub const NOT_A_MEMBER: &str = "I only work for people in this Tangent workspace. If your Microsoft email differs from your Tangent email, connect your Microsoft account in Tangent: Settings › Integrations › Microsoft Teams.";
/// Questions need a linked account: an email match alone doesn't let the agent act as someone.
pub const LINK_FIRST: &str = "To ask me about your work, connect your Microsoft account in Tangent first: Settings › Integrations › Microsoft Teams. I answer with what you can see in Tangent.";
/// What `help` answers.
pub const HELP: &str = "Mention me (or message me directly) with:\n\n- **create issue** and a title to file an issue (start the title with a team key, such as `create issue TNG Printer jams`, to pick the team)\n- **create project** and a name to start a project\n- anything else to ask about your work; I answer you in a private chat\n\nIn a channel connected to a project, new issues go into that project and I answer with it in mind.";
const TEAMS_GUIDANCE: &str = "You are answering in Microsoft Teams. Keep it short. Use only bold, italics, lists and links from Markdown; no tables or headings.";

async fn answer_in_thread(store: &Store, config: &TeamsConfig, a: &Json, text: &str) -> anyhow::Result<()> {
    let service = a["serviceUrl"].as_str().unwrap_or_default();
    let conv = a["conversation"]["id"].as_str().unwrap_or_default();
    send_to_conversation(store, config, service, conv, a["id"].as_str(), text).await.map(|_| ())
}

/// The message's text without the bot's mention, tags and entities.
pub fn clean_text(a: &Json) -> String {
    let mut text = a["text"].as_str().unwrap_or_default().to_string();
    let bot = a["recipient"]["id"].as_str().unwrap_or_default();
    for e in a["entities"].as_array().into_iter().flatten() {
        if e["type"] == "mention" && e["mentioned"]["id"].as_str() == Some(bot)
            && let Some(t) = e["text"].as_str()
        {
            text = text.replace(t, "");
        }
    }
    // Any other markup Teams sent (`<at>`, `<p>`): keep the words.
    let mut out = String::new();
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The Tangent person behind a Teams sender: (user, confirmed link). A linked account first,
/// else a person whose email Microsoft Graph reports (remembered as an unconfirmed link). Only a
/// confirmed link lets the bot act as the person (`bot`).
async fn who(store: &Store, config: &TeamsConfig, tenant: &str, aad: &str) -> Option<(String, bool)> {
    if aad.is_empty() {
        return None;
    }
    let linked: Option<(String, bool)> = store
        .with_conn(|c| {
            c.query_row(
                "SELECT cu.user_id, cu.confirmed FROM chat_users cu JOIN users u ON u.id = cu.user_id WHERE cu.provider = 'teams' AND cu.workspace_id = ?1 AND cu.external_user_id = ?2 AND u.active = 1 AND u.kind = 'person'",
                params![tenant, aad],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        })
        .ok()
        .flatten();
    if linked.is_some() {
        return linked;
    }
    let token = graph_app_token(store, config, tenant).await.ok()?;
    let me = graph_get(store, config, &token, &format!("/users/{}", seg(aad))).await.ok()?;
    let emails: Vec<String> = [me["mail"].as_str(), me["userPrincipalName"].as_str()].into_iter().flatten().map(str::to_string).collect();
    for email in emails {
        let found: Option<String> = store
            .with_conn(|c| c.query_row("SELECT id FROM users WHERE lower(email) = lower(?1) AND kind = 'person' AND active = 1", [&email], |r| r.get(0)).optional())
            .ok()
            .flatten();
        if let Some(user) = found {
            let now = now_ts(store);
            let _ = store.with_conn(|c| {
                c.execute(
                    "INSERT OR IGNORE INTO chat_users (provider, workspace_id, external_user_id, user_id, confirmed, dm, created_at) VALUES ('teams', ?1, ?2, ?3, 0, 0, ?4)",
                    params![tenant, aad, user, now],
                )
            });
            return Some((user, false));
        }
    }
    None
}

/// The project a Teams channel is connected to, if any: (id, name, team ids).
fn channel_project(c: &Connection, tenant: &str, conversation: &str) -> Option<Json> {
    let channel = conversation.split(";messageid=").next().unwrap_or(conversation);
    let id: String = c
        .query_row(
            "SELECT target_id FROM chat_subscriptions WHERE provider = 'teams' AND workspace_id = ?1 AND channel_id = ?2 AND target_kind = 'project' ORDER BY created_at LIMIT 1",
            params![tenant, channel],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()?;
    crate::store::read_row(c, &crate::schema::PROJECTS, &id).ok().flatten().filter(|p| p["deleted_at"].is_null())
}

fn access_of(c: &Connection, user: &str) -> rusqlite::Result<crate::access::Access> {
    if user == TEAMS_USER_ID { crate::access::Access::outsider(c) } else { crate::access::Access::for_user(c, user) }
}

fn visible_teams(c: &Connection, user: &str) -> Vec<(String, String, String)> {
    let Ok(access) = access_of(c, user) else { return vec![] };
    c.prepare("SELECT id, key, name FROM teams WHERE archived_at IS NULL ORDER BY name")
        .or_else(|_| c.prepare("SELECT id, key, name FROM teams ORDER BY name"))
        .and_then(|mut s| s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).map(|it| it.filter_map(Result::ok).filter(|(id, _, _)| access.sees_team(id)).collect()))
        .unwrap_or_default()
}

fn sees_project(c: &Connection, user: &str, project: &str) -> bool {
    let Ok(access) = access_of(c, user) else { return false };
    crate::targets::target_scope(c, &crate::targets::Target::Project(project.into())).map(|s| access.sees(&s)).unwrap_or(false)
}

/// A link to the Teams message, for the issue it was filed from.
fn message_link(a: &Json) -> String {
    let conv = a["conversation"]["id"].as_str().unwrap_or_default();
    let channel = a["channelData"]["channel"]["id"].as_str().unwrap_or(conv.split(";messageid=").next().unwrap_or(conv));
    let id = a["id"].as_str().unwrap_or_default();
    format!("https://teams.microsoft.com/l/message/{}/{}?tenantId={}", seg(channel), seg(id), seg(&tenant_of(a)))
}

/// Split a leading team key off `rest`: (team, the remaining text).
fn team_and_text(teams: &[(String, String, String)], rest: &str, fallback: Option<String>) -> (Option<String>, String) {
    let (first, tail) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(a, b)| (a, b.trim()));
    match teams.iter().find(|(_, key, _)| key.eq_ignore_ascii_case(first.trim_end_matches(':'))) {
        Some((id, _, _)) if !tail.is_empty() => (Some(id.clone()), tail.to_string()),
        _ => (fallback.filter(|f| teams.iter().any(|(id, _, _)| id == f)).or_else(|| teams.first().map(|t| t.0.clone())), rest.to_string()),
    }
}

/// What a message to the bot asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Ask {
    Help,
    Issue(String),
    Project(String),
    Question(String),
}

pub fn parse_ask(text: &str) -> Ask {
    let t = text.trim();
    let lower = t.to_ascii_lowercase();
    if lower.is_empty() || lower == "help" || lower == "?" {
        return Ask::Help;
    }
    for p in ["create an issue", "create issue", "new issue", "file an issue", "file issue", "issue", "file"] {
        if lower == p || lower.starts_with(&format!("{p} ")) || lower.starts_with(&format!("{p}:")) {
            return Ask::Issue(t[p.len()..].trim_start_matches(':').trim().to_string());
        }
    }
    for p in ["create a project", "create project", "new project", "project"] {
        if lower == p || lower.starts_with(&format!("{p} ")) || lower.starts_with(&format!("{p}:")) {
            return Ask::Project(t[p.len()..].trim_start_matches(':').trim().to_string());
        }
    }
    Ask::Question(t.to_string())
}

fn issue_url(base: &str, ident: &str) -> String {
    format!("{}/issue/{ident}", base.trim_end_matches('/'))
}

/// Unknown membership, group chats and shared channels retain only the non-code agent.
async fn internal_code_channel(store: &Store, cfg: &TeamsConfig, tenant: &str, a: &Json) -> bool {
    match a["conversation"]["conversationType"].as_str() {
        Some("personal") => true,
        Some("channel") => {
            let team = &a["channelData"]["team"];
            let Some(group) = team["aadGroupId"].as_str().or(team["id"].as_str()) else { return false };
            let Some(channel) = a["channelData"]["channel"]["id"].as_str() else { return false };
            let Ok(token) = graph_app_token(store, cfg, tenant).await else { return false };
            let path = format!("/teams/{}/channels/{}", seg(group), seg(channel));
            graph_get(store, cfg, &token, &path).await.is_ok_and(|ch| matches!(ch["membershipType"].as_str(), Some("standard" | "private")))
        }
        _ => false,
    }
}

/// A message for the bot: create an issue or a project, or answer a question.
async fn bot(store: &Arc<Store>, config: &Arc<crate::compat::Config>, a: &Json) -> anyhow::Result<()> {
    let cfg = &config.teams;
    let tenant = tenant_of(a);
    let text = clean_text(a);
    let ask = parse_ask(&text);
    if ask == Ask::Help {
        return answer_in_thread(store, cfg, a, HELP).await;
    }
    let aad = a["from"]["aadObjectId"].as_str().unwrap_or_default();
    let Some((person, confirmed)) = who(store, cfg, &tenant, aad).await else {
        return answer_in_thread(store, cfg, a, NOT_A_MEMBER).await;
    };
    // Only a confirmed link (the person connected their Microsoft account, INT-25) lets the bot act
    // as them. An email match in some connected tenant is not proof: then the bot files as itself,
    // with public teams only, naming who asked ("<name> via Microsoft Teams").
    let (user, created_as) = if confirmed {
        (person, None)
    } else {
        store.ensure_system_user(TEAMS_USER_ID, "Microsoft Teams", "#5B5BD6")?;
        let name: String = store.with_conn(|c| c.query_row("SELECT name FROM users WHERE id = ?1", [&person], |r| r.get(0))).unwrap_or_else(|_| a["from"]["name"].as_str().unwrap_or("Someone").to_string());
        (TEAMS_USER_ID.to_string(), Some(name))
    };
    let conv = a["conversation"]["id"].as_str().unwrap_or_default();
    let project = store.with_conn(|c| channel_project(c, &tenant, a["channelData"]["channel"]["id"].as_str().unwrap_or(conv)));
    let project = project.filter(|p| store.with_conn(|c| sees_project(c, &user, p["id"].as_str().unwrap_or_default())));
    let project_team: Option<String> = project.as_ref().and_then(|p| p["lead_team_id"].as_str().map(str::to_string).or_else(|| p["team_ids"][0].as_str().map(str::to_string)));
    let base = &config.public_url;
    match ask {
        Ask::Help => unreachable!(),
        Ask::Issue(rest) => {
            let teams = store.with_conn(|c| visible_teams(c, &user));
            let (team, title) = team_and_text(&teams, &rest, project_team.clone());
            let Some(team) = team else { return answer_in_thread(store, cfg, a, "There's no team I can file into for you.").await };
            if title.trim().is_empty() {
                return answer_in_thread(store, cfg, a, "Tell me what to call it, such as `create issue Printer jams`.").await;
            }
            let link = message_link(a);
            let id = uuid::Uuid::new_v4().to_string();
            let mut data = Map::new();
            data.insert("team_id".into(), json!(team));
            data.insert("title".into(), json!(title.chars().take(200).collect::<String>()));
            data.insert("description".into(), json!(format!("Filed from [a Microsoft Teams conversation]({link}).")));
            if let Some(p) = project.as_ref().filter(|p| p["team_ids"].as_array().is_some_and(|t| t.iter().any(|x| x == team.as_str())) || project_team.as_deref() == Some(team.as_str())) {
                data.insert("project_id".into(), p["id"].clone());
            }
            store
                .mutate_connector(&user, CLIENT_ID, &[Mutation { mutation_id: None, entity: "issues".into(), id: id.clone(), kind: "create".into(), data }])
                .map_err(|e| anyhow::anyhow!(e.message))?;
            if let Some(name) = &created_as {
                crate::chat::actions::set_created_as_by(store, TEAMS_USER_ID, &crate::schema::ISSUES, &id, &json!({ "name": name }))?;
            }
            let (ident, in_project) = store.with_conn(|c| -> rusqlite::Result<(String, Option<String>)> {
                let row = crate::store::read_row(c, &crate::schema::ISSUES, &id)?.unwrap_or(Json::Null);
                let p = row["project_id"].as_str().and_then(|p| crate::store::read_row(c, &crate::schema::PROJECTS, p).ok().flatten()).and_then(|p| p["name"].as_str().map(str::to_string));
                Ok((crate::lookup::identifier(c, &row), p))
            })?;
            let author = a["from"]["name"].as_str().map(str::to_string);
            let channel = a["channelData"]["channel"]["name"].as_str().map(str::to_string);
            let _ = upsert(
                store,
                &user,
                Some(CLIENT_ID),
                &ExternalLink {
                    issue_id: id,
                    source: PROVIDER.into(),
                    external_id: format!("{}/{}", conv.split(";messageid=").next().unwrap_or(conv), a["id"].as_str().unwrap_or_default()),
                    url: link,
                    title: Some(match &author {
                        Some(n) => format!("Teams message from {n}"),
                        None => "Teams message".into(),
                    }),
                    subtitle: channel.map(|c| format!("#{c}")),
                    metadata: Some(json!({ "conversation": conv, "message": a["id"], "tenant": tenant })),
                },
            );
            let place = in_project.map(|p| format!(" in project **{p}**")).unwrap_or_default();
            answer_in_thread(store, cfg, a, &format!("Created [{ident} {}]({}){place}.", title.replace(['[', ']'], ""), issue_url(base, &ident))).await
        }
        Ask::Project(rest) => {
            let teams = store.with_conn(|c| visible_teams(c, &user));
            let (team, name) = team_and_text(&teams, &rest, project_team);
            let Some(team) = team else { return answer_in_thread(store, cfg, a, "There's no team I can start a project in for you.").await };
            if name.trim().is_empty() {
                return answer_in_thread(store, cfg, a, "Tell me what to call it, such as `create project Mobile launch`.").await;
            }
            let id = uuid::Uuid::new_v4().to_string();
            let mut data = json!({ "name": name, "team_ids": [team], "lead_team_id": team }).as_object().cloned().unwrap_or_default();
            if let Some(n) = &created_as {
                data.insert("description".into(), json!(format!("Started from Microsoft Teams by {n}.")));
            }
            store
                .mutate_connector(&user, CLIENT_ID, &[Mutation { mutation_id: None, entity: "projects".into(), id: id.clone(), kind: "create".into(), data }])
                .map_err(|e| anyhow::anyhow!(e.message))?;
            let key = store.with_conn(|c| crate::store::read_row(c, &crate::schema::PROJECTS, &id).ok().flatten()).and_then(|p| p["identifier"].as_str().map(str::to_string)).unwrap_or(id);
            answer_in_thread(store, cfg, a, &format!("Created project [{}]({}/project/{key}).", name.replace(['[', ']'], ""), base.trim_end_matches('/'))).await
        }
        Ask::Question(q) => {
            if !confirmed {
                return answer_in_thread(store, cfg, a, LINK_FIRST).await;
            }
            let mut guidance = TEAMS_GUIDANCE.to_string();
            if let Some(p) = &project {
                let key = p["identifier"].as_str().or(p["id"].as_str()).unwrap_or_default();
                guidance.push_str(&format!(
                    " This Teams channel is connected to the project \"{}\" ({}/project/{key}); \"this project\" and unspecified questions are about it.",
                    p["name"].as_str().unwrap_or_default(),
                    base.trim_end_matches('/')
                ));
            }
            let surface = crate::agent::code::Surface::Teams;
            let code = (crate::agent::code::enabled(store, &user, surface) && internal_code_channel(store, cfg, &tenant, a).await).then_some(surface);
            let answer = match crate::agent::ask_in(store, base, &user, &q, Some(&guidance), code).await {
                Ok(t) => t,
                Err(crate::agent::TurnError::Refused(_, m)) => m,
                Err(crate::agent::TurnError::Model(m)) => format!("I couldn't answer that: {m}"),
            };
            let kind = a["conversation"]["conversationType"].as_str().unwrap_or("personal");
            if kind == "personal" {
                return answer_in_thread(store, cfg, a, &answer).await;
            }
            // In a channel or group chat the answer goes to the asker alone: it may draw on
            // teams others there can't see.
            let service = a["serviceUrl"].as_str().unwrap_or_default();
            let body = json!({
                "isGroup": false,
                "bot": { "id": a["recipient"]["id"] },
                "members": [{ "id": a["from"]["id"] }],
                "tenantId": tenant,
                "channelData": { "tenant": { "id": tenant } },
            });
            let chat = create_conversation(store, cfg, service, &body).await?;
            send_to_conversation(store, cfg, service, &chat, None, &answer).await?;
            answer_in_thread(store, cfg, a, "I sent you my answer in a private chat.").await
        }
    }
}

// ---- consent and sign-in ---------------------------------------------------------------------------

fn redirect_uri(config: &crate::compat::Config) -> String {
    format!("{}/api/teams/oauth/callback", config.public_url)
}

fn new_state(store: &Store, user: &str, personal: bool) -> rusqlite::Result<String> {
    let state = uuid::Uuid::new_v4().simple().to_string();
    let now = store.now_ms();
    store.with_conn(|c| {
        c.execute("DELETE FROM chat_oauth_states WHERE created_at_ms < ?1", [now - STATE_TTL_MS])?;
        c.execute("INSERT INTO chat_oauth_states (state, provider, user_id, personal, created_at_ms) VALUES (?1, 'teams', ?2, ?3, ?4)", params![state, user, personal, now])
    })?;
    Ok(state)
}

/// The Microsoft page where a tenant admin grants the app consent for the whole tenant.
pub fn consent_url(config: &crate::compat::Config, state: &str) -> String {
    let t = &config.teams;
    let q = [
        ("client_id", t.app_id.clone().unwrap_or_default()),
        ("scope", "https://graph.microsoft.com/.default".to_string()),
        ("redirect_uri", redirect_uri(config)),
        ("state", state.to_string()),
    ];
    format!("{}/organizations/v2.0/adminconsent?{}", t.login_url, serde_urlencoded::to_string(q).unwrap_or_default())
}

/// The Microsoft sign-in page that links a person's own account.
pub fn personal_url(config: &crate::compat::Config, state: &str) -> String {
    let t = &config.teams;
    let q = [
        ("client_id", t.app_id.clone().unwrap_or_default()),
        ("response_type", "code".to_string()),
        ("redirect_uri", redirect_uri(config)),
        ("response_mode", "query".to_string()),
        ("scope", USER_SCOPES.to_string()),
        ("state", state.to_string()),
    ];
    format!("{}/organizations/oauth2/v2.0/authorize?{}", t.login_url, serde_urlencoded::to_string(q).unwrap_or_default())
}

/// `POST /api/teams/install`: the admin consent page that connects a tenant (another one, when
/// one is connected already).
pub async fn start_install(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = configured(&st) {
        return r;
    }
    match new_state(&st.store, &user, false) {
        Ok(state) => reply(StatusCode::OK, json!({ "url": consent_url(&st.config, &state), "another": st.store.with_conn(|c| !tenants(c).is_empty()) })),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /api/teams/connect`: the sign-in page that links my Microsoft account.
pub async fn start_personal(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = configured(&st) {
        return r;
    }
    if st.store.with_conn(|c| tenants(c).is_empty()) {
        return err(StatusCode::CONFLICT, "No Microsoft tenant is connected yet: an admin connects one first");
    }
    match new_state(&st.store, &user, true) {
        Ok(state) => reply(StatusCode::OK, json!({ "url": personal_url(&st.config, &state) })),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(serde::Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
    tenant: Option<String>,
    admin_consent: Option<String>,
}

/// `GET /api/teams/oauth/callback`: back from admin consent (a tenant) or a person's sign-in.
pub async fn oauth_callback(State(st): State<CompatState>, Query(q): Query<Callback>) -> Response {
    const FAIL: &str = "Microsoft Teams was not connected";
    let now = st.store.now_ms();
    let Some(state) = q.state.as_deref() else { return page(FAIL, "The link is missing its state. Start again from Tangent's settings.") };
    let row: Option<(String, bool, i64)> = st
        .store
        .with_conn(|c| c.query_row("SELECT user_id, personal, created_at_ms FROM chat_oauth_states WHERE state = ?1 AND provider = 'teams'", [state], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional())
        .ok()
        .flatten();
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM chat_oauth_states WHERE state = ?1", [state]));
    let Some((user, personal, _)) = row.filter(|r| now - r.2 <= STATE_TTL_MS) else {
        return page(FAIL, "This link has expired or was already used. Start again from Tangent's settings.");
    };
    if let Some(e) = q.error {
        return page(FAIL, &format!("Microsoft said: {}.", q.error_description.unwrap_or(e)));
    }
    let result = if personal { link_account(&st, &user, q.code.as_deref()).await } else { connect_tenant(&st, &user, q.tenant.as_deref(), q.admin_consent.as_deref()).await };
    match result {
        Ok(text) => page(if personal { "Microsoft account connected" } else { "Microsoft Teams connected" }, &text),
        Err(e) => page(if personal { "Your Microsoft account was not connected" } else { FAIL }, &e.to_string()),
    }
}

async fn connect_tenant(st: &CompatState, user: &str, tenant: Option<&str>, consent: Option<&str>) -> anyhow::Result<String> {
    anyhow::ensure!(consent.is_some_and(|c| c.eq_ignore_ascii_case("true")), "Consent wasn't granted for the tenant.");
    let tenant = tenant.filter(|t| !t.is_empty()).ok_or_else(|| anyhow::anyhow!("Microsoft named no tenant"))?.to_string();
    anyhow::ensure!(st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", user)).unwrap_or(false), "Your role cannot manage integrations in this workspace.");
    // The tenant's name, read with the app's own access (which the consent just granted).
    let token = graph_app_token(&st.store, &st.config.teams, &tenant).await?;
    let org = graph_get(&st.store, &st.config.teams, &token, "/organization").await?;
    let name = org["value"][0]["displayName"].as_str().map(str::to_string);
    let connection = crate::connections::save(&st.store, &crate::connections::NewConnection { provider: PROVIDER, user_id: None, account: Some(&tenant), credentials: &json!({ "tenant": tenant }), created_by: user })?;
    let now = now_ts(&st.store);
    st.store.with_conn(|c| {
        c.execute("UPDATE integration_connections SET status = 'active' WHERE id = ?1", [&connection])?;
        c.execute(
            "INSERT INTO chat_installs (id, provider, workspace_id, workspace_name, connection_id, installed_by, unfurls, created_at, updated_at)
             VALUES (?1, 'teams', ?2, ?3, ?4, ?5, 0, ?6, ?6)
             ON CONFLICT(provider, workspace_id) DO UPDATE SET workspace_name = excluded.workspace_name, connection_id = excluded.connection_id, updated_at = excluded.updated_at",
            params![uuid::Uuid::new_v4().to_string(), tenant, name, connection, user, now],
        )
    })?;
    Ok(format!(
        "Tangent is connected to {}. A Teams admin can now add the Tangent app to your teams (download the app package from Tangent's settings and upload it in the Teams admin center).",
        name.as_deref().unwrap_or("your Microsoft tenant")
    ))
}

/// The claims of a JWT received directly from the token endpoint (over TLS, so its signature
/// need not be checked again).
fn claims_of(jwt: &str) -> Json {
    jwt.split('.').nth(1).and_then(unb64url).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Json::Null)
}

async fn link_account(st: &CompatState, user: &str, code: Option<&str>) -> anyhow::Result<String> {
    let code = code.ok_or_else(|| anyhow::anyhow!("Microsoft sent no code."))?;
    let t = &st.config.teams;
    let redirect = redirect_uri(&st.config);
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", t.app_id.as_deref().unwrap_or_default()),
        ("client_secret", t.app_password.as_deref().unwrap_or_default()),
        ("code", code),
        ("redirect_uri", redirect.as_str()),
        ("scope", USER_SCOPES),
    ];
    let url = format!("{}/organizations/oauth2/v2.0/token", t.login_url);
    let body = serde_urlencoded::to_string(form).unwrap_or_default();
    let res = crate::outbound::send(&st.store, None, &[], || http().post(&url).header("content-type", "application/x-www-form-urlencoded").body(body.clone())).await.map_err(|e| anyhow::anyhow!("Microsoft sign-in: {e}"))?;
    let out: Json = read_json(res).await;
    let access = out["access_token"].as_str().ok_or_else(|| anyhow::anyhow!("Microsoft returned no access token"))?.to_string();
    let claims = claims_of(out["id_token"].as_str().unwrap_or_default());
    let me = graph_get(&st.store, t, &access, "/me").await?;
    let oid = me["id"].as_str().or(claims["oid"].as_str()).ok_or_else(|| anyhow::anyhow!("Microsoft named no account"))?.to_string();
    let tenant = claims["tid"].as_str().ok_or_else(|| anyhow::anyhow!("Microsoft named no tenant"))?.to_string();
    anyhow::ensure!(st.store.with_conn(|c| tenant_connected(c, &tenant)), "Tangent isn't connected to that Microsoft tenant yet. Ask an admin to connect it first.");
    let now = st.store.now_ms();
    let creds = json!({
        "access_token": access,
        "refresh_token": out["refresh_token"],
        "expires_at_ms": now + out["expires_in"].as_i64().unwrap_or(3600) * 1000,
        "tenant": tenant,
    });
    // One Microsoft account, from one tenant, per person.
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM integration_connections WHERE provider = 'teams' AND user_id = ?1", [user]));
    crate::connections::save(&st.store, &crate::connections::NewConnection { provider: PROVIDER, user_id: Some(user), account: Some(&oid), credentials: &creds, created_by: user })?;
    let ts = crate::time::format_ts(now);
    st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute("DELETE FROM chat_users WHERE provider = 'teams' AND user_id = ?1", [user])?;
        c.execute(
            "INSERT INTO chat_users (provider, workspace_id, external_user_id, user_id, confirmed, dm, created_at) VALUES ('teams', ?1, ?2, ?3, 1, 0, ?4)
             ON CONFLICT(provider, workspace_id, external_user_id) DO UPDATE SET user_id = excluded.user_id, confirmed = 1",
            params![tenant, oid, user, ts],
        )?;
        Ok(())
    })?;
    let name = me["displayName"].as_str().or(me["userPrincipalName"].as_str()).unwrap_or("Your Microsoft account");
    Ok(format!("{name} is connected to Tangent. In Teams, the Tangent bot now knows you and acts as you."))
}

// ---- settings API --------------------------------------------------------------------------------

fn my_link(c: &Connection, user: &str) -> Json {
    let row: Option<(String, String, bool)> = c
        .query_row("SELECT workspace_id, external_user_id, confirmed FROM chat_users WHERE provider = 'teams' AND user_id = ?1 ORDER BY confirmed DESC LIMIT 1", [user], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .ok()
        .flatten();
    let Some((tenant, oid, confirmed)) = row else { return json!({ "linked": false }) };
    let account: Option<String> = c.query_row("SELECT account FROM integration_connections WHERE provider = 'teams' AND user_id = ?1", [user], |r| r.get(0)).optional().ok().flatten();
    let tenant_name: Option<String> = c.query_row("SELECT workspace_name FROM chat_installs WHERE provider = 'teams' AND workspace_id = ?1", [&tenant], |r| r.get(0)).optional().ok().flatten();
    json!({ "linked": confirmed, "matched_by_email": !confirmed, "tenant_id": tenant, "tenant_name": tenant_name, "account_id": account.unwrap_or(oid) })
}

fn project_channels_json(c: &Connection, user: &str, project: Option<&str>) -> Vec<Json> {
    let Ok(mut stmt) = c.prepare(
        "SELECT s.id, s.workspace_id, s.target_id, s.channel_id, s.channel_name, s.created_by, s.created_at, tc.team_name, tc.team_id
         FROM chat_subscriptions s LEFT JOIN teams_channels tc ON tc.tenant_id = s.workspace_id AND tc.channel_id = s.channel_id
         WHERE s.provider = 'teams' AND s.target_kind = 'project' AND (?1 IS NULL OR s.target_id = ?1) ORDER BY s.created_at",
    ) else {
        return vec![];
    };
    let rows: Vec<(String, String, String, String, Option<String>, Option<String>, String, Option<String>, Option<String>)> = stmt
        .query_map([project], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)))
        .map(|it| it.filter_map(Result::ok).collect())
        .unwrap_or_default();
    rows.into_iter()
        .filter(|r| sees_project(c, user, &r.2))
        .map(|(id, tenant, project, channel, channel_name, by, at, team_name, team_id)| {
            let p = crate::store::read_row(c, &crate::schema::PROJECTS, &project).ok().flatten().unwrap_or(Json::Null);
            let by_name: Option<String> = by.as_deref().and_then(|b| c.query_row("SELECT name FROM users WHERE id = ?1", [b], |r| r.get(0)).optional().ok().flatten());
            json!({
                "id": id, "tenant_id": tenant, "project_id": project, "project_name": p["name"], "channel_id": channel,
                "channel_name": channel_name, "team_id": team_id, "team_name": team_name, "created_by": by, "created_by_name": by_name, "created_at": at,
            })
        })
        .collect()
}

/// `GET /api/teams`: what Settings › Integrations › Microsoft Teams shows.
pub async fn status(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let base = st.config.public_url.clone();
    let out = st.store.with_conn(|c| {
        let tenants: Vec<Json> = tenants(c)
            .into_iter()
            .map(|(id, name, by, at)| {
                let by_name: Option<String> = by.as_deref().and_then(|b| c.query_row("SELECT name FROM users WHERE id = ?1", [b], |r| r.get(0)).optional().ok().flatten());
                let teams: Vec<Json> = c
                    .prepare("SELECT DISTINCT team_id, team_name FROM teams_conversations WHERE tenant_id = ?1 AND team_id IS NOT NULL ORDER BY team_name")
                    .and_then(|mut s| s.query_map([&id], |r| Ok(json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, Option<String>>(1)? }))).map(|it| it.filter_map(Result::ok).collect()))
                    .unwrap_or_default();
                let chats: i64 = c.query_row("SELECT COUNT(*) FROM teams_conversations WHERE tenant_id = ?1 AND team_id IS NULL", [&id], |r| r.get(0)).unwrap_or(0);
                json!({ "tenant_id": id, "name": name, "connected_by": by, "connected_by_name": by_name, "connected_at": at, "teams": teams, "chats": chats })
            })
            .collect();
        json!({
            "configured": st.config.teams.configured(),
            "can_manage": crate::members::allowed(c, "manage_integrations", &user).unwrap_or(false),
            "tenants": tenants,
            "me": my_link(c, &user),
            "project_channels": project_channels_json(c, &user, None),
            "messaging_endpoint": format!("{base}/api/teams/messages"),
            "redirect_uri": format!("{base}/api/teams/oauth/callback"),
            "app_package_url": format!("{base}/api/teams/app-package"),
        })
    });
    reply(StatusCode::OK, out)
}

#[derive(serde::Deserialize, Default)]
pub struct TenantQuery {
    tenant_id: Option<String>,
}

/// `DELETE /api/teams/install?tenant_id=`: disconnect a tenant (its project channels and linked
/// accounts go with it).
pub async fn disconnect_tenant(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<TenantQuery>) -> Response {
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    // Name the tenant: never "the first one" by leaving it out (wave 30 fix).
    let Some(tenant) = q.tenant_id.filter(|t| !t.is_empty()) else {
        return err(StatusCode::BAD_REQUEST, "name the Microsoft tenant to disconnect (tenant_id)");
    };
    let n = st.store.with_conn(|c| -> rusqlite::Result<usize> {
        let conn: Option<Option<String>> = c.query_row("SELECT connection_id FROM chat_installs WHERE provider = 'teams' AND workspace_id = ?1", [&tenant], |r| r.get(0)).optional()?;
        let Some(conn) = conn else { return Ok(0) };
        if let Some(id) = conn {
            c.execute("UPDATE integration_connections SET status = 'disconnected', updated_at = ?2 WHERE id = ?1", params![id, crate::store::now()])?;
        }
        c.execute("DELETE FROM chat_installs WHERE provider = 'teams' AND workspace_id = ?1", [&tenant])?;
        c.execute("DELETE FROM chat_subscriptions WHERE provider = 'teams' AND workspace_id = ?1", [&tenant])?;
        // People's stored Microsoft tokens from that tenant go too.
        c.execute(
            "DELETE FROM integration_connections WHERE provider = 'teams' AND user_id IN (SELECT user_id FROM chat_users WHERE provider = 'teams' AND workspace_id = ?1 AND confirmed = 1)",
            [&tenant],
        )?;
        c.execute("DELETE FROM chat_users WHERE provider = 'teams' AND workspace_id = ?1", [&tenant])?;
        c.execute("DELETE FROM teams_conversations WHERE tenant_id = ?1", [&tenant])?;
        Ok(1)
    });
    match n {
        Ok(0) => err(StatusCode::NOT_FOUND, format!("Microsoft tenant {tenant} isn't connected")),
        Ok(_) => reply(StatusCode::OK, json!({ "ok": true, "tenant_id": tenant })),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `DELETE /api/teams/me`: unlink my Microsoft account.
pub async fn unlink_me(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let _ = st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute("DELETE FROM chat_users WHERE provider = 'teams' AND user_id = ?1", [&user])?;
        c.execute("DELETE FROM integration_connections WHERE provider = 'teams' AND user_id = ?1", [&user])?;
        Ok(())
    });
    reply(StatusCode::OK, json!({ "ok": true }))
}

/// My delegated Graph token, refreshed when it is about to expire.
async fn my_token(st: &CompatState, user: &str) -> anyhow::Result<String> {
    let id: Option<String> = st.store.with_conn(|c| c.query_row("SELECT id FROM integration_connections WHERE provider = 'teams' AND user_id = ?1", [user], |r| r.get(0)).optional())?;
    let id = id.ok_or_else(|| anyhow::anyhow!("Connect your Microsoft account first"))?;
    let creds = crate::connections::credentials(&st.store, &id)?.ok_or_else(|| anyhow::anyhow!("Connect your Microsoft account first"))?;
    let now = st.store.now_ms();
    if creds["expires_at_ms"].as_i64().unwrap_or(0) - 60_000 > now {
        return Ok(creds["access_token"].as_str().unwrap_or_default().to_string());
    }
    let refresh = creds["refresh_token"].as_str().ok_or_else(|| anyhow::anyhow!("Your Microsoft sign-in expired: connect your account again"))?;
    let t = &st.config.teams;
    let form = [
        ("grant_type", "refresh_token"),
        ("client_id", t.app_id.as_deref().unwrap_or_default()),
        ("client_secret", t.app_password.as_deref().unwrap_or_default()),
        ("refresh_token", refresh),
        ("scope", USER_SCOPES),
    ];
    let url = format!("{}/organizations/oauth2/v2.0/token", t.login_url);
    let body = serde_urlencoded::to_string(form).unwrap_or_default();
    let res = crate::outbound::send(&st.store, Some(&id), &[], || http().post(&url).header("content-type", "application/x-www-form-urlencoded").body(body.clone())).await.map_err(|e| anyhow::anyhow!("Microsoft sign-in: {e}"))?;
    let out: Json = read_json(res).await;
    let access = out["access_token"].as_str().ok_or_else(|| anyhow::anyhow!("Your Microsoft sign-in expired: connect your account again"))?.to_string();
    let mut next = creds.clone();
    next["access_token"] = json!(access);
    if out["refresh_token"].is_string() {
        next["refresh_token"] = out["refresh_token"].clone();
    }
    next["expires_at_ms"] = json!(now + out["expires_in"].as_i64().unwrap_or(3600) * 1000);
    let account: Option<String> = st.store.with_conn(|c| c.query_row("SELECT account FROM integration_connections WHERE id = ?1", [&id], |r| r.get(0)).optional())?.flatten();
    crate::connections::save(&st.store, &crate::connections::NewConnection { provider: PROVIDER, user_id: Some(user), account: account.as_deref(), credentials: &next, created_by: user })?;
    Ok(access)
}

/// Channels of the teams I belong to that a project can be connected to (not shared channels).
async fn my_channels(st: &CompatState, user: &str) -> anyhow::Result<(String, Vec<Json>)> {
    let link = st.store.with_conn(|c| my_link(c, user));
    anyhow::ensure!(link["linked"] == true, "Connect your Microsoft account first");
    let tenant = link["tenant_id"].as_str().unwrap_or_default().to_string();
    let token = my_token(st, user).await?;
    let t = &st.config.teams;
    let teams = graph_get(&st.store, t, &token, "/me/joinedTeams").await?;
    let mut out = vec![];
    for team in teams["value"].as_array().into_iter().flatten() {
        let Some(team_id) = team["id"].as_str() else { continue };
        let chans = graph_get(&st.store, t, &token, &format!("/teams/{}/channels", seg(team_id))).await?;
        for ch in chans["value"].as_array().into_iter().flatten() {
            if ch["membershipType"] == "shared" {
                continue;
            }
            out.push(json!({
                "team_id": team_id, "team_name": team["displayName"], "channel_id": ch["id"], "channel_name": ch["displayName"],
                "membership": ch["membershipType"].as_str().unwrap_or("standard"),
            }));
        }
    }
    Ok((tenant, out))
}

/// `GET /api/teams/channels`: channels I can connect a project to.
pub async fn channels(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match my_channels(&st, &user).await {
        Ok((tenant, channels)) => reply(StatusCode::OK, json!({ "tenant_id": tenant, "channels": channels })),
        Err(e) if e.to_string().starts_with("Connect") => err(StatusCode::CONFLICT, e.to_string()),
        Err(e) => err(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

#[derive(serde::Deserialize, Default)]
pub struct ProjectQuery {
    project_id: Option<String>,
}

pub async fn list_project_channels(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<ProjectQuery>) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let rows = st.store.with_conn(|c| project_channels_json(c, &user, q.project_id.as_deref()));
    reply(StatusCode::OK, json!({ "project_channels": rows }))
}

/// `POST /api/teams/project-channels` `{project_id, channel_id}`: post the project's updates to
/// a Teams channel I can see.
pub async fn save_project_channel(State(st): State<CompatState>, headers: HeaderMap, axum::Json(body): axum::Json<Json>) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let project = body["project_id"].as_str().unwrap_or_default().to_string();
    let channel = body["channel_id"].as_str().unwrap_or_default().to_string();
    if !st.store.with_conn(|c| sees_project(c, &user, &project)) {
        return err(StatusCode::NOT_FOUND, "no such project");
    }
    let (tenant, mine) = match my_channels(&st, &user).await {
        Ok(x) => x,
        Err(e) if e.to_string().starts_with("Connect") => return err(StatusCode::CONFLICT, e.to_string()),
        Err(e) => return err(StatusCode::BAD_GATEWAY, e.to_string()),
    };
    let Some(ch) = mine.into_iter().find(|c| c["channel_id"] == channel.as_str()) else {
        return err(StatusCode::BAD_REQUEST, "Pick a channel of a team you belong to (shared channels can't be connected)");
    };
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_ts(&st.store);
    let name = ch["channel_name"].as_str().unwrap_or_default().to_string();
    let res = st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute(
            "INSERT INTO teams_channels (tenant_id, channel_id, team_id, team_name, channel_name) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(tenant_id, channel_id) DO UPDATE SET team_id = excluded.team_id, team_name = excluded.team_name, channel_name = excluded.channel_name",
            params![tenant, channel, ch["team_id"].as_str(), ch["team_name"].as_str(), name],
        )?;
        c.execute(
            "INSERT INTO chat_subscriptions (id, provider, workspace_id, target_kind, target_id, channel_id, channel_name, events, created_by, created_at)
             VALUES (?1, 'teams', ?2, 'project', ?3, ?4, ?5, '[\"project_update\"]', ?6, ?7)
             ON CONFLICT(provider, target_kind, target_id, channel_id) DO UPDATE SET channel_name = excluded.channel_name",
            params![id, tenant, project, channel, name, user, now],
        )?;
        Ok(())
    });
    if let Err(e) = res {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let rows = st.store.with_conn(|c| project_channels_json(c, &user, Some(&project)));
    reply(StatusCode::OK, json!({ "project_channels": rows }))
}

/// `DELETE /api/teams/project-channels/{id}`: by whoever connected it, or someone who manages
/// integrations.
pub async fn delete_project_channel(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let row: Option<(String, Option<String>)> = st
        .store
        .with_conn(|c| c.query_row("SELECT target_id, created_by FROM chat_subscriptions WHERE id = ?1 AND provider = 'teams'", [&id], |r| Ok((r.get(0)?, r.get(1)?))).optional())
        .ok()
        .flatten();
    let Some((project, by)) = row.filter(|r| st.store.with_conn(|c| sees_project(c, &user, &r.0))) else { return err(StatusCode::NOT_FOUND, "no such project channel") };
    let _ = project;
    if by.as_deref() != Some(user.as_str()) && !manages(&st, &user) {
        return err(StatusCode::FORBIDDEN, "only who connected it, or an admin, can remove it");
    }
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM chat_subscriptions WHERE id = ?1", [&id]));
    reply(StatusCode::OK, json!({ "ok": true }))
}

// ---- the Teams app package ---------------------------------------------------------------------------

/// The app manifest for this server: the bot is the Entra app, scoped to personal chats, group
/// chats and teams.
pub fn manifest(config: &crate::compat::Config) -> Json {
    let app = config.teams.app_id.clone().unwrap_or_default();
    let host = crate::store::external_links::host_of(&config.public_url).unwrap_or_default();
    let commands = json!([
        { "title": "create issue", "description": "File an issue: create issue <title>" },
        { "title": "create project", "description": "Start a project: create project <name>" },
        { "title": "help", "description": "What I can do" },
    ]);
    json!({
        "$schema": "https://developer.microsoft.com/en-us/json-schemas/teams/v1.17/MicrosoftTeams.schema.json",
        "manifestVersion": "1.17",
        "version": "1.0.0",
        "id": app,
        "developer": {
            "name": "Tangent",
            "websiteUrl": config.public_url,
            "privacyUrl": format!("{}/privacy", config.public_url),
            "termsOfUseUrl": format!("{}/terms", config.public_url),
        },
        "name": { "short": "Tangent", "full": "Tangent issue tracker" },
        "description": {
            "short": "File issues and projects, and ask about your work.",
            "full": "Mention Tangent in a channel or group chat, or message it directly, to file issues and start projects from the conversation and to ask questions about your work. Connect a project to a channel to post its updates there.",
        },
        "icons": { "color": "color.png", "outline": "outline.png" },
        "accentColor": "#5B5BD6",
        "bots": [{
            "botId": app,
            "scopes": ["personal", "team", "groupChat"],
            "supportsFiles": false,
            "isNotificationOnly": false,
            "commandLists": [{ "scopes": ["personal", "team", "groupChat"], "commands": commands }],
        }],
        "permissions": ["identity", "messageTeamMembers"],
        "validDomains": [host],
        "webApplicationInfo": { "id": app, "resource": format!("api://botid-{app}") },
    })
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// An RGBA PNG, stored without compression.
fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(((width * 4 + 1) * height) as usize);
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            raw.extend_from_slice(&pixel(x, y));
        }
    }
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push(if i + 1 == chunks.len() { 1 } else { 0 });
        z.extend_from_slice(&(c.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());
    let chunk = |out: &mut Vec<u8>, kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = width.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Tangent's mark: a ring and the line that touches it once.
fn mark(size: u32, x: u32, y: u32) -> bool {
    let s = size as f32;
    let (cx, cy, r) = (s * 0.5, s * 0.44, s * 0.26);
    let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
    let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
    let w = (s * 0.06).max(1.5);
    let ring = (d - r).abs() <= w / 2.0;
    let line_y = cy + r + w / 2.0;
    let line = (fy - line_y).abs() <= w / 2.0 && fx >= s * 0.16 && fx <= s * 0.84;
    ring || line
}

/// A zip of the given files, stored without compression.
fn zip(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![];
    let mut central = vec![];
    for (name, data) in files {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let header = |sig: u32, central: bool| {
            let mut h = sig.to_le_bytes().to_vec();
            if central {
                h.extend_from_slice(&20u16.to_le_bytes());
            }
            h.extend_from_slice(&20u16.to_le_bytes()); // version needed
            h.extend_from_slice(&0u16.to_le_bytes()); // flags
            h.extend_from_slice(&0u16.to_le_bytes()); // stored
            h.extend_from_slice(&0u16.to_le_bytes()); // time
            h.extend_from_slice(&0x21u16.to_le_bytes()); // 1980-01-01
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&(data.len() as u32).to_le_bytes());
            h.extend_from_slice(&(data.len() as u32).to_le_bytes());
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes()); // extra
            if central {
                h.extend_from_slice(&0u16.to_le_bytes()); // comment
                h.extend_from_slice(&0u16.to_le_bytes()); // disk
                h.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
                h.extend_from_slice(&0u32.to_le_bytes()); // external attributes
                h.extend_from_slice(&offset.to_le_bytes());
            }
            h.extend_from_slice(name.as_bytes());
            h
        };
        out.extend_from_slice(&header(0x0403_4b50, false));
        out.extend_from_slice(data);
        central.extend_from_slice(&header(0x0201_4b50, true));
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// The app package an admin uploads in the Teams admin center (or Teams › Apps › Manage your
/// apps › Upload an app): manifest.json and the two icons.
pub fn app_package_bytes(config: &crate::compat::Config) -> Vec<u8> {
    let manifest = serde_json::to_vec_pretty(&manifest(config)).unwrap_or_default();
    let color = png(192, 192, |x, y| if mark(192, x, y) { [255, 255, 255, 255] } else { [0x5B, 0x5B, 0xD6, 255] });
    let outline = png(32, 32, |x, y| if mark(32, x, y) { [255, 255, 255, 255] } else { [0, 0, 0, 0] });
    zip(&[("manifest.json", manifest), ("color.png", color), ("outline.png", outline)])
}

/// `GET /api/teams/app-package`: the Teams app for this server, as a zip.
pub async fn app_package(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = signed_in(&st, &headers) {
        return r;
    }
    if let Err(r) = configured(&st) {
        return r;
    }
    (
        StatusCode::OK,
        [("content-type", "application/zip"), ("content-disposition", "attachment; filename=\"tangent-teams-app.zip\"")],
        app_package_bytes(&st.config),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_are_parsed() {
        assert_eq!(parse_ask(""), Ask::Help);
        assert_eq!(parse_ask("help"), Ask::Help);
        assert_eq!(parse_ask("create issue Printer jams"), Ask::Issue("Printer jams".into()));
        assert_eq!(parse_ask("Create Issue: TNG Printer jams"), Ask::Issue("TNG Printer jams".into()));
        assert_eq!(parse_ask("create project Mobile launch"), Ask::Project("Mobile launch".into()));
        assert_eq!(parse_ask("what's blocking the launch?"), Ask::Question("what's blocking the launch?".into()));
        assert_eq!(parse_ask("issues assigned to me"), Ask::Question("issues assigned to me".into()));
    }

    #[test]
    fn mentions_and_markup_are_removed() {
        let a = json!({
            "text": "<at>Tangent</at> create issue&nbsp;Printer <b>jams</b>",
            "recipient": { "id": "28:bot" },
            "entities": [{ "type": "mention", "text": "<at>Tangent</at>", "mentioned": { "id": "28:bot", "name": "Tangent" } }],
        });
        assert_eq!(clean_text(&a), "create issue Printer jams");
    }

    #[test]
    fn crc_and_zip_are_well_formed() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
        let z = zip(&[("a.txt", b"hello".to_vec())]);
        assert_eq!(&z[..4], &[0x50, 0x4b, 0x03, 0x04]);
        assert_eq!(&z[z.len() - 22..z.len() - 18], &[0x50, 0x4b, 0x05, 0x06]);
        let p = png(2, 2, |_, _| [1, 2, 3, 4]);
        assert_eq!(&p[..8], b"\x89PNG\r\n\x1a\n");
    }
}
