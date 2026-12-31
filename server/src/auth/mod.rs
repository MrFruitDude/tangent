//! Membership and sign-in: workspace roles, team membership, invites and passwordless email
//! sign-in. See docs/auth.md.
//!
//! - `users.role` is `owner`, `admin`, `member` or `guest`, and `users.active` turns sign-in
//!   off. Both sync as read-only columns and change only through the member administration
//!   endpoints (`members.rs`).
//! - `team_members` rows say who belongs to which team. They sync like any entity; the checks on
//!   who may add and remove them live in `before_write`.
//! - Invites (`invites.rs`) and email sign-in (`email.rs`) mint ordinary API tokens. Their codes
//!   are stored only as SHA-256 hashes, like `tokens`.

pub mod email;
pub mod invites;
pub mod mail;
pub(crate) mod pages;

use crate::schema::{self, Entity};
use crate::store::{Ctx, Mutation, MutationError, Store, fail, record};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::Router;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;

pub use crate::account::GithubOAuth;
pub use mail::{Email, Mailer};

pub const ROLES: &[&str] = &["owner", "admin", "member", "guest"];

/// Settings for invites and sign-in.
pub struct AuthConfig {
    /// `TANGENT_PUBLIC_URL`, when set: the base of every link the server sends.
    pub public_url: Option<String>,
    /// The base for email sign-in links when `TANGENT_PUBLIC_URL` is not set (the listen
    /// address). Sign-in links never use the request's Host header: that endpoint is open to
    /// anyone, who could otherwise make the server mail a victim a link to their own host.
    pub fallback_url: String,
    /// Shown on the invite and sign-in pages and in emails (`TANGENT_SERVER_NAME`).
    pub server_name: String,
    pub mailer: Mailer,
    /// Connecting personal GitHub accounts (account.rs); `None` when not configured.
    pub github_oauth: Option<GithubOAuth>,
    /// The push service the device routes use for the device check (notify_delivery.rs);
    /// `None` reads `TANGENT_APNS_*` (`Push::from_env`).
    pub push: Option<Arc<crate::apns::Push>>,
    /// Google sign-in (security/oidc.rs, SEC-02); `None` when not configured.
    pub google: Option<crate::security::oidc::GoogleConfig>,
    /// TXT lookups for domain claiming (identity/dns.rs); `None` asks the system's resolver.
    pub dns: Option<Arc<dyn crate::identity::dns::Resolver>>,
    /// This server launches team servers (`TANGENT_LAUNCH_HOST`, launch/): the wizard, the
    /// claim and the sign-in and mail relays are served.
    pub launch: Option<crate::launch::HostSetup>,
    /// Where "On a server of its own" goes, for the apps (`launch::launcher_url`).
    pub launcher_url: Option<String>,
}

impl AuthConfig {
    pub fn new(public_url: Option<String>, fallback_url: impl Into<String>, mailer: Mailer) -> Self {
        let trim = |s: String| s.trim_end_matches('/').to_string();
        AuthConfig { public_url: public_url.filter(|s| !s.is_empty()).map(trim), fallback_url: trim(fallback_url.into()), server_name: "Tangent".into(), mailer, github_oauth: None, push: None, google: None, dns: None, launch: None, launcher_url: None }
    }

    /// `TANGENT_PUBLIC_URL`, `TANGENT_SERVER_NAME` and the mail settings (`Mailer::from_env`).
    pub fn from_env(fallback_url: &str) -> Self {
        let mut c = Self::new(std::env::var("TANGENT_PUBLIC_URL").ok(), fallback_url, Mailer::from_env());
        c.github_oauth = GithubOAuth::from_env();
        c.google = crate::security::oidc::GoogleConfig::from_env();
        let base = c.trusted_base();
        c.launch = crate::launch::HostSetup::from_env(&base);
        c.launcher_url = crate::launch::launcher_url(&base);
        if let Some(name) = std::env::var("TANGENT_SERVER_NAME").ok().filter(|s| !s.trim().is_empty()) {
            c.server_name = name.trim().to_string();
        }
        c
    }

    /// Use this push service for the device check instead of the environment's (tests).
    pub fn with_push(mut self, push: Arc<crate::apns::Push>) -> Self {
        self.push = Some(push);
        self
    }

