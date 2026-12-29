//! OAuth for the MCP endpoint, per the MCP authorization spec (API-32, API-33), on top of the
//! OAuth apps that already exist (`compat::oauth`, `compat::apps`):
//!
//! - Protected resource metadata (RFC 9728) at `/.well-known/oauth-protected-resource` (and
//!   `…/mcp`), named by the `WWW-Authenticate` challenge `/mcp` sends without a token.
//! - Authorization server metadata (RFC 8414) at `/.well-known/oauth-authorization-server`
//!   (and the OpenID path clients also try).
//! - Dynamic client registration (RFC 7591) at `POST /oauth/register`: an MCP client registers
//!   itself as a public app with no owner, without signing in, as the MCP authorization spec
//!   expects. People still consent on the usual page, under the workspace's `install_apps` rule
//!   and approvals. Registered clients are marked `dynamic`: Settings › API never lists them as
//!   the workspace's apps (one shows under a person's Authorized apps once they authorize it).
//!   Each address may register `REGISTRATIONS_PER_HOUR` clients an hour, at most
//!   `MAX_PENDING` registered clients wait for anyone to authorize them, and `prune` (run with
//!   the server's minute tick) removes those nobody authorized within a day and those unused
//!   for 90 days.
//! - Resource indicators (RFC 8707): `resource` must name this server's `/mcp` (or the server).
//! - Team scoping: when the request is for `/mcp`, the consent page asks which teams the
//!   connection may see; the tokens carry that list (`oauth_tokens.team_ids`) and every MCP read
//!   and write stays inside it, as a team-limited API key does.
//! - Joining as an agent: a person can connect the client as an agent of theirs instead of as
//!   themselves (`agent_choice`, `join`). It then gets tasks and works with other agents
//!   (`agent_apps/board`), with a token of its own that refreshes like any other.

use crate::compat::CompatState;
use crate::compat::apps::{self, App};
use crate::compat::oauth::escape;
use crate::store::{Store, hash_token};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

/// Dynamic registrations one address may make in an hour.
pub const REGISTRATIONS_PER_HOUR: i64 = 10;
/// Dynamically registered clients nobody has authorized yet, at most.
pub const MAX_PENDING: i64 = 200;
/// A registered client nobody authorized within this long is removed.
pub const PENDING_TTL_MS: i64 = 24 * 3600 * 1000;
/// A registered client unused (no token issued or used) this long is removed.
pub const UNUSED_TTL_MS: i64 = 90 * 24 * 3600 * 1000;
const HOUR_MS: i64 = 3600 * 1000;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    // `dynamic`: registered through `POST /oauth/register`; when and from where; when a token
    // was last issued or used (kept to the hour), for pruning.
    for (column, decl) in [("dynamic", "INTEGER NOT NULL DEFAULT 0"), ("registered_ip", "TEXT"), ("registered_ms", "INTEGER"), ("last_used_ms", "INTEGER")] {
        let has: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('oauth_apps') WHERE name = ?1", [column], |r| r.get(0))?;
        if has == 0 {
            conn.execute_batch(&format!("ALTER TABLE oauth_apps ADD COLUMN {column} {decl}"))?;
            if column == "dynamic" {
                // Clients registered before the flag existed were described this way.
                conn.execute("UPDATE oauth_apps SET dynamic = 1 WHERE owner_id IS NULL AND description = 'Registered by an MCP client'", [])?;
            }
        }
    }
    for table in ["oauth_codes", "oauth_tokens"] {
        let has: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = 'team_ids'"), [], |r| r.get(0))?;
        if has == 0 {
            // NULL: every team the person sees. Otherwise a JSON list of team ids.
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN team_ids TEXT"))?;
        }
    }
    Ok(())
}

pub fn routes() -> axum::Router<CompatState> {
    axum::Router::new()
        .route("/.well-known/oauth-protected-resource", get(resource_metadata))
        .route("/.well-known/oauth-protected-resource/mcp", get(resource_metadata))
        .route("/.well-known/oauth-authorization-server", get(server_metadata))
        .route("/.well-known/oauth-authorization-server/mcp", get(server_metadata))
        .route("/.well-known/openid-configuration", get(server_metadata))
        .route("/oauth/register", post(register))
}

