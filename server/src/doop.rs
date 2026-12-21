//! Doop, the open-source design canvas (github.com/MrFruitDude/doop), as a Tangent integration.
//!
//! Doop talks to Tangent through the GraphQL API: it is
//! an OAuth app installed with `actor=app` that people delegate issues to (agent sessions,
//! `agent_apps/`), and its MCP tools read issues with a personal API key. Nothing here is
//! needed for that; `docs/integrations/doop.md` says which Doop settings point where.
//!
//! What this module adds is the workspace's list of Doop servers:
//!
//! - Links to a canvas (`/c/<id>`, `?page=`, `?frame=`) on one of these servers preview as the
//!   frame's or canvas's image (`embeds.rs`, provider `doop`).
//! - The Doop listing in Settings › Integrations reads its health from the OAuth app whose
//!   redirect URI is on one of these servers (the app Doop's install registers).
//!
//! The list is the workspace setting `doop_hosts`, a JSON array of host patterns, seeded with
//! [`DEFAULT_HOSTS`]. A pattern is a host name, optionally with a port, where `*` stands for
//! part of the first label (`*-doop.example.com` matches the team servers Doop's
//! launch flow names `<team>-doop.example.com`, and `*.example.com` any one
//! subdomain). Links must be https unless the pattern is written as `http://host[:port]` (a
//! Doop on a local network).
//!
//! - `GET /api/integrations/doop`: the hosts, the default, the Doop apps registered (matched by
//!   redirect host) and whether each is installed. Any member.
//! - `PUT /api/integrations/doop` `{"hosts": [...]}` (`null` for the default): people who
//!   manage integrations. Audited as `integration.doop_hosts_changed`.

use crate::compat::CompatState;
use axum::Json as AxumJson;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rusqlite::Connection;
use serde_json::{Value as Json, json};

/// Workspace setting holding the host patterns (a JSON array of strings).
pub const SETTING: &str = "doop_hosts";
/// What the setting holds until someone changes it.
pub const DEFAULT_HOSTS: &[&str] = &["doop.design"];
/// Most patterns a workspace keeps.
pub const MAX_HOSTS: usize = 50;

/// The workspace's Doop host patterns.
pub fn hosts(c: &Connection) -> Vec<String> {
    crate::audit::setting(c, SETTING)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_else(|| DEFAULT_HOSTS.iter().map(|s| s.to_string()).collect())
}

/// One parsed pattern: whether plain http is allowed, the host pattern and an optional port.
struct Pattern<'a> {
    http: bool,
    host: &'a str,
    port: Option<u16>,
}

fn split(raw: &str) -> Option<Pattern<'_>> {
    let raw = raw.trim();
    let (http, rest) = match raw.strip_prefix("http://") {
        Some(r) => (true, r),
        None => (false, raw.strip_prefix("https://").unwrap_or(raw)),
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h, Some(p.parse::<u16>().ok().filter(|p| *p > 0)?)),
        None => (rest, None),
    };
    Some(Pattern { http, host, port })
}

/// Why a pattern can't be used, or None.
pub fn pattern_problem(raw: &str) -> Option<String> {
    let Some(p) = split(raw) else { return Some(format!("`{raw}`: the port must be a number")) };
    if raw.trim().starts_with("https://") || raw.trim().starts_with("http://") {
        let after = raw.trim().split_once("://").map(|x| x.1).unwrap_or_default();
        if after.trim_end_matches('/').contains('/') {
            return Some(format!("`{raw}`: give a host, not a page address"));
        }
    }
    let labels: Vec<&str> = p.host.split('.').collect();
    if p.host.is_empty() || p.host.len() > 253 || labels.len() < 2 && p.host != "localhost" {
        return Some(format!("`{raw}`: give a host name such as doop.example.com"));
    }
    for (i, l) in labels.iter().enumerate() {
        let wild = l.contains('*');
        if wild && i != 0 {
            return Some(format!("`{raw}`: `*` may only be in the first part of the host"));
        }
        if l.matches('*').count() > 1 {
            return Some(format!("`{raw}`: one `*` per pattern"));
        }
        let ok = !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'*');
        if !ok {
            return Some(format!("`{raw}`: hosts use lower-case letters, digits, `-` and `*`"));
        }
    }
    // `*` alone or `*.com`-like patterns would claim whole public suffixes.
    if labels[0].contains('*') && labels.len() < 3 {
        return Some(format!("`{raw}`: a wildcard needs at least two fixed parts after it (`*.example.com`)"));
    }
    None
}

/// Whether one label matches a label pattern with at most one `*` (one or more of `[a-z0-9-]`).
fn label_matches(pattern: &str, label: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == label,
        Some((pre, post)) => {
            label.len() > pre.len() + post.len()
                && label.starts_with(pre)
                && label.ends_with(post)
                && label[pre.len()..label.len() - post.len()].bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        }
    }
}

