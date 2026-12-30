//! The outbound side of the GitHub connector: a GitHub App client that signs the app's JWT,
//! mints installation tokens and calls GitHub's REST API, on github.com, an organization's
//! ghe.com domain (GitHub Enterprise Cloud) or a GitHub Enterprise Server host.
//!
//! - **Hosts**: one registered GitHub App per host, kept in `integration_connections`
//!   (provider `github`, account = the host's domain), so its private key, webhook secret and
//!   OAuth client secret are sealed at rest and never leave the server. An admin adds them in
//!   Settings › Integrations › GitHub (`PUT /api/github/hosts`). Each host has its own API base
//!   URL: `https://api.github.com`, `https://api.<org>.ghe.com`, `https://<host>/api/v3`.
//!   Webhooks are verified against each host's secret (`github.rs`).
//! - **Enterprise Server** hosts get webhook linking and status rules only: their commits are not
//!   linked and Tangent posts nothing back (no linkbacks, no PR closing, no code access).
//! - **More organizations**: every installation of an app links pull requests; commit linking
//!   follows one organization (`commit_installation`, by default the first installed).
//! - **Installations** are one per (host, installation id): the same id on github.com and on a
//!   ghe.com domain are two installations (`migrate` rebuilds older tables keyed by id alone).
//! - **Code access**: an admin opts each repository in, named with its host
//!   (`{host, repo}`; older settings without a host mean github.com); only then do
//!   `GET /api/github/code/diff` and `/code/file` read diffs and file contents.
//! - **Who sees what**: the app and settings pages are for members, never guests. Admins see
//!   every installed repository; members see the public ones and the private ones the workspace
//!   opened to code access (what they need for linking and reading code).
//! - **Linkbacks**: once a pull request or commit links an issue, Tangent comments on it with
//!   the issue's key, title and description. Issues of private teams are skipped unless an
//!   admin allows them, and then the comment carries the key only. On by default. A linkback is
//!   posted once: its row is a claim until GitHub accepts it; a failed POST is tried again by
//!   the background loop with backoff ([`LINKBACK_ATTEMPTS`] tries), never posted twice.
//! - **Closing pull requests**: a person cancelling an issue (or marking it a duplicate) closes
//!   its open pull requests linked as closing or contributing, unless one also serves another
//!   open issue. Completing an issue and the system's own moves close nothing.
//! - **Autolinks**: per-team key prefixes for GitHub's autolink references, and an admin action
//!   that creates the missing ones on a repository.
//! - **AI drafts**: with `ai_drafts` on and an AI provider connected, a `TEAM-NEW` issue
//!   (`codehost.rs`) gets its title, description, labels, project and milestone drafted from
//!   the pull request by the workspace's model (`ai::gateway`). A failed draft is tried again
//!   later, with backoff, up to [`DRAFT_ATTEMPTS`] times.
//!
//! Linkbacks, closing and drafts run from the op log in the background (`spawn`), like chat
//! posts: a write never waits for GitHub. Every call goes through `outbound.rs`: the URL guard
//! (`TANGENT_ALLOW_PRIVATE_OUTBOUND` for a local stand-in) and the retrying client that records
//! the host's connection health.

use crate::Store;
use crate::audit;
use crate::auth::{error, internal, json_body, reply};
use crate::compat::CompatState;
use crate::store::{Mutation, Op};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use base64::Engine;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PROVIDER: &str = "github";
pub const KINDS: &[&str] = &["github", "ghe_cloud", "ghes"];
pub(crate) const API_VERSION: &str = "2022-11-28";
const META_KEY: &str = "github_seq";
/// Tries a linkback gets before it is given up.
pub const LINKBACK_ATTEMPTS: i64 = 6;
/// Tries an AI draft gets before it is given up.
pub const DRAFT_ATTEMPTS: i64 = 3;
/// The wait before try `n + 1` after `n` failed: one minute, then four times longer each time.
fn backoff_ms(failed: i64) -> i64 {
    60_000 * 4_i64.pow(failed.clamp(1, 8) as u32 - 1)
}
/// Longest diff or file returned, in bytes.
const CODE_MAX: usize = 2 << 20;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS github_linkbacks (
           url TEXT NOT NULL,
           issue_id TEXT NOT NULL,
           comment_id INTEGER,
           created_at TEXT NOT NULL,
           PRIMARY KEY (url, issue_id)
         );
         CREATE TABLE IF NOT EXISTS github_drafts (
           issue_id TEXT PRIMARY KEY,
           pull_request TEXT NOT NULL,
           author_id TEXT,
           done INTEGER NOT NULL DEFAULT 0
         );",
    )?;
    // Linkbacks: a row is a claim until GitHub took the comment (`posted`); failed ones keep what
    // to post and when to try again. Rows from before were posted. Drafts: tries and the next one.
    // `done`: 0 waiting, 1 done or given up, 2 being drafted.
    let columns: &[(&str, &str, &str)] = &[
        ("github_linkbacks", "posted", "INTEGER NOT NULL DEFAULT 1"),
        ("github_linkbacks", "sending", "INTEGER NOT NULL DEFAULT 0"),
        ("github_linkbacks", "attempts", "INTEGER NOT NULL DEFAULT 0"),
        ("github_linkbacks", "next_ms", "INTEGER"),
        ("github_linkbacks", "host", "TEXT"),
        ("github_linkbacks", "installation", "INTEGER"),
        ("github_linkbacks", "path", "TEXT"),
        ("github_linkbacks", "body", "TEXT"),
        ("github_linkbacks", "error", "TEXT"),
        ("github_drafts", "attempts", "INTEGER NOT NULL DEFAULT 0"),
        ("github_drafts", "next_ms", "INTEGER"),
        ("github_drafts", "error", "TEXT"),
    ];
    for (table, column, decl) in columns {
        let has: bool = conn.query_row(&format!("SELECT COUNT(*) > 0 FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| r.get(0))?;
        if !has {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
        }
    }
    migrate_installations(conn)?;
    migrate_code_access(conn)
}

/// Installations are one per (host, installation id). Tables from before made the id unique on
/// its own (a ghe.com installation could overwrite a github.com one) and left `host` null for
/// github.com: rebuild them keyed by both, with the host filled in.
fn migrate_installations(conn: &Connection) -> rusqlite::Result<()> {
    let sql: String = conn.query_row("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'github_installations'", [], |r| r.get(0)).optional()?.unwrap_or_default();
    if sql.to_ascii_uppercase().contains("UNIQUE") {
        conn.execute_batch(
            "CREATE TABLE github_installations_rebuilt (
               id TEXT PRIMARY KEY,
               installation_id INTEGER NOT NULL,
               account_login TEXT NOT NULL,
               account_type TEXT,
               repository_selection TEXT NOT NULL DEFAULT 'selected',
               repositories TEXT NOT NULL DEFAULT '[]',
               suspended_at TEXT,
               created_at TEXT NOT NULL,
               updated_at TEXT NOT NULL,
               host TEXT
             );
             INSERT INTO github_installations_rebuilt (id, installation_id, account_login, account_type, repository_selection, repositories, suspended_at, created_at, updated_at, host)
               SELECT id, installation_id, account_login, account_type, repository_selection, repositories, suspended_at, created_at, updated_at, COALESCE(host, 'github.com') FROM github_installations;
             DROP TABLE github_installations;
             ALTER TABLE github_installations_rebuilt RENAME TO github_installations;",
        )?;
    }
    conn.execute_batch(
        "UPDATE github_installations SET host = 'github.com' WHERE host IS NULL;
         CREATE UNIQUE INDEX IF NOT EXISTS github_installations_host_id ON github_installations (host, installation_id);",
    )
}

/// Code access names the host with the repository: settings saved before (bare `owner/name`)
/// mean github.com, written out with it once.
fn migrate_code_access(conn: &Connection) -> rusqlite::Result<()> {
    let raw: Option<String> = audit::setting(conn, "github")?;
    let legacy = raw.as_deref().and_then(|r| serde_json::from_str::<Json>(r).ok()).is_some_and(|v| v["code_access"].as_array().is_some_and(|l| l.iter().any(Json::is_string)));
    if legacy {
        audit::set_setting(conn, "github", Some(&Settings::read(conn)?.to_json().to_string()))?;
    }
    Ok(())
}

// ---- hosts -----------------------------------------------------------------------------------

/// One registered GitHub App.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    /// The `integration_connections` row.
    pub id: String,
    /// `github`, `ghe_cloud` or `ghes`.
    pub kind: String,
    pub domain: String,
    pub app_id: String,
    pub app_slug: Option<String>,
    pub private_key: String,
    pub webhook_secret: String,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub api_url: String,
    pub web_url: String,
}

impl Host {
    /// github.com without a registered app: enough for people who sign in themselves.
    pub(crate) fn public_github(store: &Store) -> Host {
        Host {
            id: String::new(),
            kind: "github".into(),
            domain: "github.com".into(),
            app_id: String::new(),
            app_slug: None,
            private_key: String::new(),
            webhook_secret: String::new(),
            client_id: None,
            client_secret: None,
            api_url: store.github_api(),
            web_url: "https://github.com".into(),
        }
    }

