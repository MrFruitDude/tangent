//! Who may use the ticket endpoints, and from where (the fix for the wave 21 "confused deputy").
//!
//! The ticket endpoints read and change tickets with the workspace admin's vendor token, so a
//! Tangent sign-in alone is not enough to use them: a member must not be able to read any
//! ticket by guessing its id. Each call needs two things:
//!
//! 1. **A sidebar token** (`tsb_…`), not a personal API key. The hosted sidebar exchanges the
//!    agent's personal key for one once (`POST /api/support/{provider}/sidebar/session`), keeps
//!    only the token, and forgets the key. A sidebar token is good for this vendor's sidebar
//!    endpoints only (no other API accepts it) and lapses after `TOKEN_TTL_MS`.
//! 2. **A signed ticket context** in `X-Tangent-Context`: a JWT (HS256) naming the ticket, signed
//!    with this install's secret, which only the help desk side can produce. It proves the call
//!    comes from that ticket's sidebar inside the help desk:
//!    - **Intercom**: Tangent mints it itself when Intercom calls the canvas app with a request
//!      signed with the app's client secret (`canvas.rs`), and passes it in the sheet's URL
//!      (`ctx=`). It names the Intercom admin's email.
//!    - **Zendesk**: the app's secure setting `app_secret` (the same value saved in Tangent as the
//!      connection's `app_secret`) signs it in Zendesk's request proxy (ZAF `client.request` with
//!      `secure: true` and `jwt`), so the browser never sees the secret. The page sends it to
//!      `POST …/sidebar/context`, which checks it and hands it back for the other calls.
//!    - **Front**: Front's plugin SDK gives no signed context, so the context has to come from
//!      something that holds the `app_secret` outside the browser (a Front app server or a host
//!      page) and be passed in with `postMessage({tangentTicket, tangentContext})` or `?ctx=`.
//!      Until then, Front ticket calls are refused.
//!
//!    Claims: `ticket` (the id, required), `exp` (seconds, at most `CONTEXT_MAX_SECS` ahead),
//!    `iss` (the vendor's id, required, so a context made for one help desk never passes for
//!    another's), `email` (the agent's email in the help desk; when given it must be the
//!    signed-in person's).
//!
//! The sidebar page itself may only be framed by the vendors' own sites (`frame_origins`), and
//! takes `postMessage` input only from them. `TANGENT_SUPPORT_FRAME_ORIGINS` replaces the
//! defaults (space- or comma-separated origins; `*.` matches any subdomain).

use super::Provider;
use crate::Store;
use base64::Engine;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

/// What a sidebar token starts with.
pub const TOKEN_PREFIX: &str = "tsb_";
/// How long a sidebar token lasts.
pub const TOKEN_TTL_MS: i64 = 8 * 3_600_000;
/// How far ahead a ticket context may expire.
pub const CONTEXT_MAX_SECS: i64 = 3600;
/// How long contexts Tangent mints itself (Intercom's canvas) last.
pub const CONTEXT_TTL_SECS: i64 = 1800;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS support_sidebar_tokens (token_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, provider TEXT NOT NULL, created_ms INTEGER NOT NULL, expires_ms INTEGER NOT NULL);",
    )
}

/// The origins allowed to frame the sidebar and message it, per vendor.
pub fn default_origins(p: Provider) -> &'static [&'static str] {
    match p {
        Provider::Zendesk => &["https://*.zendesk.com", "https://*.zdusercontent.com"],
        Provider::Intercom => &["https://app.intercom.com", "https://*.intercom.com"],
        Provider::Front => &["https://app.frontapp.com", "https://*.frontapp.com"],
        Provider::Salesforce => &["https://*.lightning.force.com", "https://*.my.salesforce.com"],
    }
}

/// The origins for a vendor: `TANGENT_SUPPORT_FRAME_ORIGINS` when set, else the defaults.
pub fn frame_origins(config: &crate::compat::Config, p: Provider) -> Vec<String> {
    match &config.support_frame_origins {
        Some(list) if !list.is_empty() => list.clone(),
        _ => default_origins(p).iter().map(|s| s.to_string()).collect(),
    }
}

