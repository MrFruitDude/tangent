//! Uploaded files: `POST /api/files` and `GET /api/files/<id>`.
//!
//! Blobs are stored content-addressed (`<files dir>/<sha[0..2]>/<sha256>`), so the same bytes
//! uploaded twice take space once. Each upload still gets its own id, name and type in the
//! `files` table. Descriptions and comments embed a file with a Markdown link to `url(id)`.
//!
//! With a database key (`TANGENT_DB_KEY`, `security::encryption::file_key`), every blob written
//! is encrypted at rest: AES-256-GCM with a random nonce, the content's SHA-256 as associated
//! data, behind an 8-byte marker. Its name is then an HMAC of the content hash under a key
//! derived from the same key, so the folder doesn't reveal which known files are stored. Blobs
//! written without a key (before one was set) keep their plain name and are read as they are.

use crate::api::{ApiError, AppState};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use sha2::{Digest, Sha256};

/// The first bytes of an encrypted blob.
const SEALED: &[u8; 8] = b"TNGFILE1";

/// The cipher and naming keys for uploaded files, from the store's file key.
struct FileCipher {
    seal: LessSafeKey,
    name: ring::hmac::Key,
}

impl FileCipher {
    fn new(key: [u8; 32]) -> FileCipher {
        let prk = ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, b"tangent files").extract(&key);
        let sub = |info: &[u8]| {
            let mut out = [0u8; 32];
            prk.expand(&[info], ring::hkdf::HKDF_SHA256).and_then(|okm| okm.fill(&mut out)).expect("32-byte HKDF output");
            out
        };
        FileCipher {
            seal: LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &sub(b"content")).expect("AES-256 key")),
            name: ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &sub(b"name")),
        }
    }

    fn blob_name(&self, sha: &str) -> String {
        ring::hmac::sign(&self.name, sha.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }

    fn seal(&self, sha: &str, plain: &[u8]) -> Vec<u8> {
        let mut nonce = [0u8; NONCE_LEN];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut nonce).expect("system randomness");
        let mut buf = plain.to_vec();
        self.seal.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(sha.as_bytes()), &mut buf).expect("AES-GCM seal");
        let mut out = Vec::with_capacity(SEALED.len() + NONCE_LEN + buf.len());
        out.extend_from_slice(SEALED);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&buf);
        out
    }

    fn open(&self, sha: &str, sealed: &[u8]) -> Option<Vec<u8>> {
        let rest = sealed.strip_prefix(SEALED.as_slice())?;
        if rest.len() < NONCE_LEN {
            return None;
        }
        let (nonce, body) = rest.split_at(NONCE_LEN);
        let mut buf = body.to_vec();
        let plain = self.seal.open_in_place(Nonce::try_assume_unique_for_key(nonce).ok()?, Aad::from(sha.as_bytes()), &mut buf).ok()?;
        Some(plain.to_vec())
    }
}

/// Where a blob with content hash `sha` lives: `<dir>/<ab>/<name>`.
fn blob_path(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    dir.join(&name[..2]).join(name)
}

/// The bytes of the file with content hash `sha`: decrypted when it was stored encrypted.
/// `None` when nothing readable is stored under either name.
pub fn read_blob(store: &crate::Store, sha: &str) -> Option<Vec<u8>> {
    let dir = store.files_dir()?;
    if let Some(cipher) = store.file_key().map(FileCipher::new)
        && let Ok(sealed) = std::fs::read(blob_path(&dir, &cipher.blob_name(sha)))
    {
        return cipher.open(sha, &sealed);
    }
    let raw = std::fs::read(blob_path(&dir, sha)).ok()?;
    // A sealed blob under its plain name would be someone else's bytes: refuse it.
    if raw.starts_with(SEALED) { None } else { Some(raw) }
}

/// The server-relative URL a description or attachment uses for a file.
pub fn url(id: &str) -> String {
    format!("/api/files/{id}")
}

/// The image type the bytes themselves say they are, from their first bytes: PNG, JPEG or GIF
/// (what custom emoji accept, comments.rs), whatever type the upload claimed. `None` otherwise.
pub fn sniff_image(body: &[u8]) -> Option<&'static str> {
    if body.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if body.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if body.starts_with(b"GIF87a") || body.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