    pub fn is_server(&self) -> bool {
        self.kind == "ghes"
    }

    /// Where an admin installs the app on another organization.
    pub fn add_org_url(&self) -> Option<String> {
        let slug = self.app_slug.as_deref()?;
        Some(if self.is_server() { format!("{}/github-apps/{slug}/installations/new", self.web_url) } else { format!("{}/apps/{slug}/installations/new", self.web_url) })
    }

    pub fn features(&self) -> Vec<&'static str> {
        if self.is_server() { vec!["pull_requests", "status_rules"] } else { vec!["pull_requests", "status_rules", "commits", "linkbacks", "code_access", "autolinks"] }
    }

    /// What clients may see: no key or secret.
    pub fn public(&self, conn: &Connection, public_url: &str) -> Json {
        let row = crate::connections::public_row(conn, &self.id).ok().flatten().unwrap_or(Json::Null);
        json!({
            "id": self.id, "kind": self.kind, "domain": self.domain, "app_id": self.app_id, "app_slug": self.app_slug,
            "api_url": self.api_url, "web_url": self.web_url, "add_org_url": self.add_org_url(), "features": self.features(),
            "oauth": self.client_id.is_some() && self.client_secret.is_some(),
            "webhook_url": format!("{}/api/github/webhook", public_url.trim_end_matches('/')),
            "status": row["status"], "last_error": row["last_error"], "last_success_at": row["last_success_at"],
        })
    }

    fn from_credentials(id: &str, c: &Json) -> Option<Host> {
        let s = |k: &str| c[k].as_str().filter(|v| !v.is_empty()).map(str::to_string);
        Some(Host {
            id: id.to_string(),
            kind: s("kind")?,
            domain: s("domain")?,
            app_id: s("app_id")?,
            app_slug: s("app_slug"),
            private_key: s("private_key")?,
            webhook_secret: s("webhook_secret")?,
            client_id: s("client_id"),
            client_secret: s("client_secret"),
            api_url: s("api_url")?,
            web_url: s("web_url")?,
        })
    }

    pub(crate) fn credentials(&self) -> Json {
        json!({
            "kind": self.kind, "domain": self.domain, "app_id": self.app_id, "app_slug": self.app_slug, "private_key": self.private_key,
            "webhook_secret": self.webhook_secret, "client_id": self.client_id, "client_secret": self.client_secret,
            "api_url": self.api_url, "web_url": self.web_url,
        })
    }
}

/// Every registered host, oldest first.
pub fn hosts(store: &Store) -> anyhow::Result<Vec<Host>> {
    let ids: Vec<String> = store.with_conn(|c| -> rusqlite::Result<Vec<String>> {
        c.prepare("SELECT id FROM integration_connections WHERE provider = 'github' AND user_id IS NULL ORDER BY created_at, rowid")?.query_map([], |r| r.get(0))?.collect()
    })?;
    let mut out = vec![];
    for id in ids {
        if let Some(c) = crate::connections::credentials(store, &id)?
            && let Some(h) = Host::from_credentials(&id, &c)
        {
            out.push(h);
        }
    }
    Ok(out)
}

pub fn host_by_domain(store: &Store, domain: &str) -> anyhow::Result<Option<Host>> {
    Ok(hosts(store)?.into_iter().find(|h| h.domain.eq_ignore_ascii_case(domain)))
}

/// The host a GitHub URL (a pull request's or commit's page) belongs to.
fn host_for_url(hosts: &[Host], url: &str) -> Option<Host> {
    let host = reqwest::Url::parse(url).ok()?.host_str()?.to_ascii_lowercase();
    hosts.iter().find(|h| reqwest::Url::parse(&h.web_url).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase)).as_deref() == Some(host.as_str())).cloned()
}

/// The OAuth client of the github.com App, for connecting people's GitHub accounts
/// (`account.rs`), when the admin entered its client id and secret.
pub fn oauth_client(store: &Store) -> Option<crate::auth::GithubOAuth> {
    let h = host_by_domain(store, "github.com").ok().flatten()?;
    Some(crate::auth::GithubOAuth { client_id: h.client_id?, client_secret: h.client_secret?, web_url: h.web_url, api_url: h.api_url })
}

/// Which GitHub a verified webhook delivery came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub domain: String,
    pub kind: String,
}

impl Default for Origin {
    fn default() -> Self {
        Origin { domain: "github.com".into(), kind: "github".into() }
    }
}

impl Origin {
    pub fn is_server(&self) -> bool {
        self.kind == "ghes"
    }
}

/// Verify a delivery's `X-Hub-Signature-256` against each host's webhook secret (the host the
/// `X-GitHub-Enterprise-Host` header names first), then the server-wide secret, which stands for
/// github.com. `None` when nothing matches.
pub fn verify_delivery(hosts: &[Host], env_secret: Option<&str>, enterprise_host: Option<&str>, body: &[u8], signature: &str) -> Option<Origin> {
    let mut ordered: Vec<&Host> = hosts.iter().collect();
    if let Some(eh) = enterprise_host {
        ordered.sort_by_key(|h| !h.domain.eq_ignore_ascii_case(eh));
    }
    for h in ordered {
        if crate::github::verify(&h.webhook_secret, body, signature) {
            return Some(Origin { domain: h.domain.clone(), kind: h.kind.clone() });
        }
    }
    if env_secret.is_some_and(|s| crate::github::verify(s, body, signature)) {
        return Some(Origin::default());
    }
    None
}

fn valid_domain(d: &str) -> bool {
    !d.is_empty() && d.len() <= 253 && d.contains('.') && d.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')) && !d.starts_with('-')
}

/// Only GitHub's fixed conversion endpoint supplies this payload. Ignore any URLs in it.
pub(crate) fn manifest_host(value: &Json, loopback: bool) -> Option<Host> {
    let required = |name: &str| value[name].as_str().filter(|v| !v.trim().is_empty());
    let webhook = match required("webhook_secret") {
        Some(secret) => secret.to_owned(),
        None if loopback => crate::auth::secret("disabled_"),
        None => return None,
    };
    let input = json!({
        "kind":"github", "app_id":value["id"].as_u64()?.to_string(), "app_slug":required("slug")?,
        "private_key":required("pem")?, "client_id":required("client_id")?, "client_secret":required("client_secret")?,
        "webhook_secret":webhook
    });
    host_from_input(input.as_object()?, &[], false).ok()
}

/// A loopback workspace can't receive installation webhooks. Fetch a complete snapshot
/// before changing any rows. Never assume a partial/failed page means revoked access.
async fn snapshot(store: &Store, host: &Host) -> Result<Vec<(Json, Vec<Json>)>, String> {
    let jwt = app_jwt(host)?;
    let url = format!("{}/app/installations", host.api_url);
    let client = client_for(crate::outbound::guard(store, &url).await.map_err(|e| e.0)?);
    let mut result = Vec::new();
    for page in 1..=100 {
        let response = crate::outbound::send(store, Some(&host.id), &[], || {
            client
                .get(format!("{url}?per_page=100&page={page}"))
                .bearer_auth(&jwt)
                .header("user-agent", "tangent")
                .header("accept", "application/vnd.github+json")
                .header("x-github-api-version", API_VERSION)
        })
        .await
        .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err("installation request failed".into());
        }
        let list: Vec<Json> = serde_json::from_slice(&response.bytes().await.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let last = list.len() < 100;
        for inst in list {
            let id = inst["id"].as_i64().filter(|i| *i > 0).ok_or("missing installation id")?;
            if inst["account"]["login"].as_str().is_none() || inst["app_id"].to_string() != host.app_id {
                return Err("unexpected installation".into());
            }
            let mut repos = Vec::new();
            if inst["suspended_at"].is_null() {
                for n in 1..=1000 {
                    let body =
                        call(store, host, id, reqwest::Method::GET, &format!("/installation/repositories?per_page=100&page={n}"), "application/vnd.github+json", None).await?;
                    let data: Json = serde_json::from_str(&body).map_err(|e| e.to_string())?;
                    let rows = data["repositories"].as_array().ok_or("missing repositories")?;
                    if rows.iter().any(|r| !r["id"].is_i64() || !r["full_name"].is_string()) {
                        return Err("invalid repository".into());
                    }
                    repos.extend(rows.iter().cloned());
                    if data["total_count"].as_u64() == Some(repos.len() as u64) {
                        break;
                    }
                    if rows.len() < 100 || n == 1000 {
                        return Err("incomplete repositories".into());
                    }
                }
            }
            result.push((inst, repos));
        }
        if last {
            return Ok(result);
        }
    }
    Err("too many installations".into())
}

