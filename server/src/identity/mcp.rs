//! Enterprise-managed MCP sign-in (API-34).
//!
//! An AI client connects to `/mcp` without a separate sign-in or consent page: it presents a
//! signed assertion about the member, issued by the workspace's identity provider or by the AI
//! vendor, and exchanges it at `/oauth/token` for an MCP access token.
//!
//! The exchange is the JWT bearer grant (RFC 7523) carrying an identity assertion authorization
//! grant (the IETF OAuth "ID-JAG" draft, which Okta's cross-app access uses):
//!
//! ```text
//! POST /oauth/token
//! grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer&assertion=<ID-JAG>&client_id=…
//! ```
//!
//! The assertion is an RS256 JWT with header `typ: oauth-id-jag+jwt` and claims:
//!
//! - `iss`: an issuer the admin turned on: an identity provider's authorization server (Settings ›
//!   Identity › the provider › MCP sign-in), or the AI vendor's issuer URL (AI vendor sign-in).
//! - `aud`: this server (`TANGENT_PUBLIC_URL`) or its token endpoint.
//! - `client_id`: the client making the request, which must authenticate as itself when it has
//!   a secret.
//! - `email` (or `sub` when it is an address): the member. For an identity provider, the domain
//!   must be claimed and tied to that provider. For an AI vendor, `tenant` must be this
//!   workspace's tenant id (shown on the settings page).
//! - `exp`, `iat`, `jti` (used once), and optionally `resource` (this server's `/mcp`) and
//!   `scope` (`read`, `write`, `issues:create`, `comments:create`; default `read write`).
//!
//! The signature is checked against the issuer's published keys (its OAuth or OpenID metadata's
//! `jwks_uri`). The member keeps their own permissions; no refresh token is issued (the client
//! asks the issuer for a new assertion instead).

use crate::audit::{self, Origin};
use crate::store::Store;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value as Json, json};

pub const JWT_BEARER: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
pub const ID_JAG_TYP: &str = "oauth-id-jag+jwt";
const MCP_SCOPES: &[&str] = &["read", "write", "issues:create", "comments:create"];

/// An OAuth error: (`error`, `error_description`).
pub type Refusal = (&'static str, String);

fn grant(msg: impl Into<String>) -> Refusal {
    ("invalid_grant", msg.into())
}

/// Who may issue assertions: (issuer, identity provider id or `None` for the AI vendor).
fn sources(store: &Store) -> rusqlite::Result<(Vec<(String, Option<String>)>, String)> {
    store.with_conn(|c| {
        let s = super::settings(c)?;
        let mut out: Vec<(String, Option<String>)> = c
            .prepare("SELECT mcp_issuer, id FROM identity_providers WHERE mcp_enabled = 1 AND mcp_issuer IS NOT NULL")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, Some(r.get::<_, String>(1)?))))?
            .collect::<rusqlite::Result<_>>()?;
        if s.mcp_vendor.enabled
            && let Some(i) = s.mcp_vendor.issuer.clone()
        {
            out.push((i, None));
        }
        Ok((out, s.tenant_id))
    })
}

fn dec(s: &str) -> Result<Vec<u8>, Refusal> {
    URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).map_err(|_| grant("the assertion is not base64url"))
}

async fn get_json(store: &Store, url: &str) -> Result<Json, String> {
    let (host, addr) = crate::outbound::guard(store, url).await.map_err(|e| e.0)?;
    let client = crate::outbound::pinned_client(&host, addr, std::time::Duration::from_secs(10));
    let res = client.get(url).header("accept", "application/json").send().await.map_err(|_| format!("couldn't reach {host}"))?;
    if !res.status().is_success() {
        return Err(format!("{host} answered {}", res.status().as_u16()));
    }
    let text = res.text().await.map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|_| format!("{host} sent something that isn't JSON"))
}

