//! A pull request's detail, read from and acted on at GitHub (REV-08 … REV-34): the apps' PR
//! view. Nothing here is stored: every call goes to GitHub through the GitHub App client
//! (`github_app.rs`, `outbound.rs`), keyed by host, `owner/name` and number, so it stands
//! apart from any synced pull request rows.
//!
//! - **Who GitHub sees.** A person who connected their GitHub account through the app's OAuth
//!   client has a user-to-server token (a personal connection, provider [`USER_PROVIDER`],
//!   account = the host's domain, sealed at rest; refreshed when it expires). Calls then act
//!   as them, so GitHub enforces their own permissions (reviews, merging, bypassing branch
//!   protection, labels). Without one, Tangent reads as the app installation, and the only
//!   writes it allows are comments and review-comment replies, posted by the app with a line
//!   naming the person ("attribution"). Verdicts, merges, labels and reactions need the
//!   person's own account, as GitHub would.
//! - **Who may look.** Members (never guests). With their own sign-in, every pull request GitHub
//!   shows them; without one, those in repositories the workspace opened to code
//!   access (GIT-02), on github.com or a ghe.com domain (not GitHub Enterprise Server, which
//!   gets no code access).
//! - **Reads** (`GET /api/github/pr/{owner}/{repo}/{number}`): the pull request, its
//!   conversation comments, reviews and review comments (REST), the repository's labels, and
//!   one GraphQL query for checks, merge readiness, the repository's merge methods and the
//!   viewer's right to bypass. Stacks are inferred from branches (REST) and their members'
//!   review and check states come from one more GraphQL query. A pull request GitHub reports
//!   in a native stack (its `stack` field) reads as `native` (REV-18): merging it goes through
//!   GitHub's asynchronous merge (`merge-async`), which merges every open pull request below it
//!   too; the apps say how many it affects and follow GitHub's progress
//!   (`GET …/merge-async/{uuid}`). Inferred chains merge each pull request on its own.
//! - **Writes**: comments, inline threads and replies, reactions, review verdicts, merges
//!   (with the bypass confirm), label edits. Each is one REST call, never retried (a retry
//!   could post twice), and audited.
//! - **Metadata blocks** (`pr_extension.rs`) give each comment its agent attribution and the
//!   pull request its risk score.

use crate::Store;
use crate::audit;
use crate::auth::{error, internal, json_body, reply};
use crate::compat::CompatState;
use crate::github_app::{API_VERSION, Host, Settings, hosts, installation_for_repo, installation_token, valid_repo};
use crate::pr_extension;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use rusqlite::OptionalExtension;
use serde_json::{Map, Value as Json, json};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// A person's GitHub user-to-server token: a personal `integration_connections` row.
pub const USER_PROVIDER: &str = "github_user";
pub const REACTIONS: &[&str] = &["+1", "-1", "laugh", "confused", "heart", "hooray", "rocket", "eyes"];
const MERGE_ORDER: &[&str] = &["squash", "merge", "rebase"];
const BODY_MAX: usize = 65_536;
const STACK_MAX: usize = 6;
/// Most items read from one paged GitHub list (comments, reviews, review comments, labels,
/// changed files): GitHub's pages of 100, followed through the `Link` header up to this.
pub const PAGE_CAP: usize = 1000;
/// Where a person connects GitHub: the start of every "act as yourself" refusal.
pub const CONNECT_GITHUB: &str = "Connect GitHub in Settings";
/// GitHub refused the person's saved sign-in: only signing in again helps.
pub const RECONNECT: &str = "GitHub no longer accepts your sign-in. Reconnect GitHub to go on.";

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/github/pr/{owner}/{repo}/{number}", get(detail))
        .route("/api/github/pr/{owner}/{repo}/{number}/media", get(crate::pr_media::media))
        .route("/api/github/pr/{owner}/{repo}/{number}/comments", post(post_comment))
        .route("/api/github/pr/{owner}/{repo}/{number}/review-comments", post(post_review_comment))
        .route("/api/github/pr/{owner}/{repo}/{number}/reactions", post(post_reaction).delete(delete_reaction))
        .route("/api/github/pr/{owner}/{repo}/{number}/reviews", post(post_review))
        .route("/api/github/pr/{owner}/{repo}/{number}/merge", put(put_merge))
        .route("/api/github/pr/{owner}/{repo}/{number}/merge-async/{uuid}", get(merge_progress))
        .route("/api/github/pr/{owner}/{repo}/{number}/labels", put(put_labels))
}

// ---- who and where ---------------------------------------------------------------------------

/// How Tangent talks to GitHub for this person.
#[derive(Clone, Debug)]
pub(crate) enum Actor {
    /// Their own user-to-server token.
    User { token: String, login: Option<String> },
    /// The app installation's token (reads, attributed comments).
    App { token: String },
}

impl Actor {
    pub(crate) fn token(&self) -> &str {
        match self {
            Actor::User { token, .. } | Actor::App { token } => token,
        }
    }
    fn is_user(&self) -> bool {
        matches!(self, Actor::User { .. })
    }
}

pub(crate) struct Target {
    pub(crate) host: Host,
    pub(crate) repo: String,
    pub(crate) number: i64,
    pub(crate) user: String,
    pub(crate) user_name: String,
    pub(crate) actor: Actor,
    /// An admin opened this repository to code access, so the workspace's AI may read it too.
    pub(crate) shared: bool,
}

impl Target {
    pub(crate) fn base(&self) -> String {
        format!("/repos/{}", self.repo)
    }
    /// The connection whose health a call records: the app's, never a person's failures.
    pub(crate) fn connection(&self) -> Option<&str> {
        (!self.actor.is_user()).then_some(self.host.id.as_str())
    }
    /// Why GitHub refused, in words that say what to do next.
    pub(crate) fn refused(&self, st: &CompatState, e: &GhError) -> Response {
        match &self.actor {
            Actor::User { login, .. } => {
                if e.status == Some(401) {
                    mark_refused(&st.store, &self.user, &self.host.domain);
                }
                e.explain(login.as_deref().or(Some("your account")), &self.repo)
            }
            Actor::App { .. } => e.explain(None, &self.repo),
        }
    }
    fn need_user(&self, what: &str) -> Result<(), Response> {
        if self.actor.is_user() {
            Ok(())
        } else {
            Err(error(StatusCode::FORBIDDEN, format!("{CONNECT_GITHUB} to {what}.")))
        }
    }
}

fn now_secs(store: &Store) -> i64 {
    let _ = store;
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or_default()
}

/// The OAuth endpoints' origin: the host's web address, or the custom API address's origin when
/// an admin pointed the app at a stand-in or proxy.
fn oauth_base(host: &Host) -> String {
    let default_api = match host.kind.as_str() {
        "github" => "https://api.github.com".to_string(),
        "ghe_cloud" => format!("https://api.{}", host.domain),
        _ => format!("https://{}/api/v3", host.domain),
    };
    if host.api_url == default_api { host.web_url.clone() } else { host.api_url.trim_end_matches("/api/v3").to_string() }
}

/// Save a person's user-to-server token from GitHub's token response (`account.rs` on linking,
/// and after a refresh).
pub fn save_user_token(store: &Store, user: &str, domain: &str, token: &Json, login: Option<&str>) -> anyhow::Result<()> {
    let creds = user_credentials(store, token, login)?;
    crate::connections::save(store, &crate::connections::NewConnection { provider: USER_PROVIDER, user_id: Some(user), account: Some(domain), credentials: &creds, created_by: user })?;
    Ok(())
}

/// Whether the person has a sign-in saved for `domain`: `active`, or `error` once GitHub refused it.
pub(crate) fn sign_in(c: &rusqlite::Connection, user: &str, domain: &str) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT status FROM integration_connections WHERE provider = ?1 AND user_id = ?2 AND lower(COALESCE(account, 'github.com')) = lower(?3)",
        rusqlite::params![USER_PROVIDER, user, domain],
        |r| r.get(0),
    )
    .optional()
}

/// GitHub answered 401 to the person's sign-in. It stays saved but idle until they sign in again.
pub(crate) fn mark_refused(store: &Store, user: &str, domain: &str) {
    let now = crate::time::format_ts(store.now_ms());
    let _ = store.with_conn(|c| {
        c.execute(
            "UPDATE integration_connections SET status = 'error', last_error = 'the sign-in was refused', last_error_at = ?4, updated_at = ?4
             WHERE provider = ?1 AND user_id = ?2 AND lower(COALESCE(account, 'github.com')) = lower(?3)",
            rusqlite::params![USER_PROVIDER, user, domain, now],
        )
    });
}

/// Where a person's own sign-in works: a registered host, or github.com, which needs no app.
pub(crate) fn person_host(store: &Store, domain: &str) -> Option<Host> {
    match crate::github_app::host_by_domain(store, domain) {
        Ok(Some(h)) => (!h.is_server()).then_some(h),
        Ok(None) => domain.eq_ignore_ascii_case("github.com").then(|| Host::public_github(store)),
        Err(_) => None,
    }
}

pub(crate) fn user_credentials(store: &Store, token: &Json, login: Option<&str>) -> anyhow::Result<Json> {
    let Some(access) = token["access_token"].as_str() else { anyhow::bail!("no access token") };
    let now = now_secs(store);
    let creds = json!({
        "access_token": access,
        "refresh_token": token["refresh_token"],
        "expires_at": token["expires_in"].as_i64().map(|s| now + s),
        "refresh_expires_at": token["refresh_token_expires_in"].as_i64().map(|s| now + s),
        "login": login,
    });
    Ok(creds)
}

