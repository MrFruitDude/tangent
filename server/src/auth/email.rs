//! Passwordless sign-in by email: a 6-digit code and a one-time link, both expiring after 10
//! minutes. The start endpoint answers the same way whether or not the address belongs to
//! anyone, and its rate limit counts every address, so neither reveals who has an account.

use super::{AuthState, Email, connect_url, error, insert_token, internal, json_body, normalize_email, reply, secret};
use crate::schema;
use crate::store::{Store, hash_token, read_row};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value as Json, json};

pub const CODE_TTL_MS: i64 = 10 * 60 * 1000;
pub const MAX_ATTEMPTS: i64 = 5;
/// Sign-in emails per address per window.
pub const STARTS_PER_WINDOW: i64 = 5;
pub const WINDOW_MS: i64 = 60 * 60 * 1000;

const STARTED: &str = "If an account uses this address, we sent it a sign-in code and link. They expire in 10 minutes.";
const BAD_CODE: &str = "that code is wrong or has expired; request a new one";
const BAD_LINK: &str = "this sign-in link is invalid, expired or already used; request a new one";

fn six_digits() -> String {
    // A v4 UUID carries 122 random bits from the OS generator; the modulo bias is negligible.
    format!("{:06}", uuid::Uuid::new_v4().as_u128() % 1_000_000)
}

/// The code is hashed with its login's id, so equal codes never share a hash.
fn code_hash(login_id: &str, code: &str) -> String {
    hash_token(&format!("{login_id}:{code}"))
}

/// Record one event under `key` and say whether it is within `limit` per window. Keys are
/// stored hashed, so addresses without an account are not kept in the clear.
pub(crate) fn allow(store: &Store, key: &str, limit: i64) -> rusqlite::Result<bool> {
    let now = store.now_ms();
    let key = hash_token(key);
    store.with_conn(|c| {
        c.execute("DELETE FROM auth_rate WHERE at_ms <= ?1", [now - WINDOW_MS])?;
        let n: i64 = c.query_row("SELECT COUNT(*) FROM auth_rate WHERE key = ?1 AND at_ms > ?2", params![key, now - WINDOW_MS], |r| r.get(0))?;
        if n >= limit {
            return Ok(false);
        }
        c.execute("INSERT INTO auth_rate (key, at_ms) VALUES (?1, ?2)", params![key, now])?;
        Ok(true)
    })
}

