//! Sessions (SEC-07, SEC-08, SEC-09).
//!
//! Every sign-in (email code or link, invite, join, passkey, Google) mints a token of kind
//! `session` in `tokens`, with the device name and client it came from, the address and country
//! of its last use, when it was created and when it was last used.
//!
//! - `GET /api/sessions` lists your sessions, the current one first.
//! - `DELETE /api/sessions/{id}` revokes one; `POST /api/sessions/revoke-others` revokes every
//!   session but the current one ("Revoke all").
//! - `PATCH /api/sessions/current` lets the app that received a session from the browser (a
//!   `tangent://connect` link after Google or passkey sign-in) name its device and client.
//! - `POST /api/auth/sign-out` signs you out everywhere: it ends every one of your sessions,
//!   the current one included, so every other device has to sign in again.
//! - A session unused for 30 days lapses: the next request with it is refused and the row is
//!   deleted (`check_and_touch`, called from `Store::authenticate` on every use).
//!
//! Tokens that are not sign-ins (personal API keys, `tangent-server token`, the first-run and
//! `TANGENT_TOKEN` admin tokens) are credentials an operator or a person made on purpose: they
//! are listed with API keys, never expire for being idle, and signing out leaves them alone.

use crate::auth::{AuthState, error, in_person, internal, reply, signed_in};
use crate::store::{Store, hash_token};
use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

/// Sessions unused this long lapse.
pub const IDLE_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// Last use is written at most this often per session (plus whenever the address changes).
const TOUCH_EVERY_MS: i64 = 60 * 1000;
/// Labels of the sign-in flows that mint sessions (older databases have no `kind` yet).
const SESSION_LABELS: &str = "'invite', 'email sign-in', 'join', 'passkey', 'google'";

/// Told whenever sessions end (revoked, signed out, lapsed after 30 idle days) or the IP
/// allowlist changes, so open sync sockets can check whether theirs may stay and close if not
/// (`api::stream_ops`, `socket_may_stay`).
pub static ENDED: std::sync::LazyLock<tokio::sync::broadcast::Sender<()>> = std::sync::LazyLock::new(|| tokio::sync::broadcast::channel(16).0);

/// Whether the token with this hash still signs someone in (sessions only; other tokens: true).
pub fn still_valid(conn: &Connection, hash: &str) -> bool {
    conn.query_row("SELECT kind FROM tokens WHERE token_hash = ?1", [hash], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().is_some()
}

/// The hashed token of a request: `Authorization: Bearer`, else `?token=`.
pub fn request_token_hash(headers: &HeaderMap, query: Option<&str>) -> Option<String> {
    current_hash(headers).or_else(|| query?.split('&').find_map(|p| p.strip_prefix("token=")).map(hash_token))
}

/// Where the current request came from: set by `guard` for the whole request, read when a
/// session is minted or used.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub ip: Option<String>,
    pub country: Option<String>,
    pub user_agent: Option<String>,
    pub device: Option<String>,
}

tokio::task_local! {
    static SEEN: Seen;
}

fn clip(s: &str, n: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(n).collect::<String>().trim().to_string()
}

impl Seen {
    pub fn from_headers(headers: &HeaderMap) -> Self {
        let origin = crate::audit::Origin::from_headers(headers);
        let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        Seen {
            ip: origin.ip,
            country: origin.country,
            user_agent: h("user-agent").map(|v| clip(&v, 300)),
            device: h("x-tangent-device").map(|v| clip(&v, 100)).filter(|v| !v.is_empty()),
        }
    }
}

/// What the current request's `guard` saw, if it runs inside one.
pub fn seen() -> Seen {
    SEEN.try_with(Seen::clone).unwrap_or_default()
}

/// Run `fut` with `seen` as the request's origin (the middleware, and tests).
pub async fn scope<F: std::future::Future>(seen: Seen, fut: F) -> F::Output {
    SEEN.scope(seen, fut).await
}

/// Middleware on every route (inside `audit::stamp_peer`): remember where the request came
/// from, then apply the IP allowlist (`allowlist::check`).
pub async fn guard(State(store): State<std::sync::Arc<Store>>, req: Request, next: Next) -> Response {
    let seen = Seen::from_headers(req.headers());
    SEEN.scope(seen, async move {
        if let Err(refused) = super::allowlist::check(&store, &req) {
            return refused;
        }
        next.run(req).await
    })
    .await
}

