//! SAML 2.0 single sign-on (SEC-11): Tangent is the service provider.
//!
//! - Owners add identity providers from their metadata (pasted XML or a metadata URL): the
//!   provider's entity ID, its sign-in URL and the certificates that sign its responses. Each
//!   provider signs in the claimed email domains tied to it (`domains.rs`).
//! - The service provider's details for the identity provider: entity ID and metadata at
//!   `<public url>/auth/saml/metadata`, assertion consumer service (ACS) at
//!   `<public url>/auth/saml/acs` (HTTP-POST).
//! - Signing in: **Continue with single sign-on** opens `/auth/saml`, which asks for the email
//!   address; `/auth/saml/start?email=` finds the provider by the address's domain and sends an
//!   AuthnRequest (HTTP-Redirect). Signing in from the identity provider's own dashboard
//!   (unsolicited responses) works too.
//! - The ACS checks the response: the signature on the assertion or the whole response, with
//!   the provider's configured certificate (identity/xmldsig.rs); exactly one assertion and no
//!   encrypted ones; issuer; status; destination and recipient (the ACS); audience (the entity
//!   ID); the time window (three minutes of clock skew); `InResponseTo` against a request this
//!   server sent and has not seen answered; and that each assertion is used once.
//! - The NameID is the email address. Its domain must be claimed and tied to the provider that
//!   signed the response. The first sign-in creates the account (JIT): name from `name`, else
//!   `firstName` + `lastName`, else `displayName`; picture from `avatarUrl`, `photo`, `picture`,
//!   `profilePicture` or `profilePhoto`; a unique username from the name. Later sign-ins don't
//!   change the profile (SCIM or the person does).
//! - The session is shown once on a page with **Open in Tangent**, as Google sign-in does.

use super::xmldsig::{self, child, children, text_of};
use super::{AuthState, base, describe, domain_of, now_ts, policy};
use crate::audit::{self, Origin};
use crate::auth::pages::{escape, page, page_with_script};
use crate::auth::{connect_url, error, insert_token, internal, json_body, normalize_email, reply};
use crate::schema;
use crate::store::record;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::collections::HashMap;

pub const PROTOCOL: &str = "urn:oasis:names:tc:SAML:2.0:protocol";
pub const ASSERTION: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
pub const METADATA: &str = "urn:oasis:names:tc:SAML:2.0:metadata";
pub const SUCCESS: &str = "urn:oasis:names:tc:SAML:2.0:status:Success";
pub const BEARER: &str = "urn:oasis:names:tc:SAML:2.0:cm:bearer";
pub const HTTP_REDIRECT: &str = "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect";
pub const HTTP_POST: &str = "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST";
const EMAIL_FORMAT: &str = "urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress";
const SKEW_MS: i64 = 3 * 60 * 1000;
const REQUEST_TTL_MS: i64 = 10 * 60 * 1000;

pub(crate) fn routes() -> Router<AuthState> {
    Router::new()
        .route("/api/identity/idps", post(add_idp))
        .route("/api/identity/idps/{id}", patch(update_idp).delete(remove_idp))
        .route("/auth/saml", get(start_page))
        .route("/auth/saml/start", get(start))
        .route("/auth/saml/metadata", get(sp_metadata))
        .route("/auth/saml/acs", post(acs))
}

pub fn entity_id(base: &str) -> String {
    format!("{base}/auth/saml/metadata")
}

pub fn acs_url(base: &str) -> String {
    format!("{base}/auth/saml/acs")
}

pub fn sp_json(base: &str) -> Json {
    json!({ "entity_id": entity_id(base), "acs_url": acs_url(base), "metadata_url": entity_id(base), "sign_in_url": format!("{base}/auth/saml") })
}

// ---- identity providers -----------------------------------------------------------------------

/// What an identity provider's metadata says.
#[derive(Clone, Debug, PartialEq)]
pub struct IdpMetadata {
    pub entity_id: String,
    pub sso_url: String,
    /// Base64 DER certificates.
    pub certificates: Vec<String>,
}

