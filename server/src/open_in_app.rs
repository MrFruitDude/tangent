//! "Open in desktop app" (PREF-10): a browser preference, kept in a cookie, that decides whether
//! the server's page addresses (`/issue/<KEY>`, `/project/<id>`, …, links.rs) send the browser
//! straight on to the Tangent app or first show a page offering the hand-off. On is the default:
//! Tangent has no web client, so the app is where pages open. `GET /open-in-app` shows the
//! choice; `?on=0|1[&next=/path]` sets it for a year and returns to `next` on this server.
//!
//! The update feed (MOB-06): when `TANGENT_UPDATES_DIR` is set, `GET /updates/<file>` serves the
//! Mac app's appcast (`.xml`) and its signed archives (`.zip`, `.dmg`, `.delta`) from that
//! folder, so a self-hosted server can also host its own app updates.

use axum::extract::{Path, Query};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::collections::HashMap;

pub const COOKIE: &str = "tangent_open_in_app";

/// Whether this browser hands page addresses straight to the app (default on).
pub fn enabled(headers: &HeaderMap) -> bool {
    let value = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(&format!("{COOKIE}=")).map(str::to_string));
    value.as_deref() != Some("0")
}

/// Percent-encodes everything but unreserved characters, for a query value.
pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// A small self-contained page in the server's plain style.
pub fn page(title: &str, body: &str) -> String {
    let t = title.replace('&', "&amp;").replace('<', "&lt;");
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
         <title>{t}</title><style>body{{font:15px -apple-system,system-ui,sans-serif;max-width:440px;margin:80px auto;padding:0 16px;color:#1b1b1f}}\
         h1{{font-size:19px;font-weight:600}}a.button{{display:inline-block;background:#6e79d6;color:#fff;padding:8px 14px;border-radius:6px;text-decoration:none}}\
         .note{{color:#6b6f76;font-size:13px}}@media(prefers-color-scheme:dark){{body{{background:#101012;color:#e6e6ea}}}}</style></head>\
         <body><h1>{t}</h1>{body}</body></html>"
    )
}

/// `GET /open-in-app[?on=0|1&next=/path]`.
pub async fn preference(headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Some(on) = q.get("on").map(|v| v == "1") {
        let next = q.get("next").filter(|n| safe_next(n)).cloned().unwrap_or_else(|| "/open-in-app".into());
        let cookie = format!("{COOKIE}={}; Path=/; Max-Age=31536000; SameSite=Lax", if on { 1 } else { 0 });
        let mut res = (StatusCode::SEE_OTHER, [(header::CACHE_CONTROL, "no-store")]).into_response();
        if let (Ok(loc), Ok(c)) = (HeaderValue::from_str(&next), HeaderValue::from_str(&cookie)) {
            res.headers_mut().insert(header::LOCATION, loc);
            res.headers_mut().insert(header::SET_COOKIE, c);
        }
        return res;
    }
    let body = if enabled(&headers) {
        "<p>Links open in the Tangent app. Issue, project and page addresses on this server go straight to the app.</p>\
         <p><a href=\"/open-in-app?on=0\">Show a page first instead</a></p>"
    } else {
        "<p>Links show this page first, with a button that opens them in the Tangent app.</p>\
         <p><a class=\"button\" href=\"/open-in-app?on=1\">Open links in the app</a></p>"
    };
    let html = page("Open in desktop app", &format!("{body}<p class=\"note\">This choice is kept in this browser only.</p>"));
    (StatusCode::OK, [(header::CACHE_CONTROL, "no-store"), (header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response()
}

/// `next` stays on this server: one leading slash, no scheme-relative `//`, no control bytes.
fn safe_next(n: &str) -> bool {
    n.starts_with('/') && !n.starts_with("//") && !n.starts_with("/\\") && n.bytes().all(|b| b > 0x20 && b != 0x7f)
}

/// `GET /updates/<file>`: the update feed and archives from `TANGENT_UPDATES_DIR` (MOB-06).
pub async fn update_file(Path(name): Path<String>) -> Response {
    let not_found = || StatusCode::NOT_FOUND.into_response();
    let Some(dir) = std::env::var_os("TANGENT_UPDATES_DIR").filter(|d| !d.is_empty()) else { return not_found() };
    let ok_name = !name.starts_with('.') && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    let kind = match name.rsplit_once('.').map(|(_, e)| e) {
        Some("xml") => "application/xml",
        Some("zip") => "application/zip",
        Some("dmg") => "application/x-apple-diskimage",
        Some("delta") => "application/octet-stream",
        _ => return not_found(),
    };
    if !ok_name {
        return not_found();
    }
    match tokio::fs::read(std::path::Path::new(&dir).join(&name)).await {
        Ok(bytes) => (StatusCode::OK, [(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-cache")], bytes).into_response(),
        Err(_) => not_found(),
    }
}

/// The desktop shell's routes, merged into the main router with one line (api.rs).
pub fn routes<S: Clone + Send + Sync + 'static>() -> axum::Router<S> {
    let mut r = axum::Router::new()
        .route("/open-in-app", axum::routing::get(preference))
        .route("/updates/{file}", axum::routing::get(update_file))
        .route("/project/{id}/issues", axum::routing::get(crate::links::project_issues));
    for kind in crate::links::PAGE_KINDS {
        r = r.route(&format!("/{kind}/{{id}}"), crate::links::page(kind));
    }
    r
}
