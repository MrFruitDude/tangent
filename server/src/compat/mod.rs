//! Linear-compatible API: `POST /graphql` in Linear's schema, Linear-style API keys and OAuth2,
//! and Linear-shaped signed webhooks. Writes go through `Store::mutate`, the same path as
//! `/api/mutate`, so the native apps see them over sync. See docs/integrations/linear-compat.md.

pub mod agent_api;
pub mod analytics;
pub mod app_scopes;
pub mod apps;
pub mod customers;
pub mod db;
pub mod entities;
pub mod limits;
pub mod subscriptions;
pub mod support;
pub mod uploads;
pub mod filter;
pub mod keys;
pub mod model;
pub mod mutation;
pub mod oauth;
pub mod query;
pub mod releases;
pub mod resolve;
pub mod mentions;
pub mod rest_hooks;
pub mod schema;
pub mod triage_api;
pub mod webhooks;
pub mod webhook_streams;

use crate::store::Store;
use async_graphql::ErrorExtensions;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// Settings for the compatible API.
#[derive(Clone, Debug)]
pub struct Config {
    /// Base URL used in `Issue.url`, webhook payloads and the OAuth pages.
    pub public_url: String,
    /// Whether this server can send mail. Without it the sign-in pages ask for a token instead of
    /// offering a code that never arrives. Set from the sign-in settings (`api::router_full`).
    pub mail: bool,
    /// A shared public app directory chosen by this operator. Opened explicitly in a browser.
    pub marketplace_url: Option<String>,
    /// Delay before each webhook retry. Linear retries after a minute, an hour and six hours.
    pub webhook_retries: Vec<Duration>,
    /// Per-attempt timeout for a webhook delivery.
    pub webhook_timeout: Duration,
    /// How often the webhook dispatcher checks SLA deadlines and queued non-data events.
    pub webhook_tick: Duration,
    /// Failed deliveries in a row (each after every retry) that switch a webhook off (API-15).
    pub webhook_disable_after: u32,
    /// Shared secret for `POST /api/github/webhook` (`TANGENT_GITHUB_WEBHOOK_SECRET`). Without
    /// it the endpoint refuses every delivery.
    pub github_webhook_secret: Option<String>,
    /// Domain of the email intake addresses (`TANGENT_INBOUND_EMAIL_DOMAIN`), e.g.
    /// `intake.example.com`: an address's mail goes to `<alias>@<domain>`.
    pub inbound_email_domain: Option<String>,
    /// Shared secret for `POST /api/inbound-email/<provider>` (`TANGENT_INBOUND_EMAIL_SECRET`):
    /// the `key` query parameter, the Basic auth password, or Mailgun's signing key. Without it
    /// the endpoint refuses every delivery.
    pub inbound_email_secret: Option<String>,
    /// Let Markdown image rehosting fetch from private and loopback addresses
    /// (`TANGENT_REHOST_PRIVATE_HOSTS=1`). Off by default, so the API cannot be used to reach
    /// services inside the server's network.
    pub rehost_private_hosts: bool,
    /// Request and query-complexity budgets (`limits.rs`).
    pub limits: limits::Limits,
    /// Operator-defined plans that scale those budgets per caller (`TANGENT_API_PLANS`).
    pub plans: limits::Plans,
    /// The Slack connector (`chat/slack.rs`): app credentials, signing secret, Web API base.
    pub slack: crate::chat::slack::SlackConfig,
    /// The Microsoft Teams connector (`chat/teams.rs`) and the Discord one (`chat/discord.rs`).
    pub teams: crate::chat::teams::TeamsConfig,
    pub discord: crate::chat::discord::DiscordConfig,
    /// Origins allowed to frame the hosted support sidebar and message it
    /// (`TANGENT_SUPPORT_FRAME_ORIGINS`); `None`: each vendor's own sites (`support::sidebar`).
    pub support_frame_origins: Option<Vec<String>>,
    /// The Google Sheets export (`google_sheets.rs`): the operator's Google OAuth client.
    pub google: crate::google_sheets::GoogleConfig,
    /// Connecting Figma (`figma.rs`): the operator's Figma OAuth app, if any.
    pub figma: crate::figma::FigmaConfig,
    /// Atlassian's API gateway, which Jira Cloud service accounts call through
    /// (`TANGENT_ATLASSIAN_GATEWAY`, else `https://api.atlassian.com`; jira_sync/).
    pub atlassian_gateway: String,
}

