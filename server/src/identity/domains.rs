//! Domain claiming (SEC-12): an owner adds an email domain, publishes the TXT record Tangent
//! shows at that domain, and verifies it. A claimed domain can be tied to an identity provider:
//! while SAML is on, its people sign in through that provider, and only that provider may sign
//! in or create accounts for its addresses.
//!
//! | Endpoint (owners, MEM-07) | |
//! | --- | --- |
//! | `POST /api/identity/domains` `{domain, idp_id?}` | Add a domain; answers its TXT record. |
//! | `PATCH /api/identity/domains/{domain}` `{idp_id}` | Tie it to an identity provider (or `null`). |
//! | `POST /api/identity/domains/{domain}/verify` | Look the TXT record up now. |
//! | `DELETE /api/identity/domains/{domain}` | Remove the claim. |

use super::{AuthState, base, describe, normalize_domain, now_ts};
use crate::audit::{self, Origin};
use crate::auth::{error, internal, json_body, reply};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{patch, post};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

pub const RECORD_PREFIX: &str = "tangent-domain-verification=";

pub(crate) fn routes() -> Router<AuthState> {
    Router::new()
        .route("/api/identity/domains", post(add))
        .route("/api/identity/domains/{domain}", patch(update).delete(remove))
        .route("/api/identity/domains/{domain}/verify", post(verify))
}