/// The active person with this (normalised) address.
fn person_by_email(store: &Store, email: &str) -> rusqlite::Result<Option<(String, String)>> {
    store.with_conn(|c| {
        c.query_row(
            "SELECT id, name FROM users WHERE lower(email) = ?1 AND kind = 'person' AND active = 1 ORDER BY created_at LIMIT 1",
            [email],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
    })
}

fn sign_in_email(server_name: &str, name: &str, code: &str, link: &str, to: &str) -> Email {
    Email {
        to: to.to_string(),
        subject: format!("Your {server_name} sign-in code: {code}"),
        body: format!(
            "Hi {name},\n\n\
             Your sign-in code is {code}\n\n\
             Or open this link to sign in:\n{link}\n\n\
             The code and the link expire in 10 minutes and work once. If you didn't ask to sign in, ignore this email.\n"
        ),
    }
}

/// `POST /api/auth/email/start` `{email}`. Always 200 with the same body for a valid address
/// (429 when the address hit its hourly limit, whoever it belongs to). For an active person it
/// replaces any pending code with a new one and emails it in the background.
pub async fn start(State(st): State<AuthState>, body: Bytes) -> Response {
    let input = match json_body(&body, "send a JSON object with your `email`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(email) = input.get("email").and_then(Json::as_str).and_then(normalize_email) else {
        return error(StatusCode::BAD_REQUEST, "enter a valid email address");
    };
    match allow(&st.store, &format!("email-start:{email}"), STARTS_PER_WINDOW) {
        Ok(true) => {}
        Ok(false) => {
            let mut r = error(StatusCode::TOO_MANY_REQUESTS, "too many sign-in emails for this address; try again in an hour");
            r.headers_mut().insert(header::RETRY_AFTER, axum::http::HeaderValue::from_static("3600"));
            return r;
        }
        Err(e) => return internal(e),
    }
    let person = match person_by_email(&st.store, &email) {
        Ok(p) => p,
        Err(e) => return internal(e),
    };
    // SEC-04, SEC-11: someone the sign-in method policy refuses gets no code. The answer is the
    // same as for an address with no account, so it doesn't reveal which addresses have one.
    let refused = st.store.with_conn(|c| -> rusqlite::Result<bool> {
        Ok(match &person {
            Some((user_id, _)) => crate::identity::policy::refusal(c, user_id, "email")?.is_some(),
            None => crate::identity::policy::refusal_for(c, &email, "member", false, "email")?.is_some(),
        })
    });
    match refused {
        Ok(true) => return reply(StatusCode::OK, json!({ "ok": true, "message": STARTED })),
        Ok(false) => {}
        Err(e) => return internal(e),
    }
    // MEM-19: no account yet, but an approved domain: the code joins the workspace (workspace.rs).
    if person.is_none() {
        let now = st.store.now_ms();
        match st.store.with_conn(|c| crate::workspace::domain_allows(c, &email, now)) {
            Ok(true) => {
                if let Err(e) = crate::workspace::start_join(&st, &email, "domain", None) {
                    return internal(e);
                }
            }
            Ok(false) => {}
            Err(e) => return internal(e),
        }
    }
    if let Some((user_id, name)) = person {
        let now = st.store.now_ms();
        let id = uuid::Uuid::new_v4().to_string();
        let code = six_digits();
        let link_token = secret("link_");
        let saved = st.store.with_conn(|c| -> rusqlite::Result<()> {
            let tx = c.unchecked_transaction()?;
            // A new code replaces the pending one.
            tx.execute("DELETE FROM email_logins WHERE user_id = ?1 AND used_at IS NULL", [&user_id])?;
            tx.execute(
                "INSERT INTO email_logins (id, user_id, code_hash, link_hash, created_ms, expires_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, user_id, code_hash(&id, &code), hash_token(&link_token), now, now + CODE_TTL_MS],
            )?;
            tx.commit()
        });
        if let Err(e) = saved {
            return internal(e);
        }
        // Mailed in the background so the response time does not depend on whether the address
        // has an account.
        let link = format!("{}/auth/email/{link_token}", st.config.trusted_base());
        let message = sign_in_email(&st.config.server_name, &name, &code, &link, &email);
        let config = st.config.clone();
        tokio::spawn(async move {
            if !config.mailer.is_configured() {
                tracing::warn!("an email sign-in was requested, but email is not configured (see docs/auth.md)");
            } else if let Err(e) = config.mailer.send(&message).await {
                tracing::warn!("could not send a sign-in email: {e}");
            }
        });
    }
    reply(StatusCode::OK, json!({ "ok": true, "message": STARTED }))
}

/// Use up a pending login and mint a token, inside the caller's transaction: (user, token), or
/// `None` when the login was already used.
fn claim(tx: &rusqlite::Transaction<'_>, login_id: &str, user_id: &str, ts: &str, origin: &crate::audit::Origin, now: i64, how: &str) -> rusqlite::Result<Option<(Json, String)>> {
    // SEC-04, SEC-11: the workspace may not allow email sign-in for this person.
    crate::identity::policy::check(tx, user_id, "email")?;
    if tx.execute("UPDATE email_logins SET used_at = ?1 WHERE id = ?2 AND used_at IS NULL", params![ts, login_id])? != 1 {
        return Ok(None);
    }
    let token = insert_token(tx, user_id, "email sign-in", ts)?;
    crate::audit::log(tx, origin, now, "auth.signin", Some(user_id), Some(("user", user_id)), json!({ "method": how }))?;
    let user = read_row(tx, &schema::USERS, user_id)?.unwrap_or(Json::Null);
    Ok(Some((user, token)))
}

/// `{user, token, server, connect_url}`, or 401 with `denied`.
fn signed_in(st: &AuthState, headers: &HeaderMap, outcome: rusqlite::Result<Option<(Json, String)>>, denied: &str) -> Response {
    match outcome {
        Ok(Some((user, token))) => {
            let server = st.config.base_for(headers);
            reply(StatusCode::OK, json!({ "user": user, "token": token, "connect_url": connect_url(&server, &token), "server": server }))
        }
        Ok(None) => error(StatusCode::UNAUTHORIZED, denied),
        Err(e) => crate::identity::policy::as_refusal(&e).unwrap_or_else(|| internal(e)),
    }
}

/// `POST /api/auth/email/verify` `{email, code}`: `{user, token, …}` or 401. Every wrong code
/// counts against the pending login; after 5 it stops working.
pub async fn verify(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let input = match json_body(&body, "send a JSON object with `email` and `code`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let email = input.get("email").and_then(Json::as_str).and_then(normalize_email).unwrap_or_default();
    let code: String = input.get("code").and_then(Json::as_str).unwrap_or_default().chars().filter(|c| !c.is_whitespace()).collect();
    let now = st.store.now_ms();
    let ts = crate::time::format_ts(now);
    // MEM-19, MEM-20: someone joining by approved domain or invite link (workspace.rs). Only
    // for an address that may still join: one with an account or a pending invite signs in (or
    // accepts its invite), so a leftover join code never swallows its sign-in code.
    let joining = st.store.with_conn(|c| -> rusqlite::Result<bool> { Ok(crate::workspace::has_pending_join(c, &email, now)? && crate::workspace::may_join(c, &email, now)?) });
    match joining {
        Ok(true) => {
            let name = input.get("name").and_then(Json::as_str);
            return match crate::workspace::verify_join(&st, &headers, &email, &code, name) {
                Ok(outcome) => signed_in(&st, &headers, Ok(outcome), BAD_CODE),
                Err(e) => crate::identity::policy::as_refusal_any(&e).unwrap_or_else(|| internal(e)),
            };
        }
        Ok(false) => {}
        Err(e) => return internal(e),
    }
    // One transaction under the connection lock: check, compare, then count the attempt or claim
    // the login, so parallel guesses cannot get more than MAX_ATTEMPTS tries.
    let outcome = st.store.with_conn(|c| -> rusqlite::Result<Option<(Json, String)>> {
        let tx = c.unchecked_transaction()?;
        let user: Option<String> = tx
            .query_row(
                "SELECT id FROM users WHERE lower(email) = ?1 AND kind = 'person' AND active = 1 ORDER BY created_at LIMIT 1",
                [&email],
                |r| r.get(0),
            )
            .optional()?;
        let Some(user_id) = user else { return Ok(None) };
        let login: Option<(String, String)> = tx
            .query_row(
                "SELECT id, code_hash FROM email_logins WHERE user_id = ?1 AND used_at IS NULL AND expires_ms > ?2 AND attempts < ?3 \
                 ORDER BY created_ms DESC LIMIT 1",
                params![user_id, now, MAX_ATTEMPTS],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((login_id, expected)) = login else { return Ok(None) };
        if code_hash(&login_id, &code) != expected {
            tx.execute("UPDATE email_logins SET attempts = attempts + 1 WHERE id = ?1", [&login_id])?;
            tx.commit()?;
            return Ok(None);
        }
        let done = claim(&tx, &login_id, &user_id, &ts, &crate::audit::Origin::from_headers(&headers), now, "email_code")?;
        tx.commit()?;
        Ok(done)
    });
    signed_in(&st, &headers, outcome, BAD_CODE)
}

/// The pending login a link token belongs to, if it still works: (login id, user id).
pub(crate) fn login_by_link(store: &Store, token: &str) -> rusqlite::Result<Option<(String, String)>> {
    let now = store.now_ms();
    store.with_conn(|c| pending_link(c, token, now))
}

fn pending_link(c: &rusqlite::Connection, token: &str, now: i64) -> rusqlite::Result<Option<(String, String)>> {
    c.query_row(
        "SELECT l.id, l.user_id FROM email_logins l JOIN users u ON u.id = l.user_id \
         WHERE l.link_hash = ?1 AND l.used_at IS NULL AND l.expires_ms > ?2 AND l.attempts < ?3 AND u.active = 1 AND u.kind = 'person'",
        params![hash_token(token), now, MAX_ATTEMPTS],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

/// `POST /api/auth/email/link` `{token}`: sign in with the token from an emailed link (the
/// page at `/auth/email/{token}` calls this when its button is pressed).
pub async fn link(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let input = match json_body(&body, "send a JSON object with the link's `token`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let token = input.get("token").and_then(Json::as_str).unwrap_or_default();
    let now = st.store.now_ms();
    let ts = crate::time::format_ts(now);
    let outcome = st.store.with_conn(|c| -> rusqlite::Result<Option<(Json, String)>> {
        let tx = c.unchecked_transaction()?;
        let Some((login_id, user_id)) = pending_link(&tx, token, now)? else { return Ok(None) };
        let done = claim(&tx, &login_id, &user_id, &ts, &crate::audit::Origin::from_headers(&headers), now, "email_link")?;
        tx.commit()?;
        Ok(done)
    });
    signed_in(&st, &headers, outcome, BAD_LINK)
}