/// Types a browser may render inline. Everything else is served as a download, so an
/// uploaded HTML or SVG file can never run script on the server's origin.
const INLINE: &[&str] = &[
    "image/png", "image/jpeg", "image/gif", "image/webp", "image/heic", "image/avif", "video/mp4", "video/quicktime", "video/webm",
    "audio/mpeg", "audio/mp4", "audio/wav", "audio/ogg", "application/pdf", "text/plain",
];

fn err(status: StatusCode, message: impl Into<String>) -> ApiError {
    ApiError(status, json!({ "message": message.into() }))
}

/// Decode `%XX` escapes so filenames can carry any UTF-8 in an ASCII header.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn clean_filename(raw: &str) -> String {
    let name: String = percent_decode(raw).chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\' && *c != '"').collect();
    let name = name.trim().chars().take(255).collect::<String>();
    if name.is_empty() { "file".into() } else { name }
}

pub async fn upload(State(store): State<AppState>, headers: HeaderMap, Query(q): Query<std::collections::HashMap<String, String>>, body: Bytes) -> Result<(StatusCode, Json<Value>), ApiError> {
    let actor = uploader(&store, &headers, &q)?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or(s).trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s.len() <= 255 && s.contains('/'))
        .unwrap_or_else(|| "application/octet-stream".into());
    let filename = headers.get("x-filename").and_then(|v| v.to_str().ok()).unwrap_or("file").to_string();
    // A `multipart/form-data` post (a browser `FormData` or a mobile SDK): the `file` part, or
    // else the first part that carries a filename, with that part's own name and type.
    let (body, content_type, filename) = if content_type == "multipart/form-data" {
        let raw = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
        let fields = crate::mime::parse_form(raw, &body).map_err(|m| err(StatusCode::BAD_REQUEST, m))?;
        let part = fields
            .iter()
            .find(|f| f.name == "file" && f.filename.is_some())
            .or_else(|| fields.iter().find(|f| f.filename.is_some()))
            .ok_or_else(|| err(StatusCode::BAD_REQUEST, "the form has no file part; send it as `file`"))?;
        let ct = part.content_type.clone().unwrap_or_else(|| "application/octet-stream".into());
        (Bytes::from(part.data.clone()), ct, part.filename.clone().unwrap_or(filename))
    } else {
        (body, content_type, filename)
    };
    let saved = tokio::task::spawn_blocking(move || save(&store, &body, &content_type, &filename, Some(&actor)))
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match saved {
        Ok(v) => Ok((StatusCode::CREATED, Json(v))),
        Err((status, message)) => Err(err(status, message)),
    }
}

/// Who is uploading: a native token (header or `?token=`), or a credential for the GraphQL API (a
/// personal API key or an OAuth token) that may create issues, since uploads go into issues.
fn uploader(store: &crate::Store, headers: &HeaderMap, q: &std::collections::HashMap<String, String>) -> Result<String, ApiError> {
    let bearer = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    if let Some(user) = bearer.or(q.get("token").map(String::as_str)).and_then(|t| store.authenticate(t)) {
        return Ok(user);
    }
    match crate::compat::authenticate(store, headers) {
        Some(c) if c.can_write(Some("issues:create")) => Ok(c.user_id),
        Some(_) => Err(err(StatusCode::FORBIDDEN, "this token lacks the `write` or `issues:create` scope")),
        None => Err(ApiError(StatusCode::UNAUTHORIZED, json!({ "message": "missing token; send Authorization: Bearer <token>" }))),
    }
}

/// Store `body` as a new file and return its row (`id`, `url`, `sha256`, …). Used by the upload
/// endpoint and by server-side intake (email attachments) that has bytes but no HTTP upload.
pub fn save(store: &crate::Store, body: &[u8], content_type: &str, filename: &str, uploader: Option<&str>) -> Result<Value, (StatusCode, String)> {
    save_as(store, None, body, content_type, filename, uploader)
}

