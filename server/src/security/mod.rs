//! Sign-in methods and session security (docs/security.md):
//!
//! - `sessions`: every sign-in is a session with its device, address, client and last use;
//!   people list and revoke theirs, signing out ends all of them, and idle ones lapse after
//!   30 days (SEC-07, SEC-08, SEC-09).
//! - `allowlist`: admins limit all client access to listed addresses and CIDR ranges (SEC-05).
//! - `passkeys` and `webauthn`: several passkeys per account, sign-in without a password (SEC-03).
//! - `oidc`: sign in with Google through the OpenID Connect authorization code flow (SEC-02).
//! - `tls`: built-in HTTPS from a certificate and key on disk; `encryption`: an opt-in
//!   SQLCipher build that encrypts the database at rest (SEC-21).

pub mod allowlist;
pub mod cbor;
pub mod encryption;
pub mod oidc;
pub mod passkeys;
pub mod sessions;
pub mod tls;
pub mod webauthn;

use crate::auth::AuthState;
use axum::Router;
use rusqlite::Connection;

/// Tables and columns for everything in this module. Runs on every `Store::open`.
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    sessions::migrate(conn)?;
    allowlist::migrate(conn)?;
    passkeys::migrate(conn)?;
    oidc::migrate(conn)?;
    Ok(())
}

/// The routes, merged into the auth router (`auth::router_shared`).
pub(crate) fn routes() -> Router<AuthState> {
    sessions::routes().merge(allowlist::routes()).merge(passkeys::routes()).merge(oidc::routes())
}

/// Pages whose result is bound to the server's public address (a passkey's origin, the Google
/// sign-in cookie) send a browser that reached them by another address (the app's typed
/// `http://127.0.0.1:7878`) to the same path on `TANGENT_PUBLIC_URL` first.
///
/// Behind a reverse proxy that rewrites `Host`, the address the browser used is the proxy's
/// `X-Forwarded-Host` (and `X-Forwarded-Proto`), believed only from a trusted proxy
/// (`audit::stamp_peer`). A request is never sent to its own address.
pub(crate) fn on_public_host(st: &AuthState, headers: &axum::http::HeaderMap, path: &str) -> Option<axum::response::Response> {
    let base = st.config.public_url.as_deref()?;
    let (scheme, rest) = base.split_once("://")?;
    let want = rest.split('/').next().unwrap_or_default().to_ascii_lowercase();
    let header = |k: &str| headers.get(k).and_then(|h| h.to_str().ok()).map(|h| h.trim().to_ascii_lowercase()).filter(|h| !h.is_empty());
    let host = header(crate::audit::FORWARDED_HOST).or_else(|| header(axum::http::header::HOST.as_str()))?;
    // `example.com:443` over https is `example.com`.
    let default_port = |h: &str, scheme: &str| match scheme {
        "https" => h.strip_suffix(":443").unwrap_or(h).to_string(),
        _ => h.strip_suffix(":80").unwrap_or(h).to_string(),
    };
    let proto = header(crate::audit::FORWARDED_PROTO).unwrap_or_else(|| scheme.to_ascii_lowercase());
    if default_port(&host, &proto) == default_port(&want, scheme) {
        return None;
    }
    let target = format!("{base}{path}");
    if target.eq_ignore_ascii_case(&format!("{proto}://{host}{path}")) {
        return None;
    }
    let mut res = axum::response::IntoResponse::into_response(axum::http::StatusCode::SEE_OTHER);
    if let Ok(v) = axum::http::HeaderValue::from_str(&target) {
        res.headers_mut().insert(axum::http::header::LOCATION, v);
    }
    Some(res)
}

/// The sign-in methods this server offers, for the apps' connect screen.
pub(crate) async fn methods(axum::extract::State(st): axum::extract::State<AuthState>) -> axum::response::Response {
    let mut out = serde_json::json!({
        "email": true,
        "google": st.config.google.is_some(),
        "passkey": true,
        "passkey_page": "/auth/passkey",
        "google_start": st.config.google.as_ref().map(|_| "/auth/google/start"),
    });
    // Where "On a server of its own" opens the launch wizard (launch/).
    if let Some(url) = &st.config.launcher_url {
        out["launch_url"] = serde_json::json!(format!("{url}/launch"));
    }
    // SEC-11: single sign-on, listed while SAML is on (identity/saml.rs).
    if st.store.with_conn(crate::identity::settings).map(|s| s.saml_enabled).unwrap_or(false) {
        out["saml"] = serde_json::json!(true);
        out["saml_start"] = serde_json::json!("/auth/saml");
    }
    crate::auth::reply(axum::http::StatusCode::OK, out)
}
