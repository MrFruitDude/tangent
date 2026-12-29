//! OAuth 2.0 in Linear's shape: `/oauth/authorize` (authorization code, with state and PKCE),
//! `/oauth/token` (code, refresh and client-credentials grants), `/oauth/revoke`.
//! App registration, management and approvals live in `apps.rs`.
//!
//! - Consent happens in the browser. The page signs the person in with an emailed code (the
//!   same `/api/auth/email/*` endpoints the apps use) and keeps that sign-in in an HttpOnly,
//!   SameSite=Lax cookie scoped to `/oauth`; approving needs a CSRF token derived from it.
//!   Pasting a Tangent token or API key into the page still works.
//! - Each person's consent is a grant (`oauth_grants`): asking again with more scopes widens it,
//!   and the page marks which permissions are new. People see and revoke their grants (SEC-10).
//! - `actor=app` installs the app for the workspace (admins only): it acts as its own system
//!   user, sees the public teams plus the private teams the admin picked, and may label what it
//!   creates with an outside person's name and avatar (`createAsUser`, `displayIconUrl`).
//! - Time comes from the store clock, so tests can move it.

use super::{Caller, CompatState, Credential, apps};
use crate::store::{Store, hash_token};
use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use rusqlite::{OptionalExtension, params};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const CODE_TTL_MS: i64 = 10 * 60 * 1000;
const ACCESS_TTL_SECS: i64 = 24 * 3600 - 1;
/// Refresh tokens last 30 days from issue; each refresh issues a fresh pair.
const REFRESH_TTL_MS: i64 = 30 * 24 * 3600 * 1000;
/// Client-credentials tokens last 30 days and have no refresh token.
const CLIENT_TTL_SECS: i64 = 30 * 24 * 3600 - 1;
/// The browser sign-in cookie for consent pages.
pub const SESSION_COOKIE: &str = "tangent_oauth";

/// Scopes only an app acting as itself (`actor=app`) may request. `customer:write` lets an app
/// without `write` change customers and requests (`compat/customers.rs`); the initiative scopes
/// are accepted and recorded but guard nothing yet.
/// `app:mentionable` and `app:assignable` make the install an agent people can mention and
/// delegate issues to (`agent_apps/`).
pub const APP_ONLY_SCOPES: &[&str] = &["customer:read", "customer:write", "initiative:read", "initiative:write", "app:mentionable", "app:assignable"];

/// A new client secret (dynamic client registration, `mcp_auth.rs`).
pub fn new_secret() -> String {
    random("tangent_secret_")
}

