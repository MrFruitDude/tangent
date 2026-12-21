//! Sign-in and mail for every team server this launch host started.
//!
//! **Sign-in.** The launch host is an OpenID provider for its team servers, at the issuer
//! `<launch host>/launch/oidc`. Each team server is one client of it, made when the server
//! claims its launch code, with consent skipped: the team's people sign in to their own server,
//! and a screen asking them to approve its plumbing would be about the system, not them. A team
//! server's "Continue with Google" is its ordinary OpenID sign-in (`security/oidc.rs`) pointed
//! here; this host sends the person through its own Google sign-in and back, and vouches only
//! for the address Google confirmed. The team server keeps its own accounts and data. No team
//! creates an OAuth client of its own.
//!
//! - `GET  /launch/oidc/.well-known/openid-configuration`, `GET /launch/oidc/jwks`
//! - `GET  /launch/oidc/authorize`: code flow, PKCE S256 and a nonce required
//! - `POST /launch/oidc/token`: `client_secret_post` or `client_secret_basic`; an ES256 ID token
//! - `GET  /launch/oidc/userinfo`
//!
//! ID tokens are signed with ES256 by a P-256 key the launch host made on its first start
//! (`TANGENT_LAUNCH_SIGNING_KEY` in `data/instance.env`).
//!
//! **Mail.** `POST /api/launch/relay/mail` `{to, subject, text}`, authenticated as the team's
//! relay client (HTTP Basic, its id and secret): invitations and sign-in codes, sent from this
//! host's own SMTP in the team's name ("Northwind on Tangent", replies to the admin), or from
//! the admin's Gmail when they chose their Google Workspace. Bodies are never logged.

use super::LaunchHost;
use super::store::{self, Launch};
use crate::store::hash_token;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const CODE_TTL_MS: i64 = 5 * 60 * 1000;
const ACCESS_TTL_MS: i64 = 10 * 60 * 1000;
const ID_TOKEN_TTL_S: i64 = 10 * 60;
pub const RELAY_SCOPES: &str = "openid email profile";
pub const CLIENT_PREFIX: &str = "tangent-launch-";

// ---- the signing key ----------------------------------------------------------------------------

/// The P-256 key ID tokens are signed with.
pub struct Keys {
    pair: EcdsaKeyPair,
    pub kid: String,
}

impl Keys {
    /// A new key as base64 PKCS#8, for `data/instance.env`.
    pub fn new_pkcs8() -> String {
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).expect("system randomness");
        STANDARD.encode(doc.as_ref())
    }

    pub fn from_pkcs8_b64(b64: &str) -> Option<Self> {
        let der = STANDARD.decode(b64.trim()).ok()?;
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &SystemRandom::new()).ok()?;
        let kid = hex(&Sha256::digest(pair.public_key().as_ref()))[..16].to_string();
        Some(Keys { pair, kid })
    }

    /// One made for this process only (tests, a host that has not bootstrapped).
    pub fn generate() -> Self {
        Self::from_pkcs8_b64(&Self::new_pkcs8()).expect("a fresh key parses")
    }

    /// `TANGENT_LAUNCH_SIGNING_KEY`, else a key for this process (ID tokens then stop
    /// verifying after a restart; `bootstrap.rs` writes one to `data/instance.env`).
    pub fn from_env() -> Self {
        match std::env::var("TANGENT_LAUNCH_SIGNING_KEY").ok().and_then(|v| Self::from_pkcs8_b64(&v)) {
            Some(k) => k,
            None => {
                tracing::warn!("TANGENT_LAUNCH_SIGNING_KEY is not set; the sign-in relay signs with a key that lasts until restart");
                Self::generate()
            }
        }
    }

    /// The public key as a JWK.
    pub fn jwk(&self) -> Json {
        let p = self.pair.public_key().as_ref();
        json!({ "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig", "kid": self.kid, "x": URL_SAFE_NO_PAD.encode(&p[1..33]), "y": URL_SAFE_NO_PAD.encode(&p[33..65]) })
    }

    pub fn sign_jwt(&self, claims: &Json) -> String {
        let head = URL_SAFE_NO_PAD.encode(json!({ "alg": "ES256", "typ": "JWT", "kid": self.kid }).to_string());
        let body = URL_SAFE_NO_PAD.encode(claims.to_string());
        let input = format!("{head}.{body}");
        let sig = self.pair.sign(&SystemRandom::new(), input.as_bytes()).expect("ES256 signing");
        format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()))
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn issuer(host: &LaunchHost) -> String {
    format!("{}/launch/oidc", host.config().public_url)
}

// ---- relay clients ------------------------------------------------------------------------------