    /// Serve the launch wizard and relays with these settings (tests).
    pub fn with_launch(mut self, setup: crate::launch::HostSetup) -> Self {
        self.launcher_url = Some(setup.config.public_url.clone());
        self.launch = Some(setup);
        self
    }

    pub fn with_server_name(mut self, name: &str) -> Self {
        self.server_name = name.to_string();
        self
    }

    /// The base URL for links shown to whoever made this request: `TANGENT_PUBLIC_URL`, else
    /// the request's Host header, else the listen address.
    pub fn base_for(&self, headers: &HeaderMap) -> String {
        if let Some(url) = &self.public_url {
            return url.clone();
        }
        let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).map(str::trim).unwrap_or_default();
        let sane = !host.is_empty() && host.len() <= 255 && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c));
        if !sane {
            return self.fallback_url.clone();
        }
        let proto = headers
            .get("x-forwarded-proto")
            .and_then(|h| h.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(str::trim)
            .filter(|p| *p == "https" || *p == "http")
            .unwrap_or("http");
        format!("{proto}://{host}")
    }

    /// The base URL for links mailed in answer to an unauthenticated request.
    pub fn trusted_base(&self) -> String {
        self.public_url.clone().unwrap_or_else(|| self.fallback_url.clone())
    }
}

#[derive(Clone)]
pub struct AuthState {
    pub store: Arc<Store>,
    pub config: Arc<AuthConfig>,
}

/// Invite, sign-in and admin routes.
pub fn router(store: Arc<Store>, config: AuthConfig) -> Router {
    router_shared(store, Arc::new(config))
}

/// `router`, with settings other routes share (the importer sends invites too).
pub fn router_shared(store: Arc<Store>, config: Arc<AuthConfig>) -> Router {
    let state = AuthState { store, config };
    Router::new()
        .route("/api/invites", get(invites::list).post(invites::create))
        // One path parameter name per segment: `{id}` is the invite id for DELETE and the
        // invite code for `/accept`.
        .route("/api/invites/{id}", delete(invites::revoke))
        .route("/api/invites/{id}/accept", post(invites::accept))
        .route("/", get(pages::home_page))
        .route("/invite/{code}", get(pages::invite_page))
        .route("/api/auth/email/start", post(email::start))
        .route("/api/auth/email/verify", post(email::verify))
        .route("/api/auth/email/link", post(email::link))
        .route("/auth/email/{token}", get(pages::email_link_page))
        .route("/api/users/{id}", patch(update_user))
        // The workspace: settings, announcements, joining without an invite, deletion (workspace.rs).
        .merge(crate::workspace::router())
        // Your own account (account.rs): email change and connected accounts.
        .route("/api/account/email", get(crate::account::get_email).post(crate::account::start_email).delete(crate::account::cancel_email))
        .route("/api/account/email/confirm", post(crate::account::confirm_email))
        .route("/api/account/identities", get(crate::account::list_identities))
        .route("/api/account/identities/github", post(crate::account::start_github))
        .route("/api/account/identities/github/token", post(crate::account::github_token::connect))
        .route("/api/account/identities/github/setup", post(crate::account::github_setup::begin))
        .route("/account/identities/github/setup", get(crate::account::github_setup::page))
        .route("/account/identities/github/registered", get(crate::account::github_setup::registered))
        .route("/api/account/identities/{id}", delete(crate::account::unlink_identity))
        .route("/account/identities/github/start", get(crate::account::github_start_page))
        .route("/account/identities/github/callback", get(crate::account::github_callback))
        // Sessions, passkeys, Google sign-in and the IP allowlist (security/).
        .route("/api/auth/methods", get(crate::security::methods))
        .merge(crate::security::routes())
        // SAML, domain claiming, login methods and SCIM (identity/).
        .merge(crate::identity::routes())
        .with_state(state)
}

// ---- helpers -----------------------------------------------------------------------------

pub(crate) fn reply(status: StatusCode, body: Json) -> Response {
    (status, axum::Json(body)).into_response()
}

