//! GitLab connector: gitlab.com or a self-hosted GitLab (15.6 or later) reachable from the
//! server, connected with an access token and a group or project webhook.
//!
//! - **Connection** (admins, Settings › Integrations › GitLab): the instance's base URL (no
//!   path; gitlab.com by default), a personal or project access token, and the webhook's secret
//!   token (generated when left empty). Connecting checks the token against the instance
//!   (`/api/v4/user`, `/version`, `/personal_access_tokens/self`): the instance must be 15.6
//!   or later, and the token needs `api` (everything) or `read_api` (no linkbacks). One instance
//!   per workspace, kept sealed in `integration_connections` (provider `gitlab`).
//! - **Webhook** (`POST /api/gitlab/webhook`, `X-Gitlab-Token` = the secret): add it to a group
//!   (every project in it) or to one project, with Push, Comments, Merge request and Pipeline
//!   events.
//!   - Merge request events link merge requests by the issue key in the source branch or the
//!     title, or after a keyword in the title or description (`codehost.rs`). Commit messages and
//!     comments are not parsed for links.
//!   - The token fills in what the event leaves out: reviewers and their review states,
//!     approvals, and mergeability. The attachment keeps the three most recent reviewers.
//!   - Pipeline events from merge request pipelines record the checks, then ask GitLab whether
//!     the merge request can merge now. Approved (every required approval given) plus a
//!     passing merge request pipeline is "ready to merge".
//!   - Comment events only collect deploy previews.
//! - **Status rules** are the team's pull request rules (`teams.github_pr_states`, with branch
//!   overrides), shared by every code host.
//! - **Linkbacks** (`codehost_out.rs`): a comment on the merge request as the token's owner,
//!   when the token can write (`api` scope).
//! - **Autolinks**: GitLab's YouTrack issue tracker integration renders issue keys (`TNG-123`,
//!   any team's key) as links to Tangent. It puts the whole key in place of `:id`; GitLab's
//!   custom issue tracker would not do (it drops the prefix and puts only `123` there).
//!   `GET /api/gitlab` gives the values; `POST /api/gitlab/autolinks` sets them on a project for
//!   an admin.
//!   - The match follows GitLab's pattern (`[A-Za-z][A-Za-z0-9_]*-\d+`, a word on its own).
//!
//! Every outbound call goes through `outbound.rs` (URL guard, pinned client, status-only errors
//! on the connection's health).

use crate::Store;
use crate::audit;
use crate::auth::{error, internal, json_body, reply};
use crate::codehost;
use crate::codehost_out::{LinkbackSettings, encode_segment};
use crate::compat::CompatState;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use rusqlite::OptionalExtension;
use serde_json::{Map, Value as Json, json};
use std::time::Duration;

pub const PROVIDER: &str = "gitlab";
/// The system user GitLab's changes are attributed to.
pub const GITLAB_USER_ID: &str = "system-gitlab";
/// The oldest GitLab this connector supports.
pub const MIN_VERSION: (u32, u32) = (15, 6);
/// Webhook triggers to switch on in GitLab.
pub const TRIGGERS: &[&str] = &["Push events", "Comments", "Merge request events", "Pipeline events"];
/// How many reviewers an attachment keeps (the most recent first).
pub const REVIEWERS_SHOWN: usize = 3;

// ---- connection ------------------------------------------------------------------------------

/// The workspace's GitLab connection, as stored (sealed).
#[derive(Clone, Debug)]
pub struct Connection {
    pub id: String,
    pub base_url: String,
    pub token: String,
    pub webhook_secret: String,
    pub username: String,
    pub user_id: i64,
    pub version: String,
    pub scopes: Vec<String>,
}

