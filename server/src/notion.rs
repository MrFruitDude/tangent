//! Notion link previews (INT-79): paste a Tangent address (an issue, project, initiative, saved
//! view or page) into Notion and it shows as a live preview or a mention.
//!
//! How Notion's Link Preview connections work (developers.notion.com, "Link previews" and the
//! "Unfurl attribute object" reference): the source service registers its domain with Notion.
//! The first time a person pastes a matching link, Notion runs an OAuth 2.0 sign-in against the
//! service (per person). Notion then asks the service for the preview with that person's token
//! and renders the answer, an array of unfurl attributes. When the preview is removed, Notion
//! says so, so the service can stop watching it.
//!
//! Tangent's side:
//!
//! - OAuth: Notion is an ordinary Tangent OAuth app (`/oauth/authorize`, `/oauth/token`,
//!   `compat/oauth.rs`), registered once by an admin with Notion's callback as redirect URI.
//!   Each person who pastes a link approves it for themselves (`read` is enough).
//! - `POST /api/notion/unfurl` with `Authorization: Bearer <token>` and `{"uri": "<address>"}`:
//!   the preview as that person may see it (`link_preview.rs`, the same card Slack unfurls and
//!   the apps use; a team-limited grant sees only its teams). The answer is
//!   `{"uri", "operations": [{"path": ["attributes"], "set": [<attributes>]}]}`; the attributes
//!   always include `title` and `dev` (Notion requires both), the identifier and status colour a
//!   mention shows, the status, a body line, the owner and the last change. A link Tangent does
//!   not know, or one the person may not see, is a 404 (Notion keeps it a plain link); a missing
//!   or revoked token is a 401 with a `WWW-Authenticate` challenge (Notion signs in again).
//! - `POST /api/notion/unfurl/delete` with the same token and `{"uri"}`: the preview was removed.
//! - Only OAuth app tokens are accepted: a personal API key or native token gets 403, since the
//!   preview contract belongs to an app.
//! - Every preview served is remembered per app and person (`link_unfurls`) until it is removed,
//!   keyed by the canonical address of what it shows (`link_preview::canonical`: kind and id, no
//!   slug, query or fragment), so spellings of one link share a row and any of them removes it.
//!   Settings › Integrations says how many live previews Notion holds (`integrations.rs` health
//!   `previews`), counting only the apps whose sign-in returns to Notion (`NOTION_HOSTS`). Each request reads the database afresh, so a refreshed preview is
//!   always current.
//!
//! Not here: pushing changes to Notion as they happen. Notion's public docs no longer describe
//! that call (custom Link Preview connections are closed to new developers), so a preview is as
//! fresh as Notion's last request for it.

use crate::compat::{CompatState, authenticate};
use crate::link_preview::{Preview, Reader};
use axum::Json as AxumJson;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use rusqlite::params;
use serde_json::{Value as Json, json};

/// The routes, served with the chat router's state (`chat::router`).
pub fn routes() -> Router<CompatState> {
    Router::new().route("/api/notion/unfurl", post(unfurl)).route("/api/notion/unfurl/delete", post(delete))
}

fn reply(status: StatusCode, body: Json) -> Response {
    (status, AxumJson(body)).into_response()
}

