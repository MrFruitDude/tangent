//! External MCP connectors for the agent and automations (AI-51 to AI-56, AUTO-23 to AUTO-25).
//!
//! The agent calls tools on remote MCP servers (`mcp_client.rs`) for the person it works for, in
//! chats, in answers it writes in comments and descriptions, in Slack asks and in automations.
//!
//! - **Workspace policy** (Settings › Administration › MCP connectors, admins, AI-52): **Enable
//!   connectors** (`mcp_connectors_enabled`, off by default) and **Manage connectors**:
//!   `all` (any connector) or `directory` (only connectors in the workspace's directory; a
//!   person's own or a team's connector must then match a directory entry's URL). The
//!   **connector directory** is the workspace's list (`scope = workspace`), added from the
//!   built-in catalog or by URL. Adding one connects nobody's account.
//! - **Connectors** (`mcp_connectors`): a URL, a name and how people sign in: `oauth`
//!   (automatic: discovery and dynamic client registration, per the MCP authorization spec),
//!   `custom_oauth` (an OAuth client ID and secret given when the connector is added, sealed at
//!   rest) or `headers` (each person gives their own headers, e.g. an API key). A connector
//!   is the workspace's (directory), one person's (`personal`, added from Agent
//!   personalization, AI-55) or a team's (`team`, shared from the team's settings by whoever
//!   manages its agent skills, AI-56).
//! - **Accounts** (`mcp_accounts`, AI-53): each person connects their own account to a
//!   connector; credentials (tokens, refresh tokens, headers) are sealed with the server's key,
//!   bound to the row. The tools the server listed are kept with the account (AI-54) and listed
//!   again on request.
//! - **The agent** gets every tool of every connector the person has connected, allowed by the
//!   policy, named `<connector>__<tool>`; a call runs with that person's account. An app's
//!   narrowed chat (`start_chat_limited`) gets none.
//! - **Automations** (AUTO-23 to AUTO-25) attach connectors in `capabilities.connectors`:
//!   `[{id, tools (null: all), auto_approve, approved_tools}]`. Runs use the owner's account
//!   (the person who configured it: changing capabilities makes you the owner). A call that
//!   is not auto-approved waits as an approval on the run (`mcp_tool_approvals`); the run
//!   finishes as `needs_approval`, and when its owner approves or denies every pending call the
//!   approved calls run and the run continues with their results (`automations/runs.rs`).
//! - Outbound calls go through `outbound::guard` with pinned clients, no redirects and errors
//!   by status only.

use super::mcp_client::{self, Auth, ClientError, ServerInfo};
use super::{St, body_json, refused};
use crate::Store;
use crate::auth::{error, internal};
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, body::Bytes};
use base64::Engine;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json_, json};
use sha2::Digest;
use std::time::Duration;

pub const MODES: &[&str] = &["all", "directory"];
pub const AUTH_KINDS: &[&str] = &["oauth", "custom_oauth", "headers"];
pub const SCOPES: &[&str] = &["workspace", "personal", "team"];
pub const CALLBACK_PATH: &str = "/api/agent/connectors/callback";
/// A sign-in must come back within this long.
const STATE_TTL_MS: i64 = 10 * 60 * 1000;
/// Connector tools offered in one turn, at most.
pub const MAX_OFFERED: usize = 80;
/// Connectors one automation may attach.
pub const MAX_PER_AUTOMATION: usize = 10;
const MAX_NAME: usize = 60;
const MAX_HEADERS: usize = 8;
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

/// Well-known MCP servers the add picker offers (name, URL, what it does). Their vendors publish
/// these addresses; anything else is added by URL.
pub const CATALOG: &[(&str, &str, &str, &str)] = &[
    ("appdeploy", "AppDeploy", "https://api-v2.appdeploy.ai/mcp", "Build and publish web apps at a public URL"),
    ("github", "GitHub", "https://api.githubcopilot.com/mcp/", "Repositories, pull requests and code search"),
    ("intercom", "Intercom", "https://mcp.intercom.com/mcp", "Conversations and customer notes"),
    ("mixpanel", "Mixpanel", "https://mcp.mixpanel.com/mcp", "Product analytics: funnels, retention, dashboards, experiments (US)"),
    ("mixpanel-eu", "Mixpanel (EU)", "https://mcp-eu.mixpanel.com/mcp", "Product analytics in Mixpanel's EU region"),
    ("mixpanel-in", "Mixpanel (India)", "https://mcp-in.mixpanel.com/mcp", "Product analytics in Mixpanel's India region"),
    ("myeline", "Myeline", "https://cortex.myeline.si/mcp", "Find approved memories with sources and propose new facts for review"),
    ("notion", "Notion", "https://mcp.notion.com/mcp", "Search and write pages and databases"),
    ("paper", "Paper", "https://mcp.paper.design", "Design files: read issues into artboards and write HTML designs"),
    ("posthog", "PostHog", "https://mcp.posthog.com/mcp", "Product analytics, feature flags and errors"),
    ("segwise", "Segwise", "https://mcp.segwise.ai/mcp", "Ad creative analytics and ad generation"),
    ("sentry", "Sentry", "https://mcp.sentry.dev/mcp", "Errors, issues and traces"),
    ("stripe", "Stripe", "https://mcp.stripe.com", "Customers, payments and subscriptions"),
];

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS mcp_connectors (
            id TEXT PRIMARY KEY, name TEXT NOT NULL, url TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',
            auth TEXT NOT NULL DEFAULT 'oauth', client_id TEXT, client_secret TEXT, scope TEXT NOT NULL,
            team_id TEXT, owner_id TEXT NOT NULL, catalog_key TEXT, created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS mcp_connectors_owner ON mcp_connectors (owner_id);
         CREATE TABLE IF NOT EXISTS mcp_accounts (
            id TEXT PRIMARY KEY, connector_id TEXT NOT NULL REFERENCES mcp_connectors(id) ON DELETE CASCADE,
            user_id TEXT NOT NULL, sealed TEXT, status TEXT NOT NULL DEFAULT 'connected', tools TEXT NOT NULL DEFAULT '[]',
            server_name TEXT, last_error TEXT, created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL,
            UNIQUE (connector_id, user_id));
         CREATE TABLE IF NOT EXISTS mcp_oauth_states (
            state TEXT PRIMARY KEY, user_id TEXT NOT NULL, connector_id TEXT NOT NULL, sealed TEXT NOT NULL, created_ms INTEGER NOT NULL,
            stage TEXT NOT NULL DEFAULT 'state', browser_hash TEXT);
         CREATE TABLE IF NOT EXISTS mcp_tool_approvals (
            id TEXT PRIMARY KEY, run_id TEXT NOT NULL, automation_id TEXT NOT NULL, user_id TEXT NOT NULL,
            connector_id TEXT NOT NULL, tool TEXT NOT NULL, exposed TEXT NOT NULL, args TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending', result TEXT, decided_by TEXT, created_ms INTEGER NOT NULL, decided_ms INTEGER);
         CREATE INDEX IF NOT EXISTS mcp_tool_approvals_run ON mcp_tool_approvals (run_id);",
    )?;
    // Sign-ins in progress are now hashed and tied to a browser; older ones (at most ten
    // minutes old) are dropped rather than converted.
    let has_stage: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('mcp_oauth_states') WHERE name = 'stage'", [], |r| r.get(0))?;
    if has_stage == 0 {
        conn.execute_batch("DELETE FROM mcp_oauth_states; ALTER TABLE mcp_oauth_states ADD COLUMN stage TEXT NOT NULL DEFAULT 'state'; ALTER TABLE mcp_oauth_states ADD COLUMN browser_hash TEXT;")?;
    }
    Ok(())
}

// ---- policy (AI-52) -------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Policy {
    pub enabled: bool,
    pub mode: String,
}

pub fn policy(c: &Connection) -> Policy {
    let s = |k: &str| crate::audit::setting(c, k).ok().flatten();
    Policy { enabled: s("mcp_connectors_enabled").as_deref() == Some("1"), mode: s("mcp_connectors_mode").filter(|m| MODES.contains(&m.as_str())).unwrap_or_else(|| "all".into()) }
}

/// A URL as compared against the directory: scheme and host lower-cased, no trailing slash,
/// query or fragment.
pub fn normalize_url(url: &str) -> String {
    match reqwest::Url::parse(url.trim()) {
        Ok(u) => format!("{}://{}{}{}", u.scheme(), u.host_str().unwrap_or_default().to_ascii_lowercase(), u.port().map(|p| format!(":{p}")).unwrap_or_default(), u.path().trim_end_matches('/')),
        Err(_) => url.trim().trim_end_matches('/').to_string(),
    }
}

// ---- connectors ------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Connector {
    pub id: String,
    pub name: String,
    pub url: String,
    pub description: String,
    pub auth: String,
    pub client_id: Option<String>,
    pub has_secret: bool,
    pub scope: String,
    pub team_id: Option<String>,
    pub owner_id: String,
    pub catalog_key: Option<String>,
}

const COLUMNS: &str = "id, name, url, description, auth, client_id, client_secret IS NOT NULL, scope, team_id, owner_id, catalog_key";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Connector> {
    Ok(Connector {
        id: r.get(0)?,
        name: r.get(1)?,
        url: r.get(2)?,
        description: r.get(3)?,
        auth: r.get(4)?,
        client_id: r.get(5)?,
        has_secret: r.get(6)?,
        scope: r.get(7)?,
        team_id: r.get(8)?,
        owner_id: r.get(9)?,
        catalog_key: r.get(10)?,
    })
}

pub fn by_id(c: &Connection, id: &str) -> rusqlite::Result<Option<Connector>> {
    c.query_row(&format!("SELECT {COLUMNS} FROM mcp_connectors WHERE id = ?1"), [id], row).optional()
}