async fn refresh(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match crate::auth::admin(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let host = match host_by_domain(&st.store, "github.com") {
        Ok(Some(h)) => h,
        Ok(None) => return error(StatusCode::CONFLICT, "Set up a GitHub App first."),
        Err(e) => return internal(e),
    };
    let Ok(rows) = snapshot(&st.store, &host).await else {
        return error(StatusCode::BAD_GATEWAY, "Couldn’t load all repositories from GitHub. Previous access is unchanged.");
    };
    if !matches!(host_by_domain(&st.store,"github.com"), Ok(Some(current)) if current == host) {
        return error(StatusCode::CONFLICT, "GitHub settings changed. Refresh again.");
    }
    match crate::github::sync_installations(&st.store, &user, &host.id, &rows) {
        Ok(()) => reply(StatusCode::OK, json!({"installations":rows.len()})),
        Err(e) => internal(e),
    }
}

/// Read a host from an admin's input, on top of the existing one for the same domain (omitted
/// secrets keep their value).
fn host_from_input(input: &Map<String, Json>, existing: &[Host], allow_private: bool) -> Result<Host, String> {
    let s = |k: &str| input.get(k).and_then(Json::as_str).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let kind = s("kind").unwrap_or_else(|| "github".into());
    if !KINDS.contains(&kind.as_str()) {
        return Err("kind must be github, ghe_cloud (a ghe.com domain) or ghes (GitHub Enterprise Server)".into());
    }
    let domain = match kind.as_str() {
        "github" => "github.com".to_string(),
        _ => s("domain").map(|d| d.trim_start_matches("https://").trim_end_matches('/').to_ascii_lowercase()).ok_or("this kind of host needs its domain")?,
    };
    if !valid_domain(&domain) {
        return Err(format!("'{domain}' is not a domain"));
    }
    match kind.as_str() {
        "ghe_cloud" if !domain.ends_with(".ghe.com") || domain.matches('.').count() != 2 => return Err("GitHub Enterprise Cloud domains look like <your-org>.ghe.com".into()),
        "ghes" if domain == "github.com" || domain.ends_with(".ghe.com") => return Err("that domain is github.com or ghe.com: pick that kind instead".into()),
        _ => {}
    }
    let old = existing.iter().find(|h| h.domain == domain);
    let keep = |k: &str, old: Option<String>| s(k).or(old);
    let app_id = keep("app_id", old.map(|h| h.app_id.clone())).ok_or("the app ID is required")?;
    if !app_id.chars().all(|c| c.is_ascii_digit()) {
        return Err("the app ID is a number".into());
    }
    let app_slug = keep("app_slug", old.and_then(|h| h.app_slug.clone()));
    if app_slug.as_deref().is_some_and(|sl| !sl.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')) {
        return Err("the app's slug holds letters, digits and dashes".into());
    }
    let private_key = keep("private_key", old.map(|h| h.private_key.clone())).ok_or("the app's private key is required")?;
    signing_key(&private_key).map_err(|_| "the private key is not a PEM RSA private key from the app's settings".to_string())?;
    let webhook_secret = keep("webhook_secret", old.map(|h| h.webhook_secret.clone())).ok_or("the webhook secret is required")?;
    let web_url = format!("https://{domain}");
    let api_url = match s("api_url") {
        Some(u) => {
            crate::outbound::check_literal(&u, allow_private).map_err(|e| e.0)?;
            u.trim_end_matches('/').to_string()
        }
        None => match old {
            Some(h) => h.api_url.clone(),
            None => match kind.as_str() {
                "github" => "https://api.github.com".into(),
                "ghe_cloud" => format!("https://api.{domain}"),
                _ => format!("https://{domain}/api/v3"),
            },
        },
    };
    Ok(Host {
        id: old.map(|h| h.id.clone()).unwrap_or_default(),
        kind,
        domain,
        app_id,
        app_slug,
        private_key,
        webhook_secret,
        client_id: keep("client_id", old.and_then(|h| h.client_id.clone())),
        client_secret: keep("client_secret", old.and_then(|h| h.client_secret.clone())),
        api_url,
        web_url,
    })
}

// ---- app JWT and installation tokens -----------------------------------------------------------

fn signing_key(pem: &str) -> Result<ring::signature::RsaKeyPair, String> {
    let pkcs8 = pem.contains("BEGIN PRIVATE KEY");
    let b64: String = pem.lines().map(str::trim).filter(|l| !l.starts_with("-----") && !l.is_empty()).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| e.to_string())?;
    let key = if pkcs8 { ring::signature::RsaKeyPair::from_pkcs8(&der) } else { ring::signature::RsaKeyPair::from_der(&der) };
    key.map_err(|e| e.to_string())
}

/// The app's JWT (RS256), good for nine minutes, backdated a minute for clock drift, as GitHub
/// asks. Uses the wall clock: GitHub checks it against its own.
pub fn app_jwt(host: &Host) -> Result<String, String> {
    let key = signing_key(&host.private_key)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or_default();
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header = b64.encode(json!({"alg": "RS256", "typ": "JWT"}).to_string());
    let claims = b64.encode(json!({"iat": now - 60, "exp": now + 540, "iss": host.app_id}).to_string());
    let signed = format!("{header}.{claims}");
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), signed.as_bytes(), &mut sig).map_err(|_| "could not sign the app JWT".to_string())?;
    Ok(format!("{signed}.{}", b64.encode(sig)))
}

type TokenCache = Mutex<HashMap<(String, String, i64), (String, i64)>>;

/// Installation tokens by (API base, app, installation), with their expiry (epoch seconds).
fn token_cache() -> &'static TokenCache {
    static CACHE: std::sync::OnceLock<TokenCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn client_for(addr: (String, std::net::SocketAddr)) -> reqwest::Client {
    crate::outbound::pinned_client(&addr.0, addr.1, Duration::from_secs(20))
}

/// A token for one installation: cached until a minute before it expires, else minted with the
/// app JWT (`POST /app/installations/{id}/access_tokens`).
pub async fn installation_token(store: &Store, host: &Host, installation: i64) -> Result<String, String> {
    let key = (host.api_url.clone(), host.app_id.clone(), installation);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or_default();
    if let Some((token, exp)) = token_cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key)
        && *exp > now + 60
    {
        return Ok(token.clone());
    }
    let jwt = app_jwt(host)?;
    let url = format!("{}/app/installations/{installation}/access_tokens", host.api_url);
    let client = client_for(crate::outbound::guard(store, &url).await.map_err(|e| e.0)?);
    let res = crate::outbound::send(store, Some(&host.id), &[Duration::from_millis(300)], || {
        client.post(&url).bearer_auth(&jwt).header("accept", "application/vnd.github+json").header("x-github-api-version", API_VERSION).header("user-agent", "tangent")
    })
    .await
    .map_err(|e| e.to_string())?;
    let body: Json = serde_json::from_slice(&res.bytes().await.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let token = body["token"].as_str().ok_or("GitHub answered without a token")?.to_string();
    let exp = body["expires_at"].as_str().and_then(crate::time::parse_ts).map(|ms| ms / 1000).unwrap_or(now + 3000);
    token_cache().lock().unwrap_or_else(|e| e.into_inner()).insert(key, (token.clone(), exp));
    Ok(token)
}

/// One REST call as an installation. Returns the response body.
pub async fn call(store: &Store, host: &Host, installation: i64, method: reqwest::Method, path: &str, accept: &str, body: Option<Json>) -> Result<String, String> {
    let token = installation_token(store, host, installation).await?;
    let url = format!("{}{path}", host.api_url);
    let client = client_for(crate::outbound::guard(store, &url).await.map_err(|e| e.0)?);
    let res = crate::outbound::send(store, Some(&host.id), &[Duration::from_millis(300)], || {
        let mut r = client.request(method.clone(), &url).bearer_auth(&token).header("accept", accept).header("x-github-api-version", API_VERSION).header("user-agent", "tangent");
        if let Some(b) = &body {
            r = r.header("content-type", "application/json").body(b.to_string());
        }
        r
    })
    .await
    .map_err(|e| e.to_string())?;
    let bytes = res.bytes().await.map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes[..bytes.len().min(CODE_MAX)]).into_owned())
}

// ---- settings --------------------------------------------------------------------------------

/// Workspace GitHub settings (`workspace_settings.github`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub linkbacks: bool,
    pub linkbacks_private: bool,
    pub ai_drafts: bool,
    pub commit_installation: Option<i64>,
    /// Repositories whose code Tangent may read, each with its host.
    pub code_access: Vec<CodeRepo>,
}

/// A repository opened to code access: `owner/name` on `host` (github.com or a ghe.com domain).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CodeRepo {
    pub host: String,
    pub repo: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { linkbacks: true, linkbacks_private: false, ai_drafts: false, commit_installation: None, code_access: vec![] }
    }
}

impl Settings {
    pub fn read(conn: &Connection) -> rusqlite::Result<Settings> {
        let v: Json = audit::setting(conn, "github")?.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Json::Null);
        let d = Settings::default();
        Ok(Settings {
            linkbacks: v["linkbacks"].as_bool().unwrap_or(d.linkbacks),
            linkbacks_private: v["linkbacks_private"].as_bool().unwrap_or(d.linkbacks_private),
            ai_drafts: v["ai_drafts"].as_bool().unwrap_or(d.ai_drafts),
            commit_installation: v["commit_installation"].as_i64(),
            // Older settings list bare `owner/name`s: github.com.
            code_access: v["code_access"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| match r {
                    Json::String(s) => Some(CodeRepo { host: "github.com".into(), repo: s.clone() }),
                    _ => Some(CodeRepo { host: r["host"].as_str().unwrap_or("github.com").to_string(), repo: r["repo"].as_str()?.to_string() }),
                })
                .collect(),
        })
    }

    pub fn to_json(&self) -> Json {
        json!({
            "linkbacks": self.linkbacks, "linkbacks_private": self.linkbacks_private, "ai_drafts": self.ai_drafts,
            "commit_installation": self.commit_installation,
            "code_access": self.code_access.iter().map(|c| json!({ "host": c.host, "repo": c.repo })).collect::<Vec<_>>(),
        })
    }

    pub fn code_access_for(&self, host: &str, repo: &str) -> bool {
        self.code_access.iter().any(|r| r.host.eq_ignore_ascii_case(host) && r.repo.eq_ignore_ascii_case(repo))
    }
}

