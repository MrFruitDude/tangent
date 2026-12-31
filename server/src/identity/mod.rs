//! Enterprise identity (docs/identity.md): SAML single sign-on, domain claiming, login-method
//! restrictions, SCIM provisioning and enterprise-managed MCP sign-in.
//!
//! - `saml`: a SAML 2.0 service provider. Several identity providers, each tied to the email
//!   domains it signs in; accounts are created on first sign-in (SEC-11).
//! - `domains` and `dns`: claim an email domain with a DNS TXT record; people on unclaimed
//!   domains may keep other sign-in methods when the admin allows it (SEC-12).
//! - `policy`: which sign-in methods people may use, with owners always able to sign in (SEC-04).
//! - `scim`: SCIM 2.0 Users and Groups. The identity provider creates, updates and suspends
//!   people, pushes groups as teams and grants roles through role groups (SEC-13 to SEC-16).
//! - `mcp`: AI clients exchange an identity-provider- or AI-vendor-issued assertion for an MCP
//!   token, with no consent page (API-34).
//! - `xmldsig`: exclusive canonicalization and XML signature checks for SAML.
//!
//! Configuration lives in `workspace_settings` (`identity`) and the tables below; none of it
//! syncs to the apps, which read it from `GET /api/identity` (admins).

pub mod dns;
pub mod domains;
pub mod mcp;
pub mod policy;
pub mod saml;
pub mod scim;
pub mod xmldsig;

use crate::audit::{self, Origin};
use crate::auth::{AuthState, admin, error, internal, json_body, reply};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, put};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

const TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS identity_providers (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  entity_id TEXT NOT NULL,
  sso_url TEXT NOT NULL,
  -- JSON list of base64 DER certificates that sign its responses.
  certificates TEXT NOT NULL DEFAULT '[]',
  metadata_url TEXT,
  -- API-34: Okta-style enterprise-managed MCP sign-in, by the authorization server's issuer.
  mcp_enabled INTEGER NOT NULL DEFAULT 0,
  mcp_issuer TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS identity_domains (
  domain TEXT PRIMARY KEY,
  idp_id TEXT REFERENCES identity_providers(id) ON DELETE SET NULL,
  token TEXT NOT NULL,
  verified_at TEXT,
  checked_at TEXT,
  check_error TEXT,
  created_at TEXT NOT NULL
);
-- AuthnRequests this server sent, until answered or expired.
CREATE TABLE IF NOT EXISTS saml_requests (
  id TEXT PRIMARY KEY,
  idp_id TEXT NOT NULL,
  expires_ms INTEGER NOT NULL
);
-- Assertions already used, until they would expire anyway.
CREATE TABLE IF NOT EXISTS saml_assertions (
  id TEXT PRIMARY KEY,
  expires_ms INTEGER NOT NULL
);
-- People SCIM provisioned (`created` = 1) or took over (people on a claimed domain).
-- `email_moved_from`: the address SCIM last moved them away from.
CREATE TABLE IF NOT EXISTS scim_users (
  user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
  external_id TEXT,
  given_name TEXT,
  family_name TEXT,
  created INTEGER NOT NULL DEFAULT 0,
  email_moved_from TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
-- Guests unlinked from the identity provider: managed by hand, invisible to SCIM.
CREATE TABLE IF NOT EXISTS scim_unlinked (
  user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
  at TEXT NOT NULL
);
-- Teams linked to a pushed directory group (the group's id is the team id).
CREATE TABLE IF NOT EXISTS scim_teams (
  team_id TEXT PRIMARY KEY REFERENCES teams(id) ON DELETE CASCADE,
  display_name TEXT NOT NULL,
  external_id TEXT,
  linked_at TEXT NOT NULL
);
-- A team's SCIM group mapping: the directory group name that links to it when pushed.
CREATE TABLE IF NOT EXISTS scim_team_names (
  team_id TEXT PRIMARY KEY REFERENCES teams(id) ON DELETE CASCADE,
  group_name TEXT NOT NULL
);
-- Role groups the identity provider pushed (`owner`, `admin`, `guest`) and their members.
CREATE TABLE IF NOT EXISTS scim_roles (
  role TEXT PRIMARY KEY,
  display_name TEXT NOT NULL,
  external_id TEXT,
  linked_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS scim_role_members (
  role TEXT NOT NULL,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  PRIMARY KEY (role, user_id)
);
-- API-34: assertion ids already exchanged for a token.
CREATE TABLE IF NOT EXISTS mcp_assertions (
  jti TEXT PRIMARY KEY,
  expires_ms INTEGER NOT NULL
);
"#;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(TABLES)?;
    // Wave 19 fixes: which SCIM links SCIM created, and where it moved an address from.
    for (column, ddl) in [("created", "INTEGER NOT NULL DEFAULT 0"), ("email_moved_from", "TEXT")] {
        let has: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('scim_users') WHERE name = ?1", [column], |r| r.get(0))?;
        if has == 0 {
            conn.execute_batch(&format!("ALTER TABLE scim_users ADD COLUMN {column} {ddl}"))?;
            if column == "created" {
                conn.execute_batch("UPDATE scim_users SET created = 1 WHERE user_id IN (SELECT target_id FROM audit_events WHERE type = 'scim.user_provisioned')")?;
            }
        }
    }
    Ok(())
}

/// Routes, merged into the auth router (`auth::router_shared`).
pub(crate) fn routes() -> Router<AuthState> {
    Router::new()
        .route("/api/identity", get(get_identity))
        .route("/api/identity/settings", put(put_settings))
        .route("/api/identity/mcp-vendor", put(put_vendor))
        .merge(saml::routes())
        .merge(domains::routes())
        .merge(scim::routes())
}

// ---- settings --------------------------------------------------------------------------------

pub const METHODS: &[&str] = &["email", "google", "passkey", "saml"];
pub const ROLE_GROUPS: &[(&str, &str)] = &[("owner", "tangent-owners"), ("admin", "tangent-admins"), ("guest", "tangent-guests")];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Methods {
    pub email: bool,
    pub google: bool,
    pub passkey: bool,
    pub saml: bool,
}

impl Default for Methods {
    fn default() -> Self {
        Methods { email: true, google: true, passkey: true, saml: true }
    }
}

impl Methods {
    pub fn allows(&self, method: &str) -> bool {
        match method {
            "email" => self.email,
            "google" => self.google,
            "passkey" => self.passkey,
            "saml" => self.saml,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ScimSettings {
    pub enabled: bool,
    pub token_hash: Option<String>,
    /// Role group names by role; missing ones use `ROLE_GROUPS`.
    pub role_names: std::collections::BTreeMap<String, String>,
    /// Public teams provisioned people join.
    pub default_teams: Vec<String>,
    /// The admin who turned on the manual suspension override.
    pub override_by: Option<String>,
}

impl ScimSettings {
    pub fn role_name(&self, role: &str) -> String {
        self.role_names.get(role).cloned().unwrap_or_else(|| ROLE_GROUPS.iter().find(|(r, _)| *r == role).map(|(_, n)| n.to_string()).unwrap_or_default())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VendorSettings {
    pub enabled: bool,
    pub issuer: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// People on claimed domains must sign in with SAML.
    pub saml_enabled: bool,
    /// While SAML is on, people whose domain isn't claimed may use the other allowed methods.
    pub allow_other_domains: bool,
    pub methods: Methods,
    pub scim: ScimSettings,
    pub mcp_vendor: VendorSettings,
    /// This workspace's id for AI vendors (API-34), made on first read.
    pub tenant_id: String,
}

pub fn settings(conn: &Connection) -> rusqlite::Result<Settings> {
    let mut s: Settings = audit::setting(conn, "identity")?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
    if s.tenant_id.is_empty() {
        s.tenant_id = uuid::Uuid::new_v4().to_string();
        save(conn, &s)?;
    }
    Ok(s)
}

pub fn save(conn: &Connection, s: &Settings) -> rusqlite::Result<()> {
    audit::set_setting(conn, "identity", Some(&serde_json::to_string(s).unwrap_or_default()))
}

/// The server's public base URL for links in configuration (ACS, SCIM base).
pub(crate) fn base(st: &AuthState) -> String {
    st.config.trusted_base()
}

/// A domain's lower-cased form if it looks like one (`example.com`).
pub fn normalize_domain(raw: &str) -> Option<String> {
    let d = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    let d = d.strip_prefix('@').unwrap_or(&d).to_string();
    let ok = d.len() <= 253
        && d.contains('.')
        && d.split('.').all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    ok.then_some(d)
}

pub fn domain_of(email: &str) -> String {
    email.rsplit_once('@').map(|(_, d)| d.to_ascii_lowercase()).unwrap_or_default()
}

/// The workspace owner who changes these settings, signed in as themselves (`auth::in_person`).
pub(crate) fn owner(st: &AuthState, headers: &HeaderMap) -> Result<String, Response> {
    crate::auth::in_person(&st.store, headers)?;
    crate::members::owner(&st.store, headers, "change sign-in security")
}

/// `GET /api/identity` (admins): everything the Identity settings page shows.
async fn get_identity(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    if let Err(r) = admin(&st.store, &headers) {
        return r;
    }
    let base = base(&st);
    match st.store.with_conn(|c| describe(c, &base)) {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

pub(crate) fn describe(c: &Connection, base: &str) -> rusqlite::Result<Json> {
    let s = settings(c)?;
    let idps = saml::list(c)?;
    let domains = domains::list(c)?;
    let scim = scim::describe(c, &s, base)?;
    Ok(json!({
        "saml_enabled": s.saml_enabled,
        "allow_other_domains": s.allow_other_domains,
        "methods": s.methods,
        "sp": saml::sp_json(base),
        "identity_providers": idps,
        "domains": domains,
        "scim": scim,
        "mcp_vendor": { "enabled": s.mcp_vendor.enabled, "issuer": s.mcp_vendor.issuer, "tenant_id": s.tenant_id },
        "token_endpoint": format!("{base}/oauth/token"),
    }))
}

fn changed(st: &AuthState, headers: &HeaderMap, actor: &str, kind: &str, data: Json) -> Response {
    let origin = Origin::from_headers(headers);
    let now = st.store.now_ms();
    let base = base(st);
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        audit::log(c, &origin, now, kind, Some(actor), None, data)?;
        describe(c, &base)
    });
    match out {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

/// `PUT /api/identity/settings` `{saml_enabled?, allow_other_domains?, methods?}` (owners).
async fn put_settings(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match owner(&st, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `saml_enabled`, `allow_other_domains` or `methods`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let result = st.store.with_conn(|c| -> rusqlite::Result<Result<Json, String>> {
        let mut s = settings(c)?;
        if let Some(v) = input.get("saml_enabled") {
            let Some(on) = v.as_bool() else { return Ok(Err("saml_enabled must be true or false".into())) };
            if on && saml::list(c)?.as_array().is_none_or(|a| a.is_empty()) {
                return Ok(Err("add an identity provider before turning on SAML".into()));
            }
            s.saml_enabled = on;
        }
        if let Some(v) = input.get("allow_other_domains") {
            let Some(on) = v.as_bool() else { return Ok(Err("allow_other_domains must be true or false".into())) };
            s.allow_other_domains = on;
        }
        if let Some(m) = input.get("methods") {
            let Some(obj) = m.as_object() else { return Ok(Err("methods must be an object of booleans".into())) };
            for (k, v) in obj {
                let Some(on) = v.as_bool() else { return Ok(Err(format!("methods.{k} must be true or false"))) };
                match k.as_str() {
                    "email" => s.methods.email = on,
                    "google" => s.methods.google = on,
                    "passkey" => s.methods.passkey = on,
                    "saml" => s.methods.saml = on,
                    _ => return Ok(Err(format!("unknown sign-in method {k}; use {}", METHODS.join(", ")))),
                }
            }
            if !METHODS.iter().any(|m| s.methods.allows(m)) {
                return Ok(Err("allow at least one sign-in method".into()));
            }
        }
        save(c, &s)?;
        Ok(Ok(json!({ "saml_enabled": s.saml_enabled, "allow_other_domains": s.allow_other_domains, "methods": s.methods })))
    });
    match result {
        Ok(Ok(data)) => changed(&st, &headers, &actor, "security.login_methods_changed", data),
        Ok(Err(m)) => error(StatusCode::BAD_REQUEST, m),
        Err(e) => internal(e),
    }
}

/// `PUT /api/identity/mcp-vendor` `{enabled, issuer}` (owners): accept MCP sign-in assertions
/// an AI vendor issues for this workspace's tenant id (API-34).
async fn put_vendor(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match owner(&st, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `enabled` and `issuer`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let issuer = input.get("issuer").and_then(Json::as_str).map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| !s.is_empty());
    if let Some(i) = &issuer
        && let Err(e) = crate::outbound::guard_literal(&st.store, i)
    {
        return error(StatusCode::BAD_REQUEST, format!("issuer URL: {}", e.0));
    }
    let result = st.store.with_conn(|c| -> rusqlite::Result<Result<Json, String>> {
        let mut s = settings(c)?;
        if let Some(on) = input.get("enabled").and_then(Json::as_bool) {
            s.mcp_vendor.enabled = on;
        }
        if input.contains_key("issuer") {
            s.mcp_vendor.issuer = issuer.clone();
        }
        if s.mcp_vendor.enabled && s.mcp_vendor.issuer.is_none() {
            return Ok(Err("enter the issuer URL first".into()));
        }
        save(c, &s)?;
        Ok(Ok(json!({ "enabled": s.mcp_vendor.enabled, "issuer": s.mcp_vendor.issuer })))
    });
    match result {
        Ok(Ok(data)) => changed(&st, &headers, &actor, "security.mcp_auth_changed", data),
        Ok(Err(m)) => error(StatusCode::BAD_REQUEST, m),
        Err(e) => internal(e),
    }
}

/// Insert a server-side row's timestamps.
pub(crate) fn now_ts(st: &AuthState) -> (i64, String) {
    let now = st.store.now_ms();
    (now, crate::time::format_ts(now))
}

/// Remove expired SAML requests, used assertions and MCP assertion ids (the minute tick).
pub fn prune(conn: &Connection, now: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM saml_requests WHERE expires_ms < ?1", params![now])?;
    conn.execute("DELETE FROM saml_assertions WHERE expires_ms < ?1", params![now])?;
    conn.execute("DELETE FROM mcp_assertions WHERE expires_ms < ?1", params![now])?;
    Ok(())
}