impl Connection {
    pub fn domain(&self) -> String {
        reqwest::Url::parse(&self.base_url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default()
    }

    /// The token may post comments (`api`); `read_api` reads only.
    pub fn can_write(&self) -> bool {
        self.scopes.iter().any(|s| s == "api")
    }

    fn credentials(&self) -> Json {
        json!({
            "base_url": self.base_url, "token": self.token, "webhook_secret": self.webhook_secret, "username": self.username,
            "user_id": self.user_id, "version": self.version, "scopes": self.scopes,
        })
    }

    fn from_credentials(id: &str, c: &Json) -> Option<Connection> {
        Some(Connection {
            id: id.to_string(),
            base_url: c["base_url"].as_str()?.to_string(),
            token: c["token"].as_str()?.to_string(),
            webhook_secret: c["webhook_secret"].as_str()?.to_string(),
            username: c["username"].as_str().unwrap_or_default().to_string(),
            user_id: c["user_id"].as_i64().unwrap_or_default(),
            version: c["version"].as_str().unwrap_or_default().to_string(),
            scopes: c["scopes"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect(),
        })
    }

    /// What members see: never the token; the webhook secret only for admins.
    fn public(&self, c: &rusqlite::Connection, public_url: &str, admin: bool) -> Json {
        let row = crate::connections::public_row(c, &self.id).ok().flatten().unwrap_or(Json::Null);
        let mut v = json!({
            "id": self.id, "base_url": self.base_url, "domain": self.domain(), "username": self.username, "version": self.version,
            "scopes": self.scopes, "can_write": self.can_write(), "webhook_url": webhook_url(public_url),
            "status": row["status"], "last_error": row["last_error"], "last_success_at": row["last_success_at"], "connected_at": row["created_at"],
        });
        if admin {
            v["webhook_secret"] = json!(self.webhook_secret);
        }
        v
    }
}

fn webhook_url(public_url: &str) -> String {
    format!("{}/api/gitlab/webhook", public_url.trim_end_matches('/'))
}

/// The workspace's GitLab connection, if any.
pub fn connection(store: &Store) -> anyhow::Result<Option<Connection>> {
    let id: Option<String> = store.with_conn(|c| {
        c.query_row("SELECT id FROM integration_connections WHERE provider = 'gitlab' AND user_id IS NULL ORDER BY created_at LIMIT 1", [], |r| r.get(0)).optional()
    })?;
    let Some(id) = id else { return Ok(None) };
    Ok(crate::connections::credentials(store, &id)?.and_then(|c| Connection::from_credentials(&id, &c)))
}

/// `16.2.1-ee` → (16, 2).
pub fn parse_version(v: &str) -> Option<(u32, u32)> {
    let mut parts = v.trim().split(['.', '-']);
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// A base URL an admin typed: scheme and host (and port), no path.
pub fn normalize_base(input: &str) -> Result<String, String> {
    let raw = input.trim().trim_end_matches('/');
    let raw = if raw.contains("://") { raw.to_string() } else { format!("https://{raw}") };
    let url = reqwest::Url::parse(&raw).map_err(|_| format!("'{input}' is not a URL"))?;
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
        return Err("the GitLab address must be an http(s) URL".into());
    }
    if url.path() != "/" && !url.path().is_empty() || url.query().is_some() || !url.username().is_empty() {
        return Err("enter the GitLab address without a path, like https://gitlab.example.com".into());
    }
    Ok(raw)
}

fn client(addr: (String, std::net::SocketAddr)) -> reqwest::Client {
    crate::outbound::pinned_client(&addr.0, addr.1, Duration::from_secs(20))
}

/// One REST call to `{base}/api/v4{path}` with the token. Returns the response JSON. Errors carry
/// the status only (`outbound::OutboundError`), never what GitLab wrote.
pub async fn call(store: &Store, base: &str, token: &str, connection: Option<&str>, method: reqwest::Method, path: &str, body: Option<Json>) -> Result<Json, String> {
    let url = format!("{}/api/v4{path}", base.trim_end_matches('/'));
    let c = client(crate::outbound::guard(store, &url).await.map_err(|e| e.0)?);
    let res = crate::outbound::send(store, connection, &[Duration::from_millis(300)], || {
        let mut r = c.request(method.clone(), &url).header("private-token", token).header("accept", "application/json").header("user-agent", "tangent");
        if let Some(b) = &body {
            r = r.header("content-type", "application/json").body(b.to_string());
        }
        r
    })
    .await
    .map_err(|e| match e.status {
        Some(s) => format!("HTTP {s}"),
        None => "GitLab could not be reached".to_string(),
    })?;
    let bytes = res.bytes().await.map_err(|_| "GitLab's answer could not be read".to_string())?;
    Ok(serde_json::from_slice(&bytes).unwrap_or(Json::Null))
}

async fn api(store: &Store, conn: &Connection, method: reqwest::Method, path: &str, body: Option<Json>) -> Result<Json, String> {
    call(store, &conn.base_url, &conn.token, Some(&conn.id), method, path, body).await
}

/// A project id from a payload: digits only (it goes into API paths).
fn project_id(v: &Json) -> Option<String> {
    let id = match v {
        Json::Number(n) => n.as_i64()?.to_string(),
        Json::String(s) if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) => s.clone(),
        _ => return None,
    };
    Some(encode_segment(&id))
}

pub(crate) fn constant_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---- routes ------------------------------------------------------------------------------------

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/gitlab", get(get_state))
        .route("/api/gitlab/connection", put(put_connection).delete(delete_connection))
        .route("/api/gitlab/settings", put(put_settings))
        .route("/api/gitlab/autolinks", post(post_autolinks))
        .route("/api/gitlab/webhook", post(webhook))
}

/// The signed-in member (not a guest) and whether they are an admin.
pub(crate) fn member(store: &Store, headers: &HeaderMap, what: &str) -> Result<(String, bool), Response> {
    let user = crate::auth::signed_in(store, headers)?;
    let role = store.with_conn(|c| crate::auth::role_of(c, &user)).map_err(internal)?;
    match role.as_deref() {
        None | Some("guest") => Err(error(StatusCode::FORBIDDEN, format!("guests can't see the workspace's {what} settings"))),
        Some(r) => Ok((user, crate::access::is_admin_role(r))),
    }
}

/// The GitLab issue tracker integration that links issue keys to Tangent. GitLab's YouTrack
/// integration keeps the whole key: `TNG-3` and `DES-12` become `…/issue/TNG-3` and
/// `…/issue/DES-12`. Its custom issue tracker ignores the prefix and would send both to
/// `…/issue/3` and `…/issue/12`, so a workspace with several teams can't use it.
pub const AUTOLINK_INTEGRATION: &str = "youtrack";

/// The values for GitLab's YouTrack integration (Project › Settings › Integrations › YouTrack).
pub fn autolink_values(public_url: &str) -> Json {
    let base = public_url.trim_end_matches('/');
    json!({ "integration": AUTOLINK_INTEGRATION, "project_url": base, "issues_url": format!("{base}/issue/:id") })
}