/// Read an `EntityDescriptor` (or the first one with an `IDPSSODescriptor` inside an
/// `EntitiesDescriptor`).
pub fn parse_metadata(xml: &str) -> Result<IdpMetadata, String> {
    let doc = xmldsig::parse(xml.trim())?;
    let entity = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().namespace() == Some(METADATA) && n.tag_name().name() == "EntityDescriptor" && child(*n, METADATA, "IDPSSODescriptor").is_some())
        .ok_or("the metadata has no identity provider (IDPSSODescriptor)")?;
    let entity_id = entity.attribute("entityID").map(str::trim).filter(|s| !s.is_empty()).ok_or("the metadata has no entityID")?.to_string();
    let idp = child(entity, METADATA, "IDPSSODescriptor").ok_or("the metadata has no identity provider")?;
    let services: Vec<(String, String)> =
        children(idp, METADATA, "SingleSignOnService").map(|s| (s.attribute("Binding").unwrap_or("").to_string(), s.attribute("Location").unwrap_or("").trim().to_string())).collect();
    let sso_url = services
        .iter()
        .find(|(b, _)| b == HTTP_REDIRECT)
        .or_else(|| services.iter().find(|(b, _)| b == HTTP_POST))
        .map(|(_, l)| l.clone())
        .filter(|l| l.starts_with("https://") || l.starts_with("http://"))
        .ok_or("the metadata has no HTTP-Redirect or HTTP-POST sign-in URL")?;
    let mut certificates = vec![];
    for kd in children(idp, METADATA, "KeyDescriptor") {
        if kd.attribute("use") == Some("encryption") {
            continue;
        }
        for c in kd.descendants().filter(|n| n.is_element() && n.tag_name().namespace() == Some(xmldsig::DSIG) && n.tag_name().name() == "X509Certificate") {
            let b64: String = text_of(c).chars().filter(|c| !c.is_whitespace()).collect();
            let der = xmldsig::cert_der(&b64)?;
            xmldsig::cert_info(&der)?;
            if !certificates.contains(&b64) {
                certificates.push(b64);
            }
        }
    }
    if certificates.is_empty() {
        return Err("the metadata has no signing certificate".into());
    }
    Ok(IdpMetadata { entity_id, sso_url, certificates })
}