/// Every address a launch's team answers at: its own domain first when it has one.
pub fn origins(host: &LaunchHost, l: &Launch) -> Vec<String> {
    let shared = format!("https://{}", host.config().shared_host(&l.slug));
    match &l.address {
        store::Address::Custom { hostname } => vec![format!("https://{hostname}"), shared],
        store::Address::Shared => vec![shared],
    }
}

/// Where a team server's OpenID sign-in comes back to (`security/oidc.rs`).
/// A team server answering on loopback (trying it out on one machine) may also use plain http,
/// as OAuth allows for loopback redirects.
pub fn redirect_uris(host: &LaunchHost, l: &Launch) -> Vec<String> {
    let mut out = vec![];
    for o in origins(host, l) {
        out.push(format!("{o}/auth/google/callback"));
        let h = o.trim_start_matches("https://");
        if h.starts_with("127.0.0.1") || h.starts_with("localhost") || h.starts_with("[::1]") {
            out.push(format!("http://{h}/auth/google/callback"));
        }
    }
    out
}

/// A new relay client for `l`: its id, and its secret, which only the claim's answer carries.
pub fn issue_client(l: &mut Launch) -> (String, String) {
    let id = l.relay_client_id.clone().unwrap_or_else(|| format!("{CLIENT_PREFIX}{}", store::random_code(12)));
    let secret = format!("tangent_relay_{}", store::random_code(32));
    l.relay_client_id = Some(id.clone());
    l.relay_secret_hash = Some(hash_token(&secret));
    (id, secret)
}

/// The launch a team server authenticates as, from its client id and secret. A launch that
/// failed or was never claimed has no client.
fn client_launch(host: &LaunchHost, id: &str, secret: &str) -> Option<Launch> {
    if !id.starts_with(CLIENT_PREFIX) || secret.is_empty() {
        return None;
    }
    let l = host.store.with_conn(|c| store::by_relay_client(c, id)).ok().flatten()?;
    let ok = l.relay_secret_hash.as_deref().is_some_and(|h| constant_eq(h, &hash_token(secret))) && l.claimed_ms.is_some() && l.status != "failed";
    ok.then_some(l)
}

fn constant_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `Authorization: Basic base64(id:secret)` (each part form-encoded, as RFC 6749 says).
fn basic(headers: &HeaderMap) -> Option<(String, String)> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let b64 = raw.strip_prefix("Basic ").or_else(|| raw.strip_prefix("basic "))?;
    let decoded = String::from_utf8(STANDARD.decode(b64.trim()).ok()?).ok()?;
    let (id, secret) = decoded.split_once(':')?;
    let unq = |s: &str| serde_urlencoded::from_str::<Vec<(String, String)>>(&format!("v={s}")).ok().and_then(|v| v.into_iter().next()).map(|(_, v)| v);
    Some((unq(id)?, unq(secret)?))
}

// ---- the provider -------------------------------------------------------------------------------