fn has_column(conn: &Connection, column: &str) -> rusqlite::Result<bool> {
    conn.query_row("SELECT COUNT(*) > 0 FROM pragma_table_info('tokens') WHERE name = ?1", [column], |r| r.get(0))
}

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let first = !has_column(conn, "kind")?;
    for (column, decl) in [
        ("kind", "TEXT"),
        ("device_name", "TEXT"),
        ("ip", "TEXT"),
        ("country", "TEXT"),
        ("user_agent", "TEXT"),
        ("created_ms", "INTEGER"),
        ("last_used_ms", "INTEGER"),
    ] {
        if !has_column(conn, column)? {
            conn.execute_batch(&format!("ALTER TABLE tokens ADD COLUMN {column} {decl}"))?;
        }
    }
    if first {
        // Sign-ins from before sessions existed become sessions, idle from now on: each gets 30
        // days from the upgrade rather than lapsing at once.
        let now = crate::time::system_ms();
        conn.execute(
            &format!(
                "UPDATE tokens SET kind = 'session', created_ms = CAST((julianday(created_at) - 2440587.5) * 86400000 AS INTEGER), last_used_ms = ?1 \
                 WHERE label IN ({SESSION_LABELS})"
            ),
            [now],
        )?;
    }
    conn.execute_batch("CREATE INDEX IF NOT EXISTS tokens_user ON tokens(user_id)")?;
    Ok(())
}

/// Delete every session idle for longer than 30 days (on each sign-in and sessions list, and
/// with the server's minute tick, so lapsed sessions disappear even when nobody uses them
/// again), and tell open sync sockets so a lapsed session's sockets close.
pub fn sweep(conn: &Connection, now: i64) -> rusqlite::Result<usize> {
    let n = conn.execute("DELETE FROM tokens WHERE kind = 'session' AND coalesce(last_used_ms, created_ms, ?1) < ?1 - ?2", params![now, IDLE_MS])?;
    if n > 0 {
        let _ = ENDED.send(());
    }
    Ok(n)
}

/// Whether an open sync socket may stay open: its token still signs someone in (a session that
/// lapsed or was revoked does not) and the IP allowlist still lets its address in.
pub fn socket_may_stay(conn: &Connection, token_hash: Option<&str>, ip: Option<&str>, now: i64) -> bool {
    token_hash.is_none_or(|t| still_valid(conn, t)) && super::allowlist::still_allowed(conn, ip, token_hash, now)
}

/// Make the token just inserted with `hash` a session started now, from where this request
/// came from (`auth::insert_token`).
pub(crate) fn mark_session(conn: &Connection, hash: &str, now: i64) -> rusqlite::Result<()> {
    sweep(conn, now)?;
    let s = seen();
    conn.execute(
        "UPDATE tokens SET kind = 'session', created_ms = ?2, last_used_ms = ?2, ip = ?3, country = ?4, user_agent = ?5, device_name = ?6 WHERE token_hash = ?1",
        params![hash, now, s.ip, s.country, s.user_agent, s.device],
    )?;
    Ok(())
}