pub(crate) fn error(status: StatusCode, message: impl Into<String>) -> Response {
    reply(status, json!({ "error": { "message": message.into() } }))
}

pub(crate) fn internal(e: impl std::fmt::Display) -> Response {
    error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// Parse a JSON object body, or answer 400 with `hint`.
pub(crate) fn json_body(body: &[u8], hint: &str) -> Result<Map<String, Json>, Response> {
    match serde_json::from_slice(body) {
        Ok(Json::Object(o)) => Ok(o),
        _ => Err(error(StatusCode::BAD_REQUEST, hint)),
    }
}

/// Lower-cased, trimmed address if it looks like one (`local@domain`, no spaces).
pub fn normalize_email(raw: &str) -> Option<String> {
    let e = raw.trim().to_lowercase();
    let (local, domain) = e.split_once('@')?;
    let ok = !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && e.len() <= 254
        && !e.chars().any(|c| c.is_whitespace() || c.is_control() || "<>,;\"()[]\\".contains(c));
    ok.then_some(e)
}

/// A random 128-bit secret with a recognisable prefix (`tangent_inv_…`).
pub(crate) fn secret(prefix: &str) -> String {
    format!("{prefix}{}", uuid::Uuid::new_v4().simple())
}

/// A new admin API token (`TANGENT_TOKEN`), made by a keyless first start (launch/bootstrap.rs).
pub fn new_admin_token() -> String {
    secret("tangent_")
}

/// `tangent://connect?server=…&token=…`, the link the native app opens to add a server.
pub fn connect_url(server: &str, token: &str) -> String {
    let query = serde_urlencoded::to_string([("server", server), ("token", token)]).unwrap_or_default();
    format!("tangent://connect?{query}")
}

/// Insert an API token for `user_id` inside a transaction (`Store::create_token` locks the
/// connection, which a transaction already holds). Returns the token, shown to the caller once.
pub(crate) fn insert_token(tx: &Transaction<'_>, user_id: &str, label: &str, ts: &str) -> rusqlite::Result<String> {
    let token = secret("tangent_");
    let hash = crate::store::hash_token(&token);
    tx.execute("INSERT INTO tokens (token_hash, user_id, label, created_at) VALUES (?1, ?2, ?3, ?4)", params![hash, user_id, label, ts])?;
    // Every sign-in is a session: device, address and last use (security/sessions.rs).
    crate::security::sessions::mark_session(tx, &hash, crate::time::parse_ts(ts).unwrap_or_else(crate::time::system_ms))?;
    Ok(token)
}

/// The role of an active person, or `None` (unknown, deactivated or a system user).
pub fn role_of(conn: &Connection, user_id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT role FROM users WHERE id = ?1 AND kind = 'person' AND active = 1", [user_id], |r| r.get(0)).optional()
}

/// The signed-in user (`Authorization: Bearer`), or 401.
pub(crate) fn signed_in(store: &Store, headers: &HeaderMap) -> Result<String, Response> {
    crate::api::bearer_user(store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))
}

/// `signed_in`, for what decides how people sign in: passkeys, sessions, the account's email,
/// connected accounts, the workspace's sign-in settings, and API keys themselves. A personal API
/// key is refused (403), so that it never becomes a sign-in or another key. Every other token a person has passes, also those that
/// are no session, such as the first token of a self-hosted server (`TANGENT_TOKEN`).
pub(crate) fn in_person(store: &Store, headers: &HeaderMap) -> Result<String, Response> {
    let user = signed_in(store, headers)?;
    no_key(store, &crate::security::sessions::request_token_hash(headers, None).unwrap_or_default())?;
    Ok(user)
}

/// 403 when the token with this hash is a personal API key.
pub(crate) fn no_key(store: &Store, hash: &str) -> Result<(), Response> {
    match store.with_conn(|c| crate::compat::keys::is_key(c, hash)) {
        Ok(false) => Ok(()),
        Ok(true) => Err(error(StatusCode::FORBIDDEN, "An API key can't do this. Do it in the app, signed in as yourself.")),
        Err(e) => Err(internal(e)),
    }
}