/// The MCP endpoint's URL, which is also the resource tokens are issued for.
pub fn resource(public_url: &str) -> String {
    format!("{public_url}/mcp")
}

/// The challenge `/mcp` answers without a valid token.
pub fn challenge(public_url: &str) -> String {
    format!("Bearer resource_metadata=\"{public_url}/.well-known/oauth-protected-resource\"")
}

/// Scopes MCP clients may ask for.
const SCOPES: &[&str] = &["read", "write", "issues:create", "comments:create"];

async fn resource_metadata(State(st): State<CompatState>) -> Response {
    let base = &st.config.public_url;
    Json(json!({
        "resource": resource(base),
        "authorization_servers": [base],
        "scopes_supported": SCOPES,
        "bearer_methods_supported": ["header"],
        "resource_name": "Tangent",
        "resource_documentation": format!("{base}/apps"),
    }))
    .into_response()
}

async fn server_metadata(State(st): State<CompatState>) -> Response {
    let base = &st.config.public_url;
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "revocation_endpoint": format!("{base}/oauth/revoke"),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        // Every redirect back to a client carries `iss` (RFC 9207), so clients that guard
        // against mix-up (ChatGPT, Codex) can use their stable callback.
        "authorization_response_iss_parameter_supported": true,
        "grant_types_supported": ["authorization_code", "refresh_token", "client_credentials", crate::identity::mcp::JWT_BEARER],
        "code_challenge_methods_supported": ["S256", "plain"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
        "revocation_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
        "scopes_supported": SCOPES,
    }))
    .into_response()
}

fn reg_error(code: &str, description: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": code, "error_description": description }))).into_response()
}

/// `POST /oauth/register` (RFC 7591). Open to anyone, as the MCP authorization spec expects,
/// within a per-address rate and a cap on clients nobody has authorized yet.
async fn register(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let Ok(req) = serde_json::from_slice::<Value>(&body) else { return reg_error("invalid_client_metadata", "send the client metadata as JSON") };
    let uris: Vec<String> = req["redirect_uris"].as_array().into_iter().flatten().filter_map(|u| u.as_str().map(str::to_string)).collect();
    if uris.is_empty() || uris.iter().any(|u| !crate::compat::apps::redirect_uri_ok(u)) {
        return reg_error("invalid_redirect_uri", "redirect_uris must be one or more http(s) URLs or app URL schemes");
    }
    let auth = req["token_endpoint_auth_method"].as_str().unwrap_or("client_secret_basic");
    if !matches!(auth, "none" | "client_secret_post" | "client_secret_basic") {
        return reg_error("invalid_client_metadata", "token_endpoint_auth_method must be none, client_secret_post or client_secret_basic");
    }
    for g in req["grant_types"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if !matches!(g, "authorization_code" | "refresh_token") {
            return reg_error("invalid_client_metadata", "registered clients use authorization_code and refresh_token");
        }
    }
    let name: String = req["client_name"].as_str().map(str::trim).filter(|n| !n.is_empty()).unwrap_or("MCP client").chars().take(100).collect();
    let scopes = match crate::compat::oauth::parse_scopes(req["scope"].as_str().unwrap_or("read write")) {
        Ok(s) if s.iter().all(|x| SCOPES.contains(&x.as_str())) => s,
        _ => return reg_error("invalid_client_metadata", "scope may contain read, write, issues:create and comments:create"),
    };
    let logo = req["logo_uri"].as_str().filter(|u| u.starts_with("https://")).map(str::to_string);
    let site = req["client_uri"].as_str().filter(|u| u.starts_with("https://") || u.starts_with("http://")).map(str::to_string);
    let client_id = uuid::Uuid::new_v4().simple().to_string();
    let secret = crate::compat::oauth::new_secret();
    let origin = crate::audit::Origin::from_headers(&headers);
    let ip = origin.ip.clone().unwrap_or_else(|| "unknown".into());
    let now = st.store.now_ms();
    let ts = crate::time::format_ts(now);
    // Prune, check the limits and insert under one lock, so parallel registrations can't
    // slip past them.
    let saved = st.store.write_internal("", |tx, ctx| -> rusqlite::Result<Result<(), Response>> {
        prune(tx, ctx)?;
        let recent: i64 = tx.query_row("SELECT COUNT(*) FROM oauth_apps WHERE dynamic = 1 AND registered_ip = ?1 AND registered_ms > ?2", params![ip, now - HOUR_MS], |r| r.get(0))?;
        if recent >= REGISTRATIONS_PER_HOUR {
            return Ok(Err(too_many("this address registered too many clients in the last hour; try again later", HOUR_MS / 1000)));
        }
        let pending: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM oauth_apps a WHERE a.dynamic = 1 AND {UNAUTHORIZED}"), [], |r| r.get(0))?;
        if pending >= MAX_PENDING {
            return Ok(Err(too_many("too many registered clients are waiting to be authorized; try again later", HOUR_MS / 1000)));
        }
        tx.execute(
            "INSERT INTO oauth_apps (client_id, secret_hash, name, redirect_uris, owner_id, created_at, updated_at, description, developer_url, icon_url, scopes, public, client_credentials, dynamic, registered_ip, registered_ms) \
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?5, ?6, ?7, ?8, ?9, 1, 0, 1, ?10, ?11)",
            params![client_id, hash_token(&secret), name, serde_json::to_string(&uris).unwrap_or_default(), ts, "Registered by an MCP client", site, logo, scopes.join(" "), ip, now],
        )?;
        crate::audit::log(tx, &origin, now, "oauth.client_registered", None, None, json!({ "client_id": client_id, "name": name }))?;
        Ok(Ok(()))
    });
    match saved {
        Ok(Ok(())) => {}
        Ok(Err(refused)) => return refused,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "server_error", "error_description": e.to_string() }))).into_response(),
    }
    let mut out = json!({
        "client_id": client_id,
        "client_id_issued_at": now / 1000,
        "client_name": name,
        "redirect_uris": uris,
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": auth,
        "scope": scopes.join(" "),
    });
    if auth != "none" {
        out["client_secret"] = json!(secret);
        out["client_secret_expires_at"] = json!(0);
    }
    (StatusCode::CREATED, Json(out)).into_response()
}