/// On every use of a token: a session idle for 30 days is deleted and refused (`false`);
/// otherwise its last use and address are brought up to date (at most once a minute unless the
/// address changed). Other tokens pass unchanged.
pub(crate) fn check_and_touch(conn: &Connection, hash: &str, now: i64) -> rusqlite::Result<bool> {
    let row: Option<(Option<String>, Option<i64>, Option<i64>)> =
        conn.query_row("SELECT kind, last_used_ms, created_ms FROM tokens WHERE token_hash = ?1", [hash], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let Some((kind, last, created)) = row else { return Ok(false) };
    if kind.as_deref() != Some("session") {
        return Ok(true);
    }
    let since = last.or(created).unwrap_or(now);
    if now - since > IDLE_MS {
        conn.execute("DELETE FROM tokens WHERE token_hash = ?1", [hash])?;
        let _ = ENDED.send(());
        return Ok(false);
    }
    let s = seen();
    conn.execute(
        "UPDATE tokens SET last_used_ms = ?2, ip = coalesce(?3, ip), country = coalesce(?4, country) \
         WHERE token_hash = ?1 AND (last_used_ms IS NULL OR last_used_ms < ?2 - ?5 OR ip IS NOT coalesce(?3, ip))",
        params![hash, now, s.ip, s.country, TOUCH_EVERY_MS],
    )?;
    Ok(true)
}

/// The token this request carries (`Authorization: Bearer`), hashed.
fn current_hash(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(axum::http::header::AUTHORIZATION)?.to_str().ok()?.trim();
    let token = raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer "))?.trim();
    Some(hash_token(token))
}

/// "Tangent for macOS", "Safari on macOS", "curl", … from a User-Agent.
pub fn client_name(ua: &str) -> String {
    let os = if ua.contains("iPhone") || ua.contains("iPad") || ua.contains("Tangent-iOS") {
        "iOS"
    } else if ua.contains("Mac OS X") || ua.contains("Macintosh") || ua.contains("Tangent-macOS") {
        "macOS"
    } else if ua.contains("Android") {
        "Android"
    } else if ua.contains("Windows") {
        "Windows"
    } else if ua.contains("Linux") {
        "Linux"
    } else {
        ""
    };
    let app = if ua.starts_with("Tangent") {
        return if os.is_empty() { "Tangent".into() } else { format!("Tangent for {os}") };
    } else if ua.contains("Firefox/") {
        "Firefox"
    } else if ua.contains("Edg/") {
        "Edge"
    } else if ua.contains("Chrome/") {
        "Chrome"
    } else if ua.contains("Safari/") {
        "Safari"
    } else {
        return ua.split(['/', ' ']).next().filter(|s| !s.is_empty()).unwrap_or("Unknown client").to_string();
    };
    if os.is_empty() { app.to_string() } else { format!("{app} on {os}") }
}

/// The sign-in method a session's label stands for.
fn method_of(label: &str) -> &'static str {
    match label {
        "email sign-in" => "email",
        "invite" => "invite",
        "join" => "join",
        "passkey" => "passkey",
        "google" => "google",
        "saml" => "saml",
        _ => "other",
    }
}

pub fn list(conn: &Connection, user: &str, current: Option<&str>) -> rusqlite::Result<Vec<Json>> {
    let mut stmt = conn.prepare(
        "SELECT token_hash, label, device_name, ip, country, user_agent, created_ms, last_used_ms, created_at FROM tokens \
         WHERE user_id = ?1 AND kind = 'session' ORDER BY coalesce(last_used_ms, created_ms) DESC",
    )?;
    let rows = stmt.query_map([user], |r| {
        let hash: String = r.get(0)?;
        let label: Option<String> = r.get(1)?;
        let ua: Option<String> = r.get(5)?;
        let created: Option<i64> = r.get(6)?;
        let last: Option<i64> = r.get(7)?;
        let created_at: String = r.get(8)?;
        let since = last.or(created);
        Ok(json!({
            "id": &hash[..16],
            "current": current == Some(hash.as_str()),
            "method": method_of(label.as_deref().unwrap_or_default()),
            "device_name": r.get::<_, Option<String>>(2)?,
            "client": ua.as_deref().map(client_name).unwrap_or_else(|| "Unknown client".into()),
            "user_agent": ua,
            "ip": r.get::<_, Option<String>>(3)?,
            "country": r.get::<_, Option<String>>(4)?,
            "created_at": created.map(crate::time::format_ts).unwrap_or(created_at),
            "last_used_at": since.map(crate::time::format_ts),
            "expires_at": since.map(|s| crate::time::format_ts(s + IDLE_MS)),
        }))
    })?;
    let mut out: Vec<Json> = rows.collect::<Result<_, _>>()?;
    out.sort_by_key(|s| !s["current"].as_bool().unwrap_or(false));
    Ok(out)
}