/// `GET /api/gitlab` (members, not guests): the connection (no token; the webhook secret for
/// admins), the webhook triggers, linkback settings, autolink values and whether I may edit.
async fn get_state(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let (_, admin) = match member(&st.store, &headers, "GitLab") {
        Ok(u) => u,
        Err(r) => return r,
    };
    let conn = match connection(&st.store) {
        Ok(c) => c,
        Err(e) => return internal(e),
    };
    let public_url = st.config.public_url.clone();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        Ok(json!({
            "connection": conn.as_ref().map(|k| k.public(c, &public_url, admin)),
            "webhook_url": webhook_url(&public_url),
            "triggers": TRIGGERS,
            "min_version": format!("{}.{}", MIN_VERSION.0, MIN_VERSION.1),
            "settings": LinkbackSettings::read(c, PROVIDER)?.to_json(),
            "autolinks": autolink_values(&public_url),
            "editable": admin,
        }))
    });
    match out {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

/// `PUT /api/gitlab/connection` (admins): `{base_url?, token, webhook_secret?}`. Checks the
/// token and version against the instance before saving. A token or secret left out keeps its
/// stored value; a connection to another instance must be removed first.
async fn put_connection(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send {\"base_url\", \"token\", \"webhook_secret\"}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let s = |k: &str| input.get(k).and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let existing = match connection(&st.store) {
        Ok(c) => c,
        Err(e) => return internal(e),
    };
    let base = match normalize_base(&s("base_url").unwrap_or_else(|| existing.as_ref().map(|c| c.base_url.clone()).unwrap_or_else(|| "https://gitlab.com".into()))) {
        Ok(b) => b,
        Err(m) => return error(StatusCode::BAD_REQUEST, m),
    };
    if let Err(e) = crate::outbound::guard_literal(&st.store, &base) {
        return error(StatusCode::BAD_REQUEST, format!("GitLab must be reachable from the internet: {}", e.0));
    }
    let same = existing.as_ref().filter(|c| c.base_url.eq_ignore_ascii_case(&base));
    if existing.is_some() && same.is_none() {
        return error(StatusCode::BAD_REQUEST, "one GitLab instance per workspace: disconnect the current one first");
    }
    let Some(token) = s("token").or_else(|| same.map(|c| c.token.clone())) else { return error(StatusCode::BAD_REQUEST, "the access token is required") };
    let webhook_secret = s("webhook_secret").or_else(|| same.map(|c| c.webhook_secret.clone())).unwrap_or_else(|| crate::compat::oauth::random("glsec_"));
    if webhook_secret.chars().count() > 200 {
        return error(StatusCode::BAD_REQUEST, "the webhook secret is at most 200 characters");
    }
    // Check the token: who it is, the instance's version, and what it may do.
    let me = match call(&st.store, &base, &token, None, reqwest::Method::GET, "/user", None).await {
        Ok(v) if v["username"].is_string() => v,
        Ok(_) => return error(StatusCode::BAD_REQUEST, "GitLab did not accept the token"),
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("GitLab did not accept the token ({e})")),
    };
    let version = match call(&st.store, &base, &token, None, reqwest::Method::GET, "/version", None).await {
        Ok(v) => v["version"].as_str().unwrap_or_default().to_string(),
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("could not read GitLab's version ({e})")),
    };
    match parse_version(&version) {
        Some(v) if v >= MIN_VERSION => {}
        _ => return error(StatusCode::BAD_REQUEST, format!("Tangent needs GitLab {}.{} or later; this instance runs {}", MIN_VERSION.0, MIN_VERSION.1, if version.is_empty() { "an unknown version" } else { &version })),
    }
    let scopes: Vec<String> = match call(&st.store, &base, &token, None, reqwest::Method::GET, "/personal_access_tokens/self", None).await {
        Ok(v) => v["scopes"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect(),
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("could not read the token's scopes ({e})")),
    };
    if !scopes.iter().any(|s| s == "api" || s == "read_api") {
        return error(StatusCode::BAD_REQUEST, "the token needs the api scope (or read_api, without linkbacks)");
    }
    let conn = Connection {
        id: String::new(),
        base_url: base.clone(),
        token,
        webhook_secret,
        username: me["username"].as_str().unwrap_or_default().to_string(),
        user_id: me["id"].as_i64().unwrap_or_default(),
        version,
        scopes,
    };
    let saved = crate::connections::save(
        &st.store,
        &crate::connections::NewConnection { provider: PROVIDER, user_id: None, account: Some(&conn.domain()), credentials: &conn.credentials(), created_by: &user },
    );
    let id = match saved {
        Ok(id) => id,
        Err(e) => return internal(e),
    };
    let origin = audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let public_url = st.config.public_url.clone();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        audit::log(c, &origin, now, "integration.gitlab_connected", Some(&user), None, json!({ "base_url": conn.base_url, "username": conn.username, "version": conn.version, "scopes": conn.scopes }))?;
        Ok(Connection { id, ..conn.clone() }.public(c, &public_url, true))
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
    let Some(conn) = (match connection(&st.store) {
        Ok(c) => c,
        Err(e) => return internal(e),
    }) else {
        return error(StatusCode::NOT_FOUND, "GitLab is not connected");
    };
    if let Err(e) = crate::connections::delete(&st.store, &conn.id) {
        return internal(e);
    }
    let origin = audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| audit::log(c, &origin, now, "integration.gitlab_disconnected", Some(&user), None, json!({ "base_url": conn.base_url })));
    reply(StatusCode::OK, json!({ "ok": true }))
}

/// `PUT /api/gitlab/settings` (admins): `linkbacks`, `linkbacks_private`.
async fn put_settings(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    settings_put(&st, &headers, &body, PROVIDER, "integration.gitlab_settings_changed")
}