/// The address to name for a server that listens on `addr`. "Every address" (`0.0.0.0`) is none that
/// a client can check a sign-in against, so this computer's own is named instead.
pub fn reachable(addr: &str) -> String {
    match addr.parse::<std::net::SocketAddr>() {
        Ok(a) if a.ip().is_unspecified() => format!("127.0.0.1:{}", a.port()),
        _ => addr.to_string(),
    }
}

impl Config {
    pub fn new(public_url: impl Into<String>) -> Self {
        Self {
            public_url: public_url.into().trim_end_matches('/').to_string(),
            mail: true,
            marketplace_url: None,
            webhook_retries: vec![Duration::from_secs(60), Duration::from_secs(3600), Duration::from_secs(6 * 3600)],
            webhook_timeout: Duration::from_secs(10),
            webhook_tick: Duration::from_secs(30),
            webhook_disable_after: 10,
            github_webhook_secret: None,
            inbound_email_domain: None,
            inbound_email_secret: None,
            rehost_private_hosts: false,
            limits: limits::Limits::default(),
            plans: limits::Plans::default(),
            slack: Default::default(),
            teams: Default::default(),
            discord: Default::default(),
            support_frame_origins: None,
            google: Default::default(),
            figma: Default::default(),
            atlassian_gateway: "https://api.atlassian.com".into(),
        }
    }

    /// `TANGENT_PUBLIC_URL`, else derived from the listen address.
    pub fn from_env(addr: &str) -> Self {
        let mut c = Self::new(std::env::var("TANGENT_PUBLIC_URL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("http://{}", reachable(addr))));
        c.marketplace_url = std::env::var("TANGENT_MARKETPLACE_URL").ok().and_then(|s| apps::marketplace_url(s.trim()));
        c.github_webhook_secret = std::env::var("TANGENT_GITHUB_WEBHOOK_SECRET").ok().filter(|s| !s.is_empty());
        // Webhook retry delays in seconds (`60,3600,21600` by default; empty for none) and the
        // failed deliveries in a row that switch a webhook off.
        if let Ok(v) = std::env::var("TANGENT_WEBHOOK_RETRY_SECONDS") {
            c.webhook_retries = v.split(',').filter_map(|s| s.trim().parse::<u64>().ok()).map(Duration::from_secs).collect();
        }
        if let Some(n) = std::env::var("TANGENT_WEBHOOK_DISABLE_AFTER").ok().and_then(|v| v.trim().parse::<u32>().ok()).filter(|n| *n > 0) {
            c.webhook_disable_after = n;
        }
        c.inbound_email_domain = std::env::var("TANGENT_INBOUND_EMAIL_DOMAIN").ok().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
        c.inbound_email_secret = std::env::var("TANGENT_INBOUND_EMAIL_SECRET").ok().filter(|s| !s.is_empty());
        c.rehost_private_hosts = std::env::var("TANGENT_REHOST_PRIVATE_HOSTS").is_ok_and(|v| v == "1" || v == "true");
        c.limits = limits::Limits::from_env();
        c.plans = limits::Plans::from_env(&c.limits);
        c.slack = crate::chat::slack::SlackConfig::from_env();
        c.teams = crate::chat::teams::TeamsConfig::from_env();
        c.discord = crate::chat::discord::DiscordConfig::from_env();
        c.support_frame_origins = std::env::var("TANGENT_SUPPORT_FRAME_ORIGINS")
            .ok()
            .map(|v| v.split([' ', ',']).map(str::trim).filter(|s| s.starts_with("https://") || s.starts_with("http://")).map(str::to_string).collect::<Vec<_>>())
            .filter(|v| !v.is_empty());
        c.google = crate::google_sheets::GoogleConfig::from_env();
        c.figma = crate::figma::FigmaConfig::from_env();
        if let Some(g) = std::env::var("TANGENT_ATLASSIAN_GATEWAY").ok().map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| s.starts_with("https://") || s.starts_with("http://")) {
            c.atlassian_gateway = g;
        }
        c
    }
}

#[derive(Clone)]
pub struct CompatState {
    pub store: Arc<Store>,
    pub config: Arc<Config>,
    /// Rate-limit buckets, shared by every request (`limits.rs`).
    pub limiter: Arc<limits::Limiter>,
}

/// OAuth scopes Linear defines that Tangent understands.
pub const SCOPES: &[&str] = &["read", "write", "issues:create", "comments:create", "admin"];

/// Who is calling, and what they may do.
#[derive(Clone, Debug)]
pub struct Caller {
    pub user_id: String,
    /// `None` for full-access personal API keys and native tokens, which carry every permission.
    pub scopes: Option<Vec<String>>,
    /// What credential this is (`keys.rs`): only a full credential mints keys or registers apps.
    pub credential: Credential,
    /// A key limited to some teams (`keys.rs`): reads and writes stay inside them.
    pub teams: Option<std::collections::HashSet<String>>,
}

/// The kind of credential behind a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Credential {
    /// A native token or a full-access personal API key.
    Full,
    /// A personal API key limited by permission level or teams.
    ScopedKey,
    /// An OAuth access token issued to this app.
    OAuth(String),
}

