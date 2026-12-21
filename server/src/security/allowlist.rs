//! IP allowlist (SEC-05): owners limit all client access to listed addresses and CIDR ranges.
//!
//! - `GET /api/workspace/ip-allowlist` (admins read; owners change it, MEM-07): `{ranges, enabled, your_ip}`.
//! - `PUT /api/workspace/ip-allowlist` `{ranges}` (owners): single addresses (`203.0.113.7`,
//!   `2001:db8::1`) or CIDR ranges (`10.0.0.0/8`, `2001:db8::/32`). An empty list turns the
//!   restriction off.
//! - When the list is set, every request from an address outside it is refused with 403 and
//!   `code: "ip_restricted"`: the sync API, the socket, `/graphql`, files, pages, everything.
//! - Owner fallback: requests signed in as a workspace owner pass from anywhere, so a wrong list
//!   can always be fixed. Saving a list that leaves out the address you are saving from is
//!   refused unless you are an owner.
//! - Still reachable from anywhere: the health check, the sign-in surfaces (so an owner can sign
//!   in from outside; anyone else's new session is refused on first use), and the receivers
//!   that third-party services call (inbound issues and email, GitHub, Slack, code host events,
//!   automation webhooks), which authenticate with their own secrets.
//!
//! The address is the socket peer, or, when the peer is a reverse proxy the operator trusts
//! (`TANGENT_TRUSTED_PROXIES`), the client address it forwarded (`audit::resolve_client`).
//! Forwarding headers from anyone else are ignored, so they can't talk past the list.
//!
//! Saving the list re-checks every open sync socket: one from an address the new list leaves out
//! closes (owners' stay, as their requests pass).

use crate::auth::{AuthState, admin, error, internal, json_body, reply};
use crate::store::Store;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use axum::routing::get;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::net::IpAddr;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS security_settings (
           key TEXT PRIMARY KEY,
           value TEXT NOT NULL,
           updated_at TEXT NOT NULL,
           updated_by TEXT
         );",
    )
}

/// One allowed address or range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    addr: IpAddr,
    prefix: u8,
}

impl Range {
    /// `1.2.3.4`, `1.2.3.0/24`, `2001:db8::1` or `2001:db8::/32`.
    pub fn parse(s: &str) -> Option<Range> {
        let s = s.trim();
        let (a, p) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let addr: IpAddr = a.trim().parse().ok()?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match p {
            Some(p) => p.trim().parse::<u8>().ok().filter(|p| *p <= max)?,
            None => max,
        };
        Some(Range { addr, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        // An IPv4 client reaching a dual-stack socket shows up as ::ffff:a.b.c.d.
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
            v4 => v4,
        };
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = if self.prefix == 0 { 0 } else { u32::MAX << (32 - self.prefix) };
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = if self.prefix == 0 { 0 } else { u128::MAX << (128 - self.prefix) };
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }

    /// The canonical text: the network address, with `/prefix` unless it is a single address.
    pub fn canonical(&self) -> String {
        let net = match self.addr {
            IpAddr::V4(a) => IpAddr::V4((u32::from(a) & if self.prefix == 0 { 0 } else { u32::MAX << (32 - self.prefix) }).into()),
            IpAddr::V6(a) => IpAddr::V6((u128::from(a) & if self.prefix == 0 { 0 } else { u128::MAX << (128 - self.prefix) }).into()),
        };
        let full = if net.is_ipv4() { 32 } else { 128 };
        if self.prefix == full { net.to_string() } else { format!("{net}/{}", self.prefix) }
    }
}

/// The saved list (empty when the restriction is off).
pub fn ranges(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let raw: Option<String> = conn.query_row("SELECT value FROM security_settings WHERE key = 'ip_allowlist'", [], |r| r.get(0)).optional()?;
    Ok(raw.and_then(|r| serde_json::from_str::<Vec<String>>(&r).ok()).unwrap_or_default())
}

pub fn allows(list: &[String], ip: Option<&str>) -> bool {
    let Some(ip) = ip.and_then(|i| i.parse::<IpAddr>().ok()) else { return false };
    list.iter().filter_map(|r| Range::parse(r)).any(|r| r.contains(ip))
}

/// Paths outside the restriction (see the module comment).
fn exempt(method: &Method, path: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "/api/health",
        "/api/auth/",
        "/auth/",
        "/invite/",
        "/join/",
        "/api/inbound/",
        "/api/inbound-email/",
        "/api/github/webhook",
        "/api/codehost/events",
        "/api/slack/events",
        "/api/slack/interactions",
        // The identity provider's SCIM requests carry their own token (identity/scim.rs).
        "/scim/v2/",
        // A launch host's wizard, installers and relays: team servers and the people launching
        // them come from anywhere; the claim and relays carry their own credentials (launch/).
        "/launch",
        "/api/launch/",
    ];
    if PREFIXES.iter().any(|p| path.starts_with(p)) {
        return true;
    }
    let parts: Vec<&str> = path.split('/').collect();
    // POST /api/invites/{code}/accept and POST /api/automations/{id}/webhook.
    matches!(parts.as_slice(), ["", "api", "invites", _, "accept"])
        || (method == Method::POST && matches!(parts.as_slice(), ["", "api", "automations", _, "webhook"]))
}