async fn discovery(State(host): State<LaunchHost>) -> Response {
    let iss = issuer(&host);
    axum::Json(json!({
        "issuer": iss,
        "authorization_endpoint": format!("{iss}/authorize"),
        "token_endpoint": format!("{iss}/token"),
        "userinfo_endpoint": format!("{iss}/userinfo"),
        "jwks_uri": format!("{iss}/jwks"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code"],
        "subject_types_supported": ["pairwise"],
        "id_token_signing_alg_values_supported": ["ES256"],
        "scopes_supported": ["openid", "email", "profile"],
        "token_endpoint_auth_methods_supported": ["client_secret_post", "client_secret_basic"],
        "code_challenge_methods_supported": ["S256"],
        "claims_supported": ["sub", "email", "email_verified", "name", "nonce"],
    }))
    .into_response()
}

async fn jwks(State(host): State<LaunchHost>) -> Response {
    axum::Json(json!({ "keys": [host.setup.keys.jwk()] })).into_response()
}

fn plain_error(status: StatusCode, message: &str) -> Response {
    super::wizard::notice(status, "This sign-in can't go on", message)
}

/// `GET /launch/oidc/authorize`
async fn authorize(State(host): State<LaunchHost>, Query(q): Query<HashMap<String, String>>) -> Response {
    let p = |k: &str| q.get(k).map(String::as_str).unwrap_or("");
    let Some(l) = host.store.with_conn(|c| store::by_relay_client(c, p("client_id"))).ok().flatten().filter(|l| l.claimed_ms.is_some() && l.status != "failed") else {
        return plain_error(StatusCode::BAD_REQUEST, "This team server isn't one this launch host started. Sign in with email instead.");
    };
    let redirect = p("redirect_uri");
    if !redirect_uris(&host, &l).iter().any(|r| r == redirect) {
        return plain_error(StatusCode::BAD_REQUEST, "This sign-in was sent from an address the team server doesn't answer at.");
    }
    let back = |error: &str| {
        let q = serde_urlencoded::to_string([("error", error), ("state", p("state")), ("iss", issuer(&host).as_str())]).unwrap_or_default();
        Redirect::to(&format!("{redirect}?{q}")).into_response()
    };
    if p("response_type") != "code" {
        return back("unsupported_response_type");
    }
    if p("code_challenge").is_empty() || p("code_challenge_method") != "S256" || p("nonce").is_empty() {
        return back("invalid_request");
    }
    if !p("scope").split_whitespace().any(|s| s == "openid") {
        return back("invalid_scope");
    }
    let data = json!({ "client_id": p("client_id"), "redirect_uri": redirect, "state": p("state"), "nonce": p("nonce"), "challenge": p("code_challenge") });
    super::wizard::begin_google(&host, "relay", data, RELAY_SCOPES, false, None).await
}

/// After Google confirmed who signed in: a code for the team server, and back to it.
pub(crate) fn finish(host: &LaunchHost, data: &Json, email: &str, name: &str, google_sub: &str) -> Response {
    let s = |k: &str| data[k].as_str().unwrap_or_default().to_string();
    let (client, redirect, state) = (s("client_id"), s("redirect_uri"), s("state"));
    let code = format!("tangent_rc_{}", store::random_code(24));
    // A subject of this team's own: the same person is another `sub` on another team server.
    let subject = hex(&Sha256::digest(format!("{client}:{google_sub}").as_bytes()))[..32].to_string();
    let now = host.store.now_ms();
    let saved = host.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute("DELETE FROM launch_relay_codes WHERE expires_ms < ?1", [now])?;
        c.execute(
            "INSERT INTO launch_relay_codes (code_hash, kind, client_id, redirect_uri, challenge, nonce, email, name, subject, expires_ms) VALUES (?1, 'code', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![hash_token(&code), client, redirect, s("challenge"), s("nonce"), email, name, subject, now + CODE_TTL_MS],
        )?;
        let launch: Option<String> = c.query_row("SELECT id FROM launches WHERE relay_client_id = ?1", [&client], |r| r.get(0)).optional()?;
        crate::audit::log(c, &crate::audit::Origin::default(), now, "launch.relay_signin", None, launch.as_deref().map(|id| ("launch", id)), json!({ "email": email }))
    });
    if saved.is_err() {
        return plain_error(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong here. Try again in a minute.");
    }
    let q = serde_urlencoded::to_string([("code", code.as_str()), ("state", state.as_str()), ("iss", issuer(host).as_str())]).unwrap_or_default();
    Redirect::to(&format!("{redirect}?{q}")).into_response()
}