impl Caller {
    /// A native token or full-access API key: every permission.
    pub fn full(user_id: String) -> Caller {
        Caller { user_id, scopes: None, credential: Credential::Full, teams: None }
    }

    pub fn is_full(&self) -> bool {
        self.credential == Credential::Full
    }

    /// What this caller may see: the person's access, narrowed to the key's teams. Every
    /// `Env` is built from this, so a team-limited key never reads outside its teams.
    pub fn access(&self, store: &Store) -> anyhow::Result<crate::access::Access> {
        let a = store.access_for(&self.user_id)?;
        Ok(match &self.teams {
            Some(t) => a.narrowed(t),
            None => a,
        })
    }

    pub fn has(&self, scope: &str) -> bool {
        match &self.scopes {
            None => true,
            Some(s) => s.iter().any(|x| x == scope),
        }
    }

    /// Writes allowed by `write`, or by a narrower scope such as `issues:create`.
    pub fn can_write(&self, narrow: Option<&str>) -> bool {
        self.has("write") || narrow.is_some_and(|n| self.has(n))
    }
}

/// Everything a resolver needs, attached to each GraphQL request.
pub struct Env {
    pub store: Arc<Store>,
    pub config: Arc<Config>,
    pub caller: Caller,
    /// What the caller may see (`access.rs`): every read goes through `Env::all`/`row`/`visible`.
    pub access: crate::access::Access,
    /// Seconds that file links in returned Markdown stay signed for, when the request sent
    /// `public-file-urls-expire-in` (`uploads.rs`). `None` returns plain `/api/files/<id>` links.
    pub file_url_ttl: Option<i64>,
    /// What one request reads once instead of per row (`RequestCache`).
    pub cache: RequestCache,
}

/// Lookups a GraphQL request does once, not per row. Only for an `Env` that lives for one
/// request: a long-lived one (the webhook dispatcher, a subscription) uses `RequestCache::off`
/// and reads afresh each time.
#[derive(Default)]
pub struct RequestCache {
    on: bool,
    /// Ids of users who are an installed OAuth app's actor (`User.app`).
    app_users: std::sync::OnceLock<std::collections::HashSet<String>>,
    /// Each cycle's day-by-day progress (`analytics::cycle_progress`), which its five history
    /// fields share: one op-log replay per cycle per request.
    cycle_progress: std::sync::Mutex<std::collections::HashMap<String, analytics::Progress>>,
}

impl RequestCache {
    pub fn per_request() -> RequestCache {
        RequestCache { on: true, ..Default::default() }
    }

    pub fn off() -> RequestCache {
        RequestCache::default()
    }

