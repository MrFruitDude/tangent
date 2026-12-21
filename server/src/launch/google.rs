//! The launch host's own Google client (`TANGENT_GOOGLE_CLIENT_ID` and `_SECRET`), with one
//! redirect URI, `<launch host>/launch/google/callback`, for everything it signs in for:
//!
//! - **wizard**: the person launching a team signs in (openid email profile);
//! - **cloud**: the Google Cloud target's `cloud-platform` grant, asked for when that tile is
//!   picked (the same account, one more scope, offline so it can be refreshed);
//! - **gmail**: `gmail.send`, when invites go out from the admin's own Google Workspace;
//! - **relay**: someone signing in to a team server this host launched (`relay.rs`).
//!
//! Assumes Google's OpenID discovery document (`<issuer>/.well-known/openid-configuration`), the
//! authorization code flow with PKCE, `access_type=offline` + `include_granted_scopes=true` for
//! the wider grants, RS256 ID tokens, the refresh-token grant, and Gmail's
//! `POST /users/me/messages/send` with a base64url RFC 5322 message.

use super::LaunchHost;
use super::http::{self, Body};
use crate::outbound::OutboundError;
use crate::security::oidc::{GoogleConfig, verify_id_token};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value as Json, json};

pub const CLOUD_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
pub const GMAIL_SCOPE: &str = "https://www.googleapis.com/auth/gmail.send";

pub struct Discovery {
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
}

pub async fn discover(host: &LaunchHost, g: &GoogleConfig) -> Result<Discovery, OutboundError> {
    let r = http::call(&host.store, "GET", &format!("{}/.well-known/openid-configuration", g.issuer), &[], Body::None).await?;
    if !r.ok() {
        return Err(r.error());
    }
    let s = |k: &str| r.body[k].as_str().map(str::to_string).ok_or_else(http::unreachable);
    Ok(Discovery { authorization_endpoint: s("authorization_endpoint")?, token_endpoint: s("token_endpoint")?, jwks_uri: s("jwks_uri")? })
}

pub fn redirect_uri(host: &LaunchHost) -> String {
    format!("{}/launch/google/callback", host.config().public_url)
}

/// The consent screen's address for `scope`, with a state, nonce and PKCE challenge.
pub fn authorize_url(d: &Discovery, g: &GoogleConfig, redirect: &str, scope: &str, state: &str, nonce: &str, challenge: &str, offline: bool, login_hint: Option<&str>) -> String {
    let mut q: Vec<(&str, &str)> = vec![
        ("response_type", "code"),
        ("client_id", g.client_id.as_str()),
        ("redirect_uri", redirect),
        ("scope", scope),
        ("state", state),
        ("nonce", nonce),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
    ];
    if offline {
        q.extend([("access_type", "offline"), ("include_granted_scopes", "true"), ("prompt", "consent")]);
    } else {
        q.push(("prompt", "select_account"));
    }
    if let Some(h) = login_hint {
        q.push(("login_hint", h));
    }
    let sep = if d.authorization_endpoint.contains('?') { '&' } else { '?' };
    format!("{}{sep}{}", d.authorization_endpoint, serde_urlencoded::to_string(q).unwrap_or_default())
}

/// What the token endpoint handed over, the ID token already verified.
pub struct Tokens {
    pub claims: Json,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub expires_in: Option<i64>,
    pub scope: Option<String>,
}

pub async fn exchange(host: &LaunchHost, g: &GoogleConfig, d: &Discovery, code: &str, verifier: &str, nonce: &str) -> Result<Tokens, String> {
    let form = serde_urlencoded::to_string([
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri(host).as_str()),
        ("client_id", g.client_id.as_str()),
        ("client_secret", g.client_secret.as_str()),
        ("code_verifier", verifier),
    ])
    .unwrap_or_default();
    let r = http::call(&host.store, "POST", &d.token_endpoint, &[], Body::Form(form)).await.map_err(|e| e.status_only())?;
    if !r.ok() {
        return Err(format!("Google refused the sign-in ({})", r.error().status_only()));
    }
    let id_token = r.body["id_token"].as_str().ok_or("Google sent no ID token")?;
    let jwks = http::call(&host.store, "GET", &d.jwks_uri, &[], Body::None).await.map_err(|e| e.status_only())?;
    let claims = verify_id_token(g, &jwks.body, id_token, nonce, host.store.now_ms() / 1000)?;
    Ok(Tokens {
        claims,
        access_token: r.body["access_token"].as_str().map(str::to_string),
        refresh_token: r.body["refresh_token"].as_str().map(str::to_string),
        expires_in: r.body["expires_in"].as_i64(),
        scope: r.body["scope"].as_str().map(str::to_string),
    })
}