pub fn list(c: &Connection) -> rusqlite::Result<Json> {
    let rows: Vec<Json> = c
        .prepare("SELECT id, name, entity_id, sso_url, certificates, metadata_url, mcp_enabled, mcp_issuer, created_at, updated_at FROM identity_providers ORDER BY created_at, name")?
        .query_map([], |r| {
            let id: String = r.get(0)?;
            let certs: Vec<String> = serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default();
            let certs: Vec<Json> = certs
                .iter()
                .filter_map(|b| xmldsig::cert_der(b).ok().and_then(|d| xmldsig::cert_info(&d).ok()))
                .map(|i| json!({ "sha256": i.sha256, "not_after": i.not_after }))
                .collect();
            Ok((id, json!({
                "id": "", "name": r.get::<_, String>(1)?, "entity_id": r.get::<_, String>(2)?, "sso_url": r.get::<_, String>(3)?,
                "certificates": certs, "metadata_url": r.get::<_, Option<String>>(5)?,
                "mcp": { "enabled": r.get::<_, bool>(6)?, "issuer": r.get::<_, Option<String>>(7)? },
                "created_at": r.get::<_, String>(8)?, "updated_at": r.get::<_, String>(9)?,
            })))
        })?
        .map(|row| {
            row.and_then(|(id, mut v)| {
                v["id"] = json!(id);
                let domains: Vec<String> = c.prepare("SELECT domain FROM identity_domains WHERE idp_id = ?1 ORDER BY domain")?.query_map([&id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                v["domains"] = json!(domains);
                Ok(v)
            })
        })
        .collect::<rusqlite::Result<_>>()?;
    Ok(Json::Array(rows))
}

/// Metadata from the body: `metadata_xml`, or `metadata_url` fetched now.
pub(crate) async fn metadata_from(st: &AuthState, input: &serde_json::Map<String, Json>) -> Result<Option<(IdpMetadata, Option<String>)>, String> {
    if let Some(xml) = input.get("metadata_xml").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
        return parse_metadata(xml).map(|m| Some((m, None)));
    }
    let Some(url) = input.get("metadata_url").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
    let (host, addr) = crate::outbound::guard(&st.store, url).await.map_err(|e| format!("metadata URL: {}", e.0))?;
    let client = crate::outbound::pinned_client(&host, addr, std::time::Duration::from_secs(15));
    let res = client.get(url).send().await.map_err(|_| "couldn't fetch the metadata URL".to_string())?;
    if !res.status().is_success() {
        return Err(format!("the metadata URL answered {}", res.status().as_u16()));
    }
    let text = res.text().await.map_err(|_| "couldn't read the metadata".to_string())?;
    if text.len() > 1 << 20 {
        return Err("the metadata is larger than 1 MB".into());
    }
    parse_metadata(&text).map(|m| Some((m, Some(url.to_string()))))
}

fn changed(st: &AuthState, headers: &HeaderMap, actor: &str, kind: &str, idp: &str, data: Json, status: StatusCode) -> Response {
    let origin = Origin::from_headers(headers);
    let (now, _) = now_ts(st);
    let base = base(st);
    match st.store.with_conn(|c| -> rusqlite::Result<Json> {
        audit::log(c, &origin, now, kind, Some(actor), Some(("identity_provider", idp)), data)?;
        describe(c, &base)
    }) {
        Ok(v) => reply(status, v),
        Err(e) => internal(e),
    }
}

/// `POST /api/identity/idps` `{name, metadata_xml | metadata_url, domains?}` (owners).
async fn add_idp(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `name` and `metadata_xml` or `metadata_url`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let (meta, url) = match metadata_from(&st, &input).await {
        Ok(Some(m)) => m,
        Ok(None) => return error(StatusCode::BAD_REQUEST, "paste the identity provider's metadata XML or its metadata URL"),
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    let name: String = input.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Identity provider").chars().take(80).collect();
    let id = uuid::Uuid::new_v4().to_string();
    let (_, ts) = now_ts(&st);
    let saved = st.store.with_conn(|c| -> rusqlite::Result<Result<(), String>> {
        let dup: i64 = c.query_row("SELECT COUNT(*) FROM identity_providers WHERE entity_id = ?1", [&meta.entity_id], |r| r.get(0))?;
        if dup > 0 {
            return Ok(Err(format!("an identity provider with entity ID {} is already added", meta.entity_id)));
        }
        c.execute(
            "INSERT INTO identity_providers (id, name, entity_id, sso_url, certificates, metadata_url, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![id, name, meta.entity_id, meta.sso_url, serde_json::to_string(&meta.certificates).unwrap_or_default(), url, ts],
        )?;
        Ok(Ok(()))
    });
    match saved {
        Ok(Ok(())) => changed(&st, &headers, &actor, "security.idp_added", &id, json!({ "name": name, "entity_id": meta.entity_id }), StatusCode::CREATED),
        Ok(Err(m)) => error(StatusCode::CONFLICT, m),
        Err(e) => internal(e),
    }
}

/// `PATCH /api/identity/idps/{id}` `{name?, metadata_xml? | metadata_url?, mcp_enabled?, mcp_issuer?}`.
async fn update_idp(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let actor = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with the fields to change") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let meta = match metadata_from(&st, &input).await {
        Ok(m) => m,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    let issuer = input.get("mcp_issuer").and_then(Json::as_str).map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| !s.is_empty());
    if let Some(i) = &issuer
        && let Err(e) = crate::outbound::guard_literal(&st.store, i)
    {
        return error(StatusCode::BAD_REQUEST, format!("issuer URI: {}", e.0));
    }
    let (_, ts) = now_ts(&st);
    let saved = st.store.with_conn(|c| -> rusqlite::Result<Result<Json, (StatusCode, String)>> {
        let exists: Option<(bool, Option<String>)> =
            c.query_row("SELECT mcp_enabled, mcp_issuer FROM identity_providers WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((mut mcp_on, mut mcp_issuer)) = exists else { return Ok(Err((StatusCode::NOT_FOUND, "no identity provider with that id".into()))) };
        if let Some(name) = input.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            c.execute("UPDATE identity_providers SET name = ?1 WHERE id = ?2", params![name.chars().take(80).collect::<String>(), id])?;
        }
        if let Some((m, url)) = &meta {
            c.execute(
                "UPDATE identity_providers SET entity_id = ?1, sso_url = ?2, certificates = ?3, metadata_url = ?4 WHERE id = ?5",
                params![m.entity_id, m.sso_url, serde_json::to_string(&m.certificates).unwrap_or_default(), url, id],
            )?;
        }
        if input.contains_key("mcp_issuer") {
            mcp_issuer = issuer.clone();
        }
        if let Some(on) = input.get("mcp_enabled").and_then(Json::as_bool) {
            mcp_on = on;
        }
        if mcp_on && mcp_issuer.is_none() {
            return Ok(Err((StatusCode::BAD_REQUEST, "enter the authorization server's issuer URI first".into())));
        }
        c.execute("UPDATE identity_providers SET mcp_enabled = ?1, mcp_issuer = ?2, updated_at = ?3 WHERE id = ?4", params![mcp_on, mcp_issuer, ts, id])?;
        Ok(Ok(json!({ "fields": input.keys().collect::<Vec<_>>(), "mcp_enabled": mcp_on, "mcp_issuer": mcp_issuer })))
    });
    match saved {
        Ok(Ok(data)) => {
            let kind = if input.contains_key("mcp_enabled") || input.contains_key("mcp_issuer") { "security.mcp_auth_changed" } else { "security.idp_changed" };
            changed(&st, &headers, &actor, kind, &id, data, StatusCode::OK)
        }
        Ok(Err((s, m))) => error(s, m),
        Err(e) => internal(e),
    }
}

async fn remove_idp(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let actor = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let out = st.store.with_conn(|c| -> rusqlite::Result<Result<(), String>> {
        let tx = c.unchecked_transaction()?;
        tx.execute("UPDATE identity_domains SET idp_id = NULL WHERE idp_id = ?1", [&id])?;
        let n = tx.execute("DELETE FROM identity_providers WHERE id = ?1", [&id])?;
        let left: i64 = tx.query_row("SELECT COUNT(*) FROM identity_providers", [], |r| r.get(0))?;
        if left == 0 {
            // No provider left: SAML can't stay on.
            let mut s = super::settings(&tx)?;
            s.saml_enabled = false;
            super::save(&tx, &s)?;
        }
        tx.commit()?;
        Ok(if n == 0 { Err("no identity provider with that id".into()) } else { Ok(()) })
    });
    match out {
        Ok(Ok(())) => changed(&st, &headers, &actor, "security.idp_removed", &id, json!({}), StatusCode::OK),
        Ok(Err(m)) => error(StatusCode::NOT_FOUND, m),
        Err(e) => internal(e),
    }
}

// ---- the service provider ---------------------------------------------------------------------

async fn sp_metadata(State(st): State<AuthState>) -> Response {
    let base = base(&st);
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<md:EntityDescriptor xmlns:md="{METADATA}" entityID="{entity}">
  <md:SPSSODescriptor AuthnRequestsSigned="false" WantAssertionsSigned="true" protocolSupportEnumeration="{PROTOCOL}">
    <md:NameIDFormat>{EMAIL_FORMAT}</md:NameIDFormat>
    <md:AssertionConsumerService Binding="{HTTP_POST}" Location="{acs}" index="0" isDefault="true"/>
  </md:SPSSODescriptor>
</md:EntityDescriptor>
"#,
        entity = escape(&entity_id(&base)),
        acs = escape(&acs_url(&base)),
    );
    ([(header::CONTENT_TYPE, "application/samlmetadata+xml; charset=utf-8")], xml).into_response()
}