/// Forget a person's tokens (on unlinking their GitHub account).
pub fn forget_user_tokens(c: &rusqlite::Connection, user: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM integration_connections WHERE provider = ?1 AND user_id = ?2", rusqlite::params![USER_PROVIDER, user]).map(|_| ())
}

/// The person's user-to-server token for `host` and the GitHub login it belongs to (when
/// known), refreshed when it has expired.
pub(crate) async fn user_token(store: &Store, host: &Host, user: &str) -> Option<(String, Option<String>)> {
    let id: String = store
        .with_conn(|c| {
            c.query_row(
                "SELECT id FROM integration_connections WHERE provider = ?1 AND user_id = ?2 AND lower(COALESCE(account, 'github.com')) = lower(?3)",
                rusqlite::params![USER_PROVIDER, user, host.domain],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten()?;
    let creds = crate::connections::credentials(store, &id).ok().flatten()?;
    let login = creds["login"].as_str().map(str::to_string);
    let access = creds["access_token"].as_str()?.to_string();
    let now = now_secs(store);
    match creds["expires_at"].as_i64() {
        Some(exp) if exp <= now + 60 => {}
        _ => return Some((access, login)),
    }
    // Expired: trade the refresh token for a new pair.
    let refresh = creds["refresh_token"].as_str()?;
    if creds["refresh_expires_at"].as_i64().is_some_and(|e| e <= now) {
        return None;
    }
    let (Some(cid), Some(secret)) = (host.client_id.as_deref(), host.client_secret.as_deref()) else { return None };
    let url = format!("{}/login/oauth/access_token", oauth_base(host));
    let form = serde_urlencoded::to_string([("client_id", cid), ("client_secret", secret), ("grant_type", "refresh_token"), ("refresh_token", refresh)]).ok()?;
    let addr = crate::outbound::guard(store, &url).await.ok()?;
    let client = crate::outbound::pinned_client(&addr.0, addr.1, Duration::from_secs(15));
    let res = crate::outbound::send(store, None, &[], || {
        client.post(&url).header("accept", "application/json").header("content-type", "application/x-www-form-urlencoded").header("user-agent", "tangent").body(form.clone())
    })
    .await
    .ok()?;
    let token: Json = serde_json::from_slice(&res.bytes().await.ok()?).ok()?;
    save_user_token(store, user, &host.domain, &token, login.as_deref()).ok()?;
    Some((token["access_token"].as_str()?.to_string(), login))
}

pub(crate) async fn target(st: &CompatState, headers: &HeaderMap, owner: &str, name: &str, number: &str, host_q: Option<&String>) -> Result<Target, Response> {
    let user = crate::auth::signed_in(&st.store, headers)?;
    let (role, user_name) = st
        .store
        .with_conn(|c| -> rusqlite::Result<(Option<String>, String)> {
            Ok((crate::auth::role_of(c, &user)?, c.query_row("SELECT name FROM users WHERE id = ?1", [&user], |r| r.get(0)).optional()?.unwrap_or_default()))
        })
        .map_err(internal)?;
    if role.as_deref().is_none_or(|r| r == "guest") {
        return Err(error(StatusCode::FORBIDDEN, "guests cannot open pull requests"));
    }
    let repo = format!("{owner}/{name}");
    if !valid_repo(&repo) {
        return Err(error(StatusCode::BAD_REQUEST, "the repository must be owner/name"));
    }
    let Some(number) = number.parse::<i64>().ok().filter(|n| *n > 0) else { return Err(error(StatusCode::BAD_REQUEST, "number is the pull request's number")) };
    let all = hosts(&st.store).map_err(internal)?;
    let settings = st.store.with_conn(Settings::read).map_err(internal)?;
    let candidates: Vec<&Host> = all.iter().filter(|h| host_q.is_none_or(|q| h.domain.eq_ignore_ascii_case(q))).collect();
    if candidates.iter().all(|h| h.is_server()) && !candidates.is_empty() {
        return Err(error(StatusCode::BAD_REQUEST, "Pull requests on GitHub Enterprise Server open on GitHub, not in Tangent."));
    }
    let shared = |h: &Host| settings.code_access_for(&h.domain, &repo);
    // A repository the workspace opened first, then wherever the person signed in themselves:
    // there GitHub alone decides what they see.
    for h in candidates.iter().filter(|h| !h.is_server() && shared(h)) {
        let installation = st.store.with_conn(|c| installation_for_repo(c, &h.domain, &repo)).map_err(internal)?;
        let Some(installation) = installation else { continue };
        let actor = match user_token(&st.store, h, &user).await {
            Some((token, login)) => Actor::User { token, login },
            None => Actor::App { token: installation_token(&st.store, h, installation).await.map_err(|_| error(StatusCode::BAD_GATEWAY, format!("Tangent’s GitHub app couldn’t open {repo}. {CONNECT_GITHUB}, or ask an admin to check the app.")))? },
        };
        return Ok(Target { host: (*h).clone(), repo, number, user, user_name, actor, shared: true });
    }
    let mut domains: Vec<String> = candidates.iter().map(|h| h.domain.clone()).collect();
    if !domains.iter().any(|d| d.eq_ignore_ascii_case("github.com")) && host_q.is_none_or(|q| q.eq_ignore_ascii_case("github.com")) {
        domains.push("github.com".into());
    }
    let mut refused = false;
    for h in domains.iter().filter_map(|d| person_host(&st.store, d)) {
        if let Some((token, login)) = user_token(&st.store, &h, &user).await {
            let shared = shared(&h);
            return Ok(Target { host: h, repo, number, user, user_name, actor: Actor::User { token, login }, shared });
        }
        refused |= st.store.with_conn(|c| sign_in(c, &user, &h.domain)).map_err(internal)?.is_some();
    }
    if refused {
        return Err(coded(StatusCode::FORBIDDEN, "github_sign_in", RECONNECT));
    }
    Err(coded(StatusCode::FORBIDDEN, "github_not_connected", format!("{CONNECT_GITHUB} to open pull requests in {repo}.")))
}

/// An error with a `code` the apps act on (offer to connect or reconnect), beside its message.
fn coded(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    reply(status, json!({ "error": { "message": message.into(), "code": code } }))
}

// ---- calls -----------------------------------------------------------------------------------

#[derive(Debug)]
pub(crate) struct GhError {
    pub(crate) status: Option<u16>,
    pub(crate) message: String,
}

impl GhError {
    /// The answer for `repo`. `login`: the person GitHub refused, or `None` for the workspace's app.
    pub(crate) fn explain(&self, login: Option<&str>, repo: &str) -> Response {
        // A long answer arrives cut, so it may not parse: its message comes first.
        let said = serde_json::from_str::<Json>(&self.message).ok().and_then(|v| v["message"].as_str().map(str::to_string)).unwrap_or_else(|| {
            let cut = self.message.split_once("\"message\"").and_then(|(_, rest)| rest.split('"').nth(1)).filter(|m| !m.is_empty());
            cut.unwrap_or(&self.message).to_string()
        });
        let lower = said.to_ascii_lowercase();
        let owner = repo.split('/').next().unwrap_or(repo);
        let who = login.map(|l| if l.contains(' ') { l.to_string() } else { format!("@{l}") });
        // GraphQL's own errors arrive as 502 with words; a gateway's as a page or nothing.
        let offline = match self.status {
            None => true,
            Some(502) => lower.trim_start().starts_with('<') || lower.starts_with("http "),
            Some(s) => s >= 500,
        };
        if offline {
            return coded(StatusCode::BAD_GATEWAY, "github_offline", "GitHub didn’t answer. Try again in a moment.");
        }
        match (self.status, who) {
            (Some(401), Some(_)) => coded(StatusCode::FORBIDDEN, "github_sign_in", RECONNECT),
            (Some(401), None) => coded(StatusCode::FORBIDDEN, "github_app", format!("GitHub refused Tangent’s app. {CONNECT_GITHUB}, or ask an admin to check the app.")),
            (Some(403 | 429), _) if lower.contains("rate limit") => coded(StatusCode::TOO_MANY_REQUESTS, "github_rate_limited", "GitHub is limiting requests. Try again in a few minutes."),
            (Some(403), Some(_)) if lower.contains("saml") => coded(StatusCode::FORBIDDEN, "github_sso", format!("{owner} asks for single sign-on. Allow your GitHub sign-in for {owner} on GitHub, then try again.")),
            (Some(403), Some(_)) if lower.contains("not accessible by") => coded(StatusCode::FORBIDDEN, "github_scope", format!("Your GitHub sign-in may not do this in {repo}. Reconnect GitHub with access to pull requests.")),
            (Some(404), Some(who)) => coded(StatusCode::NOT_FOUND, "github_no_access", format!("GitHub doesn’t show this to {who}. Ask {owner} for access to {repo}, or connect another GitHub account.")),
            (Some(404), None) => coded(StatusCode::NOT_FOUND, "github_no_access", format!("Tangent’s GitHub app can’t see this in {repo}. {CONNECT_GITHUB}, or ask an admin to add the repository.")),
            (status, _) => {
                let status = match status {
                    Some(403) => StatusCode::FORBIDDEN,
                    Some(405 | 409) => StatusCode::CONFLICT,
                    Some(422) => StatusCode::UNPROCESSABLE_ENTITY,
                    _ => StatusCode::BAD_GATEWAY,
                };
                error(status, format!("GitHub: {said}"))
            }
        }
    }
}

/// One REST call with the target's token. Reads get one quick retry; writes none.
pub(crate) async fn rest(st: &CompatState, t: &Target, method: reqwest::Method, path: &str, body: Option<Json>) -> Result<Json, GhError> {
    let url = format!("{}{path}", t.host.api_url);
    send(st, t, method, &url, "application/vnd.github+json", body).await
}

pub(crate) async fn send(st: &CompatState, t: &Target, method: reqwest::Method, url: &str, accept: &str, body: Option<Json>) -> Result<Json, GhError> {
    call_with(&st.store, t.connection(), t.actor.token(), method, url, accept, body).await.map(|(v, _)| v)
}

/// One REST call to GitHub with `token` (a person's user-to-server token, or the app's): the
/// answer and the `Link` header's next page, if any. Reads get one quick retry; writes none (a
/// retry could act twice).
pub(crate) async fn call_as(store: &Store, connection: Option<&str>, token: &str, method: reqwest::Method, url: &str, body: Option<Json>) -> Result<(Json, Option<String>), GhError> {
    call_with(store, connection, token, method, url, "application/vnd.github+json", body).await
}

async fn call_with(store: &Store, connection: Option<&str>, token: &str, method: reqwest::Method, url: &str, accept: &str, body: Option<Json>) -> Result<(Json, Option<String>), GhError> {
    let (v, headers) = call_full(store, connection, token, method, url, accept, body).await?;
    Ok((v, headers.get("link").and_then(|v| v.to_str().ok()).and_then(next_link)))
}

/// The answer with its headers.
pub(crate) async fn call_full(store: &Store, connection: Option<&str>, token: &str, method: reqwest::Method, url: &str, accept: &str, body: Option<Json>) -> Result<(Json, HeaderMap), GhError> {
    let addr = crate::outbound::guard(store, url).await.map_err(|e| GhError { status: None, message: e.0 })?;
    let client = crate::outbound::pooled_client(&addr.0, addr.1, Duration::from_secs(20));
    // Only query operations are safe to replay. A branch mutation can land
    // even when GitHub returns a transient error to the caller.
    let read = method == reqwest::Method::GET || (method == reqwest::Method::POST
        && url.ends_with("/graphql")
        && body.as_ref().and_then(|b| b["query"].as_str()).is_some_and(|q| {
            let q = q.trim_start();
            q.starts_with("query ") || q.starts_with("query(") || q.starts_with('{')
        }));
    let delays: &[Duration] = if read { &[Duration::from_millis(300)] } else { &[] };
    let token = token.to_string();
    let res = crate::outbound::send(store, connection, delays, || {
        let mut r = client.request(method.clone(), url).bearer_auth(&token).header("accept", accept).header("x-github-api-version", API_VERSION).header("user-agent", "tangent");
        if let Some(b) = &body {
            r = r.header("content-type", "application/json").body(b.to_string());
        }
        r
    })
    .await
    .map_err(|e| GhError { status: e.status, message: e.message })?;
    let headers = res.headers().clone();
    let bytes = res.bytes().await.map_err(|e| GhError { status: None, message: e.to_string() })?;
    Ok((if bytes.is_empty() { Json::Null } else { serde_json::from_slice(&bytes).unwrap_or(Json::Null) }, headers))
}

/// The `rel="next"` address in a `Link` header (GitHub's pagination).
pub fn next_link(header: &str) -> Option<String> {
    header.split(',').find_map(|part| {
        let (url, params) = part.split_once(';')?;
        params.split(';').any(|p| p.trim().eq_ignore_ascii_case("rel=\"next\"")).then(|| url.trim().trim_start_matches('<').trim_end_matches('>').to_string())
    })
}

/// Every item of a paged GitHub list, following `Link: rel="next"` up to [`PAGE_CAP`] items.
/// Only pages on the same API host are followed. The first page's failure is the call's; a
/// later page's ends the list with what was read.
pub(crate) async fn rest_all(st: &CompatState, t: &Target, path: &str) -> Result<Vec<Json>, GhError> {
    let base = t.host.api_url.trim_end_matches('/').to_string();
    let mut url = format!("{base}{path}");
    let mut out: Vec<Json> = vec![];
    let mut first = true;
    loop {
        let page = call_with(&st.store, t.connection(), t.actor.token(), reqwest::Method::GET, &url, "application/vnd.github+json", None).await;
        let (v, next) = match page {
            Ok(p) => p,
            Err(e) if first => return Err(e),
            Err(e) => {
                tracing::warn!("GitHub list {path}: stopped after {} items: {}", out.len(), e.message);
                break;
            }
        };
        first = false;
        let items = v.as_array().cloned().unwrap_or_default();
        let empty = items.is_empty();
        out.extend(items);
        if out.len() >= PAGE_CAP {
            out.truncate(PAGE_CAP);
            break;
        }
        match next {
            Some(n) if !empty && n.starts_with(&format!("{base}/")) => url = n,
            _ => break,
        }
    }
    Ok(out)
}

/// GitHub's GraphQL endpoint for a host: `/graphql` beside the REST base (`/api/graphql` on
/// Enterprise Server's `/api/v3`).
pub fn graphql_url(api_url: &str) -> String {
    match api_url.strip_suffix("/api/v3") {
        Some(base) => format!("{base}/api/graphql"),
        None => format!("{}/graphql", api_url.trim_end_matches('/')),
    }
}

async fn graphql(st: &CompatState, t: &Target, query: &str, variables: Json) -> Result<Json, GhError> {
    let v = send(st, t, reqwest::Method::POST, &graphql_url(&t.host.api_url), "application/vnd.github+json", Some(json!({ "query": query, "variables": variables }))).await?;
    if let Some(errs) = v["errors"].as_array().filter(|e| !e.is_empty()) {
        return Err(GhError { status: Some(502), message: errs.iter().filter_map(|e| e["message"].as_str()).collect::<Vec<_>>().join("; ") });
    }
    Ok(v["data"].clone())
}

const READINESS: &str = "query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed viewerDefaultMergeMethod
    pullRequest(number: $number) {
      state isDraft mergeable mergeStateStatus reviewDecision viewerCanMergeAsAdmin baseRefName headRefOid
      commits(last: 1) { nodes { commit { statusCheckRollup { state contexts(first: 100) { nodes {
        __typename
        ... on CheckRun { name status conclusion detailsUrl isRequired(pullRequestNumber: $number) }
        ... on StatusContext { context state targetUrl isRequired(pullRequestNumber: $number) }
      } } } } } }
    }
  }
}";

/// What the timeline needs beyond the lists: the commits, and which threads are resolved.
const TIMELINE: &str = "query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      history: commits(last: 100) { totalCount nodes { commit { oid messageHeadline committedDate url author { name user { login avatarUrl } } } } }
      reviewThreads(first: 100) { nodes { isResolved comments(first: 1) { nodes { databaseId } } } }
    }
  }
}";