struct Installation {
    installation_id: i64,
    account_login: String,
    account_type: Option<String>,
    host: String,
    selection: String,
    repositories: Vec<Json>,
    suspended: bool,
}

fn installations(conn: &Connection) -> rusqlite::Result<Vec<Installation>> {
    conn.prepare(
        "SELECT installation_id, account_login, account_type, COALESCE(host, 'github.com'), repository_selection, repositories, suspended_at IS NOT NULL
         FROM github_installations ORDER BY created_at, rowid",
    )?
    .query_map([], |r| {
        Ok(Installation {
            installation_id: r.get(0)?,
            account_login: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            account_type: r.get(2)?,
            host: r.get(3)?,
            selection: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
            repositories: r.get::<_, Option<String>>(5)?.and_then(|s| serde_json::from_str::<Vec<Json>>(&s).ok()).unwrap_or_default(),
            suspended: r.get(6)?,
        })
    })?
    .collect()
}

fn server_domains(store_hosts: &[Host]) -> Vec<String> {
    store_hosts.iter().filter(|h| h.is_server()).map(|h| h.domain.clone()).collect()
}

/// The installation whose pushes link commits: the admin's choice while it is installed, else
/// the first installation outside GitHub Enterprise Server. `None` without any.
pub fn commit_installation(conn: &Connection, server: &[String]) -> rusqlite::Result<Option<i64>> {
    let all: Vec<Installation> = installations(conn)?.into_iter().filter(|i| !server.contains(&i.host)).collect();
    let chosen = Settings::read(conn)?.commit_installation;
    Ok(chosen.filter(|c| all.iter().any(|i| i.installation_id == *c)).or_else(|| all.first().map(|i| i.installation_id)))
}

/// Whether a push from `installation` on `origin` links commits (GIT-03, GIT-05). `Err` says why not.
pub fn commits_allowed(store: &Store, origin: &Origin, installation: Option<i64>) -> anyhow::Result<Result<(), &'static str>> {
    if origin.is_server() {
        return Ok(Err("GitHub Enterprise Server: commits are not linked"));
    }
    let server = server_domains(&hosts(store)?);
    let chosen = store.with_conn(|c| commit_installation(c, &server))?;
    Ok(match (chosen, installation) {
        (Some(c), Some(i)) if c != i => Err("commit linking follows one organization"),
        _ => Ok(()),
    })
}

/// The installation that covers `repo` on `domain`: one listing it, else one on its owner.
pub(crate) fn installation_for_repo(conn: &Connection, domain: &str, repo: &str) -> rusqlite::Result<Option<i64>> {
    let owner = repo.split('/').next().unwrap_or_default();
    let all: Vec<Installation> = installations(conn)?.into_iter().filter(|i| i.host.eq_ignore_ascii_case(domain) && !i.suspended).collect();
    Ok(all
        .iter()
        .find(|i| i.repositories.iter().any(|r| r["full_name"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(repo))))
        .or_else(|| all.iter().find(|i| i.account_login.eq_ignore_ascii_case(owner)))
        .map(|i| i.installation_id))
}

/// The code access list intersected with live installations on the same host. A selected
/// installation cannot keep serving a repository removed by an installation webhook.
pub(crate) fn code_repositories(conn: &Connection) -> rusqlite::Result<Vec<(String, i64)>> {
    let installs = installations(conn)?;
    let mut rows = vec![];
    for code in Settings::read(conn)?.code_access {
        if !valid_repo(&code.repo) { continue; }
        let owner = code.repo.split('/').next().unwrap_or_default();
        if let Some(i) = installs.iter().find(|i| !i.suspended && i.host.eq_ignore_ascii_case(&code.host)
            && ((i.selection == "all" && i.account_login.eq_ignore_ascii_case(owner))
                || i.repositories.iter().any(|r| r["full_name"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(&code.repo))))) {
            rows.push((format!("{}/{}", code.host, code.repo).to_ascii_lowercase(), i.installation_id));
        }
    }
    rows.sort();
    rows.dedup();
    Ok(rows)
}

/// Read code for an automation run (AUTO-38): a file (`path` at `git_ref`) or, with `number`, a
/// pull request's diff, through the GitHub App installation that covers `repo`. The caller has
/// already checked the automation may read that repository (`automations::capabilities`).
pub(crate) async fn automation_code(store: &Store, repo: &str, path: Option<&str>, git_ref: Option<&str>, number: Option<i64>) -> Result<String, String> {
    if !valid_repo(repo) {
        return Err("repo must be owner/name".into());
    }
    let hosts = hosts(store).map_err(|e| e.to_string())?;
    for h in hosts.iter().filter(|h| !h.is_server()) {
        let Some(inst) = store.with_conn(|c| installation_for_repo(c, &h.domain, repo)).map_err(|e| e.to_string())? else { continue };
        let (p, accept) = match (number, path) {
            (Some(n), _) => (format!("/repos/{repo}/pulls/{n}"), "application/vnd.github.diff"),
            (None, Some(p)) => {
                let r = git_ref.unwrap_or("HEAD");
                if !valid_path(p) || !valid_path(r) {
                    return Err("path and ref must be plain repository paths".into());
                }
                (format!("/repos/{repo}/contents/{p}?ref={r}"), "application/vnd.github.raw+json")
            }
            (None, None) => return Err("name a path or a pull request number".into()),
        };
        return call(store, h, inst, reqwest::Method::GET, &p, accept, None).await.map_err(|e| format!("GitHub: {e}"));
    }
    Err(format!("no GitHub App installation covers {repo}"))
}

/// Per-team autolink rules: `KEY-` → `<server>/issue/KEY-<num>`, for teams `viewer` sees.
fn autolink_rules(conn: &Connection, public_url: &str, viewer: Option<&str>) -> rusqlite::Result<Vec<(String, String)>> {
    let visible = match viewer {
        Some(v) => Some(crate::access::visible_team_ids(conn, v)?),
        None => None,
    };
    let base = public_url.trim_end_matches('/');
    let teams: Vec<(String, String)> = conn
        .prepare("SELECT id, key FROM teams WHERE deleted_at IS NULL AND retired_at IS NULL ORDER BY key")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(teams.into_iter().filter(|(id, _)| visible.as_ref().is_none_or(|v| v.contains(id))).map(|(_, key)| (format!("{key}-"), format!("{base}/issue/{key}-<num>"))).collect())
}

// ---- HTTP API ----------------------------------------------------------------------------------

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/github/app", get(get_app))
        .route("/api/github/refresh", post(refresh))
        .route("/api/github/hosts", put(put_host))
        .route("/api/github/hosts/{id}", axum::routing::delete(delete_host))
        .route("/api/github/settings", get(get_settings).put(put_settings))
        .route("/api/github/code-access", put(put_code_access))
        .route("/api/github/code/diff", get(get_diff))
        .route("/api/github/code/file", get(get_file))
        .route("/api/github/autolinks", post(post_autolinks))
}

/// The signed-in member (not a guest) and whether they are an admin; 403 for guests.
fn member(store: &Store, headers: &HeaderMap) -> Result<(String, bool), Response> {
    let user = crate::auth::signed_in(store, headers)?;
    let role = store.with_conn(|c| crate::auth::role_of(c, &user)).map_err(internal)?;
    match role.as_deref() {
        None | Some("guest") => Err(error(StatusCode::FORBIDDEN, "guests can't see the workspace's GitHub settings")),
        Some(r) => Ok((user, crate::access::is_admin_role(r))),
    }
}