    /// A cycle's progress, computed once per request when the cache is on.
    pub(crate) fn cycle_progress(&self, cycle: &str, compute: impl FnOnce() -> async_graphql::Result<analytics::Progress>) -> async_graphql::Result<analytics::Progress> {
        if !self.on {
            return compute();
        }
        if let Some(p) = self.cycle_progress.lock().unwrap_or_else(|e| e.into_inner()).get(cycle) {
            return Ok(p.clone());
        }
        let p = compute()?;
        self.cycle_progress.lock().unwrap_or_else(|e| e.into_inner()).insert(cycle.to_string(), p.clone());
        Ok(p)
    }

    /// Whether `user` is an OAuth app's actor: one query per request when the cache is on.
    pub(crate) fn is_app_user(&self, store: &Store, user: &str) -> rusqlite::Result<bool> {
        if !self.on {
            return store.with_conn(|c| c.query_row("SELECT COUNT(*) > 0 FROM oauth_apps WHERE actor_user_id = ?1", [user], |r| r.get(0)));
        }
        if let Some(set) = self.app_users.get() {
            return Ok(set.contains(user));
        }
        let set: std::collections::HashSet<String> = store.with_conn(|c| {
            let mut stmt = c.prepare("SELECT actor_user_id FROM oauth_apps WHERE actor_user_id IS NOT NULL")?;
            stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<_>>()
        })?;
        Ok(self.app_users.get_or_init(|| set).contains(user))
    }
}

/// A GraphQL error in Linear's shape: `extensions.type` is what `@linear/sdk` maps to its error classes.
pub fn gql_error(kind: &str, message: impl Into<String>) -> async_graphql::Error {
    let message = message.into();
    let mut e = async_graphql::Error::new(message.clone());
    e = e.extend_with(|_, ext| {
        ext.set("type", kind);
        ext.set("code", kind.to_uppercase().replace(' ', "_"));
        ext.set("userPresentableMessage", message.clone());
    });
    e
}

pub fn invalid(message: impl Into<String>) -> async_graphql::Error {
    gql_error("invalid input", message)
}

pub fn unsupported(message: impl Into<String>) -> async_graphql::Error {
    gql_error("feature not accessible", message)
}

pub fn forbidden(message: impl Into<String>) -> async_graphql::Error {
    gql_error("forbidden", message)
}

pub fn internal(e: impl std::fmt::Display) -> async_graphql::Error {
    gql_error("internal error", e.to_string())
}

/// Routes for the compatible API. Mount with `Router::merge`.
pub fn router(state: CompatState) -> Router {
    Router::new()
        .route("/graphql", post(graphql).get(subscriptions::upgrade))
        .route("/api/graphql-support", get(support::handler))
        .route("/api/api-keys", post(create_api_key).get(keys::list_mine))
        .route("/api/api-keys/{id}", axum::routing::delete(keys::revoke_mine))
        .route("/api/admin/api-keys", get(keys::list_all))
        .route("/api/admin/api-keys/{id}", axum::routing::delete(keys::revoke_any))
        .route("/api/admin/api-keys/revoke-all", post(keys::revoke_all))
        .route("/oauth/apps", post(apps::create_app))
        .route("/oauth/apps/new", get(apps::new_app_page).post(apps::new_app_submit))
        .route("/oauth/authorize", get(oauth::authorize_page).post(oauth::authorize_submit))
        .route("/oauth/session", post(oauth::start_session).delete(oauth::end_session))
        .route("/oauth/request", post(apps::request_form))
        .route("/api/oauth/apps", get(apps::list_apps).post(apps::create_app))
        .route("/api/oauth/apps/{id}", get(apps::get_app).patch(apps::update_app).delete(apps::delete_app))
        .route("/api/oauth/apps/{id}/install", axum::routing::delete(apps::uninstall))
        .route("/api/oauth/apps/{id}/rotate-secret", post(apps::rotate_secret))
        .route("/api/oauth/apps/{id}/rotate-webhook-secret", post(apps::rotate_webhook_secret))
        .route("/api/oauth/apps/{id}/listing", post(apps::submit_listing))
        .route("/api/oauth/apps/{id}/listing/review", post(apps::review_listing))
        .route("/api/oauth/authorizations", get(apps::my_authorizations))
        .route("/api/oauth/authorizations/{id}", axum::routing::delete(apps::revoke_authorization))
        .route("/api/oauth/requests", get(apps::list_requests).post(apps::create_request))
        .route("/api/oauth/requests/{id}/{decision}", post(apps::decide_request))
        .route("/api/oauth/directory", get(apps::directory_json))
        .route("/marketplace", get(apps::marketplace_page))
        .route("/marketplace/{id}", get(apps::marketplace_detail))
        .route("/apps", get(apps::directory_page))
        .route("/apps/{id}", get(apps::directory_detail))
        .route("/apps/{id}/install", get(apps::directory_install))
        .route("/integrations/{id}", get(crate::integrations::setup_page))
        .route("/oauth/token", post(oauth::token))
        .route("/oauth/revoke", post(oauth::revoke))
        .route("/api/hooks", post(rest_hooks::subscribe).get(rest_hooks::list))
        .route("/api/hooks/sample", get(rest_hooks::sample))
        .route("/api/hooks/{id}", axum::routing::delete(rest_hooks::unsubscribe))
        .merge(crate::mcp_auth::routes())
        .with_state(state)
}