/// The open pull requests a stack is read from, newest activity first. Without their checks:
/// asking for a hundred rollups takes GitHub several seconds, so `stack` asks for its members only.
const OPEN_PULLS: &str = "query($owner: String!, $name: String!) {
  repository(owner: $owner, name: $name) {
    defaultBranchRef { name }
    pullRequests(states: OPEN, first: 100, orderBy: { field: UPDATED_AT, direction: DESC }) {
      nodes { number title isDraft isCrossRepository headRefName baseRefName url }
    }
  }
}";

// ---- shaping GitHub's answers ------------------------------------------------------------------

fn person(u: &Json) -> Json {
    json!({ "login": u["login"], "avatar_url": u["avatar_url"], "type": u["type"] })
}

fn reactions(v: &Json) -> Json {
    let mut out = Map::new();
    for k in REACTIONS {
        if let Some(n) = v[*k].as_i64().filter(|n| *n > 0) {
            out.insert((*k).to_string(), json!(n));
        }
    }
    Json::Object(out)
}

/// A body's metadata: attribution and whether the feed shows it.
fn meta(body: &str) -> (Json, bool) {
    let p = pr_extension::parse(body);
    (p.on_behalf_of().unwrap_or(Json::Null), p.visible())
}

fn comment_json(c: &Json, kind: &str) -> Json {
    let body = c["body"].as_str().unwrap_or_default();
    let (obo, visible) = meta(body);
    json!({
        "kind": kind, "id": c["id"], "author": person(&c["user"]), "body": body, "created_at": c["created_at"], "updated_at": c["updated_at"],
        "url": c["html_url"], "reactions": reactions(&c["reactions"]), "on_behalf_of": obo, "hidden": !visible,
    })
}

/// Review comments grouped into threads: each root (no `in_reply_to_id`) with its replies.
fn threads(review_comments: &[Json], resolved: &HashSet<i64>) -> Vec<Json> {
    let mut roots: Vec<Json> = vec![];
    let mut replies: HashMap<i64, Vec<Json>> = HashMap::new();
    for c in review_comments {
        match c["in_reply_to_id"].as_i64() {
            Some(parent) => replies.entry(parent).or_default().push(c.clone()),
            None => roots.push(c.clone()),
        }
    }
    roots
        .iter()
        .map(|r| {
            let id = r["id"].as_i64().unwrap_or_default();
            let mut comments = vec![comment_json(r, "review_comment")];
            comments.extend(replies.remove(&id).unwrap_or_default().iter().map(|c| comment_json(c, "review_comment")));
            json!({
                "id": id, "review_id": r["pull_request_review_id"], "path": r["path"], "line": r["line"].as_i64().or(r["original_line"].as_i64()),
                "start_line": r["start_line"], "side": r["side"].as_str().unwrap_or("RIGHT"), "diff_hunk": r["diff_hunk"],
                "outdated": r["line"].is_null() && r["position"].is_null(), "commit_id": r["commit_id"], "resolved": resolved.contains(&id), "comments": comments,
            })
        })
        .collect()
}