fn bearer_or_query(req: &Request) -> Option<String> {
    let header = req.headers().get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).map(str::trim);
    if let Some(t) = header.and_then(|h| h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer "))) {
        return Some(t.trim().to_string());
    }
    req.uri().query()?.split('&').find_map(|p| p.strip_prefix("token=")).map(str::to_string)
}

/// Whether the token with this hash signs in an active owner (a live session or a non-session
/// token).
fn is_owner_hash(conn: &Connection, hash: &str, now: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT COUNT(*) > 0 FROM tokens t JOIN users u ON u.id = t.user_id \
         WHERE t.token_hash = ?1 AND u.role = 'owner' AND u.active = 1 AND u.kind = 'person' \
         AND (t.kind IS NOT 'session' OR coalesce(t.last_used_ms, t.created_ms, ?2) >= ?2 - ?3) \
         AND NOT EXISTS (SELECT 1 FROM api_keys k WHERE k.token_hash = t.token_hash AND (k.scopes IS NOT NULL OR k.team_ids IS NOT NULL))",
        params![hash, now, super::sessions::IDLE_MS],
        |r| r.get(0),
    )
}

/// Whether a connection from `ip` holding the token with this hash may stay open under the
/// saved list: the list is off, `ip` is on it, or the token signs in an owner. Open sync sockets
/// ask this again whenever the list changes (`api::stream_ops`).
pub fn still_allowed(conn: &Connection, ip: Option<&str>, token_hash: Option<&str>, now: i64) -> bool {
    let list = ranges(conn).unwrap_or_default();
    list.is_empty() || allows(&list, ip) || token_hash.is_some_and(|h| is_owner_hash(conn, h, now).unwrap_or(false))
}

/// Apply the allowlist to one request: `Err` is the 403 to send.
pub(crate) fn check(store: &Store, req: &Request) -> Result<(), Response> {
    let list = store.with_conn(ranges).unwrap_or_default();
    if list.is_empty() || exempt(req.method(), req.uri().path()) {
        return Ok(());
    }
    let ip = super::sessions::seen().ip;
    if allows(&list, ip.as_deref()) {
        return Ok(());
    }
    // Owner fallback (checked without counting as a use of the token: the request may still
    // be refused, and a refused request must not keep an idle session alive).
    if let Some(token) = bearer_or_query(req)
        && store.with_conn(|c| is_owner_hash(c, &crate::store::hash_token(&token), store.now_ms())).unwrap_or(false)
    {
        return Ok(());
    }
    let message = format!("This workspace only accepts connections from approved networks, and {} is not one of them. Ask a workspace admin.", ip.as_deref().unwrap_or("your address"));
    Err(reply(StatusCode::FORBIDDEN, json!({ "error": { "message": message, "code": "ip_restricted" } })))
}

