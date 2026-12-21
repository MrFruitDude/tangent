//! Google sign-in (SEC-02) through the OpenID Connect authorization code flow with PKCE.
//!
//! Set `TANGENT_GOOGLE_CLIENT_ID` and `TANGENT_GOOGLE_CLIENT_SECRET` from a Google Cloud OAuth
//! client of type "Web application" whose authorized redirect URI is
//! `<TANGENT_PUBLIC_URL>/auth/google/callback`. `TANGENT_GOOGLE_ISSUER` (default
//! `https://accounts.google.com`) points the same flow at another OpenID provider.
//!
//! 1. `GET /auth/google/start` stores a state, nonce and PKCE verifier, ties them to this
//!    browser with a 10-minute HttpOnly cookie and redirects to Google's consent screen.
//! 2. Google redirects to `GET /auth/google/callback?code&state`. The server checks the state
//!    and cookie, trades the code (with the verifier and client secret) for an ID token,
//!    verifies the token's RS256 signature against the provider's published keys, and checks
//!    issuer, audience, expiry, nonce and that Google verified the email address.
//! 3. The active person with that email gets a new session (label `google`), shown once on a
//!    page with an **Open in Tangent** (`tangent://connect`) button, like the email link page.
//!
//! Only people who already have an account sign in this way; nobody is created.

use crate::auth::pages::{escape, page};
use crate::auth::{AuthState, connect_url, insert_token, internal, secret};
use crate::store::hash_token;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const TTL_MS: i64 = 10 * 60 * 1000;
const COOKIE: &str = "tangent_google";
const COOKIE_PATH: &str = "/auth/google";
pub const GOOGLE_ISSUER: &str = "https://accounts.google.com";

/// An OpenID Connect client (Google by default).
#[derive(Clone, Debug)]
pub struct GoogleConfig {
    pub client_id: String,
    pub client_secret: String,
    pub issuer: String,
}

impl GoogleConfig {
    pub fn new(client_id: &str, client_secret: &str, issuer: &str) -> Self {
        GoogleConfig { client_id: client_id.into(), client_secret: client_secret.into(), issuer: issuer.trim_end_matches('/').into() }
    }

    pub fn from_env() -> Option<Self> {
        let get = |k: &str| std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        Some(GoogleConfig::new(&get("TANGENT_GOOGLE_CLIENT_ID")?, &get("TANGENT_GOOGLE_CLIENT_SECRET")?, &get("TANGENT_GOOGLE_ISSUER").unwrap_or_else(|| GOOGLE_ISSUER.into())))
    }

    /// Issuers this provider's tokens may name (Google also uses the bare host).
    fn issuer_ok(&self, iss: &str) -> bool {
        iss.trim_end_matches('/') == self.issuer || (self.issuer == GOOGLE_ISSUER && iss == "accounts.google.com")
    }
}

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS oidc_logins (
           state_hash TEXT PRIMARY KEY,
           browser_hash TEXT NOT NULL,
           nonce TEXT NOT NULL,
           verifier TEXT NOT NULL,
           expires_ms INTEGER NOT NULL
         );",
    )
}

fn callback_url(st: &AuthState) -> String {
    format!("{}/auth/google/callback", st.config.trusted_base())
}

fn secure_flag(st: &AuthState) -> &'static str {
    if st.config.trusted_base().starts_with("https://") { "; Secure" } else { "" }
}

fn notice(st: &AuthState, status: StatusCode, title: &str, message: &str) -> Response {
    let body = format!("<h1>{}</h1><p class=\"lede\">{}</p>", escape(title), escape(message));
    page(status, title, &st.config.server_name, &body, None)
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(15)).build().map_err(|e| e.to_string())
}

/// The provider's endpoints from its discovery document.
struct Discovery {
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
}

async fn discover(g: &GoogleConfig) -> Result<Discovery, String> {
    let url = format!("{}/.well-known/openid-configuration", g.issuer);
    let res = client()?.get(&url).send().await.map_err(|e| format!("could not reach the sign-in provider: {e}"))?;
    let doc = json_of(res).await?;
    let s = |k: &str| doc[k].as_str().map(str::to_string).ok_or_else(|| format!("the provider's discovery document has no {k}"));
    Ok(Discovery { authorization_endpoint: s("authorization_endpoint")?, token_endpoint: s("token_endpoint")?, jwks_uri: s("jwks_uri")? })
}