/// The signed-in user if they are an admin or owner; 401 or 403 otherwise.
pub(crate) fn admin(store: &Store, headers: &HeaderMap) -> Result<String, Response> {
    let user = signed_in(store, headers)?;
    match store.with_conn(|c| role_of(c, &user)) {
        Ok(Some(r)) if crate::access::is_admin_role(&r) => Ok(user),
        Ok(_) => Err(error(StatusCode::FORBIDDEN, "only workspace admins can do this")),
        Err(e) => Err(internal(e)),
    }
}

/// Make `user_id` an owner, admin, member or guest (used for the first user a server creates).
pub fn set_role(store: &Store, user_id: &str, role: &str) -> anyhow::Result<()> {
    anyhow::ensure!(ROLES.contains(&role), "role must be one of {}", ROLES.join(", "));
    store.write_internal("", |tx, ctx| {
        tx.execute("UPDATE users SET role = ?1 WHERE id = ?2", params![role, user_id])?;
        record(tx, ctx, &schema::USERS, user_id, None)
    })
}

// ---- migration ---------------------------------------------------------------------------

const TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS team_members (
  id TEXT PRIMARY KEY,
  team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL,
  -- `member` or `owner` (teams.rs).
  role TEXT NOT NULL DEFAULT 'member',
  UNIQUE (team_id, user_id)
);
CREATE INDEX IF NOT EXISTS team_members_user ON team_members(user_id);

-- Server-side like `tokens`: not synced. The code is stored only as a SHA-256 hash.
CREATE TABLE IF NOT EXISTS invites (
  id TEXT PRIMARY KEY,
  email TEXT NOT NULL,
  role TEXT NOT NULL,
  team_ids TEXT NOT NULL DEFAULT '[]',
  code_hash TEXT NOT NULL UNIQUE,
  inviter_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  expires_ms INTEGER NOT NULL,
  accepted_at TEXT,
  user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  revoked_at TEXT
);
CREATE INDEX IF NOT EXISTS invites_email ON invites(email);

-- Pending email sign-ins. Code and link token are stored only as SHA-256 hashes.
CREATE TABLE IF NOT EXISTS email_logins (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  code_hash TEXT NOT NULL,
  link_hash TEXT NOT NULL UNIQUE,
  created_ms INTEGER NOT NULL,
  expires_ms INTEGER NOT NULL,
  attempts INTEGER NOT NULL DEFAULT 0,
  used_at TEXT
);
CREATE INDEX IF NOT EXISTS email_logins_user ON email_logins(user_id);

-- Rate-limit events: a hash of the limited key (e.g. an email address) and when it happened.
CREATE TABLE IF NOT EXISTS auth_rate (
  key TEXT NOT NULL,
  at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS auth_rate_key ON auth_rate(key, at_ms);
"#;

fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| r.get(0))?;
    Ok(n > 0)
}

fn has_table(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1", [table], |r| r.get(0))?;
    Ok(n > 0)
}

/// Add roles, membership and the auth tables. Runs on every `Store::open`; the one-time steps
/// run only when what they create is missing, so they happen once per database:
/// - adding `users.role` makes every existing person an admin (nobody loses what they could do);
/// - creating `team_members` makes every existing person a member of every existing team.
///
/// Both are recorded as ops, so replicas that sync incrementally receive them.
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let add_role = !has_column(conn, "users", "role")?;
    let add_active = !has_column(conn, "users", "active")?;
    let backfill_members = !has_table(conn, "team_members")?;
    let tx = conn.unchecked_transaction()?;
    if add_role {
        tx.execute_batch("ALTER TABLE users ADD COLUMN role TEXT NOT NULL DEFAULT 'member'")?;
        tx.execute("UPDATE users SET role = 'admin' WHERE kind = 'person'", [])?;
    }
    if add_active {
        tx.execute_batch("ALTER TABLE users ADD COLUMN active INTEGER NOT NULL DEFAULT 1")?;
    }
    tx.execute_batch(TABLES)?;
    // Team owners (teams.rs): memberships from before them are ordinary members.
    if !has_column(&tx, "team_members", "role")? {
        tx.execute_batch("ALTER TABLE team_members ADD COLUMN role TEXT NOT NULL DEFAULT 'member'")?;
    }
    let mut ctx = Ctx::new("", Some("server"), crate::time::system_ms());
    if add_role || add_active {
        let ids: Vec<String> = tx.prepare("SELECT id FROM users ORDER BY created_at")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for id in ids {
            record(&tx, &mut ctx, &schema::USERS, &id, None)?;
        }
    }
    if backfill_members {
        let pairs: Vec<(String, String)> = tx
            .prepare("SELECT t.id, u.id FROM teams t CROSS JOIN users u WHERE u.kind = 'person' ORDER BY t.created_at, u.created_at")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (team, user) in pairs {
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute("INSERT INTO team_members (id, team_id, user_id, created_at) VALUES (?1, ?2, ?3, ?4)", params![id, team, user, ctx.ts])?;
            record(&tx, &mut ctx, &schema::TEAM_MEMBERS, &id, None)?;
        }
    }
    tx.commit()
}