/// `GET /api/sessions`
async fn list_route(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let current = current_hash(&headers);
    let now = st.store.now_ms();
    match st.store.with_conn(|c| sweep(c, now).and_then(|_| list(c, &user, current.as_deref()))) {
        Ok(sessions) => reply(StatusCode::OK, json!({ "sessions": sessions, "idle_days": IDLE_MS / 86_400_000 })),
        Err(e) => internal(e),
    }
}

/// Delete the caller's sessions matching `which` and record it; returns how many ended.
fn revoke(st: &AuthState, headers: &HeaderMap, user: &str, which: &str, arg: Option<&str>, kind: &str) -> rusqlite::Result<usize> {
    let now = st.store.now_ms();
    let origin = crate::audit::Origin::from_headers(headers);
    st.store.with_conn(|c| {
        let tx = c.unchecked_transaction()?;
        let n = tx.execute(&format!("DELETE FROM tokens WHERE user_id = ?1 AND kind = 'session' AND {which}"), params![user, arg.unwrap_or_default()])?;
        if n > 0 {
            crate::audit::log(&tx, &origin, now, kind, Some(user), Some(("user", user)), json!({ "sessions": n }))?;
        }
        tx.commit()?;
        if n > 0 {
            let _ = ENDED.send(());
        }
        Ok(n)
    })
}

/// `DELETE /api/sessions/{id}`: 204, or 404 when you have no session with that id.
async fn revoke_one(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if id.len() != 16 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return error(StatusCode::NOT_FOUND, "no session with that id");
    }
    match revoke(&st, &headers, &user, "substr(token_hash, 1, 16) = ?2", Some(&id.to_ascii_lowercase()), "auth.session_revoked") {
        Ok(0) => error(StatusCode::NOT_FOUND, "no session with that id"),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}

/// `PATCH /api/sessions/current`: the app that now holds this session (handed over from a
/// browser by a `tangent://connect` link) names its device and client. Only those two change;
/// answers the session as listed. A token that is not a session answers 204.
async fn claim_current(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let current = current_hash(&headers).unwrap_or_default();
    let s = seen();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Option<Json>> {
        let n = c.execute(
            "UPDATE tokens SET device_name = coalesce(?3, device_name), user_agent = coalesce(?4, user_agent) WHERE token_hash = ?1 AND user_id = ?2 AND kind = 'session'",
            params![current, user, s.device, s.user_agent],
        )?;
        if n == 0 {
            return Ok(None);
        }
        Ok(list(c, &user, Some(&current))?.into_iter().find(|s| s["current"] == true))
    });
    match out {
        Ok(Some(s)) => reply(StatusCode::OK, json!({ "session": s })),
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}

/// `POST /api/sessions/revoke-others`: every session but this one.
async fn revoke_others(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let current = current_hash(&headers).unwrap_or_default();
    match revoke(&st, &headers, &user, "token_hash <> ?2", Some(&current), "auth.session_revoked") {
        Ok(n) => reply(StatusCode::OK, json!({ "revoked": n })),
        Err(e) => internal(e),
    }
}

/// `POST /api/auth/sign-out`: end every one of your sessions, this one included.
async fn sign_out(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match revoke(&st, &headers, &user, "?2 = ?2", None, "auth.signout") {
        Ok(n) => reply(StatusCode::OK, json!({ "revoked": n })),
        Err(e) => internal(e),
    }
}

pub(crate) fn routes() -> Router<AuthState> {
    Router::new()
        .route("/api/sessions", get(list_route))
        .route("/api/sessions/revoke-others", post(revoke_others))
        .route("/api/sessions/current", axum::routing::patch(claim_current))
        .route("/api/sessions/{id}", delete(revoke_one))
        .route("/api/auth/sign-out", post(sign_out))
}

#[cfg(test)]
mod tests {
    use super::client_name;

    #[test]
    fn names_clients() {
        assert_eq!(client_name("Tangent-macOS/1.0 (Mac mini)"), "Tangent for macOS");
        assert_eq!(client_name("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15"), "Safari on macOS");
        assert_eq!(client_name("Mozilla/5.0 (Windows NT 10.0) AppleWebKit/537.36 Chrome/130.0 Safari/537.36"), "Chrome on Windows");
        assert_eq!(client_name("curl/8.7.1"), "curl");
    }
}