/// Whether a link on `scheme://host[:port]` is on a server the pattern names.
pub fn matches(pattern: &str, scheme: &str, host: &str, port: Option<u16>) -> bool {
    let Some(p) = split(pattern) else { return false };
    let scheme_ok = scheme == "https" || (scheme == "http" && p.http);
    if !scheme_ok || pattern_problem(pattern).is_some() {
        return false;
    }
    let default = if scheme == "http" { 80 } else { 443 };
    if p.port.unwrap_or(default) != port.unwrap_or(default) {
        return false;
    }
    let host = host.to_ascii_lowercase();
    let (want, got): (Vec<&str>, Vec<&str>) = (p.host.split('.').collect(), host.split('.').collect());
    want.len() == got.len() && want.iter().zip(&got).all(|(w, g)| label_matches(w, g))
}

/// Whether `url` is on one of `patterns`.
pub fn is_doop(patterns: &[String], url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else { return false };
    patterns.iter().any(|p| matches(p, url.scheme(), host, url.port()))
}

// ---- the Doop app (installed agent) ------------------------------------------------------------

/// The OAuth apps registered for Doop servers: an app whose redirect URI is on one of the
/// workspace's Doop hosts (Doop's callback is `/api/integrations/linear/callback`).
pub fn apps(c: &Connection) -> Vec<Json> {
    let patterns = hosts(c);
    let rows: Vec<(String, String, String, Option<String>, Option<String>, bool)> = c
        .prepare(
            "SELECT a.client_id, a.name, a.redirect_uris, a.webhook_url, a.actor_user_id, \
             EXISTS(SELECT 1 FROM app_installs i WHERE i.client_id = a.client_id) FROM oauth_apps a ORDER BY a.created_at, a.client_id",
        )
        .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.collect())
        .unwrap_or_default();
    rows.into_iter()
        .filter_map(|(client, name, redirects, webhook, actor, installed)| {
            let uris: Vec<String> = serde_json::from_str(&redirects).unwrap_or_default();
            let host = uris.iter().filter_map(|u| reqwest::Url::parse(u).ok()).find(|u| is_doop(&patterns, u))?;
            let sessions: i64 = actor
                .as_deref()
                .and_then(|a| c.query_row("SELECT COUNT(*) FROM agent_sessions WHERE app_user_id = ?1", [a], |r| r.get(0)).ok())
                .unwrap_or(0);
            Some(json!({
                "clientId": client,
                "name": name,
                "redirectHost": host.host_str().map(|h| match host.port() { Some(p) => format!("{h}:{p}"), None => h.to_string() }),
                "installed": installed,
                "webhook": webhook.is_some_and(|w| !w.is_empty()),
                "sessions": sessions,
            }))
        })
        .collect()
}

/// The directory listing's health, from the Doop app: installed is set up, registered only
/// needs attention, none is available.
pub fn health(c: &Connection) -> Json {
    let apps = apps(c);
    let state = |s: &str, d: String| json!({ "state": s, "detail": d });
    match apps.iter().find(|a| a["installed"] == true) {
        Some(a) => {
            let n = a["sessions"].as_i64().unwrap_or(0);
            let runs = if n == 1 { "1 design session".to_string() } else { format!("{n} design sessions") };
            state("connected", format!("Installed from {} · {runs}", a["redirectHost"].as_str().unwrap_or("a Doop server")))
        }
        None if !apps.is_empty() => state("attention", format!("Registered from {}, not installed yet", apps[0]["redirectHost"].as_str().unwrap_or("a Doop server"))),
        None => state("available", format!("Links to {} preview; no Doop app installed", hosts(c).join(", "))),
    }
}

// ---- HTTP ------------------------------------------------------------------------------------

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, AxumJson(json!({ "error": { "message": message.into() } }))).into_response()
}

/// The signed-in person (guests too: they need the hosts to recognise links) and whether they
/// may change the setting.
fn caller(st: &CompatState, headers: &HeaderMap) -> Result<(String, bool, bool), Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &user)).ok().flatten();
    let Some(role) = role else { return Err(error(StatusCode::UNAUTHORIZED, "unknown person")) };
    let guest = role == "guest";
    let manages = !guest && st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", &user)).unwrap_or(false);
    Ok((user, guest, manages))
}

fn state_json(st: &CompatState, guest: bool, editable: bool) -> Json {
    st.store.with_conn(|c| {
        let mut out = json!({
            "hosts": hosts(c),
            "defaultHosts": DEFAULT_HOSTS,
            "editable": editable,
        });
        // Guests learn which servers are Doop's (to draw links), not the workspace's apps.
        if !guest {
            out["apps"] = json!(apps(c));
            out["health"] = health(c);
        }
        out
    })
}

