//! Passkeys (SEC-03): several per account, sign-in without a password or email.
//!
//! Managing your passkeys (signed in):
//! - `GET /api/passkeys`, `PATCH /api/passkeys/{id}` `{name}`, `DELETE /api/passkeys/{id}`.
//! - `POST /api/passkeys/register/start` → `{flow, publicKey}` (options for
//!   `navigator.credentials.create`), then `POST /api/passkeys/register/finish`
//!   `{flow, name, credential}`. Both take either your token or a `ticket`.
//! - `POST /api/passkeys/register/link` → a one-time page, `/account/passkeys/add/{ticket}`
//!   (10 minutes, one passkey), where a browser registers a passkey for you. The apps open it:
//!   passkeys created inside a native app need an Apple-associated domain the server's owner
//!   controls, so the browser is the place that works for every self-hosted server.
//!
//! Signing in (no token): `GET /auth/passkey` is a page with a **Sign in with a passkey**
//! button. It calls `POST /api/auth/passkey/start` → `{flow, publicKey}` and
//! `POST /api/auth/passkey/finish` `{flow, credential}` → `{user, token, server, connect_url}`,
//! like email sign-in, then shows **Open in Tangent**.
//!
//! Sign-in starts need no token, so they are limited: each pending start is a row with a
//! challenge, kept 5 minutes. One address may have `LOGIN_STARTS_PER_ADDRESS` pending at once,
//! and at most `MAX_PENDING_LOGINS` wait across the server; past either, 429 with `Retry-After`.
//!
//! Credentials are discoverable (`residentKey: required`) and need user verification, so the
//! passkey alone signs someone in. The RP ID is the host of `TANGENT_PUBLIC_URL` (browsers need
//! https, or `http://localhost` for trying it out).

use super::webauthn::{self, RelyingParty, b64, unb64};
use crate::auth::pages::{DONE, escape, page_with_script};
use crate::auth::{AuthState, connect_url, error, in_person, insert_token, internal, json_body, reply, secret, signed_in};
use crate::schema;
use crate::store::{hash_token, read_row};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};

const FLOW_TTL_MS: i64 = 5 * 60 * 1000;
const TICKET_TTL_MS: i64 = 10 * 60 * 1000;
const MAX_PASSKEYS: i64 = 20;
/// Sign-in starts one address may have pending (each lives `FLOW_TTL_MS`).
pub const LOGIN_STARTS_PER_ADDRESS: i64 = 20;
/// Sign-in starts pending across the whole server, at most.
pub const MAX_PENDING_LOGINS: i64 = 1000;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS passkeys (
           id TEXT PRIMARY KEY,
           user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           credential_id TEXT NOT NULL UNIQUE,
           public_key BLOB NOT NULL,
           alg INTEGER NOT NULL,
           sign_count INTEGER NOT NULL DEFAULT 0,
           name TEXT NOT NULL,
           aaguid TEXT,
           created_at TEXT NOT NULL,
           last_used_at TEXT
         );
         CREATE INDEX IF NOT EXISTS passkeys_user ON passkeys(user_id);
         -- Pending registrations and sign-ins: one random challenge each, used once.
         CREATE TABLE IF NOT EXISTS webauthn_flows (
           id TEXT PRIMARY KEY,
           kind TEXT NOT NULL,
           user_id TEXT,
           challenge BLOB NOT NULL,
           expires_ms INTEGER NOT NULL
         );
         -- One-time browser pages for adding a passkey (stored hashed, like tokens).
         CREATE TABLE IF NOT EXISTS passkey_tickets (
           ticket_hash TEXT PRIMARY KEY,
           user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           expires_ms INTEGER NOT NULL,
           used_at TEXT
         );",
    )?;
    // Where each pending sign-in start came from (rate limit), added after the table shipped.
    let has: bool = conn.query_row("SELECT COUNT(*) > 0 FROM pragma_table_info('webauthn_flows') WHERE name = 'ip'", [], |r| r.get(0))?;
    if !has {
        conn.execute_batch("ALTER TABLE webauthn_flows ADD COLUMN ip TEXT")?;
    }
    conn.execute_batch("CREATE INDEX IF NOT EXISTS webauthn_flows_ip ON webauthn_flows(kind, ip)")
}