/// The issuer's signing keys, from its metadata's `jwks_uri`.
async fn issuer_keys(store: &Store, issuer: &str) -> Result<Json, String> {
    let mut last = String::new();
    for path in ["/.well-known/oauth-authorization-server", "/.well-known/openid-configuration"] {
        match get_json(store, &format!("{issuer}{path}")).await {
            Ok(meta) => {
                let Some(jwks) = meta["jwks_uri"].as_str() else {
                    last = "the issuer's metadata names no jwks_uri".into();
                    continue;
                };
                return get_json(store, jwks).await;
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn verify_rs256(jwks: &Json, kid: Option<&str>, signed: &str, sig: &[u8]) -> Result<(), Refusal> {
    let keys = jwks["keys"].as_array().ok_or_else(|| grant("the issuer publishes no keys"))?;
    for k in keys.iter().filter(|k| k["kty"] == "RSA" && (kid.is_none() || k["kid"].as_str() == kid)) {
        let (Some(n), Some(e)) = (k["n"].as_str(), k["e"].as_str()) else { continue };
        let (n, e) = (dec(n)?, dec(e)?);
        if (ring::signature::RsaPublicKeyComponents { n: &n, e: &e }).verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), sig).is_ok() {
            return Ok(());
        }
    }
    Err(grant("the assertion's signature does not verify with the issuer's keys"))
}

/// What a valid assertion grants: the member and the scopes.
#[derive(Debug, Clone)]
pub struct Granted {
    pub user_id: String,
    pub scopes: Vec<String>,
    pub issuer: String,
    pub idp_id: Option<String>,
}

/// Check an ID-JAG for `client_id` (already authenticated by the caller). `public_url` is this
/// server's base.
pub async fn verify(store: &Store, public_url: &str, client_id: &str, assertion: &str, requested_scope: &str, resource: &str) -> Result<Granted, Refusal> {
    let parts: Vec<&str> = assertion.trim().split('.').collect();
    let [h, p, s] = parts.as_slice() else { return Err(grant("the assertion is not a JWT")) };
    let header: Json = serde_json::from_slice(&dec(h)?).map_err(|_| grant("bad assertion header"))?;
    let claims: Json = serde_json::from_slice(&dec(p)?).map_err(|_| grant("bad assertion claims"))?;
    let sig = dec(s)?;
    if header["typ"].as_str().is_none_or(|t| !t.eq_ignore_ascii_case(ID_JAG_TYP)) {
        return Err(grant(format!("the assertion's typ must be {ID_JAG_TYP}")));
    }
    if header["alg"] != "RS256" {
        return Err(grant("the assertion must be signed with RS256"));
    }
    let iss = claims["iss"].as_str().map(|i| i.trim_end_matches('/').to_string()).ok_or_else(|| grant("the assertion names no issuer"))?;
    let (allowed, tenant) = sources(store).map_err(|e| ("server_error", e.to_string()))?;
    let Some((_, idp)) = allowed.iter().find(|(i, _)| *i == iss) else {
        return Err(grant(format!("{iss} is not an issuer this workspace accepts for MCP sign-in")));
    };
    let jwks = issuer_keys(store, &iss).await.map_err(|e| grant(format!("couldn't get the issuer's keys: {e}")))?;
    verify_rs256(&jwks, header["kid"].as_str(), &format!("{h}.{p}"), &sig)?;
    let token_endpoint = format!("{public_url}/oauth/token");
    let aud_ok = |a: &str| {
        let a = a.trim_end_matches('/');
        a == public_url || a == token_endpoint
    };
    let aud_matches = match &claims["aud"] {
        Json::String(a) => aud_ok(a),
        Json::Array(list) => list.iter().filter_map(Json::as_str).any(aud_ok),
        _ => false,
    };
    if !aud_matches {
        return Err(grant("the assertion is for another server"));
    }
    if claims["client_id"].as_str() != Some(client_id) {
        return Err(grant("the assertion was issued to another client"));
    }
    let now = store.now_ms();
    let now_s = now / 1000;
    let exp = claims["exp"].as_i64().ok_or_else(|| grant("the assertion has no expiry"))?;
    if exp + 60 < now_s {
        return Err(grant("the assertion has expired"));
    }
    if exp > now_s + 3600 {
        return Err(grant("the assertion is valid for too long (more than an hour)"));
    }
    if claims["iat"].as_i64().is_some_and(|iat| iat > now_s + 300) {
        return Err(grant("the assertion was issued in the future"));
    }
    let jti = claims["jti"].as_str().filter(|j| !j.is_empty()).ok_or_else(|| grant("the assertion has no jti"))?;
    let resource_claim = claims["resource"].as_str().unwrap_or("");
    if !crate::mcp_auth::resource_ok(public_url, resource_claim) || !crate::mcp_auth::resource_ok(public_url, resource) {
        return Err(("invalid_target", "resource must be this server's /mcp endpoint".into()));
    }
    if idp.is_none() {
        let t = claims["tenant"].as_str().or_else(|| claims["tenant_id"].as_str());
        if t != Some(tenant.as_str()) {
            return Err(grant("the assertion is for another workspace (tenant)"));
        }
    }
    let email = claims["email"].as_str().or_else(|| claims["sub"].as_str()).and_then(crate::auth::normalize_email).ok_or_else(|| grant("the assertion names no email address"))?;
    let scope_src = if requested_scope.trim().is_empty() { claims["scope"].as_str().unwrap_or("read write") } else { requested_scope };
    let scopes = crate::compat::oauth::parse_scopes(scope_src).map_err(|e| ("invalid_scope", e))?;
    if scopes.iter().any(|s| !MCP_SCOPES.contains(&s.as_str())) {
        return Err(("invalid_scope", "MCP sign-in grants read, write, issues:create and comments:create".into()));
    }
    if let Some(granted_scope) = claims["scope"].as_str() {
        let granted = crate::compat::oauth::parse_scopes(granted_scope).unwrap_or_default();
        if scopes.iter().any(|s| !granted.contains(s)) {
            return Err(("invalid_scope", "the request asks for more than the assertion grants".into()));
        }
    }
    let domain = super::domain_of(&email);
    let user = store
        .with_conn(|c| -> rusqlite::Result<Result<String, Refusal>> {
            if let Some(idp) = idp
                && super::domains::sso_idp(c, &domain)?.as_deref() != Some(idp.as_str())
            {
                return Ok(Err(grant(format!("{domain} is not a claimed domain tied to this identity provider"))));
            }
            let user: Option<String> = c.query_row("SELECT id FROM users WHERE lower(email) = ?1 AND kind = 'person' AND active = 1", [&email], |r| r.get(0)).optional()?;
            let Some(user) = user else { return Ok(Err(grant(format!("no active member signs in as {email}")))) };
            // Each assertion once.
            if c.execute("INSERT OR IGNORE INTO mcp_assertions (jti, expires_ms) VALUES (?1, ?2)", params![format!("{iss} {jti}"), (exp + 120) * 1000])? == 0 {
                return Ok(Err(grant("this assertion was already used")));
            }
            Ok(Ok(user))
        })
        .map_err(|e| ("server_error", e.to_string()))??;
    Ok(Granted { user_id: user, scopes, issuer: iss, idp_id: idp.clone() })
}

/// Record the connection as one of the member's authorized apps, and the audit event.
pub fn record(store: &Store, origin: &Origin, client_id: &str, g: &Granted) -> rusqlite::Result<()> {
    crate::compat::apps::widen_grant(store, &g.user_id, client_id, &g.scopes, origin)?;
    let now = store.now_ms();
    store.with_conn(|c| {
        audit::log(
            c,
            origin,
            now,
            "auth.mcp_managed_sign_in",
            Some(&g.user_id),
            Some(("user", &g.user_id)),
            json!({ "client_id": client_id, "issuer": g.issuer, "source": if g.idp_id.is_some() { "identity_provider" } else { "ai_vendor" }, "scopes": g.scopes }),
        )
    })
}