pub(crate) fn settings_put(st: &CompatState, headers: &HeaderMap, body: &[u8], provider: &str, event: &str) -> Response {
    let user = match crate::auth::admin(&st.store, headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(body, "send {\"linkbacks\": true, \"linkbacks_private\": false}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let origin = audit::Origin::from_headers(headers);
    let now = st.store.now_ms();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Result<Json, String>> {
        let mut s = LinkbackSettings::read(c, provider)?;
        let before = s.to_json();
        if let Err(m) = s.apply(&input) {
            return Ok(Err(m));
        }
        let after = s.to_json();
        if after != before {
            s.write(c, provider)?;
            audit::log(c, &origin, now, event, Some(&user), None, json!({ "from": before, "to": after }))?;
        }
        Ok(Ok(after))
    });
    match out {
        Ok(Ok(v)) => reply(StatusCode::OK, v),
        Ok(Err(m)) => error(StatusCode::BAD_REQUEST, m),
        Err(e) => internal(e),
    }
}

/// `POST /api/gitlab/autolinks` (admins): `{project}` (`group/project` or its id). Turns on the
/// project's YouTrack integration pointed at Tangent, so issue keys in GitLab link to their
/// issues. GitLab allows one issue tracker per project; when another is on, GitLab refuses.
async fn post_autolinks(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send {\"project\": \"group/project\"}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let project = input.get("project").and_then(Json::as_str).unwrap_or_default().trim().to_string();
    let parts: Vec<&str> = project.split('/').collect();
    let valid = (project.chars().all(|c| c.is_ascii_digit()) && !project.is_empty()) || (parts.len() >= 2 && parts.len() <= 20 && parts.iter().all(|p| crate::codehost_out::valid_segment(p)));
    if !valid {
        return error(StatusCode::BAD_REQUEST, "project must be group/project (subgroups allowed) or a project id");
    }
    let Some(conn) = (match connection(&st.store) {
        Ok(c) => c,
        Err(e) => return internal(e),
    }) else {
        return error(StatusCode::BAD_REQUEST, "connect GitLab first");
    };
    if !conn.can_write() {
        return error(StatusCode::BAD_REQUEST, "the token is read-only (read_api): set the tracker in GitLab, or connect a token with the api scope");
    }
    let values = autolink_values(&st.config.public_url);
    let body = json!({ "project_url": values["project_url"], "issues_url": values["issues_url"] });
    let path = format!("/projects/{}/integrations/{AUTOLINK_INTEGRATION}", encode_segment(&project));
    if let Err(e) = api(&st.store, &conn, reqwest::Method::PUT, &path, Some(body)).await {
        let why = if e.starts_with("HTTP 4") && e != "HTTP 404" && e != "HTTP 401" && e != "HTTP 403" {
            format!("GitLab: {e}. GitLab allows one issue tracker per project: turn off the one that is on (Settings › Integrations), then try again")
        } else {
            format!("GitLab: {e}")
        };
        return error(StatusCode::BAD_GATEWAY, why);
    }
    let origin = audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| audit::log(c, &origin, now, "integration.gitlab_autolinks", Some(&user), None, json!({ "project": project })));
    reply(StatusCode::OK, json!({ "project": project, "set": values }))
}

// ---- webhook -------------------------------------------------------------------------------------

/// Deliveries are applied one at a time, like GitHub's.
static APPLYING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What the token adds to a merge request event: reviewers, approvals and mergeability. Each
/// part is `Null` when the call failed (the event's own data is used then).
#[derive(Default, Clone, Debug)]
pub struct Details {
    pub reviewers: Json,
    pub approvals: Json,
    pub merge_request: Json,
}

async fn details(store: &Store, conn: &Connection, project: &str, iid: i64) -> Details {
    let base = format!("/projects/{project}/merge_requests/{}", encode_segment(&iid.to_string()));
    let get = |p: String| async move { api(store, conn, reqwest::Method::GET, &p, None).await.unwrap_or(Json::Null) };
    Details { reviewers: get(format!("{base}/reviewers")).await, approvals: get(format!("{base}/approvals")).await, merge_request: get(base.clone()).await }
}

/// `POST /api/gitlab/webhook`: checks the secret token, records the delivery and answers at once.
/// GitLab disables webhooks that keep timing out, so the API reads (reviewers, approvals, the
/// merge request) and the apply happen afterwards, in [`drain`], one delivery at a time in the
/// order they arrived.
pub async fn webhook(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let conn = match connection(&st.store) {
        Ok(Some(c)) => c,
        Ok(None) => return error(StatusCode::SERVICE_UNAVAILABLE, "GitLab is not connected: connect it in Settings › Integrations › GitLab"),
        Err(e) => return internal(e),
    };
    let token = headers.get("x-gitlab-token").and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !constant_eq(token, &conn.webhook_secret) {
        return error(StatusCode::UNAUTHORIZED, "the webhook's secret token does not match");
    }
    if serde_json::from_slice::<Json>(&body).map(|p| !p.is_object()).unwrap_or(true) {
        return error(StatusCode::BAD_REQUEST, "body is not a JSON object");
    }
    // GitLab sends the same `Idempotency-Key` when it retries a delivery (17.4+).
    let key = headers.get("idempotency-key").and_then(|v| v.to_str().ok()).map(str::trim).filter(|k| !k.is_empty() && k.len() <= 200).map(str::to_string);
    let now = st.store.now_ms();
    let recorded = st.store.with_conn(|c| -> rusqlite::Result<Option<i64>> {
        ensure_deliveries(c)?;
        c.execute("DELETE FROM gitlab_deliveries WHERE done_at IS NOT NULL AND received_at < ?1", [now - DELIVERIES_KEPT_MS])?;
        let n = c.execute(
            "INSERT OR IGNORE INTO gitlab_deliveries (idempotency_key, payload, received_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![key, String::from_utf8_lossy(&body), now],
        )?;
        Ok((n == 1).then(|| c.last_insert_rowid()))
    });
    let id = match recorded {
        Ok(Some(id)) => id,
        Ok(None) => return reply(StatusCode::OK, json!({ "ok": true, "ignored": "delivery already received" })),
        Err(e) => return internal(e),
    };
    let store = st.store.clone();
    tokio::spawn(async move { drain(&store).await });
    reply(StatusCode::OK, json!({ "ok": true, "delivery": id, "queued": true }))
}

/// Recorded deliveries are kept this long after they are applied (GitLab retries for less).
const DELIVERIES_KEPT_MS: i64 = 8 * 86_400_000;

fn ensure_deliveries(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS gitlab_deliveries (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            idempotency_key TEXT UNIQUE,
            payload TEXT,
            received_at INTEGER NOT NULL,
            done_at INTEGER,
            result TEXT
        )",
    )
}