fn rp(st: &AuthState) -> Result<RelyingParty, Response> {
    RelyingParty::from_base(&st.config.trusted_base(), &st.config.server_name).ok_or_else(|| error(StatusCode::INTERNAL_SERVER_ERROR, "set TANGENT_PUBLIC_URL to use passkeys"))
}

fn challenge() -> Vec<u8> {
    let mut c = vec![0u8; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut c).expect("system randomness");
    c
}

fn new_flow(conn: &Connection, kind: &str, user: Option<&str>, now: i64) -> rusqlite::Result<(String, Vec<u8>)> {
    conn.execute("DELETE FROM webauthn_flows WHERE expires_ms < ?1", [now])?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let c = challenge();
    conn.execute("INSERT INTO webauthn_flows (id, kind, user_id, challenge, expires_ms) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, kind, user, c, now + FLOW_TTL_MS])?;
    Ok((id, c))
}

/// Use up a flow: its user and challenge, if it exists, is of `kind` and has not expired.
fn take_flow(conn: &Connection, id: &str, kind: &str, now: i64) -> rusqlite::Result<Option<(Option<String>, Vec<u8>)>> {
    let row = conn
        .query_row("SELECT user_id, challenge FROM webauthn_flows WHERE id = ?1 AND kind = ?2 AND expires_ms >= ?3", params![id, kind, now], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    conn.execute("DELETE FROM webauthn_flows WHERE id = ?1", [id])?;
    Ok(row)
}

fn ticket_user(conn: &Connection, ticket: &str, now: i64) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT t.user_id FROM passkey_tickets t JOIN users u ON u.id = t.user_id WHERE t.ticket_hash = ?1 AND t.used_at IS NULL AND t.expires_ms >= ?2 AND u.active = 1 AND u.kind = 'person'",
        params![hash_token(ticket), now],
        |r| r.get(0),
    )
    .optional()
}

/// The person registering: by token, or by a passkey page's ticket.
fn registrant(st: &AuthState, headers: &HeaderMap, input: &Map<String, Json>) -> Result<String, Response> {
    if let Some(ticket) = input.get("ticket").and_then(Json::as_str) {
        let now = st.store.now_ms();
        return match st.store.with_conn(|c| ticket_user(c, ticket, now)) {
            Ok(Some(u)) => Ok(u),
            Ok(None) => Err(error(StatusCode::UNAUTHORIZED, "This page has expired or was already used. Open Add passkey in Tangent again.")),
            Err(e) => Err(internal(e)),
        };
    }
    in_person(&st.store, headers)
}

fn passkey_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Json> {
    Ok(json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "created_at": r.get::<_, String>(2)?, "last_used_at": r.get::<_, Option<String>>(3)? }))
}

pub fn list(conn: &Connection, user: &str) -> rusqlite::Result<Vec<Json>> {
    conn.prepare("SELECT id, name, created_at, last_used_at FROM passkeys WHERE user_id = ?1 ORDER BY created_at")?.query_map([user], passkey_json)?.collect()
}

async fn list_route(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match st.store.with_conn(|c| list(c, &user)) {
        Ok(p) => reply(StatusCode::OK, json!({ "passkeys": p })),
        Err(e) => internal(e),
    }
}