// ---- sync rules --------------------------------------------------------------------------

fn db_err(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

/// Membership rules for `Store::mutate`, run before the generic write:
/// - `team_members`: anyone may join an open team (create with their own `user_id`, the
///   default) or leave (delete their own row); admins and team owners add or remove others,
///   and change who owns the team; guests are added by them (`teams::check_membership`).
/// - `teams`: guests cannot create teams.
/// - `users`: people edit only their own profile (account.rs).
pub(crate) fn before_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let db = db_err(m);
    // The server itself (cycle rollover, seeding) acts with an empty actor.
    let role = if ctx.actor_id.is_empty() { Some("admin".to_string()) } else { role_of(tx, ctx.actor_id).map_err(&db)? };
    match (entity.name, m.kind.as_str()) {
        // Joining, adding, removing and owner changes: teams.rs.
        ("team_members", _) => {
            // SEC-14: a team linked to a directory group takes its members from the identity provider.
            if let Some(msg) = crate::identity::scim::membership_refusal(tx, ctx.actor_id, m, data).map_err(&db)? {
                return fail(m, msg);
            }
            return crate::teams::check_membership(tx, ctx, m, data, role.as_deref());
        }
        ("teams", "create") if role.as_deref() == Some("guest") => return fail(m, "guests cannot create teams"),
        // CUST-22: customer data is never shown to or changed by guests (customers.rs).
        // Server-side actors (the Inbound user, an installed app acting as itself) are not guests.
        (e, _) if crate::customers::is_customer_entity(e) && role.as_deref().is_none_or(|r| r == "guest") && !crate::customers::is_service_actor(tx, ctx.actor_id).map_err(&db)? => {
            return fail(m, "guests cannot see or change customer data");
        }
        // TEAM-11: workspace permission `create_teams` (members by default).
        ("teams", "create") if !ctx.actor_id.is_empty() && !crate::members::allowed(tx, "create_teams", ctx.actor_id).map_err(&db)? => {
            return fail(m, "only admins can create teams in this workspace");
        }
        // Name, handle and picture; the email changes only through `/api/account/email`.
        ("users", "update") => return crate::account::check_profile(tx, ctx, m, data),
        _ => {}
    }
    Ok(())
}

/// The person who creates a team becomes its first member and owner (teams.rs).
pub(crate) fn add_creator_membership(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team_id: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    if ctx.actor_id.is_empty() {
        return Ok(());
    }
    let person: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE id = ?1 AND kind = 'person'", [ctx.actor_id], |r| r.get(0))?;
    if person == 0 {
        return Ok(());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let added = tx.execute(
        "INSERT OR IGNORE INTO team_members (id, team_id, user_id, created_at, role) \
         SELECT ?1, ?2, ?3, ?4, CASE WHEN role = 'guest' THEN 'member' ELSE 'owner' END FROM users WHERE id = ?3",
        params![id, team_id, ctx.actor_id, ctx.ts],
    )?;
    if added > 0 {
        record(tx, ctx, &schema::TEAM_MEMBERS, &id, mid)?;
    }
    Ok(())
}

// ---- admin: roles and deactivation -------------------------------------------------------

/// `PATCH /api/users/{id}` `{role?, active?}`: see `members::update_one`.
async fn update_user(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    crate::members::update_one(&st.store, &headers, &id, &body).await
}