/// One drain at a time for the whole process, so deliveries apply in the order they arrived.
static DRAINING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Apply every recorded delivery not yet applied, oldest first: read what the token adds
/// (reviewers, approvals, mergeability), then apply. Runs after each delivery and at start-up.
pub async fn drain(store: &std::sync::Arc<Store>) {
    let _one = DRAINING.lock().await;
    loop {
        let next = store.with_conn(|c| -> rusqlite::Result<Option<(i64, String)>> {
            ensure_deliveries(c)?;
            c.query_row("SELECT id, payload FROM gitlab_deliveries WHERE done_at IS NULL ORDER BY id LIMIT 1", [], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default()))).optional()
        });
        let Ok(Some((id, raw))) = next else { return };
        let result = apply_delivery(store, &raw).await;
        let result = match result {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("GitLab webhook failed: {e}");
                json!({ "ok": false, "error": "the event could not be applied" })
            }
        };
        let now = store.now_ms();
        let saved = store.with_conn(|c| c.execute("UPDATE gitlab_deliveries SET done_at = ?2, result = ?3, payload = NULL WHERE id = ?1", rusqlite::params![id, now, result.to_string()]));
        if saved.is_err() {
            return;
        }
    }
}

async fn apply_delivery(store: &std::sync::Arc<Store>, raw: &str) -> anyhow::Result<Json> {
    let payload: Json = serde_json::from_str(raw)?;
    let Some(conn) = connection(store)? else { return Ok(json!({ "ok": true, "ignored": "GitLab was disconnected" })) };
    // Fill in what the event leaves out before applying it.
    let mr_iid = match payload["object_kind"].as_str().unwrap_or_default() {
        "merge_request" => payload["object_attributes"]["iid"].as_i64(),
        "pipeline" => payload["merge_request"]["iid"].as_i64(),
        _ => None,
    };
    let project = project_id(&payload["project"]["id"]).or_else(|| project_id(&payload["project_id"]));
    let extra = match (mr_iid, &project) {
        (Some(iid), Some(p)) => details(store, &conn, p, iid).await,
        _ => Details::default(),
    };
    let store = store.clone();
    let domain = conn.domain();
    tokio::task::spawn_blocking(move || handle_event(&store, &domain, &payload, &extra)).await?
}

/// What applying a recorded delivery gave (`None` while it waits).
pub fn delivery_result(store: &Store, id: i64) -> Option<Json> {
    store
        .with_conn(|c| {
            ensure_deliveries(c)?;
            c.query_row("SELECT result FROM gitlab_deliveries WHERE id = ?1 AND done_at IS NOT NULL", [id], |r| r.get::<_, Option<String>>(0)).optional()
        })
        .ok()
        .flatten()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
}

/// Apply deliveries recorded before a restart.
pub fn spawn(store: std::sync::Arc<Store>) {
    tokio::spawn(async move { drain(&store).await });
}

/// Apply one verified delivery. `extra` holds what the token read for its merge request.
pub fn handle_event(store: &Store, domain: &str, payload: &Json, extra: &Details) -> anyhow::Result<Json> {
    let _one = APPLYING.lock().unwrap_or_else(|e| e.into_inner());
    let kind = payload["object_kind"].as_str().unwrap_or_default();
    if matches!(kind, "merge_request" | "pipeline" | "note") {
        store.ensure_system_user(GITLAB_USER_ID, "GitLab", "#FC6D26")?;
    }
    match kind {
        "merge_request" => merge_request(store, domain, payload, extra),
        "pipeline" => pipeline(store, payload, extra),
        "note" => note(store, payload),
        // Commit messages are not parsed for links.
        "push" | "tag_push" => Ok(json!({ "ok": true, "ignored": "GitLab: commit messages are not parsed for links" })),
        other => Ok(json!({ "ok": true, "ignored": other })),
    }
}

fn repo_of(payload: &Json) -> String {
    payload["project"]["path_with_namespace"].as_str().unwrap_or_default().to_string()
}

/// A pipeline status as checks: success, failure or pending; `None` when it says nothing.
pub fn checks_of(status: &str) -> Option<&'static str> {
    match status {
        "success" => Some("success"),
        "failed" | "canceled" => Some("failure"),
        "created" | "waiting_for_resource" | "preparing" | "pending" | "running" | "scheduled" | "waiting_for_callback" => Some("pending"),
        _ => None,
    }
}

/// GitLab's `detailed_merge_status` as the engine's mergeability: `clean` when it can merge,
/// `blocked` when approvals, pipelines, threads or conflicts hold it back.
pub fn mergeable_of(detailed: &str) -> Option<&'static str> {
    match detailed {
        "mergeable" => Some("clean"),
        "ci_must_pass" | "ci_still_running" | "not_approved" | "blocked_status" | "discussions_not_resolved" | "requested_changes" | "conflict" | "need_rebase" | "draft_status"
        | "jira_association_missing" | "approvals_syncing" | "not_open" | "merge_request_blocked" | "status_checks_must_pass" | "security_policy_violations" => Some("blocked"),
        _ => None,
    }
}

/// A reviewer's state from GitLab's reviewers API.
fn review_state(s: &str) -> &'static str {
    match s {
        "approved" => "approved",
        "requested_changes" => "changes_requested",
        "reviewed" => "commented",
        _ => "requested",
    }
}