fn member_teams(c: &Connection, user: &str) -> rusqlite::Result<Vec<String>> {
    c.prepare("SELECT tm.team_id FROM team_members tm JOIN teams t ON t.id = tm.team_id WHERE tm.user_id = ?1 AND t.deleted_at IS NULL AND t.retired_at IS NULL")?
        .query_map([user], |r| r.get(0))?
        .collect()
}

/// The workspace directory's URLs (normalized).
fn directory_urls(c: &Connection) -> rusqlite::Result<Vec<String>> {
    Ok(c.prepare("SELECT url FROM mcp_connectors WHERE scope = 'workspace'")?.query_map([], |r| r.get::<_, String>(0))?.filter_map(Result::ok).map(|u| normalize_url(&u)).collect())
}

/// Whether the workspace policy lets `url` be used (directory entries always, once enabled).
pub fn url_allowed(c: &Connection, url: &str) -> rusqlite::Result<bool> {
    let p = policy(c);
    Ok(p.enabled && (p.mode == "all" || directory_urls(c)?.contains(&normalize_url(url))))
}

/// Whether the policy lets `k` be used right now.
pub fn allowed(c: &Connection, k: &Connector) -> rusqlite::Result<bool> {
    if k.scope == "workspace" {
        return Ok(policy(c).enabled);
    }
    url_allowed(c, &k.url)
}

/// Every connector `user` may connect and use: the directory, their own, their teams'.
pub fn visible(c: &Connection, user: &str) -> rusqlite::Result<Vec<Connector>> {
    let mut out: Vec<Connector> = c
        .prepare(&format!("SELECT {COLUMNS} FROM mcp_connectors WHERE scope = 'workspace' OR (scope = 'personal' AND owner_id = ?1) ORDER BY scope = 'personal', lower(name)"))?
        .query_map([user], row)?
        .collect::<rusqlite::Result<_>>()?;
    for t in member_teams(c, user)? {
        out.extend(c.prepare(&format!("SELECT {COLUMNS} FROM mcp_connectors WHERE scope = 'team' AND team_id = ?1 ORDER BY lower(name)"))?.query_map([&t], row)?.collect::<rusqlite::Result<Vec<_>>>()?);
    }
    Ok(out)
}

fn may_see(c: &Connection, user: &str, k: &Connector) -> rusqlite::Result<bool> {
    Ok(match k.scope.as_str() {
        "workspace" => true,
        "personal" => k.owner_id == user,
        _ => k.team_id.as_deref().is_some_and(|t| crate::access::is_team_member(c, t, user).unwrap_or(false)),
    })
}

/// Whether `user` may use `k` now: an active person who isn't kept from the agent, who sees it,
/// and the policy allows it.
pub fn may_use(c: &Connection, user: &str, k: &Connector) -> rusqlite::Result<bool> {
    Ok(super::refusal(c, user).is_none() && may_see(c, user, k)? && allowed(c, k)?)
}

/// Whether `user` may rename or remove `k`.
pub fn may_edit(c: &Connection, user: &str, k: &Connector) -> rusqlite::Result<bool> {
    let admin = crate::auth::role_of(c, user)?.as_deref().is_some_and(crate::access::is_admin_role);
    Ok(match k.scope.as_str() {
        "workspace" => admin,
        "personal" => k.owner_id == user,
        _ => k.team_id.as_deref().is_some_and(|t| super::skills::may_manage_team(c, user, t).unwrap_or(false)),
    })
}

// ---- accounts (AI-53, AI-54) -------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Account {
    pub id: String,
    pub status: String,
    pub tools: Vec<Json_>,
    pub server_name: Option<String>,
    pub last_error: Option<String>,
    pub connected_ms: i64,
}

pub fn account(c: &Connection, connector: &str, user: &str) -> rusqlite::Result<Option<Account>> {
    c.query_row("SELECT id, status, tools, server_name, last_error, created_ms FROM mcp_accounts WHERE connector_id = ?1 AND user_id = ?2", params![connector, user], |r| {
        Ok(Account {
            id: r.get(0)?,
            status: r.get(1)?,
            tools: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
            server_name: r.get(3)?,
            last_error: r.get(4)?,
            connected_ms: r.get(5)?,
        })
    })
    .optional()
}

fn seal_json(store: &Store, row_id: &str, v: &Json_) -> Result<String, String> {
    let key = crate::connections::key(store).map_err(|e| e.to_string())?;
    crate::connections::seal(&key, row_id, v.to_string().as_bytes()).map_err(|e| e.to_string())
}

fn open_json(store: &Store, row_id: &str, sealed: &str) -> Result<Json_, String> {
    let key = crate::connections::key(store).map_err(|e| e.to_string())?;
    let plain = crate::connections::open_sealed(&key, row_id, sealed).map_err(|e| e.to_string())?;
    serde_json::from_slice(&plain).map_err(|e| e.to_string())
}

fn account_creds(store: &Store, account_id: &str) -> Result<Json_, String> {
    let sealed: Option<String> = store.with_conn(|c| c.query_row("SELECT sealed FROM mcp_accounts WHERE id = ?1", [account_id], |r| r.get(0)).optional()).map_err(|e| e.to_string())?.flatten();
    match sealed {
        Some(s) => open_json(store, account_id, &s),
        None => Ok(json!({})),
    }
}