fn notice(st: &AuthState, status: StatusCode, title: &str, message: &str) -> Response {
    let body = format!("<h1>{}</h1><p class=\"lede\">{}</p>", escape(title), escape(message));
    page(status, title, &st.config.server_name, &body, None)
}

const START_SCRIPT: &str = r#"
const form = document.getElementById('go');
form.addEventListener('submit', (event) => {
  event.preventDefault();
  const email = document.getElementById('email').value.trim();
  if (email) window.location.href = '/auth/saml/start?email=' + encodeURIComponent(email);
});
"#;

/// `GET /auth/saml`: ask for the work email address, then start.
async fn start_page(State(st): State<AuthState>, Query(q): Query<HashMap<String, String>>) -> Response {
    let email = q.get("email").map(String::as_str).unwrap_or("");
    let body = format!(
        r#"<h1>Continue with single sign-on</h1>
<p class="lede">Enter your work email address. Tangent sends you to your organization's identity provider to sign in.</p>
<form id="go"><label for="email">Work email</label><input id="email" type="email" autocomplete="email" required value="{}" placeholder="you@company.com"><button type="submit">Continue</button></form>"#,
        escape(email)
    );
    page_with_script(StatusCode::OK, "Single sign-on", &st.config.server_name, &body, Some(json!({})), START_SCRIPT)
}

/// Raw DEFLATE with stored (uncompressed) blocks: valid for the HTTP-Redirect binding without
/// a compressor.
pub fn deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 5 * (data.len() / 65_535 + 1));
    let chunks: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(65_535).collect() };
    for (i, chunk) in chunks.iter().enumerate() {
        out.push(if i + 1 == chunks.len() { 1 } else { 0 });
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out
}

/// The AuthnRequest XML.
pub fn authn_request(id: &str, issue_instant: &str, destination: &str, base: &str) -> String {
    authn_request_at(id, issue_instant, destination, &acs_url(base), &entity_id(base))
}

/// `authn_request` for a service provider with its own ACS and entity ID (the Asks portal's
/// dedicated SAML app, ask_portal.rs).
pub fn authn_request_at(id: &str, issue_instant: &str, destination: &str, acs: &str, entity: &str) -> String {
    format!(
        r#"<samlp:AuthnRequest xmlns:samlp="{PROTOCOL}" xmlns:saml="{ASSERTION}" ID="{id}" Version="2.0" IssueInstant="{issue_instant}" Destination="{dest}" AssertionConsumerServiceURL="{acs}" ProtocolBinding="{HTTP_POST}"><saml:Issuer>{entity}</saml:Issuer><samlp:NameIDPolicy Format="{EMAIL_FORMAT}" AllowCreate="true"/></samlp:AuthnRequest>"#,
        dest = escape(destination),
        acs = escape(acs),
        entity = escape(entity),
    )
}