/// `GET /api/workspace/ip-allowlist`
async fn get_list(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    if let Err(r) = admin(&st.store, &headers) {
        return r;
    }
    let your_ip = super::sessions::seen().ip;
    match st.store.with_conn(ranges) {
        Ok(list) => reply(StatusCode::OK, json!({ "enabled": !list.is_empty(), "ranges": list, "your_ip": your_ip })),
        Err(e) => internal(e),
    }
}

/// `PUT /api/workspace/ip-allowlist` `{ranges}`
async fn put_list(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send `{\"ranges\": [\"203.0.113.0/24\", …]}`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(raw) = input.get("ranges").and_then(Json::as_array) else {
        return error(StatusCode::BAD_REQUEST, "send `ranges`: a list of addresses or CIDR ranges (empty turns the restriction off)");
    };
    if raw.len() > 500 {
        return error(StatusCode::BAD_REQUEST, "at most 500 ranges");
    }
    let mut list: Vec<String> = Vec::new();
    for v in raw {
        let s = v.as_str().unwrap_or_default();
        let Some(r) = Range::parse(s) else {
            return error(StatusCode::BAD_REQUEST, format!("`{s}` is not an IP address or a CIDR range such as 203.0.113.0/24"));
        };
        let c = r.canonical();
        if !list.contains(&c) {
            list.push(c);
        }
    }
    // Only owners save the list (MEM-07), and owners reach the workspace from anywhere, so
    // saving can't lock out the person saving it.
    let your_ip = super::sessions::seen().ip;
    let now = st.store.now_ms();
    let ts = crate::time::format_ts(now);
    let origin = crate::audit::Origin::from_headers(&headers);
    let saved = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        if list.is_empty() {
            tx.execute("DELETE FROM security_settings WHERE key = 'ip_allowlist'", [])?;
        } else {
            tx.execute(
                "INSERT INTO security_settings (key, value, updated_at, updated_by) VALUES ('ip_allowlist', ?1, ?2, ?3) \
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at, updated_by = excluded.updated_by",
                params![serde_json::to_string(&list).unwrap_or_default(), ts, user],
            )?;
        }
        crate::audit::log(&tx, &origin, now, "security.ip_allowlist_changed", Some(&user), None, json!({ "ranges": list }))?;
        tx.commit()
    });
    match saved {
        Ok(()) => {
            // Open sync sockets from addresses the new list leaves out close (`api::stream_ops`).
            let _ = super::sessions::ENDED.send(());
            reply(StatusCode::OK, json!({ "enabled": !list.is_empty(), "ranges": list, "your_ip": your_ip }))
        }
        Err(e) => internal(e),
    }
}

pub(crate) fn routes() -> Router<AuthState> {
    Router::new().route("/api/workspace/ip-allowlist", get(get_list).put(put_list))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_matches_ranges() {
        let r = Range::parse("10.1.2.3/8").unwrap();
        assert_eq!(r.canonical(), "10.0.0.0/8");
        assert!(r.contains("10.200.0.1".parse().unwrap()));
        assert!(!r.contains("11.0.0.1".parse().unwrap()));
        assert!(r.contains("::ffff:10.9.9.9".parse().unwrap()));
        assert_eq!(Range::parse("203.0.113.7").unwrap().canonical(), "203.0.113.7");
        let v6 = Range::parse("2001:db8::/32").unwrap();
        assert!(v6.contains("2001:db8:1::5".parse().unwrap()));
        assert!(!v6.contains("2001:db9::1".parse().unwrap()));
        assert!(Range::parse("0.0.0.0/0").unwrap().contains("8.8.8.8".parse().unwrap()));
        assert!(Range::parse("10.0.0.0/33").is_none());
        assert!(Range::parse("not-an-ip").is_none());
        assert!(Range::parse("10.0.0/8").is_none());
    }
}