fn sealed(host: &LaunchHost, email: &str, plain: &str) -> Option<String> {
    let key = crate::connections::key(&host.store).ok()?;
    crate::connections::seal(&key, &format!("launch-person:{email}"), plain.as_bytes()).ok()
}

fn opened(host: &LaunchHost, email: &str, sealed: &str) -> Option<String> {
    let key = crate::connections::key(&host.store).ok()?;
    crate::connections::open_sealed(&key, &format!("launch-person:{email}"), sealed).ok().and_then(|b| String::from_utf8(b).ok())
}

/// Keeps what a sign-in granted on the person's row: the scopes, and sealed tokens. Sealing
/// reads the server's key through the store, so it happens before the row is written.
pub fn remember(host: &LaunchHost, email: &str, name: &str, t: &Tokens) -> rusqlite::Result<()> {
    let now = host.store.now_ms();
    let refresh = t.refresh_token.as_deref().and_then(|rt| sealed(host, email, rt));
    let access = t.access_token.as_deref().and_then(|at| sealed(host, email, at));
    host.store.with_conn(|c| {
        let mut p = super::store::person(c, email)?.unwrap_or_default();
        p.email = email.to_string();
        if !name.is_empty() {
            p.name = name.to_string();
        }
        if let Some(scope) = &t.scope {
            for s in scope.split_whitespace() {
                if !p.scopes.iter().any(|x| x == s) {
                    p.scopes.push(s.to_string());
                }
            }
        }
        if refresh.is_some() {
            p.refresh_token = refresh;
        }
        if access.is_some() {
            p.access_token = access;
            p.access_expires_ms = Some(now + t.expires_in.unwrap_or(3600) * 1000);
        }
        super::store::save_person(c, &p, now)
    })
}

/// A current access token carrying `scope`, refreshed when it is old; `None` without the grant.
pub async fn token_for(host: &LaunchHost, email: &str, scope: &str) -> Option<String> {
    let g = host.config().google.clone()?;
    let p = host.store.with_conn(|c| super::store::person(c, email)).ok().flatten()?;
    if !p.has_scope(scope) {
        return None;
    }
    let now = host.store.now_ms();
    if let (Some(at), Some(exp)) = (&p.access_token, p.access_expires_ms)
        && exp > now + 60_000
    {
        return opened(host, email, at);
    }
    let refresh = opened(host, email, p.refresh_token.as_deref()?)?;
    let d = discover(host, &g).await.ok()?;
    let form = serde_urlencoded::to_string([
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh.as_str()),
        ("client_id", g.client_id.as_str()),
        ("client_secret", g.client_secret.as_str()),
    ])
    .ok()?;
    let r = http::call(&host.store, "POST", &d.token_endpoint, &[], Body::Form(form)).await.ok()?;
    let at = r.body["access_token"].as_str()?.to_string();
    let t = Tokens { claims: json!({}), access_token: Some(at.clone()), refresh_token: None, expires_in: r.body["expires_in"].as_i64(), scope: None };
    let _ = remember(host, email, "", &t);
    Some(at)
}

/// An RFC 5322 message for Gmail's send endpoint, base64url as it takes it.
pub fn gmail_raw(to: &str, subject: &str, text: &str, reply_to: Option<&str>) -> String {
    let clean = |v: &str| v.replace(['\r', '\n'], " ");
    let mut lines = vec![format!("To: {}", clean(to)), format!("Subject: =?UTF-8?B?{}?=", STANDARD.encode(clean(subject)))];
    if let Some(r) = reply_to {
        lines.push(format!("Reply-To: {}", clean(r)));
    }
    lines.extend(["MIME-Version: 1.0".into(), "Content-Type: text/plain; charset=UTF-8".into(), "Content-Transfer-Encoding: base64".into(), String::new(), STANDARD.encode(text)]);
    URL_SAFE_NO_PAD.encode(lines.join("\r\n"))
}

/// Sends from the person's own Gmail (their Workspace domain) with their `gmail.send` grant.
pub async fn send_gmail(host: &LaunchHost, token: &str, to: &str, subject: &str, text: &str, reply_to: Option<&str>) -> Result<(), OutboundError> {
    let url = format!("{}/users/me/messages/send", host.config().endpoints.gmail);
    let r = http::call(&host.store, "POST", &url, &[http::bearer(token)], Body::Json(json!({ "raw": gmail_raw(to, subject, text, reply_to) }))).await?;
    if r.ok() { Ok(()) } else { Err(r.error()) }
}