pub(crate) fn random(prefix: &str) -> String {
    format!("{prefix}{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// The user and scopes behind an OAuth access token, if it is valid and unexpired.
pub fn access_caller(store: &Store, token: &str) -> Option<Caller> {
    let row: Option<(String, String, Option<i64>, String, Option<String>)> = store.with_conn(|c| {
        c.query_row(
            "SELECT t.user_id, t.scopes, t.expires_at, t.client_id, t.team_ids FROM oauth_tokens t JOIN users u ON u.id = t.user_id \
             WHERE t.token_hash = ?1 AND t.kind = 'access' AND u.active = 1",
            [hash_token(token)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .ok()
        .flatten()
    });
    let (user_id, scopes, expires, client_id, teams) = row?;
    if expires.is_some_and(|e| e <= store.now_ms()) {
        return None;
    }
    // A client MCP tools registered themselves is pruned once unused for long (`mcp_auth.rs`).
    store.with_conn(|c| crate::mcp_auth::touch(c, &client_id, store.now_ms()));
    // A connection limited to some teams at consent (`mcp_auth.rs`).
    let teams = teams.and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok()).map(|t| t.into_iter().collect());
    Some(Caller { user_id, scopes: Some(scopes.split_whitespace().map(str::to_string).collect()), credential: Credential::OAuth(client_id), teams })
}

/// Parse a comma- or space-separated scope list. `read` is always granted, as in Linear.
pub fn parse_scopes(raw: &str) -> Result<Vec<String>, String> {
    let mut out = vec!["read".to_string()];
    for s in raw.split([',', ' ']).map(str::trim).filter(|s| !s.is_empty()) {
        if !super::SCOPES.contains(&s) && !APP_ONLY_SCOPES.contains(&s) {
            return Err(format!("unknown scope `{s}`; Tangent supports {}, {}", super::SCOPES.join(", "), APP_ONLY_SCOPES.join(", ")));
        }
        if !out.iter().any(|x| x == s) {
            out.push(s.to_string());
        }
    }
    Ok(out)
}

/// Scopes valid for this actor: `admin` is for people only, the app-only ones for app actors.
fn check_actor_scopes(scopes: &[String], actor: &str) -> Result<(), String> {
    if actor == "app" && scopes.iter().any(|s| s == "admin") {
        return Err("the `admin` scope cannot be granted to an app acting as itself".into());
    }
    if actor != "app"
        && let Some(s) = scopes.iter().find(|s| APP_ONLY_SCOPES.contains(&s.as_str()))
    {
        return Err(format!("the `{s}` scope is only for apps installed with actor=app"));
    }
    Ok(())
}

pub(crate) fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn with_query(base: &str, pairs: &[(&str, &str)]) -> String {
    let q: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect();
    format!("{base}{}{}", if base.contains('?') { '&' } else { '?' }, q.join("&"))
}

pub(crate) fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn error_page(message: &str) -> Response {
    apps::html(StatusCode::BAD_REQUEST, "Authorization failed", &format!("<h1>Authorization failed</h1><p class=\"lede\">{}</p>", escape(message)), None)
}

// ---- browser session --------------------------------------------------------------------

/// The person signed in to consent pages, from the `tangent_oauth` cookie: (user, session token).
pub fn session(store: &Store, headers: &HeaderMap) -> Option<(String, String)> {
    let cookies = headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).map(str::trim).collect::<Vec<_>>();
    let token = cookies.iter().find_map(|c| c.strip_prefix(&format!("{SESSION_COOKIE}=")))?.to_string();
    store.authenticate(&token).map(|u| (u, token))
}

/// The CSRF token for forms on consent pages: tied to the session, so another site cannot forge it.
pub fn csrf_for(session_token: &str) -> String {
    hash_token(&format!("csrf:{session_token}"))
}

/// `POST /oauth/session` `{token}`: keep an email sign-in as the consent pages' session cookie.
/// `DELETE /oauth/session` signs out (and deletes that sign-in).
pub async fn start_session(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    // JSON only: a cross-site form cannot send it without a preflight, so another site cannot
    // sign a visitor in to an account of its choosing (login CSRF).
    let json_body = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("application/json"));
    if !json_body {
        return (StatusCode::UNSUPPORTED_MEDIA_TYPE, Json(json!({ "error": { "message": "send {\"token\": …} as application/json" } }))).into_response();
    }
    let token = serde_json::from_slice::<serde_json::Value>(&body).ok().and_then(|v| v["token"].as_str().map(str::to_string)).unwrap_or_default();
    if st.store.authenticate(&token).is_none() {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "message": "that sign-in did not work; request a new code" } }))).into_response();
    }
    let secure = if st.config.public_url.starts_with("https://") { "; Secure" } else { "" };
    let cookie = format!("{SESSION_COOKIE}={token}; Path=/oauth; HttpOnly; SameSite=Lax; Max-Age=2592000{secure}");
    let mut res = Json(json!({ "ok": true })).into_response();
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    res
}

pub async fn end_session(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Some((_, token)) = session(&st.store, &headers) {
        let _ = st.store.with_conn(|c| c.execute("DELETE FROM tokens WHERE token_hash = ?1", [hash_token(&token)]));
    }
    let mut res = Json(json!({ "ok": true })).into_response();
    res.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_static("tangent_oauth=; Path=/oauth; HttpOnly; SameSite=Lax; Max-Age=0"));
    res
}

// ---- authorize ---------------------------------------------------------------------------