pub(crate) fn check_state(node: &Json) -> &'static str {
    match node["__typename"].as_str() {
        Some("CheckRun") => match (node["status"].as_str(), node["conclusion"].as_str()) {
            (Some("COMPLETED"), Some("SUCCESS")) => "success",
            (Some("COMPLETED"), Some("NEUTRAL" | "SKIPPED")) => "skipped",
            (Some("COMPLETED"), _) => "failure",
            _ => "pending",
        },
        _ => match node["state"].as_str() {
            Some("SUCCESS") => "success",
            Some("PENDING" | "EXPECTED") => "pending",
            _ => "failure",
        },
    }
}

/// The overall check status and each check, from the GraphQL rollup.
fn checks(pr: &Json) -> Json {
    let rollup = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
    if rollup.is_null() {
        return json!({ "state": "none", "total": 0, "passed": 0, "failed": 0, "pending": 0, "items": [] });
    }
    let items: Vec<Json> = rollup["contexts"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| {
            let name = n["name"].as_str().or(n["context"].as_str()).unwrap_or("check");
            json!({ "name": name, "state": check_state(n), "required": n["isRequired"].as_bool().unwrap_or(false), "url": n["detailsUrl"].as_str().or(n["targetUrl"].as_str()) })
        })
        .collect();
    let count = |s: &str| items.iter().filter(|i| i["state"] == s).count();
    let state = match rollup["state"].as_str() {
        Some("SUCCESS") => "success",
        Some("PENDING" | "EXPECTED") => "pending",
        _ => "failure",
    };
    json!({ "state": state, "total": items.len(), "passed": count("success") + count("skipped"), "failed": count("failure"), "pending": count("pending"), "items": items })
}

/// The merge methods the repository allows, in Tangent's order.
fn allowed_methods(repo: &Json) -> Vec<&'static str> {
    MERGE_ORDER
        .iter()
        .copied()
        .filter(|m| match *m {
            "squash" => repo["squashMergeAllowed"].as_bool().unwrap_or(false),
            "merge" => repo["mergeCommitAllowed"].as_bool().unwrap_or(false),
            _ => repo["rebaseMergeAllowed"].as_bool().unwrap_or(false),
        })
        .collect()
}

/// My merge method within what the repository allows (REV-13): my preference when allowed;
/// "ask" leaves it to me (None); a preference the repository turned off falls back to its own
/// default for me, else the first allowed method.
pub fn default_method(preference: &str, allowed: &[&str], repo_default: Option<&str>) -> Option<String> {
    if preference == "ask" || allowed.is_empty() {
        return None;
    }
    if allowed.contains(&preference) {
        return Some(preference.to_string());
    }
    repo_default.map(str::to_ascii_lowercase).filter(|d| allowed.contains(&d.as_str())).or_else(|| allowed.first().map(|m| m.to_string()))
}

/// Whether the pull request may merge now, what stands in the way, and whether I may bypass it.
fn readiness(t: &Target, data: &Json, preference: &str) -> Json {
    let repo = &data["repository"];
    let pr = &repo["pullRequest"];
    let base = pr["baseRefName"].as_str().unwrap_or("the base branch");
    let mut unmet: Vec<String> = vec![];
    let mut bypassable = true;
    let state = pr["state"].as_str().unwrap_or("OPEN");
    let merge_state = pr["mergeStateStatus"].as_str().unwrap_or("UNKNOWN");
    let mut ready = false;
    if state == "OPEN" {
        if pr["isDraft"].as_bool() == Some(true) || merge_state == "DRAFT" {
            unmet.push("This pull request is still a draft".into());
            bypassable = false;
        } else {
            match merge_state {
                "CLEAN" | "HAS_HOOKS" | "UNSTABLE" => ready = true,
                "BLOCKED" => {
                    let checks = checks(pr);
                    for c in checks["items"].as_array().into_iter().flatten().filter(|c| c["required"] == true && c["state"] != "success" && c["state"] != "skipped") {
                        let how = if c["state"] == "pending" { "has not finished" } else { "failed" };
                        unmet.push(format!("Required check {} {how}", c["name"].as_str().unwrap_or("check")));
                    }
                    match pr["reviewDecision"].as_str() {
                        Some("REVIEW_REQUIRED") => unmet.push("An approving review is required".into()),
                        Some("CHANGES_REQUESTED") => unmet.push("Changes were requested".into()),
                        _ => {}
                    }
                    if unmet.is_empty() {
                        unmet.push(format!("Branch protection rules on {base} are not met"));
                    }
                }
                "BEHIND" => unmet.push(format!("The branch is out of date with {base}")),
                "DIRTY" => {
                    unmet.push(format!("The branch has conflicts with {base}"));
                    bypassable = false;
                }
                _ => {
                    unmet.push("GitHub is still checking whether this can merge".into());
                    bypassable = false;
                }
            }
        }
    }
    let can_bypass = t.actor.is_user() && !ready && !unmet.is_empty() && bypassable && pr["viewerCanMergeAsAdmin"].as_bool() == Some(true);
    let allowed = allowed_methods(repo);
    let repo_default = repo["viewerDefaultMergeMethod"].as_str();
    json!({
        "state": merge_state, "ready": ready && t.actor.is_user(), "mergeable": ready, "unmet": unmet, "can_bypass": can_bypass,
        "review_decision": pr["reviewDecision"], "allowed": allowed, "preference": preference,
        "default": default_method(preference, &allowed, repo_default), "head_sha": pr["headRefOid"],
    })
}

/// The risk score that counts (REV-33): the newest valid one across the description, reviews
/// and comments, skipping scores tied to another revision.
fn risk(entries: &[(&str, &Json, Json)], head_sha: &str) -> Json {
    let mut best: Option<(String, Json)> = None;
    for (at, author, body) in entries {
        let Some(score) = pr_extension::parse(body.as_str().unwrap_or_default()).risk() else { continue };
        if score.sha.as_deref().is_some_and(|s| !s.eq_ignore_ascii_case(head_sha)) {
            continue;
        }
        if best.as_ref().is_none_or(|(t, _)| *at >= t.as_str()) {
            let mut v = score.to_json();
            v["reporter"] = person(author);
            v["updated_at"] = json!(at);
            best = Some((at.to_string(), v));
        }
    }
    best.map(|(_, v)| v).unwrap_or(Json::Null)
}

fn mini_pr(p: &Json) -> Json {
    let state = if !p["merged_at"].is_null() { "merged" } else if p["state"] == "closed" { "closed" } else if p["draft"] == true { "draft" } else { "open" };
    json!({ "number": p["number"], "title": p["title"], "state": state, "head": p["head"]["ref"], "base": p["base"]["ref"], "url": p["html_url"] })
}

/// GitHub returns native stack members bottom first. A branch match alone cannot establish
/// the set of pull requests that a single merge will change.
async fn native_stack(st: &CompatState, t: &Target, pr: &Json) -> Option<(Vec<Json>, usize)> {
    let number = pr["stack"]["number"].as_i64()?;
    let data = rest(st, t, reqwest::Method::GET, &format!("{}/stacks/{number}", t.base()), None).await.ok()?;
    let members = data["pull_requests"].as_array()?;
    if data["number"] != number || pr["stack"]["size"].as_u64().is_some_and(|n| n != members.len() as u64) {
        return None;
    }
    let position = members.iter().position(|p| p["number"] == t.number)?;
    if members.iter().any(|p| !p["number"].is_i64() || !matches!(p["state"].as_str(), Some("open" | "closed"))) {
        return None;
    }
    let mut items: Vec<_> = members.iter().map(mini_pr).collect();
    items[position]["current"] = json!(true);
    Some((items, position))
}

fn merge_numbers(items: &[Json], position: usize) -> Vec<i64> {
    items[..=position].iter().filter(|i| matches!(i["state"].as_str(), Some("open" | "draft"))).filter_map(|i| i["number"].as_i64()).collect()
}

/// Inferred chains are navigation only. Only an authoritative native stack can merge downward.
/// `open`: the repository's open pull requests (`OPEN_PULLS`).
async fn stack(st: &CompatState, t: &Target, pr: &Json, open: &Json) -> Json {
    let (mut items, position) = if pr["stack"].is_object() {
        let Some(native) = native_stack(st, t, pr).await else { return Json::Null };
        native
    } else {
        let Some(chain) = inferred_stack(pr, open) else { return Json::Null };
        chain
    };
    // Each member's review and check state, in one query.
    let fields: Vec<String> = items
        .iter()
        .filter_map(|i| i["number"].as_i64())
        .map(|n| format!("p{n}: pullRequest(number: {n}) {{ reviewDecision commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ state }} }} }} }} }}"))
        .collect();
    let (o, n) = t.repo.split_once('/').unwrap_or_default();
    let q = format!("query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {} }} }}", fields.join(" "));
    if let Ok(d) = graphql(st, t, &q, json!({ "owner": o, "name": n })).await {
        for i in items.iter_mut() {
            let key = format!("p{}", i["number"].as_i64().unwrap_or_default());
            let m = &d["repository"][&key];
            i["review"] = m["reviewDecision"].clone();
            i["checks"] = match m["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"].as_str() {
                Some("SUCCESS") => json!("success"),
                Some("PENDING" | "EXPECTED") => json!("pending"),
                Some(_) => json!("failure"),
                None => json!("none"),
            };
        }
    }
    // A GitHub-native stack (REV-18): merging this pull request also merges the open ones below.
    if let Some(native) = pr["stack"].as_object() {
        let numbers = merge_numbers(&items, position);
        return json!({ "kind": "native", "position": position, "items": items, "size": native.get("size"), "id": native.get("id"),
                       "merge_affects": numbers.len(), "merge_numbers": numbers });
    }
    json!({ "kind": "inferred", "position": position, "items": items })
}

