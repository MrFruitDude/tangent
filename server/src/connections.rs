//! Integration connections: the credentials and health of each native connector, the shared
//! core every connector package builds on.
//!
//! - A connection belongs to the workspace (`user_id` null: an app installation, a shared API
//!   token) or to one person (a linked account that acts as them).
//! - Credentials are a JSON object encrypted at rest with AES-256-GCM. The key is
//!   `TANGENT_SECRET_KEY` (32 bytes, base64) or, without it, a random key in a `0600` file next
//!   to the database (`tangent.db` -> `tangent.key`), so a copied database alone does not
//!   reveal them. Each ciphertext is bound to its row id.
//! - The table is server-only: it is not a sync entity, so it never appears in bootstrap, the
//!   op log, webhooks, GraphQL or MCP. The HTTP API lists connections without credentials.
//! - `status` (`active`, `error`, `disconnected`), `last_error`, `last_error_at` and
//!   `last_success_at` are the connector's health; `outbound.rs` records them on every call,
//!   and the integration directory shows them.

use crate::Store;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::sync::OnceLock;

pub const STATUSES: &[&str] = &["active", "error", "disconnected"];
/// Longest stored error message, in characters.
const ERROR_MAX: usize = 500;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS integration_connections (
           id TEXT PRIMARY KEY,
           provider TEXT NOT NULL,
           user_id TEXT REFERENCES users(id) ON DELETE CASCADE,
           account TEXT,
           credentials TEXT,
           status TEXT NOT NULL DEFAULT 'active',
           last_error TEXT,
           last_error_at TEXT,
           last_success_at TEXT,
           created_by TEXT REFERENCES users(id) ON DELETE SET NULL,
           created_at TEXT NOT NULL,
           updated_at TEXT NOT NULL
         );
         CREATE UNIQUE INDEX IF NOT EXISTS integration_connections_one
           ON integration_connections(provider, COALESCE(user_id, ''), COALESCE(account, ''));",
    )
}

// ---- encryption ------------------------------------------------------------------------------

/// The key for this database: the environment, else the key file beside it (created on first
/// use), else (an in-memory database) one random key per process.
pub(crate) fn key(store: &Store) -> anyhow::Result<[u8; 32]> {
    if let Ok(v) = std::env::var("TANGENT_SECRET_KEY")
        && !v.trim().is_empty()
    {
        let bytes = B64.decode(v.trim()).map_err(|_| anyhow::anyhow!("TANGENT_SECRET_KEY must be base64"))?;
        return bytes.try_into().map_err(|_| anyhow::anyhow!("TANGENT_SECRET_KEY must be 32 bytes"));
    }
    let file: String = store.with_conn(|c| c.query_row("SELECT file FROM pragma_database_list WHERE name = 'main'", [], |r| r.get(0)))?;
    if file.is_empty() {
        static MEMORY: OnceLock<[u8; 32]> = OnceLock::new();
        return Ok(*MEMORY.get_or_init(|| random::<32>().unwrap_or([7; 32])));
    }
    let db = std::path::Path::new(&file);
    let stem = db.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "tangent".into());
    let path = db.with_file_name(format!("{stem}.key"));
    if let Ok(text) = std::fs::read_to_string(&path) {
        let bytes = B64.decode(text.trim()).map_err(|_| anyhow::anyhow!("{} is not a key file", path.display()))?;
        return bytes.try_into().map_err(|_| anyhow::anyhow!("{} must hold 32 bytes", path.display()));
    }
    let k = random::<32>()?;
    write_private(&path, &B64.encode(k))?;
    Ok(k)
}

fn write_private(path: &std::path::Path, text: &str) -> anyhow::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(path)?;
    f.write_all(text.as_bytes())?;
    Ok(())
}

fn random<const N: usize>() -> anyhow::Result<[u8; N]> {
    let mut out = [0u8; N];
    SystemRandom::new().fill(&mut out).map_err(|_| anyhow::anyhow!("no system randomness"))?;
    Ok(out)
}

fn cipher(key: &[u8; 32]) -> anyhow::Result<LessSafeKey> {
    Ok(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).map_err(|_| anyhow::anyhow!("bad key"))?))
}