/// `POST /api/passkeys/register/start` `{ticket?}`
async fn register_start(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let input = if body.is_empty() { Map::new() } else { json_body(&body, "send a JSON object").unwrap_or_default() };
    let user = match registrant(&st, &headers, &input) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let rp = match rp(&st) {
        Ok(rp) => rp,
        Err(r) => return r,
    };
    let now = st.store.now_ms();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        let (name, email): (String, Option<String>) = c.query_row("SELECT name, email FROM users WHERE id = ?1", [&user], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let exclude: Vec<Json> = c
            .prepare("SELECT credential_id FROM passkeys WHERE user_id = ?1")?
            .query_map([&user], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(|id| json!({ "type": "public-key", "id": id }))
            .collect();
        let (flow, ch) = new_flow(c, "register", Some(&user), now)?;
        Ok(json!({
            "flow": flow,
            "publicKey": {
                "challenge": b64(&ch),
                "rp": { "id": rp.id, "name": rp.name },
                "user": { "id": b64(user.as_bytes()), "name": email.clone().unwrap_or_else(|| name.clone()), "displayName": name },
                "pubKeyCredParams": [{ "type": "public-key", "alg": webauthn::ES256 }, { "type": "public-key", "alg": webauthn::RS256 }],
                "timeout": FLOW_TTL_MS,
                "attestation": "none",
                "authenticatorSelection": { "residentKey": "required", "requireResidentKey": true, "userVerification": "required" },
                "excludeCredentials": exclude,
            }
        }))
    });
    match out {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

fn field<'a>(v: &'a Json, path: &[&str]) -> Option<&'a str> {
    let mut cur = v;
    for p in path {
        cur = cur.get(p)?;
    }
    cur.as_str()
}

/// `POST /api/passkeys/register/finish` `{flow, name, credential, ticket?}` → 201 `{passkey}`
async fn register_finish(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let input = match json_body(&body, "send `{flow, name, credential}`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let user = match registrant(&st, &headers, &input) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let rp = match rp(&st) {
        Ok(rp) => rp,
        Err(r) => return r,
    };
    let cred = input.get("credential").cloned().unwrap_or(Json::Null);
    let (Some(client_data), Some(att)) = (field(&cred, &["response", "clientDataJSON"]).and_then(unb64), field(&cred, &["response", "attestationObject"]).and_then(unb64)) else {
        return error(StatusCode::BAD_REQUEST, "send the credential from navigator.credentials.create, with base64url `response.clientDataJSON` and `response.attestationObject`");
    };
    let flow = input.get("flow").and_then(Json::as_str).unwrap_or_default().to_string();
    let name: String = input.get("name").and_then(Json::as_str).map(|n| n.trim().chars().take(60).collect()).filter(|n: &String| !n.is_empty()).unwrap_or_else(|| "Passkey".into());
    let ticket = input.get("ticket").and_then(Json::as_str).map(str::to_string);
    let now = st.store.now_ms();
    let ts = crate::time::format_ts(now);
    let origin = crate::audit::Origin::from_headers(&headers);
    let out = st.store.with_conn(|c| -> rusqlite::Result<Result<Json, (StatusCode, String)>> {
        let tx = c.unchecked_transaction()?;
        let Some((flow_user, ch)) = take_flow(&tx, &flow, "register", now)? else {
            tx.commit()?;
            return Ok(Err((StatusCode::BAD_REQUEST, "This passkey request expired. Start again.".into())));
        };
        if flow_user.as_deref() != Some(user.as_str()) {
            tx.commit()?;
            return Ok(Err((StatusCode::BAD_REQUEST, "This passkey request belongs to someone else.".into())));
        }
        let reg = match webauthn::verify_registration(&rp, &ch, &client_data, &att, true) {
            Ok(r) => r,
            Err(e) => {
                tx.commit()?;
                return Ok(Err((StatusCode::BAD_REQUEST, e)));
            }
        };
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM passkeys WHERE user_id = ?1", [&user], |r| r.get(0))?;
        if count >= MAX_PASSKEYS {
            tx.commit()?;
            return Ok(Err((StatusCode::CONFLICT, format!("You can have up to {MAX_PASSKEYS} passkeys. Remove one first."))));
        }
        let cred_id = b64(&reg.credential_id);
        let taken: bool = tx.query_row("SELECT COUNT(*) > 0 FROM passkeys WHERE credential_id = ?1", [&cred_id], |r| r.get(0))?;
        if taken {
            tx.commit()?;
            return Ok(Err((StatusCode::CONFLICT, "This passkey is already registered.".into())));
        }
        if let Some(t) = &ticket {
            tx.execute("UPDATE passkey_tickets SET used_at = ?1 WHERE ticket_hash = ?2", params![ts, hash_token(t)])?;
        }
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO passkeys (id, user_id, credential_id, public_key, alg, sign_count, name, aaguid, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![id, user, cred_id, reg.public_key, reg.alg, reg.sign_count, name, b64(&reg.aaguid), ts],
        )?;
        crate::audit::log(&tx, &origin, now, "auth.passkey_added", Some(&user), Some(("passkey", &id)), json!({ "name": name }))?;
        let row = tx.query_row("SELECT id, name, created_at, last_used_at FROM passkeys WHERE id = ?1", [&id], passkey_json)?;
        tx.commit()?;
        Ok(Ok(row))
    });
    match out {
        Ok(Ok(p)) => reply(StatusCode::CREATED, json!({ "passkey": p })),
        Ok(Err((s, m))) => error(s, m),
        Err(e) => internal(e),
    }
}