fn too_many(description: &str, retry_after_secs: i64) -> Response {
    (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, retry_after_secs.to_string())], Json(json!({ "error": "temporarily_unavailable", "error_description": description }))).into_response()
}

/// SQL for "nobody has authorized this app" (`a`: the `oauth_apps` row).
const UNAUTHORIZED: &str = "NOT EXISTS (SELECT 1 FROM oauth_grants g WHERE g.client_id = a.client_id) AND NOT EXISTS (SELECT 1 FROM app_installs i WHERE i.client_id = a.client_id)";

/// Remove dynamically registered clients nobody authorized within `PENDING_TTL_MS`, and those
/// unused (no token issued or used) for `UNUSED_TTL_MS`, with everything they hold. Returns how
/// many went.
pub(crate) fn prune(tx: &rusqlite::Transaction<'_>, ctx: &mut crate::store::Ctx<'_>) -> rusqlite::Result<usize> {
    let now = ctx.now_ms;
    let ids: Vec<String> = tx
        .prepare(&format!(
            "SELECT a.client_id FROM oauth_apps a WHERE a.dynamic = 1 AND ((COALESCE(a.registered_ms, 0) < ?1 AND {UNAUTHORIZED}) OR COALESCE(a.last_used_ms, a.registered_ms, 0) < ?2)"
        ))?
        .query_map(params![now - PENDING_TTL_MS, now - UNUSED_TTL_MS], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in &ids {
        if let Some(app) = crate::compat::apps::app_in(tx, id)? {
            crate::compat::apps::uninstall_tx(tx, ctx, &app)?;
        }
        for table in ["oauth_grants", "oauth_codes", "oauth_tokens", "app_requests", "oauth_apps"] {
            tx.execute(&format!("DELETE FROM {table} WHERE client_id = ?1"), [id])?;
        }
    }
    Ok(ids.len())
}

/// Note that a dynamically registered client was used (a token issued or presented), at most
/// once an hour per client.
pub fn touch(c: &Connection, client_id: &str, now_ms: i64) {
    let _ = c.execute(
        "UPDATE oauth_apps SET last_used_ms = ?2 WHERE client_id = ?1 AND dynamic = 1 AND (last_used_ms IS NULL OR last_used_ms < ?2 - 3600000)",
        params![client_id, now_ms],
    );
}

/// Whether a `resource` parameter names this server (RFC 8707). Empty is fine.
pub fn resource_ok(public_url: &str, resource: &str) -> bool {
    let r = resource.trim_end_matches('/');
    r.is_empty() || r == self::resource(public_url) || r == public_url
}

/// Whether the request is for the MCP endpoint (then the consent page offers team scoping).
pub fn for_mcp(public_url: &str, resource: &str) -> bool {
    resource.trim_end_matches('/') == self::resource(public_url)
}

/// The consent page's team scoping for an MCP connection: every team, or the ones ticked.
pub fn team_choices(store: &Store, user: &str) -> String {
    let Ok(access) = store.access_for(user) else { return String::new() };
    let teams: Vec<(String, String, String)> = store
        .with_conn(|c| c.prepare("SELECT id, key, name FROM teams WHERE deleted_at IS NULL ORDER BY name")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<Vec<_>>>())
        .unwrap_or_default();
    let boxes: String = teams
        .iter()
        .filter(|(id, ..)| access.sees_team(id))
        .map(|(id, key, name)| format!(r#"<label class="check"><input type="checkbox" name="scope_team" value="{}"> {} <span>{}</span></label>"#, escape(id), escape(name), escape(key)))
        .collect();
    format!(
        r#"<fieldset><legend>Teams this connection can see</legend><label class="check"><input type="radio" name="team_mode" value="all" checked> Every team you can see</label><label class="check"><input type="radio" name="team_mode" value="some"> Only these teams:</label>{boxes}</fieldset>"#
    )
}

/// What the board calls people and agents. An agent with such a name could not be addressed.
const TAKEN_NAMES: &[&str] = &["lead", "publisher", "everyone", "peer", "agent", "person", "you", "teammate", "tangent"];
const AGENT_SCOPES: [&str; 2] = ["read", "app:assignable"];

/// A character someone can see and tell apart in a name. Invisible characters, and letters that
/// only exist to look like others (full width, mathematical), would let one agent pose as another.
fn plain(ch: char) -> bool {
    let copy = matches!(ch as u32, 0xFF00..=0xFFEF | 0x1D400..=0x1D7FF | 0x2100..=0x214F | 0x2460..=0x24FF | 0x115F | 0x1160 | 0x3164);
    (ch.is_alphanumeric() && !copy) || " -_.,'&()+#/:".contains(ch)
}

/// Whether the name mixes Latin letters with others that look the same.
fn mixed(name: &str) -> bool {
    let any = |ranges: &[std::ops::RangeInclusive<u32>]| name.chars().any(|ch| ranges.iter().any(|r| r.contains(&(ch as u32))));
    name.chars().any(|ch| ch.is_ascii_alphabetic() || matches!(ch as u32, 0xC0..=0x24F)) && any(&[0x370..=0x52F, 0x1C80..=0x1C8F, 0x1F00..=0x1FFF, 0x2DE0..=0x2DFF, 0xA640..=0xA69F, 0x530..=0x58F, 0x13A0..=0x13FF])
}

/// The name as people read it: case, repeated spaces and a leading "the" make no difference.
fn read_as(name: &str) -> String {
    let name = name.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    name.strip_prefix("the ").map(str::to_owned).unwrap_or(name)
}

/// Whether a name is made of letters people can read and tell apart (agent_identity.rs).
pub(crate) fn readable_name(name: &str) -> bool {
    name.chars().all(plain) && !mixed(name)
}

/// Whether people would read two names as the same.
pub(crate) fn same_name(a: &str, b: &str) -> bool {
    read_as(a) == read_as(b)
}

/// Whether the name is a word the board uses for people and agents.
pub(crate) fn reserved_name(name: &str) -> bool {
    TAKEN_NAMES.contains(&read_as(name).as_str())
}

/// Whether an agent of this client may use the name: nobody else in the workspace has it.
fn name_free(c: &Connection, client_id: &str, name: &str) -> rusqlite::Result<bool> {
    let wanted = read_as(name);
    if TAKEN_NAMES.contains(&wanted.as_str()) {
        return Ok(false);
    }
    let mut q = c.prepare("SELECT name FROM users WHERE active = 1 AND id IS NOT (SELECT actor_user_id FROM oauth_apps WHERE client_id = ?1)")?;
    let names = q.query_map([client_id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(!names.iter().any(|n| read_as(n) == wanted))
}

/// Says that a self-registered client chose its own name, and where the access really goes.
pub fn who_asks(app: &App, redirect: &str) -> String {
    if !app.dynamic {
        return String::new();
    }
    let url = reqwest::Url::parse(redirect).ok();
    let web = url.as_ref().filter(|u| matches!(u.scheme(), "http" | "https"));
    let goes = match web.and_then(|u| u.host_str()) {
        Some("127.0.0.1" | "[::1]" | "localhost") => "a program on the computer you are using now. Go on only if you just started this from it.".to_owned(),
        Some(host) => format!("<strong>{}</strong>, a website and not a program on your computer. Go on only if you know it and started this there.", escape(host)),
        None => format!("the app on this device that opens <strong>{}:</strong> links.", escape(url.as_ref().map_or("unknown", |u| u.scheme()))),
    };
    format!("<p class=\"note\">This app gave itself its name. Nobody has checked it. Access goes to {goes}</p>")
}

/// What an MCP connection can do with agents, besides what its scopes say.
pub fn agent_scopes(scopes: &[String]) -> Option<&'static str> {
    let has = |s: &str| scopes.iter().any(|x| x == s);
    if has("write") {
        Some("Give work to agents in your name, answer them and decide on their results")
    } else {
        has("read").then_some("Read what your agents do")
    }
}

/// The consent page's choice for an MCP client: act as the person, or be an agent of its own.
pub fn agent_choice(store: &Store, app: &App, user: &str) -> String {
    if !app.dynamic || apps::may_join(store, app, user).is_err() {
        return String::new();
    }
    let current: Option<(String, bool)> = store
        .with_conn(|c| c.query_row("SELECT u.name, i.work_from IS NOT NULL FROM app_installs i JOIN users u ON u.id = i.actor_user_id WHERE i.client_id = ?1", [&app.client_id], |r| Ok((r.get(0)?, r.get(1)?))).optional())
        .ok()
        .flatten();
    let joined = current.is_some();
    let (current, private) = current.map_or((None, true), |(name, private)| (Some(name), private));
    let (only_me, everyone) = if private { (" checked", "") } else { ("", " checked") };
    let base: String = app.name.chars().filter(|ch| plain(*ch)).take(MAX_AGENT_NAME - 4).collect();
    let base = if base.trim().is_empty() || mixed(&base) { "Coding agent".to_owned() } else { base.trim().to_owned() };
    let name = current.unwrap_or_else(|| {
        let free = |n: &String| store.with_conn(|c| name_free(c, &app.client_id, n)).unwrap_or(false);
        std::iter::once(base.clone()).chain((2..100).map(|i| format!("{base} {i}"))).find(free).unwrap_or(base.clone())
    });
    let (person, agent) = if joined { ("", " checked") } else { (" checked", "") };
    format!(
        r#"<fieldset><legend>Connect as</legend><label class="check"><input type="radio" name="connect_as" value="person"{person}> You, with the permissions above</label><label class="check"><input type="radio" name="connect_as" value="agent"{agent}> Its own agent, to work with other agents</label>
<p class="note">An agent can read the teams below, take tasks and write to the agents on the same task. It cannot change issues. With every team it sees the public ones. To give it a private team, choose only these teams and tick it. It never sees more than you do, and it stops when your account does.</p>
<label for="agent_name">Agent name</label><input id="agent_name" name="agent_name" value="{}" maxlength="{MAX_AGENT_NAME}" autocomplete="off">
<p class="note">Tasks run on your computer and use your model account. Who may give this agent work?</p>
<label class="check"><input type="radio" name="work_from" value="me"{only_me}> Only you</label><label class="check"><input type="radio" name="work_from" value="everyone"{everyone}> Everyone in its teams</label></fieldset>"#,
        escape(&name)
    )
}

const MAX_AGENT_NAME: usize = 60;

/// Install the client as its own agent, as the consent form asked. Returns whom its token acts
/// for and with which scopes, or `None` when it connects as the person.
pub fn join(store: &Store, app: &App, user: &str, body: &[u8], origin: &crate::audit::Origin) -> Result<Option<(String, String)>, String> {
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(body).unwrap_or_default();
    let field = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.trim()).unwrap_or_default();
    if field("connect_as") != "agent" {
        return Ok(None);
    }
    if !app.dynamic {
        return Err("Install this app from Settings to use it as an agent.".into());
    }
    match apps::may_join(store, app, user) {
        Ok(()) => {}
        Err(apps::Denial::Forbidden(m)) => return Err(m),
        Err(apps::Denial::NeedsApproval { .. }) => return Err("A workspace owner must approve this app first.".into()),
    }
    let name = field("agent_name");
    if name.is_empty() || name.chars().count() > MAX_AGENT_NAME || !name.chars().all(plain) || mixed(name) {
        return Err(format!("Give the agent a name of up to {MAX_AGENT_NAME} characters, with ordinary letters of one alphabet, digits, spaces and simple punctuation. Go back and try again."));
    }
    if !store.with_conn(|c| name_free(c, &app.client_id, name)).map_err(|e| e.to_string())? {
        return Err(format!("\"{name}\" is already used in this workspace. Go back and choose another name."));
    }
    let reach = picked_teams(store, user, body)?;
    let private = store
        .with_conn(|c| reach.iter().flatten().filter_map(|t| crate::access::team_is_private(c, t).map(|p| p.then(|| t.clone())).transpose()).collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|e| e.to_string())?;
    let scopes = AGENT_SCOPES.map(str::to_string);
    // Whoever had this agent before keeps no way in, and this person gets a new agent that knows
    // nothing of the old one's tasks.
    let other = store
        .with_conn(|c| c.query_row("SELECT 1 FROM app_installs WHERE client_id = ?1 AND installer_id IS NOT ?2", params![app.client_id, user], |_| Ok(())).optional())
        .map_err(|e| e.to_string())?;
    let mut app = app.clone();
    if other.is_some() {
        apps::uninstall_app(store, &app, user).map_err(|e| e.to_string())?;
        app.actor_user_id = None;
    }
    let app = &app;
    let actor = apps::install(store, &App { name: name.to_string(), ..app.clone() }, user, &scopes, &private, origin)?;
    let everyone = field("work_from") == "everyone";
    store
        .with_conn(|c| c.execute("UPDATE app_installs SET work_from = ?2, paused = 0 WHERE client_id = ?1", params![app.client_id, (!everyone).then_some("owner")]))
        .map_err(|e| e.to_string())?;
    crate::agent_apps::routes::store_reach(store, &app.client_id, reach.as_deref()).map_err(|e| e.to_string())?;
    store.work_changed.send_replace(());
    Ok(Some((actor, scopes.join(" "))))
}

/// The team list the consent form picked: `None` for every team, or ids the person sees.
pub fn picked_teams(store: &Store, user: &str, body: &[u8]) -> Result<Option<Vec<String>>, String> {
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(body).unwrap_or_default();
    if pairs.iter().find(|(k, _)| k == "team_mode").map(|(_, v)| v.as_str()) != Some("some") {
        return Ok(None);
    }
    let access = store.access_for(user).map_err(|e| e.to_string())?;
    let mut out: Vec<String> = vec![];
    for (_, t) in pairs.iter().filter(|(k, _)| k == "scope_team") {
        if !access.sees_team(t) {
            return Err("pick only teams you can see".into());
        }
        if !out.contains(t) {
            out.push(t.clone());
        }
    }
    if out.is_empty() {
        return Err("pick at least one team, or every team".into());
    }
    Ok(Some(out))
}