/// Keep only what a tool listing needs from each tool (name, title, description, input schema).
fn trim_tools(tools: &[Json_]) -> Vec<Json_> {
    tools
        .iter()
        .take(200)
        .map(|t| {
            json!({
                "name": crate::agent::tools::clip(t["name"].as_str().unwrap_or_default(), 120),
                "title": t["title"].as_str().or_else(|| t["annotations"]["title"].as_str()).map(|s| crate::agent::tools::clip(s, 120)),
                "description": crate::agent::tools::clip(t["description"].as_str().unwrap_or_default(), 1000),
                "inputSchema": if t["inputSchema"].is_object() { t["inputSchema"].clone() } else { json!({"type": "object"}) },
                "readOnly": t["annotations"]["readOnlyHint"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

/// Save (or replace) `user`'s account on `connector` with `creds` and the tools just listed.
fn save_account(store: &Store, connector: &str, user: &str, creds: &Json_, info: &ServerInfo, tools: &[Json_]) -> Result<String, String> {
    let now = store.now_ms();
    let existing: Option<String> = store.with_conn(|c| c.query_row("SELECT id FROM mcp_accounts WHERE connector_id = ?1 AND user_id = ?2", params![connector, user], |r| r.get(0)).optional()).map_err(|e| e.to_string())?;
    let id = existing.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let sealed = if creds.as_object().is_some_and(|o| !o.is_empty()) { Some(seal_json(store, &id, creds)?) } else { None };
    let server_name = info.title.clone().or_else(|| (!info.name.is_empty()).then(|| info.name.clone()));
    let tools = json!(trim_tools(tools)).to_string();
    store
        .with_conn(|c| match existing {
            Some(_) => c.execute(
                "UPDATE mcp_accounts SET sealed = ?2, status = 'connected', tools = ?3, server_name = ?4, last_error = NULL, created_ms = ?5, updated_ms = ?5 WHERE id = ?1",
                params![id, sealed, tools, server_name, now],
            ),
            None => c.execute(
                "INSERT INTO mcp_accounts (id, connector_id, user_id, sealed, status, tools, server_name, created_ms, updated_ms) VALUES (?1, ?2, ?3, ?4, 'connected', ?5, ?6, ?7, ?7)",
                params![id, connector, user, sealed, tools, server_name, now],
            ),
        })
        .map_err(|e| e.to_string())?;
    Ok(id)
}

fn mark_account(store: &Store, account_id: &str, status: &str, error: Option<&str>) {
    let now = store.now_ms();
    let _ = store.with_conn(|c| c.execute("UPDATE mcp_accounts SET status = ?2, last_error = ?3, updated_ms = ?4 WHERE id = ?1", params![account_id, status, error, now]));
}

// ---- outbound helpers -------------------------------------------------------------------------------

async fn client_for(store: &Store, url: &str) -> Result<reqwest::Client, String> {
    let (host, addr) = crate::outbound::guard(store, url).await.map_err(|e| e.0)?;
    Ok(crate::outbound::pinned_client(&host, addr, HTTP_TIMEOUT))
}

async fn json_reply(res: Result<reqwest::Response, reqwest::Error>) -> Result<Json_, String> {
    let res = res.map_err(|_| "the server could not be reached".to_string())?;
    let status = res.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("the server answered HTTP {status}"));
    }
    let text = res.text().await.map_err(|_| "the server could not be reached".to_string())?;
    if text.len() > 256 * 1024 {
        return Err("the server's answer is too large".into());
    }
    serde_json::from_str(&text).map_err(|_| "the server's answer was not JSON".into())
}

async fn get_json(store: &Store, url: &str) -> Result<Json_, String> {
    let client = client_for(store, url).await?;
    json_reply(client.get(url).header("accept", "application/json").send().await).await
}

async fn post_form(store: &Store, url: &str, form: &[(&str, String)], basic: Option<(&str, &str)>) -> Result<Json_, String> {
    let client = client_for(store, url).await?;
    let mut req = client.post(url).header("content-type", "application/x-www-form-urlencoded").header("accept", "application/json").body(serde_urlencoded::to_string(form).unwrap_or_default());
    if let Some((id, secret)) = basic {
        req = req.basic_auth(id, Some(secret));
    }
    json_reply(req.send().await).await
}

async fn post_json(store: &Store, url: &str, body: &Json_) -> Result<Json_, String> {
    let client = client_for(store, url).await?;
    json_reply(client.post(url).header("content-type", "application/json").header("accept", "application/json").body(body.to_string()).send().await).await
}

// ---- OAuth (the MCP authorization spec, as a client) ----------------------------------------------

/// What discovery found: the authorization server's endpoints and the resource to ask for.
#[derive(Clone, Debug, Default)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    resource: String,
    scope: Option<String>,
}

/// Whether an address from a server's OAuth metadata may be used: `https`, or `http` to a
/// loopback or private host when `allow_private` (`TANGENT_ALLOW_PRIVATE_OUTBOUND=1`). Anything
/// else (`file:`, `javascript:`, custom app schemes, plain http on the internet) is refused.
pub fn endpoint_ok(url: &str, allow_private: bool) -> Result<(), String> {
    let u = reqwest::Url::parse(url.trim()).map_err(|_| "it is not a valid URL".to_string())?;
    let host = u.host_str().filter(|h| !h.is_empty()).ok_or("it has no host")?.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    match u.scheme() {
        "https" => crate::outbound::check_literal(url, allow_private).map_err(|e| e.0),
        "http" => {
            let private = match host.parse::<std::net::IpAddr>() {
                Ok(ip) => !crate::outbound::public_ip(ip),
                Err(_) => host == "localhost" || host.ends_with(".localhost"),
            };
            if allow_private && private { Ok(()) } else { Err("it must start with https://".into()) }
        }
        s => Err(format!("{s}: addresses must start with https://")),
    }
}

fn origin_of(url: &str) -> Option<(String, String)> {
    let u = reqwest::Url::parse(url).ok()?;
    let origin = format!("{}://{}{}", u.scheme(), u.host_str()?, u.port().map(|p| format!(":{p}")).unwrap_or_default());
    Some((origin, u.path().trim_end_matches('/').to_string()))
}

async fn discover(store: &Store, url: &str, resource_metadata: Option<String>) -> Result<Discovery, String> {
    let (origin, path) = origin_of(url).ok_or("the connector URL is not valid")?;
    // Protected resource metadata (RFC 9728): the challenge's URL, else the well-known paths.
    let mut candidates: Vec<String> = resource_metadata.into_iter().collect();
    if !path.is_empty() {
        candidates.push(format!("{origin}/.well-known/oauth-protected-resource{path}"));
    }
    candidates.push(format!("{origin}/.well-known/oauth-protected-resource"));
    let mut prm = Json_::Null;
    for c in candidates {
        if let Ok(v) = get_json(store, &c).await {
            prm = v;
            break;
        }
    }
    let issuer = prm["authorization_servers"][0].as_str().map(|s| s.trim_end_matches('/').to_string()).unwrap_or_else(|| origin.clone());
    let resource = prm["resource"].as_str().map(str::to_string).unwrap_or_else(|| url.to_string());
    let scope = prm["scopes_supported"].as_array().map(|a| a.iter().filter_map(Json_::as_str).collect::<Vec<_>>().join(" ")).filter(|s| !s.is_empty());
    // Authorization server metadata (RFC 8414), then OpenID discovery.
    let (iorigin, ipath) = origin_of(&issuer).ok_or("the authorization server address is not valid")?;
    let mut tries = vec![];
    if ipath.is_empty() {
        tries.push(format!("{iorigin}/.well-known/oauth-authorization-server"));
        tries.push(format!("{iorigin}/.well-known/openid-configuration"));
    } else {
        tries.push(format!("{iorigin}/.well-known/oauth-authorization-server{ipath}"));
        tries.push(format!("{iorigin}/.well-known/openid-configuration{ipath}"));
        tries.push(format!("{issuer}/.well-known/openid-configuration"));
    }
    let mut asm = Json_::Null;
    for t in tries {
        if let Ok(v) = get_json(store, &t).await
            && v["authorization_endpoint"].is_string()
        {
            asm = v;
            break;
        }
    }
    let (Some(auth), Some(token)) = (asm["authorization_endpoint"].as_str(), asm["token_endpoint"].as_str()) else {
        return Err("the server asks for a sign-in but publishes no OAuth details Tangent can use".into());
    };
    if let Some(methods) = asm["code_challenge_methods_supported"].as_array()
        && !methods.iter().any(|m| m == "S256")
    {
        return Err("the server's sign-in doesn't support PKCE (S256), which Tangent requires".into());
    }
    // Every address the remote metadata names is opened in a browser or called with secrets:
    // https only (http for loopback and private hosts when the operator allows those).
    let allow_private = store.allow_private_outbound();
    let issuer_named = asm["issuer"].as_str().unwrap_or(&issuer).to_string();
    for (what, u) in [("authorization endpoint", Some(auth)), ("token endpoint", Some(token)), ("registration endpoint", asm["registration_endpoint"].as_str()), ("issuer", Some(issuer_named.as_str()))] {
        if let Some(u) = u {
            endpoint_ok(u, allow_private).map_err(|e| format!("the server's {what} is refused: {e}"))?;
        }
    }
    Ok(Discovery {
        issuer: issuer_named,
        authorization_endpoint: auth.to_string(),
        token_endpoint: token.to_string(),
        registration_endpoint: asm["registration_endpoint"].as_str().map(str::to_string),
        resource,
        scope,
    })
}

fn random_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

pub fn redirect_uri(public_url: &str) -> String {
    format!("{}{CALLBACK_PATH}", public_url.trim_end_matches('/'))
}

/// Start a sign-in for `user` on `k`: discovery, client registration (or the connector's own
/// client), PKCE. Returns the page to open.
async fn start_oauth(store: &Store, public_url: &str, user: &str, k: &Connector, resource_metadata: Option<String>) -> Result<String, String> {
    let d = discover(store, &k.url, resource_metadata).await?;
    let redirect = redirect_uri(public_url);
    let (client_id, client_secret) = if k.auth == "custom_oauth" {
        let secret = connector_secret(store, &k.id)?;
        (k.client_id.clone().ok_or("this connector has no OAuth client ID")?, secret)
    } else {
        let reg = d.registration_endpoint.as_deref().ok_or("the server doesn't register clients by itself; add the connector with your own OAuth client ID and secret")?;
        let body = json!({
            "client_name": "Tangent", "redirect_uris": [redirect], "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"],
        });
        let r = post_json(store, reg, &body).await.map_err(|e| format!("registering with the server failed: {e}"))?;
        (r["client_id"].as_str().ok_or("the server's registration answer has no client ID")?.to_string(), r["client_secret"].as_str().map(str::to_string))
    };
    oauth_ticket(store, public_url, user, k, d, client_id, client_secret)
}

// GitHub's hosted MCP service needs a pre-registered client. Pin both OAuth
// endpoints and the resource. A connector name or catalog label alone is never trusted.
fn hosted_github(k: &Connector) -> bool {
    k.auth == "oauth" && matches!(k.url.as_str(), "https://api.githubcopilot.com/mcp/" | "https://api.githubcopilot.com/mcp")
}

pub(crate) fn github_ticket(store: &Store, base: &str, user: &str, id: &str) -> Result<String, String> {
    let k = store.with_conn(|c| by_id(c, id)).ok().flatten().ok_or("Unknown connector")?;
    if !hosted_github(&k) || !store.with_conn(|c| may_use(c, user, &k)).unwrap_or(false) {
        return Err("GitHub connector is unavailable".into());
    }
    let Some(gh) = crate::github_app::oauth_client(store) else {
        return crate::account::github_setup::for_connector(store, base, user, id);
    };
    let discovery = Discovery {
        issuer: "https://github.com".into(),
        authorization_endpoint: "https://github.com/login/oauth/authorize".into(),
        token_endpoint: "https://github.com/login/oauth/access_token".into(),
        resource: k.url.clone(),
        ..Default::default()
    };
    oauth_ticket(store, base, user, &k, discovery, gh.client_id, Some(gh.client_secret))
}

fn oauth_ticket(store: &Store, public_url: &str, user: &str, k: &Connector, d: Discovery, client_id: String, client_secret: Option<String>) -> Result<String, String> {
    let redirect = redirect_uri(public_url);
    let verifier = random_token();
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    let mut q: Vec<(String, String)> = vec![
        ("response_type".into(), "code".into()),
        ("client_id".into(), client_id.clone()),
        ("redirect_uri".into(), redirect),
        ("code_challenge".into(), challenge),
        ("code_challenge_method".into(), "S256".into()),
        ("resource".into(), d.resource.clone()),
    ];
    if let Some(s) = d.scope {
        q.push(("scope".into(), s));
    }
    let pending = json!({
        "verifier": verifier, "client_id": client_id, "client_secret": client_secret, "token_endpoint": d.token_endpoint,
        "issuer": d.issuer, "resource": d.resource, "authorization_endpoint": d.authorization_endpoint, "authorize_query": q,
    });
    // A ticket for the browser, not the provider's page: the start page (`begin`) works once,
    // names the Tangent account, and ties the sign-in to the browser that opens it.
    let ticket = random_token();
    let key = crate::store::hash_token(&ticket);
    let sealed = seal_json(store, &key, &pending)?;
    let now = store.now_ms();
    store
        .with_conn(|c| -> rusqlite::Result<()> {
            c.execute("DELETE FROM mcp_oauth_states WHERE created_ms < ?1 OR (user_id = ?2 AND connector_id = ?3)", params![now - STATE_TTL_MS, user, k.id])?;
            c.execute(
                "INSERT INTO mcp_oauth_states (state, user_id, connector_id, sealed, created_ms, stage) VALUES (?1, ?2, ?3, ?4, ?5, 'ticket')",
                params![key, user, k.id, sealed, now],
            )?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    Ok(format!("{}{BEGIN_PATH}?{}", public_url.trim_end_matches('/'), serde_urlencoded::to_string([("ticket", ticket.as_str())]).unwrap_or_default()))
}

pub const BEGIN_PATH: &str = "/api/agent/connectors/begin";
const COOKIE_PATH: &str = "/api/agent/connectors";

/// The cookie that ties one sign-in to its browser. Named per sign-in, so connecting two
/// connectors at once in one browser works.
fn browser_cookie_name(state: &str) -> String {
    format!("tangent_mcp_{}", &crate::store::hash_token(state)[..16])
}

fn read_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(&format!("{name}=")).map(str::to_string))
        .filter(|v| !v.is_empty())
}

/// `GET /api/agent/connectors/begin?ticket`: the page Tangent's app opens in the browser. The
/// ticket works once. This browser gets an HttpOnly cookie the callback must see, and the page
/// names the Tangent account, so nobody links their account to someone else's by following
/// a link they were sent.
async fn begin(State(st): State<St>, Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let ticket = q.get("ticket").cloned().unwrap_or_default();
    let now = st.store.now_ms();
    let state = random_token();
    let browser = random_token();
    let skey = crate::store::hash_token(&state);
    let claimed = st.store.with_conn(|c| -> rusqlite::Result<Option<(String, String, String, Option<String>, String)>> {
        let tx = c.unchecked_transaction()?;
        let row: Option<(String, String, String, i64)> = tx
            .query_row(
                "DELETE FROM mcp_oauth_states WHERE state = ?1 AND stage = 'ticket' RETURNING user_id, connector_id, sealed, created_ms",
                [crate::store::hash_token(&ticket)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((user, connector, sealed, created)) = row else { return Ok(None) };
        if now - created > STATE_TTL_MS {
            tx.commit()?;
            return Ok(None);
        }
        let (name, email): (String, Option<String>) = tx.query_row("SELECT name, email FROM users WHERE id = ?1", [&user], |r| Ok((r.get(0)?, r.get(1)?)))?;
        tx.commit()?;
        Ok(Some((user, connector, sealed, email, name)))
    });
    let (user, connector, sealed, email, name) = match claimed {
        Ok(Some(v)) => v,
        Ok(None) => return page("This link can't be used", "It expired or was already used. Start connecting again from Tangent."),
        Err(e) => return internal(e),
    };
    let pending = match open_json(&st.store, &crate::store::hash_token(&ticket), &sealed) {
        Ok(p) => p,
        Err(e) => return internal(e),
    };
    let resealed = match seal_json(&st.store, &skey, &pending) {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let saved = st.store.with_conn(|c| {
        c.execute(
            "INSERT INTO mcp_oauth_states (state, user_id, connector_id, sealed, created_ms, stage, browser_hash) VALUES (?1, ?2, ?3, ?4, ?5, 'state', ?6)",
            params![skey, user, connector, resealed, now, crate::store::hash_token(&browser)],
        )
    });
    if let Err(e) = saved {
        return internal(e);
    }
    let k = st.store.with_conn(|c| by_id(c, &connector)).ok().flatten();
    let mut query: Vec<(String, String)> = serde_json::from_value(pending["authorize_query"].clone()).unwrap_or_default();
    query.push(("state".into(), state.clone()));
    let endpoint = pending["authorization_endpoint"].as_str().unwrap_or_default();
    // Checked again here: this address goes into a link in the person's browser.
    if let Err(e) = endpoint_ok(endpoint, st.store.allow_private_outbound()) {
        return page("Sign-in failed", &format!("The server's sign-in page is refused: {e}."));
    }
    let sep = if endpoint.contains('?') { '&' } else { '?' };
    let authorize = format!("{endpoint}{sep}{}", serde_urlencoded::to_string(&query).unwrap_or_default());
    let esc = crate::compat::oauth::escape;
    let who = match email {
        Some(e) => format!("{} ({})", esc(&name), esc(&e)),
        None => esc(&name),
    };
    let (kname, host) = k.map(|k| (k.name.clone(), reqwest::Url::parse(&k.url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default())).unwrap_or_default();
    let html = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'><title>Connect {k}</title>\
         <body style='font:15px -apple-system,system-ui,sans-serif;max-width:480px;margin:80px auto;padding:0 16px;color:#222'>\
         <h1 style='font-size:20px'>Connect {k}</h1>\
         <p>You are connecting your {k} account ({h}) to the Tangent account <strong>{who}</strong>. The agent will use it for that person.</p>\
         <p>If that isn't you, or you didn't start this from Tangent, close this page.</p>\
         <p><a data-continue href=\"{a}\" style='display:inline-block;padding:8px 14px;border-radius:6px;background:#222;color:#fff;text-decoration:none'>Continue to {k}</a></p></body>",
        k = esc(&kname),
        h = esc(&host),
        a = esc(&authorize),
    );
    let secure = if st.public_url.starts_with("https://") { "; Secure" } else { "" };
    let cookie = format!("{}={browser}; Path={COOKIE_PATH}; HttpOnly; SameSite=Lax; Max-Age={}{secure}", browser_cookie_name(&state), STATE_TTL_MS / 1000);
    let mut res = ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], html).into_response();
    if let Ok(v) = axum::http::HeaderValue::from_str(&cookie) {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    res
}

fn connector_secret(store: &Store, id: &str) -> Result<Option<String>, String> {
    let sealed: Option<String> = store.with_conn(|c| c.query_row("SELECT client_secret FROM mcp_connectors WHERE id = ?1", [id], |r| r.get(0)).optional()).map_err(|e| e.to_string())?.flatten();
    match sealed {
        Some(s) => Ok(open_json(store, id, &s)?["secret"].as_str().map(str::to_string)),
        None => Ok(None),
    }
}

/// Token request (`authorization_code` or `refresh_token`): new credentials.
async fn token_request(store: &Store, pending: &Json_, mut form: Vec<(&str, String)>) -> Result<Json_, String> {
    let endpoint = pending["token_endpoint"].as_str().ok_or("no token endpoint")?.to_string();
    let client_id = pending["client_id"].as_str().unwrap_or_default().to_string();
    let secret = pending["client_secret"].as_str().map(str::to_string);
    if let Some(r) = pending["resource"].as_str() {
        form.push(("resource", r.to_string()));
    }
    form.push(("client_id", client_id.clone()));
    if let Some(s) = &secret {
        form.push(("client_secret", s.clone()));
    }
    let t = post_form(store, &endpoint, &form, None).await?;
    let access = t["access_token"].as_str().ok_or("the token answer has no access token")?;
    let expires = t["expires_in"].as_i64().map(|s| store.now_ms() + s * 1000);
    Ok(json!({
        "access_token": access,
        "refresh_token": t["refresh_token"].as_str().or(pending["refresh_token"].as_str()),
        "expires_at_ms": expires,
        "token_endpoint": endpoint, "client_id": client_id, "client_secret": secret, "resource": pending["resource"],
    }))
}

/// The OAuth return: exchange the code, list the tools, keep the account.
/// Claim a sign-in in progress: only the browser that opened its start page (its cookie
/// matches) can, and only once.
fn claim_state(store: &Store, state: &str, browser: Option<&str>) -> Result<Option<(String, String, String, i64)>, String> {
    let Some(browser) = browser else { return Ok(None) };
    store
        .with_conn(|c| {
            c.query_row(
                "DELETE FROM mcp_oauth_states WHERE state = ?1 AND stage = 'state' AND browser_hash = ?2 RETURNING user_id, connector_id, sealed, created_ms",
                params![crate::store::hash_token(state), crate::store::hash_token(browser)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
        })
        .map_err(|e| e.to_string())
}

async fn finish_oauth(store: &Store, public_url: &str, state: &str, browser: Option<&str>, code: &str, iss: Option<&str>) -> Result<Connector, String> {
    let Some((user, connector, sealed, created)) = claim_state(store, state, browser)? else {
        return Err("This sign-in link is unknown, was already used, or was started in another browser. Nothing was connected. Start again from Tangent and finish in the browser it opens.".into());
    };
    if store.now_ms() - created > STATE_TTL_MS {
        return Err("This sign-in took too long. Start again from Tangent.".into());
    }
    let pending = open_json(store, &crate::store::hash_token(state), &sealed)?;
    // RFC 9207: when the server names itself, it must be the one we started with.
    if let Some(i) = iss
        && pending["issuer"].as_str().is_some_and(|want| want.trim_end_matches('/') != i.trim_end_matches('/'))
    {
        return Err("The sign-in came back from a different server than it started with, so Tangent ignored it.".into());
    }
    let k = store.with_conn(|c| by_id(c, &connector)).map_err(|e| e.to_string())?.ok_or("That connector was removed.")?;
    if !store.with_conn(|c| may_use(c, &user, &k)).map_err(|e| e.to_string())? {
        return Err("Your workspace doesn't allow this connector.".into());
    }
    if pending["token_endpoint"] == "https://github.com/login/oauth/access_token" && pending["resource"].as_str() != Some(k.url.as_str()) {
        return Err("The GitHub connector address changed during sign-in.".into());
    }
    let creds = token_request(store, &pending, vec![("grant_type", "authorization_code".into()), ("code", code.to_string()), ("redirect_uri", redirect_uri(public_url)), ("code_verifier", pending["verifier"].as_str().unwrap_or_default().to_string())])
        .await
        .map_err(|e| format!("Signing in failed: {e}."))?;
    let auth = Auth { bearer: creds["access_token"].as_str().map(str::to_string), headers: vec![] };
    let (info, tools) = mcp_client::list_tools(store, &k.url, &auth).await.map_err(|e| format!("Signed in, but listing the tools failed: {e}."))?;
    save_account(store, &k.id, &user, &creds, &info, &tools)?;
    audit_account(store, &user, &k, "mcp_connector.account_connected");
    Ok(k)
}

fn audit_account(store: &Store, user: &str, k: &Connector, kind: &str) {
    let now = store.now_ms();
    let _ = store.with_conn(|c| crate::audit::log(c, &crate::audit::Origin::default(), now, kind, Some(user), Some(("mcp_connector", &k.id)), json!({ "name": k.name, "scope": k.scope })));
}

/// The headers a person gave, checked: names are header tokens, values have no line breaks.
fn header_list(v: &Json_) -> Result<Vec<(String, String)>, String> {
    let Some(map) = v.as_object() else { return Ok(vec![]) };
    if map.len() > MAX_HEADERS {
        return Err(format!("at most {MAX_HEADERS} headers"));
    }
    let mut out = vec![];
    for (k, v) in map {
        let name = k.trim();
        let value = v.as_str().ok_or("header values must be text")?.trim();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
            return Err(format!("“{name}” isn't a valid header name"));
        }
        if ["host", "content-type", "content-length", "accept", "mcp-session-id", "mcp-protocol-version"].contains(&name.to_ascii_lowercase().as_str()) {
            return Err(format!("Tangent sets the {name} header itself"));
        }
        if value.contains(['\r', '\n']) || value.len() > 4000 {
            return Err(format!("the value of {name} isn't valid"));
        }
        out.push((name.to_string(), value.to_string()));
    }
    Ok(out)
}

/// The credentials of `user`'s account on `k` as request auth, refreshing an expired token.
async fn auth_for(store: &Store, k: &Connector, account_id: &str, force_refresh: bool) -> Result<Auth, String> {
    let mut creds = account_creds(store, account_id)?;
    let headers: Vec<(String, String)> = creds["headers"].as_object().map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect()).unwrap_or_default();
    let expired = creds["expires_at_ms"].as_i64().is_some_and(|e| e <= store.now_ms() + 60_000);
    if (expired || force_refresh) && creds["refresh_token"].is_string() {
        match token_request(store, &creds, vec![("grant_type", "refresh_token".into()), ("refresh_token", creds["refresh_token"].as_str().unwrap_or_default().to_string())]).await {
            Ok(fresh) => {
                let sealed = seal_json(store, account_id, &fresh)?;
                let now = store.now_ms();
                let _ = store.with_conn(|c| c.execute("UPDATE mcp_accounts SET sealed = ?2, status = 'connected', last_error = NULL, updated_ms = ?3 WHERE id = ?1", params![account_id, sealed, now]));
                creds = fresh;
            }
            Err(e) => {
                let m = format!("Sign in to {} again: refreshing the sign-in failed ({e}).", k.name);
                mark_account(store, account_id, "expired", Some(&m));
                return Err(m);
            }
        }
    } else if expired {
        let m = format!("Your {} sign-in expired. Connect it again in Settings › Agent personalization › MCP connectors.", k.name);
        mark_account(store, account_id, "expired", Some(&m));
        return Err(m);
    }
    Ok(Auth { bearer: creds["access_token"].as_str().map(str::to_string), headers })
}

// ---- the agent's side (AI-51) ----------------------------------------------------------------------

/// A connector tool as one turn offers it.
#[derive(Clone, Debug)]
pub struct Exposed {
    /// The name the model calls: `<connector>__<tool>`.
    pub name: String,
    pub connector_id: String,
    pub connector_name: String,
    pub tool: String,
    /// The server marked it read-only (`annotations.readOnlyHint`).
    pub read_only: bool,
    pub spec: Json_,
}

fn slug(s: &str, max: usize) -> String {
    let mut out = String::new();
    for ch in s.trim().chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    let out: String = out.trim_end_matches('_').chars().take(max).collect();
    out.trim_end_matches('_').to_string()
}

/// The name a turn offers a connector tool under: `<prefix>__<tool>`, at most 64 characters
/// (what providers accept). A name that had to be shortened, or that another tool in the turn
/// already has (two names that only differ in case or punctuation), gets a short hash of the
/// connector and the exact tool name, so every offered name is unique and calls the tool it
/// stands for.
fn exposed_name(prefix: &str, connector_id: &str, tool: &str, taken: &std::collections::HashSet<String>) -> String {
    let full = slug(tool, usize::MAX);
    let plain = format!("{prefix}__{full}");
    if plain.chars().count() <= 64 && !taken.contains(&plain) {
        return plain;
    }
    let hash = &crate::store::hash_token(&format!("{connector_id}\n{tool}"))[..8];
    let mut n = 1;
    loop {
        let tag = if n == 1 { hash.to_string() } else { format!("{hash}{n}") };
        let head: String = plain.chars().take(64 - tag.len() - 1).collect();
        let name = format!("{}_{tag}", head.trim_end_matches('_'));
        if !taken.contains(&name) {
            return name;
        }
        n += 1;
    }
}

/// Which tools of a connector a turn offers: all, or only these names.
pub type Selection = Option<Vec<String>>;

/// The connector tools `user` can call now. `only` limits them to some connectors (and tools):
/// an automation's attachments.
pub fn exposed(c: &Connection, user: &str, only: Option<&[(String, Selection)]>) -> rusqlite::Result<Vec<Exposed>> {
    let mut out: Vec<Exposed> = vec![];
    if !policy(c).enabled {
        return Ok(out);
    }
    let candidates: Vec<(Connector, Selection)> = match only {
        Some(list) => list.iter().filter_map(|(id, sel)| by_id(c, id).ok().flatten().map(|k| (k, sel.clone()))).collect(),
        None => visible(c, user)?.into_iter().map(|k| (k, None)).collect(),
    };
    let mut taken: Vec<String> = vec![];
    let mut names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (k, sel) in candidates {
        if !may_use(c, user, &k)? {
            continue;
        }
        let Some(acct) = account(c, &k.id, user)? else { continue };
        if acct.status != "connected" {
            continue;
        }
        let mut prefix = slug(&k.name, 20);
        if prefix.is_empty() {
            prefix = "connector".into();
        }
        let base = prefix.clone();
        let mut n = 2;
        while taken.contains(&prefix) {
            prefix = format!("{base}_{n}");
            n += 1;
        }
        taken.push(prefix.clone());
        for t in &acct.tools {
            let tool = t["name"].as_str().unwrap_or_default();
            if tool.is_empty() || sel.as_ref().is_some_and(|s| !s.iter().any(|x| x == tool)) {
                continue;
            }
            if out.len() >= MAX_OFFERED {
                return Ok(out);
            }
            let name = exposed_name(&prefix, &k.id, tool, &names);
            names.insert(name.clone());
            let description = crate::agent::tools::clip(&format!("[{} MCP connector] {}", k.name, t["description"].as_str().unwrap_or_default()), 1000);
            let schema = if t["inputSchema"].is_object() { t["inputSchema"].clone() } else { json!({"type": "object"}) };
            out.push(Exposed { name: name.clone(), connector_id: k.id.clone(), connector_name: k.name.clone(), tool: tool.to_string(), read_only: t["readOnly"] == json!(true), spec: json!({ "name": name, "description": description, "inputSchema": schema }) });
        }
    }
    Ok(out)
}

/// Run `tool` on connector `connector_id` with `user`'s account.
pub async fn call(store: &Store, user: &str, connector_id: &str, tool: &str, args: &Map<String, Json_>) -> Result<Json_, String> {
    let (k, acct) = store
        .with_conn(|c| -> rusqlite::Result<Option<(Connector, Option<Account>, bool)>> {
            let Some(k) = by_id(c, connector_id)? else { return Ok(None) };
            let a = account(c, &k.id, user)?;
            let ok = may_use(c, user, &k)?;
            Ok(Some((k, a, ok)))
        })
        .map_err(|e| e.to_string())?
        .and_then(|(k, a, ok)| ok.then_some((k, a)))
        .ok_or("that connector isn't available to you (removed, or not allowed by your workspace)")?;
    let acct = acct.filter(|a| a.status == "connected").ok_or_else(|| format!("connect your {} account first in Settings › Agent personalization › MCP connectors", k.name))?;
    let mut auth = auth_for(store, &k, &acct.id, false).await?;
    let mut result = mcp_client::call_tool(store, &k.url, &auth, tool, args).await;
    if matches!(result, Err(ClientError::Unauthorized { .. })) {
        auth = auth_for(store, &k, &acct.id, true).await?;
        result = mcp_client::call_tool(store, &k.url, &auth, tool, args).await;
        if matches!(result, Err(ClientError::Unauthorized { .. })) {
            mark_account(store, &acct.id, "expired", Some("The server asked to sign in again."));
        }
    }
    let r = result.map_err(|e| format!("{} {tool}: {e}", k.name))?;
    let text = mcp_client::result_text(&r);
    if r["isError"] == json!(true) {
        return Err(format!("{} {tool} failed: {}", k.name, crate::agent::tools::clip(&text, 2000)));
    }
    let mut v = json!({ "connector": k.name, "tool": tool, "result": text });
    if !r["structuredContent"].is_null() {
        v["structured"] = r["structuredContent"].clone();
    }
    Ok(v)
}

/// The progress line for a connector call.
pub fn progress_label(e: &Exposed) -> String {
    format!("Using {} · {}", e.connector_name, e.tool)
}

pub fn result_label(result: &Result<Json_, String>) -> String {
    match result {
        Ok(v) => crate::agent::tools::clip(v["result"].as_str().unwrap_or_default().lines().find(|l| !l.trim().is_empty()).unwrap_or("Done"), 80),
        Err(e) => crate::agent::tools::clip(e, 120),
    }
}

// ---- automations (AUTO-23 to AUTO-25) ---------------------------------------------------------------

/// One attachment in `automations.capabilities.connectors`.
#[derive(Clone, Debug, PartialEq)]
pub struct Attached {
    pub id: String,
    pub tools: Selection,
    pub auto_approve: bool,
    pub approved_tools: Vec<String>,
}

impl Attached {
    pub fn needs_approval(&self, tool: &str) -> bool {
        !self.auto_approve && !self.approved_tools.iter().any(|t| t == tool)
    }
}

pub fn attached(caps: &Json_) -> Vec<Attached> {
    caps["connectors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            Some(Attached {
                id: a["id"].as_str()?.to_string(),
                tools: a["tools"].as_array().map(|t| t.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()),
                auto_approve: a["auto_approve"].as_bool().unwrap_or(false),
                approved_tools: a["approved_tools"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect(),
            })
        })
        .collect()
}

/// Check the shape of `capabilities.connectors` (the rest is checked against the owner on save).
pub fn normalize_attached(v: &Json_) -> Result<Json_, String> {
    if v.is_null() {
        return Ok(json!([]));
    }
    let list = v.as_array().ok_or("connectors must be a list")?;
    if list.len() > MAX_PER_AUTOMATION {
        return Err(format!("an automation can use at most {MAX_PER_AUTOMATION} connectors"));
    }
    let mut out = vec![];
    let mut seen = vec![];
    for a in list {
        let id = a["id"].as_str().filter(|s| !s.is_empty()).ok_or("each connector needs its id")?;
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        let strings = |k: &str| -> Result<Option<Vec<String>>, String> {
            match &a[k] {
                Json_::Null => Ok(None),
                Json_::Array(xs) => xs.iter().map(|x| x.as_str().map(str::to_string).ok_or(format!("{k} must be a list of tool names"))).collect::<Result<Vec<_>, _>>().map(Some),
                _ => Err(format!("{k} must be a list of tool names")),
            }
        };
        let auto = match &a["auto_approve"] {
            Json_::Null => false,
            Json_::Bool(b) => *b,
            _ => return Err("auto_approve must be true or false".into()),
        };
        out.push(json!({ "id": id, "tools": strings("tools")?, "auto_approve": auto, "approved_tools": strings("approved_tools")?.unwrap_or_default() }));
    }
    Ok(json!(out))
}

/// Why `owner` can't run an automation with these attachments, if they can't: each connector
/// must be one they may use, with their account connected (AUTO-23: the configuring person's
/// own authorization).
pub fn attach_refusal(c: &Connection, owner: &str, caps: &Json_) -> rusqlite::Result<Option<String>> {
    for a in attached(caps) {
        let Some(k) = by_id(c, &a.id)? else { return Ok(Some("one of this automation's connectors was removed; take it off first".into())) };
        if !may_use(c, owner, &k)? {
            return Ok(Some(format!("{} isn't available to you (not shared with you, or not allowed by the workspace)", k.name)));
        }
        if !account(c, &k.id, owner)?.is_some_and(|x| x.status == "connected") {
            return Ok(Some(format!("connect your {} account first (Settings › Agent personalization › MCP connectors): the automation uses your authorization", k.name)));
        }
    }
    Ok(None)
}

/// An approval request for a connector call an automation run wants to make.
pub fn request_approval(c: &Connection, now: i64, run: &str, automation: &str, user: &str, e: &Exposed, args: &Map<String, Json_>) -> rusqlite::Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO mcp_tool_approvals (id, run_id, automation_id, user_id, connector_id, tool, exposed, args, status, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', ?9)",
        params![id, run, automation, user, e.connector_id, e.tool, e.name, Json_::Object(args.clone()).to_string(), now],
    )?;
    Ok(id)
}

#[derive(Clone, Debug)]
pub struct Approval {
    pub id: String,
    pub run_id: String,
    pub user_id: String,
    pub connector_id: String,
    pub tool: String,
    pub exposed: String,
    pub args: Map<String, Json_>,
    pub status: String,
}

pub fn approval(c: &Connection, id: &str) -> rusqlite::Result<Option<Approval>> {
    c.query_row("SELECT id, run_id, user_id, connector_id, tool, exposed, args, status FROM mcp_tool_approvals WHERE id = ?1", [id], |r| {
        Ok(Approval {
            id: r.get(0)?,
            run_id: r.get(1)?,
            user_id: r.get(2)?,
            connector_id: r.get(3)?,
            tool: r.get(4)?,
            exposed: r.get(5)?,
            args: serde_json::from_str::<Json_>(&r.get::<_, String>(6)?).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default(),
            status: r.get(7)?,
        })
    })
    .optional()
}

pub fn pending_count(c: &Connection, run: &str) -> rusqlite::Result<i64> {
    c.query_row("SELECT COUNT(*) FROM mcp_tool_approvals WHERE run_id = ?1 AND status = 'pending'", [run], |r| r.get(0))
}

// ---- HTTP -------------------------------------------------------------------------------------------

pub(super) fn routes() -> Router<St> {
    Router::new()
        .route("/api/agent/connectors", get(list).post(create))
        .route("/api/agent/connectors/policy", put(put_policy))
        .route("/api/agent/connectors/callback", get(callback))
        .route("/api/agent/connectors/begin", get(begin))
        .route("/api/agent/connectors/{id}", put(update).delete(remove))
        .route("/api/agent/connectors/{id}/connect", post(connect))
        .route("/api/agent/connectors/{id}/account", axum::routing::delete(disconnect))
        .route("/api/agent/connectors/{id}/tools", get(tools))
}

fn team_json(c: &Connection, team: Option<&str>) -> Json_ {
    team.and_then(|t| c.query_row("SELECT id, key, name FROM teams WHERE id = ?1", [t], |r| Ok(json!({ "id": r.get::<_, String>(0)?, "key": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)? }))).ok()).unwrap_or(Json_::Null)
}