/// `v1:` + base64(nonce ‖ ciphertext ‖ tag), with the row id as associated data.
pub fn seal(key: &[u8; 32], row_id: &str, plain: &[u8]) -> anyhow::Result<String> {
    let nonce = random::<NONCE_LEN>()?;
    let mut buf = plain.to_vec();
    cipher(key)?
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(row_id.as_bytes()), &mut buf)
        .map_err(|_| anyhow::anyhow!("encryption failed"))?;
    let mut out = nonce.to_vec();
    out.extend(buf);
    Ok(format!("v1:{}", B64.encode(out)))
}

pub fn open_sealed(key: &[u8; 32], row_id: &str, sealed: &str) -> anyhow::Result<Vec<u8>> {
    let raw = B64.decode(sealed.strip_prefix("v1:").ok_or_else(|| anyhow::anyhow!("unknown credential format"))?)?;
    anyhow::ensure!(raw.len() > NONCE_LEN, "credentials are truncated");
    let (nonce, rest) = raw.split_at(NONCE_LEN);
    let mut buf = rest.to_vec();
    let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| anyhow::anyhow!("bad nonce"))?;
    let plain = cipher(key)?
        .open_in_place(nonce, Aad::from(row_id.as_bytes()), &mut buf)
        .map_err(|_| anyhow::anyhow!("credentials do not decrypt with this server's key"))?;
    Ok(plain.to_vec())
}

// ---- rows ------------------------------------------------------------------------------------

/// A new connection. `user_id` None is workspace-wide.
pub struct NewConnection<'a> {
    pub provider: &'a str,
    pub user_id: Option<&'a str>,
    pub account: Option<&'a str>,
    pub credentials: &'a Json,
    pub created_by: &'a str,
}

/// Store a connection (or replace the credentials of the same provider, owner and account).
/// Returns its id.
pub fn save(store: &Store, new: &NewConnection<'_>) -> anyhow::Result<String> {
    let key = key(store)?;
    let now = crate::time::format_ts(store.now_ms());
    store.with_conn(|c| save_in(c, &key, &now, new))
}

/// Allow the identity, audit entry and its encrypted token to commit together.
pub(crate) fn save_in(c: &Connection, key: &[u8; 32], now: &str, new: &NewConnection<'_>) -> anyhow::Result<String> {
    anyhow::ensure!(crate::store::external_links::valid_source(new.provider), "provider must be a lower-case id such as \"zendesk\"");
    anyhow::ensure!(new.credentials.is_object(), "credentials must be a JSON object");
    let existing: Option<String> = c
        .query_row(
            "SELECT id FROM integration_connections WHERE provider = ?1 AND COALESCE(user_id, '') = COALESCE(?2, '') AND COALESCE(account, '') = COALESCE(?3, '')",
            params![new.provider, new.user_id, new.account],
            |r| r.get(0),
        )
        .optional()?;
    let id = existing.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let sealed = seal(key, &id, new.credentials.to_string().as_bytes())?;
    if existing.is_some() {
        c.execute(
            "UPDATE integration_connections SET credentials = ?2, status = 'active', last_error = NULL, last_error_at = NULL, updated_at = ?3 WHERE id = ?1",
            params![id, sealed, now],
        )?;
    } else {
        c.execute(
            "INSERT INTO integration_connections (id, provider, user_id, account, credentials, status, created_by, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, 'active', ?6, ?7, ?7)",
            params![id, new.provider, new.user_id, new.account, sealed, new.created_by, now],
        )?;
    }
    Ok(id)
}

/// The decrypted credentials of a connection, for the connector that uses them.
pub fn credentials(store: &Store, id: &str) -> anyhow::Result<Option<Json>> {
    let sealed: Option<Option<String>> = store.with_conn(|c| c.query_row("SELECT credentials FROM integration_connections WHERE id = ?1", [id], |r| r.get(0)).optional())?;
    let Some(Some(sealed)) = sealed else { return Ok(None) };
    let plain = open_sealed(&key(store)?, id, &sealed)?;
    Ok(Some(serde_json::from_slice(&plain)?))
}

/// A connection without its credentials: what the API and the directory show.
pub fn public_row(c: &Connection, id: &str) -> rusqlite::Result<Option<Json>> {
    c.query_row(
        "SELECT id, provider, user_id, account, status, last_error, last_error_at, last_success_at, created_by, created_at, updated_at, credentials IS NOT NULL FROM integration_connections WHERE id = ?1",
        [id],
        row_json,
    )
    .optional()
}