pub fn list(c: &Connection) -> rusqlite::Result<Json> {
    let rows: Vec<Json> = c
        .prepare("SELECT domain, idp_id, token, verified_at, checked_at, check_error, created_at FROM identity_domains ORDER BY domain")?
        .query_map([], |r| {
            let domain: String = r.get(0)?;
            let token: String = r.get(2)?;
            let verified: Option<String> = r.get(3)?;
            Ok(json!({
                "domain": domain,
                "idp_id": r.get::<_, Option<String>>(1)?,
                "verified": verified.is_some(),
                "verified_at": verified,
                "checked_at": r.get::<_, Option<String>>(4)?,
                "check_error": r.get::<_, Option<String>>(5)?,
                "created_at": r.get::<_, String>(6)?,
                "record": { "type": "TXT", "name": domain, "value": format!("{RECORD_PREFIX}{token}") },
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Json::Array(rows))
}

/// The identity provider that signs in people at `domain`, when the domain is claimed
/// (verified) and tied to one.
pub fn sso_idp(c: &Connection, domain: &str) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT d.idp_id FROM identity_domains d JOIN identity_providers p ON p.id = d.idp_id WHERE d.domain = ?1 AND d.verified_at IS NOT NULL",
        [domain.to_ascii_lowercase()],
        |r| r.get(0),
    )
    .optional()
}

/// Whether `domain` is claimed (verified), with or without an identity provider.
pub fn is_claimed(c: &Connection, domain: &str) -> rusqlite::Result<bool> {
    c.query_row("SELECT COUNT(*) FROM identity_domains WHERE domain = ?1 AND verified_at IS NOT NULL", [domain.to_ascii_lowercase()], |r| r.get::<_, i64>(0)).map(|n| n > 0)
}

fn answer(st: &AuthState, headers: &HeaderMap, actor: &str, kind: Option<(&str, Json)>) -> Response {
    let origin = Origin::from_headers(headers);
    let (now, _) = now_ts(st);
    let base = base(st);
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        if let Some((k, data)) = kind {
            let domain = data["domain"].as_str().unwrap_or_default().to_string();
            audit::log(c, &origin, now, k, Some(actor), Some(("domain", &domain)), data)?;
        }
        describe(c, &base)
    });
    match out {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

fn idp_exists(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    c.query_row("SELECT COUNT(*) FROM identity_providers WHERE id = ?1", [id], |r| r.get::<_, i64>(0)).map(|n| n > 0)
}

async fn add(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `domain`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(domain) = input.get("domain").and_then(Json::as_str).and_then(normalize_domain) else {
        return error(StatusCode::BAD_REQUEST, "enter a domain like example.com");
    };
    let idp = input.get("idp_id").and_then(Json::as_str).map(str::to_string);
    let token = uuid::Uuid::new_v4().simple().to_string();
    let (_, ts) = now_ts(&st);
    let saved = st.store.with_conn(|c| -> rusqlite::Result<Result<(), (StatusCode, String)>> {
        if let Some(i) = &idp
            && !idp_exists(c, i)?
        {
            return Ok(Err((StatusCode::BAD_REQUEST, "no identity provider with that id".into())));
        }
        let n = c.execute(
            "INSERT OR IGNORE INTO identity_domains (domain, idp_id, token, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![domain, idp, token, ts],
        )?;
        if n == 0 {
            return Ok(Err((StatusCode::CONFLICT, format!("{domain} is already added"))));
        }
        Ok(Ok(()))
    });
    match saved {
        Ok(Ok(())) => answer(&st, &headers, &actor, Some(("security.domain_added", json!({ "domain": domain, "idp_id": idp })))),
        Ok(Err((s, m))) => error(s, m),
        Err(e) => internal(e),
    }
}

async fn update(State(st): State<AuthState>, headers: HeaderMap, Path(domain): Path<String>, body: Bytes) -> Response {
    let actor = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `idp_id`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let domain = domain.to_ascii_lowercase();
    let idp = input.get("idp_id").and_then(Json::as_str).map(str::to_string);
    let saved = st.store.with_conn(|c| -> rusqlite::Result<Result<(), (StatusCode, String)>> {
        if let Some(i) = &idp
            && !idp_exists(c, i)?
        {
            return Ok(Err((StatusCode::BAD_REQUEST, "no identity provider with that id".into())));
        }
        if c.execute("UPDATE identity_domains SET idp_id = ?1 WHERE domain = ?2", params![idp, domain])? == 0 {
            return Ok(Err((StatusCode::NOT_FOUND, format!("{domain} isn't added"))));
        }
        Ok(Ok(()))
    });
    match saved {
        Ok(Ok(())) => answer(&st, &headers, &actor, Some(("security.domain_changed", json!({ "domain": domain, "idp_id": idp })))),
        Ok(Err((s, m))) => error(s, m),
        Err(e) => internal(e),
    }
}

async fn remove(State(st): State<AuthState>, headers: HeaderMap, Path(domain): Path<String>) -> Response {
    let actor = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let domain = domain.to_ascii_lowercase();
    match st.store.with_conn(|c| c.execute("DELETE FROM identity_domains WHERE domain = ?1", [&domain])) {
        Ok(0) => error(StatusCode::NOT_FOUND, format!("{domain} isn't added")),
        Ok(_) => answer(&st, &headers, &actor, Some(("security.domain_removed", json!({ "domain": domain })))),
        Err(e) => internal(e),
    }
}

/// Look up the domain's TXT records and mark it claimed when one carries its value.
async fn verify(State(st): State<AuthState>, headers: HeaderMap, Path(domain): Path<String>) -> Response {
    let actor = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let domain = domain.to_ascii_lowercase();
    let token: Option<String> = match st.store.with_conn(|c| c.query_row("SELECT token FROM identity_domains WHERE domain = ?1", [&domain], |r| r.get(0)).optional()) {
        Ok(t) => t,
        Err(e) => return internal(e),
    };
    let Some(token) = token else { return error(StatusCode::NOT_FOUND, format!("{domain} isn't added")) };
    let want = format!("{RECORD_PREFIX}{token}");
    let found = match &st.config.dns {
        Some(r) => r.txt(&domain).await,
        None => match super::dns::Udp::from_env() {
            Ok(r) => super::dns::Resolver::txt(&r, &domain).await,
            Err(e) => Err(e),
        },
    };
    let (_, ts) = now_ts(&st);
    let outcome: Result<(), String> = match found {
        Ok(values) if values.iter().any(|v| v.trim() == want) => Ok(()),
        Ok(_) => Err(format!("No TXT record with {want} was found at {domain} yet. DNS changes can take a while to show up; try again later.")),
        Err(e) => Err(format!("The DNS lookup failed: {e}")),
    };
    let saved = st.store.with_conn(|c| match &outcome {
        Ok(()) => c.execute("UPDATE identity_domains SET verified_at = COALESCE(verified_at, ?1), checked_at = ?1, check_error = NULL WHERE domain = ?2", params![ts, domain]),
        Err(m) => c.execute("UPDATE identity_domains SET checked_at = ?1, check_error = ?2 WHERE domain = ?3", params![ts, m, domain]),
    });
    if let Err(e) = saved {
        return internal(e);
    }
    match outcome {
        Ok(()) => answer(&st, &headers, &actor, Some(("security.domain_verified", json!({ "domain": domain })))),
        Err(m) => error(StatusCode::CONFLICT, m),
    }
}