pub fn json_of(c: &Connection, user: &str, k: &Connector) -> rusqlite::Result<Json_> {
    let acct = account(c, &k.id, user)?;
    let owner: Option<String> = c.query_row("SELECT name FROM users WHERE id = ?1", [&k.owner_id], |r| r.get(0)).optional()?;
    Ok(json!({
        "id": k.id, "name": k.name, "url": k.url, "description": k.description, "auth": k.auth,
        "client_id": k.client_id, "has_client_secret": k.has_secret, "scope": k.scope, "team": team_json(c, k.team_id.as_deref()),
        "owner_id": k.owner_id, "owner_name": owner, "catalog_key": k.catalog_key,
        "allowed": allowed(c, k)?, "can_edit": may_edit(c, user, k)?,
        "account": acct.map(|a| json!({
            "status": a.status, "server_name": a.server_name, "last_error": a.last_error,
            "connected_at": crate::time::format_ts(a.connected_ms), "tools": a.tools.iter().map(|t| json!({ "name": t["name"], "title": t["title"], "description": t["description"], "read_only": t["readOnly"] })).collect::<Vec<_>>(),
        })),
    }))
}

fn policy_json(c: &Connection) -> Json_ {
    let p = policy(c);
    json!({ "enabled": p.enabled, "mode": p.mode })
}

