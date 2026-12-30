//! The shared outbound HTTP client for connectors: one place that retries with backoff and
//! records each connection's health.
//!
//! - Network errors, `429` and `5xx` are retried after each delay in turn (the same schedule
//!   idea as webhook delivery, `compat::Config::webhook_retries`; background work passes that
//!   schedule, interactive calls a short one). A `Retry-After` in seconds lengthens a delay,
//!   up to an hour.
//! - Any other `4xx` is final at once: retrying a bad token or request does not help.
//! - With a connection id, success marks it `active` (`last_success_at`) and a final failure
//!   marks it `error` with the status only (`OutboundError::recorded`: "HTTP 403 after 1
//!   attempt(s): permission is missing"), never what the remote server wrote, on the store's
//!   clock (`connections::record_*`). Settings shows that text.

use crate::Store;
use std::time::Duration;

#[derive(Debug)]
pub struct OutboundError {
    /// The last HTTP status, if the server answered.
    pub status: Option<u16>,
    pub message: String,
    pub attempts: usize,
}

impl std::fmt::Display for OutboundError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            Some(s) => write!(f, "HTTP {s} after {} attempt(s): {}", self.attempts, self.message),
            None => write!(f, "{} (after {} attempt(s))", self.message, self.attempts),
        }
    }
}

fn retryable(status: u16) -> bool {
    status == 429 || status >= 500
}

/// Send the request `build` makes (called once per attempt), retrying as above.
pub async fn send(
    store: &Store,
    connection: Option<&str>,
    delays: &[Duration],
    build: impl Fn() -> reqwest::RequestBuilder,
) -> Result<reqwest::Response, OutboundError> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let (status, message, retry_after) = match build().send().await {
            Ok(r) if r.status().is_success() => {
                if let Some(id) = connection {
                    crate::connections::record_success(store, id);
                }
                return Ok(r);
            }
            Ok(r) => {
                let status = r.status().as_u16();
                let retry_after = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
                let body: String = r.text().await.unwrap_or_default().chars().take(300).collect();
                (Some(status), if body.is_empty() { format!("HTTP {status}") } else { body }, retry_after)
            }
            Err(e) => (None, e.to_string(), None),
        };
        let again = status.is_none_or(retryable) && attempt <= delays.len();
        if !again {
            let err = OutboundError { status, message, attempts: attempt };
            if let Some(id) = connection {
                crate::connections::record_failure(store, id, &err.recorded());
            }
            return Err(err);
        }
        let mut wait = delays[attempt - 1];
        if let Some(s) = retry_after {
            wait = wait.max(Duration::from_secs(s.min(3600)));
        }
        tracing::debug!(attempt, ?status, "outbound call failed, retrying in {wait:?}: {message}");
        tokio::time::sleep(wait).await;
    }
}

// ---- the outbound URL guard ------------------------------------------------------------------

/// `TANGENT_ALLOW_PRIVATE_OUTBOUND=1` (or `true`): admin-configured outbound URLs may reach
/// loopback, private and link-local hosts. Needed for a model server on the same machine or
/// network; off by default. Read when the store opens (`Store::allow_private_outbound`).
pub fn private_allowed_by_env() -> bool {
    std::env::var("TANGENT_ALLOW_PRIVATE_OUTBOUND").is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"))
}

/// Why an outbound URL was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Check an admin-configured URL (a chat webhook, an AI provider base) before calling it:
/// http(s) only, with a host, and every address the host resolves to public, unless
/// `allow_private`. Returns the host and the first address, so the caller can pin the
/// connection to what was checked (`reqwest::ClientBuilder::resolve`).
pub async fn check(url: &str, allow_private: bool) -> Result<(String, std::net::SocketAddr), Refused> {
    let parsed = reqwest::Url::parse(url.trim()).map_err(|_| Refused("the address is not a valid URL".into()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Refused("the address must start with https:// or http://".into()));
    }
    let host = parsed.host_str().filter(|h| !h.is_empty()).ok_or_else(|| Refused("the address has no host".into()))?.trim_start_matches('[').trim_end_matches(']').to_string();
    let port = parsed.port_or_known_default().unwrap_or(443);
    let addrs: Vec<std::net::SocketAddr> = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => vec![std::net::SocketAddr::new(ip, port)],
        Err(_) => tokio::net::lookup_host((host.as_str(), port)).await.map_err(|_| Refused(format!("{host} could not be resolved")))?.collect(),
    };
    let first = *addrs.first().ok_or_else(|| Refused(format!("{host} could not be resolved")))?;
    if !allow_private && addrs.iter().any(|a| !public_ip(a.ip())) {
        return Err(Refused(format!(
            "{host} is a loopback, private or link-local address; the server operator can allow those with TANGENT_ALLOW_PRIVATE_OUTBOUND=1"
        )));
    }
    Ok((host, first))
}