/// `PATCH /api/passkeys/{id}` `{name}`
async fn rename(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let name: String = json_body(&body, "send `{name}`").ok().and_then(|i| i.get("name").and_then(Json::as_str).map(|n| n.trim().chars().take(60).collect())).unwrap_or_default();
    if name.is_empty() {
        return error(StatusCode::BAD_REQUEST, "send a non-empty `name`");
    }
    match st.store.with_conn(|c| c.execute("UPDATE passkeys SET name = ?1 WHERE id = ?2 AND user_id = ?3", params![name, id, user])) {
        Ok(0) => error(StatusCode::NOT_FOUND, "no passkey with that id"),
        Ok(_) => match st.store.with_conn(|c| c.query_row("SELECT id, name, created_at, last_used_at FROM passkeys WHERE id = ?1", [&id], passkey_json)) {
            Ok(p) => reply(StatusCode::OK, json!({ "passkey": p })),
            Err(e) => internal(e),
        },
        Err(e) => internal(e),
    }
}

/// `DELETE /api/passkeys/{id}`
async fn remove(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let now = st.store.now_ms();
    let origin = crate::audit::Origin::from_headers(&headers);
    let out = st.store.with_conn(|c| -> rusqlite::Result<usize> {
        let tx = c.unchecked_transaction()?;
        let name: Option<String> = tx.query_row("SELECT name FROM passkeys WHERE id = ?1 AND user_id = ?2", params![id, user], |r| r.get(0)).optional()?;
        let n = tx.execute("DELETE FROM passkeys WHERE id = ?1 AND user_id = ?2", params![id, user])?;
        if n > 0 {
            crate::audit::log(&tx, &origin, now, "auth.passkey_removed", Some(&user), Some(("passkey", &id)), json!({ "name": name }))?;
        }
        tx.commit()?;
        Ok(n)
    });
    match out {
        Ok(0) => error(StatusCode::NOT_FOUND, "no passkey with that id"),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}

/// `POST /api/passkeys/register/link` → `{url, expires_at}`: a one-time page to add a passkey
/// in the browser.
async fn register_link(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let now = st.store.now_ms();
    let ticket = secret("tangent_pk_");
    let saved = st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute("DELETE FROM passkey_tickets WHERE expires_ms < ?1", [now])?;
        c.execute("INSERT INTO passkey_tickets (ticket_hash, user_id, expires_ms) VALUES (?1, ?2, ?3)", params![hash_token(&ticket), user, now + TICKET_TTL_MS])?;
        Ok(())
    });
    if let Err(e) = saved {
        return internal(e);
    }
    let url = format!("{}/account/passkeys/add/{ticket}", st.config.trusted_base());
    reply(StatusCode::OK, json!({ "url": url, "expires_at": crate::time::format_ts(now + TICKET_TTL_MS) }))
}

/// Start a sign-in flow from `ip`, within the limits (`Ok(None)` when past one).
fn new_login_flow(conn: &Connection, ip: &str, now: i64) -> rusqlite::Result<Option<(String, Vec<u8>)>> {
    conn.execute("DELETE FROM webauthn_flows WHERE expires_ms < ?1", [now])?;
    let mine: i64 = conn.query_row("SELECT COUNT(*) FROM webauthn_flows WHERE kind = 'login' AND ip = ?1", [ip], |r| r.get(0))?;
    let all: i64 = conn.query_row("SELECT COUNT(*) FROM webauthn_flows WHERE kind = 'login'", [], |r| r.get(0))?;
    if mine >= LOGIN_STARTS_PER_ADDRESS || all >= MAX_PENDING_LOGINS {
        return Ok(None);
    }
    let (id, c) = new_flow(conn, "login", None, now)?;
    conn.execute("UPDATE webauthn_flows SET ip = ?2 WHERE id = ?1", params![id, ip])?;
    Ok(Some((id, c)))
}