/// `save`, under an id reserved earlier (a presigned upload) rather than a new one.
pub fn save_as(store: &crate::Store, id: Option<&str>, body: &[u8], content_type: &str, filename: &str, uploader: Option<&str>) -> Result<Value, (StatusCode, String)> {
    let Some(dir) = store.files_dir() else { return Err((StatusCode::SERVICE_UNAVAILABLE, "file storage is not configured".into())) };
    if body.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "send the file as the request body".into()));
    }
    if body.len() > store.max_upload() {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("files can be at most {} bytes", store.max_upload())));
    }
    let content_type = Some(content_type.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s.len() <= 255 && s.contains('/'))
        .unwrap_or_else(|| "application/octet-stream".into());
    let filename = clean_filename(filename);
    let sha: String = Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect();
    let internal = |e: std::io::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());

    let cipher = store.file_key().map(FileCipher::new);
    let name = cipher.as_ref().map(|c| c.blob_name(&sha)).unwrap_or_else(|| sha.clone());
    let path = blob_path(&dir, &name);
    if !path.exists() {
        let parent = path.parent().map(std::path::Path::to_path_buf).unwrap_or(dir.clone());
        std::fs::create_dir_all(&parent).map_err(internal)?;
        // Write then rename, so a crash never leaves a truncated blob under its final name.
        let tmp = parent.join(format!(".{name}.{}", uuid::Uuid::new_v4().simple()));
        match &cipher {
            Some(c) => std::fs::write(&tmp, c.seal(&sha, body)),
            None => std::fs::write(&tmp, body),
        }
        .map_err(internal)?;
        std::fs::rename(&tmp, &path).map_err(internal)?;
    }

    let id = id.map(str::to_string).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let created_at = crate::time::format_ts(store.now_ms());
    let size = body.len() as i64;
    store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO files (id, sha256, size, content_type, filename, uploader_id, created_at, image_type) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![id, sha, size, content_type, filename, uploader, created_at, sniff_image(body)],
            )
        })
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(json!({ "id": id, "url": url(&id), "sha256": sha, "size": size, "content_type": content_type, "filename": filename, "created_at": created_at }))
}

/// Delete the content-addressed blobs Tangent wrote for these hashes (`<dir>/<ab>/<hash>`, and
/// the encrypted name when a file key is set), and their two-letter folders once empty. Nothing
/// else in `dir` is touched: the folder may be shared, and only what Tangent stored is
/// Tangent's to remove.
pub fn remove_blobs(dir: &std::path::Path, hashes: &[String], key: Option<[u8; 32]>) {
    let cipher = key.map(FileCipher::new);
    for sha in hashes {
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let names = std::iter::once(sha.clone()).chain(cipher.as_ref().map(|c| c.blob_name(sha)));
        for name in names {
            let sub = dir.join(&name[..2]);
            let _ = std::fs::remove_file(sub.join(&name));
            // Only succeeds when empty; a folder holding anything else stays.
            let _ = std::fs::remove_dir(&sub);
        }
    }
}

/// A file needs a token (and the caller must see something that uses it), or a signed link
/// (`compat::uploads`).
pub async fn download(
    State(store): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    crate::compat::uploads::download_allowed(&store, &id, &headers, &q)?;
    let row: Option<(String, String, String)> = store
        .with_conn(|c| c.query_row("SELECT sha256, content_type, filename FROM files WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional())
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let Some((sha, content_type, filename)) = row else { return Err(err(StatusCode::NOT_FOUND, "no such file")) };
    if store.files_dir().is_none() {
        return Err(err(StatusCode::NOT_FOUND, "no such file"));
    }
    let reader = store.clone();
    let bytes = tokio::task::spawn_blocking(move || read_blob(&reader, &sha))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "file content is missing"))?;
    let disposition = if INLINE.contains(&content_type.as_str()) { "inline" } else { "attachment" };
    let ascii: String = filename.chars().map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '_' }).collect();
    let mut res = (StatusCode::OK, bytes).into_response();
    let h = res.headers_mut();
    let value = |s: String| HeaderValue::from_str(&s).unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    h.insert(header::CONTENT_TYPE, value(content_type));
    h.insert(header::CONTENT_DISPOSITION, value(format!("{disposition}; filename=\"{ascii}\"")));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=31536000, immutable"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    Ok(res)
}

#[cfg(test)]
mod tests {
    #[test]
    fn filenames_are_decoded_and_cleaned() {
        assert_eq!(super::clean_filename("r%C3%A9sum%C3%A9.pdf"), "résumé.pdf");
        assert_eq!(super::clean_filename("../../etc/passwd"), "....etcpasswd");
        assert_eq!(super::clean_filename(""), "file");
    }

    #[test]
    fn images_are_sniffed_from_their_bytes() {
        assert_eq!(super::sniff_image(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(super::sniff_image(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(super::sniff_image(b"GIF89a.."), Some("image/gif"));
        assert_eq!(super::sniff_image(b"<svg xmlns=..."), None);
        assert_eq!(super::sniff_image(b"RIFF....WEBP"), None);
    }
}
