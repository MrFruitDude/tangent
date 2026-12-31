//! Files through the Linear-compatible API (API-22, API-23).
//!
//! - `fileUpload` returns a presigned `PUT` URL and the asset URL the file will have. The client
//!   PUTs the bytes there with the returned headers; no token is needed for the PUT, the
//!   signature is the permission, and it expires.
//! - Markdown written through the API has its images rehosted: `data:` images are stored before
//!   the write, and images linked from other hosts are fetched after it and the text rewritten.
//! - Files need a token to fetch (`GET /api/files/<id>`), and only people who can see something
//!   that uses the file get it. A request that sends `public-file-urls-expire-in: <seconds>`
//!   gets Markdown and attachment URLs signed for that long instead, which work without a token.
//!
//! Signatures are HMAC-SHA256 under one secret per server, kept in `compat_meta`.

use super::model::Out;
use super::mutation::{CLIENT_ID, current_seq, need_write};
use super::{Env, invalid, unsupported};
use crate::api::{ApiError, AppState};
use crate::store::{Mutation, Store};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use hmac::{Hmac, Mac};
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::Arc;

/// How long a presigned upload URL stays valid.
const UPLOAD_TTL_MS: i64 = 10 * 60 * 1000;
/// The longest a signed download link may live.
const MAX_LINK_TTL_SECS: i64 = 7 * 24 * 3600;

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS file_uploads (
  id TEXT PRIMARY KEY,
  uploader_id TEXT NOT NULL,
  content_type TEXT NOT NULL,
  filename TEXT NOT NULL,
  size INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
);
"#;

fn secret(store: &Store) -> Vec<u8> {
    store
        .with_conn(|c| -> rusqlite::Result<String> {
            if let Some(s) = super::db::meta_get(c, "file_signing_secret")? {
                return Ok(s);
            }
            let s = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
            c.execute("INSERT OR IGNORE INTO compat_meta (key, value) VALUES ('file_signing_secret', ?1)", [&s])?;
            Ok(super::db::meta_get(c, "file_signing_secret")?.unwrap_or(s))
        })
        .unwrap_or_default()
        .into_bytes()
}

fn sign(store: &Store, method: &str, id: &str, expires: i64) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(&secret(store)).expect("HMAC accepts any key length");
    mac.update(format!("{method}\n{id}\n{expires}").as_bytes());
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