fn unauthorized(st: &CompatState) -> Response {
    let mut res = reply(StatusCode::UNAUTHORIZED, json!({"error": "invalid_token", "message": "Sign in to Tangent again"}));
    let challenge = format!("Bearer realm=\"tangent\", authorization_uri=\"{}/oauth/authorize\"", st.config.public_url.trim_end_matches('/'));
    if let Ok(v) = challenge.parse() {
        res.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    res
}

/// The address Notion sends: `uri` (also `url`), in JSON or a form.
fn uri_of(headers: &HeaderMap, body: &[u8]) -> Option<String> {
    let form = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|t| t.starts_with("application/x-www-form-urlencoded"));
    let v: Json = if form {
        let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(body).ok()?;
        Json::Object(pairs.into_iter().map(|(k, v)| (k, Json::String(v))).collect())
    } else {
        serde_json::from_slice(body).ok()?
    };
    v.get("uri").or_else(|| v.get("url")).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// `#rrggbb` as Notion's colour object.
fn rgb(hex: &str) -> Option<Json> {
    let h = hex.trim().trim_start_matches('#');
    if h.len() != 6 {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some(json!({"r": p(0)?, "g": p(2)?, "b": p(4)?}))
}

fn inline(id: &str, name: &str, kind: &str, value: Json, section: &str) -> Json {
    json!({"id": id, "name": name, "type": "inline", "inline": {kind: {"value": value, "section": section}}})
}

/// The unfurl attributes for a preview. Section use follows the attribute reference: `title`
/// (heading), `identifier` (the left side of a mention and the bottom subheading), `entity`
/// (the small colour mark), `primary` (status), `secondary` (who makes it, and the last change),
/// `body` (the first line of the description) and `avatar` (owner or assignee). Card fields with
/// no documented section (priority, project, target date) are left out rather than risk Notion
/// refusing the whole preview.
pub fn attributes(p: &Preview) -> Vec<Json> {
    let field = |name: &str| p.fields.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    let short_title = match p.kind {
        // The card title is "TNG-12 Login fails"; the identifier has its own place.
        "issue" => p.identifier.as_ref().and_then(|i| p.title.strip_prefix(&format!("{i} "))).unwrap_or(&p.title).to_string(),
        _ => p.title.clone(),
    };
    let mut out = vec![inline("title", "Title", "title", json!(short_title), "title"), inline("dev", "Developer Name", "plain_text", json!("Tangent"), "secondary")];
    if let Some(id) = &p.identifier {
        out.push(inline("itemId", "Identifier", "plain_text", json!(id), "identifier"));
    }
    if let Some(color) = p.color.as_deref().and_then(rgb) {
        out.push(inline("itemIcon", "Color", "color", color, "entity"));
    }
    let status = match p.kind {
        "view" => field("Issues"),
        _ => field("Status"),
    };
    if let Some(s) = status {
        let mut a = inline("state", if p.kind == "view" { "Issues" } else { "Status" }, "enum", json!(s), "primary");
        if let Some(color) = p.color.as_deref().and_then(rgb) {
            a["inline"]["enum"]["color"] = color;
        }
        out.push(a);
    }
    if let Some(body) = &p.summary {
        out.push(inline("description", "Description", "plain_text", json!(body), "body"));
    }
    let person = match p.kind {
        "issue" => field("Assignee"),
        "project" => field("Lead"),
        "initiative" => field("Owner"),
        "view" => field("Owner"),
        _ => field("Created by"),
    };
    if let Some(name) = person {
        out.push(inline("owner", "Owner", "plain_text", json!(name), "avatar"));
    }
    if let Some(at) = &p.updated_at {
        out.push(inline("updated_at", "Updated At", "datetime", json!(at), "secondary"));
    }
    out
}

/// The whole answer for one address.
pub fn unfurl_body(uri: &str, p: &Preview) -> Json {
    json!({"uri": uri, "operations": [{"path": ["attributes"], "set": attributes(p)}]})
}

/// The OAuth app behind the request, or the 403 for any other credential. The preview contract
/// belongs to an app (Notion signs each person in through OAuth), so a personal API key or a
/// native token is refused: previews it filed would be nobody's to remove.
fn app_of(caller: &crate::compat::Caller) -> Result<String, Response> {
    match &caller.credential {
        crate::compat::Credential::OAuth(client) => Ok(client.clone()),
        _ => Err(reply(StatusCode::FORBIDDEN, json!({"error": "insufficient_scope", "message": "Link previews are for OAuth apps; connect the app through Tangent's sign-in"}))),
    }
}

async fn unfurl(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(caller) = authenticate(&st.store, &headers) else { return unauthorized(&st) };
    let app = match app_of(&caller) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(uri) = uri_of(&headers, &body) else { return reply(StatusCode::BAD_REQUEST, json!({"error": "invalid_request", "message": "send the address as `uri`"})) };
    let Ok(access) = caller.access(&st.store) else { return reply(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "server_error"})) };
    let found = st.store.with_conn(|c| crate::link_preview::preview(c, &st.config.public_url, &Reader::Access(&access), &uri));
    let Some(p) = found else { return reply(StatusCode::NOT_FOUND, json!({"error": "not_found", "message": "Tangent has no preview for that address"})) };
    let now = crate::store::now();
    let (user, kind) = (caller.user_id.clone(), p.kind);
    let _ = st.store.with_conn(|c| {
        // One row per thing previewed, however the link was spelled (`link_preview::canonical`).
        let Some(key) = crate::link_preview::canonical(c, &st.config.public_url, &uri) else { return Ok(0) };
        c.execute(
            "INSERT INTO link_unfurls (client_id, user_id, uri, kind, created_at, refreshed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5) \
             ON CONFLICT (client_id, user_id, uri) DO UPDATE SET kind = excluded.kind, refreshed_at = excluded.refreshed_at, deleted_at = NULL",
            params![app, user, key, kind, now],
        )
    });
    reply(StatusCode::OK, unfurl_body(&uri, &p))
}

