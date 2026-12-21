//! Which sign-in methods a person may use (SEC-04, and SAML's rules for claimed domains).
//!
//! In order:
//! 1. Owners, the workspace's highest role, sign in with any method, so a wrong setting can
//!    always be fixed.
//! 2. Guests invited directly (not provisioned by SCIM) are outside every restriction; guests
//!    SCIM provisioned sign in only with single sign-on.
//! 3. While SAML is on, people whose email domain is claimed and tied to an identity provider
//!    sign in only with SAML. Everyone else uses the other methods only when the admin allows
//!    other domains.
//! 4. The workspace's allowed methods (email, Google, passkey, SAML).
//!
//! Turning a restriction on doesn't end anyone's sessions; it applies to the next sign-in.

use super::{domain_of, domains, settings};
use crate::auth::reply;
use axum::http::StatusCode;
use axum::response::Response;
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;

pub const CODE: &str = "login_method_not_allowed";
/// Marks a refusal carried as a plain message (passkey sign-in's error string).
pub const PREFIX: &str = "\u{1}login_method:";

fn label(method: &str) -> &str {
    match method {
        "email" => "an emailed code or link",
        "google" => "Google",
        "passkey" => "a passkey",
        "saml" => "single sign-on",
        other => other,
    }
}

/// Why someone with this email, role and SCIM link may not sign in with `method`; `None` when
/// they may.
pub fn refusal_for(conn: &Connection, email: &str, role: &str, scim_linked: bool, method: &str) -> rusqlite::Result<Option<String>> {
    if role == "owner" {
        return Ok(None);
    }
    if role == "guest" && !scim_linked {
        return Ok(None);
    }
    let s = settings(conn)?;
    if role == "guest" && method != "saml" {
        return Ok(Some("Guests your identity provider manages sign in with single sign-on.".into()));
    }
    let domain = domain_of(email);
    let sso_domain = s.saml_enabled && domains::sso_idp(conn, &domain)?.is_some();
    if method == "saml" {
        if !s.saml_enabled {
            return Ok(Some("Single sign-on isn't turned on for this workspace.".into()));
        }
    } else if sso_domain {
        return Ok(Some(format!("People at {domain} sign in with single sign-on. Choose Continue with single sign-on instead.")));
    } else if s.saml_enabled && !s.allow_other_domains {
        return Ok(Some("This workspace accepts single sign-on only. Choose Continue with single sign-on instead.".into()));
    }
    if !s.methods.allows(method) {
        return Ok(Some(format!("This workspace doesn't allow signing in with {}. Use another sign-in method.", label(method))));
    }
    Ok(None)
}

/// `refusal_for` an existing person.
pub fn refusal(conn: &Connection, user_id: &str, method: &str) -> rusqlite::Result<Option<String>> {
    let row: Option<(Option<String>, String)> = conn.query_row("SELECT email, role FROM users WHERE id = ?1", [user_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((email, role)) = row else { return Ok(None) };
    let linked: i64 = conn.query_row("SELECT COUNT(*) FROM scim_users WHERE user_id = ?1", [user_id], |r| r.get(0))?;
    refusal_for(conn, email.as_deref().unwrap_or(""), &role, linked > 0, method)
}

/// 403 with `error.code: "login_method_not_allowed"`.
pub fn refused(message: &str) -> Response {
    reply(StatusCode::FORBIDDEN, json!({ "error": { "message": message, "code": CODE } }))
}

/// A refusal carried through a transaction closure that returns `rusqlite::Result`.
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// Fail the surrounding transaction when `user_id` may not use `method`; the caller turns the
/// error back into a 403 with `as_refusal`.
pub fn check(conn: &Connection, user_id: &str, method: &str) -> rusqlite::Result<()> {
    match refusal(conn, user_id, method)? {
        Some(m) => Err(rusqlite::Error::ToSqlConversionFailure(Box::new(Refused(m)))),
        None => Ok(()),
    }
}

/// `check` for someone about to be created (an invite or a join), by email and role.
pub fn check_new(conn: &Connection, email: &str, role: &str, method: &str) -> rusqlite::Result<()> {
    match refusal_for(conn, email, role, false, method)? {
        Some(m) => Err(rusqlite::Error::ToSqlConversionFailure(Box::new(Refused(m)))),
        None => Ok(()),
    }
}

/// The 403 for an error `check` raised, if it is one.
pub fn as_refusal(e: &rusqlite::Error) -> Option<Response> {
    match e {
        rusqlite::Error::ToSqlConversionFailure(inner) => inner.downcast_ref::<Refused>().map(|r| refused(&r.0)),
        _ => None,
    }
}

/// `as_refusal` through an `anyhow::Error` (`Store::write_internal`).
pub fn as_refusal_any(e: &anyhow::Error) -> Option<Response> {
    e.downcast_ref::<rusqlite::Error>().and_then(as_refusal)
}