async fn json_of(res: reqwest::Response) -> Result<Json, String> {
    let text = res.text().await.map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|_| "the sign-in provider sent something that isn't JSON".to_string())
}

fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// `GET /auth/google/start`
async fn start(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    if let Some(r) = super::on_public_host(&st, &headers, "/auth/google/start") {
        return r;
    }
    let Some(g) = st.config.google.clone() else {
        return notice(&st, StatusCode::NOT_FOUND, "Google sign-in isn't set up", "This server doesn't offer Google sign-in. Sign in with email instead.");
    };
    let d = match discover(&g).await {
        Ok(d) => d,
        Err(e) => return notice(&st, StatusCode::BAD_GATEWAY, "Couldn't reach Google", &e),
    };
    let (state, browser, nonce, verifier) = (secret("gst_"), secret("gbr_"), secret("gno_"), format!("{}{}", secret("gpv_"), secret("")));
    let now = st.store.now_ms();
    let saved = st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute("DELETE FROM oidc_logins WHERE expires_ms < ?1", [now])?;
        c.execute(
            "INSERT INTO oidc_logins (state_hash, browser_hash, nonce, verifier, expires_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![hash_token(&state), hash_token(&browser), nonce, verifier, now + TTL_MS],
        )?;
        Ok(())
    });
    if let Err(e) = saved {
        return internal(e);
    }
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
    let query = serde_urlencoded::to_string([
        ("response_type", "code"),
        ("client_id", g.client_id.as_str()),
        ("redirect_uri", &callback_url(&st)),
        ("scope", "openid email profile"),
        ("state", &state),
        ("nonce", &nonce),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("prompt", "select_account"),
    ])
    .unwrap_or_default();
    let sep = if d.authorization_endpoint.contains('?') { '&' } else { '?' };
    let location = format!("{}{sep}{query}", d.authorization_endpoint);
    let mut res = StatusCode::SEE_OTHER.into_response();
    let h = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&location) {
        h.insert(header::LOCATION, v);
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    if let Ok(v) = HeaderValue::from_str(&format!("{COOKIE}={browser}; Path={COOKIE_PATH}; HttpOnly; SameSite=Lax; Max-Age={}{}", TTL_MS / 1000, secure_flag(&st))) {
        h.append(header::SET_COOKIE, v);
    }
    res
}

fn browser_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(&format!("{COOKIE}=")).map(str::to_string))
        .filter(|v| !v.is_empty())
}