fn error_response(status: StatusCode, kind: &str, message: &str) -> Response {
    let body = json!({ "errors": [{ "message": message, "extensions": { "type": kind, "code": kind.to_uppercase().replace(' ', "_"), "userPresentableMessage": message } }] });
    (status, Json(body)).into_response()
}

/// Resolve the `Authorization` header the way Linear does: a personal API key is sent bare,
/// an OAuth access token as `Bearer <token>`. Native Tangent tokens work either way.
pub fn authenticate(store: &Store, headers: &HeaderMap) -> Option<Caller> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    match raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")) {
        Some(token) => oauth::access_caller(store, token.trim()).or_else(|| keys::caller(store, token.trim())),
        None => keys::caller(store, raw),
    }
}

async fn graphql(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let limits = &st.config.limits;
    let now = st.store.now_ms();
    let address = crate::audit::Origin::from_headers(&headers).ip.unwrap_or_else(|| "unknown".into());
    if let Err(wait) = st.limiter.take_address(limits, &address, now) {
        let mut res = error_response(StatusCode::TOO_MANY_REQUESTS, "ratelimited", "Too many requests from this address; try again later");
        res.headers_mut().insert(header::RETRY_AFTER, wait.into());
        return res;
    }
    let Some(caller) = authenticate(&st.store, &headers) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "authentication error",
            "Authentication required: send a personal API key as `Authorization: <key>` or an OAuth token as `Authorization: Bearer <token>`",
        );
    };
    let request: async_graphql::Request = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return error_response(StatusCode::BAD_REQUEST, "invalid input", &format!("request body is not a GraphQL request: {e}")),
    };
    let access = match caller.access(&st.store) {
        Ok(a) => a,
        Err(e) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal error", &e.to_string()),
    };
    // Which of the person's agents this is, when it says so (`Tangent-Agent`, agent_identity.rs).
    let agent = match crate::agent_identity::from_headers(&st.store, &caller.user_id, &headers) {
        Ok(a) => a,
        Err(e) => return error_response(StatusCode::BAD_REQUEST, "invalid input", &format!("Tangent-Agent: {e}")),
    };
    // The caller's plan (`limits::Plans`): by email, OAuth app, or role.
    let (email, role): (Option<String>, Option<String>) = st
        .store
        .with_conn(|c| c.query_row("SELECT email, role FROM users WHERE id = ?1", [&caller.user_id], |r| Ok((r.get(0)?, r.get(1)?))))
        .unwrap_or((None, None));
    let (plan, limits) = st.config.plans.choose(limits, email.as_deref(), role.as_deref(), matches!(caller.credential, Credential::OAuth(_)));
    let cost = async_graphql::parser::parse_query(&request.query)
        .map(|doc| limits::cost(&doc, request.operation_name.as_deref(), &request.variables.clone().into_value().into_json().unwrap_or_default()))
        .unwrap_or(1.0);
    // Each plan has its own buckets, so a person's OAuth app does not spend their key's budget.
    let verdict = st.limiter.take_user(limits, &format!("{}:{plan}", caller.user_id), cost, now);
    if !verdict.allowed {
        let message = if cost > limits.max_complexity {
            format!("This query's complexity is {} and the limit for one query is {}: ask for fewer fields or smaller pages", cost.ceil(), limits.max_complexity)
        } else {
            "Rate limit exceeded: wait for the time in Retry-After".to_string()
        };
        let mut res = error_response(if cost > limits.max_complexity { StatusCode::BAD_REQUEST } else { StatusCode::TOO_MANY_REQUESTS }, "ratelimited", &message);
        verdict.headers(res.headers_mut());
        set_plan_header(&mut res, plan);
        return res;
    }
    let status = verdict.status(&caller.user_id, plan);
    let env = Env { store: st.store.clone(), config: st.config.clone(), caller, access, file_url_ttl: uploads::link_ttl(&headers), cache: RequestCache::per_request() };
    let response = crate::agent_identity::writing_as_async(agent, schema::SCHEMA.execute(request.data(env).data(status))).await;
    let mut res = Json(response).into_response();
    verdict.headers(res.headers_mut());
    set_plan_header(&mut res, plan);
    res
}