type Params = HashMap<String, String>;

/// A stored authorization code: user, redirect URI, scopes, PKCE challenge and method, expiry.
type CodeRow = (String, String, String, Option<String>, Option<String>, i64, Option<String>);

/// A stored refresh token: grant, user, scopes, expiry, how it was issued (`via`).
type RefreshRow = (String, String, String, Option<i64>, Option<String>, Option<String>);

fn p<'a>(q: &'a Params, k: &str) -> &'a str {
    q.get(k).map(String::as_str).unwrap_or("")
}

fn actor(q: &Params) -> &str {
    if p(q, "actor") == "app" { "app" } else { "user" }
}

/// Check the request parts that must be right before we may redirect back to the app.
fn validate(st: &CompatState, q: &Params) -> Result<(apps::App, Vec<String>), Response> {
    let Some(app) = apps::app(&st.store, p(q, "client_id")) else { return Err(error_page("Unknown client_id.")) };
    let redirect = p(q, "redirect_uri");
    if !apps::redirect_matches(&app.redirect_uris, redirect) {
        return Err(error_page("redirect_uri does not match any URL registered for this app."));
    }
    let back = |error: &str, description: &str| {
        Redirect::to(&with_query(redirect, &[("error", error), ("error_description", description), ("state", p(q, "state")), ("iss", &st.config.public_url)])).into_response()
    };
    if p(q, "response_type") != "code" {
        return Err(back("unsupported_response_type", "only response_type=code is supported"));
    }
    if !matches!(p(q, "code_challenge_method"), "" | "S256" | "plain") {
        return Err(back("invalid_request", "code_challenge_method must be S256 or plain"));
    }
    if !matches!(p(q, "actor"), "" | "user" | "app") {
        return Err(back("invalid_request", "actor must be user or app"));
    }
    if !crate::mcp_auth::resource_ok(&st.config.public_url, p(q, "resource")) {
        return Err(back("invalid_target", "resource must be this server's /mcp endpoint"));
    }
    // A client MCP tools registered themselves may leave scope out: it gets what it registered
    // (RFC 6749 §3.3's pre-defined default), as `mcp_auth.rs` records it.
    let asked = if p(q, "scope").trim().is_empty() && app.dynamic { app.scopes.as_str() } else { p(q, "scope") };
    let scopes = parse_scopes(asked).and_then(|s| check_actor_scopes(&s, actor(q)).map(|_| s));
    match scopes {
        Ok(scopes) => Ok((app, scopes)),
        Err(e) => Err(back("invalid_scope", &e)),
    }
}

const FLOW_KEYS: &[&str] = &["client_id", "redirect_uri", "response_type", "scope", "state", "code_challenge", "code_challenge_method", "actor", "resource", "include_granted_scopes"];