/// Verify an ID token's signature against the provider's keys and its claims; the claims.
pub fn verify_id_token(g: &GoogleConfig, jwks: &Json, id_token: &str, nonce: &str, now_s: i64) -> Result<Json, String> {
    let parts: Vec<&str> = id_token.split('.').collect();
    let [h, p, s] = parts.as_slice() else { return Err("the ID token is not a JWT".into()) };
    let dec = |x: &str| URL_SAFE_NO_PAD.decode(x.trim_end_matches('=')).map_err(|_| "the ID token is not base64url".to_string());
    let header: Json = serde_json::from_slice(&dec(h)?).map_err(|_| "bad ID token header")?;
    let claims: Json = serde_json::from_slice(&dec(p)?).map_err(|_| "bad ID token claims")?;
    let sig = dec(s)?;
    let kid = header["kid"].as_str();
    let keys = jwks["keys"].as_array().ok_or("the provider published no keys")?;
    let signed = format!("{h}.{p}");
    match header["alg"].as_str() {
        Some("RS256") => {
            let key = keys
                .iter()
                .find(|k| k["kty"] == "RSA" && (kid.is_none() || k["kid"].as_str() == kid))
                .ok_or("no published key matches the ID token")?;
            let n = dec(key["n"].as_str().unwrap_or_default())?;
            let e = dec(key["e"].as_str().unwrap_or_default())?;
            ring::signature::RsaPublicKeyComponents { n: &n, e: &e }
                .verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &sig)
                .map_err(|_| "the ID token's signature does not verify")?;
        }
        // ES256 (P-256): what a Tangent launch host's sign-in relay signs with (launch/relay.rs).
        Some("ES256") => {
            let key = keys
                .iter()
                .find(|k| k["kty"] == "EC" && k["crv"] == "P-256" && (kid.is_none() || k["kid"].as_str() == kid))
                .ok_or("no published key matches the ID token")?;
            let (x, y) = (dec(key["x"].as_str().unwrap_or_default())?, dec(key["y"].as_str().unwrap_or_default())?);
            if x.len() != 32 || y.len() != 32 {
                return Err("the provider published a malformed key".into());
            }
            let mut point = vec![4u8];
            point.extend(x);
            point.extend(y);
            ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, point)
                .verify(signed.as_bytes(), &sig)
                .map_err(|_| "the ID token's signature does not verify")?;
        }
        _ => return Err("the ID token is not signed with RS256 or ES256".into()),
    }
    if !claims["iss"].as_str().is_some_and(|i| g.issuer_ok(i)) {
        return Err("the ID token comes from another issuer".into());
    }
    let aud_ok = match &claims["aud"] {
        Json::String(a) => a == &g.client_id,
        Json::Array(a) => a.iter().any(|x| x.as_str() == Some(&g.client_id)),
        _ => false,
    };
    if !aud_ok {
        return Err("the ID token is for another client".into());
    }
    if claims["exp"].as_i64().is_none_or(|exp| exp + 60 < now_s) {
        return Err("the ID token has expired".into());
    }
    if claims["iat"].as_i64().is_some_and(|iat| iat > now_s + 300) {
        return Err("the ID token was issued in the future".into());
    }
    if claims["nonce"].as_str() != Some(nonce) {
        return Err("the ID token's nonce does not match this sign-in".into());
    }
    let verified = matches!(&claims["email_verified"], Json::Bool(true)) || claims["email_verified"] == "true";
    if claims["email"].as_str().is_none() || !verified {
        return Err("Google did not confirm an email address for this account".into());
    }
    Ok(claims)
}

async fn exchange(g: &GoogleConfig, d: &Discovery, code: &str, redirect: &str, verifier: &str) -> Result<(String, Json), String> {
    let c = client()?;
    let form = serde_urlencoded::to_string([
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect),
        ("client_id", g.client_id.as_str()),
        ("client_secret", g.client_secret.as_str()),
        ("code_verifier", verifier),
    ])
    .map_err(|e| e.to_string())?;
    let res = c.post(&d.token_endpoint).header("content-type", "application/x-www-form-urlencoded").header("accept", "application/json").body(form).send().await.map_err(|e| e.to_string())?;
    let status = res.status();
    let body = json_of(res).await?;
    let Some(id_token) = body["id_token"].as_str() else {
        return Err(format!("the provider refused the sign-in ({status}: {})", body["error"].as_str().unwrap_or("no ID token")));
    };
    let jwks = json_of(c.get(&d.jwks_uri).send().await.map_err(|e| e.to_string())?).await?;
    Ok((id_token.to_string(), jwks))
}