/// `GET /auth/saml/start?email=`: send an AuthnRequest to the provider for the address's domain.
async fn start(State(st): State<AuthState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Some(r) = crate::security::on_public_host(&st, &headers, &format!("/auth/saml/start?{}", serde_urlencoded::to_string(&q).unwrap_or_default())) {
        return r;
    }
    let Some(email) = q.get("email").and_then(|e| normalize_email(e)) else {
        return notice(&st, StatusCode::BAD_REQUEST, "Enter your work email", "Single sign-on needs your work email address to find your identity provider.");
    };
    let domain = domain_of(&email);
    let now = st.store.now_ms();
    let found = st.store.with_conn(|c| -> rusqlite::Result<Option<(String, String)>> {
        if !super::settings(c)?.saml_enabled {
            return Ok(None);
        }
        let Some(idp) = super::domains::sso_idp(c, &domain)? else { return Ok(None) };
        c.query_row("SELECT id, sso_url FROM identity_providers WHERE id = ?1", [&idp], |r| Ok((r.get(0)?, r.get(1)?))).optional()
    });
    let (idp, sso_url) = match found {
        Ok(Some(v)) => v,
        Ok(None) => {
            return notice(
                &st,
                StatusCode::NOT_FOUND,
                "Single sign-on isn't set up for this address",
                &format!("{} has no identity provider for {domain}. Sign in another way, or ask a workspace admin.", st.config.server_name),
            );
        }
        Err(e) => return internal(e),
    };
    let id = format!("_{}", uuid::Uuid::new_v4().simple());
    if let Err(e) = st.store.with_conn(|c| {
        c.execute("DELETE FROM saml_requests WHERE expires_ms < ?1", [now])?;
        c.execute("INSERT INTO saml_requests (id, idp_id, expires_ms) VALUES (?1, ?2, ?3)", params![id, idp, now + REQUEST_TTL_MS])
    }) {
        return internal(e);
    }
    let base = base(&st);
    let xml = authn_request(&id, &iso(now), &sso_url, &base);
    let encoded = STANDARD.encode(deflate_stored(xml.as_bytes()));
    let query = serde_urlencoded::to_string([("SAMLRequest", encoded.as_str())]).unwrap_or_default();
    let sep = if sso_url.contains('?') { '&' } else { '?' };
    let mut res = StatusCode::SEE_OTHER.into_response();
    if let Ok(v) = HeaderValue::from_str(&format!("{sso_url}{sep}{query}")) {
        res.headers_mut().insert(header::LOCATION, v);
    }
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// `2026-12-09T10:00:00Z`
pub fn iso(ms: i64) -> String {
    let s = crate::time::format_ts(ms);
    // format_ts gives milliseconds; SAML instants are fine either way, but keep them short.
    match s.split_once('.') {
        Some((head, _)) => format!("{head}Z"),
        None => s,
    }
}

// ---- reading a response -----------------------------------------------------------------------

/// A verified assertion's facts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Signed {
    pub idp_id: String,
    pub email: String,
    pub name: Option<String>,
    pub avatar: Option<String>,
    pub assertion_id: String,
    pub in_response_to: Option<String>,
    pub expires_ms: i64,
}

/// An identity provider as the ACS needs it.
#[derive(Clone, Debug)]
pub struct IdpKeys {
    pub id: String,
    pub entity_id: String,
    pub keys: Vec<Vec<u8>>,
}

fn time_attr(node: roxmltree::Node<'_, '_>, name: &str) -> Result<Option<i64>, String> {
    match node.attribute(name) {
        None => Ok(None),
        Some(v) => crate::time::parse_ts(v.trim()).map(Some).ok_or_else(|| format!("{name} is not a time")),
    }
}

fn attribute_values(assertion: roxmltree::Node<'_, '_>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for st in children(assertion, ASSERTION, "AttributeStatement") {
        for a in children(st, ASSERTION, "Attribute") {
            let raw = a.attribute("Name").unwrap_or("");
            let key = raw.rsplit('/').next().unwrap_or(raw).to_ascii_lowercase();
            if let Some(v) = children(a, ASSERTION, "AttributeValue").map(text_of).find(|v| !v.is_empty()) {
                out.entry(key).or_insert(v);
            }
        }
    }
    out
}

/// Verify a decoded `SAMLResponse` and return what it asserts. `now` in epoch ms.
pub fn read_response(xml: &str, base: &str, idps: &[IdpKeys], now: i64) -> Result<Signed, String> {
    read_response_at(xml, &acs_url(base), &entity_id(base), idps, now)
}

