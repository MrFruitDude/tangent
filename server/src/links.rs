//! Web addresses that open the Tangent app (ISS-07). The app owns `tangent://` links
//! (docs/links.md); these routes let a browser, a chat message or a README carry the same link
//! as an ordinary https address on the server:
//!
//! - `GET /new?<keys>` → `tangent://new?<keys>`: the new-issue composer.
//! - `GET /team/<KEY>/new?<keys>` → `tangent://new?team=<KEY>&<keys>`: the composer in a team
//!   (the path's team wins over a `team` key in the query).
//!
//! - `GET /view/<id>?<keys>` → `tangent://view/<id>?<keys>`: a saved view (VIEW-11). The link
//!   carries only the id; the app opens it only if the view is shared with the person.
//! - `GET /team/<KEY>/<page>?filter=…` → `tangent://team/<KEY>/<page>?filter=…`: a team's issue
//!   list (`all`, `active`, `backlog`, `triage`) with the filters in the address (VIEW-12).
//! - `GET /issues?ids=TNG-1,TNG-4` → `tangent://issues?ids=…`: a one-off list of those issues
//!   (VIEW-13); `GET /issues?filter=…` the same for a workspace-wide filtered list.
//!
//! The keys (title, description, status, priority, assignee, estimate, cycle, labels, project,
//! milestone, links, template) are passed through untouched; the app resolves them against its
//! replica, so a link never reveals anything by itself and needs no sign-in here. Issue, view and
//! comment addresses are reserved for later; `/issue/<KEY>` opens an issue.
//!
//! Whether a browser is sent on to the app or shown a hand-off page first is its own choice
//! (PREF-10, `open_in_app.rs`).

use axum::extract::{Path, RawQuery};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// Query keys a new-issue link understands (docs/links.md).
pub const NEW_ISSUE_KEYS: &[&str] = &["team", "title", "description", "status", "priority", "assignee", "estimate", "cycle", "labels", "project", "milestone", "links", "template"];

pub async fn new_issue(headers: HeaderMap, RawQuery(query): RawQuery) -> Response {
    redirect(&headers, &app_link(None, query.as_deref()))
}

pub async fn team_new_issue(headers: HeaderMap, Path(key): Path<String>, RawQuery(query): RawQuery) -> Response {
    redirect(&headers, &app_link(Some(&key), query.as_deref()))
}

/// `GET /issue/<IDENTIFIER>` → `tangent://issue/<IDENTIFIER>`: an issue, by its key. Linkback
/// comments and GitHub autolinks point here (github_app.rs); the app checks access.
pub async fn issue(headers: HeaderMap, Path(id): Path<String>) -> Response {
    redirect_to(&headers, &format!("tangent://issue/{}", segment(&id)), "Open this issue in Tangent")
}

/// `GET /issue/<KEY>/<slug>`, `/<workspace>/issue/<KEY>` and `/<workspace>/issue/<KEY>/<slug>`:
/// the same issue. The workspace and the title slug are ignored,
/// so a link copied in that shape (or built by a parser that expects it) still opens.
pub async fn issue_slug(headers: HeaderMap, Path((id, _slug)): Path<(String, String)>) -> Response {
    issue(headers, Path(id)).await
}

pub async fn workspace_issue(headers: HeaderMap, Path((_workspace, id)): Path<(String, String)>) -> Response {
    issue(headers, Path(id)).await
}

pub async fn workspace_issue_slug(headers: HeaderMap, Path((_workspace, id, _slug)): Path<(String, String, String)>) -> Response {
    issue(headers, Path(id)).await
}

pub async fn view(headers: HeaderMap, Path(id): Path<String>, RawQuery(query): RawQuery) -> Response {
    redirect_to(&headers, &with_query(&format!("tangent://view/{}", segment(&id)), query.as_deref()), "Open this view in Tangent")
}

pub async fn team_list(headers: HeaderMap, Path((key, page)): Path<(String, String)>, RawQuery(query): RawQuery) -> Response {
    redirect_to(&headers, &with_query(&format!("tangent://team/{}/{}", segment(&key), segment(&page)), query.as_deref()), "Open this list in Tangent")
}

pub async fn issue_list(headers: HeaderMap, RawQuery(query): RawQuery) -> Response {
    redirect_to(&headers, &with_query("tangent://issues", query.as_deref()), "Open these issues in Tangent")
}