/// The attachment's reviewers: the reviewers API's people with their states, approvers on top
/// (an approval counts as a review), the most recent activity first, at most
/// [`REVIEWERS_SHOWN`]. `now` stamps activity GitLab gives no time for.
pub fn reviewers(previous: Option<&Map<String, Json>>, event_reviewers: &Json, extra: &Details, actor: Option<(&str, Option<&str>, &str)>, now: &str) -> Vec<Json> {
    let mut list: Vec<Json> = previous.and_then(|p| p.get("reviewers")).and_then(Json::as_array).cloned().unwrap_or_default();
    // `at`: when someone first appears; a later change of state is activity now.
    let mut touch = |login: &str, avatar: Option<&str>, state: &str, at: &str| {
        match list.iter_mut().find(|r| r["login"] == login) {
            Some(r) => {
                if r["state"] != state {
                    r["state"] = json!(state);
                    r["at"] = json!(now);
                }
                if avatar.is_some() {
                    r["avatar_url"] = json!(avatar);
                }
            }
            None => list.push(json!({ "login": login, "avatar_url": avatar, "team": false, "state": state, "at": at })),
        }
    };
    if let Some(api) = extra.reviewers.as_array() {
        for r in api {
            let Some(login) = r["user"]["username"].as_str() else { continue };
            let at = r["created_at"].as_str().unwrap_or(now);
            touch(login, r["user"]["avatar_url"].as_str(), review_state(r["state"].as_str().unwrap_or("unreviewed")), at);
        }
    } else {
        for r in event_reviewers.as_array().into_iter().flatten() {
            let Some(login) = r["username"].as_str() else { continue };
            let state = r["state"].as_str().map(review_state).unwrap_or("requested");
            touch(login, r["avatar_url"].as_str(), state, now);
        }
    }
    for a in extra.approvals["approved_by"].as_array().into_iter().flatten() {
        if let Some(login) = a["user"]["username"].as_str() {
            touch(login, a["user"]["avatar_url"].as_str(), "approved", now);
        }
    }
    if let Some((login, avatar, state)) = actor {
        touch(login, avatar, state, now);
    }
    // People no longer reviewing (removed without a review) drop out.
    if let Some(api) = extra.reviewers.as_array() {
        let approvers: Vec<&str> = extra.approvals["approved_by"].as_array().into_iter().flatten().filter_map(|a| a["user"]["username"].as_str()).collect();
        list.retain(|r| r["state"] != "requested" || api.iter().any(|x| x["user"]["username"] == r["login"]) || approvers.contains(&r["login"].as_str().unwrap_or_default()));
    }
    list.sort_by(|a, b| b["at"].as_str().unwrap_or_default().cmp(a["at"].as_str().unwrap_or_default()));
    list.truncate(REVIEWERS_SHOWN);
    list
}

/// Every required approval is given (and at least one person approved).
fn approved(extra: &Details) -> Option<bool> {
    let a = &extra.approvals;
    if a.is_null() {
        return None;
    }
    let given = a["approved_by"].as_array().is_some_and(|l| !l.is_empty());
    Some(given && a["approvals_left"].as_i64().unwrap_or(0) <= 0)
}

/// The merge request's state as Tangent shows it, from metadata that already holds this event's
/// reviewers, approvals, checks and mergeability.
pub fn mr_state(gitlab_state: &str, draft: bool, labels: &[String], merge_label: &str, meta: &Map<String, Json>) -> &'static str {
    match gitlab_state {
        "merged" => return "merged",
        "closed" => return if labels.iter().any(|l| l.eq_ignore_ascii_case(merge_label)) { "merged" } else { "closed" },
        _ => {}
    }
    if draft {
        return "draft";
    }
    let people: Vec<&Json> = meta.get("reviewers").and_then(Json::as_array).into_iter().flatten().collect();
    if people.iter().any(|r| r["state"] == "changes_requested") {
        return "changes_requested";
    }
    if meta.get("approved").and_then(Json::as_bool) == Some(true) {
        return "approved";
    }
    if !people.is_empty() { "review_requested" } else { "open" }
}

