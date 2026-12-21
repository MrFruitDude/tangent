//! The Asks web portal (ASK-30 to ASK-35): a hosted request site where signed-in employees pick
//! a page, then a form, and submit. No Tangent account, Slack or app is needed.
//!
//! - **Pages** (`ask_portal_pages`): up to 30. Each is an intake channel of kind `portal`
//!   (asks.rs) plus a name, description, URL slug, position and an optional reply format for its
//!   confirmation email. A page's forms are the team templates enabled in that channel (standard
//!   or form templates, up to 30 per page), filed through `asks::file_ask`.
//! - **Sign-in** (SAML only): the portal is its own SAML service provider with its
//!   own entity ID and ACS (`<portal base>/asks/saml/metadata`, `/asks/saml/acs`), separate from
//!   workspace sign-in. Admins import the identity provider's metadata (XML or URL). Any person
//!   the identity provider signs in for this app may submit; the assertion's NameID is their
//!   email. Signature, issuer, audience, recipient, time window, `InResponseTo` and one-time use
//!   are checked by `identity::saml::read_response_at`.
//! - **Custom domain**: the portal can be served on a company host (`asks.acme.com`) once a TXT
//!   record proves the domain (`_tangent-portal.<domain>`); its SAML URLs then move to that host.
//!   A sender address on a verified sender domain (ask_email.rs) sends the confirmation and
//!   follow-ups; otherwise the default sender does, with Reply-To on the portal's intake address.
//! - **Submission**: the issue lands in the team's triage, the requester gets a confirmation
//!   email (the page's reply format, else the default), and the thread then syncs both ways
//!   like an email Ask (ask_email.rs).
//!
//! HTML pages: `GET /asks`, `/asks/<page>`, `/asks/<page>/<template id>` (form), `POST` the same
//! to submit; `/asks/sign-in`, `/asks/sign-out`, `/asks/saml/metadata`, `POST /asks/saml/acs`.
//! Settings API (manage_asks): `GET|PUT /api/asks/portal`, `POST /api/asks/portal/domain/verify`,
//! `POST /api/asks/portal/pages`, `PUT|DELETE /api/asks/portal/pages/<id>`.

use crate::ask_email::{self, AskState, err, manager, ok};
use crate::asks;
use crate::audit::{self, Origin};
use crate::auth::pages::escape;
use crate::identity::saml;
use crate::store::Mutation;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;