/// `read_response` for a service provider with its own ACS and entity ID (ask_portal.rs).
pub fn read_response_at(xml: &str, acs: &str, sp: &str, idps: &[IdpKeys], now: i64) -> Result<Signed, String> {
    let (acs, sp) = (acs.to_string(), sp.to_string());
    let doc = xmldsig::parse(xml)?;
    let response = doc.root_element();
    if response.tag_name().namespace() != Some(PROTOCOL) || response.tag_name().name() != "Response" {
        return Err("this is not a SAML response".into());
    }
    if doc.descendants().any(|n| n.is_element() && n.tag_name().name() == "EncryptedAssertion") {
        return Err("encrypted assertions aren't supported; turn off assertion encryption for Tangent in the identity provider".into());
    }
    let assertions: Vec<_> = doc.descendants().filter(|n| n.is_element() && n.tag_name().namespace() == Some(ASSERTION) && n.tag_name().name() == "Assertion").collect();
    let [assertion] = assertions.as_slice() else { return Err("the response must carry exactly one assertion".into()) };
    if assertion.parent() != Some(response) {
        return Err("the assertion is not where a SAML response keeps it".into());
    }
    let issuer = child(*assertion, ASSERTION, "Issuer").map(text_of).ok_or("the assertion names no issuer")?;
    if let Some(ri) = child(response, ASSERTION, "Issuer").map(text_of)
        && ri != issuer
    {
        return Err("the response and assertion name different issuers".into());
    }
    let idp = idps.iter().find(|i| i.entity_id == issuer).ok_or_else(|| format!("no identity provider with entity ID {issuer} is set up"))?;
    let assertion_signed = child(*assertion, xmldsig::DSIG, "Signature").is_some();
    let response_signed = child(response, xmldsig::DSIG, "Signature").is_some();
    if !assertion_signed && !response_signed {
        return Err("the response is not signed".into());
    }
    if response_signed {
        xmldsig::verify_enveloped(xml, &doc, response, &idp.keys)?;
    }
    if assertion_signed {
        xmldsig::verify_enveloped(xml, &doc, *assertion, &idp.keys)?;
    }
    if let Some(d) = response.attribute("Destination")
        && d != acs
    {
        return Err("the response is addressed to another service provider".into());
    }
    let status = child(response, PROTOCOL, "Status").and_then(|s| child(s, PROTOCOL, "StatusCode")).and_then(|c| c.attribute("Value")).unwrap_or("");
    if status != SUCCESS {
        return Err(format!("the identity provider didn't sign you in ({})", status.rsplit(':').next().unwrap_or("no status")));
    }
    let subject = child(*assertion, ASSERTION, "Subject").ok_or("the assertion has no subject")?;
    let name_id = child(subject, ASSERTION, "NameID").map(text_of).unwrap_or_default();
    let email = normalize_email(&name_id).ok_or("the identity provider must send the email address as the NameID")?;
    let mut in_response_to = response.attribute("InResponseTo").map(str::to_string);
    let mut confirmed_until = None;
    for sc in children(subject, ASSERTION, "SubjectConfirmation") {
        if sc.attribute("Method") != Some(BEARER) {
            continue;
        }
        let Some(data) = child(sc, ASSERTION, "SubjectConfirmationData") else { continue };
        if data.attribute("Recipient") != Some(acs.as_str()) {
            continue;
        }
        let Some(until) = time_attr(data, "NotOnOrAfter")? else { continue };
        if until + SKEW_MS <= now {
            continue;
        }
        if let Some(irt) = data.attribute("InResponseTo") {
            if in_response_to.as_deref().is_some_and(|r| r != irt) {
                continue;
            }
            in_response_to = Some(irt.to_string());
        }
        confirmed_until = Some(until);
        break;
    }
    let confirmed_until = confirmed_until.ok_or("the assertion is not confirmed for this service provider now (recipient or time)")?;
    let conditions = child(*assertion, ASSERTION, "Conditions").ok_or("the assertion has no conditions")?;
    if time_attr(conditions, "NotBefore")?.is_some_and(|nb| nb - SKEW_MS > now) {
        return Err("the assertion isn't valid yet; check the clocks".into());
    }
    let not_after = time_attr(conditions, "NotOnOrAfter")?;
    if not_after.is_some_and(|na| na + SKEW_MS <= now) {
        return Err("the assertion has expired".into());
    }
    let restrictions: Vec<_> = children(conditions, ASSERTION, "AudienceRestriction").collect();
    if restrictions.is_empty() || !restrictions.iter().all(|r| children(*r, ASSERTION, "Audience").any(|a| text_of(a) == sp)) {
        return Err(format!("the assertion is for another audience; set the audience (entity ID) to {sp}"));
    }
    let attrs = attribute_values(*assertion);
    let get = |keys: &[&str]| keys.iter().find_map(|k| attrs.get(*k).cloned()).filter(|v| !v.trim().is_empty());
    let name = get(&["name"])
        .filter(|n| !n.contains('@'))
        .or_else(|| match (get(&["firstname", "givenname"]), get(&["lastname", "surname", "familyname"])) {
            (Some(f), Some(l)) => Some(format!("{f} {l}")),
            (Some(f), None) => Some(f),
            (None, Some(l)) => Some(l),
            _ => None,
        })
        .or_else(|| get(&["displayname"]));
    let avatar = get(&["avatarurl", "photo", "picture", "profilepicture", "profilephoto"]).filter(|u| u.starts_with("https://") || u.starts_with("http://"));
    let assertion_id = xmldsig::id_of(*assertion).ok_or("the assertion has no ID")?.to_string();
    Ok(Signed {
        idp_id: idp.id.clone(),
        email,
        name: name.map(|n| n.trim().chars().take(100).collect()),
        avatar,
        assertion_id,
        in_response_to,
        expires_ms: not_after.unwrap_or(confirmed_until).max(confirmed_until),
    })
}