/// `GET /auth/google/callback?code&state`
async fn callback(State(st): State<AuthState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let clear = format!("{COOKIE}=; Path={COOKIE_PATH}; HttpOnly; SameSite=Lax; Max-Age=0{}", secure_flag(&st));
    let out = finish(&st, &headers, &q).await;
    let mut res = out;
    if let Ok(v) = HeaderValue::from_str(&clear) {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    res
}

async fn finish(st: &AuthState, headers: &HeaderMap, q: &HashMap<String, String>) -> Response {
    let Some(g) = st.config.google.clone() else {
        return notice(st, StatusCode::NOT_FOUND, "Google sign-in isn't set up", "This server doesn't offer Google sign-in. Sign in with email instead.");
    };
    if q.contains_key("error") {
        return notice(st, StatusCode::BAD_REQUEST, "Google sign-in was cancelled", "Nothing changed. Start again from Tangent, or sign in with email.");
    }
    let state = q.get("state").cloned().unwrap_or_default();
    let browser = browser_cookie(headers).map(|b| hash_token(&b)).unwrap_or_default();
    let now = st.store.now_ms();
    let claimed = st.store.with_conn(|c| {
        c.query_row(
            "DELETE FROM oidc_logins WHERE state_hash = ?1 AND browser_hash = ?2 AND expires_ms > ?3 RETURNING nonce, verifier",
            params![hash_token(&state), browser, now],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
    });
    let (nonce, verifier) = match claimed {
        Ok(Some(v)) => v,
        Ok(None) => {
            return notice(st, StatusCode::BAD_REQUEST, "This sign-in can't be finished", "It expired, was already used, or was started in another browser. Start again from Tangent.");
        }
        Err(e) => return internal(e),
    };
    let d = match discover(&g).await {
        Ok(d) => d,
        Err(e) => return notice(st, StatusCode::BAD_GATEWAY, "Couldn't reach Google", &e),
    };
    let claims = match exchange(&g, &d, q.get("code").map(String::as_str).unwrap_or_default(), &callback_url(st), &verifier).await {
        Ok((id_token, jwks)) => verify_id_token(&g, &jwks, &id_token, &nonce, now / 1000),
        Err(e) => Err(e),
    };
    let claims = match claims {
        Ok(c) => c,
        Err(e) => {
            tracing::info!("Google sign-in refused: {e}");
            return notice(st, StatusCode::UNAUTHORIZED, "Couldn't sign in with Google", &format!("{e}. Start again, or sign in with email."));
        }
    };
    let email = claims["email"].as_str().unwrap_or_default().trim().to_lowercase();
    let ts = crate::time::format_ts(now);
    let origin = crate::audit::Origin::from_headers(headers);
    let minted = st.store.with_conn(|c| -> rusqlite::Result<Option<(String, String)>> {
        let tx = c.unchecked_transaction()?;
        let user: Option<String> =
            tx.query_row("SELECT id FROM users WHERE lower(email) = ?1 AND kind = 'person' AND active = 1 ORDER BY created_at LIMIT 1", [&email], |r| r.get(0)).optional()?;
        // Someone at an approved domain joins as a member, as with an emailed join code
        // (workspace.rs); an address with an account or an invite never joins this way.
        let user = match user {
            Some(u) => u,
            None if crate::workspace::may_join(&tx, &email, now)? && crate::workspace::domain_allows(&tx, &email, now)? => {
                crate::identity::policy::check_new(&tx, &email, "member", "google")?;
                crate::workspace::join_member(&tx, &origin, now, &email, claims["name"].as_str(), "google")?
            }
            None => return Ok(None),
        };
        crate::identity::policy::check(&tx, &user, "google")?;
        let token = insert_token(&tx, &user, "google", &ts)?;
        crate::audit::log(&tx, &origin, now, "auth.signin", Some(&user), Some(("user", &user)), json!({ "method": "google" }))?;
        tx.commit()?;
        Ok(Some((user, token)))
    });
    let token = match minted {
        Ok(Some((_, t))) => t,
        Ok(None) => {
            return notice(
                st,
                StatusCode::FORBIDDEN,
                "No account uses this address",
                &format!("No one on {} signs in as {email}. Ask a workspace admin to invite you, or sign in with the address you were invited with.", st.config.server_name),
            );
        }
        Err(e) => {
            if let rusqlite::Error::ToSqlConversionFailure(inner) = &e
                && let Some(r) = inner.downcast_ref::<crate::identity::policy::Refused>()
            {
                return notice(st, StatusCode::FORBIDDEN, "This sign-in method isn't allowed", &r.0);
            }
            return internal(e);
        }
    };
    let server = st.config.base_for(headers);
    let link = connect_url(&server, &token);
    let body = format!(
        r#"<section class="done">
<h1>You're signed in</h1>
<p class="lede">Signed in with Google as <strong>{email}</strong>. Open Tangent with the button below, or add this server in the app by hand.</p>
<a id="open" class="primary" href="{link}">Open in Tangent</a>
<div class="key"><div><span>Server</span><code>{server}</code></div><div><span>Token</span><code>{token}</code></div></div>
<p class="note">This token is shown once and signs you in, so keep it private.</p>
</section>"#,
        email = escape(&email),
        link = escape(&link),
        server = escape(&server),
        token = escape(&token),
    );
    page(StatusCode::OK, &format!("Signed in to {}", st.config.server_name), &st.config.server_name, &body, None)
}

pub(crate) fn routes() -> Router<AuthState> {
    Router::new().route("/auth/google/start", get(start)).route("/auth/google/callback", get(callback))
}