/// Whether `origin` is one of `patterns` (`https://*.zendesk.com` matches any subdomain of
/// zendesk.com, never zendesk.com.evil.example). The sidebar page runs the same rule.
pub fn origin_allowed(patterns: &[String], origin: &str) -> bool {
    let o = origin.to_ascii_lowercase();
    patterns.iter().any(|p| {
        let p = p.to_ascii_lowercase();
        match p.split_once("://*.") {
            Some((scheme, rest)) => o.strip_prefix(&format!("{scheme}://")).and_then(|host| host.strip_suffix(&format!(".{rest}"))).is_some_and(|sub| !sub.is_empty() && sub.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')),
            None => o == p,
        }
    })
}

// ---- sidebar tokens ---------------------------------------------------------------------------

/// A new sidebar token for `user` in this vendor's sidebar: `(token, expires_ms)`.
pub fn mint_token(c: &Connection, user: &str, p: Provider, now_ms: i64) -> rusqlite::Result<(String, i64)> {
    let token = format!("{TOKEN_PREFIX}{}", uuid::Uuid::new_v4().simple());
    let expires = now_ms + TOKEN_TTL_MS;
    c.execute("DELETE FROM support_sidebar_tokens WHERE expires_ms <= ?1", [now_ms])?;
    c.execute(
        "INSERT INTO support_sidebar_tokens (token_hash, user_id, provider, created_ms, expires_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![crate::store::hash_token(&token), user, p.id(), now_ms, expires],
    )?;
    Ok((token, expires))
}

/// The active, non-guest person behind a live sidebar token for this vendor.
pub fn token_user(c: &Connection, token: &str, p: Provider, now_ms: i64) -> rusqlite::Result<Option<String>> {
    if !token.starts_with(TOKEN_PREFIX) {
        return Ok(None);
    }
    c.query_row(
        "SELECT t.user_id FROM support_sidebar_tokens t JOIN users u ON u.id = t.user_id \
         WHERE t.token_hash = ?1 AND t.provider = ?2 AND t.expires_ms > ?3 AND u.kind = 'person' AND u.active = 1 AND COALESCE(u.role, 'member') != 'guest'",
        params![crate::store::hash_token(token), p.id(), now_ms],
        |r| r.get(0),
    )
    .optional()
}

pub fn revoke_token(c: &Connection, token: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM support_sidebar_tokens WHERE token_hash = ?1", [crate::store::hash_token(token)])?;
    Ok(())
}

// ---- ticket contexts --------------------------------------------------------------------------

/// The secret this install's ticket contexts are signed with: Intercom's client secret (the one
/// its canvas requests are signed with), otherwise the connection's `app_secret`.
pub fn context_secret(store: &Store, p: Provider) -> Option<String> {
    let id = super::connection_id(store, p)?;
    let c = crate::connections::credentials(store, &id).ok().flatten()?;
    let key = if p == Provider::Intercom { "client_secret" } else { "app_secret" };
    c[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// A ticket context (an HS256 JWT) for `ticket`, valid `ttl` seconds from `now_s`.
pub fn sign_context(secret: &str, p: Provider, ticket: &str, email: Option<&str>, now_s: i64, ttl: i64) -> String {
    let header = b64(br#"{"alg":"HS256","typ":"JWT"}"#);
    let mut claims = json!({ "iss": p.id(), "ticket": ticket, "iat": now_s, "exp": now_s + ttl });
    if let Some(e) = email.filter(|e| !e.is_empty()) {
        claims["email"] = json!(e);
    }
    let payload = b64(claims.to_string().as_bytes());
    let signing = format!("{header}.{payload}");
    let sig = b64(&crate::adapters::hmac_bytes(secret, signing.as_bytes()));
    format!("{signing}.{sig}")
}

/// What a verified context says.
#[derive(Debug, Clone, PartialEq)]
pub struct Context {
    pub ticket: String,
    pub email: Option<String>,
}

/// Check a context: HS256 with `secret`, not expired, not too long-lived, for this vendor.
pub fn verify_context(secret: &str, p: Provider, token: &str, now_s: i64) -> Result<Context, String> {
    let bad = |m: &str| Err(format!("the {} context {m}", p.name()));
    let parts: Vec<&str> = token.trim().split('.').collect();
    let [h, c, s] = parts.as_slice() else { return bad("is not a signed token") };
    let dec = |x: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(x.trim_end_matches('='));
    let (Ok(h), Ok(c), Ok(s)) = (dec(h), dec(c), dec(s)) else { return bad("is not a signed token") };
    let header: Json = serde_json::from_slice(&h).unwrap_or_default();
    if header["alg"] != "HS256" {
        return bad("must be signed with HS256");
    }
    let want = crate::adapters::hmac_bytes(secret, format!("{}.{}", parts[0], parts[1]).as_bytes());
    if want.len() != s.len() || want.iter().zip(&s).fold(0u8, |acc, (a, b)| acc | (a ^ b)) != 0 {
        return bad("has a wrong signature");
    }
    let claims: Json = serde_json::from_slice(&c).map_err(|_| format!("the {} context is not JSON", p.name()))?;
    let Some(exp) = claims["exp"].as_i64() else { return bad("has no expiry") };
    if exp <= now_s {
        return bad("has expired; reopen the sidebar");
    }
    if exp - now_s > CONTEXT_MAX_SECS {
        return bad("lives too long");
    }
    match claims["iss"].as_str() {
        None => return bad("names no help desk (`iss`)"),
        Some(iss) if iss != p.id() => return bad("is for another help desk"),
        Some(_) => {}
    }
    let ticket = claims["ticket"].as_str().map(str::to_string).or_else(|| claims["ticket"].as_i64().map(|n| n.to_string())).filter(|t| !t.is_empty());
    let Some(ticket) = ticket else { return bad("names no ticket") };
    Ok(Context { ticket, email: claims["email"].as_str().map(str::to_string).filter(|e| !e.is_empty()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contexts_are_checked_for_signature_expiry_and_vendor() {
        let t = sign_context("s3cret", Provider::Zendesk, "4512", Some("maya@example.com"), 1_000, 600);
        assert_eq!(verify_context("s3cret", Provider::Zendesk, &t, 1_100), Ok(Context { ticket: "4512".into(), email: Some("maya@example.com".into()) }));
        assert!(verify_context("other", Provider::Zendesk, &t, 1_100).unwrap_err().contains("signature"));
        assert!(verify_context("s3cret", Provider::Zendesk, &t, 1_700).unwrap_err().contains("expired"));
        assert!(verify_context("s3cret", Provider::Front, &t, 1_100).unwrap_err().contains("another help desk"));
        let long = sign_context("s3cret", Provider::Zendesk, "4512", None, 1_000, 86_400);
        assert!(verify_context("s3cret", Provider::Zendesk, &long, 1_100).unwrap_err().contains("too long"));
        assert!(verify_context("s3cret", Provider::Zendesk, "not.a.token", 1_100).is_err());
    }

    #[test]
    fn contexts_must_name_their_help_desk() {
        // A context signed without `iss` (any help desk could have made it) is refused.
        let header = b64(br#"{"alg":"HS256","typ":"JWT"}"#);
        let payload = b64(json!({"ticket": "4512", "iat": 1_000, "exp": 1_600}).to_string().as_bytes());
        let signing = format!("{header}.{payload}");
        let t = format!("{signing}.{}", b64(&crate::adapters::hmac_bytes("s3cret", signing.as_bytes())));
        for p in [Provider::Zendesk, Provider::Intercom, Provider::Front, Provider::Salesforce] {
            assert!(verify_context("s3cret", p, &t, 1_100).unwrap_err().contains("names no help desk"), "{p:?}");
            // Contexts Tangent and the apps sign name theirs, and pass.
            let ok = sign_context("s3cret", p, "4512", None, 1_000, 600);
            assert!(verify_context("s3cret", p, &ok, 1_100).is_ok(), "{p:?}");
        }
    }

    #[test]
    fn origins_match_the_vendor_and_its_subdomains_only() {
        let z: Vec<String> = default_origins(Provider::Zendesk).iter().map(|s| s.to_string()).collect();
        assert!(origin_allowed(&z, "https://acme.zendesk.com"));
        assert!(origin_allowed(&z, "https://1234.apps.zdusercontent.com"));
        assert!(!origin_allowed(&z, "https://zendesk.com.evil.example"));
        assert!(!origin_allowed(&z, "https://evil.example"));
        assert!(!origin_allowed(&z, "http://acme.zendesk.com"));
        assert!(!origin_allowed(&z, "https://.zendesk.com"));
        let f: Vec<String> = default_origins(Provider::Front).iter().map(|s| s.to_string()).collect();
        assert!(origin_allowed(&f, "https://app.frontapp.com") && !origin_allowed(&f, "https://app.intercom.com"));
    }
}