pub fn idp_keys(c: &Connection) -> rusqlite::Result<Vec<IdpKeys>> {
    c.prepare("SELECT id, entity_id, certificates FROM identity_providers")?
        .query_map([], |r| {
            let certs: Vec<String> = serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default();
            let keys = certs.iter().filter_map(|b| xmldsig::cert_der(b).ok().and_then(|d| xmldsig::cert_info(&d).ok())).map(|i| i.rsa_public_key).collect();
            Ok(IdpKeys { id: r.get(0)?, entity_id: r.get(1)?, keys })
        })?
        .collect()
}

/// A username from a name (or the address's local part), unique among people.
pub(crate) fn assign_handle_from(c: &Connection, id: &str, source: &str) -> rusqlite::Result<()> {
    let lower = source.to_lowercase();
    let mut base: String = lower.chars().map(|c| if c.is_whitespace() { '.' } else { c }).filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ".-_".contains(*c)).collect();
    while base.contains("..") {
        base = base.replace("..", ".");
    }
    base = base.trim_matches(|c: char| !c.is_ascii_alphanumeric()).chars().take(28).collect();
    if base.is_empty() {
        return crate::account::assign_handle(c, id);
    }
    let mut candidate = base.clone();
    let mut n = 2;
    while c.query_row("SELECT COUNT(*) FROM users WHERE handle = ?1 AND id != ?2", params![candidate, id], |r| r.get::<_, i64>(0))? > 0 {
        candidate = format!("{base}{n}");
        n += 1;
    }
    c.execute("UPDATE users SET handle = ?1 WHERE id = ?2", params![candidate, id])?;
    Ok(())
}

const COLORS: &[&str] = &["#E5484D", "#30A46C", "#8E4EC6", "#0091FF", "#F76B15", "#12A594", "#D6409F", "#6E79D6"];

pub(crate) fn color_for(id: &str) -> &'static str {
    COLORS[id.bytes().map(usize::from).sum::<usize>() % COLORS.len()]
}

enum Outcome {
    Session { email: String, token: String, created: bool },
    Refused(StatusCode, String, String),
}