fn verify(store: &Store, method: &str, id: &str, q: &HashMap<String, String>) -> bool {
    let (Some(expires), Some(sig)) = (q.get("expires").and_then(|e| e.parse::<i64>().ok()), q.get("signature")) else { return false };
    if expires < store.now_ms() {
        return false;
    }
    let want = sign(store, method, id, expires);
    // Constant-time compare.
    want.len() == sig.len() && want.bytes().zip(sig.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// A download link for file `id` that works without a token until `ttl_secs` from now.
pub fn signed_url(store: &Store, public_url: &str, id: &str, ttl_secs: i64) -> String {
    let expires = store.now_ms() + ttl_secs.clamp(1, MAX_LINK_TTL_SECS) * 1000;
    format!("{public_url}{}?expires={expires}&signature={}", crate::files::url(id), sign(store, "GET", id, expires))
}

/// The `public-file-urls-expire-in` request header, in seconds.
pub fn link_ttl(headers: &HeaderMap) -> Option<i64> {
    headers.get("public-file-urls-expire-in").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<i64>().ok()).filter(|s| *s > 0)
}

/// File ids referenced as `/api/files/<id>` (relative or under the public URL) in `text`.
fn file_refs(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = vec![];
    let needle = "/api/files/";
    let mut from = 0;
    while let Some(i) = text[from..].find(needle) {
        let start = from + i;
        let id_start = start + needle.len();
        let id: String = text[id_start..].chars().take_while(|c| c.is_ascii_hexdigit() || *c == '-').collect();
        let mut end = id_start + id.len();
        // A link that was signed already keeps one signature.
        if text[end..].starts_with("?expires=") {
            end += text[end..].find(|c: char| c == ')' || c.is_whitespace() || c == '"').unwrap_or(text.len() - end);
        }
        if id.len() == 36 {
            out.push((start, end, id));
        }
        from = end.max(start + 1);
    }
    out
}

impl Env {
    /// Markdown (or a URL) as the caller should receive it: file links signed when the request
    /// asked for `public-file-urls-expire-in`, otherwise unchanged.
    pub fn file_links(&self, text: &str) -> String {
        let Some(ttl) = self.file_url_ttl else { return text.to_string() };
        let public = self.config.public_url.as_str();
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for (start, end, id) in file_refs(text) {
            // Swallow a public-URL prefix written before the path.
            let prefix_start = if text[..start].ends_with(public) { start - public.len() } else { start };
            out.push_str(&text[last..prefix_start]);
            out.push_str(&signed_url(&self.store, public, &id, ttl));
            last = end;
        }
        out.push_str(&text[last..]);
        out
    }
}

/// Who may fetch file `id`: its uploader, and anyone who can see an issue, comment, project, page,
/// milestone or link that uses it (as an attachment or in its Markdown or URL). A file nothing uses yet is its
/// uploader's alone.
pub fn may_fetch(store: &Store, user: &str, id: &str) -> bool {
    may_fetch_besides(store, user, id, None)
}

/// `may_fetch`, not counting one row (`entity`, `row id`) that uses the file: whether `user`
/// could fetch it before that row linked it. Linking a file id in a comment would otherwise be
/// enough to make it fetchable through that very comment.
pub fn may_fetch_besides(store: &Store, user: &str, id: &str, skip: Option<(&str, &str)>) -> bool {
    store.access_for(user).is_ok_and(|access| may_fetch_with(store, &access, id, skip))
}

/// `may_fetch_besides` with this access. One limited to some teams (a key or connection) gets
/// only files used in what it sees, not all that its person uploaded.
fn may_fetch_with(store: &Store, access: &crate::access::Access, id: &str, skip: Option<(&str, &str)>) -> bool {
    store
        .with_conn(|c| -> rusqlite::Result<bool> {
            let uploader: Option<Option<String>> = c.query_row("SELECT uploader_id FROM files WHERE id = ?1", [id], |r| r.get(0)).optional()?;
            let Some(uploader) = uploader else { return Ok(false) };
            if c.prepare("SELECT 1 FROM agent_work_media WHERE file_id=?")?.exists([id])? { return Ok(false); }
            // Seeing every team is not enough for a file nothing uses yet: that is still a draft.
            let own = !access.is_limited() && uploader.is_some() && uploader == access.user;
            if own || access.admin {
                return Ok(true);
            }
            // Only server-produced coding links grant access through the session's
            // current issue. An arbitrary agent cannot turn a URL into a file grant.
            if uploader.is_none() {
                let mut query = c.prepare(
                    "SELECT s.id,i.team_id FROM agent_sessions s JOIN issues i ON i.id=s.issue_id
                     WHERE s.source='coding' AND s.app_user_id=? AND s.dismissed_at IS NULL
                     AND EXISTS(SELECT 1 FROM json_each(s.external_links) l WHERE json_extract(l.value,'$.url')=?)")?;
                for row in query.query_map(params![crate::ai::CODER,crate::files::url(id)], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))? {
                    let (session,team) = row?;
                    if skip != Some(("agent_sessions",session.as_str())) && access.sees_team(&team) {
                        return Ok(true);
                    }
                }
            }
            let like = format!("%/api/files/{id}%");
            let uses: [(&crate::schema::Entity, &str); 12] = [
                // Customer logos and request quotes (customers.rs): never for guests (access.rs).
                (&crate::customers::CUSTOMERS, "WHERE ?1 = ?1 AND logo_url LIKE ?2"),
                (&crate::customers::CUSTOMER_REQUESTS, "WHERE ?1 = ?1 AND body LIKE ?2"),
                // Profile pictures (account.rs) are everyone's to see.
                (&crate::schema::USERS, "WHERE ?1 = ?1 AND avatar_url LIKE ?2"),
                (&crate::schema::CUSTOM_EMOJI, "WHERE file_id = ?1 AND ?2 = ?2"),
                (&crate::schema::PROJECT_UPDATES, "WHERE ?1 = ?1 AND body LIKE ?2"),
                (&crate::schema::ATTACHMENTS, "WHERE file_id = ?1 OR url LIKE ?2"),
                (&crate::schema::ISSUES, "WHERE ?1 = ?1 AND description LIKE ?2"),
                (&crate::schema::COMMENTS, "WHERE ?1 = ?1 AND body LIKE ?2"),
                (&crate::schema::PROJECTS, "WHERE ?1 = ?1 AND description LIKE ?2"),
                (&crate::schema::MILESTONES, "WHERE ?1 = ?1 AND description LIKE ?2"),
                (&crate::schema::PROJECT_LINKS, "WHERE ?1 = ?1 AND url LIKE ?2"),
                (&crate::documents::DOCUMENTS, "WHERE ?1 = ?1 AND body LIKE ?2"),
            ];
            for (entity, clause) in uses {
                for row in super::db::rows(c, entity, clause, params![id, like])? {
                    if skip.is_some_and(|(e, r)| e == entity.name && row["id"].as_str() == Some(r)) {
                        continue;
                    }
                    if access.sees_row(c, entity.name, &row)? {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        })
        .unwrap_or(false)
}

// ---- fileUpload -------------------------------------------------------------------------

/// `fileUpload(contentType, filename, size)`: reserve a file id and hand back where to PUT it.
pub fn file_upload(env: &Env, args: &Map<String, Json>) -> async_graphql::Result<Out> {
    // Linear's `issues:create` covers "new issues and their attachments": the screenshots a
    // bug-capture tool uploads for the issue it files.
    need_write(env, Some("issues:create"))?;
    if env.store.files_dir().is_none() {
        return Err(unsupported("file storage is not configured on this server"));
    }
    if args.get("makePublic").and_then(Json::as_bool) == Some(true) {
        return Err(unsupported("Tangent files are never public; ask for signed links with `public-file-urls-expire-in`"));
    }
    let content_type = args.get("contentType").and_then(Json::as_str).map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
    if content_type.is_empty() || !content_type.contains('/') || content_type.len() > 255 {
        return Err(invalid("`contentType` must be a media type such as image/png"));
    }
    let filename = args.get("filename").and_then(Json::as_str).unwrap_or("file").to_string();
    let size = args.get("size").and_then(Json::as_i64).unwrap_or(0);
    if size <= 0 || size as usize > env.store.max_upload() {
        return Err(invalid(format!("`size` must be between 1 and {} bytes", env.store.max_upload())));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let expires = env.store.now_ms() + UPLOAD_TTL_MS;
    env.db(|c| {
        c.execute(
            "INSERT INTO file_uploads (id, uploader_id, content_type, filename, size, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, env.caller.user_id, content_type, filename, size, expires],
        )
    })?;
    let public = &env.config.public_url;
    let upload_url = format!("{public}{}?expires={expires}&signature={}", crate::files::url(&id), sign(&env.store, "PUT", &id, expires));
    let file = json!({
        "uploadUrl": upload_url,
        "assetUrl": format!("{public}{}", crate::files::url(&id)),
        "contentType": content_type,
        "filename": filename,
        "size": size,
        "metaData": args.get("metaData").cloned().filter(Json::is_object),
        "headers": [{ "key": "Content-Type", "value": content_type }, { "key": "Cache-Control", "value": "private, max-age=31536000" }],
    });
    Ok(Out::One(super::model::Obj::Payload { sync_id: current_seq(env)?, node: Some(Box::new(super::model::Obj::Plain(file))), entity_id: None }))
}

fn err(status: StatusCode, message: &str) -> ApiError {
    ApiError(status, json!({ "message": message }))
}

/// `PUT /api/files/<id>?expires=…&signature=…`: the upload `fileUpload` presigned.
pub async fn put(State(store): State<AppState>, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    if !verify(&store, "PUT", &id, &q) {
        return Err(err(StatusCode::FORBIDDEN, "the upload URL is invalid or has expired; ask `fileUpload` for a new one"));
    }
    let pending: Option<(String, String, String, i64)> = store
        .with_conn(|c| {
            c.query_row("SELECT uploader_id, content_type, filename, size FROM file_uploads WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .optional()
        })
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    let Some((uploader, content_type, filename, size)) = pending else {
        return Err(err(StatusCode::CONFLICT, "this upload URL was already used"));
    };
    let sent = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(|s| s.split(';').next().unwrap_or(s).trim().to_ascii_lowercase());
    if sent.as_deref() != Some(content_type.as_str()) {
        return Err(err(StatusCode::BAD_REQUEST, &format!("send Content-Type: {content_type}, as fileUpload was asked for")));
    }
    if body.len() as i64 != size {
        return Err(err(StatusCode::BAD_REQUEST, &format!("expected {size} bytes, got {}", body.len())));
    }
    let st = store.clone();
    let saved = tokio::task::spawn_blocking(move || crate::files::save_as(&st, Some(&id), &body, &content_type, &filename, Some(&uploader)).map(|v| (v, id)))
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    let (v, id) = saved.map_err(|(s, m)| err(s, &m))?;
    let _ = store.with_conn(|c| c.execute("DELETE FROM file_uploads WHERE id = ?1 OR expires_at < ?2", params![id, store.now_ms()]));
    Ok(axum::response::IntoResponse::into_response((StatusCode::OK, axum::Json(v))))
}

/// Whether a download request may proceed: a valid signature, or a caller who may see the file.
pub fn download_allowed(store: &Store, id: &str, headers: &HeaderMap, q: &HashMap<String, String>) -> Result<(), ApiError> {
    match crate::agent_apps::board::proof_access(store,headers,id) {
        Ok(None) => (),
        Ok(Some(true)) => return Ok(()),
        _ => return Err(err(StatusCode::NOT_FOUND, "no such file")),
    }
    if q.contains_key("signature") {
        return if verify(store, "GET", id, q) { Ok(()) } else { Err(err(StatusCode::FORBIDDEN, "the link is invalid or has expired")) };
    }
    // With what the credential may see: a key limited to some teams gets no file of another team.
    let access = match super::authenticate(store, headers) {
        Some(caller) => caller.access(store).ok(),
        None => q.get("token").and_then(|t| store.authenticate(t)).and_then(|user| store.access_for(&user).ok()),
    };
    let access = access.ok_or_else(|| err(StatusCode::UNAUTHORIZED, "files need a token: send Authorization, or use a signed link"))?;
    if may_fetch_with(store, &access, id, None) { Ok(()) } else { Err(err(StatusCode::NOT_FOUND, "no such file")) }
}

// ---- rehosting --------------------------------------------------------------------------

fn ext_for(mime: &str) -> &str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        _ => "bin",
    }
}

/// Markdown image targets: `(start, end)` byte ranges of the URL inside `![alt](url "title")`.
fn image_targets(text: &str) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let mut from = 0;
    while let Some(i) = text[from..].find("![") {
        let open = from + i;
        let Some(close) = text[open..].find("](").map(|j| open + j) else { break };
        let start = close + 2;
        let Some(end) = text[start..].find(|c: char| c == ')' || c.is_whitespace()).map(|j| start + j) else { break };
        out.push((start, end));
        from = end;
    }
    out
}

/// Store `data:` images in `text` as files and point the Markdown at them.
pub fn rehost_inline(env: &Env, text: &str) -> async_graphql::Result<String> {
    use base64::Engine;
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in image_targets(text) {
        let url = &text[start..end];
        let Some(rest) = url.strip_prefix("data:") else { continue };
        let Some((mime, data)) = rest.split_once(";base64,") else { continue };
        if !mime.starts_with("image/") {
            continue;
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).map_err(|_| invalid("an embedded image is not valid base64"))?;
        let saved = crate::files::save(&env.store, &bytes, mime, &format!("image.{}", ext_for(mime)), Some(&env.caller.user_id)).map_err(|(_, m)| invalid(m))?;
        out.push_str(&text[last..start]);
        out.push_str(saved["url"].as_str().unwrap_or_default());
        last = end;
    }
    out.push_str(&text[last..]);
    Ok(out)
}

/// Rehost the images in Markdown column `column` of a write: `data:` images now, in `data`.
/// Returns the text whose external images `rehost_external_later` fetches after the write.
pub fn rehost_markdown(env: &Env, data: &mut Map<String, Json>, column: &str) -> async_graphql::Result<String> {
    let Some(text) = data.get(column).and_then(Json::as_str).map(str::to_string) else { return Ok(String::new()) };
    if !text.contains("![") {
        return Ok(String::new());
    }
    let text = if text.contains("](data:") { rehost_inline(env, &text)? } else { text };
    data.insert(column.into(), Json::String(text.clone()));
    Ok(text)
}

/// External images (`http(s)` URLs on other hosts) in `text`.
fn external_images(env: &Env, text: &str) -> Vec<String> {
    let mut urls: Vec<String> = image_targets(text)
        .into_iter()
        .map(|(s, e)| text[s..e].to_string())
        .filter(|u| (u.starts_with("https://") || u.starts_with("http://")) && !u.starts_with(&env.config.public_url))
        .collect();
    urls.dedup();
    urls
}

/// Fetch one image: http(s) only, no redirects, a timeout, the upload size cap, image types
/// only, and (unless the server allows it) only public addresses, pinned so DNS cannot change
/// between the check and the fetch.
async fn fetch_image(url: &str, max: usize, allow_private: bool) -> Option<(Vec<u8>, String)> {
    let parsed = reqwest::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_string();
    let port = parsed.port_or_known_default()?;
    let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), port)).await.ok()?.collect();
    let addr = *addrs.first()?;
    if !allow_private && addrs.iter().any(|a| !crate::outbound::public_ip(a.ip())) {
        return None;
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .resolve(&host, addr)
        .build()
        .ok()?;
    let mut res = client.get(parsed).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    let mime = res.headers().get(header::CONTENT_TYPE)?.to_str().ok()?.split(';').next()?.trim().to_ascii_lowercase();
    if !mime.starts_with("image/") || mime == "image/svg+xml" {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.ok()? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > max {
            return None;
        }
    }
    (!bytes.is_empty()).then_some((bytes, mime))
}

/// After a write, fetch the external images in `text` and point `entity.column` of row `id` at
/// the stored copies. Images that cannot be fetched keep their original URL.
pub fn rehost_external_later(env: &Env, entity: &'static str, column: &'static str, id: &str, text: &str) {
    let urls = external_images(env, text);
    if urls.is_empty() {
        return;
    }
    let (store, user, id, allow) = (env.store.clone(), env.caller.user_id.clone(), id.to_string(), env.config.rehost_private_hosts);
    tokio::spawn(rehost(store, user, entity, column, id, urls, allow));
}

async fn rehost(store: Arc<Store>, user: String, entity: &'static str, column: &'static str, id: String, urls: Vec<String>, allow_private: bool) {
    let mut replaced = vec![];
    for url in urls {
        let Some((bytes, mime)) = fetch_image(&url, store.max_upload(), allow_private).await else { continue };
        let name = url.rsplit('/').next().filter(|n| !n.is_empty() && n.len() < 100).map(str::to_string).unwrap_or_else(|| format!("image.{}", ext_for(&mime)));
        let st = store.clone();
        let u = user.clone();
        let saved = tokio::task::spawn_blocking(move || crate::files::save(&st, &bytes, &mime, &name, Some(&u))).await;
        if let Ok(Ok(v)) = saved {
            replaced.push((url, v["url"].as_str().unwrap_or_default().to_string()));
        }
    }
    if replaced.is_empty() {
        return;
    }
    let Some(e) = crate::schema::entity(entity) else { return };
    // Read the text and write it back in one transaction, so an edit made while the images were
    // downloading is kept: only the image URLs still present are swapped.
    let written = store.mutate_computed(&user, Some(CLIENT_ID), |c| {
        let Some(original) = crate::store::read_row(c, e, &id)?.and_then(|r| r.get(column).and_then(Json::as_str).map(str::to_string)) else { return Ok(vec![]) };
        let text = swap_urls(&original, &replaced);
        if text == original {
            return Ok(vec![]);
        }
        let mut data = Map::new();
        data.insert(column.into(), Json::String(text));
        Ok(vec![Mutation { mutation_id: None, entity: entity.into(), id: id.clone(), kind: "update".into(), data }])
    });
    if let Err(e) = written {
        tracing::warn!("image rehosting could not update {entity}: {}", e.message);
    }
}

/// Point Markdown image links at their stored copies.
fn swap_urls(text: &str, replaced: &[(String, String)]) -> String {
    let mut text = text.to_string();
    for (from, to) in replaced {
        text = text.replace(&format!("]({from}"), &format!("]({to}"));
    }
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_image_targets_and_file_refs() {
        let t = "a ![x](https://e.com/a.png) b ![](data:image/png;base64,AAAA \"t\") [link](https://e.com/b.png)";
        let targets: Vec<&str> = super::image_targets(t).into_iter().map(|(s, e)| &t[s..e]).collect();
        assert_eq!(targets, vec!["https://e.com/a.png", "data:image/png;base64,AAAA"]);
        let id = "0b9c5d2e-1a2b-4c3d-8e9f-0a1b2c3d4e5f";
        let t = format!("![](/api/files/{id}) and http://h/api/files/{id}?expires=1&signature=ab)");
        assert_eq!(super::file_refs(&t).len(), 2);
        assert!(crate::outbound::public_ip("93.184.216.34".parse().unwrap()));
        assert!(!crate::outbound::public_ip("127.0.0.1".parse().unwrap()));
        assert!(!crate::outbound::public_ip("10.1.2.3".parse().unwrap()));
        assert!(!crate::outbound::public_ip("169.254.169.254".parse().unwrap()));
        assert!(!crate::outbound::public_ip("::1".parse().unwrap()));
    }

    /// IPv4 addresses wrapped in IPv6 (mapped, NAT64) and the rest of 0.0.0.0/8 are private too:
    /// a hostname whose AAAA record is `::ffff:127.0.0.1` must not reach loopback.
    #[test]
    fn wrapped_and_reserved_addresses_are_not_public() {
        for ip in [
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.1",
            "::ffff:0.0.0.0",
            "64:ff9b::7f00:1",
            "64:ff9b::a9fe:a9fe",
            "64:ff9b:1::1",
            "0.1.2.3",
            "224.0.0.1",
            "240.0.0.1",
            "ff02::1",
            "::",
            "fd00::1",
            "fe80::1",
            "2001:db8::1",
        ] {
            assert!(!crate::outbound::public_ip(ip.parse().unwrap()), "{ip} must count as private");
        }
        for ip in ["93.184.216.34", "::ffff:93.184.216.34", "2606:4700:4700::1111", "1.1.1.1"] {
            assert!(crate::outbound::public_ip(ip.parse().unwrap()), "{ip} is public");
        }
    }
}