/// Consent page. Signed in (cookie): who you are, what the app asks for (new permissions
/// marked), and Approve/Deny. Not signed in: an email-code sign-in, or paste a token.
pub async fn authorize_page(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<Params>) -> Response {
    let (st, q, headers) = (&st, &q, &headers);
    let (app, scopes) = match validate(st, q) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let hidden: String = FLOW_KEYS.iter().map(|k| format!(r#"<input type="hidden" name="{k}" value="{}">"#, escape(p(q, k)))).collect();
    let actor = actor(q);
    let lede = if actor == "app" {
        format!("<p class=\"lede\"><strong>{}</strong> wants to be installed for the whole workspace. It will act as itself, not as you, with these permissions:</p>", escape(&app.name))
    } else {
        format!("<p class=\"lede\"><strong>{}</strong> wants to access your Tangent workspace as you, with these permissions:</p>", escape(&app.name))
    };
    let by = app.developer.as_deref().filter(|d| !d.is_empty()).map(|d| format!("<p class=\"note\">Made by {}</p>", escape(d))).unwrap_or_default() + &crate::mcp_auth::who_asks(&app, p(q, "redirect_uri"));
    let mcp = actor != "app" && crate::mcp_auth::for_mcp(&st.config.public_url, p(q, "resource"));
    let agents = crate::mcp_auth::agent_scopes(&scopes).filter(|_| mcp);

    let Some((user, session_token)) = session(&st.store, headers) else {
        // Not signed in: sign in by email here (or paste a token).
        let list = scope_list(&scopes, &[], agents);
        let body = format!(
            "<h1>Authorize {name}</h1>{by}{lede}{list}{signin}",
            name = escape(&app.name),
            signin = apps::signin(
                st.config.mail,
                &hidden,
                r#"<button class="secondary" name="decision" value="deny" formnovalidate>Deny</button><button name="decision" value="approve">Continue</button>"#
            ),
        );
        return apps::consent_html(StatusCode::OK, &format!("Authorize {}", app.name), &body, Some(apps::SIGNIN_SCRIPT), p(q, "redirect_uri"));
    };

    let me: (String, Option<String>) =
        st.store.with_conn(|c| c.query_row("SELECT name, email FROM users WHERE id = ?1", [&user], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap_or_default();
    let signed = format!("<p class=\"who\">Signed in as <strong>{}</strong>{}</p>", escape(&me.0), me.1.map(|e| format!(" · {}", escape(&e))).unwrap_or_default());
    match apps::may_authorize(&st.store, &app, &user, actor) {
        Ok(()) => {}
        Err(apps::Denial::Forbidden(msg)) => return error_page(&msg),
        Err(apps::Denial::NeedsApproval { pending }) => {
            let body = if pending {
                format!("<h1>Waiting for approval</h1>{signed}<p class=\"lede\">You asked a workspace owner to approve <strong>{}</strong>. You'll get a notification in your inbox when they decide.</p>", escape(&app.name))
            } else {
                format!(
                    r#"<h1>Ask to use {name}</h1>{signed}{by}<p class="lede">Your workspace asks members to get a workspace owner's approval before connecting outside apps. Tell them why you need <strong>{name}</strong>; they'll be notified.</p>{list}
<form method="post" action="/oauth/request">{hidden}<input type="hidden" name="csrf" value="{csrf}">
<label for="reason">Why do you need it?</label><textarea id="reason" name="reason" rows="3" maxlength="500" required></textarea>
<div class="row"><button type="submit">Request approval</button></div></form>"#,
                    name = escape(&app.name),
                    list = scope_list(&scopes, &[], agents),
                    csrf = csrf_for(&session_token),
                )
            };
            return apps::html(StatusCode::OK, &format!("Ask to use {}", app.name), &body, None);
        }
    }
    let granted = if actor == "app" { apps::install_scopes(&st.store, &app.client_id) } else { apps::grant_scopes(&st.store, &user, &app.client_id) };
    let teams = if actor == "app" {
        apps::private_team_choices(&st.store, &user, &app.client_id) + &crate::agent_apps::routes::reach_choices(&st.store, &user, &app.client_id, &scopes)
    } else if mcp {
        crate::mcp_auth::agent_choice(&st.store, &app, &user) + &crate::mcp_auth::team_choices(&st.store, &user)
    } else {
        String::new()
    };
    let body = format!(
        r#"<h1>Authorize {name}</h1>{signed}{by}{lede}{list}
<form method="post" action="/oauth/authorize">{hidden}<input type="hidden" name="csrf" value="{csrf}">{teams}
<div class="row"><button class="secondary" name="decision" value="deny" formnovalidate>Deny</button><button name="decision" value="approve">{verb}</button></div></form>"#,
        name = escape(&app.name),
        list = scope_list(&scopes, &granted, agents),
        csrf = csrf_for(&session_token),
        verb = if actor == "app" { "Install" } else { "Authorize" },
    );
    apps::consent_html(StatusCode::OK, &format!("Authorize {}", app.name), &body, None, p(q, "redirect_uri"))
}

/// The permission list; scopes not already in `granted` are marked new once something was granted.
/// `more`: one permission no scope names.
fn scope_list(scopes: &[String], granted: &[String], more: Option<&str>) -> String {
    let items: String = scopes
        .iter()
        .map(|s| {
            let new = !granted.is_empty() && !granted.iter().any(|g| g == s);
            format!("<li><span>{}</span>{}</li>", escape(apps::scope_label(s)), if new { "<em class=\"new\">New</em>" } else { "" })
        })
        .collect();
    let more = more.map(|m| format!("<li><span>{}</span></li>", escape(m))).unwrap_or_default();
    format!("<ul class=\"scopes\">{items}{more}</ul>")
}

/// Form fields, keeping repeated `team` values.
fn form_fields(body: &[u8]) -> (Params, Vec<String>) {
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(body).unwrap_or_default();
    let teams = pairs.iter().filter(|(k, _)| k == "team").map(|(_, v)| v.clone()).collect();
    (pairs.into_iter().filter(|(k, _)| k != "team").collect(), teams)
}

/// Who submitted a consent form: a pasted token, or the session cookie with its CSRF token.
fn submitter(st: &CompatState, headers: &HeaderMap, q: &Params) -> Option<String> {
    let pasted = p(q, "token").trim();
    if !pasted.is_empty() {
        return st.store.authenticate(pasted);
    }
    let (user, token) = session(&st.store, headers)?;
    (p(q, "csrf") == csrf_for(&token)).then_some(user)
}

pub async fn authorize_submit(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let (q, teams) = form_fields(&body);
    let (app, scopes) = match validate(&st, &q) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let redirect = p(&q, "redirect_uri");
    if p(&q, "decision") != "approve" {
        return Redirect::to(&with_query(redirect, &[("error", "access_denied"), ("state", p(&q, "state")), ("iss", &st.config.public_url)])).into_response();
    }
    let Some(user_id) = submitter(&st, &headers, &q) else {
        return error_page("You are not signed in, or the form expired. Go back, reload the page and try again.");
    };
    let actor = actor(&q);
    match apps::may_authorize(&st.store, &app, &user_id, actor) {
        Ok(()) => {}
        Err(apps::Denial::Forbidden(m)) => return error_page(&m),
        Err(apps::Denial::NeedsApproval { .. }) => return error_page("A workspace owner must approve this app before you can authorize it."),
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let mcp = actor != "app" && crate::mcp_auth::for_mcp(&st.config.public_url, p(&q, "resource"));
    // An MCP client can be connected as an agent of its own (`mcp_auth.rs`).
    let joined = match if mcp { crate::mcp_auth::join(&st.store, &app, &user_id, &body, &origin) } else { Ok(None) } {
        Ok(j) => j,
        Err(e) => return error_page(&e),
    };
    let own_actor = actor == "app" || joined.is_some();
    // The code belongs to the person, or for an install to the app's own actor.
    let (code_user, code_scopes) = if let Some(agent) = joined {
        agent
    } else if actor == "app" {
        match apps::install(&st.store, &app, &user_id, &scopes, &teams, &origin) {
            Ok(actor_user) => {
                // An agent's team reach, picked on the same page (`agent_apps/`).
                if let Err(e) = crate::agent_apps::routes::apply_reach_form(&st.store, &user_id, &app.client_id, &scopes, &body) {
                    return error_page(&e);
                }
                (actor_user, scopes.join(" "))
            }
            Err(e) => return error_page(&e),
        }
    } else {
        match apps::widen_grant(&st.store, &user_id, &app.client_id, &scopes, &origin) {
            // A shared client (e.g. an editor) can broker independent sessions for different
            // consumers. Keep the consent history, but limit this code and its refresh chain.
            Ok(_) if p(&q, "include_granted_scopes") == "false" => (user_id.clone(), scopes.join(" ")),
            Ok(all) => (user_id.clone(), all.join(" ")),
            Err(e) => return error_page(&e.to_string()),
        }
    };
    // An MCP connection may be limited to some teams (`mcp_auth.rs`).
    let code_teams = if mcp && !own_actor {
        match crate::mcp_auth::picked_teams(&st.store, &user_id, &body) {
            Ok(t) => t.map(|t| serde_json::to_string(&t).unwrap_or_default()),
            Err(e) => return error_page(&e),
        }
    } else {
        None
    };
    let code = random("");
    let challenge = q.get("code_challenge").filter(|c| !c.is_empty());
    let method = challenge.map(|_| match p(&q, "code_challenge_method") {
        "" => "plain",
        m => m,
    });
    let now = st.store.now_ms();
    let res = st.store.with_conn(|c| {
        c.execute(
            "INSERT INTO oauth_codes (code_hash, client_id, user_id, redirect_uri, scopes, challenge, challenge_method, expires_at, team_ids) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![hash_token(&code), app.client_id, code_user, redirect, code_scopes, challenge, method, now + CODE_TTL_MS, code_teams],
        )
    });
    if let Err(e) = res {
        return error_page(&e.to_string());
    }
    // `iss` on every answer to the callback (RFC 9207), as the metadata advertises.
    Redirect::to(&with_query(redirect, &[("code", &code), ("state", p(&q, "state")), ("iss", &st.config.public_url)])).into_response()
}

// ---- token -------------------------------------------------------------------------------

fn token_error(error: &str, description: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": error, "error_description": description }))).into_response()
}

/// Client credentials from the form or HTTP Basic auth.
fn client_credentials(headers: &HeaderMap, q: &Params) -> (String, Option<String>) {
    if let Some(basic) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Basic "))
        && let Ok(raw) = STANDARD.decode(basic.trim())
        && let Ok(text) = String::from_utf8(raw)
        && let Some((id, secret)) = text.split_once(':')
    {
        return (id.to_string(), Some(secret.to_string()));
    }
    (p(q, "client_id").to_string(), q.get("client_secret").filter(|s| !s.is_empty()).cloned())
}

/// `oauth_tokens.via` for a grant a public client (PKCE, no secret) holds.
const PUBLIC_CLIENT: &str = "public_client";

/// A new token pair. `rotate`: the grant being refreshed, whose old pair is replaced in the same
/// transaction; the grant keeps its id, so what hangs off it (REST hooks, `rest_hooks.rs`)
/// survives refreshes and goes only when the grant is revoked.
fn issue_tokens(store: &Store, client_id: &str, user_id: &str, scopes: &str, public: bool, teams: Option<&str>, rotate: Option<&str>) -> rusqlite::Result<serde_json::Value> {
    let via = public.then_some(PUBLIC_CLIENT);
    let access = random("tangent_oauth_");
    let refresh = random("tangent_refresh_");
    let grant = rotate.map(str::to_string).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let now = store.now_ms();
    let ts = crate::time::format_ts(now);
    store.with_conn(|c| {
        crate::mcp_auth::touch(c, client_id, now);
        let tx = c.unchecked_transaction()?;
        // A refresh racing another for the same grant loses: the pair it read is gone.
        if rotate.is_some() && tx.execute("DELETE FROM oauth_tokens WHERE grant_id = ?1", [&grant])? == 0 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        let c = &tx;
        c.execute(
            "INSERT INTO oauth_tokens (token_hash, kind, grant_id, client_id, user_id, scopes, expires_at, created_at, via, team_ids) VALUES (?1, 'access', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![hash_token(&access), grant, client_id, user_id, scopes, now + ACCESS_TTL_SECS * 1000, ts, via, teams],
        )?;
        c.execute(
            "INSERT INTO oauth_tokens (token_hash, kind, grant_id, client_id, user_id, scopes, expires_at, created_at, via, team_ids) VALUES (?1, 'refresh', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![hash_token(&refresh), grant, client_id, user_id, scopes, now + REFRESH_TTL_MS, ts, via, teams],
        )?;
        tx.commit()
    })?;
    Ok(json!({ "access_token": access, "token_type": "Bearer", "expires_in": ACCESS_TTL_SECS, "scope": scopes, "refresh_token": refresh }))
}

pub async fn token(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let q: Params = serde_urlencoded::from_bytes(&body).unwrap_or_default();
    let (client_id, secret) = client_credentials(&headers, &q);
    let Some(app) = apps::app(&st.store, &client_id) else { return token_error("invalid_client", "unknown client_id") };
    let secret_ok = secret.as_deref().is_some_and(|s| hash_token(s) == app.secret_hash);
    if secret.is_some() && !secret_ok {
        return token_error("invalid_client", "client_secret does not match");
    }
    let now = st.store.now_ms();
    match p(&q, "grant_type") {
        "authorization_code" => {
            let code_hash = hash_token(p(&q, "code"));
            // A code works once: delete it as we read it.
            let row: Option<CodeRow> = st.store.with_conn(|c| {
                c.query_row(
                    "DELETE FROM oauth_codes WHERE code_hash = ?1 AND client_id = ?2 RETURNING user_id, redirect_uri, scopes, challenge, challenge_method, expires_at, team_ids",
                    params![code_hash, client_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
                )
                .optional()
                .ok()
                .flatten()
            });
            let Some((user_id, redirect, scopes, challenge, method, expires, teams)) = row else {
                return token_error("invalid_grant", "unknown or already used code");
            };
            if expires <= now {
                return token_error("invalid_grant", "code expired");
            }
            if redirect != p(&q, "redirect_uri") {
                return token_error("invalid_grant", "redirect_uri does not match the authorization request");
            }
            match challenge {
                Some(ch) => {
                    let verifier = p(&q, "code_verifier");
                    let computed = if method.as_deref() == Some("S256") { URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())) } else { verifier.to_string() };
                    if verifier.is_empty() || computed != ch {
                        return token_error("invalid_grant", "code_verifier does not match code_challenge");
                    }
                }
                None if !secret_ok => return token_error("invalid_client", "client_secret is required"),
                None => {}
            }
            // A code redeemed without the secret came from a public client (PKCE only); its
            // refresh tokens work without one. Everyone else must keep proving the secret.
            if !crate::mcp_auth::resource_ok(&st.config.public_url, p(&q, "resource")) {
                return token_error("invalid_target", "resource must be this server's /mcp endpoint");
            }
            match issue_tokens(&st.store, &client_id, &user_id, &scopes, !secret_ok, teams.as_deref(), None) {
                Ok(body) => Json(body).into_response(),
                Err(e) => token_error("server_error", &e.to_string()),
            }
        }
        "refresh_token" => {
            let hash = hash_token(p(&q, "refresh_token"));
            let row: Option<RefreshRow> = st.store.with_conn(|c| {
                c.query_row(
                    "SELECT grant_id, user_id, scopes, expires_at, via, team_ids FROM oauth_tokens WHERE token_hash = ?1 AND kind = 'refresh' AND client_id = ?2",
                    params![hash, client_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                )
                .optional()
                .ok()
                .flatten()
            });
            let Some((grant, user_id, scopes, expires, via, teams)) = row else { return token_error("invalid_grant", "unknown refresh token") };
            let public = via.as_deref() == Some(PUBLIC_CLIENT);
            if !public && !secret_ok {
                return token_error("invalid_client", "client_secret is required to refresh this grant");
            }
            if expires.is_some_and(|e| e <= now) {
                return token_error("invalid_grant", "refresh token expired; authorize again");
            }
            // Rotate: the old pair (access and refresh token) stops working; the grant goes on.
            match issue_tokens(&st.store, &client_id, &user_id, &scopes, public, teams.as_deref(), Some(&grant)) {
                Ok(body) => Json(body).into_response(),
                Err(rusqlite::Error::QueryReturnedNoRows) => token_error("invalid_grant", "unknown refresh token"),
                Err(e) => token_error("server_error", &e.to_string()),
            }
        }
        "client_credentials" => {
            if !secret_ok {
                return token_error("invalid_client", "client_credentials needs the client secret (form fields or HTTP Basic)");
            }
            if !app.client_credentials {
                return token_error("unauthorized_client", "Client does not support the client_credentials grant type; an admin enables it on the app");
            }
            if p(&q, "scope").trim().is_empty() {
                return token_error("invalid_scope", "scope is required");
            }
            let scopes = match parse_scopes(p(&q, "scope")).and_then(|s| check_actor_scopes(&s, "app").map(|_| s)) {
                Ok(s) => s,
                Err(e) => return token_error("invalid_scope", &e),
            };
            let actor = match apps::install_for_client(&st.store, &app, &scopes) {
                Ok(a) => a,
                Err(e) => return token_error("server_error", &e),
            };
            let access = random("tangent_oauth_");
            let res = st.store.with_conn(|c| {
                c.execute(
                    "INSERT INTO oauth_tokens (token_hash, kind, grant_id, client_id, user_id, scopes, expires_at, created_at, via) VALUES (?1, 'access', ?2, ?3, ?4, ?5, ?6, ?7, 'client_credentials')",
                    params![hash_token(&access), uuid::Uuid::new_v4().to_string(), client_id, actor, scopes.join(" "), now + CLIENT_TTL_SECS * 1000, crate::time::format_ts(now)],
                )
            });
            match res {
                Ok(_) => Json(json!({ "access_token": access, "token_type": "Bearer", "expires_in": CLIENT_TTL_SECS, "scope": scopes.join(" ") })).into_response(),
                Err(e) => token_error("server_error", &e.to_string()),
            }
        }
        // API-34: an identity provider's or AI vendor's assertion, no consent page (identity/mcp.rs).
        crate::identity::mcp::JWT_BEARER => {
            if !app.public && !secret_ok {
                return token_error("invalid_client", "this client must authenticate with its secret");
            }
            let granted = match crate::identity::mcp::verify(&st.store, &st.config.public_url, &client_id, p(&q, "assertion"), p(&q, "scope"), p(&q, "resource")).await {
                Ok(g) => g,
                Err((code, description)) => return token_error(code, &description),
            };
            if let Err(e) = crate::identity::mcp::record(&st.store, &crate::audit::Origin::from_headers(&headers), &client_id, &granted) {
                return token_error("server_error", &e.to_string());
            }
            match issue_tokens(&st.store, &client_id, &granted.user_id, &granted.scopes.join(" "), app.public && !secret_ok, None, None) {
                Ok(mut body) => {
                    // No refresh token: the client asks the issuer for a new assertion.
                    if let Some(refresh) = body.as_object_mut().and_then(|o| o.remove("refresh_token")).and_then(|r| r.as_str().map(str::to_string)) {
                        st.store.with_conn(|c| c.execute("DELETE FROM oauth_tokens WHERE token_hash = ?1", [hash_token(&refresh)])).ok();
                    }
                    body["issued_token_type"] = json!("urn:ietf:params:oauth:token-type:access_token");
                    Json(body).into_response()
                }
                Err(e) => token_error("server_error", &e.to_string()),
            }
        }
        other => token_error("unsupported_grant_type", &format!("grant_type `{other}` is not supported; use authorization_code, refresh_token, client_credentials or {}", crate::identity::mcp::JWT_BEARER)),
    }
}

/// Revoke a token and the grant it belongs to. Accepts `Authorization: Bearer <token>` or a `token` form field.
pub async fn revoke(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let form: Params = serde_urlencoded::from_bytes(&body).unwrap_or_default();
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_string)
        .or_else(|| form.get("token").or_else(|| form.get("access_token")).or_else(|| form.get("refresh_token")).cloned());
    let Some(token) = token else { return token_error("invalid_request", "send the token to revoke") };
    let hash = hash_token(token.trim());
    let _ = st.store.with_conn(|c| {
        c.execute("DELETE FROM oauth_tokens WHERE grant_id IN (SELECT grant_id FROM oauth_tokens WHERE token_hash = ?1)", [&hash])?;
        // REST hooks the grant made go with it.
        super::rest_hooks::prune(c)
    });
    StatusCode::OK.into_response()
}