fn row_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Json> {
    Ok(json!({
        "id": r.get::<_, String>(0)?, "provider": r.get::<_, String>(1)?, "user_id": r.get::<_, Option<String>>(2)?,
        "scope": if r.get::<_, Option<String>>(2)?.is_some() { "user" } else { "workspace" },
        "account": r.get::<_, Option<String>>(3)?, "status": r.get::<_, String>(4)?, "last_error": r.get::<_, Option<String>>(5)?,
        "last_error_at": r.get::<_, Option<String>>(6)?, "last_success_at": r.get::<_, Option<String>>(7)?,
        "created_by": r.get::<_, Option<String>>(8)?, "created_at": r.get::<_, String>(9)?, "updated_at": r.get::<_, String>(10)?,
        "has_credentials": r.get::<_, bool>(11)?,
    }))
}

/// Connections `viewer` may list: workspace ones when `workspace` is true, and their own.
pub fn list(c: &Connection, viewer: &str, workspace: bool) -> rusqlite::Result<Vec<Json>> {
    c.prepare(
        "SELECT id, provider, user_id, account, status, last_error, last_error_at, last_success_at, created_by, created_at, updated_at, credentials IS NOT NULL
         FROM integration_connections WHERE user_id = ?1 OR (?2 AND user_id IS NULL) ORDER BY provider, created_at",
    )?
    .query_map(params![viewer, workspace], row_json)?
    .collect()
}

pub fn delete(store: &Store, id: &str) -> rusqlite::Result<bool> {
    store.with_conn(|c| c.execute("DELETE FROM integration_connections WHERE id = ?1", [id])).map(|n| n > 0)
}

/// A call through the connection worked.
pub fn record_success(store: &Store, id: &str) {
    let now = crate::time::format_ts(store.now_ms());
    let _ = store.with_conn(|c| {
        c.execute(
            "UPDATE integration_connections SET status = 'active', last_success_at = ?2, updated_at = ?2 WHERE id = ?1 AND status != 'disconnected'",
            params![id, now],
        )
    });
}

/// A call through the connection failed for good (after retries).
pub fn record_failure(store: &Store, id: &str, error: &str) {
    let now = crate::time::format_ts(store.now_ms());
    let error: String = error.chars().take(ERROR_MAX).collect();
    let _ = store.with_conn(|c| {
        c.execute(
            "UPDATE integration_connections SET status = CASE WHEN status = 'disconnected' THEN status ELSE 'error' END, last_error = ?2, last_error_at = ?3, updated_at = ?3 WHERE id = ?1",
            params![id, error, now],
        )
    });
}

/// Workspace-level health per provider: the worst status of its workspace connections, with
/// the latest error. Personal connections stay out of it.
pub fn provider_health(c: &Connection) -> rusqlite::Result<std::collections::HashMap<String, Json>> {
    let mut out = std::collections::HashMap::new();
    let mut stmt = c.prepare(
        "SELECT provider, COUNT(*), SUM(status = 'error'), MAX(last_success_at),
                (SELECT last_error FROM integration_connections e WHERE e.provider = i.provider AND e.user_id IS NULL AND e.status = 'error' ORDER BY last_error_at DESC LIMIT 1)
         FROM integration_connections i WHERE user_id IS NULL AND status != 'disconnected' GROUP BY provider",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?)))?;
    for row in rows {
        let (provider, count, errors, last_ok, last_error) = row?;
        out.insert(provider, json!({ "connections": count, "errors": errors, "last_success_at": last_ok, "last_error": last_error }));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_credentials_open_only_with_the_key_and_row() {
        let k = [3u8; 32];
        let sealed = seal(&k, "row-1", b"{\"token\":\"s3cret\"}").unwrap();
        assert!(sealed.starts_with("v1:"));
        assert!(!sealed.contains("s3cret"));
        assert_eq!(open_sealed(&k, "row-1", &sealed).unwrap(), b"{\"token\":\"s3cret\"}");
        assert!(open_sealed(&k, "row-2", &sealed).is_err(), "bound to its row");
        assert!(open_sealed(&[4u8; 32], "row-1", &sealed).is_err(), "needs the key");
        assert_ne!(seal(&k, "row-1", b"x").unwrap(), seal(&k, "row-1", b"x").unwrap(), "fresh nonce each time");
    }
}