async fn delete(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(caller) = authenticate(&st.store, &headers) else { return unauthorized(&st) };
    let app = match app_of(&caller) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(uri) = uri_of(&headers, &body) else { return reply(StatusCode::BAD_REQUEST, json!({"error": "invalid_request", "message": "send the address as `uri`"})) };
    let user = caller.user_id.clone();
    let now = crate::store::now();
    let _ = st.store.with_conn(|c| {
        // Removed under the address it was stored by, whatever spelling Notion sends back.
        let key = crate::link_preview::canonical(c, &st.config.public_url, &uri).unwrap_or(uri);
        c.execute("UPDATE link_unfurls SET deleted_at = ?4 WHERE client_id = ?1 AND user_id = ?2 AND uri = ?3 AND deleted_at IS NULL", params![app, user, key, now])
    });
    reply(StatusCode::OK, json!({}))
}

/// Notion's own addresses: an OAuth app whose redirect URI is on one of these (or a subdomain)
/// is Notion's connection. Matched by where the sign-in returns to, not by the app's name, which
/// anyone may choose.
pub const NOTION_HOSTS: &[&str] = &["notion.so", "notion.com", "notion.site"];

/// Whether a registered redirect URI belongs to Notion.
pub fn is_notion_redirect(uri: &str) -> bool {
    crate::store::external_links::host_of(uri).is_some_and(|h| {
        let h = h.to_ascii_lowercase();
        NOTION_HOSTS.iter().any(|n| h == *n || h.ends_with(&format!(".{n}")))
    })
}

/// The client ids of the OAuth apps that are Notion's (`is_notion_redirect`).
fn notion_clients(c: &rusqlite::Connection) -> rusqlite::Result<Vec<String>> {
    let mut st = c.prepare("SELECT client_id, redirect_uris FROM oauth_apps")?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = vec![];
    for row in rows {
        let (id, uris) = row?;
        let uris: Vec<String> = serde_json::from_str(&uris).unwrap_or_else(|_| uris.split_whitespace().map(str::to_string).collect());
        if uris.iter().any(|u| is_notion_redirect(u)) {
            out.push(id);
        }
    }
    Ok(out)
}

/// `(people, live previews)` held by Notion's app (`integrations.rs` health). Other apps may
/// call the same endpoint; their previews are theirs and are not counted for Notion.
pub fn live_counts(c: &rusqlite::Connection) -> (i64, i64) {
    let Ok(clients) = notion_clients(c) else { return (0, 0) };
    if clients.is_empty() {
        return (0, 0);
    }
    let marks = vec!["?"; clients.len()].join(", ");
    c.query_row(
        &format!("SELECT COUNT(DISTINCT user_id), COUNT(*) FROM link_unfurls WHERE deleted_at IS NULL AND client_id IN ({marks})"),
        rusqlite::params_from_iter(clients.iter()),
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap_or((0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_and_required_attributes() {
        assert_eq!(rgb("#6e79d6"), Some(json!({"r": 110, "g": 121, "b": 214})));
        assert_eq!(rgb("nope"), None);
        let p = Preview {
            kind: "issue",
            url: "https://t.example/issue/TNG-1".into(),
            title: "TNG-1 Login fails".into(),
            summary: Some("Steps".into()),
            fields: vec![("Status".into(), "Todo".into()), ("Priority".into(), "High".into()), ("Assignee".into(), "Ada".into())],
            identifier: Some("TNG-1".into()),
            color: Some("#e2e2e2".into()),
            updated_at: Some("2026-12-01T10:00:00.000Z".into()),
        };
        let a = attributes(&p);
        let ids: Vec<&str> = a.iter().map(|x| x["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["title", "dev", "itemId", "itemIcon", "state", "description", "owner", "updated_at"]);
        assert_eq!(a[0]["inline"]["title"]["value"], "Login fails");
        assert_eq!(a[4]["inline"]["enum"]["color"], json!({"r": 226, "g": 226, "b": 226}));
    }
}