/// `POST /auth/saml/acs` (form `SAMLResponse`, `RelayState`).
async fn acs(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let form: HashMap<String, String> = serde_urlencoded::from_bytes(&body).unwrap_or_default();
    let Some(raw) = form.get("SAMLResponse").map(|s| s.chars().filter(|c| !c.is_whitespace()).collect::<String>()) else {
        return notice(&st, StatusCode::BAD_REQUEST, "No sign-in response", "The identity provider didn't send a SAML response. Start again from Tangent.");
    };
    let Some(xml) = STANDARD.decode(raw).ok().and_then(|b| String::from_utf8(b).ok()) else {
        return notice(&st, StatusCode::BAD_REQUEST, "Couldn't read the sign-in response", "The SAML response is not base64 XML.");
    };
    let base = base(&st);
    let now = st.store.now_ms();
    let idps = match st.store.with_conn(idp_keys) {
        Ok(i) => i,
        Err(e) => return internal(e),
    };
    let signed = match read_response(&xml, &base, &idps, now) {
        Ok(s) => s,
        Err(e) => {
            tracing::info!("SAML sign-in refused: {e}");
            return notice(&st, StatusCode::UNAUTHORIZED, "Couldn't sign in with single sign-on", &format!("{e}."));
        }
    };
    let origin = Origin::from_headers(&headers);
    let out = st.store.write_internal("", |tx, ctx| -> rusqlite::Result<Outcome> {
        let refuse = |s: StatusCode, t: &str, m: String| Ok(Outcome::Refused(s, t.to_string(), m));
        if !super::settings(tx)?.saml_enabled {
            return refuse(StatusCode::FORBIDDEN, "Single sign-on is off", "This workspace has single sign-on turned off. Sign in another way.".into());
        }
        // Each assertion once; each request answered once.
        if tx.execute("INSERT OR IGNORE INTO saml_assertions (id, expires_ms) VALUES (?1, ?2)", params![signed.assertion_id, signed.expires_ms + SKEW_MS])? == 0 {
            return refuse(StatusCode::UNAUTHORIZED, "This sign-in was already used", "Start again from Tangent or your identity provider.".into());
        }
        if let Some(irt) = &signed.in_response_to {
            let n = tx.execute("DELETE FROM saml_requests WHERE id = ?1 AND idp_id = ?2 AND expires_ms > ?3", params![irt, signed.idp_id, ctx.now_ms])?;
            if n == 0 {
                return refuse(StatusCode::UNAUTHORIZED, "This sign-in can't be finished", "It expired or answers a request Tangent didn't send. Start again.".into());
            }
        }
        let domain = domain_of(&signed.email);
        if super::domains::sso_idp(tx, &domain)?.as_deref() != Some(signed.idp_id.as_str()) {
            return refuse(
                StatusCode::FORBIDDEN,
                "This identity provider can't sign in this address",
                format!("{domain} isn't a claimed domain tied to this identity provider. A workspace admin claims it under Settings › Identity."),
            );
        }
        let existing: Option<(String, bool, String)> = tx
            .query_row("SELECT id, active, role FROM users WHERE lower(email) = ?1 AND kind = 'person' ORDER BY created_at LIMIT 1", [&signed.email], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        // An existing account matches only when its address came from a verified path: SCIM may
        // have moved it here, but only from an address on a claimed domain (or one SCIM itself
        // created). Anything else is someone else's account renamed into this domain.
        if let Some((id, _, _)) = &existing {
            let moved: Option<(bool, Option<String>)> = tx.query_row("SELECT created, email_moved_from FROM scim_users WHERE user_id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            if let Some((false, Some(from))) = moved
                && !super::domains::is_claimed(tx, &domain_of(&from))?
            {
                return refuse(
                    StatusCode::FORBIDDEN,
                    "This account can't sign in with single sign-on",
                    "Its address was changed from one on a domain this workspace hasn't claimed. A workspace admin can check it under Settings › Members.".into(),
                );
            }
        }
        let refusal = match &existing {
            Some((id, _, _)) => policy::refusal(tx, id, "saml")?,
            None => policy::refusal_for(tx, &signed.email, "member", false, "saml")?,
        };
        if let Some(m) = refusal {
            return refuse(StatusCode::FORBIDDEN, "This sign-in method isn't allowed", m);
        }
        let (user, created) = match existing {
            Some((_, false, _)) => return refuse(StatusCode::FORBIDDEN, "This account is suspended", "Ask a workspace admin to reactivate it.".into()),
            Some((id, true, _)) => (id, false),
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                let local = signed.email.split('@').next().unwrap_or("member").to_string();
                let name = signed.name.clone().unwrap_or_else(|| local.clone());
                tx.execute(
                    "INSERT INTO users (id, name, email, color, created_at, role, avatar_url) VALUES (?1, ?2, ?3, ?4, ?5, 'member', ?6)",
                    params![id, name, signed.email, color_for(&id), ctx.ts, signed.avatar],
                )?;
                assign_handle_from(tx, &id, signed.name.as_deref().unwrap_or(&local))?;
                record(tx, ctx, &schema::USERS, &id, None)?;
                audit::log(tx, &origin, ctx.now_ms, "member.joined", Some(&id), Some(("user", &id)), json!({ "email": signed.email, "role": "member", "via": "saml" }))?;
                (id, true)
            }
        };
        let token = insert_token(tx, &user, "saml", &ctx.ts)?;
        audit::log(tx, &origin, ctx.now_ms, "auth.signin", Some(&user), Some(("user", &user)), json!({ "method": "saml", "identity_provider": signed.idp_id, "created": created }))?;
        Ok(Outcome::Session { email: signed.email.clone(), token, created })
    });
    match out {
        Ok(Outcome::Session { email, token, created }) => signed_in_page(&st, &headers, &email, &token, created),
        Ok(Outcome::Refused(status, title, message)) => notice(&st, status, &title, &message),
        Err(e) => internal(e),
    }
}

fn signed_in_page(st: &AuthState, headers: &HeaderMap, email: &str, token: &str, created: bool) -> Response {
    let server = st.config.base_for(headers);
    let link = connect_url(&server, token);
    let lede = if created { "Your account was created with single sign-on as" } else { "Signed in with single sign-on as" };
    let body = format!(
        r#"<section class="done">
<h1>You're signed in</h1>
<p class="lede">{lede} <strong>{email}</strong>. Open Tangent with the button below, or add this server in the app by hand.</p>
<a id="open" class="primary" href="{link}">Open in Tangent</a>
<div class="key"><div><span>Server</span><code>{server}</code></div><div><span>Token</span><code>{token}</code></div></div>
<p class="note">This token is shown once and signs you in, so keep it private.</p>
</section>"#,
        email = escape(email),
        link = escape(&link),
        server = escape(&server),
        token = escape(token),
    );
    page(StatusCode::OK, &format!("Signed in to {}", st.config.server_name), &st.config.server_name, &body, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_deflate_blocks_frame_the_data() {
        let d = deflate_stored(b"abc");
        assert_eq!(d, vec![1, 3, 0, 0xFC, 0xFF, b'a', b'b', b'c']);
        let big = vec![7u8; 70_000];
        let d = deflate_stored(&big);
        assert_eq!(d[0], 0);
        assert_eq!(d[5 + 65_535], 1);
        assert_eq!(d.len(), 70_000 + 10);
    }
}