/// `POST /api/auth/passkey/start` → `{flow, publicKey}`
async fn login_start(State(st): State<AuthState>) -> Response {
    let rp = match rp(&st) {
        Ok(rp) => rp,
        Err(r) => return r,
    };
    let now = st.store.now_ms();
    let ip = super::sessions::seen().ip.unwrap_or_else(|| "unknown".into());
    // Check and insert under one lock, so parallel starts can't slip past the limits.
    match st.store.with_conn(|c| new_login_flow(c, &ip, now)) {
        Ok(None) => {
            let mut res = error(StatusCode::TOO_MANY_REQUESTS, "Too many passkey sign-ins were started; try again in a few minutes.");
            res.headers_mut().insert(axum::http::header::RETRY_AFTER, axum::http::HeaderValue::from(FLOW_TTL_MS / 1000));
            res
        }
        Ok(Some((flow, ch))) => reply(
            StatusCode::OK,
            json!({ "flow": flow, "publicKey": { "challenge": b64(&ch), "rpId": rp.id, "timeout": FLOW_TTL_MS, "userVerification": "required", "allowCredentials": [] } }),
        ),
        Err(e) => internal(e),
    }
}

const DENIED: &str = "That passkey didn't work. Try again, or sign in with email.";

/// `POST /api/auth/passkey/finish` `{flow, credential}` → `{user, token, server, connect_url}`
async fn login_finish(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let input = match json_body(&body, "send `{flow, credential}`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let rp = match rp(&st) {
        Ok(rp) => rp,
        Err(r) => return r,
    };
    let cred = input.get("credential").cloned().unwrap_or(Json::Null);
    let cred_id = field(&cred, &["rawId"]).or_else(|| field(&cred, &["id"])).and_then(unb64).map(|b| b64(&b));
    let parts = (
        field(&cred, &["response", "clientDataJSON"]).and_then(unb64),
        field(&cred, &["response", "authenticatorData"]).and_then(unb64),
        field(&cred, &["response", "signature"]).and_then(unb64),
    );
    let (Some(cred_id), (Some(client_data), Some(auth_data), Some(sig))) = (cred_id, parts) else {
        return error(StatusCode::BAD_REQUEST, "send the credential from navigator.credentials.get, with base64url `rawId`, `response.clientDataJSON`, `response.authenticatorData` and `response.signature`");
    };
    let user_handle = field(&cred, &["response", "userHandle"]).and_then(unb64);
    let flow = input.get("flow").and_then(Json::as_str).unwrap_or_default().to_string();
    let now = st.store.now_ms();
    let ts = crate::time::format_ts(now);
    let origin = crate::audit::Origin::from_headers(&headers);
    let out = st.store.with_conn(|c| -> rusqlite::Result<Result<(Json, String), String>> {
        let tx = c.unchecked_transaction()?;
        let Some((_, ch)) = take_flow(&tx, &flow, "login", now)? else {
            tx.commit()?;
            return Ok(Err("This sign-in expired. Start again.".into()));
        };
        let found: Option<(String, String, Vec<u8>, i64)> = tx
            .query_row(
                "SELECT p.id, p.user_id, p.public_key, p.sign_count FROM passkeys p JOIN users u ON u.id = p.user_id \
                 WHERE p.credential_id = ?1 AND u.active = 1 AND u.kind = 'person'",
                [&cred_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((pk_id, user, key, count)) = found else {
            tx.commit()?;
            return Ok(Err(DENIED.into()));
        };
        if user_handle.as_deref().is_some_and(|h| h != user.as_bytes()) {
            tx.commit()?;
            return Ok(Err(DENIED.into()));
        }
        let new_count = match webauthn::verify_assertion(&rp, &ch, &client_data, &auth_data, &sig, &key, count as u32, true) {
            Ok(n) => n,
            Err(e) => {
                tracing::info!("passkey sign-in refused: {e}");
                tx.commit()?;
                return Ok(Err(DENIED.into()));
            }
        };
        if let Some(m) = crate::identity::policy::refusal(&tx, &user, "passkey")? {
            tx.commit()?;
            return Ok(Err(format!("{}{m}", crate::identity::policy::PREFIX)));
        }
        tx.execute("UPDATE passkeys SET sign_count = ?1, last_used_at = ?2 WHERE id = ?3", params![new_count, ts, pk_id])?;
        let token = insert_token(&tx, &user, "passkey", &ts)?;
        crate::audit::log(&tx, &origin, now, "auth.signin", Some(&user), Some(("user", &user)), json!({ "method": "passkey" }))?;
        let row = read_row(&tx, &schema::USERS, &user)?.unwrap_or(Json::Null);
        tx.commit()?;
        Ok(Ok((row, token)))
    });
    match out {
        Ok(Ok((user, token))) => session_reply(&st, &headers, user, &token),
        Ok(Err(m)) if m.starts_with(crate::identity::policy::PREFIX) => crate::identity::policy::refused(&m[crate::identity::policy::PREFIX.len()..]),
        Ok(Err(m)) => error(StatusCode::UNAUTHORIZED, m),
        Err(e) => internal(e),
    }
}

/// `{user, token, server, connect_url}` for a finished sign-in.
pub(crate) fn session_reply(st: &AuthState, headers: &HeaderMap, user: Json, token: &str) -> Response {
    let server = st.config.base_for(headers);
    reply(StatusCode::OK, json!({ "user": user, "token": token, "connect_url": connect_url(&server, token), "server": server }))
}

/// Base64url helpers and the WebAuthn calls shared by both pages.
const PAGE_LIB: &str = r#"
const data = JSON.parse(document.getElementById('data').textContent);
const err = document.getElementById('err');
const bytes = (s) => Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/') + '==='.slice((s.length + 3) % 4)), (c) => c.charCodeAt(0));
const text = (buf) => btoa(String.fromCharCode(...new Uint8Array(buf))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
async function call(path, body) {
  const res = await fetch(path, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  const out = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error((out.error && out.error.message) || 'The server did not answer. Try again.');
  return out;
}
function fail(e, button) {
  err.textContent = e.name === 'NotAllowedError' ? 'The passkey request was cancelled or timed out.' : e.message;
  err.hidden = false;
  button.disabled = false;
}
if (!window.PublicKeyCredential) {
  err.textContent = 'This browser does not support passkeys.';
  err.hidden = false;
}
"#;

const LOGIN_SCRIPT: &str = r#"
document.getElementById('go').addEventListener('submit', async (event) => {
  event.preventDefault();
  const button = event.target.querySelector('button');
  button.disabled = true; err.hidden = true;
  try {
    const start = await call('/api/auth/passkey/start', {});
    const pk = start.publicKey;
    pk.challenge = bytes(pk.challenge);
    const cred = await navigator.credentials.get({ publicKey: pk });
    const out = await call('/api/auth/passkey/finish', { flow: start.flow, credential: {
      id: cred.id, rawId: text(cred.rawId), type: cred.type,
      response: { clientDataJSON: text(cred.response.clientDataJSON), authenticatorData: text(cred.response.authenticatorData),
                  signature: text(cred.response.signature), userHandle: cred.response.userHandle ? text(cred.response.userHandle) : null } } });
    document.getElementById('start').hidden = true;
    document.getElementById('done').hidden = false;
    document.getElementById('server').textContent = out.server;
    document.getElementById('token').textContent = out.token;
    document.getElementById('open').href = out.connect_url;
    document.getElementById('open').focus();
  } catch (e) { fail(e, button); }
});
"#;

const ADD_SCRIPT: &str = r#"
document.getElementById('go').addEventListener('submit', async (event) => {
  event.preventDefault();
  const button = event.target.querySelector('button');
  button.disabled = true; err.hidden = true;
  try {
    const start = await call('/api/passkeys/register/start', { ticket: data.ticket });
    const pk = start.publicKey;
    pk.challenge = bytes(pk.challenge);
    pk.user.id = bytes(pk.user.id);
    pk.excludeCredentials = pk.excludeCredentials.map((c) => ({ type: c.type, id: bytes(c.id) }));
    const cred = await navigator.credentials.create({ publicKey: pk });
    await call('/api/passkeys/register/finish', { ticket: data.ticket, flow: start.flow, name: document.getElementById('name').value,
      credential: { id: cred.id, rawId: text(cred.rawId), type: cred.type,
        response: { clientDataJSON: text(cred.response.clientDataJSON), attestationObject: text(cred.response.attestationObject) } } });
    document.getElementById('start').hidden = true;
    document.getElementById('added').hidden = false;
  } catch (e) { fail(e, button); }
});
"#;

/// `GET /auth/passkey`: sign in with a passkey.
async fn login_page(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    if let Some(r) = super::on_public_host(&st, &headers, "/auth/passkey") {
        return r;
    }
    let server_name = &st.config.server_name;
    let body = format!(
        r#"<section id="start">
<h1>Sign in to {server}</h1>
<p class="lede">Use a passkey saved on this device, your phone or your password manager.</p>
<form id="go">
<button type="submit">Sign in with a passkey</button>
<p id="err" class="err" role="alert" hidden></p>
</form>
</section>{DONE}"#,
        server = escape(server_name),
    );
    page_with_script(StatusCode::OK, &format!("Sign in to {server_name}"), server_name, &body, Some(json!({})), &format!("{PAGE_LIB}{LOGIN_SCRIPT}"))
}

/// `GET /account/passkeys/add/{ticket}`: add a passkey to the account that asked for the page.
async fn add_page(State(st): State<AuthState>, Path(ticket): Path<String>) -> Response {
    let server_name = &st.config.server_name;
    let now = st.store.now_ms();
    let user = match st.store.with_conn(|c| ticket_user(c, &ticket, now)) {
        Ok(Some(u)) => u,
        Ok(None) => {
            let body = "<h1>This page can't be used</h1><p class=\"lede\">It has expired or was already used. Choose Add passkey in Tangent again.</p>";
            return page_with_script(StatusCode::NOT_FOUND, "Add a passkey", server_name, body, None, "");
        }
        Err(e) => return internal(e),
    };
    let who: String = st.store.with_conn(|c| c.query_row("SELECT coalesce(email, name) FROM users WHERE id = ?1", [&user], |r| r.get(0))).unwrap_or_default();
    let body = format!(
        r#"<section id="start">
<h1>Add a passkey</h1>
<p class="lede">Create a passkey for <strong>{who}</strong> on {server}. Next time, sign in with it instead of an emailed code.</p>
<form id="go">
<label for="name">Name</label>
<input id="name" name="name" maxlength="60" value="Passkey" required>
<button type="submit">Create passkey</button>
<p id="err" class="err" role="alert" hidden></p>
</form>
</section>
<section id="added" class="done" hidden>
<h1>Passkey added</h1>
<p class="lede">You can close this page. The passkey now shows under Security &amp; access in Tangent.</p>
</section>"#,
        who = escape(&who),
        server = escape(server_name),
    );
    page_with_script(StatusCode::OK, "Add a passkey", server_name, &body, Some(json!({ "ticket": ticket })), &format!("{PAGE_LIB}{ADD_SCRIPT}"))
}

pub(crate) fn routes() -> Router<AuthState> {
    Router::new()
        .route("/api/passkeys", get(list_route))
        .route("/api/passkeys/register/start", post(register_start))
        .route("/api/passkeys/register/finish", post(register_finish))
        .route("/api/passkeys/register/link", post(register_link))
        .route("/api/passkeys/{id}", patch(rename).delete(remove))
        .route("/api/auth/passkey/start", post(login_start))
        .route("/api/auth/passkey/finish", post(login_finish))
        .route("/auth/passkey", get(login_page))
        .route("/account/passkeys/add/{ticket}", get(add_page))
}