fn merge_request(store: &Store, domain: &str, payload: &Json, extra: &Details) -> anyhow::Result<Json> {
    let attrs = &payload["object_attributes"];
    let url = attrs["url"].as_str().filter(|u| !u.is_empty()).ok_or_else(|| anyhow::anyhow!("merge request without a url"))?.to_string();
    let repo = repo_of(payload);
    let action = attrs["action"].as_str().unwrap_or("update");
    let settings = store.with_conn(codehost::Settings::read)?;
    let labels: Vec<String> = payload["labels"].as_array().or(attrs["labels"].as_array()).into_iter().flatten().filter_map(|l| l["title"].as_str().map(str::to_string)).collect();
    let mr = &extra.merge_request;
    let gl_state = mr["state"].as_str().or(attrs["state"].as_str()).unwrap_or("opened").to_string();
    let draft = mr["draft"].as_bool().or(attrs["draft"].as_bool()).or(attrs["work_in_progress"].as_bool()).unwrap_or(false);
    let queued = gl_state == "closed" && labels.iter().any(|l| l.eq_ignore_ascii_case(&settings.merge_label));
    let event = match action {
        "merge" => "pull_request.merged".to_string(),
        "close" if queued => "pull_request.merged".to_string(),
        "approved" | "approval" => "review.approved".to_string(),
        "unapproved" | "unapproval" => "review.dismissed".to_string(),
        other => format!("pull_request.{other}"),
    };
    let now = crate::time::format_ts(store.now_ms());
    let info = codehost::PullRequest {
        provider: PROVIDER.into(),
        actor: GITLAB_USER_ID.into(),
        author_id: None,
        url,
        repo: repo.clone(),
        number: attrs["iid"].as_i64().unwrap_or_default(),
        title: attrs["title"].as_str().unwrap_or_default().into(),
        body: attrs["description"].as_str().unwrap_or_default().into(),
        branch: attrs["source_branch"].as_str().unwrap_or_default().into(),
        base: attrs["target_branch"].as_str().unwrap_or_default().into(),
        author: payload["user"]["username"].as_str().filter(|_| action == "open").map(str::to_string),
        updated_at: attrs["updated_at"].as_str().unwrap_or_default().into(),
        event,
        semantic: None,
    };
    let actor_review = match action {
        "approved" | "approval" => payload["user"]["username"].as_str().map(|l| (l, payload["user"]["avatar_url"].as_str(), "approved")),
        _ => None,
    };
    let build = |previous: Option<&Map<String, Json>>| -> Map<String, Json> {
        let mut meta = Map::new();
        let head = mr["sha"].as_str().or(attrs["last_commit"]["id"].as_str());
        let new_head = matches!((previous.and_then(|p| p.get("head_sha")).and_then(Json::as_str), head), (Some(a), Some(b)) if a != b);
        for key in ["checks", "mergeable_state", "author", "author_avatar"] {
            if new_head && matches!(key, "checks" | "mergeable_state") {
                meta.insert(key.into(), Json::Null);
            } else if let Some(v) = previous.and_then(|p| p.get(key)) {
                meta.insert(key.into(), v.clone());
            }
        }
        if action == "open" || !meta.contains_key("author") {
            if let Some(a) = mr["author"]["username"].as_str().or(info.author.as_deref()) {
                meta.insert("author".into(), json!(a));
                meta.insert("author_avatar".into(), mr["author"]["avatar_url"].clone());
            }
        }
        meta.insert("reviewers".into(), Json::Array(reviewers(previous, &payload["reviewers"], extra, actor_review, &now)));
        match approved(extra) {
            Some(a) => {
                meta.insert("approved".into(), json!(a));
            }
            None => {
                if actor_review.is_some() {
                    meta.insert("approved".into(), json!(true));
                } else if matches!(action, "unapproved" | "unapproval") {
                    meta.insert("approved".into(), json!(false));
                } else if let Some(v) = previous.and_then(|p| p.get("approved")) {
                    meta.insert("approved".into(), v.clone());
                }
            }
        }
        if let Some(c) = mr["head_pipeline"]["status"].as_str().and_then(checks_of) {
            meta.insert("checks".into(), json!(c));
        }
        let detailed = mr["detailed_merge_status"].as_str().or(attrs["detailed_merge_status"].as_str()).unwrap_or_default();
        if let Some(m) = mergeable_of(detailed) {
            meta.insert("mergeable_state".into(), json!(m));
        }
        let state = mr_state(&gl_state, draft, &labels, &settings.merge_label, &meta);
        for (k, v) in [
            ("provider", json!(PROVIDER)),
            ("repo", json!(repo)),
            ("number", attrs["iid"].clone()),
            ("state", json!(state)),
            ("branch", attrs["source_branch"].clone()),
            ("base", attrs["target_branch"].clone()),
            ("head_sha", json!(head)),
            ("merge_sha", attrs["merge_commit_sha"].clone()),
            ("labels", json!(labels)),
            ("merged_by_queue", json!(queued)),
            ("updated_at", attrs["updated_at"].clone()),
            ("project_id", payload["project"]["id"].clone()),
            ("pr_id", attrs["id"].clone()),
            ("host", json!(domain)),
        ] {
            meta.insert(k.into(), v);
        }
        meta
    };
    codehost::apply_pull_request(store, &info, &build)
}

/// Merge request pipelines record checks, then the mergeability GitLab reports after them.
fn pipeline(store: &Store, payload: &Json, extra: &Details) -> anyhow::Result<Json> {
    let attrs = &payload["object_attributes"];
    let mr_iid = payload["merge_request"]["iid"].as_i64();
    let from_mr = attrs["source"] == "merge_request_event" || attrs["ref"].as_str().is_some_and(|r| r.starts_with("refs/merge-requests/"));
    let Some(iid) = mr_iid.filter(|_| from_mr) else { return Ok(json!({ "ok": true, "ignored": "not a merge request pipeline" })) };
    let checks = attrs["status"].as_str().and_then(checks_of);
    let settings = store.with_conn(codehost::Settings::read)?;
    let detailed = extra.merge_request["detailed_merge_status"].as_str().or(payload["merge_request"]["detailed_merge_status"].as_str()).unwrap_or_default().to_string();
    let sha = attrs["sha"].as_str().map(str::to_string);
    let approved_now = approved(extra);
    let now = crate::time::format_ts(store.now_ms());
    let patch = |m: &mut Map<String, Json>| -> bool {
        let before = Json::Object(m.clone());
        // A pipeline for an older head says nothing about this one.
        if let (Some(head), Some(sha)) = (m.get("head_sha").and_then(Json::as_str), sha.as_deref())
            && head != sha
        {
            return false;
        }
        if let Some(c) = checks {
            m.insert("checks".into(), json!(c));
        }
        if let Some(ms) = mergeable_of(&detailed) {
            m.insert("mergeable_state".into(), json!(ms));
        }
        if let Some(a) = approved_now {
            m.insert("approved".into(), json!(a));
        }
        if !extra.reviewers.is_null() || !extra.approvals.is_null() {
            let r = reviewers(Some(&m.clone()), &Json::Null, extra, None, &now);
            m.insert("reviewers".into(), Json::Array(r));
        }
        let gl = m.get("state").and_then(Json::as_str).unwrap_or("open").to_string();
        if !matches!(gl.as_str(), "merged" | "closed" | "draft") {
            let labels: Vec<String> = m.get("labels").and_then(Json::as_array).into_iter().flatten().filter_map(|l| l.as_str().map(str::to_string)).collect();
            let state = mr_state("opened", false, &labels, &settings.merge_label, m);
            m.insert("state".into(), json!(state));
        }
        Json::Object(m.clone()) != before
    };
    let mut out = codehost::refresh_pull_request(store, GITLAB_USER_ID, PROVIDER, &repo_of(payload), codehost::Select::Number(iid), true, &patch)?;
    out["checks"] = json!(checks);
    Ok(out)
}