/// `GET /api/agent/connectors`: the policy, what the caller may connect, the catalog and the
/// teams they may share with.
async fn list(State(st): State<St>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let r = st.store.with_conn(|c| -> rusqlite::Result<Json_> {
        let admin = crate::auth::role_of(c, &user)?.as_deref().is_some_and(crate::access::is_admin_role);
        let mut connectors = vec![];
        for k in visible(c, &user)? {
            connectors.push(json_of(c, &user, &k)?);
        }
        // Admins also see every team's shared connectors (team settings), like team skills.
        if admin {
            let mut stmt = c.prepare(&format!("SELECT {COLUMNS} FROM mcp_connectors WHERE scope = 'team' ORDER BY lower(name)"))?;
            let rows: Vec<Connector> = stmt.query_map([], row)?.collect::<rusqlite::Result<_>>()?;
            for k in rows {
                if !connectors.iter().any(|x| x["id"] == json!(k.id)) {
                    connectors.push(json_of(c, &user, &k)?);
                }
            }
        }
        let mut teams = vec![];
        let team_ids: Vec<String> = if admin { c.prepare("SELECT id FROM teams WHERE deleted_at IS NULL AND retired_at IS NULL")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()? } else { member_teams(c, &user)? };
        for t in team_ids {
            teams.push(json!({ "id": t, "can_manage": super::skills::may_manage_team(c, &user, &t)? }));
        }
        let catalog: Vec<Json_> = CATALOG.iter().map(|(key, name, url, d)| json!({ "key": key, "name": name, "url": url, "description": d, "allowed": url_allowed(c, url).unwrap_or(false) })).collect();
        Ok(json!({ "policy": policy_json(c), "can_admin": admin, "connectors": connectors, "catalog": catalog, "teams": teams, "redirect_uri": redirect_uri(&st.public_url) }))
    });
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

/// `PUT /api/agent/connectors/policy {enabled?, mode?}` (admins).
async fn put_policy(State(st): State<St>, headers: HeaderMap, bytes: Bytes) -> Response {
    let user = match crate::auth::admin(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if !b["enabled"].is_null() && !b["enabled"].is_boolean() {
        return error(StatusCode::BAD_REQUEST, "enabled must be true or false");
    }
    if !b["mode"].is_null() && !b["mode"].as_str().is_some_and(|m| MODES.contains(&m)) {
        return error(StatusCode::BAD_REQUEST, "mode must be all or directory");
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let r = st.store.with_conn(|c| -> rusqlite::Result<Json_> {
        let tx = c.unchecked_transaction()?;
        let mut changed = Map::new();
        if let Some(v) = b["enabled"].as_bool() {
            crate::audit::set_setting(&tx, "mcp_connectors_enabled", Some(if v { "1" } else { "0" }))?;
            changed.insert("enabled".into(), json!(v));
        }
        if let Some(m) = b["mode"].as_str() {
            crate::audit::set_setting(&tx, "mcp_connectors_mode", Some(m))?;
            changed.insert("mode".into(), json!(m));
        }
        if !changed.is_empty() {
            crate::audit::log(&tx, &origin, now, "workspace.mcp_connectors_changed", Some(&user), None, Json_::Object(changed))?;
        }
        tx.commit()?;
        Ok(policy_json(c))
    });
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

/// `POST /api/agent/connectors {url | catalog_key, name?, description?, scope?, team_id?, auth?,
/// client_id?, client_secret?}`: add to the directory (admins), as your own, or for a team.
async fn create(State(st): State<St>, headers: HeaderMap, bytes: Bytes) -> Response {
    let user = match super::agent_user(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b = match body_json(&bytes) {
        Ok(Json_::Object(b)) => b,
        Ok(_) => return error(StatusCode::BAD_REQUEST, "send a JSON object"),
        Err(r) => return r,
    };
    let s = |k: &str| b.get(k).and_then(Json_::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let catalog = s("catalog_key").map(|key| CATALOG.iter().find(|c| c.0 == key).copied());
    let catalog = match catalog {
        Some(None) => return error(StatusCode::BAD_REQUEST, "no catalog connector has that key"),
        Some(Some(c)) => Some(c),
        None => None,
    };
    let Some(url) = s("url").or_else(|| catalog.map(|c| c.2.to_string())) else { return error(StatusCode::BAD_REQUEST, "url is required (the MCP server's address)") };
    if let Err(e) = crate::outbound::check_literal(&url, st.store.allow_private_outbound()) {
        return error(StatusCode::BAD_REQUEST, e.0);
    }
    let scope = s("scope").unwrap_or_else(|| if b.contains_key("team_id") { "team".into() } else { "personal".into() });
    if !SCOPES.contains(&scope.as_str()) {
        return error(StatusCode::BAD_REQUEST, "scope must be workspace, personal or team");
    }
    let team = s("team_id");
    let auth = s("auth").unwrap_or_else(|| if s("client_id").is_some() { "custom_oauth".into() } else { "oauth".into() });
    if !AUTH_KINDS.contains(&auth.as_str()) {
        return error(StatusCode::BAD_REQUEST, "auth must be oauth, custom_oauth or headers");
    }
    if auth == "custom_oauth" && s("client_id").is_none() {
        return error(StatusCode::BAD_REQUEST, "custom OAuth needs a client ID");
    }
    let host = reqwest::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    let name: String = s("name").or_else(|| catalog.map(|c| c.1.to_string())).unwrap_or(host).chars().take(MAX_NAME).collect();
    let description: String = s("description").or_else(|| catalog.map(|c| c.3.to_string())).unwrap_or_default().chars().take(300).collect();
    let checked = st.store.with_conn(|c| -> rusqlite::Result<Result<(), (StatusCode, String)>> {
        let admin = crate::auth::role_of(c, &user)?.as_deref().is_some_and(crate::access::is_admin_role);
        match scope.as_str() {
            "workspace" if !admin => return Ok(Err((StatusCode::FORBIDDEN, "only workspace admins manage the connector directory".into()))),
            "team" => {
                let Some(t) = team.as_deref() else { return Ok(Err((StatusCode::BAD_REQUEST, "team_id is required to share a connector with a team".into()))) };
                if !super::skills::may_manage_team(c, &user, t)? {
                    return Ok(Err((StatusCode::FORBIDDEN, "you can't manage this team's agent connectors".into())));
                }
            }
            _ => {}
        }
        if crate::auth::role_of(c, &user)?.as_deref() == Some("guest") {
            return Ok(Err((StatusCode::FORBIDDEN, "guests can't add connectors".into())));
        }
        let p = policy(c);
        if !p.enabled {
            return Ok(Err((StatusCode::FORBIDDEN, "MCP connectors are switched off for this workspace; an admin can switch them on in Settings › Administration › MCP connectors".into())));
        }
        if scope != "workspace" && !url_allowed(c, &url)? {
            return Ok(Err((StatusCode::FORBIDDEN, "your workspace only allows connectors in its directory; ask an admin to add this one first".into())));
        }
        let dup: bool = match scope.as_str() {
            "workspace" => c.query_row("SELECT COUNT(*) > 0 FROM mcp_connectors WHERE scope = 'workspace' AND lower(url) = lower(?1)", [&url], |r| r.get(0))?,
            "team" => c.query_row("SELECT COUNT(*) > 0 FROM mcp_connectors WHERE scope = 'team' AND team_id = ?2 AND lower(url) = lower(?1)", params![url, team], |r| r.get(0))?,
            _ => c.query_row("SELECT COUNT(*) > 0 FROM mcp_connectors WHERE scope = 'personal' AND owner_id = ?2 AND lower(url) = lower(?1)", params![url, user], |r| r.get(0))?,
        };
        if dup {
            return Ok(Err((StatusCode::CONFLICT, "that connector is already there".into())));
        }
        Ok(Ok(()))
    });
    match checked {
        Ok(Ok(())) => {}
        Ok(Err((StatusCode::FORBIDDEN, m))) => return refused("forbidden", &m),
        Ok(Err((s, m))) => return error(s, m),
        Err(e) => return internal(e),
    }
    let id = uuid::Uuid::new_v4().to_string();
    let secret = match s("client_secret") {
        Some(sec) if auth == "custom_oauth" => match seal_json(&st.store, &id, &json!({ "secret": sec })) {
            Ok(v) => Some(v),
            Err(e) => return internal(e),
        },
        _ => None,
    };
    let now = st.store.now_ms();
    let origin = crate::audit::Origin::from_headers(&headers);
    let team_id = if scope == "team" { team.clone() } else { None };
    let r = st.store.with_conn(|c| -> rusqlite::Result<Json_> {
        c.execute(
            "INSERT INTO mcp_connectors (id, name, url, description, auth, client_id, client_secret, scope, team_id, owner_id, catalog_key, created_ms, updated_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
            params![id, name, url, description, auth, if auth == "custom_oauth" { s("client_id") } else { None }, secret, scope, team_id, user, catalog.map(|c| c.0), now],
        )?;
        if scope != "personal" {
            crate::audit::log(c, &origin, now, "mcp_connector.added", Some(&user), Some(("mcp_connector", &id)), json!({ "name": name, "url": url, "scope": scope, "team_id": team_id }))?;
        }
        let k = by_id(c, &id)?.expect("just inserted");
        json_of(c, &user, &k)
    });
    match r {
        Ok(v) => (StatusCode::CREATED, Json(v)).into_response(),
        Err(e) => internal(e),
    }
}

fn editable(st: &St, user: &str, id: &str) -> Result<Connector, Response> {
    match st.store.with_conn(|c| -> rusqlite::Result<Option<(Connector, bool, bool)>> {
        let Some(k) = by_id(c, id)? else { return Ok(None) };
        let see = may_see(c, user, &k)? || crate::auth::role_of(c, user)?.as_deref().is_some_and(crate::access::is_admin_role);
        let edit = may_edit(c, user, &k)?;
        Ok(Some((k, see, edit)))
    }) {
        Ok(Some((k, _, true))) => Ok(k),
        Ok(Some((_, true, false))) => Err(refused("forbidden", "you can't change this connector")),
        Ok(_) => Err(error(StatusCode::NOT_FOUND, "no such connector")),
        Err(e) => Err(internal(e)),
    }
}

/// `PUT /api/agent/connectors/{id} {name?, description?}`.
async fn update(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if let Err(r) = editable(&st, &user, &id) {
        return r;
    }
    let now = st.store.now_ms();
    let r = st.store.with_conn(|c| -> rusqlite::Result<Json_> {
        if let Some(n) = b["name"].as_str().map(str::trim).filter(|n| !n.is_empty()) {
            c.execute("UPDATE mcp_connectors SET name = ?2, updated_ms = ?3 WHERE id = ?1", params![id, n.chars().take(MAX_NAME).collect::<String>(), now])?;
        }
        if let Some(d) = b["description"].as_str() {
            c.execute("UPDATE mcp_connectors SET description = ?2, updated_ms = ?3 WHERE id = ?1", params![id, d.chars().take(300).collect::<String>(), now])?;
        }
        json_of(c, &user, &by_id(c, &id)?.expect("exists"))
    });
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

/// `DELETE /api/agent/connectors/{id}`: removes it and every account on it.
async fn remove(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let k = match editable(&st, &user, &id) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let r = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        tx.execute("DELETE FROM mcp_accounts WHERE connector_id = ?1", [&id])?;
        tx.execute("DELETE FROM mcp_oauth_states WHERE connector_id = ?1", [&id])?;
        tx.execute("DELETE FROM mcp_connectors WHERE id = ?1", [&id])?;
        if k.scope != "personal" {
            crate::audit::log(&tx, &origin, now, "mcp_connector.removed", Some(&user), Some(("mcp_connector", &id)), json!({ "name": k.name, "url": k.url, "scope": k.scope, "team_id": k.team_id }))?;
        }
        tx.commit()
    });
    match r {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}

fn usable(st: &St, user: &str, id: &str) -> Result<Connector, Response> {
    match st.store.with_conn(|c| -> rusqlite::Result<Option<(Connector, bool, bool)>> {
        let Some(k) = by_id(c, id)? else { return Ok(None) };
        Ok(Some((k.clone(), may_see(c, user, &k)?, allowed(c, &k)?)))
    }) {
        Ok(Some((k, true, true))) => Ok(k),
        Ok(Some((_, true, false))) => Err(refused("not_allowed", "your workspace doesn't allow this connector right now")),
        Ok(_) => Err(error(StatusCode::NOT_FOUND, "no such connector")),
        Err(e) => Err(internal(e)),
    }
}

/// `POST /api/agent/connectors/{id}/connect {headers?}`: connect the caller's account. With
/// headers (or a server that needs no sign-in) it connects at once; an OAuth server answers
/// `{authorize_url}` to open in the browser, and the sign-in comes back to the callback.
async fn connect(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    let user = match super::agent_user(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let k = match usable(&st, &user, &id) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let given = match header_list(&b["headers"]) {
        Ok(h) => h,
        Err(m) => return error(StatusCode::BAD_REQUEST, m),
    };
    if k.auth == "headers" && given.is_empty() {
        return error(StatusCode::BAD_REQUEST, "this connector signs in with headers: send the headers it needs (e.g. an API key)");
    }
    if given.is_empty() && hosted_github(&k) {
        return match github_ticket(&st.store, &st.public_url, &user, &k.id) {
            Ok(url) => Json(json!({"connected":false,"authorize_url":url})).into_response(),
            Err(message) => error(StatusCode::CONFLICT, message),
        };
    }
    let auth = Auth { bearer: None, headers: given.clone() };
    match mcp_client::list_tools(&st.store, &k.url, &auth).await {
        Ok((info, tools)) => {
            let creds = if given.is_empty() { json!({}) } else { json!({ "headers": given.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<Map<_, _>>() }) };
            if let Err(e) = save_account(&st.store, &k.id, &user, &creds, &info, &tools) {
                return internal(e);
            }
            audit_account(&st.store, &user, &k, "mcp_connector.account_connected");
            match st.store.with_conn(|c| json_of(c, &user, &k)) {
                Ok(v) => Json(json!({ "connected": true, "connector": v })).into_response(),
                Err(e) => internal(e),
            }
        }
        Err(ClientError::Unauthorized { resource_metadata }) if given.is_empty() && k.auth != "headers" => match start_oauth(&st.store, &st.public_url, &user, &k, resource_metadata).await {
            Ok(url) => Json(json!({ "connected": false, "authorize_url": url })).into_response(),
            Err(m) => error(StatusCode::BAD_GATEWAY, format!("Couldn't start signing in to {}: {m}", k.name)),
        },
        Err(ClientError::Unauthorized { .. }) => error(StatusCode::BAD_GATEWAY, format!("{} refused those headers (HTTP 401)", k.name)),
        Err(ClientError::Refused(m)) => error(StatusCode::BAD_REQUEST, m),
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("Couldn't connect to {}: {e}", k.name)),
    }
}

/// `DELETE /api/agent/connectors/{id}/account`: forget the caller's account.
async fn disconnect(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let k = match st.store.with_conn(|c| by_id(c, &id)) {
        Ok(Some(k)) => k,
        Ok(None) => return error(StatusCode::NOT_FOUND, "no such connector"),
        Err(e) => return internal(e),
    };
    match st.store.with_conn(|c| c.execute("DELETE FROM mcp_accounts WHERE connector_id = ?1 AND user_id = ?2", params![id, user])) {
        Ok(n) => {
            if n > 0 {
                audit_account(&st.store, &user, &k, "mcp_connector.account_disconnected");
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => internal(e),
    }
}

/// `GET /api/agent/connectors/{id}/tools`: list the server's tools again with the caller's
/// account (AI-54) and keep them.
async fn tools(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match super::agent_user(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let k = match usable(&st, &user, &id) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let acct = match st.store.with_conn(|c| account(c, &k.id, &user)) {
        Ok(Some(a)) => a,
        Ok(None) => return error(StatusCode::CONFLICT, format!("connect your {} account first", k.name)),
        Err(e) => return internal(e),
    };
    let listed = async {
        let auth = auth_for(&st.store, &k, &acct.id, false).await?;
        match mcp_client::list_tools(&st.store, &k.url, &auth).await {
            Err(ClientError::Unauthorized { .. }) => {
                let auth = auth_for(&st.store, &k, &acct.id, true).await?;
                mcp_client::list_tools(&st.store, &k.url, &auth).await.map_err(|e| e.to_string())
            }
            r => r.map_err(|e| e.to_string()),
        }
    }
    .await;
    match listed {
        Ok((info, tools)) => {
            let creds = match account_creds(&st.store, &acct.id) {
                Ok(c) => c,
                Err(e) => return internal(e),
            };
            if let Err(e) = save_account(&st.store, &k.id, &user, &creds, &info, &tools) {
                return internal(e);
            }
            match st.store.with_conn(|c| json_of(c, &user, &k)) {
                Ok(v) => Json(v).into_response(),
                Err(e) => internal(e),
            }
        }
        Err(m) => {
            mark_account(&st.store, &acct.id, if m.contains("401") { "expired" } else { "connected" }, Some(&m));
            error(StatusCode::BAD_GATEWAY, format!("Couldn't list {}'s tools: {m}", k.name))
        }
    }
}

#[derive(serde::Deserialize)]
struct Back {
    code: Option<String>,
    state: Option<String>,
    iss: Option<String>,
    error: Option<String>,
}

fn page(title: &str, text: &str) -> Response {
    let esc = crate::compat::oauth::escape;
    let html = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'><title>{}</title>\
         <body style='font:15px -apple-system,system-ui,sans-serif;max-width:480px;margin:80px auto;padding:0 16px;color:#222'>\
         <h1 style='font-size:20px'>{}</h1><p>{}</p></body>",
        esc(title),
        esc(title),
        esc(text)
    );
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], html).into_response()
}

/// `GET /api/agent/connectors/callback?code&state&iss`: where the browser comes back after a
/// person signs in to a connector.
async fn callback(State(st): State<St>, headers: HeaderMap, Query(q): Query<Back>) -> Response {
    let Some(state) = q.state else { return page("Sign-in failed", "The sign-in came back without its state. Start again from Tangent.") };
    let name = browser_cookie_name(&state);
    let browser = read_cookie(&headers, &name);
    let secure = if st.public_url.starts_with("https://") { "; Secure" } else { "" };
    let clear = format!("{name}=; Path={COOKIE_PATH}; HttpOnly; SameSite=Lax; Max-Age=0{secure}");
    let mut res = if q.error.is_some() || q.code.is_none() {
        let _ = claim_state(&st.store, &state, browser.as_deref());
        page("Sign-in cancelled", "Nothing was connected. You can close this window.")
    } else {
        match finish_oauth(&st.store, &st.public_url, &state, browser.as_deref(), q.code.as_deref().unwrap_or_default(), q.iss.as_deref()).await {
            Ok(k) => page(&format!("{} is connected", k.name), "The agent can now use it for you. You can close this window and go back to Tangent."),
            Err(m) => page("Sign-in failed", &m),
        }
    };
    if let Ok(v) = axum::http::HeaderValue::from_str(&clear) {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposed_names_are_unique_and_at_most_64() {
        let mut taken = std::collections::HashSet::new();
        let long = "export_monthly_active_users_by_country_platform_and_device";
        let mut out = vec![];
        for t in [format!("{long}_v1"), format!("{long}_v2"), "Run-Query".into(), "run_query".into(), "list".into()] {
            let n = exposed_name("analytics", "k1", &t, &taken);
            assert!(n.chars().count() <= 64, "{n}");
            assert!(taken.insert(n.clone()), "{n} is taken twice");
            out.push(n);
        }
        assert_eq!(out[2], "analytics__run_query");
        assert_eq!(out[4], "analytics__list");
        assert!(out[3].starts_with("analytics__run_query_"), "{}", out[3]);
        // The same tool gets the same name every turn.
        assert_eq!(exposed_name("analytics", "k1", &format!("{long}_v1"), &std::collections::HashSet::new()), out[0]);
    }

    #[test]
    fn sign_in_endpoints_are_https() {
        assert!(endpoint_ok("https://auth.example.com/authorize", false).is_ok());
        assert!(endpoint_ok("file:///System/Applications/Calculator.app?x", true).is_err());
        assert!(endpoint_ok("javascript:alert(1)", true).is_err());
        assert!(endpoint_ok("x-app://open", true).is_err());
        assert!(endpoint_ok("http://auth.example.com/authorize", true).is_err(), "plain http on the internet");
        assert!(endpoint_ok("http://127.0.0.1:9000/authorize", false).is_err(), "loopback only when allowed");
        assert!(endpoint_ok("http://127.0.0.1:9000/authorize", true).is_ok());
        assert!(endpoint_ok("http://localhost/authorize", true).is_ok());
        assert!(endpoint_ok("https://10.0.0.5/authorize", false).is_err());
    }

    #[test]
    fn names_urls_and_headers() {
        assert_eq!(slug("Mixpanel (EU)", 20), "mixpanel_eu");
        assert_eq!(slug("  Run-Query.v2 ", 40), "run_query_v2");
        assert_eq!(normalize_url("HTTPS://MCP.Example.com/mcp/"), "https://mcp.example.com/mcp");
        assert_eq!(normalize_url("http://127.0.0.1:9000/mcp?x=1"), "http://127.0.0.1:9000/mcp");
        assert!(header_list(&json!({"X-Api-Key": "abc"})).is_ok());
        assert!(header_list(&json!({"Bad Header": "abc"})).is_err());
        assert!(header_list(&json!({"X-Key": "a\r\nb"})).is_err());
        assert!(header_list(&json!({"Host": "evil"})).is_err());
        let a = attached(&json!({"connectors": [{"id": "k1", "tools": ["a"], "auto_approve": false, "approved_tools": ["a"]}, {"id": "k2", "auto_approve": true}]}));
        assert_eq!(a.len(), 2);
        assert!(!a[0].needs_approval("a") && a[0].needs_approval("b"));
        assert!(!a[1].needs_approval("anything"));
        assert!(normalize_attached(&json!([{"id": "k", "tools": "x"}])).is_err());
        assert_eq!(normalize_attached(&json!([{"id": "k"}, {"id": "k"}])).unwrap(), json!([{"id": "k", "tools": null, "auto_approve": false, "approved_tools": []}]));
    }
}