/// `GET /<kind>/<id>` for the other pages the app opens by id (MOB-03, PREF-10): a project
/// (`/project/<id>[/issues]`), a page, a project update, a milestone, a cycle, a
/// label, an initiative and My issues' tabs. Each becomes `tangent://<kind>/<id>`.
pub fn page<S: Clone + Send + Sync + 'static>(kind: &'static str) -> axum::routing::MethodRouter<S> {
    axum::routing::get(move |headers: HeaderMap, Path(id): Path<String>, RawQuery(query): RawQuery| async move {
        redirect_to(&headers, &with_query(&format!("tangent://{kind}/{}", segment(&id)), query.as_deref()), "Open this page in Tangent")
    })
}

/// `GET /project/<id>/issues?filter=…`: a project's Issues tab with those filters.
pub async fn project_issues(headers: HeaderMap, Path(id): Path<String>, RawQuery(query): RawQuery) -> Response {
    redirect_to(&headers, &with_query(&format!("tangent://project/{}/issues", segment(&id)), query.as_deref()), "Open this project in Tangent")
}

/// The page kinds `page` serves, each its own route (axum has no route alternation).
pub const PAGE_KINDS: &[&str] = &["project", "document", "project-update", "initiative-update", "milestone", "cycle", "label", "initiative", "my-issues"];

/// One path segment, with anything outside letters, digits, `-` and `_` encoded.
fn segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `base` with the request's query pieces, each kept as sent (but cleaned).
pub fn with_query(base: &str, query: Option<&str>) -> String {
    let parts: Vec<String> = query.unwrap_or_default().split('&').filter(|p| !p.is_empty()).map(clean).collect();
    if parts.is_empty() { base.to_string() } else { format!("{base}?{}", parts.join("&")) }
}

/// Keep a query piece as it was sent (already percent-encoded), encoding anything that could
/// break out of the URL, the header or the HTML around it.
fn clean(piece: &str) -> String {
    let mut out = String::with_capacity(piece.len());
    for b in piece.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~%=+,:/@!$*;".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The `tangent://new` link for a request: the path's team first, then the query's pairs.
pub fn app_link(team: Option<&str>, query: Option<&str>) -> String {
    let mut parts: Vec<String> = vec![];
    if let Some(t) = team {
        parts.push(format!("team={}", clean(t).replace(['=', '+'], "")));
    }
    for pair in query.unwrap_or_default().split('&').filter(|p| !p.is_empty()) {
        if team.is_some() && pair.split('=').next() == Some("team") {
            continue;
        }
        parts.push(clean(pair));
    }
    if parts.is_empty() { "tangent://new".into() } else { format!("tangent://new?{}", parts.join("&")) }
}

fn redirect(headers: &HeaderMap, to: &str) -> Response {
    redirect_to(headers, to, "Open this new issue in Tangent")
}

/// Hands the address to the app (PREF-10): straight away when this browser's "Open in desktop
/// app" preference is on, which is the default (Tangent has no web client); otherwise a page
/// that offers the hand-off as a button and a way to turn the preference on.
pub fn redirect_to(headers: &HeaderMap, to: &str, label: &str) -> Response {
    let link = html_attr(to);
    if !crate::open_in_app::enabled(headers) {
        let here = to.strip_prefix("tangent://").map(|p| format!("/{p}")).unwrap_or_default();
        let on = format!("/open-in-app?on=1&next={}", crate::open_in_app::encode(&here));
        let html = crate::open_in_app::page(
            label,
            &format!(
                "<p>This browser shows this page before opening links in the app.</p>\
                 <p><a class=\"button\" href=\"{link}\">Open in Tangent</a></p>\
                 <p class=\"note\"><a href=\"{}\">Always open links in the app</a></p>",
                html_attr(&on)
            ),
        );
        return (StatusCode::OK, [(header::CACHE_CONTROL, "no-store"), (header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response();
    }
    let html = format!("<!doctype html><meta charset=\"utf-8\"><title>Open in Tangent</title><p><a href=\"{link}\">{label}</a></p>");
    (
        StatusCode::FOUND,
        [(header::LOCATION, to.to_string()), (header::CACHE_CONTROL, "no-store".into()), (header::CONTENT_TYPE, "text/html; charset=utf-8".into())],
        html,
    )
        .into_response()
}

fn html_attr(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
}