pub const MAX_PAGES: usize = 30;
pub const MAX_FORMS_PER_PAGE: usize = 30;
const SESSION_MS: i64 = 12 * 60 * 60 * 1000;
const REQUEST_TTL_MS: i64 = 10 * 60 * 1000;
pub const COOKIE: &str = "tangent_asks";

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS ask_portal (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  alias TEXT NOT NULL,
  domain TEXT,
  domain_token TEXT NOT NULL,
  domain_verified INTEGER NOT NULL DEFAULT 0,
  domain_checked_at TEXT,
  sender_address TEXT,
  idp_entity_id TEXT,
  idp_sso_url TEXT,
  idp_certificates TEXT,
  idp_metadata_url TEXT,
  updated_at TEXT
);
CREATE TABLE IF NOT EXISTS ask_portal_pages (
  channel_id TEXT PRIMARY KEY REFERENCES intake_channels(id) ON DELETE CASCADE,
  slug TEXT NOT NULL UNIQUE,
  description TEXT NOT NULL DEFAULT '',
  reply_format TEXT,
  position INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ask_portal_sessions (
  token_hash TEXT PRIMARY KEY,
  email TEXT NOT NULL,
  name TEXT,
  csrf TEXT NOT NULL,
  expires_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS ask_portal_saml (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  expires_ms INTEGER NOT NULL
);
"#;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)?;
    let alias = format!("portal-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let token = uuid::Uuid::new_v4().simple().to_string()[..20].to_string();
    conn.execute("INSERT OR IGNORE INTO ask_portal (id, alias, domain_token) VALUES (1, ?1, ?2)", params![alias, token])?;
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub struct PortalSettings {
    pub alias: String,
    pub domain: Option<String>,
    pub domain_token: String,
    pub domain_verified: bool,
    pub sender_address: Option<String>,
    pub idp_entity_id: Option<String>,
    pub idp_sso_url: Option<String>,
    pub idp_certificates: Vec<String>,
    pub idp_metadata_url: Option<String>,
}

pub fn settings(c: &Connection) -> rusqlite::Result<PortalSettings> {
    c.query_row(
        "SELECT alias, domain, domain_token, domain_verified, sender_address, idp_entity_id, idp_sso_url, idp_certificates, idp_metadata_url FROM ask_portal WHERE id = 1",
        [],
        |r| {
            Ok(PortalSettings {
                alias: r.get(0)?,
                domain: r.get(1)?,
                domain_token: r.get(2)?,
                domain_verified: r.get(3)?,
                sender_address: r.get(4)?,
                idp_entity_id: r.get(5)?,
                idp_sso_url: r.get(6)?,
                idp_certificates: serde_json::from_str(&r.get::<_, Option<String>>(7)?.unwrap_or_default()).unwrap_or_default(),
                idp_metadata_url: r.get(8)?,
            })
        },
    )
    .optional()
    .map(Option::unwrap_or_default)
}

/// Where the portal lives: the verified custom domain, else the server's own address.
pub fn base(st: &AskState, s: &PortalSettings) -> String {
    match (&s.domain, s.domain_verified) {
        (Some(d), true) => format!("https://{d}"),
        _ => st.auth.trusted_base(),
    }
}

pub fn sp_values(base: &str) -> Json {
    json!({
        "entity_id": format!("{base}/asks/saml/metadata"),
        "acs_url": format!("{base}/asks/saml/acs"),
        "metadata_url": format!("{base}/asks/saml/metadata"),
        "start_url": format!("{base}/asks"),
        "name_id_format": "urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress",
    })
}

pub fn domain_record(s: &PortalSettings) -> Option<Json> {
    let d = s.domain.as_deref()?;
    Some(json!({ "type": "TXT", "name": format!("_tangent-portal.{d}"), "value": format!("tangent-portal-verification={}", s.domain_token), "status": if s.domain_verified { "verified" } else { "pending" } }))
}

// ---- pages ------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Page {
    pub channel_id: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub reply_format: Option<String>,
    pub position: i64,
    /// `(template id, team id)` in the channel's order.
    pub forms: Vec<(String, String)>,
}

pub fn pages(c: &Connection) -> rusqlite::Result<Vec<Page>> {
    let rows: Vec<(String, String, String, Option<String>, i64)> = c
        .prepare("SELECT p.channel_id, p.slug, p.description, p.reply_format, p.position FROM ask_portal_pages p JOIN intake_channels ch ON ch.id = p.channel_id ORDER BY p.position, p.created_at")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<Result<_, _>>()?;
    let mut out = vec![];
    for (id, slug, description, reply_format, position) in rows {
        let Some(ch) = asks::channel(c, &id)? else { continue };
        let mut forms = vec![];
        for t in &ch.teams {
            for tpl in &t.template_ids {
                let exists: i64 = c.query_row("SELECT COUNT(*) FROM templates WHERE id = ?1", [tpl], |r| r.get(0))?;
                if exists > 0 {
                    forms.push((tpl.clone(), t.team_id.clone()));
                }
            }
        }
        out.push(Page { channel_id: id, name: ch.name, slug, description, reply_format, position, forms });
    }
    Ok(out)
}

fn page_json(c: &Connection, p: &Page) -> rusqlite::Result<Json> {
    let mut forms = vec![];
    for (tpl, team) in &p.forms {
        let row: Option<(String, Option<String>)> = c.query_row("SELECT name, kind FROM templates WHERE id = ?1", [tpl], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        if let Some((name, kind)) = row {
            forms.push(json!({ "template_id": tpl, "team_id": team, "name": name, "kind": kind.unwrap_or_else(|| "standard".into()) }));
        }
    }
    Ok(json!({ "id": p.channel_id, "name": p.name, "slug": p.slug, "description": p.description, "reply_format": p.reply_format, "position": p.position, "forms": forms }))
}

fn valid_slug(s: &str) -> bool {
    (1..=48).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !s.starts_with('-') && !["saml", "sign-in", "sign-out", "requests"].contains(&s)
}

fn slugify(name: &str) -> String {
    let mut s: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    while s.contains("--") {
        s = s.replace("--", "-");
    }
    s.trim_matches('-').chars().take(40).collect()
}

/// The channel `teams` value for a page's forms: each template under its own team.
fn teams_for(c: &Connection, template_ids: &[String]) -> Result<Vec<Json>, String> {
    if template_ids.len() > MAX_FORMS_PER_PAGE {
        return Err(format!("a page has at most {MAX_FORMS_PER_PAGE} forms"));
    }
    let mut teams: Vec<(String, Vec<String>)> = vec![];
    for t in template_ids {
        let team: Option<Option<String>> = c.query_row("SELECT team_id FROM templates WHERE id = ?1", [t], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
        let team = match team {
            None => return Err("template does not exist".into()),
            Some(None) => return Err("portal forms are team templates; workspace templates are not available here".into()),
            Some(Some(team)) => team,
        };
        match teams.iter_mut().find(|(id, _)| *id == team) {
            Some((_, list)) if !list.contains(t) => list.push(t.clone()),
            Some(_) => {}
            None => teams.push((team, vec![t.clone()])),
        }
    }
    Ok(teams.into_iter().map(|(team, ids)| json!({ "team_id": team, "template_ids": ids })).collect())
}

// ---- settings API -----------------------------------------------------------------------------

pub fn router(state: AskState) -> Router {
    Router::new()
        .route("/api/asks/portal", get(get_settings).put(put_settings))
        .route("/api/asks/portal/domain/verify", post(verify_domain))
        .route("/api/asks/portal/pages", post(create_page))
        .route("/api/asks/portal/pages/{id}", put(update_page).delete(delete_page))
        .route("/asks", get(home))
        .route("/asks/sign-in", get(sign_in))
        .route("/asks/sign-out", post(sign_out))
        .route("/asks/saml/metadata", get(metadata))
        .route("/asks/saml/acs", post(acs))
        .route("/asks/{slug}", get(page_view))
        .route("/asks/{slug}/{template}", get(form_view).post(submit))
        .layer(axum::extract::DefaultBodyLimit::max(64 << 20))
        .with_state(state)
}

fn describe(st: &AskState, c: &Connection) -> rusqlite::Result<Json> {
    let s = settings(c)?;
    let base = base(st, &s);
    let a = asks::settings(c)?;
    let mut list = vec![];
    for p in pages(c)? {
        list.push(page_json(c, &p)?);
    }
    let sender_domain = s.sender_address.as_deref().and_then(|a| a.rsplit_once('@').map(|(_, d)| d.to_string()));
    let (from, reply_to) = (sender_from(c, st, &s)?, crate::inbound::email_address(&st.compat, &s.alias));
    Ok(json!({
        "enabled": a.allows_web_forms() && a.enabled,
        "web_forms": a.web_forms,
        "level": a.level,
        "portal_url": format!("{base}/asks"),
        "intake_address": reply_to,
        "domain": s.domain,
        "domain_verified": s.domain_verified,
        "domain_record": domain_record(&s),
        "sender_address": s.sender_address,
        "sender_domain": match &sender_domain { Some(d) => ask_email::domain_json(c, d)?, None => Json::Null },
        "replies_from": from,
        "saml": {
            "service_provider": sp_values(&base),
            "configured": s.idp_entity_id.is_some(),
            "idp_entity_id": s.idp_entity_id,
            "idp_sso_url": s.idp_sso_url,
            "idp_metadata_url": s.idp_metadata_url,
            "certificates": s.idp_certificates.len(),
        },
        "pages": list,
        "limits": { "pages": MAX_PAGES, "forms_per_page": MAX_FORMS_PER_PAGE },
    }))
}

fn sender_from(c: &Connection, cfg: &AskState, s: &PortalSettings) -> rusqlite::Result<String> {
    if let Some(a) = &s.sender_address
        && ask_email::domain_verified(c, a.rsplit_once('@').map(|(_, d)| d).unwrap_or_default())?
    {
        return Ok(a.clone());
    }
    let _ = cfg;
    Ok(ask_email::default_sender())
}

async fn get_settings(State(st): State<AskState>, headers: HeaderMap) -> Response {
    if let Err(r) = manager(&st, &headers) {
        return r;
    }
    match st.store.with_conn(|c| describe(&st, c)) {
        Ok(v) => ok(v),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `PUT /api/asks/portal` `{domain?, sender_address?, metadata_xml? | metadata_url?}`.
async fn put_settings(State(st): State<AskState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json::Object(input)) = serde_json::from_slice::<Json>(&body) else { return err(StatusCode::BAD_REQUEST, "send a JSON object") };
    if let Some(k) = input.keys().find(|k| !["domain", "sender_address", "metadata_xml", "metadata_url", "clear_saml"].contains(&k.as_str())) {
        return err(StatusCode::BAD_REQUEST, format!("`{k}` is not a portal setting"));
    }
    // Identity provider metadata, read with workspace SSO's parser.
    let meta = if input.contains_key("metadata_xml") || input.contains_key("metadata_url") {
        let auth_state = crate::auth::AuthState { store: st.store.clone(), config: st.auth.clone() };
        match saml::metadata_from(&auth_state, &input).await {
            Ok(Some(m)) => Some(m),
            Ok(None) => return err(StatusCode::BAD_REQUEST, "send metadata_xml or metadata_url"),
            Err(e) => return err(StatusCode::BAD_REQUEST, e),
        }
    } else {
        None
    };
    let now_ms = st.store.now_ms();
    let now = crate::time::format_ts(now_ms);
    let origin = Origin::from_headers(&headers);
    let r = st.store.with_conn(|c| -> Result<Json, String> {
        let e = |e: rusqlite::Error| e.to_string();
        if let Some(v) = input.get("domain") {
            let d = match v {
                Json::Null => None,
                Json::String(s) if s.trim().is_empty() => None,
                Json::String(s) => Some(crate::identity::normalize_domain(s).ok_or("that is not a domain name")?),
                _ => return Err("domain must be a host name such as asks.acme.com".into()),
            };
            let before = settings(c).map_err(e)?.domain;
            if before != d {
                // A new domain needs proving again, and switching moves the SAML URLs.
                c.execute("UPDATE ask_portal SET domain = ?1, domain_verified = 0, domain_checked_at = NULL, updated_at = ?2 WHERE id = 1", params![d, now]).map_err(e)?;
            }
        }
        if let Some(v) = input.get("sender_address") {
            let a = match v {
                Json::Null => None,
                Json::String(s) if s.trim().is_empty() => None,
                Json::String(s) => Some(crate::auth::normalize_email(s).ok_or("sender_address is not an email address")?),
                _ => return Err("sender_address must be an email address".into()),
            };
            if let Some(a) = &a {
                ask_email::ensure_domain(c, a.rsplit_once('@').map(|(_, d)| d).unwrap_or_default(), &now).map_err(e)?;
            }
            c.execute("UPDATE ask_portal SET sender_address = ?1, updated_at = ?2 WHERE id = 1", params![a, now]).map_err(e)?;
        }
        if let Some((m, url)) = &meta {
            c.execute(
                "UPDATE ask_portal SET idp_entity_id = ?1, idp_sso_url = ?2, idp_certificates = ?3, idp_metadata_url = ?4, updated_at = ?5 WHERE id = 1",
                params![m.entity_id, m.sso_url, serde_json::to_string(&m.certificates).unwrap_or_default(), url, now],
            )
            .map_err(e)?;
            audit::log(c, &origin, now_ms, "asks.portal_saml_configured", Some(&user), None, json!({ "entity_id": m.entity_id })).map_err(e)?;
        }
        if input.get("clear_saml") == Some(&json!(true)) {
            c.execute("UPDATE ask_portal SET idp_entity_id = NULL, idp_sso_url = NULL, idp_certificates = NULL, idp_metadata_url = NULL, updated_at = ?1 WHERE id = 1", [&now]).map_err(e)?;
        }
        describe(&st, c).map_err(e)
    });
    match r {
        Ok(v) => ok(v),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

/// `POST /api/asks/portal/domain/verify`: look up the domain's TXT record, and the sender
/// domain's records.
async fn verify_domain(State(st): State<AskState>, headers: HeaderMap) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let s = match st.store.with_conn(settings) {
        Ok(s) => s,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let Some(domain) = s.domain.clone() else { return err(StatusCode::BAD_REQUEST, "set a custom domain first") };
    let resolver = match ask_email::resolver(&st) {
        Ok(r) => r,
        Err(e) => return err(StatusCode::BAD_GATEWAY, e),
    };
    let want = format!("tangent-portal-verification={}", s.domain_token);
    let found = resolver.txt(&format!("_tangent-portal.{domain}")).await.unwrap_or_default();
    let verified = found.iter().any(|v| v.trim() == want);
    if let Some(sender) = s.sender_address.as_deref().and_then(|a| a.rsplit_once('@').map(|(_, d)| d.to_string()))
        && let Err(e) = ask_email::verify_domain(&st, &sender).await
    {
        tracing::warn!("sender domain check failed: {e}");
    }
    let now_ms = st.store.now_ms();
    let origin = Origin::from_headers(&headers);
    let r = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        c.execute("UPDATE ask_portal SET domain_verified = ?1, domain_checked_at = ?2 WHERE id = 1", params![verified, crate::time::format_ts(now_ms)])?;
        if verified && !s.domain_verified {
            audit::log(c, &origin, now_ms, "asks.portal_domain_verified", Some(&user), Some(("domain", &domain)), json!({}))?;
        }
        let mut v = describe(&st, c)?;
        v["found"] = json!(found);
        Ok(v)
    });
    match r {
        Ok(v) => ok(v),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn template_ids(v: Option<&Json>) -> Result<Option<Vec<String>>, String> {
    match v {
        None => Ok(None),
        Some(Json::Array(a)) if a.iter().all(Json::is_string) => Ok(Some(a.iter().filter_map(Json::as_str).map(str::to_string).collect())),
        Some(_) => Err("template_ids must be a list of template ids".into()),
    }
}

/// `POST /api/asks/portal/pages` `{name, description?, slug?, template_ids?, reply_format?}`.
async fn create_page(State(st): State<AskState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json::Object(input)) = serde_json::from_slice::<Json>(&body) else { return err(StatusCode::BAD_REQUEST, "send a JSON object with `name`") };
    let Some(name) = input.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string) else { return err(StatusCode::BAD_REQUEST, "a page needs a name") };
    let ids = match template_ids(input.get("template_ids")) {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let prep = st.store.with_conn(|c| -> Result<(Vec<Json>, String, i64), String> {
        let count: i64 = c.query_row("SELECT COUNT(*) FROM ask_portal_pages", [], |r| r.get(0)).map_err(|e| e.to_string())?;
        if count as usize >= MAX_PAGES {
            return Err(format!("the portal has at most {MAX_PAGES} pages"));
        }
        let slug = match input.get("slug").and_then(Json::as_str) {
            Some(s) if valid_slug(s) => s.to_string(),
            Some(_) => return Err("the URL may use lowercase letters, digits and '-' (at most 48)".into()),
            None => {
                let base = Some(slugify(&name)).filter(|s| valid_slug(s)).unwrap_or_else(|| "requests-page".into());
                let mut slug = base.clone();
                let mut n = 2;
                while c.query_row("SELECT COUNT(*) FROM ask_portal_pages WHERE slug = ?1", [&slug], |r| r.get::<_, i64>(0)).map_err(|e| e.to_string())? > 0 {
                    slug = format!("{base}-{n}");
                    n += 1;
                }
                slug
            }
        };
        let taken: i64 = c.query_row("SELECT COUNT(*) FROM ask_portal_pages WHERE slug = ?1", [&slug], |r| r.get(0)).map_err(|e| e.to_string())?;
        if taken > 0 {
            return Err("another page has that URL".into());
        }
        Ok((teams_for(c, &ids)?, slug, count))
    });
    let (teams, slug, position) = match prep {
        Ok(v) => v,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let id = uuid::Uuid::new_v4().to_string();
    let data = json!({ "name": name, "kind": "portal", "teams": teams, "allow_no_template": false }).as_object().cloned().unwrap_or_default();
    if let Err(e) = st.store.mutate_from(&user, None, &[Mutation { mutation_id: None, entity: "intake_channels".into(), id: id.clone(), kind: "create".into(), data }], Origin::from_headers(&headers)) {
        return err(StatusCode::BAD_REQUEST, e.message);
    }
    let description = input.get("description").and_then(Json::as_str).unwrap_or("").trim().to_string();
    let reply = input.get("reply_format").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let now = crate::time::format_ts(st.store.now_ms());
    let r = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        c.execute("INSERT INTO ask_portal_pages (channel_id, slug, description, reply_format, position, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![id, slug, description, reply, position, now])?;
        let p = pages(c)?.into_iter().find(|p| p.channel_id == id);
        match p {
            Some(p) => page_json(c, &p),
            None => Ok(Json::Null),
        }
    });
    match r {
        Ok(v) => (StatusCode::CREATED, axum::Json(v)).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn update_page(State(st): State<AskState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json::Object(input)) = serde_json::from_slice::<Json>(&body) else { return err(StatusCode::BAD_REQUEST, "send a JSON object") };
    if let Some(k) = input.keys().find(|k| !["name", "description", "slug", "template_ids", "reply_format", "position"].contains(&k.as_str())) {
        return err(StatusCode::BAD_REQUEST, format!("`{k}` is not a page setting"));
    }
    let exists: i64 = st.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ask_portal_pages WHERE channel_id = ?1", [&id], |r| r.get(0))).unwrap_or(0);
    if exists == 0 {
        return err(StatusCode::NOT_FOUND, "no such page");
    }
    let mut data = Map::new();
    if let Some(n) = input.get("name") {
        data.insert("name".into(), n.clone());
    }
    match template_ids(input.get("template_ids")) {
        Ok(Some(ids)) => match st.store.with_conn(|c| teams_for(c, &ids)) {
            Ok(t) => {
                data.insert("teams".into(), Json::Array(t));
            }
            Err(e) => return err(StatusCode::BAD_REQUEST, e),
        },
        Ok(None) => {}
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    }
    if !data.is_empty()
        && let Err(e) = st.store.mutate_from(&user, None, &[Mutation { mutation_id: None, entity: "intake_channels".into(), id: id.clone(), kind: "update".into(), data }], Origin::from_headers(&headers))
    {
        return err(StatusCode::BAD_REQUEST, e.message);
    }
    let r = st.store.with_conn(|c| -> Result<Json, String> {
        let e = |e: rusqlite::Error| e.to_string();
        if let Some(s) = input.get("slug") {
            let s = s.as_str().filter(|s| valid_slug(s)).ok_or("the URL may use lowercase letters, digits and '-' (at most 48)")?;
            let taken: i64 = c.query_row("SELECT COUNT(*) FROM ask_portal_pages WHERE slug = ?1 AND channel_id != ?2", params![s, id], |r| r.get(0)).map_err(e)?;
            if taken > 0 {
                return Err("another page has that URL".into());
            }
            c.execute("UPDATE ask_portal_pages SET slug = ?1 WHERE channel_id = ?2", params![s, id]).map_err(e)?;
        }
        if let Some(d) = input.get("description") {
            c.execute("UPDATE ask_portal_pages SET description = ?1 WHERE channel_id = ?2", params![d.as_str().unwrap_or("").trim(), id]).map_err(e)?;
        }
        if let Some(rf) = input.get("reply_format") {
            let rf = rf.as_str().map(str::trim).filter(|s| !s.is_empty());
            c.execute("UPDATE ask_portal_pages SET reply_format = ?1 WHERE channel_id = ?2", params![rf, id]).map_err(e)?;
        }
        if let Some(p) = input.get("position").and_then(Json::as_i64) {
            c.execute("UPDATE ask_portal_pages SET position = ?1 WHERE channel_id = ?2", params![p, id]).map_err(e)?;
        }
        let p = pages(c).map_err(e)?.into_iter().find(|p| p.channel_id == id).ok_or("no such page")?;
        page_json(c, &p).map_err(e)
    });
    match r {
        Ok(v) => ok(v),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn delete_page(State(st): State<AskState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let exists: i64 = st.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ask_portal_pages WHERE channel_id = ?1", [&id], |r| r.get(0))).unwrap_or(0);
    if exists == 0 {
        return err(StatusCode::NOT_FOUND, "no such page");
    }
    if let Err(e) = st.store.mutate_from(&user, None, &[Mutation { mutation_id: None, entity: "intake_channels".into(), id: id.clone(), kind: "delete".into(), data: Map::new() }], Origin::from_headers(&headers)) {
        return err(StatusCode::BAD_REQUEST, e.message);
    }
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM ask_portal_pages WHERE channel_id = ?1", [&id]));
    ok(json!({ "deleted": id }))
}

// ---- HTML -------------------------------------------------------------------------------------

const STYLE: &str = r#"
:root { --ground:#f4f5f6; --panel:#fff; --ink:#17181b; --muted:#62666d; --line:#e1e2e5; --accent:#6e79d6; --accent-ink:#fff; --err:#d93f45; --ok:#27a644; color-scheme: light dark; }
@media (prefers-color-scheme: dark) { :root { --ground:#101113; --panel:#17181b; --ink:#f7f8f8; --muted:#8a8f98; --line:#2a2c30; --err:#f2777b; } }
* { box-sizing: border-box; }
body { margin:0; background:var(--ground); color:var(--ink); font:15px/1.5 -apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI", system-ui, sans-serif; }
header { display:flex; align-items:center; justify-content:space-between; gap:12px; max-width:46rem; margin:0 auto; padding:20px 16px 0; color:var(--muted); font-size:13px; }
header form { margin:0; } header button { background:none; border:0; color:var(--muted); font:inherit; cursor:pointer; padding:0; }
main { max-width:46rem; margin:16px auto 48px; padding:0 16px; }
.card { background:var(--panel); border:1px solid var(--line); border-radius:12px; padding:24px; }
h1 { font-size:22px; line-height:1.25; margin:0 0 6px; font-weight:650; letter-spacing:-0.01em; }
h2 { font-size:15px; margin:24px 0 8px; font-weight:600; }
p { margin:0 0 14px; } .muted { color:var(--muted); }
.list { list-style:none; margin:16px 0 0; padding:0; border:1px solid var(--line); border-radius:10px; overflow:hidden; background:var(--panel); }
.list li + li { border-top:1px solid var(--line); }
.list a { display:block; padding:14px 16px; color:inherit; text-decoration:none; } .list a:hover { background:color-mix(in srgb, var(--accent) 7%, transparent); }
.list strong { display:block; font-weight:560; } .list span { color:var(--muted); font-size:13px; }
label { display:block; font-size:13px; font-weight:560; margin:16px 0 6px; } .req { color:var(--err); }
input[type=text], input[type=date], textarea, select { width:100%; font:inherit; color:inherit; background:transparent; border:1px solid var(--line); border-radius:8px; padding:9px 11px; }
textarea { min-height:120px; resize:vertical; }
.check { display:flex; gap:8px; align-items:center; font-weight:400; margin:6px 0; }
.note { background:color-mix(in srgb, var(--accent) 8%, transparent); border-radius:8px; padding:10px 12px; color:var(--muted); font-size:14px; margin:16px 0 0; }
button.primary, a.primary { display:inline-flex; margin-top:22px; justify-content:center; font:inherit; font-weight:560; border:0; border-radius:8px; padding:10px 16px; background:var(--accent); color:var(--accent-ink); cursor:pointer; text-decoration:none; }
.error { color:var(--err); margin:12px 0 0; } .done::before { content:""; display:inline-block; width:10px; height:10px; border-radius:50%; background:var(--ok); margin-right:8px; }
.crumbs a { color:var(--muted); text-decoration:none; font-size:13px; }
"#;

/// `who`: the signed-in requester's name and the session's CSRF token, which the sign-out form
/// carries.
fn html(status: StatusCode, title: &str, workspace: &str, who: Option<(&str, &str)>, body: &str, script: Option<&str>) -> Response {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let sign_out = who
        .map(|(w, csrf)| format!(r#"<span>{} · <form method="post" action="/asks/sign-out" style="display:inline"><input type="hidden" name="csrf" value="{}"><button type="submit">Sign out</button></form></span>"#, escape(w), escape(csrf)))
        .unwrap_or_default();
    let script = script.map(|s| format!(r#"<script nonce="{nonce}">{s}</script>"#)).unwrap_or_default();
    let page = format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta name="robots" content="noindex"><title>{t}</title><style nonce="{nonce}">{STYLE}</style></head><body><header><span>{ws} requests</span>{sign_out}</header><main>{body}</main>{script}</body></html>"#,
        t = escape(title),
        ws = escape(workspace),
    );
    let csp = format!("default-src 'none'; style-src 'nonce-{nonce}'; script-src 'nonce-{nonce}'; img-src 'self' data:; form-action 'self' https:; base-uri 'none'; frame-ancestors 'none'");
    let mut res = (status, page).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    if let Ok(v) = HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    res
}

fn redirect(to: &str) -> Response {
    let mut res = StatusCode::SEE_OTHER.into_response();
    if let Ok(v) = HeaderValue::from_str(to) {
        res.headers_mut().insert(header::LOCATION, v);
    }
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

fn workspace(c: &Connection) -> String {
    c.query_row("SELECT name FROM workspace LIMIT 1", [], |r| r.get(0)).unwrap_or_else(|_| "Tangent".into())
}

fn notice(st: &AskState, status: StatusCode, title: &str, text: &str) -> Response {
    let ws = st.store.with_conn(workspace);
    html(status, title, &ws, None, &format!(r#"<div class="card"><h1>{}</h1><p class="muted">{}</p></div>"#, escape(title), escape(text)), None)
}

/// Portal sessions: the signed-in requester.
#[derive(Clone, Debug)]
struct Session {
    email: String,
    name: Option<String>,
    csrf: String,
}

fn cookie(headers: &HeaderMap) -> Option<String> {
    headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|p| p.trim().strip_prefix(&format!("{COOKIE}=")).map(str::to_string))
}

fn session(st: &AskState, headers: &HeaderMap) -> Option<Session> {
    let token = cookie(headers)?;
    let hash = crate::store::hash_token(&token);
    let now = st.store.now_ms();
    st.store
        .with_conn(|c| c.query_row("SELECT email, name, csrf FROM ask_portal_sessions WHERE token_hash = ?1 AND expires_ms > ?2", params![hash, now], |r| Ok(Session { email: r.get(0)?, name: r.get(1)?, csrf: r.get(2)? })).optional())
        .ok()
        .flatten()
}

/// Whether the portal is open: Asks on, web forms on (advanced), and an identity provider set.
fn ready(st: &AskState) -> Result<PortalSettings, Response> {
    let (a, s) = st.store.with_conn(|c| -> rusqlite::Result<_> { Ok((asks::settings(c)?, settings(c)?)) }).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if !(a.enabled && a.allows_web_forms()) {
        return Err(notice(st, StatusCode::NOT_FOUND, "Requests aren't open here", "This workspace has not turned on web forms for Asks."));
    }
    if s.idp_entity_id.is_none() {
        return Err(notice(st, StatusCode::SERVICE_UNAVAILABLE, "Sign-in isn't set up yet", "An admin needs to finish the SAML setup for the request portal."));
    }
    Ok(s)
}

/// The signed-in requester, or a redirect to sign in that comes back to `here`.
fn signed_in(st: &AskState, headers: &HeaderMap, here: &str) -> Result<(PortalSettings, Session), Response> {
    let s = ready(st)?;
    match session(st, headers) {
        Some(sess) => Ok((s, sess)),
        None => Err(redirect(&format!("/asks/sign-in?to={}", serde_urlencoded::to_string([("", here)]).unwrap_or_default().trim_start_matches('=')))),
    }
}

async fn home(State(st): State<AskState>, headers: HeaderMap) -> Response {
    let (_, sess) = match signed_in(&st, &headers, "/asks") {
        Ok(v) => v,
        Err(r) => return r,
    };
    let (ws, list, mine) = st.store.with_conn(|c| {
        let mine: Vec<(String, String, String)> = c
            .prepare(
                "SELECT i.title, (SELECT key FROM teams t WHERE t.id = i.team_id) || '-' || i.number, COALESCE((SELECT name FROM workflow_states s WHERE s.id = i.state_id), '') \
                 FROM asks a JOIN issues i ON i.id = a.issue_id JOIN intake_channels ch ON ch.id = a.channel_id WHERE ch.kind = 'portal' AND lower(a.requester_email) = lower(?1) ORDER BY a.created_at DESC LIMIT 20",
            )
            .and_then(|mut s| s.query_map([&sess.email], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>())
            .unwrap_or_default();
        (workspace(c), pages(c).unwrap_or_default(), mine)
    });
    let items: String = list
        .iter()
        .filter(|p| !p.forms.is_empty())
        .map(|p| format!(r#"<li><a href="/asks/{}"><strong>{}</strong><span>{}</span></a></li>"#, escape(&p.slug), escape(&p.name), escape(&p.description)))
        .collect();
    let items = if items.is_empty() { r#"<p class="muted">No request pages are published yet.</p>"#.to_string() } else { format!(r#"<ul class="list">{items}</ul>"#) };
    let mine = if mine.is_empty() {
        String::new()
    } else {
        let rows: String = mine.iter().map(|(t, id, s)| format!(r#"<li><a><strong>{}</strong><span>{} · {}</span></a></li>"#, escape(t), escape(id), escape(s))).collect();
        format!(r#"<h2>Your requests</h2><ul class="list">{rows}</ul>"#)
    };
    let body = format!(r#"<h1>How can we help?</h1><p class="muted">Pick the area your request is about.</p>{items}{mine}"#);
    html(StatusCode::OK, &format!("{ws} requests"), &ws, Some((sess.name.as_deref().unwrap_or(&sess.email), sess.csrf.as_str())), &body, None)
}

fn find_page(st: &AskState, slug: &str) -> Option<Page> {
    st.store.with_conn(pages).ok()?.into_iter().find(|p| p.slug == slug)
}

async fn page_view(State(st): State<AskState>, headers: HeaderMap, Path(slug): Path<String>) -> Response {
    let (_, sess) = match signed_in(&st, &headers, &format!("/asks/{slug}")) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(p) = find_page(&st, &slug) else { return notice(&st, StatusCode::NOT_FOUND, "Page not found", "This request page doesn't exist or was removed.") };
    let (ws, forms) = st.store.with_conn(|c| {
        let forms: Vec<(String, String, String)> = p
            .forms
            .iter()
            .filter_map(|(id, _)| c.query_row("SELECT name, COALESCE(description, '') FROM templates WHERE id = ?1", [id], |r| Ok((id.clone(), r.get(0)?, r.get(1)?))).ok())
            .collect();
        (workspace(c), forms)
    });
    let items: String = forms.iter().map(|(id, n, d)| format!(r#"<li><a href="/asks/{}/{}"><strong>{}</strong><span>{}</span></a></li>"#, escape(&p.slug), escape(id), escape(n), escape(d))).collect();
    let body = format!(
        r#"<p class="crumbs"><a href="/asks">All pages</a></p><h1>{}</h1><p class="muted">{}</p><ul class="list">{items}</ul>"#,
        escape(&p.name),
        escape(&p.description)
    );
    html(StatusCode::OK, &p.name, &ws, Some((sess.name.as_deref().unwrap_or(&sess.email), sess.csrf.as_str())), &body, None)
}

fn template_row(st: &AskState, p: &Page, template: &str) -> Option<Json> {
    if !p.forms.iter().any(|(t, _)| t == template) {
        return None;
    }
    st.store.with_conn(|c| crate::store::read_row(c, &crate::schema::TEMPLATES, template).ok().flatten())
}

/// The form for a template: its inputs (form templates) or a title and description (standard).
fn render_form(p: &Page, t: &Json, csrf: &str, values: &HashMap<String, Vec<String>>, error: Option<&str>) -> String {
    let v1 = |k: &str| values.get(k).and_then(|v| v.first()).cloned().unwrap_or_default();
    let mut fields = String::new();
    let form: Vec<Json> = if t["kind"] == "form" { t["form"].as_array().cloned().unwrap_or_default() } else { vec![] };
    let maps_title = form.iter().any(|f| f["maps_to"] == "title");
    if form.is_empty() || !maps_title {
        fields.push_str(&format!(r#"<label for="f-title">Title{}</label><input type="text" id="f-title" name="title" value="{}"{}>"#, if form.is_empty() { r#" <span class="req">*</span>"# } else { "" }, escape(&v1("title")), if form.is_empty() { " required" } else { "" }));
    }
    if form.is_empty() {
        let body = if v1("description").is_empty() { t["body"].as_str().unwrap_or("").to_string() } else { v1("description") };
        fields.push_str(&format!(r#"<label for="f-description">Description</label><textarea id="f-description" name="description">{}</textarea>"#, escape(&body)));
    }
    let mut multipart = false;
    for f in &form {
        let id = f["id"].as_str().unwrap_or_default();
        let label = escape(f["label"].as_str().unwrap_or(id));
        let req = f["required"].as_bool() == Some(true);
        let star = if req { r#" <span class="req">*</span>"# } else { "" };
        let rq = if req && f["type"] != "checkboxes" && f["type"] != "upload" { " required" } else { "" };
        let name = format!("f.{}", escape(id));
        let options: Vec<String> = f["options"].as_array().into_iter().flatten().filter_map(|o| o.as_str().map(str::to_string)).collect();
        match f["type"].as_str().unwrap_or("text") {
            "instructions" => fields.push_str(&format!(r#"<p class="note">{label}</p>"#)),
            "textarea" => fields.push_str(&format!(r#"<label for="{name}">{label}{star}</label><textarea id="{name}" name="{name}"{rq}>{}</textarea>"#, escape(&v1(&format!("f.{id}"))))),
            "dropdown" => {
                let cur = v1(&format!("f.{id}"));
                let opts: String = options.iter().map(|o| format!(r#"<option{}>{}</option>"#, if *o == cur { " selected" } else { "" }, escape(o))).collect();
                fields.push_str(&format!(r#"<label for="{name}">{label}{star}</label><select id="{name}" name="{name}"{rq}><option value="">Choose…</option>{opts}</select>"#));
            }
            "checkboxes" => {
                let cur = values.get(&format!("f.{id}")).cloned().unwrap_or_default();
                let boxes: String = options.iter().map(|o| format!(r#"<label class="check"><input type="checkbox" name="{name}" value="{v}"{c}> {v}</label>"#, v = escape(o), c = if cur.contains(o) { " checked" } else { "" })).collect();
                fields.push_str(&format!(r#"<label>{label}{star}</label>{boxes}"#));
            }
            "date" => fields.push_str(&format!(r#"<label for="{name}">{label}{star}</label><input type="date" id="{name}" name="{name}" value="{}"{rq}>"#, escape(&v1(&format!("f.{id}"))))),
            "upload" => {
                multipart = true;
                fields.push_str(&format!(r#"<label for="{name}">{label}{star}</label><input type="file" id="{name}" name="{name}" multiple>"#));
            }
            _ => fields.push_str(&format!(r#"<label for="{name}">{label}{star}</label><input type="text" id="{name}" name="{name}" value="{}"{rq}>"#, escape(&v1(&format!("f.{id}"))))),
        }
    }
    let enc = if multipart { r#" enctype="multipart/form-data""# } else { "" };
    let error = error.map(|e| format!(r#"<p class="error" role="alert">{}</p>"#, escape(e))).unwrap_or_default();
    format!(
        r#"<p class="crumbs"><a href="/asks/{slug}">{page}</a></p><div class="card"><h1>{name}</h1><p class="muted">{desc}</p><form method="post"{enc}><input type="hidden" name="csrf" value="{csrf}">{fields}{error}<button class="primary" type="submit">Submit request</button></form></div>"#,
        slug = escape(&p.slug),
        page = escape(&p.name),
        name = escape(t["name"].as_str().unwrap_or("Request")),
        desc = escape(t["description"].as_str().unwrap_or("")),
        csrf = escape(csrf),
    )
}

async fn form_view(State(st): State<AskState>, headers: HeaderMap, Path((slug, template)): Path<(String, String)>) -> Response {
    let (_, sess) = match signed_in(&st, &headers, &format!("/asks/{slug}/{template}")) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(p) = find_page(&st, &slug) else { return notice(&st, StatusCode::NOT_FOUND, "Page not found", "This request page doesn't exist or was removed.") };
    let Some(t) = template_row(&st, &p, &template) else { return notice(&st, StatusCode::NOT_FOUND, "Form not found", "This form isn't on this page any more.") };
    let ws = st.store.with_conn(workspace);
    let body = render_form(&p, &t, &sess.csrf, &HashMap::new(), None);
    html(StatusCode::OK, t["name"].as_str().unwrap_or("Request"), &ws, Some((sess.name.as_deref().unwrap_or(&sess.email), sess.csrf.as_str())), &body, None)
}

/// `POST /asks/<page>/<template>`: file the request, start its thread and send the confirmation.
async fn submit(State(st): State<AskState>, headers: HeaderMap, Path((slug, template)): Path<(String, String)>, body: Bytes) -> Response {
    let (_, sess) = match signed_in(&st, &headers, &format!("/asks/{slug}/{template}")) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(p) = find_page(&st, &slug) else { return notice(&st, StatusCode::NOT_FOUND, "Page not found", "This request page doesn't exist or was removed.") };
    let Some(t) = template_row(&st, &p, &template) else { return notice(&st, StatusCode::NOT_FOUND, "Form not found", "This form isn't on this page any more.") };
    let ct = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let fields = match crate::mime::parse_form(&ct, &body) {
        Ok(f) => f,
        Err(e) => return notice(&st, StatusCode::BAD_REQUEST, "The form could not be read", &e),
    };
    let csrf_ok = fields.iter().any(|f| f.name == "csrf" && f.filename.is_none() && f.text() == sess.csrf);
    if !csrf_ok {
        return notice(&st, StatusCode::FORBIDDEN, "This form expired", "Open the form again and resubmit.");
    }
    let mut values: HashMap<String, Vec<String>> = HashMap::new();
    let mut answers = Map::new();
    let mut upload_errors = vec![];
    for f in &fields {
        if f.filename.is_some() {
            if f.data.is_empty() {
                continue;
            }
            let Some(id) = f.name.strip_prefix("f.") else { continue };
            match crate::files::save(&st.store, &f.data, f.content_type.as_deref().unwrap_or("application/octet-stream"), f.filename.as_deref().unwrap_or("upload"), None) {
                Ok(saved) => {
                    let fid = saved["id"].as_str().unwrap_or_default().to_string();
                    let now = crate::time::format_ts(st.store.now_ms());
                    let _ = st.store.with_conn(|c| c.execute("INSERT OR IGNORE INTO ask_channel_files (file_id, channel_id, created_at) VALUES (?1, ?2, ?3)", params![fid, p.channel_id, now]));
                    let e = answers.entry(id.to_string()).or_insert_with(|| json!([]));
                    if let Some(a) = e.as_array_mut() {
                        a.push(json!(fid));
                    }
                }
                Err((_, why)) => upload_errors.push(why),
            }
            continue;
        }
        let text = f.text();
        values.entry(f.name.clone()).or_default().push(text.clone());
        if let Some(id) = f.name.strip_prefix("f.")
            && !text.trim().is_empty()
        {
            match answers.get_mut(id) {
                Some(Json::Array(a)) => a.push(json!(text)),
                Some(prev) => *prev = json!([prev.clone(), text]),
                None => {
                    answers.insert(id.to_string(), json!(text));
                }
            }
        }
    }
    let ws = st.store.with_conn(workspace);
    let who = sess.name.clone().unwrap_or_else(|| sess.email.clone());
    if let Some(e) = upload_errors.first() {
        return html(StatusCode::BAD_REQUEST, "Request", &ws, Some((who.as_str(), sess.csrf.as_str())), &render_form(&p, &t, &sess.csrf, &values, Some(&format!("A file was not accepted: {e}"))), None);
    }
    let v1 = |k: &str| values.get(k).and_then(|v| v.first()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let input = asks::AskInput {
        title: v1("title"),
        description: v1("description"),
        requester: asks::Requester { name: sess.name.clone(), email: Some(sess.email.clone()), external_id: None, verified: true },
        template: Some(template.clone()),
        fields: answers,
        ..Default::default()
    };
    let filed = match asks::file_ask(&st.store, &st.compat.public_url, &p.channel_id, &input) {
        Ok(asks::Outcome::Filed(b)) => b,
        Ok(asks::Outcome::Duplicate(b)) | Ok(asks::Outcome::Skipped(b)) => b,
        Err(r) => {
            let msg = if r.missing.is_empty() { r.message } else { format!("Fill in: {}", r.missing.join(", ")) };
            return html(StatusCode::BAD_REQUEST, "Request", &ws, Some((who.as_str(), sess.csrf.as_str())), &render_form(&p, &t, &sess.csrf, &values, Some(&msg)), None);
        }
    };
    let ask_id = filed["ask_id"].as_str().unwrap_or_default().to_string();
    let issue_id = filed["issue_id"].as_str().unwrap_or_default().to_string();
    let identifier = filed["identifier"].as_str().unwrap_or_default().to_string();
    let (title, description) = st.store.with_conn(|c| {
        crate::lookup::issue(c, &issue_id).map(|i| (i["title"].as_str().unwrap_or("").to_string(), i["description"].as_str().unwrap_or("").to_string())).unwrap_or_default()
    });
    if let Err(e) = ask_email::open_thread(&st.store, &ask_id, &issue_id, &p.channel_id, &title, &description, &who, &sess.email) {
        tracing::warn!("the portal request's thread was not started: {e}");
    }
    let now = crate::time::format_ts(st.store.now_ms());
    let reply = p.reply_format.clone().unwrap_or_else(|| DEFAULT_CONFIRMATION.to_string());
    let _ = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let text = ask_email::fill(c, &ask_id, &reply)?;
        ask_email::queue(c, &st.compat, &ask_id, "confirmation", Some(format!("{title} [{identifier}]")), text, None, &now)?;
        Ok(())
    });
    let body = format!(
        r#"<div class="card"><h1 class="done">Request sent</h1><p>Your request <strong>{id}</strong>, “{t}”, is with the team.</p><p class="muted">We emailed a confirmation to {email}. Reply to that email to add details; the team answers there.</p><a class="primary" href="/asks">Back to all pages</a></div>"#,
        id = escape(&identifier),
        t = escape(&title),
        email = escape(&sess.email)
    );
    html(StatusCode::CREATED, "Request sent", &ws, Some((who.as_str(), sess.csrf.as_str())), &body, None)
}

pub const DEFAULT_CONFIRMATION: &str = "Hi {requester_name},\n\nWe received your request {identifier}: {issue_title}. The {team} team will reply in this email thread.\n\nReply to this email to add anything.\n";

// ---- SAML -------------------------------------------------------------------------------------

async fn sign_in(State(st): State<AskState>, headers: HeaderMap, axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>) -> Response {
    let s = match ready(&st) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if session(&st, &headers).is_some() {
        return redirect(q.get("to").filter(|t| t.starts_with("/asks")).map(String::as_str).unwrap_or("/asks"));
    }
    let base = base(&st, &s);
    let now = st.store.now_ms();
    let id = format!("_{}", uuid::Uuid::new_v4().simple());
    let _ = st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute("DELETE FROM ask_portal_saml WHERE expires_ms < ?1", [now])?;
        c.execute("INSERT INTO ask_portal_saml (id, kind, expires_ms) VALUES (?1, 'request', ?2)", params![id, now + REQUEST_TTL_MS])?;
        Ok(())
    });
    let sso = s.idp_sso_url.clone().unwrap_or_default();
    let xml = saml::authn_request_at(&id, &saml::iso(now), &sso, &format!("{base}/asks/saml/acs"), &format!("{base}/asks/saml/metadata"));
    let encoded = STANDARD.encode(saml::deflate_stored(xml.as_bytes()));
    let relay = q.get("to").filter(|t| t.starts_with("/asks")).cloned().unwrap_or_else(|| "/asks".into());
    let query = serde_urlencoded::to_string([("SAMLRequest", encoded.as_str()), ("RelayState", relay.as_str())]).unwrap_or_default();
    let sep = if sso.contains('?') { '&' } else { '?' };
    redirect(&format!("{sso}{sep}{query}"))
}

async fn metadata(State(st): State<AskState>) -> Response {
    let s = st.store.with_conn(settings).unwrap_or_default();
    let base = base(&st, &s);
    let xml = format!(
        r#"<?xml version="1.0"?><md:EntityDescriptor xmlns:md="{}" entityID="{e}"><md:SPSSODescriptor AuthnRequestsSigned="false" WantAssertionsSigned="true" protocolSupportEnumeration="{}"><md:NameIDFormat>urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress</md:NameIDFormat><md:AssertionConsumerService Binding="{}" Location="{a}" index="0" isDefault="true"/></md:SPSSODescriptor></md:EntityDescriptor>"#,
        saml::METADATA,
        saml::PROTOCOL,
        saml::HTTP_POST,
        e = escape(&format!("{base}/asks/saml/metadata")),
        a = escape(&format!("{base}/asks/saml/acs")),
    );
    let mut res = (StatusCode::OK, xml).into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/samlmetadata+xml"));
    res
}

fn secure(st: &AskState, s: &PortalSettings) -> bool {
    base(st, s).starts_with("https://")
}

/// `POST /asks/saml/acs`: check the identity provider's response and start a portal session.
async fn acs(State(st): State<AskState>, body: Bytes) -> Response {
    let s = match ready(&st) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let form: HashMap<String, String> = serde_urlencoded::from_bytes(&body).unwrap_or_default();
    let Some(xml) = form.get("SAMLResponse").and_then(|b| STANDARD.decode(b.trim()).ok()).and_then(|b| String::from_utf8(b).ok()) else {
        return notice(&st, StatusCode::BAD_REQUEST, "Sign-in failed", "The identity provider sent no SAML response.");
    };
    let base = base(&st, &s);
    let keys: Vec<Vec<u8>> = s.idp_certificates.iter().filter_map(|b| crate::identity::xmldsig::cert_der(b).ok().and_then(|d| crate::identity::xmldsig::cert_info(&d).ok())).map(|i| i.rsa_public_key).collect();
    let idp = saml::IdpKeys { id: "asks-portal".into(), entity_id: s.idp_entity_id.clone().unwrap_or_default(), keys };
    let now = st.store.now_ms();
    let signed = match saml::read_response_at(&xml, &format!("{base}/asks/saml/acs"), &format!("{base}/asks/saml/metadata"), &[idp], now) {
        Ok(v) => v,
        Err(e) => return notice(&st, StatusCode::FORBIDDEN, "Sign-in failed", &e),
    };
    let checked = st.store.with_conn(|c| -> rusqlite::Result<Result<(), &'static str>> {
        if let Some(irt) = &signed.in_response_to {
            let n = c.execute("DELETE FROM ask_portal_saml WHERE id = ?1 AND kind = 'request' AND expires_ms >= ?2", params![irt, now])?;
            if n == 0 {
                return Ok(Err("This sign-in was not started here or has expired. Try again."));
            }
        }
        let used: i64 = c.query_row("SELECT COUNT(*) FROM ask_portal_saml WHERE id = ?1 AND kind = 'assertion'", [&signed.assertion_id], |r| r.get(0))?;
        if used > 0 {
            return Ok(Err("This sign-in was already used."));
        }
        c.execute("INSERT INTO ask_portal_saml (id, kind, expires_ms) VALUES (?1, 'assertion', ?2)", params![signed.assertion_id, signed.expires_ms.max(now) + 5 * 60 * 1000])?;
        Ok(Ok(()))
    });
    match checked {
        Ok(Ok(())) => {}
        Ok(Err(why)) => return notice(&st, StatusCode::FORBIDDEN, "Sign-in failed", why),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let csrf = uuid::Uuid::new_v4().simple().to_string();
    let _ = st.store.with_conn(|c| {
        c.execute("DELETE FROM ask_portal_sessions WHERE expires_ms < ?1", [now])?;
        c.execute(
            "INSERT INTO ask_portal_sessions (token_hash, email, name, csrf, expires_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![crate::store::hash_token(&token), signed.email, signed.name, csrf, now + SESSION_MS],
        )
    });
    let to = form.get("RelayState").filter(|t| t.starts_with("/asks") && !t.starts_with("/asks/saml")).cloned().unwrap_or_else(|| "/asks".into());
    let mut res = redirect(&to);
    let c = format!("{COOKIE}={token}; Path=/asks; HttpOnly; SameSite=Lax; Max-Age={}{}", SESSION_MS / 1000, if secure(&st, &s) { "; Secure" } else { "" });
    if let Ok(v) = HeaderValue::from_str(&c) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    res
}

/// `POST /asks/sign-out`: needs the session's CSRF token (the header's sign-out form carries
/// it), so another site can't sign a requester out.
async fn sign_out(State(st): State<AskState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(sess) = session(&st, &headers) {
        let ct = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let fields = crate::mime::parse_form(&ct, &body).unwrap_or_default();
        if !fields.iter().any(|f| f.name == "csrf" && f.filename.is_none() && f.text() == sess.csrf) {
            return notice(&st, StatusCode::FORBIDDEN, "This page expired", "Open the portal again and sign out from there.");
        }
    }
    if let Some(t) = cookie(&headers) {
        let _ = st.store.with_conn(|c| c.execute("DELETE FROM ask_portal_sessions WHERE token_hash = ?1", [crate::store::hash_token(&t)]));
    }
    let mut res = notice(&st, StatusCode::OK, "Signed out", "You are signed out of the request portal.");
    res.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_static("tangent_asks=; Path=/asks; HttpOnly; SameSite=Lax; Max-Age=0"));
    res
}