/// `X-RateLimit-Plan`: which plan's budgets the caller drew on (`default` when none applies).
fn set_plan_header(res: &mut Response, plan: &str) {
    if let Ok(v) = axum::http::HeaderValue::from_str(plan) {
        res.headers_mut().insert("x-ratelimit-plan", v);
    }
}

#[derive(serde::Deserialize, Default)]
struct ApiKeyBody {
    label: Option<String>,
    /// Optional permission levels (`keys::LEVELS`); omitted for a full-access key.
    scopes: Option<Vec<String>>,
    /// Optional team ids or keys the key is limited to; omitted for every team.
    #[serde(rename = "teamIds")]
    team_ids: Option<Vec<String>>,
}

/// Mint a personal API key for the signed-in user (`Authorization: Bearer <native token>` or an
/// existing full-access API key). OAuth tokens and scoped keys cannot mint keys. `scopes` and
/// `teamIds` are optional and make a scoped key (`keys.rs`).
async fn create_api_key(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(caller) = authenticate(&st.store, &headers).filter(Caller::is_full) else {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "message": "sign in with a Tangent token or API key" } }))).into_response();
    };
    let body: ApiKeyBody = if body.is_empty() { ApiKeyBody::default() } else { serde_json::from_slice(&body).unwrap_or_default() };
    let label = body.label.unwrap_or_else(|| "api key".into());
    if !st.store.with_conn(|c| crate::members::allowed(c, "create_api_keys", &caller.user_id)).unwrap_or(false) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": { "message": "your role cannot create API keys in this workspace" } }))).into_response();
    }
    let limits = match keys::Limits::parse(&st.store, &caller.user_id, body.scopes.as_deref(), body.team_ids.as_deref()) {
        Ok(l) => l,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": { "message": e } }))).into_response(),
    };
    match keys::create(&st.store, &caller.user_id, &label, &limits) {
        Ok((key, row)) => {
            let origin = crate::audit::Origin::from_headers(&headers);
            let now = st.store.now_ms();
            let _ = st.store.with_conn(|c| {
                crate::audit::log(c, &origin, now, "api_key.created", Some(&caller.user_id), Some(("user", &caller.user_id)), json!({ "label": label, "scopes": limits.scopes, "team_ids": limits.teams }))
            });
            let mut out = json!({ "key": key, "label": label });
            if let (Some(o), Some(r)) = (out.as_object_mut(), row.as_object()) {
                for (k, v) in r {
                    o.entry(k.clone()).or_insert(v.clone());
                }
            }
            Json(out).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": { "message": e.to_string() } }))).into_response(),
    }
}

/// Create a full-access personal API key (`tangent_api_…`), stored hashed like every other token.
pub fn create_personal_key(store: &Store, user_id: &str, label: &str) -> anyhow::Result<String> {
    Ok(keys::create(store, user_id, label, &keys::Limits::default())?.0)
}

/// Linear's priority names, indexed by priority number.
pub const PRIORITY_LABELS: [&str; 5] = ["No priority", "Urgent", "High", "Medium", "Low"];