/// Branches work keeps landing on. A pull request out of one (a release from `develop` to
/// `main`) is not a step that the pull requests into it are stacked on.
fn long_lived(branch: &str, default: Option<&str>) -> bool {
    default == Some(branch) || matches!(branch, "main" | "master" | "trunk" | "develop" | "development" | "dev" | "staging" | "stage" | "production" | "prod" | "release")
}

/// The chain of open pull requests this one sits in, read from their branches: below it the one
/// whose head is its base, above it the first whose base is its head. It never passes through a
/// long-lived branch or a fork's branch of the same name, and never comes back to a pull request
/// it already holds.
fn inferred_stack(pr: &Json, open: &Json) -> Option<(Vec<Json>, usize)> {
    if pr["state"] != "open" {
        return None;
    }
    let repo = &open["repository"];
    let default = repo["defaultBranchRef"]["name"].as_str();
    let pulls: Vec<&Json> = repo["pullRequests"]["nodes"].as_array()?.iter().filter(|p| p["isCrossRepository"] != true).collect();
    let mini = |p: &Json| {
        json!({ "number": p["number"], "title": p["title"], "state": if p["isDraft"] == true { "draft" } else { "open" },
                "head": p["headRefName"], "base": p["baseRefName"], "url": p["url"] })
    };
    let mut seen: HashSet<i64> = pr["number"].as_i64().into_iter().collect();
    let mut walk = |from: &str, below: bool| {
        let (mut branch, mut out) = (from.to_string(), vec![]);
        while out.len() < STACK_MAX && !branch.is_empty() && !long_lived(&branch, default) {
            let (here, next) = if below { ("headRefName", "baseRefName") } else { ("baseRefName", "headRefName") };
            let Some(p) = pulls.iter().find(|p| p[here] == branch.as_str() && p["number"].as_i64().is_some_and(|n| !seen.contains(&n))) else { break };
            seen.extend(p["number"].as_i64());
            branch = p[next].as_str().unwrap_or_default().to_string();
            out.push(mini(p));
        }
        out
    };
    let below = walk(pr["base"]["ref"].as_str().unwrap_or_default(), true);
    // A fork's branch is not one that pull requests here can be based on.
    let fork = pr["head"]["repo"]["full_name"].as_str().zip(pr["base"]["repo"]["full_name"].as_str()).is_some_and(|(h, b)| h != b);
    let above = if fork { vec![] } else { walk(pr["head"]["ref"].as_str().unwrap_or_default(), false) };
    if below.is_empty() && above.is_empty() {
        return None;
    }
    // Bottom (closest to the default branch) first.
    let mut items: Vec<Json> = below.into_iter().rev().collect();
    let position = items.len();
    let mut me = mini_pr(pr);
    me["current"] = json!(true);
    items.push(me);
    items.extend(above);
    Some((items, position))
}

/// `s` percent-encoded for a query value.
fn enc(s: &str) -> String {
    serde_urlencoded::to_string([("", s)]).map(|e| e[1..].to_string()).unwrap_or_default()
}

fn preference(st: &CompatState, user: &str) -> String {
    st.store
        .with_conn(|c| c.query_row("SELECT merge_method FROM user_settings WHERE user_id = ?1", [user], |r| r.get::<_, String>(0)).optional())
        .ok()
        .flatten()
        .unwrap_or_else(|| "squash".into())
}

// ---- diffs -------------------------------------------------------------------------------------

fn diff_path(header: &str) -> String {
    header.rsplit_once(" b/").map(|(_, p)| p.to_string()).unwrap_or_default()
}

fn hunk_start(part: &str) -> (i64, i64) {
    let mut it = part[1..].splitn(2, ',');
    let start = it.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    let count = it.next().and_then(|n| n.parse().ok()).unwrap_or(1);
    (start, count)
}

/// A unified diff (a pull request's `application/vnd.github.diff`, or one file's `patch`) as
/// rows: `{kind, text, path, old_line, new_line, commentable, line, side}`. Kinds: `file` (a
/// `diff --git` line), `header` (`index`, `---`/`+++`, `old mode`/`new mode`, `rename from`/`to`,
/// `similarity index`, `Binary files … differ` and the like), `hunk` (`@@ … @@`), `added`,
/// `removed`, `context` and `note` (`\ No newline at end of file`). Only added, removed and
/// context rows inside a hunk are `commentable`; they carry the `line` and `side` a review
/// comment needs (RIGHT: the new file's line; LEFT: the old file's, for removed lines).
pub fn diff_rows(diff: &str) -> Vec<Json> {
    let mut rows = vec![];
    let mut path = String::new();
    let (mut old, mut new, mut old_left, mut new_left) = (0_i64, 0_i64, 0_i64, 0_i64);
    let row = |kind: &str, text: &str, path: &str, old: Option<i64>, new: Option<i64>| {
        let (line, side) = match kind {
            "added" | "context" => (new, Some("RIGHT")),
            "removed" => (old, Some("LEFT")),
            _ => (None, None),
        };
        json!({ "kind": kind, "text": text, "path": path, "old_line": old, "new_line": new, "commentable": line.is_some(), "line": line, "side": side })
    };
    let lines: Vec<&str> = diff.split('\n').collect();
    let last = lines.len().saturating_sub(1);
    for (i, raw) in lines.iter().enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if old_left > 0 || new_left > 0 {
            match line.as_bytes().first() {
                Some(b'+') => {
                    rows.push(row("added", line, &path, None, Some(new)));
                    new += 1;
                    new_left -= 1;
                    continue;
                }
                Some(b'-') => {
                    rows.push(row("removed", line, &path, Some(old), None));
                    old += 1;
                    old_left -= 1;
                    continue;
                }
                Some(b' ') | None if !(line.is_empty() && i == last) => {
                    rows.push(row("context", line, &path, Some(old), Some(new)));
                    old += 1;
                    new += 1;
                    old_left -= 1;
                    new_left -= 1;
                    continue;
                }
                Some(b'\\') => {
                    rows.push(row("note", line, &path, None, None));
                    continue;
                }
                // The hunk ended before its counts said: read the line as below.
                _ => (old_left, new_left) = (0, 0),
            }
        }
        if line.starts_with("diff --git ") {
            path = diff_path(line);
            rows.push(row("file", line, &path, None, None));
        } else if line.starts_with("@@") {
            let parts: Vec<&str> = line.split(' ').collect();
            if parts.len() >= 3 && parts[1].starts_with('-') && parts[2].starts_with('+') {
                (old, old_left) = hunk_start(parts[1]);
                (new, new_left) = hunk_start(parts[2]);
            }
            rows.push(row("hunk", line, &path, None, None));
        } else if line.starts_with('\\') {
            rows.push(row("note", line, &path, None, None));
        } else if line.is_empty() {
            continue;
        } else {
            // Everything between a file's `diff --git` and its first hunk, and lines like
            // `Binary files a/x and b/x differ` that stand in for one: never commentable.
            if let Some(p) = line.strip_prefix("rename to ").or_else(|| line.strip_prefix("copy to ")).or_else(|| line.strip_prefix("+++ b/")) {
                path = p.to_string();
            }
            rows.push(row("header", line, &path, None, None));
        }
    }
    rows
}

/// Why a new review thread can't go on `line` (`side`) of `path`, from the pull request's
/// changed files; `None` when it can, or when GitHub's file list can't be read (GitHub then
/// decides).
async fn line_problem(st: &CompatState, t: &Target, path: &str, lines: &[i64], side: &str) -> Option<String> {
    let files = rest_all(st, t, &format!("{}/pulls/{}/files?per_page=100", t.base(), t.number)).await.ok()?;
    let Some(f) = files.iter().find(|f| f["filename"].as_str() == Some(path)) else {
        return Some(format!("{path} isn't changed in this pull request."));
    };
    let Some(patch) = f["patch"].as_str() else {
        let why = if f["status"] == "renamed" && f["changes"].as_i64() == Some(0) { "it was only renamed" } else { "it's a binary file, or its diff is too large to show" };
        return Some(format!("{path} has no lines to comment on: {why}."));
    };
    let rows = diff_rows(patch);
    for l in lines {
        if !rows.iter().any(|r| r["commentable"] == true && r["line"].as_i64() == Some(*l) && r["side"] == side) {
            return Some(format!("Line {l} of {path} isn't part of the diff on the {} side: comment on an added, removed or unchanged line inside a hunk, not on a file header.", side.to_ascii_lowercase()));
        }
    }
    None
}

// ---- HTTP: read --------------------------------------------------------------------------------

type PrPath = Path<(String, String, String)>;