fn token_error(status: StatusCode, error: &str) -> Response {
    let mut res = (status, axum::Json(json!({ "error": error }))).into_response();
    res.headers_mut().insert(header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    res
}

/// `POST /launch/oidc/token`
async fn token(State(host): State<LaunchHost>, headers: HeaderMap, body: Bytes) -> Response {
    let form: HashMap<String, String> = serde_urlencoded::from_bytes(&body).unwrap_or_default();
    let f = |k: &str| form.get(k).map(String::as_str).unwrap_or("");
    let (id, secret) = basic(&headers).unwrap_or_else(|| (f("client_id").to_string(), f("client_secret").to_string()));
    let Some(l) = client_launch(&host, &id, &secret) else { return token_error(StatusCode::UNAUTHORIZED, "invalid_client") };
    if f("grant_type") != "authorization_code" {
        return token_error(StatusCode::BAD_REQUEST, "unsupported_grant_type");
    }
    let now = host.store.now_ms();
    type Row = (String, String, String, String, String, String, String);
    let row: Option<Row> = host
        .store
        .with_conn(|c| {
            c.query_row(
                "DELETE FROM launch_relay_codes WHERE code_hash = ?1 AND kind = 'code' AND expires_ms > ?2 RETURNING client_id, redirect_uri, challenge, nonce, email, name, subject",
                params![hash_token(f("code")), now],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
            )
            .optional()
        })
        .ok()
        .flatten();
    let Some((client, redirect, challenge, nonce, email, name, subject)) = row else { return token_error(StatusCode::BAD_REQUEST, "invalid_grant") };
    let pkce = URL_SAFE_NO_PAD.encode(Sha256::digest(f("code_verifier").as_bytes()));
    if client != id || redirect != f("redirect_uri") || !constant_eq(&pkce, &challenge) {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    let now_s = now / 1000;
    let claims = json!({ "iss": issuer(&host), "aud": id, "sub": subject, "email": email, "email_verified": true, "name": name, "nonce": nonce, "iat": now_s, "exp": now_s + ID_TOKEN_TTL_S });
    let access = format!("tangent_ra_{}", store::random_code(24));
    let saved = host.store.with_conn(|c| {
        c.execute(
            "INSERT INTO launch_relay_codes (code_hash, kind, client_id, email, name, subject, expires_ms) VALUES (?1, 'access', ?2, ?3, ?4, ?5, ?6)",
            params![hash_token(&access), id, email, name, subject, now + ACCESS_TTL_MS],
        )
    });
    if saved.is_err() {
        return token_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error");
    }
    let _ = l;
    let mut res = axum::Json(json!({ "access_token": access, "token_type": "Bearer", "expires_in": ACCESS_TTL_MS / 1000, "id_token": host.setup.keys.sign_jwt(&claims), "scope": RELAY_SCOPES })).into_response();
    res.headers_mut().insert(header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    res
}

/// `GET /launch/oidc/userinfo`
async fn userinfo(State(host): State<LaunchHost>, headers: HeaderMap) -> Response {
    let token = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    let now = host.store.now_ms();
    let row: Option<(String, String, String)> = host
        .store
        .with_conn(|c| {
            c.query_row("SELECT email, name, subject FROM launch_relay_codes WHERE code_hash = ?1 AND kind = 'access' AND expires_ms > ?2", params![hash_token(token), now], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()
        })
        .ok()
        .flatten();
    match row {
        Some((email, name, sub)) => axum::Json(json!({ "sub": sub, "email": email, "email_verified": true, "name": name })).into_response(),
        None => token_error(StatusCode::UNAUTHORIZED, "invalid_token"),
    }
}

// ---- mail -----------------------------------------------------------------------------------------

/// `POST /api/launch/relay/mail` `{to, subject, text, reply_to?}`
async fn relay_mail(State(host): State<LaunchHost>, headers: HeaderMap, body: Bytes) -> Response {
    let refuse = |status: StatusCode, message: &str| (status, axum::Json(json!({ "error": { "message": message } }))).into_response();
    let Some((id, secret)) = basic(&headers) else { return refuse(StatusCode::UNAUTHORIZED, "unknown team server") };
    let Some(l) = client_launch(&host, &id, &secret) else { return refuse(StatusCode::UNAUTHORIZED, "unknown team server") };
    // "As a link" still relays mail: email sign-in codes have to reach people either way.
    if !host.take(&format!("mail:{id}"), 200, 60 * 60 * 1000) {
        return refuse(StatusCode::TOO_MANY_REQUESTS, "too much mail this hour");
    }
    let input: Json = serde_json::from_slice(&body).unwrap_or(Json::Null);
    let s = |k: &str| input[k].as_str().map(str::trim).unwrap_or_default().to_string();
    let (to, subject, text) = (s("to"), s("subject"), input["text"].as_str().unwrap_or_default().to_string());
    let Some(to) = crate::auth::normalize_email(&to) else { return refuse(StatusCode::BAD_REQUEST, "invalid mail") };
    if subject.is_empty() || subject.len() > 300 || text.len() > 50_000 {
        return refuse(StatusCode::BAD_REQUEST, "invalid mail");
    }
    let reply_to = crate::auth::normalize_email(&s("reply_to")).unwrap_or_else(|| l.owner_email.clone());
    if l.invites == "google"
        && let Some(token) = super::google::token_for(&host, &l.owner_email, super::google::GMAIL_SCOPE).await
    {
        return match super::google::send_gmail(&host, &token, &to, &subject, &text, Some(&reply_to)).await {
            Ok(()) => axum::Json(json!({ "sent": "gmail" })).into_response(),
            Err(e) => refuse(StatusCode::BAD_GATEWAY, &format!("Gmail did not take the mail ({})", e.status_only())),
        };
    }
    let email = crate::auth::Email { to, subject, body: text };
    match host.setup.mailer.send_as(&email, &format!("{} on Tangent", l.team_name), Some(&reply_to)).await {
        Ok(()) => axum::Json(json!({ "sent": "launch" })).into_response(),
        Err(_) => refuse(StatusCode::BAD_GATEWAY, "the launch host could not send the mail"),
    }
}

pub fn routes() -> Router<LaunchHost> {
    Router::new()
        .route("/launch/oidc/.well-known/openid-configuration", get(discovery))
        .route("/launch/oidc/jwks", get(jwks))
        .route("/launch/oidc/authorize", get(authorize))
        .route("/launch/oidc/token", post(token))
        .route("/launch/oidc/userinfo", get(userinfo))
        .route("/api/launch/relay/mail", post(relay_mail))
}
