//! Encrypting the database at rest (SEC-21), as an opt-in build.
//!
//! A server built with `cargo build --release --features sqlcipher` links SQLCipher (AES-256
//! pages, HMAC-SHA512 per page, PBKDF2 key derivation) in place of plain SQLite. Started with
//! `TANGENT_DB_KEY` (or `TANGENT_DB_KEY_FILE`, a file holding the key), it opens the database
//! with that key; every page on disk, the write-ahead log included, is encrypted.
//!
//! - The default build stays plain SQLite: SQLCipher brings a second bundled C library and, on
//!   Linux, a dependency on OpenSSL's libcrypto (macOS uses CommonCrypto), which the default
//!   single static binary avoids. Full-disk encryption (LUKS, FileVault, an encrypted volume)
//!   is the other way to encrypt at rest and needs no special build.
//! - A key given to a build without SQLCipher is refused at start rather than ignored, since
//!   plain SQLite accepts `PRAGMA key` silently and would leave the file unencrypted.
//! - `tangent-server encrypt-db --db PLAIN --out ENCRYPTED` (SQLCipher builds) copies an existing
//!   plain database into a new encrypted file with `TANGENT_DB_KEY`.
//! - Uploaded files (`TANGENT_FILES_DIR`) are encrypted with a key derived from the same
//!   database key ([`file_key`]): AES-256-GCM per file, under a name that is a keyed hash of
//!   the content rather than its plain SHA-256 (`files.rs`). Files stored before the key was
//!   set stay readable as they are.

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension};

/// The key uploaded files are encrypted with, derived from the database key (PBKDF2-HMAC-SHA256,
/// 210,000 rounds, a fixed salt: the same key always gives the same file key, so files stay
/// readable after a restart). `files.rs` derives its cipher and naming keys from it.
pub fn file_key(db_key: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, std::num::NonZeroU32::new(210_000).expect("nonzero"), b"tangent uploaded files v1", db_key.as_bytes(), &mut out);
    out
}

/// Whether this build links SQLCipher.
pub const AVAILABLE: bool = cfg!(feature = "sqlcipher");

/// `TANGENT_DB_KEY`, else the trimmed contents of `TANGENT_DB_KEY_FILE`.
pub fn key_from_env() -> anyhow::Result<Option<String>> {
    if let Some(k) = std::env::var("TANGENT_DB_KEY").ok().filter(|k| !k.is_empty()) {
        return Ok(Some(k));
    }
    match std::env::var("TANGENT_DB_KEY_FILE").ok().filter(|p| !p.is_empty()) {
        Some(path) => {
            let k = std::fs::read_to_string(&path).with_context(|| format!("reading TANGENT_DB_KEY_FILE {path}"))?;
            let k = k.trim().to_string();
            anyhow::ensure!(!k.is_empty(), "TANGENT_DB_KEY_FILE {path} is empty");
            Ok(Some(k))
        }
        None => Ok(None),
    }
}

/// The SQLCipher version, when the linked library is SQLCipher.
pub fn cipher_version(conn: &Connection) -> Option<String> {
    conn.query_row("PRAGMA cipher_version", [], |r| r.get::<_, String>(0)).optional().ok().flatten()
}

/// Unlock `conn` with `key`. Must run before anything else touches the database.
pub fn apply_key(conn: &Connection, key: &str) -> anyhow::Result<()> {
    conn.pragma_update(None, "key", key)?;
    anyhow::ensure!(
        cipher_version(conn).is_some(),
        "TANGENT_DB_KEY is set, but this server was built without SQLCipher, so the database would not be encrypted. \
         Build it with `cargo build --release --features sqlcipher`, or unset the key (docs/security.md)"
    );
    conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))
        .map_err(|_| anyhow::anyhow!("the database key is wrong, or the database is not encrypted (see `tangent-server encrypt-db`)"))?;
    Ok(())
}

/// Copy the plain database at `plain` into a new file at `out`, encrypted with `key`.
pub fn encrypt_copy(plain: &str, out: &str, key: &str) -> anyhow::Result<()> {
    anyhow::ensure!(AVAILABLE, "this server was built without SQLCipher; build it with `--features sqlcipher`");
    anyhow::ensure!(!std::path::Path::new(out).exists(), "{out} already exists");
    let conn = Connection::open(plain)?;
    conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)).with_context(|| format!("{plain} is not a readable plain database"))?;
    conn.execute("ATTACH DATABASE ?1 AS encrypted KEY ?2", [out, key])?;
    conn.query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))?;
    conn.execute_batch("DETACH DATABASE encrypted")?;
    Ok(())
}