/// `GET /api/github/pr/{owner}/{repo}/{number}[?host=][&part=summary]`: everything the PR view
/// shows. All of GitHub's lists are read at the same time, so it takes as long as the slowest one.
/// `part=summary` answers after the first alone, for a view that has nothing to show yet: the
/// title, description, branches, size and labels, with `partial: true`.
async fn detail(State(st): State<CompatState>, headers: HeaderMap, Path((owner, name, number)): PrPath, Query(q): Query<HashMap<String, String>>) -> Response {
    let t = match target(&st, &headers, &owner, &name, &number, q.get("host")).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    let b = t.base();
    let n = t.number;
    let partial = q.get("part").is_some_and(|p| p == "summary");
    let pull = format!("{b}/pulls/{n}");
    let pull = rest(&st, &t, reqwest::Method::GET, &pull, None);
    let here = json!({ "owner": owner, "name": name, "number": n });
    let nothing = || Err(GhError { status: None, message: "not read yet".into() });
    let (pr, comments, reviews, review_comments, labels, ready, timeline, stack) = if partial {
        match pull.await {
            Ok(p) => (p, Ok(vec![]), Ok(vec![]), Ok(vec![]), Ok(vec![]), nothing(), nothing(), Json::Null),
            Err(e) => return t.refused(&st, &e),
        }
    } else {
        // Busy pull requests have more than one page of each: follow GitHub's paging (REV-08).
        let paths = [format!("{b}/issues/{n}/comments?per_page=100"), format!("{b}/pulls/{n}/reviews?per_page=100"), format!("{b}/pulls/{n}/comments?per_page=100"), format!("{b}/labels?per_page=100")];
        let with_stack = async {
            let (pr, open) = tokio::join!(pull, graphql(&st, &t, OPEN_PULLS, json!({ "owner": owner, "name": name })));
            let pr = pr?;
            let stack = stack(&st, &t, &pr, &open.unwrap_or_default()).await;
            Ok::<_, GhError>((pr, stack))
        };
        let (pr, comments, reviews, review_comments, labels, ready, timeline) = tokio::join!(
            with_stack,
            rest_all(&st, &t, &paths[0]),
            rest_all(&st, &t, &paths[1]),
            rest_all(&st, &t, &paths[2]),
            rest_all(&st, &t, &paths[3]),
            graphql(&st, &t, READINESS, here.clone()),
            graphql(&st, &t, TIMELINE, here.clone()),
        );
        match pr {
            Ok((p, stack)) => (p, comments, reviews, review_comments, labels, ready, timeline, stack),
            Err(e) => return t.refused(&st, &e),
        }
    };
    let all = |v: Result<Vec<Json>, GhError>| v.unwrap_or_default();
    let (comments, reviews, review_comments, labels) = (all(comments), all(reviews), all(review_comments), all(labels));
    let timeline = &timeline.unwrap_or_default()["repository"]["pullRequest"];
    let resolved: HashSet<i64> = timeline["reviewThreads"]["nodes"].as_array().into_iter().flatten().filter(|th| th["isResolved"] == true).filter_map(|th| th["comments"]["nodes"][0]["databaseId"].as_i64()).collect();
    let history: Vec<Json> = timeline["history"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| {
            let c = &n["commit"];
            let login = c["author"]["user"]["login"].as_str().or(c["author"]["name"].as_str());
            json!({ "sha": c["oid"], "title": c["messageHeadline"], "at": c["committedDate"], "url": c["url"], "author": { "login": login.unwrap_or("ghost"), "avatar_url": c["author"]["user"]["avatarUrl"] } })
        })
        .collect();
    let thread_list = threads(&review_comments, &resolved);
    let mut activity: Vec<(String, Json)> = vec![];
    for c in &comments {
        activity.push((c["created_at"].as_str().unwrap_or_default().to_string(), comment_json(c, "comment")));
    }
    // Draft (pending) reviews stay on GitHub; empty reviews that only carry replies fold into their threads.
    for r in reviews.iter().filter(|r| r["state"] != "PENDING") {
        let rid = r["id"].as_i64();
        let own: Vec<Json> = thread_list.iter().filter(|th| th["review_id"].as_i64() == rid && rid.is_some()).map(|th| th["id"].clone()).collect();
        let body = r["body"].as_str().unwrap_or_default();
        if r["state"] == "COMMENTED" && body.trim().is_empty() && own.is_empty() {
            continue;
        }
        let (obo, visible) = meta(body);
        let at = r["submitted_at"].as_str().unwrap_or_default().to_string();
        activity.push((
            at.clone(),
            json!({ "kind": "review", "id": r["id"], "author": person(&r["user"]), "state": r["state"], "body": body, "created_at": at, "url": r["html_url"],
                    "threads": own, "on_behalf_of": obo, "hidden": !visible && own.is_empty() }),
        ));
    }
    activity.sort_by(|a, b| a.0.cmp(&b.0));
    let pref = preference(&st, &t.user);
    let (merge, checks_json) = match &ready {
        Ok(d) => (readiness(&t, d, &pref), checks(&d["repository"]["pullRequest"])),
        Err(e) => (json!({ "state": "UNKNOWN", "ready": false, "unmet": [format!("Couldn't read merge status: {}", e.message)], "can_bypass": false, "allowed": [], "preference": pref, "default": null }), json!({ "state": "none", "total": 0, "passed": 0, "failed": 0, "pending": 0, "items": [] })),
    };
    let head_sha = pr["head"]["sha"].as_str().unwrap_or_default().to_string();
    let pr_body = pr["body"].clone();
    let mut risk_entries: Vec<(&str, &Json, Json)> = vec![(pr["updated_at"].as_str().unwrap_or_default(), &pr["user"], pr_body.clone())];
    for r in &reviews {
        risk_entries.push((r["submitted_at"].as_str().unwrap_or_default(), &r["user"], r["body"].clone()));
    }
    for c in comments.iter().chain(review_comments.iter()) {
        risk_entries.push((c["created_at"].as_str().unwrap_or_default(), &c["user"], c["body"].clone()));
    }
    let risk = risk(&risk_entries, &head_sha);
    let state = if pr["merged"] == true || !pr["merged_at"].is_null() { "merged" } else if pr["state"] == "closed" { "closed" } else { "open" };
    let (obo, _) = meta(pr_body.as_str().unwrap_or_default());
    let user_mode = t.actor.is_user();
    reply(
        StatusCode::OK,
        json!({
            "host": t.host.domain, "repo": t.repo, "number": n, "url": pr["html_url"], "title": pr["title"], "body": pr_body, "state": state,
            "draft": pr["draft"].as_bool().unwrap_or(false), "author": person(&pr["user"]), "created_at": pr["created_at"], "updated_at": pr["updated_at"],
            "head": { "ref": pr["head"]["ref"], "sha": head_sha }, "base": { "ref": pr["base"]["ref"] },
            "additions": pr["additions"], "deletions": pr["deletions"], "changed_files": pr["changed_files"], "commits": pr["commits"],
            "labels": pr["labels"].as_array().into_iter().flatten().map(|l| json!({ "name": l["name"], "color": l["color"] })).collect::<Vec<_>>(),
            "repo_labels": labels.iter().map(|l| json!({ "name": l["name"], "color": l["color"], "description": l["description"] })).collect::<Vec<_>>(),
            "requested_reviewers": pr["requested_reviewers"].as_array().into_iter().flatten().map(person).collect::<Vec<_>>(),
            "on_behalf_of": obo,
            "acting_as": match &t.actor { Actor::User { login, .. } => json!({ "mode": "user", "login": login }), Actor::App { .. } => json!({ "mode": "app", "login": null }) },
            "can": { "comment": true, "review": user_mode, "merge": user_mode, "react": user_mode, "labels": user_mode },
            "activity": activity.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
            "threads": thread_list, "checks": checks_json, "merge": merge, "risk": risk, "stack": stack, "partial": partial, "private": pr["base"]["repo"]["private"],
            "history": history, "merged_at": pr["merged_at"], "closed_at": pr["closed_at"],
            "merged_by": if pr["merged_by"].is_object() { person(&pr["merged_by"]) } else { Json::Null },
        }),
    )
}

// ---- HTTP: writes -------------------------------------------------------------------------------

/// Every write that worked: into the audit log, and onto the person's Reviews list.
fn audit_log(st: &CompatState, headers: &HeaderMap, t: &Target, kind: &str, data: Json) {
    if !kind.starts_with("github.pr_reaction") {
        touched(st, t);
    }
    let origin = audit::Origin::from_headers(headers);
    let now = st.store.now_ms();
    let mut d = data;
    d["repo"] = json!(t.repo);
    d["number"] = json!(t.number);
    d["as"] = json!(if t.actor.is_user() { "user" } else { "app" });
    let _ = st.store.with_conn(|c| audit::log(c, &origin, now, kind, Some(&t.user), None, d));
}

/// The Reviews list learns of it now, not at the next read.
fn touched(st: &CompatState, t: &Target) {
    if t.actor.is_user() && t.host.domain.eq_ignore_ascii_case("github.com") {
        let (store, user, repo, number) = (st.store.clone(), t.user.clone(), t.repo.clone(), t.number);
        tokio::spawn(async move { crate::reviews::personal::refresh_one(&store, &user, &repo, number).await });
    }
}

fn text(input: &Map<String, Json>, key: &str) -> Result<String, Response> {
    let s = input.get(key).and_then(Json::as_str).unwrap_or_default().trim().to_string();
    if s.is_empty() {
        return Err(error(StatusCode::BAD_REQUEST, format!("{key} is required")));
    }
    if s.len() > BODY_MAX {
        return Err(error(StatusCode::BAD_REQUEST, format!("{key} is too long")));
    }
    Ok(s)
}

/// A comment posted by the app for someone without a connected account names them.
fn attributed(t: &Target, body: &str) -> String {
    if t.actor.is_user() { body.to_string() } else { format!("{body}\n\n_— {} (via Tangent)_", t.user_name) }
}

macro_rules! try_r {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(r) => return r,
        }
    };
}

async fn setup(st: &CompatState, headers: &HeaderMap, p: (String, String, String), q: &HashMap<String, String>, body: &Bytes, hint: &str) -> Result<(Target, Map<String, Json>), Response> {
    let input = json_body(body, hint)?;
    let t = target(st, headers, &p.0, &p.1, &p.2, q.get("host")).await?;
    Ok((t, input))
}