/// The part of `check` that needs no DNS lookup, for places that can't wait for one (a
/// GraphQL mutation, an app form): http(s), a host, and not a literal loopback, private or
/// link-local address or `localhost`. Names that resolve inside the network are caught by
/// `guard` when the URL is called.
pub fn check_literal(url: &str, allow_private: bool) -> Result<(), Refused> {
    let parsed = reqwest::Url::parse(url.trim()).map_err(|_| Refused("the address is not a valid URL".into()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Refused("the address must start with https:// or http://".into()));
    }
    let host = parsed.host_str().filter(|h| !h.is_empty()).ok_or_else(|| Refused("the address has no host".into()))?.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    if allow_private {
        return Ok(());
    }
    let private = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => !public_ip(ip),
        Err(_) => host == "localhost" || host.ends_with(".localhost"),
    };
    if private {
        return Err(Refused(format!(
            "{host} is a loopback, private or link-local address; the server operator can allow those with TANGENT_ALLOW_PRIVATE_OUTBOUND=1"
        )));
    }
    Ok(())
}

/// `check_literal` with the store's setting.
pub fn guard_literal(store: &Store, url: &str) -> Result<(), Refused> {
    check_literal(url, store.allow_private_outbound())
}

/// `check` with the store's setting.
pub async fn guard(store: &Store, url: &str) -> Result<(String, std::net::SocketAddr), Refused> {
    check(url, store.allow_private_outbound()).await
}

/// What every outbound request names itself: the product and version, nothing about the
/// workspace or its people. Some services (CodePen's oEmbed) refuse clients that send none.
pub const USER_AGENT: &str = concat!("Tangent/", env!("CARGO_PKG_VERSION"), " (self-hosted)");

/// A client for one checked URL: no redirects (a redirect could lead anywhere), the host
/// pinned to the address `guard` checked, so DNS cannot change in between, and Tangent's
/// `USER_AGENT`.
pub fn pinned_client(host: &str, addr: std::net::SocketAddr, timeout: Duration) -> reqwest::Client {
    let mut b = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(timeout).user_agent(USER_AGENT);
    if host.parse::<std::net::IpAddr>().is_err() {
        b = b.resolve(host, addr);
    }
    b.build().unwrap_or_default()
}

/// `pinned_client`, kept: calls to the same checked host and address share their open
/// connections, so only the first pays for the TCP and TLS handshake. `guard` still runs for
/// every call; a host that resolves elsewhere gets a client of its own.
pub fn pooled_client(host: &str, addr: std::net::SocketAddr, timeout: Duration) -> reqwest::Client {
    type Key = (String, std::net::SocketAddr, Duration);
    static CLIENTS: std::sync::Mutex<Vec<(Key, reqwest::Client)>> = std::sync::Mutex::new(Vec::new());
    const KEEP: usize = 32;
    let key = (host.to_string(), addr, timeout);
    let mut clients = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = clients.iter().position(|(k, _)| *k == key) {
        // The last used stays longest.
        let used = clients.remove(i);
        let client = used.1.clone();
        clients.push(used);
        return client;
    }
    let client = pinned_client(host, addr, timeout);
    if clients.len() >= KEEP {
        clients.remove(0);
    }
    clients.push((key, client.clone()));
    client
}