/// `GET /api/github/app` (members, not guests): hosts (no secrets), installations with their
/// repositories (code access, commit linking), autolink rules, the settings, and whether the
/// caller may edit. Admins see every repository; members the public ones and the private ones
/// opened to code access.
async fn get_app(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let (user, editable) = match member(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let hosts = match hosts(&st.store) {
        Ok(h) => h,
        Err(e) => return internal(e),
    };
    let server = server_domains(&hosts);
    let public_url = st.config.public_url.clone();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        let settings = Settings::read(c)?;
        let commits = commit_installation(c, &server)?;
        let installs: Vec<Json> = installations(c)?
            .into_iter()
            .map(|i| {
                let repos: Vec<Json> = i
                    .repositories
                    .iter()
                    .filter_map(|r| {
                        let f = r["full_name"].as_str()?;
                        let private = r["private"].as_bool().unwrap_or(false);
                        let code = settings.code_access_for(&i.host, f);
                        (editable || !private || code).then(|| json!({"full_name": f, "private": private, "code_access": code}))
                    })
                    .collect();
                json!({
                    "installation_id": i.installation_id, "account_login": i.account_login, "account_type": i.account_type, "host": i.host,
                    "repository_selection": i.selection, "repositories": repos, "suspended": i.suspended,
                    "commit_linking": Some(i.installation_id) == commits, "enterprise_server": server.contains(&i.host),
                })
            })
            .collect();
        let rules: Vec<Json> = autolink_rules(c, &public_url, Some(&user))?.into_iter().map(|(k, u)| json!({"key_prefix": k, "url_template": u})).collect();
        Ok(json!({
            "hosts": hosts.iter().map(|h| h.public(c, &public_url)).collect::<Vec<_>>(),
            "installations": installs,
            "autolinks": rules,
            "settings": settings.to_json(),
            "editable": editable,
        }))
    });
    match out {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

/// `PUT /api/github/hosts` (admins): add or update the app for one host. `kind` (github,
/// ghe_cloud, ghes), `domain` (not for github), `app_id`, `app_slug`, `private_key`,
/// `webhook_secret`, and for github.com `client_id` / `client_secret` (connecting accounts);
/// `api_url` overrides the API base. Secrets left out keep their stored value.
async fn put_host(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with the app's settings") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let existing = match hosts(&st.store) {
        Ok(h) => h,
        Err(e) => return internal(e),
    };
    let host = match host_from_input(&input, &existing, st.store.allow_private_outbound()) {
        Ok(h) => h,
        Err(m) => return error(StatusCode::BAD_REQUEST, m),
    };
    let saved = crate::connections::save(
        &st.store,
        &crate::connections::NewConnection { provider: PROVIDER, user_id: None, account: Some(&host.domain), credentials: &host.credentials(), created_by: &user },
    );
    let id = match saved {
        Ok(id) => id,
        Err(e) => return internal(e),
    };
    let origin = audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        audit::log(c, &origin, now, "integration.github_host_saved", Some(&user), None, json!({ "domain": host.domain, "kind": host.kind, "app_id": host.app_id }))?;
        Ok(Host { id, ..host.clone() }.public(c, &st.config.public_url))
    });
    match out {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

async fn delete_host(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match crate::auth::admin(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let found = match hosts(&st.store) {
        Ok(h) => h.into_iter().find(|h| h.id == id),
        Err(e) => return internal(e),
    };
    let Some(host) = found else { return error(StatusCode::NOT_FOUND, "no such GitHub app") };
    if let Err(e) = crate::connections::delete(&st.store, &id) {
        return internal(e);
    }
    let origin = audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| audit::log(c, &origin, now, "integration.github_host_removed", Some(&user), None, json!({ "domain": host.domain })));
    reply(StatusCode::OK, json!({ "ok": true }))
}

/// `GET /api/github/settings` (members, not guests).
async fn get_settings(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let (_, admin) = match member(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match st.store.with_conn(Settings::read) {
        Ok(s) => {
            let mut v = s.to_json();
            v["editable"] = json!(admin);
            reply(StatusCode::OK, v)
        }
        Err(e) => internal(e),
    }
}

/// `PUT /api/github/settings` (admins): any of `linkbacks`, `linkbacks_private`, `ai_drafts`,
/// `commit_installation` (an installed organization outside Enterprise Server, or null).
async fn put_settings(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with the settings to change") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let server = match hosts(&st.store) {
        Ok(h) => server_domains(&h),
        Err(e) => return internal(e),
    };
    let origin = audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Result<Json, String>> {
        let mut s = Settings::read(c)?;
        let before = s.to_json();
        for (k, v) in &input {
            match (k.as_str(), v) {
                ("linkbacks", Json::Bool(b)) => s.linkbacks = *b,
                ("linkbacks_private", Json::Bool(b)) => s.linkbacks_private = *b,
                ("ai_drafts", Json::Bool(b)) => s.ai_drafts = *b,
                ("commit_installation", Json::Null) => s.commit_installation = None,
                ("commit_installation", Json::Number(n)) => {
                    let id = n.as_i64().unwrap_or_default();
                    if !installations(c)?.iter().any(|i| i.installation_id == id && !server.contains(&i.host)) {
                        return Ok(Err(format!("no installed organization has installation id {id}")));
                    }
                    s.commit_installation = Some(id);
                }
                _ => return Ok(Err(format!("'{k}' is not a GitHub setting of that type"))),
            }
        }
        let after = s.to_json();
        if after != before {
            audit::set_setting(c, "github", Some(&after.to_string()))?;
            audit::log(c, &origin, now, "workspace.github_changed", Some(&user), None, json!({ "from": before, "to": after }))?;
        }
        let mut v = after;
        v["editable"] = json!(true);
        Ok(Ok(v))
    });
    match out {
        Ok(Ok(v)) => reply(StatusCode::OK, v),
        Ok(Err(m)) => error(StatusCode::BAD_REQUEST, m),
        Err(e) => internal(e),
    }
}

pub(crate) fn valid_repo(r: &str) -> bool {
    let parts: Vec<&str> = r.split('/').collect();
    parts.len() == 2 && parts.iter().all(|p| !p.is_empty() && *p != "." && *p != ".." && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
}

/// `PUT /api/github/code-access` (admins): `{repo, enabled, host?}` opts one installed repository
/// in or out of code access; `host` (default: the host of the installation that has it) says which
/// GitHub it is on.
async fn put_code_access(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send {\"repo\": \"owner/name\", \"enabled\": true}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let repo = input.get("repo").and_then(Json::as_str).unwrap_or_default().trim().to_string();
    let Some(enabled) = input.get("enabled").and_then(Json::as_bool) else { return error(StatusCode::BAD_REQUEST, "enabled must be true or false") };
    if !valid_repo(&repo) {
        return error(StatusCode::BAD_REQUEST, "repo must be owner/name");
    }
    let wanted_host = input.get("host").and_then(Json::as_str).map(|h| h.trim().to_ascii_lowercase()).filter(|h| !h.is_empty());
    let server = match hosts(&st.store) {
        Ok(h) => server_domains(&h),
        Err(e) => return internal(e),
    };
    let origin = audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Result<Json, String>> {
        let installs = installations(c)?;
        let owner = repo.split('/').next().unwrap_or_default();
        let found = installs.iter().filter(|i| wanted_host.as_deref().is_none_or(|h| i.host.eq_ignore_ascii_case(h))).find(|i| {
            i.repositories.iter().any(|r| r["full_name"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(&repo))) || (i.selection == "all" && i.account_login.eq_ignore_ascii_case(owner))
        });
        let Some(inst) = found else { return Ok(Err(format!("{repo} is not in an installed organization's repositories"))) };
        if server.contains(&inst.host) {
            return Ok(Err("code access is not available on GitHub Enterprise Server".into()));
        }
        let host = inst.host.to_ascii_lowercase();
        let mut s = Settings::read(c)?;
        s.code_access.retain(|r| !(r.host.eq_ignore_ascii_case(&host) && r.repo.eq_ignore_ascii_case(&repo)));
        if enabled {
            s.code_access.push(CodeRepo { host: host.clone(), repo: repo.clone() });
            s.code_access.sort();
        }
        audit::set_setting(c, "github", Some(&s.to_json().to_string()))?;
        audit::log(c, &origin, now, "workspace.github_code_access", Some(&user), None, json!({ "host": host, "repo": repo, "enabled": enabled }))?;
        Ok(Ok(s.to_json()))
    });
    match out {
        Ok(Ok(v)) => reply(StatusCode::OK, v),
        Ok(Err(m)) => error(StatusCode::BAD_REQUEST, m),
        Err(e) => internal(e),
    }
}

/// The host and installation to read `repo`'s code through, or the refusal.
fn code_target(st: &CompatState, headers: &HeaderMap, repo: &str) -> Result<(Host, i64), Response> {
    let user = crate::auth::signed_in(&st.store, headers)?;
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &user)).map_err(internal)?;
    if role.as_deref().is_none_or(|r| r == "guest") {
        return Err(error(StatusCode::FORBIDDEN, "guests cannot read repository code"));
    }
    if !valid_repo(repo) {
        return Err(error(StatusCode::BAD_REQUEST, "repo must be owner/name"));
    }
    let settings = st.store.with_conn(Settings::read).map_err(internal)?;
    let hosts = hosts(&st.store).map_err(internal)?;
    let open: Vec<&Host> = hosts.iter().filter(|h| !h.is_server() && settings.code_access_for(&h.domain, repo)).collect();
    if open.is_empty() {
        return Err(error(StatusCode::FORBIDDEN, format!("Code access is off for {repo}. An admin turns it on in Settings › Integrations › GitHub.")));
    }
    for h in open {
        if let Some(i) = st.store.with_conn(|c| installation_for_repo(c, &h.domain, repo)).map_err(internal)? {
            return Ok((h.clone(), i));
        }
    }
    Err(error(StatusCode::SERVICE_UNAVAILABLE, "no GitHub App with access to that repository is registered"))
}