/// `POST …/comments` `{body}`: a comment in the conversation.
async fn post_comment(State(st): State<CompatState>, headers: HeaderMap, Path(p): PrPath, Query(q): Query<HashMap<String, String>>, body: Bytes) -> Response {
    let (t, input) = try_r!(setup(&st, &headers, p, &q, &body, "send {\"body\": \"…\"}").await);
    let text = try_r!(text(&input, "body"));
    match rest(&st, &t, reqwest::Method::POST, &format!("{}/issues/{}/comments", t.base(), t.number), Some(json!({ "body": attributed(&t, &text) }))).await {
        Ok(c) => {
            audit_log(&st, &headers, &t, "github.pr_comment", json!({ "comment": c["id"] }));
            reply(StatusCode::CREATED, comment_json(&c, "comment"))
        }
        Err(e) => t.refused(&st, &e),
    }
}

/// `POST …/review-comments`: `{body, in_reply_to}` answers a thread; `{body, path, line,
/// side?, start_line?, commit_id?}` opens one on a line of the diff.
async fn post_review_comment(State(st): State<CompatState>, headers: HeaderMap, Path(p): PrPath, Query(q): Query<HashMap<String, String>>, body: Bytes) -> Response {
    let (t, input) = try_r!(setup(&st, &headers, p, &q, &body, "send {\"body\", \"in_reply_to\"} or {\"body\", \"path\", \"line\"}").await);
    let text = attributed(&t, &try_r!(text(&input, "body")));
    let b = t.base();
    let res = if let Some(parent) = input.get("in_reply_to").and_then(Json::as_i64) {
        rest(&st, &t, reqwest::Method::POST, &format!("{b}/pulls/{}/comments/{parent}/replies", t.number), Some(json!({ "body": text }))).await
    } else {
        let path = input.get("path").and_then(Json::as_str).unwrap_or_default().to_string();
        let Some(line) = input.get("line").and_then(Json::as_i64).filter(|l| *l > 0) else { return error(StatusCode::BAD_REQUEST, "line is the diff line to comment on") };
        if path.is_empty() || path.starts_with('/') || path.split('/').any(|s| s == "..") {
            return error(StatusCode::BAD_REQUEST, "path is the file's path in the repository");
        }
        let side = input.get("side").and_then(Json::as_str).unwrap_or("RIGHT").to_ascii_uppercase();
        if side != "RIGHT" && side != "LEFT" {
            return error(StatusCode::BAD_REQUEST, "side is LEFT or RIGHT");
        }
        let start = input.get("start_line").and_then(Json::as_i64).filter(|s| *s > 0 && *s < line);
        let mut check = vec![line];
        check.extend(start);
        if let Some(why) = line_problem(&st, &t, &path, &check, &side).await {
            return error(StatusCode::UNPROCESSABLE_ENTITY, why);
        }
        let commit = match input.get("commit_id").and_then(Json::as_str) {
            Some(c) => c.to_string(),
            None => match rest(&st, &t, reqwest::Method::GET, &format!("{b}/pulls/{}", t.number), None).await {
                Ok(pr) => pr["head"]["sha"].as_str().unwrap_or_default().to_string(),
                Err(e) => return t.refused(&st, &e),
            },
        };
        let mut out = json!({ "body": text, "commit_id": commit, "path": path, "line": line, "side": side });
        if let Some(s) = start {
            out["start_line"] = json!(s);
            out["start_side"] = json!(side);
        }
        rest(&st, &t, reqwest::Method::POST, &format!("{b}/pulls/{}/comments", t.number), Some(out)).await
    };
    match res {
        Ok(c) => {
            audit_log(&st, &headers, &t, "github.pr_review_comment", json!({ "comment": c["id"], "reply_to": input.get("in_reply_to") }));
            reply(StatusCode::CREATED, comment_json(&c, "review_comment"))
        }
        Err(e) => t.refused(&st, &e),
    }
}

/// `POST …/reactions` `{comment_id, kind: review_comment|comment, content}`: an emoji reaction.
async fn post_reaction(State(st): State<CompatState>, headers: HeaderMap, Path(p): PrPath, Query(q): Query<HashMap<String, String>>, body: Bytes) -> Response {
    let (t, input) = try_r!(setup(&st, &headers, p, &q, &body, "send {\"comment_id\", \"kind\", \"content\"}").await);
    try_r!(t.need_user("react"));
    let Some(id) = input.get("comment_id").and_then(Json::as_i64) else { return error(StatusCode::BAD_REQUEST, "comment_id is required") };
    let content = input.get("content").and_then(Json::as_str).unwrap_or_default();
    if !REACTIONS.contains(&content) {
        return error(StatusCode::BAD_REQUEST, format!("content must be one of {}", REACTIONS.join(", ")));
    }
    let path = match input.get("kind").and_then(Json::as_str).unwrap_or("review_comment") {
        "review_comment" => format!("{}/pulls/comments/{id}/reactions", t.base()),
        "comment" => format!("{}/issues/comments/{id}/reactions", t.base()),
        _ => return error(StatusCode::BAD_REQUEST, "kind is review_comment or comment"),
    };
    match rest(&st, &t, reqwest::Method::POST, &path, Some(json!({ "content": content }))).await {
        Ok(r) => {
            audit_log(&st, &headers, &t, "github.pr_reaction", json!({ "comment": id, "content": content }));
            reply(StatusCode::CREATED, json!({ "id": r["id"], "content": content, "comment_id": id }))
        }
        Err(e) => t.refused(&st, &e),
    }
}

/// `DELETE …/reactions` `{comment_id, kind: review_comment|comment, content}` (or
/// `reaction_id` instead of `content`): take back my own reaction, as me. GitHub lets people
/// remove only their own; it answers `{removed: false}` when I had none.
async fn delete_reaction(State(st): State<CompatState>, headers: HeaderMap, Path(p): PrPath, Query(q): Query<HashMap<String, String>>, body: Bytes) -> Response {
    let (t, input) = try_r!(setup(&st, &headers, p, &q, &body, "send {\"comment_id\", \"kind\", \"content\"}").await);
    try_r!(t.need_user("remove reactions"));
    let Some(id) = input.get("comment_id").and_then(Json::as_i64) else { return error(StatusCode::BAD_REQUEST, "comment_id is required") };
    let path = match input.get("kind").and_then(Json::as_str).unwrap_or("review_comment") {
        "review_comment" => format!("{}/pulls/comments/{id}/reactions", t.base()),
        "comment" => format!("{}/issues/comments/{id}/reactions", t.base()),
        _ => return error(StatusCode::BAD_REQUEST, "kind is review_comment or comment"),
    };
    let content = input.get("content").and_then(Json::as_str).unwrap_or_default().to_string();
    let reaction = match input.get("reaction_id").and_then(Json::as_i64) {
        Some(r) => Some(r),
        None => {
            if !REACTIONS.contains(&content.as_str()) {
                return error(StatusCode::BAD_REQUEST, format!("content must be one of {}", REACTIONS.join(", ")));
            }
            let login = match &t.actor {
                Actor::User { login: Some(l), .. } => l.clone(),
                _ => match rest(&st, &t, reqwest::Method::GET, "/user", None).await {
                    Ok(u) => u["login"].as_str().unwrap_or_default().to_string(),
                    Err(e) => return t.refused(&st, &e),
                },
            };
            let list = match rest_all(&st, &t, &format!("{path}?content={}&per_page=100", enc(&content))).await {
                Ok(l) => l,
                Err(e) => return t.refused(&st, &e),
            };
            list.iter().find(|r| r["user"]["login"].as_str().is_some_and(|l| l.eq_ignore_ascii_case(&login)) && r["content"] == content.as_str()).and_then(|r| r["id"].as_i64())
        }
    };
    let Some(rid) = reaction else { return reply(StatusCode::OK, json!({ "removed": false, "comment_id": id, "content": content })) };
    match rest(&st, &t, reqwest::Method::DELETE, &format!("{path}/{rid}"), None).await {
        Ok(_) => {
            audit_log(&st, &headers, &t, "github.pr_reaction_removed", json!({ "comment": id, "reaction": rid, "content": content }));
            reply(StatusCode::OK, json!({ "removed": true, "id": rid, "comment_id": id, "content": content }))
        }
        Err(GhError { status: Some(404), .. }) => reply(StatusCode::OK, json!({ "removed": false, "id": rid, "comment_id": id, "content": content })),
        Err(e) => t.refused(&st, &e),
    }
}

/// `POST …/reviews` `{event: approve|request_changes|comment, body?}`: submit a verdict.
async fn post_review(State(st): State<CompatState>, headers: HeaderMap, Path(p): PrPath, Query(q): Query<HashMap<String, String>>, body: Bytes) -> Response {
    let (t, input) = try_r!(setup(&st, &headers, p, &q, &body, "send {\"event\": \"approve\"}").await);
    try_r!(t.need_user("review pull requests"));
    let event = match input.get("event").and_then(Json::as_str).unwrap_or_default() {
        "approve" => "APPROVE",
        "request_changes" => "REQUEST_CHANGES",
        "comment" => "COMMENT",
        _ => return error(StatusCode::BAD_REQUEST, "event is approve, request_changes or comment"),
    };
    let text = input.get("body").and_then(Json::as_str).unwrap_or_default().trim().to_string();
    if event != "APPROVE" && text.is_empty() {
        return error(StatusCode::BAD_REQUEST, "say what should change, or leave a comment");
    }
    if text.len() > BODY_MAX {
        return error(StatusCode::BAD_REQUEST, "body is too long");
    }
    let mut out = json!({ "event": event });
    if !text.is_empty() {
        out["body"] = json!(text);
    }
    match rest(&st, &t, reqwest::Method::POST, &format!("{}/pulls/{}/reviews", t.base(), t.number), Some(out)).await {
        Ok(r) => {
            audit_log(&st, &headers, &t, "github.pr_review", json!({ "review": r["id"], "event": event }));
            reply(StatusCode::CREATED, json!({ "id": r["id"], "state": r["state"], "body": r["body"], "author": person(&r["user"]) }))
        }
        Err(e) => t.refused(&st, &e),
    }
}