impl OutboundError {
    /// What a connection's `last_error` keeps: the status and attempts, with a hint for the
    /// common refusals, and nothing the remote server wrote back.
    pub fn recorded(&self) -> String {
        match self.status {
            Some(s) => {
                let hint = match s {
                    401 => Some("the credentials were refused"),
                    403 => Some("permission is missing"),
                    404 => Some("not found"),
                    429 => Some("rate limited"),
                    500..=599 => Some("the service had an error"),
                    _ => None,
                };
                match hint {
                    Some(h) => format!("HTTP {s} after {} attempt(s): {h}", self.attempts),
                    None => format!("HTTP {s} after {} attempt(s)", self.attempts),
                }
            }
            None => format!("could not be reached (after {} attempt(s))", self.attempts),
        }
    }

    /// The failure without anything the remote server wrote: its status code, or that it could
    /// not be reached. For admin-configured URLs, whose answers must not be echoed back.
    pub fn status_only(&self) -> String {
        match self.status {
            Some(s) => format!("the server answered HTTP {s}"),
            None => "the server could not be reached".to_string(),
        }
    }
}

/// Whether `ip` is a public address an outbound call may reach. IPv4 addresses wrapped in IPv6 (`::ffff:a.b.c.d`
/// mapped, `::a.b.c.d` compatible, and NAT64 `64:ff9b::/96`) get the IPv4 rules, so an AAAA
/// record cannot smuggle in loopback or a metadata endpoint.
pub fn public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || o[0] == 0 // 0.0.0.0/8, "this network"
                || o[0] >= 240 // 240.0.0.0/4, reserved
                || o[0] == 100 && (o[1] & 0xC0) == 64 // 100.64.0.0/10, carrier-grade NAT
                || o[0] == 192 && o[1] == 0 && o[2] == 0 // 192.0.0.0/24, protocol assignments
                || o[0] == 198 && (o[1] & 0xFE) == 18) // 198.18.0.0/15, benchmarking
        }
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_ip(std::net::IpAddr::V4(v4));
            }
            // NAT64 (64:ff9b::/96 well-known, 64:ff9b:1::/48 local-use): the low 32 bits are IPv4.
            if s[0] == 0x64 && s[1] == 0xff9b {
                if s[2..6].iter().all(|x| *x == 0) {
                    let o = v6.octets();
                    return public_ip(std::net::IpAddr::V4(std::net::Ipv4Addr::new(o[12], o[13], o[14], o[15])));
                }
                return false;
            }
            // Deprecated IPv4-compatible addresses (`::a.b.c.d`).
            if s[..6].iter().all(|x| *x == 0) && !v6.is_loopback() && !v6.is_unspecified() {
                let o = v6.octets();
                return public_ip(std::net::IpAddr::V4(std::net::Ipv4Addr::new(o[12], o[13], o[14], o[15])));
            }
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link local
                || (s[0] & 0xffc0) == 0xfec0 // site local (deprecated)
                || s[0] == 0x2001 && s[1] == 0x0db8) // documentation
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The guard refuses loopback, private, link-local and unspecified hosts unless allowed.
    #[tokio::test]
    async fn the_guard_refuses_private_hosts_unless_allowed() {
        for url in ["http://127.0.0.1:9/x", "http://localhost/x", "http://10.1.2.3/", "http://192.168.0.1/", "http://169.254.169.254/latest", "http://0.0.0.0/", "http://[::1]/", "http://[fe80::1]/", "http://[::ffff:127.0.0.1]/"] {
            let e = check(url, false).await.expect_err(url);
            assert!(e.0.contains("TANGENT_ALLOW_PRIVATE_OUTBOUND"), "{url}: {e}");
            assert!(check(url, true).await.is_ok(), "{url} allowed by the operator");
        }
        assert!(check("ftp://example.com/", true).await.is_err());
        assert!(check("not a url", true).await.is_err());
        assert!(check("https://93.184.215.14/hook", false).await.is_ok(), "a public address passes");
        for url in ["http://127.0.0.1:9/x", "http://localhost/x", "http://app.localhost/x", "http://10.1.2.3/", "http://[::1]/", "http://169.254.169.254/"] {
            assert!(check_literal(url, false).is_err(), "{url}");
            assert!(check_literal(url, true).is_ok(), "{url}");
        }
        assert!(check_literal("https://hooks.example.com/x", false).is_ok(), "names are checked when called");
        assert!(check_literal("ftp://example.com/", true).is_err());
    }
}