pub async fn get_state(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    match caller(&st, &headers) {
        Ok((_, guest, editable)) => AxumJson(state_json(&st, guest, editable)).into_response(),
        Err(r) => r,
    }
}

/// `PUT /api/integrations/doop` `{"hosts": ["doop.example.com", "*-doop.example.ca"] | null}`.
pub async fn put_state(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match caller(&st, &headers) {
        Ok((u, _, true)) => u,
        Ok(_) => return error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace"),
        Err(r) => return r,
    };
    let Ok(input) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let next: Option<Vec<String>> = match &input["hosts"] {
        Json::Null => None,
        Json::Array(list) => {
            let mut out: Vec<String> = vec![];
            for v in list {
                let Some(s) = v.as_str() else { return error(StatusCode::BAD_REQUEST, "`hosts` holds strings") };
                let s = s.trim().trim_end_matches('/').to_ascii_lowercase();
                if s.is_empty() {
                    continue;
                }
                if let Some(p) = pattern_problem(&s) {
                    return error(StatusCode::BAD_REQUEST, p);
                }
                if !out.contains(&s) {
                    out.push(s);
                }
            }
            if out.len() > MAX_HOSTS {
                return error(StatusCode::BAD_REQUEST, format!("at most {MAX_HOSTS} Doop servers"));
            }
            Some(out)
        }
        _ => return error(StatusCode::BAD_REQUEST, "`hosts` must be a list of host names, or null for the default"),
    };
    let before = st.store.with_conn(hosts);
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let text = next.as_ref().map(|n| json!(n).to_string());
    let after: Vec<String> = next.clone().unwrap_or_else(|| DEFAULT_HOSTS.iter().map(|s| s.to_string()).collect());
    let res = st.store.with_conn(|c| -> rusqlite::Result<()> {
        crate::audit::set_setting(c, SETTING, text.as_deref())?;
        if before != after {
            crate::audit::log(c, &origin, now, "integration.doop_hosts_changed", Some(&user), None, json!({ "before": before, "after": after }))?;
        }
        Ok(())
    });
    if let Err(e) = res {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    AxumJson(state_json(&st, false, true)).into_response()
}

pub fn routes() -> Router<CompatState> {
    Router::new().route("/api/integrations/doop", get(get_state).put(put_state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(pattern: &str, url: &str) -> bool {
        is_doop(&[pattern.to_string()], &reqwest::Url::parse(url).unwrap())
    }

    #[test]
    fn host_patterns_match_one_server_or_a_family() {
        assert!(on("doop.design", "https://doop.design/c/AbC123"));
        assert!(on("doop.design", "https://DOOP.design/c/AbC123"));
        assert!(!on("doop.design", "http://doop.design/c/AbC123"), "https unless the pattern says http");
        assert!(!on("doop.design", "https://evil.doop.design/c/x"));
        assert!(!on("doop.design", "https://doop.design.evil.example/c/x"));
        assert!(!on("doop.design", "https://doop.design:8443/c/x"), "another port is another server");
        assert!(on("doop.design:8443", "https://doop.design:8443/c/x"));
        // Doop's launch flow: <team>-doop.example.com.
        let team = "*-doop.example.com";
        assert!(on(team, "https://acme-doop.example.com/c/x"));
        assert!(on(team, "https://big-co-doop.example.com/c/x"));
        assert!(!on(team, "https://-doop.example.com/c/x"));
        assert!(!on(team, "https://doop.example.com/c/x"), "the `*` stands for at least one character");
        assert!(!on(team, "https://a.b-doop.example.com/c/x"), "`*` stays inside one label");
        assert!(!on(team, "https://acme-doop.example.com.evil.example/c/x"));
        assert!(on("*.doop.example.com", "https://team.doop.example.com/c/x"));
        assert!(!on("*.doop.example.com", "https://doop.example.com/c/x"));
        assert!(on("http://127.0.0.1:8123", "http://127.0.0.1:8123/c/x"));
        assert!(!on("http://127.0.0.1:8123", "http://127.0.0.1:8124/c/x"));
    }

    #[test]
    fn bad_patterns_are_refused() {
        for ok in ["doop.design", "*-doop.example.com", "*.doop.example.com", "http://192.168.1.4:3000", "localhost:3000", "https://doop.example.com/"] {
            assert_eq!(pattern_problem(ok), None, "{ok}");
        }
        for bad in ["*", "*.com", "*.ca", "doop.*.com", "a*b*.example.com", "Doop Server", "https://doop.example.com/c/x", "doop.example.com:http", "doop_example.com", "com"] {
            assert!(pattern_problem(bad).is_some(), "{bad}");
        }
    }
}