/// `GET /api/github/code/diff?repo=owner/name&number=N`: a pull request's diff, and the same
/// diff as rows (`pr_detail::diff_rows`): file headers (rename, mode, binary) are never
/// `commentable`; added, removed and context lines carry the `line` and `side` to comment on.
async fn get_diff(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let repo = q.get("repo").cloned().unwrap_or_default();
    let Some(number) = q.get("number").and_then(|n| n.parse::<i64>().ok()).filter(|n| *n > 0) else { return error(StatusCode::BAD_REQUEST, "number is the pull request's number") };
    let (host, inst) = match code_target(&st, &headers, &repo) {
        Ok(t) => t,
        Err(refusal) => return own_diff(&st, &headers, &repo, number).await.unwrap_or(refusal),
    };
    match call(&st.store, &host, inst, reqwest::Method::GET, &format!("/repos/{repo}/pulls/{number}"), "application/vnd.github.diff", None).await {
        Ok(diff) => {
            let rows = crate::pr_detail::diff_rows(&diff);
            reply(StatusCode::OK, json!({ "repo": repo, "number": number, "truncated": diff.len() >= CODE_MAX, "rows": rows, "diff": diff }))
        }
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("GitHub: {e}")),
    }
}

/// The same diff read with the person's own GitHub sign-in, where GitHub shows it to them; `None`
/// when they have none.
async fn own_diff(st: &CompatState, headers: &HeaderMap, repo: &str, number: i64) -> Option<Response> {
    let (owner, name) = repo.split_once('/')?;
    let t = crate::pr_detail::target(st, headers, owner, name, &number.to_string(), None).await.ok()?;
    if t.connection().is_some() {
        return None;
    }
    let path = format!("{}/pulls/{number}", t.base());
    let whole = match crate::pr_changes::raw(st, &t, &path, "application/vnd.github.diff", CODE_MAX).await {
        Err(e) if matches!(e.status, Some(406 | 422)) => match crate::pr_detail::rest(st, &t, reqwest::Method::GET, &path, None).await {
            Ok(pr) => crate::pr_changes::diff_by_file(st, &t, pr["changed_files"].as_u64().unwrap_or(0), crate::pr_changes::DIFF_MAX).await,
            Err(e) => Err(e),
        },
        other => other.map(|(bytes, cut)| (String::from_utf8_lossy(&bytes).into_owned(), cut)),
    };
    Some(match whole {
        Ok((diff, truncated)) => {
            reply(StatusCode::OK, json!({ "repo": repo, "number": number, "truncated": truncated, "rows": crate::pr_detail::diff_rows(&diff), "diff": diff }))
        }
        Err(e) => t.refused(st, &e),
    })
}

fn valid_path(p: &str) -> bool {
    !p.is_empty() && p.len() <= 1024 && !p.starts_with('/') && p.split('/').all(|s| !s.is_empty() && s != "." && s != "..") && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '@' | '+'))
}

/// `GET /api/github/code/file?repo=owner/name&path=src/x.rs&ref=main`: one file's contents.
async fn get_file(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let repo = q.get("repo").cloned().unwrap_or_default();
    let path = q.get("path").cloned().unwrap_or_default();
    let git_ref = q.get("ref").cloned().unwrap_or_else(|| "HEAD".into());
    if !valid_path(&path) || !valid_path(&git_ref) {
        return error(StatusCode::BAD_REQUEST, "path and ref must be plain repository paths");
    }
    let (host, inst) = match code_target(&st, &headers, &repo) {
        Ok(t) => t,
        Err(r) => return r,
    };
    match call(&st.store, &host, inst, reqwest::Method::GET, &format!("/repos/{repo}/contents/{path}?ref={git_ref}"), "application/vnd.github.raw+json", None).await {
        Ok(content) => reply(StatusCode::OK, json!({ "repo": repo, "path": path, "ref": git_ref, "content": content, "truncated": content.len() >= CODE_MAX })),
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("GitHub: {e}")),
    }
}

/// `POST /api/github/autolinks` (admins): `{repo}`; creates the team prefixes' autolink
/// references the repository does not have yet.
async fn post_autolinks(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send {\"repo\": \"owner/name\"}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let repo = input.get("repo").and_then(Json::as_str).unwrap_or_default().trim().to_string();
    if !valid_repo(&repo) {
        return error(StatusCode::BAD_REQUEST, "repo must be owner/name");
    }
    let hosts = match hosts(&st.store) {
        Ok(h) => h,
        Err(e) => return internal(e),
    };
    let mut target = None;
    for h in hosts.iter().filter(|h| !h.is_server()) {
        if let Ok(Some(i)) = st.store.with_conn(|c| installation_for_repo(c, &h.domain, &repo)) {
            target = Some((h.clone(), i));
            break;
        }
    }
    let Some((host, inst)) = target else { return error(StatusCode::BAD_REQUEST, format!("{repo} is not in an installed organization")) };
    let rules = match st.store.with_conn(|c| autolink_rules(c, &st.config.public_url, None)) {
        Ok(r) => r,
        Err(e) => return internal(e),
    };
    let have: Vec<Json> = match call(&st.store, &host, inst, reqwest::Method::GET, &format!("/repos/{repo}/autolinks"), "application/vnd.github+json", None).await {
        Ok(t) => serde_json::from_str(&t).unwrap_or_default(),
        Err(e) => return error(StatusCode::BAD_GATEWAY, format!("GitHub: {e}")),
    };
    let mut created = vec![];
    let mut existing = vec![];
    for (prefix, template) in rules {
        if have.iter().any(|a| a["key_prefix"].as_str().is_some_and(|p| p.eq_ignore_ascii_case(&prefix))) {
            existing.push(prefix);
            continue;
        }
        let body = json!({ "key_prefix": prefix, "url_template": template, "is_alphanumeric": false });
        if let Err(e) = call(&st.store, &host, inst, reqwest::Method::POST, &format!("/repos/{repo}/autolinks"), "application/vnd.github+json", Some(body)).await {
            return error(StatusCode::BAD_GATEWAY, format!("GitHub: {e} (created so far: {})", created.join(", ")));
        }
        created.push(prefix);
    }
    let origin = audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| audit::log(c, &origin, now, "integration.github_autolinks", Some(&user), None, json!({ "repo": repo, "created": created })));
    reply(StatusCode::OK, json!({ "repo": repo, "created": created, "existing": existing }))
}

// ---- background: linkbacks, closing pull requests, drafts --------------------------------------

/// Where the background work starts: the end of the op log on first start. Idempotent.
pub fn start(store: &Store) -> i64 {
    store.with_conn(|c| match crate::compat::db::meta_get(c, META_KEY).ok().flatten().and_then(|s| s.parse().ok()) {
        Some(s) => s,
        None => {
            let end: i64 = c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0)).unwrap_or(0);
            let _ = crate::compat::db::meta_set(c, META_KEY, &end.to_string());
            end
        }
    })
}

enum Work {
    Linkback { host: Host, installation: i64, path: String, body: String, url: String, issue_id: String },
    Close { host: Host, installation: i64, repo: String, number: i64 },
}

fn s<'a>(v: &'a Json, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}

fn state_type(c: &Connection, issue_id: &str) -> Option<String> {
    c.query_row("SELECT w.type FROM issues i JOIN workflow_states w ON w.id = i.state_id WHERE i.id = ?1 AND i.trashed_at IS NULL", [issue_id], |r| r.get(0)).optional().ok().flatten()
}