/// Comments on a merge request: deploy previews only. Comments never link issues.
fn note(store: &Store, payload: &Json) -> anyhow::Result<Json> {
    let attrs = &payload["object_attributes"];
    if attrs["noteable_type"] != "MergeRequest" {
        return Ok(json!({ "ok": true, "ignored": "not a merge request comment" }));
    }
    let Some(iid) = payload["merge_request"]["iid"].as_i64() else { return Ok(json!({ "ok": true, "ignored": "no merge request" })) };
    let from_bot = is_bot(&payload["user"]);
    let found = codehost::previews_in(attrs["note"].as_str().unwrap_or_default(), from_bot);
    if found.is_empty() {
        return Ok(json!({ "ok": true, "previews": 0 }));
    }
    let now = crate::time::format_ts(store.now_ms());
    let mut out = codehost::refresh_pull_request(store, GITLAB_USER_ID, PROVIDER, &repo_of(payload), codehost::Select::Number(iid), false, &|m| codehost::merge_previews(m, &found, &now))?;
    out["previews"] = json!(found.len());
    Ok(out)
}

/// A GitLab bot account: the user object's `bot` flag when GitLab sends it, or the usernames
/// GitLab gives its bot users: project and group access tokens (`project_12_bot`,
/// `group_34_bot_0a1b…`) and service accounts (`service_account_…`). A person whose name
/// merely contains "bot" (abbott, robotics) is not one.
pub fn is_bot(user: &Json) -> bool {
    if user["bot"].as_bool() == Some(true) {
        return true;
    }
    let name = user["username"].as_str().unwrap_or_default();
    if name.starts_with("service_account_") && name.len() > "service_account_".len() {
        return true;
    }
    let token_bot = |rest: &str| {
        let Some((digits, tail)) = rest.split_once("_bot") else { return false };
        !digits.is_empty()
            && digits.chars().all(|c| c.is_ascii_digit())
            && (tail.is_empty() || tail.strip_prefix('_').is_some_and(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_alphanumeric())))
    };
    name.strip_prefix("project_").is_some_and(token_bot) || name.strip_prefix("group_").is_some_and(token_bot)
}

// ---- linkbacks ---------------------------------------------------------------------------------

/// Where a merge request's linkback goes: its project id and iid.
pub fn linkback_target(meta: &Json) -> Option<Json> {
    let project = project_id(&meta["project_id"])?;
    let iid = meta["number"].as_i64()?;
    Some(json!({ "project": project, "iid": iid }))
}

/// Post one linkback as the token's owner. Read-only tokens post nothing.
pub async fn post_linkback(store: &Store, target: &Json, body: &str) -> Result<(), String> {
    let conn = connection(store).map_err(|e| e.to_string())?.ok_or("GitLab is not connected")?;
    if !conn.can_write() {
        return Err("the token is read-only (read_api)".into());
    }
    let project = target["project"].as_str().filter(|p| p.chars().all(|c| c.is_ascii_digit())).ok_or("bad project")?;
    let iid = target["iid"].as_i64().ok_or("bad merge request")?;
    let path = format!("/projects/{}/merge_requests/{}/notes", encode_segment(project), encode_segment(&iid.to_string()));
    api(store, &conn, reqwest::Method::POST, &path, Some(json!({ "body": body }))).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_addresses() {
        assert_eq!(parse_version("16.2.1-ee"), Some((16, 2)));
        assert!(parse_version("15.5.0").unwrap() < MIN_VERSION && parse_version("15.6.0").unwrap() >= MIN_VERSION);
        assert_eq!(normalize_base("gitlab.example.com/").unwrap(), "https://gitlab.example.com");
        assert!(normalize_base("https://gitlab.example.com/group").is_err());
    }

    #[test]
    fn pipeline_and_merge_statuses() {
        assert_eq!(checks_of("running"), Some("pending"));
        assert_eq!(checks_of("failed"), Some("failure"));
        assert_eq!(mergeable_of("mergeable"), Some("clean"));
        assert_eq!(mergeable_of("ci_still_running"), Some("blocked"));
        assert_eq!(mergeable_of("checking"), None);
    }

    #[test]
    fn keeps_the_three_latest_reviewers() {
        let extra = Details {
            reviewers: json!([
                {"user": {"username": "a"}, "state": "unreviewed", "created_at": "2026-12-01T01:00:00Z"},
                {"user": {"username": "b"}, "state": "reviewed", "created_at": "2026-12-01T02:00:00Z"},
                {"user": {"username": "c"}, "state": "requested_changes", "created_at": "2026-12-01T03:00:00Z"},
                {"user": {"username": "d"}, "state": "approved", "created_at": "2026-12-01T04:00:00Z"}
            ]),
            ..Default::default()
        };
        let list = reviewers(None, &Json::Null, &extra, None, "2026-12-01T05:00:00Z");
        let logins: Vec<&str> = list.iter().map(|r| r["login"].as_str().unwrap()).collect();
        assert_eq!(logins, ["d", "c", "b"]);
        assert_eq!(list[1]["state"], "changes_requested");
    }
}