/// `PUT …/merge` `{method?, bypass?}`: merge with my method (or the one given), within what
/// the repository allows. When branch protection is not met and I may bypass it, the first
/// call answers 409 with the unmet requirements and `can_bypass: true`; the same call with
/// `bypass: true` merges.
async fn put_merge(State(st): State<CompatState>, headers: HeaderMap, Path(p): PrPath, Query(q): Query<HashMap<String, String>>, body: Bytes) -> Response {
    let (owner, name) = (p.0.clone(), p.1.clone());
    let (t, input) = try_r!(setup(&st, &headers, p, &q, &body, "send {\"method\": \"squash\"}").await);
    try_r!(t.need_user("merge pull requests"));
    let data = match graphql(&st, &t, READINESS, json!({ "owner": owner, "name": name, "number": t.number })).await {
        Ok(d) => d,
        Err(e) => return t.refused(&st, &e),
    };
    let pref = preference(&st, &t.user);
    let r = readiness(&t, &data, &pref);
    let state = data["repository"]["pullRequest"]["state"].as_str().unwrap_or("OPEN");
    if state != "OPEN" {
        return error(StatusCode::CONFLICT, format!("this pull request is {}", state.to_ascii_lowercase()));
    }
    let allowed: Vec<String> = r["allowed"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_string)).collect();
    let method = match input.get("method").and_then(Json::as_str) {
        Some(m) => m.to_string(),
        None => match r["default"].as_str() {
            Some(m) => m.to_string(),
            None => return error(StatusCode::BAD_REQUEST, format!("choose how to merge: {}", allowed.join(", "))),
        },
    };
    if !allowed.contains(&method) {
        return error(StatusCode::BAD_REQUEST, format!("{} does not allow {method} merges (allowed: {})", t.repo, allowed.join(", ")));
    }
    let bypass = input.get("bypass").and_then(Json::as_bool).unwrap_or(false);
    if r["mergeable"] != true {
        let can = r["can_bypass"] == true;
        if !(bypass && can) {
            let msg = if can { "Branch protection isn't met. Confirm to bypass it and merge." } else { "This pull request can't merge yet." };
            return reply(StatusCode::CONFLICT, json!({ "error": { "message": msg }, "unmet": r["unmet"], "can_bypass": can }));
        }
    }
    let sha = r["head_sha"].clone();
    let bypassed = bypass && r["mergeable"] != true;
    // A native stack merges through GitHub's asynchronous merge, every open pull request below
    // this one included (the synchronous merge does not take stacks).
    let pr = match rest(&st, &t, reqwest::Method::GET, &format!("{}/pulls/{}", t.base(), t.number), None).await {
        Ok(pr) => pr,
        Err(e) => return t.refused(&st, &e),
    };
    if pr["stack"].is_object() {
        let Some((items, position)) = native_stack(&st, &t, &pr).await else {
            return error(StatusCode::CONFLICT, "Could not verify the stack. Refresh before merging.");
        };
        let numbers = merge_numbers(&items, position);
        if numbers.last() != Some(&t.number) || input.get("merge_numbers") != Some(&json!(numbers)) {
            return error(StatusCode::CONFLICT, "Review the current stack before merging these pull requests.");
        }
        let affects = numbers.len();
        let body = json!({ "merge_method": method, "sha": sha, "merge_action": "default", "bypass_rules": bypassed });
        return match rest(&st, &t, reqwest::Method::PUT, &format!("{}/pulls/{}/merge-async", t.base(), t.number), Some(body)).await {
            Ok(v) => {
                audit_log(&st, &headers, &t, "github.pr_merge_requested", json!({ "numbers": numbers, "status": v["status"], "method": method, "bypass": bypassed, "unmet": r["unmet"], "stack": affects, "uuid": v["details"]["uuid"] }));
                let done = v["status"] == "merged";
                reply(if done { StatusCode::OK } else { StatusCode::ACCEPTED }, json!({ "async": true, "status": v["status"], "uuid": v["details"]["uuid"], "affects": affects, "method": method, "bypassed": bypassed, "merged": done }))
            }
            Err(e) => t.refused(&st, &e),
        };
    }
    if input.get("merge_numbers").is_some_and(|v| !v.is_null()) {
        return error(StatusCode::CONFLICT, "This pull request is no longer in the same stack. Refresh before merging.");
    }
    match rest(&st, &t, reqwest::Method::PUT, &format!("{}/pulls/{}/merge", t.base(), t.number), Some(json!({ "merge_method": method, "sha": sha }))).await {
        Ok(v) => {
            audit_log(&st, &headers, &t, "github.pr_merged", json!({ "method": method, "bypass": bypass && r["mergeable"] != true, "unmet": r["unmet"] }));
            reply(StatusCode::OK, json!({ "merged": v["merged"].as_bool().unwrap_or(true), "sha": v["sha"], "method": method, "bypassed": bypass && r["mergeable"] != true }))
        }
        Err(e) => t.refused(&st, &e),
    }
}

/// `GET …/merge-async/{uuid}`: GitHub's progress on an asynchronous (stack) merge:
/// `{status: pending|merged|enqueued|failed, done, message, sha}`.
async fn merge_progress(State(st): State<CompatState>, headers: HeaderMap, Path((owner, name, number, uuid)): Path<(String, String, String, String)>, Query(q): Query<HashMap<String, String>>) -> Response {
    let t = match target(&st, &headers, &owner, &name, &number, q.get("host")).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    try_r!(t.need_user("merge pull requests"));
    if uuid.is_empty() || uuid.len() > 80 || !uuid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return error(StatusCode::BAD_REQUEST, "not a merge request id");
    }
    match rest(&st, &t, reqwest::Method::GET, &format!("{}/pulls/{}/merge-async/{uuid}", t.base(), t.number), None).await {
        Ok(v) => {
            let status = v["status"].as_str().unwrap_or("pending");
            reply(StatusCode::OK, json!({ "status": status, "done": status != "pending", "message": v["details"]["message"], "sha": v["details"]["sha"] }))
        }
        Err(e) => t.refused(&st, &e),
    }
}

/// `PUT …/labels` `{add: [names], remove: [names]}`: apply or strip GitHub labels.
async fn put_labels(State(st): State<CompatState>, headers: HeaderMap, Path(p): PrPath, Query(q): Query<HashMap<String, String>>, body: Bytes) -> Response {
    let (t, input) = try_r!(setup(&st, &headers, p, &q, &body, "send {\"add\": [\"bug\"], \"remove\": []}").await);
    try_r!(t.need_user("change GitHub labels"));
    let names = |k: &str| -> Vec<String> { input.get(k).and_then(Json::as_array).into_iter().flatten().filter_map(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s.len() <= 100).collect() };
    let (add, remove) = (names("add"), names("remove"));
    if add.is_empty() && remove.is_empty() {
        return error(StatusCode::BAD_REQUEST, "name labels to add or remove");
    }
    let b = format!("{}/issues/{}/labels", t.base(), t.number);
    let mut now: Option<Json> = None;
    if !add.is_empty() {
        match rest(&st, &t, reqwest::Method::POST, &b, Some(json!({ "labels": add }))).await {
            Ok(v) => now = Some(v),
            Err(e) => return t.refused(&st, &e),
        }
    }
    for name in &remove {
        match rest(&st, &t, reqwest::Method::DELETE, &format!("{b}/{}", enc(name).replace('+', "%20")), None).await {
            Ok(v) => now = Some(v),
            // Already gone.
            Err(GhError { status: Some(404), .. }) => {}
            Err(e) => return t.refused(&st, &e),
        }
    }
    audit_log(&st, &headers, &t, "github.pr_labels", json!({ "add": add, "remove": remove }));
    let labels: Vec<Json> = now.and_then(|v| v.as_array().cloned()).unwrap_or_default().iter().map(|l| json!({ "name": l["name"], "color": l["color"] })).collect();
    reply(StatusCode::OK, json!({ "labels": labels }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_refusal_reads_as_words_even_when_cut() {
        let e = GhError { status: Some(422), message: r#"{"message": "Review cannot be requested from pull request author.", "errors": [{"res"#.into() };
        let body = axum::body::to_bytes(e.explain(Some("ada"), "a/b").into_body(), 4096).await.unwrap();
        let v: Json = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["error"]["message"], "GitHub: Review cannot be requested from pull request author.");
    }

    #[test]
    fn merge_method_is_bounded_by_the_repository() {
        assert_eq!(default_method("rebase", &["squash", "rebase"], None).as_deref(), Some("rebase"));
        assert_eq!(default_method("rebase", &["squash", "merge"], Some("MERGE")).as_deref(), Some("merge"));
        assert_eq!(default_method("rebase", &["squash", "merge"], None).as_deref(), Some("squash"));
        assert_eq!(default_method("ask", &["squash"], None), None);
        assert_eq!(graphql_url("https://api.github.com"), "https://api.github.com/graphql");
        assert_eq!(graphql_url("https://git.example.com/api/v3"), "https://git.example.com/api/graphql");
    }
}