/// The comment Tangent posts on a pull request or commit that links an issue.
pub fn linkback_body(identifier: &str, title: &str, description: &str, url: &str, private: bool) -> String {
    if private {
        return format!("[{identifier}]({url})\n\nThis issue is in a private team, so its title and description are not shown here.");
    }
    let mut desc: String = description.trim().chars().take(600).collect();
    if desc.len() < description.trim().len() {
        desc.push('…');
    }
    let quoted = if desc.is_empty() { String::new() } else { format!("\n\n{}", desc.lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n")) };
    format!("[{identifier} {title}]({url}){quoted}")
}

fn plan(c: &Connection, hosts: &[Host], settings: &Settings, public_url: &str, op: &Op) -> Vec<Work> {
    let mut out = vec![];
    let Some(row) = op.data.as_ref() else { return out };
    let base = public_url.trim_end_matches('/');
    match op.entity.as_str() {
        "attachments" if settings.linkbacks && matches!(s(row, "kind"), "pull_request" | "commit") => {
            let meta = &row["metadata"];
            if meta["provider"] != "github" || !matches!(meta["link"].as_str(), Some("closes" | "contributes" | "mentions" | "references")) {
                return out;
            }
            let url = s(row, "url");
            let issue_id = s(row, "issue_id");
            let Some(host) = host_for_url(hosts, url).filter(|h| !h.is_server()) else { return out };
            let done: bool = c.query_row("SELECT COUNT(*) FROM github_linkbacks WHERE url = ?1 AND issue_id = ?2", params![url, issue_id], |r| r.get::<_, i64>(0)).map(|n| n > 0).unwrap_or(true);
            if done {
                return out;
            }
            let Some(issue) = crate::store::read_row(c, &crate::schema::ISSUES, issue_id).ok().flatten() else { return out };
            let private = crate::access::team_is_private(c, s(&issue, "team_id")).unwrap_or(true);
            if private && !settings.linkbacks_private {
                return out;
            }
            let repo = s(meta, "repo");
            let installation = meta["installation_id"].as_i64().or_else(|| installation_for_repo(c, &host.domain, repo).ok().flatten());
            let Some(installation) = installation else { return out };
            let path = if s(row, "kind") == "pull_request" {
                format!("/repos/{repo}/issues/{}/comments", meta["number"].as_i64().unwrap_or_default())
            } else {
                format!("/repos/{repo}/commits/{}/comments", s(meta, "sha"))
            };
            let identifier = crate::lookup::identifier(c, &issue);
            let body = linkback_body(&identifier, s(&issue, "title"), s(&issue, "description"), &format!("{base}/issue/{identifier}"), private);
            out.push(Work::Linkback { host, installation, path, body, url: url.to_string(), issue_id: issue_id.to_string() });
        }
        "issues" => {
            // Canceled by this very write, by a person (not GitHub, the system or a rule).
            if row["canceled_at"].as_str() != Some(op.created_at.as_str()) {
                return out;
            }
            let person: bool = c
                .query_row("SELECT COUNT(*) FROM users WHERE id = ?1 AND kind = 'person'", [op.actor_id.as_deref().unwrap_or_default()], |r| r.get::<_, i64>(0))
                .map(|n| n > 0)
                .unwrap_or(false);
            if !person {
                return out;
            }
            let prs = crate::compat::db::rows(c, &crate::schema::ATTACHMENTS, "WHERE issue_id = ?1 AND kind = 'pull_request'", [&op.id]).unwrap_or_default();
            for a in prs {
                let meta = &a["metadata"];
                if meta["provider"] != "github" || !matches!(meta["link"].as_str(), Some("closes" | "contributes")) || matches!(meta["state"].as_str(), Some("merged" | "closed")) {
                    continue;
                }
                let url = s(&a, "url");
                // Another open issue still needs this pull request.
                let others = crate::compat::db::rows(c, &crate::schema::ATTACHMENTS, "WHERE kind = 'pull_request' AND url = ?1 AND issue_id != ?2", params![url, op.id]).unwrap_or_default();
                let serves_other = others.iter().any(|o| {
                    !matches!(o["metadata"]["link"].as_str(), Some("suggested" | "dismissed")) && state_type(c, s(o, "issue_id")).is_some_and(|t| !matches!(t.as_str(), "completed" | "canceled"))
                });
                if serves_other {
                    continue;
                }
                let Some(host) = host_for_url(hosts, url).filter(|h| !h.is_server()) else { continue };
                let repo = s(meta, "repo").to_string();
                let Some(installation) = meta["installation_id"].as_i64().or_else(|| installation_for_repo(c, &host.domain, &repo).ok().flatten()) else { continue };
                let Some(number) = meta["number"].as_i64() else { continue };
                out.push(Work::Close { host, installation, repo, number });
            }
        }
        _ => {}
    }
    out
}

/// Do everything the op log asks for since the last run, then pending AI drafts. Returns how
/// many calls to GitHub succeeded.
pub async fn dispatch_pending(store: &Store, public_url: &str) -> usize {
    let mut last = start(store);
    let mut done = 0;
    loop {
        let Ok(batch) = store.ops_since(last, 500) else { break };
        let Some(end) = batch.last().map(|o| o.seq) else { break };
        let hosts = hosts(store).unwrap_or_default();
        let work: Vec<Work> = store.with_conn(|c| {
            let settings = Settings::read(c).unwrap_or_default();
            batch.iter().flat_map(|op| plan(c, &hosts, &settings, public_url, op)).collect()
        });
        last = end;
        let _ = store.with_conn(|c| crate::compat::db::meta_set(c, META_KEY, &last.to_string()));
        for w in work {
            done += run(store, w).await;
        }
    }
    done += retry_linkbacks(store).await;
    done += drafts(store).await;
    done
}

async fn run(store: &Store, w: Work) -> usize {
    match w {
        Work::Linkback { host, installation, path, body, url, issue_id } => {
            // Claim it first (a pending row, not yet posted), so two runs never post twice.
            let now = crate::time::format_ts(store.now_ms());
            let claimed = store
                .with_conn(|c| {
                    c.execute(
                        "INSERT OR IGNORE INTO github_linkbacks (url, issue_id, created_at, posted, sending, attempts, host, installation, path, body) VALUES (?1, ?2, ?3, 0, 1, 0, ?4, ?5, ?6, ?7)",
                        params![url, issue_id, now, host.domain, installation, path, body],
                    )
                })
                .unwrap_or(0);
            if claimed == 0 {
                return 0;
            }
            post_linkback(store, &host, installation, &path, &body, &url, &issue_id).await
        }
        Work::Close { host, installation, repo, number } => {
            match call(store, &host, installation, reqwest::Method::PATCH, &format!("/repos/{repo}/pulls/{number}"), "application/vnd.github+json", Some(json!({ "state": "closed" }))).await {
                Ok(_) => 1,
                Err(e) => {
                    tracing::warn!("closing {repo}#{number} failed: {e}");
                    0
                }
            }
        }
    }
}

/// Post a claimed linkback (`sending = 1`). Recorded as posted only once GitHub took it; a
/// failure is tried again after a backoff, up to [`LINKBACK_ATTEMPTS`] tries.
async fn post_linkback(store: &Store, host: &Host, installation: i64, path: &str, body: &str, url: &str, issue_id: &str) -> usize {
    match call(store, host, installation, reqwest::Method::POST, path, "application/vnd.github+json", Some(json!({ "body": body }))).await {
        Ok(text) => {
            let id = serde_json::from_str::<Json>(&text).ok().and_then(|v| v["id"].as_i64());
            let _ = store.with_conn(|c| {
                c.execute(
                    "UPDATE github_linkbacks SET comment_id = ?3, posted = 1, sending = 0, attempts = attempts + 1, next_ms = NULL, error = NULL, body = NULL WHERE url = ?1 AND issue_id = ?2",
                    params![url, issue_id, id],
                )
            });
            1
        }
        Err(e) => {
            tracing::warn!("GitHub linkback on {url} failed: {e}");
            let now = store.now_ms();
            let _ = store.with_conn(|c| -> rusqlite::Result<()> {
                let tries: i64 = c.query_row("SELECT attempts + 1 FROM github_linkbacks WHERE url = ?1 AND issue_id = ?2", params![url, issue_id], |r| r.get(0))?;
                let next = (tries < LINKBACK_ATTEMPTS).then(|| now + backoff_ms(tries));
                c.execute("UPDATE github_linkbacks SET sending = 0, attempts = ?3, next_ms = ?4, error = ?5 WHERE url = ?1 AND issue_id = ?2", params![url, issue_id, tries, next, e])?;
                Ok(())
            });
            0
        }
    }
}

/// Linkbacks whose POST failed and whose next try is due: claim each and post it again. Nothing
/// is retried while linkbacks are switched off.
async fn retry_linkbacks(store: &Store) -> usize {
    if !store.with_conn(Settings::read).map(|s| s.linkbacks).unwrap_or(false) {
        return 0;
    }
    let now = store.now_ms();
    let due: Vec<(String, String, String, i64, String, String)> = store
        .with_conn(|c| -> rusqlite::Result<Vec<_>> {
            c.prepare("SELECT url, issue_id, host, installation, path, body FROM github_linkbacks WHERE posted = 0 AND sending = 0 AND next_ms IS NOT NULL AND next_ms <= ?1 AND path IS NOT NULL")?
                .query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
                .collect()
        })
        .unwrap_or_default();
    let mut done = 0;
    for (url, issue_id, domain, installation, path, body) in due {
        let claimed = store.with_conn(|c| c.execute("UPDATE github_linkbacks SET sending = 1 WHERE url = ?1 AND issue_id = ?2 AND sending = 0 AND posted = 0", params![url, issue_id])).unwrap_or(0);
        if claimed == 0 {
            continue;
        }
        match host_by_domain(store, &domain).ok().flatten().filter(|h| !h.is_server()) {
            Some(host) => done += post_linkback(store, &host, installation, &path, &body, &url, &issue_id).await,
            None => {
                // The app for that host is gone: give up.
                let _ = store.with_conn(|c| c.execute("UPDATE github_linkbacks SET sending = 0, next_ms = NULL, error = 'no GitHub App for this host' WHERE url = ?1 AND issue_id = ?2", params![url, issue_id]));
            }
        }
    }
    done
}

/// Queue an AI draft for an issue a `TEAM-NEW` placeholder filed (`codehost.rs`), when the
/// workspace drafts them.
pub fn queue_draft(conn: &Connection, issue_id: &str, pr: &Json, author_id: Option<&str>) -> rusqlite::Result<()> {
    if !Settings::read(conn)?.ai_drafts {
        return Ok(());
    }
    conn.execute("INSERT OR IGNORE INTO github_drafts (issue_id, pull_request, author_id) VALUES (?1, ?2, ?3)", params![issue_id, pr.to_string(), author_id])?;
    Ok(())
}

/// The JSON object in a model's answer (it may wrap it in prose or a code fence).
fn json_in(text: &str) -> Option<Json> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    serde_json::from_str(text.get(start..=end)?).ok()
}

/// Draft the issues that wait for it (and failed ones whose next try is due). A failure is tried
/// again after a backoff, up to [`DRAFT_ATTEMPTS`] tries.
async fn drafts(store: &Store) -> usize {
    let now = store.now_ms();
    let pending: Vec<(String, String, Option<String>)> = store
        .with_conn(|c| -> rusqlite::Result<Vec<(String, String, Option<String>)>> {
            c.prepare("SELECT issue_id, pull_request, author_id FROM github_drafts WHERE done = 0 AND (next_ms IS NULL OR next_ms <= ?1)")?
                .query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect()
        })
        .unwrap_or_default();
    let mut n = 0;
    for (issue_id, pr, author) in pending {
        // Claim it, so two passes never draft it at once.
        if store.with_conn(|c| c.execute("UPDATE github_drafts SET done = 2 WHERE issue_id = ?1 AND done = 0", [&issue_id])).unwrap_or(0) == 0 {
            continue;
        }
        match draft(store, &issue_id, &serde_json::from_str(&pr).unwrap_or(Json::Null), author.as_deref()).await {
            Ok(()) => {
                let _ = store.with_conn(|c| c.execute("UPDATE github_drafts SET done = 1, attempts = attempts + 1, next_ms = NULL, error = NULL WHERE issue_id = ?1", [&issue_id]));
                n += 1;
            }
            Err(e) => {
                tracing::warn!("AI draft for {issue_id} failed: {e}");
                let now = store.now_ms();
                let _ = store.with_conn(|c| -> rusqlite::Result<()> {
                    let tries: i64 = c.query_row("SELECT attempts + 1 FROM github_drafts WHERE issue_id = ?1", [&issue_id], |r| r.get(0))?;
                    let (done, next) = if tries >= DRAFT_ATTEMPTS { (1, None) } else { (0, Some(now + backoff_ms(tries))) };
                    c.execute("UPDATE github_drafts SET done = ?2, attempts = ?3, next_ms = ?4, error = ?5 WHERE issue_id = ?1", params![issue_id, done, tries, next, e])?;
                    Ok(())
                });
            }
        }
    }
    n
}

const DRAFT_SYSTEM: &str = "You file issues in an issue tracker from a pull request. Answer with one JSON object and nothing else: \
{\"title\": short imperative title, \"description\": a few sentences in Markdown on what changes and why, \
\"labels\": [label names], \"project\": project name or null, \"milestone\": milestone name or null}. \
Pick labels, the project and the milestone only from the lists you are given, and only when they clearly fit.";

/// Ask the workspace's model to write the issue's title, description, labels, project and
/// milestone from the pull request, and apply what it picked that exists.
async fn draft(store: &Store, issue_id: &str, pr: &Json, author: Option<&str>) -> Result<(), String> {
    let (team_id, labels, projects) = store
        .with_conn(|c| -> rusqlite::Result<_> {
            let team_id: String = c.query_row("SELECT team_id FROM issues WHERE id = ?1", [issue_id], |r| r.get(0))?;
            let labels: Vec<(String, String)> = c
                .prepare("SELECT id, name FROM labels WHERE (team_id = ?1 OR team_id IS NULL) AND archived_at IS NULL AND COALESCE(is_group, 0) = 0 ORDER BY name")?
                .query_map([&team_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let projects: Vec<(String, String)> = c
                .prepare("SELECT p.id, p.name FROM projects p, json_each(p.team_ids) t WHERE t.value = ?1 AND p.deleted_at IS NULL AND p.archived_at IS NULL AND p.status NOT IN ('completed', 'canceled') ORDER BY p.name")?
                .query_map([&team_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let mut with_ms = vec![];
            for (id, name) in projects {
                let ms: Vec<(String, String)> = c.prepare("SELECT id, name FROM milestones WHERE project_id = ?1 ORDER BY sort_order, name")?.query_map([&id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
                with_ms.push((id, name, ms));
            }
            Ok((team_id, labels, with_ms))
        })
        .map_err(|e| e.to_string())?;
    let project_lines: Vec<String> = projects.iter().map(|(_, name, ms)| format!("- {name} (milestones: {})", if ms.is_empty() { "none".into() } else { ms.iter().map(|m| m.1.clone()).collect::<Vec<_>>().join(", ") })).collect();
    let prompt = format!(
        "Pull request {repo} #{number}: {title}\nBranch: {branch}\n\nDescription:\n{body}\n\nLabels you may use: {labels}\nProjects you may use:\n{projects}",
        repo = s(pr, "repo"),
        number = pr["number"],
        title = s(pr, "title"),
        branch = s(pr, "branch"),
        body = s(pr, "body"),
        labels = if labels.is_empty() { "none".into() } else { labels.iter().map(|l| l.1.clone()).collect::<Vec<_>>().join(", ") },
        projects = if project_lines.is_empty() { "none".into() } else { project_lines.join("\n") },
    );
    let run = crate::ai::gateway::Run {
        user_id: author.unwrap_or(crate::github::GITHUB_USER_ID).to_string(),
        team_id: Some(team_id),
        issue_id: Some(issue_id.to_string()),
        feature: "github_draft".into(),
        system: Some(DRAFT_SYSTEM.into()),
        prompt,
        ..Default::default()
    };
    let outcome = crate::ai::gateway::start(store, run).await.map_err(|e| format!("{e:?}"))?;
    let d = json_in(&outcome.text).ok_or("the model did not answer with JSON")?;
    let mut data = Map::new();
    if let Some(t) = d["title"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
        data.insert("title".into(), json!(t.chars().take(250).collect::<String>()));
    }
    let link = format!("Filed from pull request [{} #{}]({}).", s(pr, "repo"), pr["number"], s(pr, "url"));
    if let Some(desc) = d["description"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
        data.insert("description".into(), json!(format!("{desc}\n\n{link}")));
    }
    let picked: Vec<String> = d["labels"].as_array().into_iter().flatten().filter_map(Json::as_str).filter_map(|n| labels.iter().find(|l| l.1.eq_ignore_ascii_case(n)).map(|l| l.0.clone())).collect();
    if !picked.is_empty() {
        data.insert("label_ids".into(), json!(picked));
    }
    if let Some((pid, _, ms)) = d["project"].as_str().and_then(|n| projects.iter().find(|p| p.1.eq_ignore_ascii_case(n))) {
        data.insert("project_id".into(), json!(pid));
        if let Some(m) = d["milestone"].as_str().and_then(|n| ms.iter().find(|m| m.1.eq_ignore_ascii_case(n))) {
            data.insert("milestone_id".into(), json!(m.0));
        }
    }
    if data.is_empty() {
        return Ok(());
    }
    let m = Mutation { mutation_id: None, entity: "issues".into(), id: issue_id.into(), kind: "update".into(), data };
    let sent = match author {
        Some(a) => store.mutate_connector(a, PROVIDER, std::slice::from_ref(&m)).is_ok(),
        None => false,
    };
    if !sent {
        store.mutate_connector(crate::github::GITHUB_USER_ID, PROVIDER, &[m]).map_err(|e| e.message)?;
    }
    Ok(())
}

/// Run the background work whenever ops arrive, and every minute (retries with backoff).
pub fn spawn(store: Arc<Store>, public_url: String) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    start(&store);
    // Work a restart cut short is waiting again (a linkback being posted, a draft being written).
    let _ = store.with_conn(|c| c.execute_batch("UPDATE github_linkbacks SET sending = 0 WHERE sending = 1; UPDATE github_drafts SET done = 0 WHERE done = 2;"));
    tokio::spawn(async move {
        loop {
            dispatch_pending(&store, &public_url).await;
            // After every write, and every minute for retries that come due (linkbacks, drafts).
            tokio::select! {
                r = rx.recv() => {
                    if matches!(r, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        return;
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(60)) => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linkbacks_hide_private_titles() {
        let b = linkback_body("TNG-1", "Resume sync", "Line one\nLine two", "https://t.example/issue/TNG-1", false);
        assert_eq!(b, "[TNG-1 Resume sync](https://t.example/issue/TNG-1)\n\n> Line one\n> Line two");
        let p = linkback_body("SEC-1", "Secret", "Plan", "https://t.example/issue/SEC-1", true);
        assert!(p.starts_with("[SEC-1](https://t.example/issue/SEC-1)") && !p.contains("Secret") && !p.contains("Plan"));
    }

    #[test]
    fn paths_and_repos_are_plain() {
        assert!(valid_repo("tangent-dev/tangent.app"));
        assert!(!valid_repo("a/b/c") && !valid_repo("../x") && !valid_repo("a/.."));
        assert!(valid_path("src/main.rs") && valid_path("release/v1.2"));
        assert!(!valid_path("../etc") && !valid_path("/abs") && !valid_path("a//b") && !valid_path("a b"));
    }

    #[test]
    fn json_in_finds_the_object() {
        assert_eq!(json_in("Sure:\n```json\n{\"title\": \"x\"}\n```"), Some(json!({"title": "x"})));
        assert_eq!(json_in("no"), None);
    }
}
