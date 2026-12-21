//! Jira sync (INT-28 to INT-40): Jira Cloud and Server spaces kept in step with Tangent teams.
//!
//! - **Sites** (INT-28, INT-29, INT-39): an admin connects a Jira site with an account's API
//!   token (Cloud: email + token; Server/DC: username + personal access token), or a service
//!   account's token. Tangent installs its webhook through Jira's REST API unless "Manual
//!   webhook" is ticked (a service account forces it on, as service accounts can't create
//!   webhooks): then Tangent shows the webhook URL for a Jira admin to install, and the admin
//!   saves the secret they chose. Any number of sites can be connected. The credentials are a
//!   workspace connection (`connections.rs`, encrypted); health is recorded on every call.
//! - **Mappings** (INT-30, INT-31): each Jira space maps to one team (several spaces may feed one
//!   team), one-way (`jira`: Jira creates, edits flow both ways) or two-way (`both`: either side
//!   creates). Items that existed before arrive the first time they change in Jira.
//! - **Fields** (INT-32): title, description (ADF or wiki <-> Markdown), assignee, reporter
//!   (creator), priority, status, labels and due date, both ways (`inbound.rs`, `outbound.rs`).
//!   Each link keeps the Jira values last seen (`known`), so only what changed on one side is
//!   written to the other.
//! - **Epics** (INT-33) arrive as projects: name, status, labels, priority, description, lead.
//! - **Components** (INT-34) arrive as team labels named "Component: <name>", which can't be put
//!   in a group or deleted (`guard_write`); taking one off an issue clears the component in Jira.
//! - **Accounts** (INT-35, INT-36): each person links their Atlassian account per site, so
//!   assignee and creator map; their replies in a synced issue's thread post to Jira as them.
//! - **Status** (INT-37): `GET /api/jira/items/{issues|projects}/{id}` answers the banner: the
//!   Jira key and link, and the last sync or permission error.
//! - **JQL filter** (INT-38): written into the installed webhook's "Issue related events" filter.
//! - **Metadata refresh** (INT-40): re-reads the spaces, issue types, statuses, priorities and
//!   fields.
//!
//! Loop prevention: every write the sync makes carries the client id `jira`; the outbound poster
//! never sends those ops back, and an inbound change equal to the last known Jira value writes
//! nothing, so Jira's echo of Tangent's own edit stops there.
//!
//! ```text
//! GET     /api/jira                               sites, mappings, my linked accounts
//! POST    /api/jira/sites                         {host, kind, email, token, service_account, manual_webhook}
//! DELETE  /api/jira/sites/{id}
//! PUT     /api/jira/sites/{id}/webhook            {secret} and/or {jql}
//! POST    /api/jira/sites/{id}/refresh
//! POST    /api/jira/mappings                      {site_id, space_key, team_id, direction, sync_issues}
//! PUT     /api/jira/mappings/{id}                 {direction, sync_issues}
//! DELETE  /api/jira/mappings/{id}
//! POST    /api/jira/accounts                      {site_id, email, token}   (your own account)
//! DELETE  /api/jira/accounts/{site_id}
//! GET     /api/jira/items/{issues|projects}/{id}
//! POST    /api/jira/webhook/{site_id}/{token}     Jira's deliveries (X-Hub-Signature)
//! ```

pub mod adf;
pub mod client;
pub mod inbound;
pub mod outbound;

use crate::Store;
use crate::compat::CompatState;
use crate::store::{Ctx, Mutation, MutationError};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json as AxumJson, Router};
use client::{Jira, Kind};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value as Json, json};

/// The client id every sync write carries (loop prevention).
pub const CLIENT_ID: &str = "jira";
/// The external-link source and connection provider.
pub const SOURCE: &str = "jira";
pub const DIRECTIONS: &[&str] = &["jira", "both"];
/// Component labels are named with this prefix.
pub const COMPONENT_PREFIX: &str = "Component: ";

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS jira_sites (
           id TEXT PRIMARY KEY, connection_id TEXT, host TEXT NOT NULL, base TEXT NOT NULL, kind TEXT NOT NULL,
           service_account INTEGER NOT NULL DEFAULT 0, manual_webhook INTEGER NOT NULL DEFAULT 0,
           webhook_token TEXT NOT NULL, webhook_secret TEXT, webhook_id TEXT, jql TEXT,
           account_id TEXT, account_name TEXT, metadata TEXT, metadata_at TEXT,
           created_by TEXT, created_at TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS jira_mappings (
           id TEXT PRIMARY KEY, site_id TEXT NOT NULL REFERENCES jira_sites(id) ON DELETE CASCADE,
           space_key TEXT NOT NULL, space_id TEXT, space_name TEXT, team_id TEXT NOT NULL,
           direction TEXT NOT NULL DEFAULT 'jira', sync_issues INTEGER NOT NULL DEFAULT 1,
           created_by TEXT, created_at TEXT NOT NULL, UNIQUE(site_id, space_key));
         CREATE TABLE IF NOT EXISTS jira_links (
           kind TEXT NOT NULL, tangent_id TEXT NOT NULL, site_id TEXT NOT NULL REFERENCES jira_sites(id) ON DELETE CASCADE,
           jira_id TEXT NOT NULL, jira_key TEXT NOT NULL, mapping_id TEXT,
           state TEXT NOT NULL DEFAULT 'synced', error TEXT, error_at TEXT, synced_at TEXT, known TEXT,
           PRIMARY KEY (kind, tangent_id), UNIQUE (site_id, jira_id));
         CREATE TABLE IF NOT EXISTS jira_comments (
           comment_id TEXT PRIMARY KEY, site_id TEXT NOT NULL, jira_issue_id TEXT NOT NULL, jira_comment_id TEXT, body_hash TEXT);
         CREATE TABLE IF NOT EXISTS jira_accounts (
           user_id TEXT NOT NULL, site_id TEXT NOT NULL REFERENCES jira_sites(id) ON DELETE CASCADE,
           account_id TEXT NOT NULL, display_name TEXT, connection_id TEXT, linked_at TEXT,
           PRIMARY KEY (user_id, site_id));
         CREATE TABLE IF NOT EXISTS jira_component_labels (
           label_id TEXT PRIMARY KEY, site_id TEXT NOT NULL, component TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS jira_seen (id TEXT PRIMARY KEY, team_id TEXT);",
    )?;
    // Where a site's REST calls go when that isn't the site itself (a service account's gateway).
    let has_api_base: bool = conn.prepare("SELECT 1 FROM pragma_table_info('jira_sites') WHERE name = 'api_base'")?.exists([])?;
    if !has_api_base {
        conn.execute_batch("ALTER TABLE jira_sites ADD COLUMN api_base TEXT;")?;
    }
    Ok(())
}

// ---- sites --------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Site {
    pub id: String,
    pub connection_id: Option<String>,
    pub host: String,
    pub base: String,
    pub kind: Kind,
    pub service_account: bool,
    pub manual_webhook: bool,
    pub webhook_token: String,
    pub webhook_secret: Option<String>,
    pub webhook_id: Option<String>,
    pub jql: Option<String>,
    pub account_id: Option<String>,
    pub created_by: Option<String>,
    /// Atlassian's gateway for this site (`…/ex/jira/{cloudId}`), for a service account.
    pub api_base: Option<String>,
}

const SITE_COLS: &str = "id, connection_id, host, base, kind, service_account, manual_webhook, webhook_token, webhook_secret, webhook_id, jql, account_id, created_by, api_base";

fn site_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Site> {
    Ok(Site {
        id: r.get(0)?,
        connection_id: r.get(1)?,
        host: r.get(2)?,
        base: r.get(3)?,
        kind: Kind::parse(&r.get::<_, String>(4)?),
        service_account: r.get(5)?,
        manual_webhook: r.get(6)?,
        webhook_token: r.get(7)?,
        webhook_secret: r.get(8)?,
        webhook_id: r.get(9)?,
        jql: r.get(10)?,
        account_id: r.get(11)?,
        created_by: r.get(12)?,
        api_base: r.get(13)?,
    })
}

pub fn site(c: &Connection, id: &str) -> rusqlite::Result<Option<Site>> {
    c.query_row(&format!("SELECT {SITE_COLS} FROM jira_sites WHERE id = ?1"), [id], site_row).optional()
}

pub fn sites(c: &Connection) -> rusqlite::Result<Vec<Site>> {
    c.prepare(&format!("SELECT {SITE_COLS} FROM jira_sites ORDER BY created_at"))?.query_map([], site_row)?.collect()
}

/// The workspace credentials for a site.
pub fn jira_for(store: &Store, s: &Site) -> Result<Jira, String> {
    let id = s.connection_id.clone().ok_or("the Jira site has no connection; connect it again")?;
    let c = crate::connections::credentials(store, &id).map_err(|e| e.to_string())?.ok_or("the Jira connection is gone; connect it again")?;
    let mut j = Jira::new(s.kind, &s.base, c["email"].as_str(), c["token"].as_str().unwrap_or_default(), s.service_account, Some(id))?;
    if let Some(a) = &s.api_base {
        j.api_base = a.clone();
    }
    Ok(j)
}

/// Atlassian's API gateway for a Cloud site (`TANGENT_ATLASSIAN_GATEWAY`, else
/// `https://api.atlassian.com`): `<gateway>/ex/jira/<cloudId>`.
pub fn gateway_base(gateway: &str, cloud_id: &str) -> String {
    format!("{}/ex/jira/{cloud_id}", gateway.trim_end_matches('/'))
}

/// A person's own credentials on a site (account linking), for posting as them.
pub fn personal_jira(store: &Store, s: &Site, user: &str) -> Option<Jira> {
    let conn: Option<String> = store.with_conn(|c| c.query_row("SELECT connection_id FROM jira_accounts WHERE user_id = ?1 AND site_id = ?2", params![user, s.id], |r| r.get(0)).optional()).ok().flatten().flatten();
    let c = crate::connections::credentials(store, &conn?).ok().flatten()?;
    Jira::new(s.kind, &s.base, c["email"].as_str(), c["token"].as_str()?, false, None).ok()
}

/// The webhook address Jira posts to.
pub fn webhook_url(public: &str, s: &Site) -> String {
    format!("{}/api/jira/webhook/{}/{}", public.trim_end_matches('/'), s.id, s.webhook_token)
}

/// The Tangent person linked to an Atlassian account on this site.
pub fn user_for_account(c: &Connection, site: &str, account: &str) -> Option<String> {
    c.query_row("SELECT user_id FROM jira_accounts WHERE site_id = ?1 AND account_id = ?2", params![site, account], |r| r.get(0)).optional().ok().flatten()
}

/// The Atlassian account a Tangent person linked on this site.
pub fn account_for_user(c: &Connection, site: &str, user: &str) -> Option<String> {
    c.query_row("SELECT account_id FROM jira_accounts WHERE site_id = ?1 AND user_id = ?2", params![site, user], |r| r.get(0)).optional().ok().flatten()
}

// ---- mappings and links ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Mapping {
    pub id: String,
    pub site_id: String,
    pub space_key: String,
    pub team_id: String,
    pub direction: String,
    pub sync_issues: bool,
}

fn mapping_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Mapping> {
    Ok(Mapping { id: r.get(0)?, site_id: r.get(1)?, space_key: r.get(2)?, team_id: r.get(3)?, direction: r.get(4)?, sync_issues: r.get(5)? })
}

pub fn mapping_for_space(c: &Connection, site: &str, space: &str) -> Option<Mapping> {
    c.query_row("SELECT id, site_id, space_key, team_id, direction, sync_issues FROM jira_mappings WHERE site_id = ?1 AND space_key = ?2", params![site, space], mapping_row).optional().ok().flatten()
}

/// The space a team creates into (its first two-way mapping), if any.
pub fn two_way_mapping_for_team(c: &Connection, team: &str) -> Option<Mapping> {
    c.query_row(
        "SELECT id, site_id, space_key, team_id, direction, sync_issues FROM jira_mappings WHERE team_id = ?1 AND direction = 'both' AND sync_issues = 1 ORDER BY created_at LIMIT 1",
        [team],
        mapping_row,
    )
    .optional()
    .ok()
    .flatten()
}

#[derive(Clone, Debug)]
pub struct Link {
    pub kind: String,
    pub tangent_id: String,
    pub site_id: String,
    pub jira_id: String,
    pub jira_key: String,
    pub known: Json,
}

fn link_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Link> {
    Ok(Link {
        kind: r.get(0)?,
        tangent_id: r.get(1)?,
        site_id: r.get(2)?,
        jira_id: r.get(3)?,
        jira_key: r.get(4)?,
        known: r.get::<_, Option<String>>(5)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({})),
    })
}

pub fn link_by_tangent(c: &Connection, kind: &str, id: &str) -> Option<Link> {
    c.query_row("SELECT kind, tangent_id, site_id, jira_id, jira_key, known FROM jira_links WHERE kind = ?1 AND tangent_id = ?2", params![kind, id], link_row).optional().ok().flatten()
}

pub fn link_by_jira(c: &Connection, site: &str, jira_id: &str) -> Option<Link> {
    c.query_row("SELECT kind, tangent_id, site_id, jira_id, jira_key, known FROM jira_links WHERE site_id = ?1 AND jira_id = ?2", params![site, jira_id], link_row).optional().ok().flatten()
}

/// Record a sync result on a link: `None` is success.
pub fn set_link_state(store: &Store, kind: &str, id: &str, error: Option<&str>) {
    let now = crate::time::format_ts(store.now_ms());
    let _ = store.with_conn(|c| match error {
        None => c.execute("UPDATE jira_links SET state = 'synced', error = NULL, error_at = NULL, synced_at = ?3 WHERE kind = ?1 AND tangent_id = ?2", params![kind, id, now]),
        Some(e) => c.execute("UPDATE jira_links SET state = 'error', error = ?3, error_at = ?4 WHERE kind = ?1 AND tangent_id = ?2", params![kind, id, e.chars().take(500).collect::<String>(), now]),
    });
}

/// The Tangent values a link last matched Jira with (`known["tangent"]`): status, priority and
/// the non-component labels. Jira's values don't map one to one (five priorities to four, a
/// status with no Tangent state of its name, label case), so the poster pushes these fields only
/// when Tangent's value changed since, never because the mapped value differs from Jira's raw one.
pub fn tangent_snapshot(c: &Connection, row: &Json) -> Json {
    let mut labels: Vec<String> = row["label_ids"].as_array().into_iter().flatten().filter_map(Json::as_str).filter(|id| !is_component_label(c, id)).map(str::to_string).collect();
    labels.sort();
    json!({ "state_id": row["state_id"], "status": row["status"], "priority": row["priority"], "label_ids": labels })
}

/// `known` with the snapshot of the item as it is now in Tangent.
pub fn known_with_snapshot(store: &Store, kind: &str, id: &str, known: &Json) -> Json {
    let entity = if kind == "project" { &crate::schema::PROJECTS } else { &crate::schema::ISSUES };
    let mut k = known.clone();
    if let Some(row) = store.with_conn(|c| crate::store::read_row(c, entity, id)).ok().flatten() {
        k["tangent"] = store.with_conn(|c| tangent_snapshot(c, &row));
    }
    k
}

pub fn set_known(store: &Store, kind: &str, id: &str, known: &Json) {
    let _ = store.with_conn(|c| c.execute("UPDATE jira_links SET known = ?3 WHERE kind = ?1 AND tangent_id = ?2", params![kind, id, known.to_string()]));
}

pub fn browse_url(base: &str, key: &str) -> String {
    format!("{}/browse/{key}", base.trim_end_matches('/'))
}

pub(crate) fn mutation(entity: &str, id: &str, kind: &str, data: Json) -> Mutation {
    Mutation { mutation_id: None, entity: entity.into(), id: id.into(), kind: kind.into(), data: data.as_object().cloned().unwrap_or_default() }
}

pub(crate) fn hash(s: &str) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, s.trim().as_bytes());
    d.as_ref().iter().take(12).map(|b| format!("{b:02x}")).collect()
}

// ---- component labels (INT-34) ------------------------------------------------------------------

/// Called for every write: component labels can't be grouped, renamed, moved or deleted except
/// by the sync itself.
pub(crate) fn guard_write(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &crate::schema::Entity, data: &serde_json::Map<String, Json>) -> Result<(), MutationError> {
    if entity.name != "labels" || ctx.connector == Some(CLIENT_ID) {
        return Ok(());
    }
    let fail = |msg: &str| Err(MutationError { mutation_id: m.mutation_id.clone(), message: msg.into() });
    if m.kind == "create" {
        if let Some(p) = data.get("parent_id").and_then(Json::as_str)
            && is_component_label(tx, p)
        {
            return fail("a Jira component label is not a group");
        }
        return Ok(());
    }
    if !is_component_label(tx, &m.id) {
        return Ok(());
    }
    if m.kind == "delete" {
        return fail("Jira component labels can't be deleted; remove the component in Jira");
    }
    for f in ["is_group", "parent_id", "name", "team_id", "merge_into", "archived_at", "exclusive"] {
        if let Some(v) = data.get(f) {
            let before: Json = tx.query_row(&format!("SELECT {} FROM labels WHERE id = ?1", if f == "merge_into" { "NULL" } else { f }), [&m.id], |r| r.get::<_, rusqlite::types::Value>(0)).map(sql_json).unwrap_or(Json::Null);
            let same = match (v, &before) {
                (Json::Bool(b), Json::Number(n)) => (*b as i64) == n.as_i64().unwrap_or(0),
                _ => *v == before,
            };
            if !same {
                return fail("Jira component labels can't be grouped, renamed or moved; they follow Jira's components");
            }
        }
    }
    Ok(())
}

fn sql_json(v: rusqlite::types::Value) -> Json {
    match v {
        rusqlite::types::Value::Null => Json::Null,
        rusqlite::types::Value::Integer(i) => json!(i),
        rusqlite::types::Value::Real(f) => json!(f),
        rusqlite::types::Value::Text(s) => json!(s),
        rusqlite::types::Value::Blob(_) => Json::Null,
    }
}

pub fn is_component_label(c: &Connection, label: &str) -> bool {
    c.query_row("SELECT 1 FROM jira_component_labels WHERE label_id = ?1", [label], |_| Ok(())).optional().ok().flatten().is_some()
}

// ---- HTTP -----------------------------------------------------------------------------------------

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/jira", get(overview))
        .route("/api/jira/sites", post(connect))
        .route("/api/jira/sites/{id}", delete(disconnect))
        .route("/api/jira/sites/{id}/webhook", put(set_webhook))
        .route("/api/jira/sites/{id}/refresh", post(refresh))
        .route("/api/jira/mappings", post(add_mapping))
        .route("/api/jira/mappings/{id}", put(change_mapping).delete(remove_mapping))
        .route("/api/jira/accounts", post(link_account))
        .route("/api/jira/accounts/{site}", delete(unlink_account))
        .route("/api/jira/items/{kind}/{id}", get(item_status))
        .route("/api/jira/webhook/{site}/{token}", post(inbound::webhook))
}

pub(crate) fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, AxumJson(json!({ "error": { "message": message.into() } }))).into_response()
}

fn member(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    let guest = st.store.with_conn(|c| crate::customers::is_guest(c, &user)).unwrap_or(true);
    if guest { Err(error(StatusCode::FORBIDDEN, "guests can't use the Jira integration")) } else { Ok(user) }
}

fn may_manage(st: &CompatState, user: &str) -> bool {
    st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", user)).unwrap_or(false)
}

fn admin(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = member(st, headers)?;
    if may_manage(st, &user) { Ok(user) } else { Err(error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace")) }
}

fn audit(st: &CompatState, headers: &HeaderMap, kind: &str, user: &str, data: Json) {
    let origin = crate::audit::Origin::from_headers(headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, kind, Some(user), None, data));
}

fn random_token() -> String {
    let mut b = [0u8; 24];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// What Settings › Integrations › Jira shows. Admins see every site and mapping; everyone sees
/// the sites (host only) and their own linked accounts.
pub fn overview_json(st: &CompatState, viewer: &str) -> Json {
    let manage = may_manage(st, viewer);
    st.store.with_conn(|c| {
        let mut out_sites = vec![];
        for s in sites(c).unwrap_or_default() {
            let conn = s.connection_id.as_deref().and_then(|id| crate::connections::public_row(c, id).ok().flatten());
            let (meta, meta_at, account_name): (Option<String>, Option<String>, Option<String>) =
                c.query_row("SELECT metadata, metadata_at, account_name FROM jira_sites WHERE id = ?1", [&s.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap_or((None, None, None));
            let meta: Json = meta.and_then(|m| serde_json::from_str(&m).ok()).unwrap_or(json!({}));
            let spaces: Vec<Json> = meta["spaces"].as_array().into_iter().flatten().map(|sp| json!({"key": sp["key"], "name": sp["name"], "id": sp["id"]})).collect();
            let mine = c
                .query_row("SELECT account_id, display_name FROM jira_accounts WHERE site_id = ?1 AND user_id = ?2", params![s.id, viewer], |r| Ok(json!({"account_id": r.get::<_, String>(0)?, "display_name": r.get::<_, Option<String>>(1)?})))
                .optional()
                .ok()
                .flatten();
            let mut site = json!({ "id": s.id, "host": s.host, "kind": s.kind.id(), "my_account": mine });
            if manage {
                let waiting = s.manual_webhook && s.webhook_secret.is_none();
                site.as_object_mut().map(|o| {
                    o.insert("service_account".into(), json!(s.service_account));
                    o.insert("manual_webhook".into(), json!(s.manual_webhook));
                    o.insert("webhook".into(), json!(if waiting { "awaiting_secret" } else if s.manual_webhook { "manual" } else if s.webhook_id.is_some() { "installed" } else { "missing" }));
                    o.insert("webhook_url".into(), json!(webhook_url(&st.config.public_url, &s)));
                    o.insert("jql".into(), json!(s.jql));
                    o.insert("enabled_by".into(), json!(account_name));
                    o.insert("status".into(), conn.as_ref().map(|r| r["status"].clone()).unwrap_or(json!("disconnected")));
                    o.insert("last_error".into(), conn.as_ref().map(|r| r["last_error"].clone()).unwrap_or(Json::Null));
                    o.insert("metadata_at".into(), json!(meta_at));
                    o.insert("spaces".into(), json!(spaces));
                    o.insert("priorities".into(), meta["priorities"].as_array().map(|p| json!(p.len())).unwrap_or(json!(0)));
                    o.insert("fields".into(), meta["fields"].as_array().map(|p| json!(p.len())).unwrap_or(json!(0)));
                });
            }
            out_sites.push(site);
        }
        let mappings: Vec<Json> = if manage {
            c.prepare(
                "SELECT m.id, m.site_id, s.host, m.space_key, m.space_name, m.team_id, t.key, t.name, m.direction, m.sync_issues,
                        (SELECT COUNT(*) FROM jira_links l WHERE l.mapping_id = m.id AND l.kind = 'issue'),
                        (SELECT COUNT(*) FROM jira_links l WHERE l.mapping_id = m.id AND l.state = 'error')
                 FROM jira_mappings m JOIN jira_sites s ON s.id = m.site_id LEFT JOIN teams t ON t.id = m.team_id ORDER BY s.created_at, m.space_key",
            )
            .and_then(|mut q| {
                q.query_map([], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?, "site_id": r.get::<_, String>(1)?, "host": r.get::<_, String>(2)?,
                        "space_key": r.get::<_, String>(3)?, "space_name": r.get::<_, Option<String>>(4)?,
                        "team_id": r.get::<_, String>(5)?, "team_key": r.get::<_, Option<String>>(6)?, "team_name": r.get::<_, Option<String>>(7)?,
                        "direction": r.get::<_, String>(8)?, "sync_issues": r.get::<_, bool>(9)?,
                        "synced": r.get::<_, i64>(10)?, "errors": r.get::<_, i64>(11)?,
                    }))
                })?
                .collect()
            })
            .unwrap_or_default()
        } else {
            vec![]
        };
        // Component labels (INT-34), so the apps hide what the server refuses for them: only
        // labels of teams the viewer sees.
        let access = crate::access::Access::for_user(c, viewer).ok();
        let component_labels: Vec<String> = c
            .prepare("SELECT j.label_id, l.team_id FROM jira_component_labels j JOIN labels l ON l.id = j.label_id ORDER BY j.label_id")
            .and_then(|mut q| q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>())
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, team)| team.as_deref().is_none_or(|t| access.as_ref().is_some_and(|a| a.sees_team(t))))
            .map(|(id, _)| id)
            .collect();
        json!({ "may_manage": manage, "sites": out_sites, "mappings": mappings, "component_labels": component_labels })
    })
}

async fn overview(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    match member(&st, &headers) {
        Ok(u) => AxumJson(overview_json(&st, &u)).into_response(),
        Err(r) => r,
    }
}

fn body_json(body: &[u8]) -> Result<Json, Response> {
    serde_json::from_slice::<Json>(body).ok().filter(Json::is_object).ok_or_else(|| error(StatusCode::BAD_REQUEST, "send a JSON object"))
}

async fn connect(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match body_json(&body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let s = |k: &str| input[k].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let kind = Kind::parse(input["kind"].as_str().unwrap_or("cloud"));
    let base = match client::base_url(&s("host").unwrap_or_default()) {
        Ok(b) => b,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    let service_account = input["service_account"].as_bool().unwrap_or(false);
    // Jira service accounts can't create webhooks.
    let manual = service_account || input["manual_webhook"].as_bool().unwrap_or(false);
    let token = s("token").unwrap_or_default();
    let email = s("email");
    let mut probe = match Jira::new(kind, &base, email.as_deref(), &token, service_account, None) {
        Ok(j) => j,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    if let Err(e) = client::check_transport(&st.store, &probe) {
        return error(StatusCode::BAD_REQUEST, e);
    }
    // A Cloud service account's scoped token works only through Atlassian's gateway.
    let api_base = if kind == Kind::Cloud && service_account {
        match client::cloud_id(&st.store, &base).await {
            Ok(id) => Some(gateway_base(&st.config.atlassian_gateway, &id)),
            Err(e) => return error(StatusCode::BAD_REQUEST, format!("Tangent couldn't find the site's cloud id for the service account: {e}")),
        }
    } else {
        None
    };
    if let Some(a) = &api_base {
        probe.api_base = a.clone();
    }
    // The host as people know it: `acme.atlassian.net`, or a Server address with its path.
    let host = base.split_once("://").map(|(_, h)| h.to_string()).unwrap_or_else(|| base.clone());
    if st.store.with_conn(|c| c.query_row("SELECT 1 FROM jira_sites WHERE base = ?1", [&base], |_| Ok(())).optional()).ok().flatten().is_some() {
        return error(StatusCode::CONFLICT, format!("{host} is already connected"));
    }
    let (account_id, account_name) = match client::myself(&st.store, &probe).await {
        Ok(v) => v,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("Jira did not accept those credentials: {e}")),
    };
    let meta = client::metadata(&st.store, &probe).await.unwrap_or(json!({}));
    let id = uuid::Uuid::new_v4().to_string();
    let creds = json!({ "email": email, "token": token, "username": s("username") });
    let new = crate::connections::NewConnection { provider: SOURCE, user_id: None, account: Some(&host), credentials: &creds, created_by: &user };
    let connection = match crate::connections::save(&st.store, &new) {
        Ok(c) => c,
        Err(e) => return error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let now = crate::time::format_ts(st.store.now_ms());
    let token_url = random_token();
    let secret = if manual { None } else { Some(random_token()) };
    let ins = st.store.with_conn(|c| {
        c.execute(
            "INSERT INTO jira_sites (id, connection_id, host, base, kind, service_account, manual_webhook, webhook_token, webhook_secret, account_id, account_name, metadata, metadata_at, created_by, created_at, api_base)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?13, ?15)",
            params![id, connection, host, base, kind.id(), service_account, manual, token_url, secret, account_id, account_name, meta.to_string(), now, user, api_base],
        )
    });
    if let Err(e) = ins {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let site = st.store.with_conn(|c| site(c, &id)).ok().flatten().expect("just inserted");
    if !manual {
        let mut j = probe.clone();
        j.connection = Some(connection.clone());
        match client::register_webhook(&st.store, &j, &webhook_url(&st.config.public_url, &site), secret.as_deref().unwrap_or_default(), None).await {
            Ok(wid) => {
                let _ = st.store.with_conn(|c| c.execute("UPDATE jira_sites SET webhook_id = ?2 WHERE id = ?1", params![id, wid]));
            }
            Err(e) => {
                let _ = st.store.with_conn(|c| c.execute("DELETE FROM jira_sites WHERE id = ?1", [&id]));
                let _ = crate::connections::delete(&st.store, &connection);
                return error(StatusCode::BAD_REQUEST, format!("Tangent couldn't install its webhook in Jira ({e}). The token needs the ADMINISTER permission, or tick Manual webhook."));
            }
        }
    }
    audit(&st, &headers, "integration.jira_connected", &user, json!({ "host": host, "kind": kind.id(), "service_account": service_account, "manual_webhook": manual }));
    (StatusCode::CREATED, AxumJson(json!({ "site_id": id, "webhook_url": if manual { Some(webhook_url(&st.config.public_url, &site)) } else { None }, "overview": overview_json(&st, &user) }))).into_response()
}

async fn disconnect(State(st): State<CompatState>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(s) = st.store.with_conn(|c| site(c, &id)).ok().flatten() else { return error(StatusCode::NOT_FOUND, "no such Jira site") };
    let conns: Vec<String> = st.store.with_conn(|c| c.prepare("SELECT connection_id FROM jira_accounts WHERE site_id = ?1 AND connection_id IS NOT NULL").and_then(|mut q| q.query_map([&id], |r| r.get(0))?.collect())).unwrap_or_default();
    for c in conns.iter().chain(s.connection_id.iter()) {
        let _ = crate::connections::delete(&st.store, c);
    }
    let _ = st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute("DELETE FROM jira_component_labels WHERE site_id = ?1", [&id])?;
        c.execute("DELETE FROM jira_comments WHERE site_id = ?1", [&id])?;
        c.execute("DELETE FROM jira_sites WHERE id = ?1", [&id])?;
        Ok(())
    });
    audit(&st, &headers, "integration.jira_disconnected", &user, json!({ "host": s.host }));
    AxumJson(overview_json(&st, &user)).into_response()
}

async fn set_webhook(State(st): State<CompatState>, Path(id): Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match body_json(&body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(s) = st.store.with_conn(|c| site(c, &id)).ok().flatten() else { return error(StatusCode::NOT_FOUND, "no such Jira site") };
    let mut fields = vec![];
    if let Some(secret) = input.get("secret") {
        let Some(secret) = secret.as_str().map(str::trim).filter(|v| v.len() >= 8) else { return error(StatusCode::BAD_REQUEST, "the webhook secret is at least 8 characters, as entered in Jira") };
        if !s.manual_webhook {
            return error(StatusCode::BAD_REQUEST, "Tangent installed this webhook and keeps its secret; only a manual webhook takes one");
        }
        let _ = st.store.with_conn(|c| c.execute("UPDATE jira_sites SET webhook_secret = ?2 WHERE id = ?1", params![id, secret]));
        fields.push("secret");
    }
    if let Some(jql) = input.get("jql") {
        let jql = jql.as_str().map(str::trim).filter(|q| !q.is_empty()).map(str::to_string);
        if jql.as_ref().is_some_and(|q| q.len() > 2000) {
            return error(StatusCode::BAD_REQUEST, "the JQL filter is at most 2000 characters");
        }
        if let (false, Some(wid)) = (s.manual_webhook, &s.webhook_id) {
            let j = match jira_for(&st.store, &s) {
                Ok(j) => j,
                Err(e) => return error(StatusCode::BAD_REQUEST, e),
            };
            if let Err(e) = client::set_webhook_filter(&st.store, &j, wid, &webhook_url(&st.config.public_url, &s), s.webhook_secret.as_deref(), jql.as_deref()).await {
                return error(StatusCode::BAD_GATEWAY, format!("Jira didn't take the filter: {e}"));
            }
        }
        let _ = st.store.with_conn(|c| c.execute("UPDATE jira_sites SET jql = ?2 WHERE id = ?1", params![id, jql]));
        fields.push("jql");
    }
    if fields.is_empty() {
        return error(StatusCode::BAD_REQUEST, "send `secret` and/or `jql`");
    }
    audit(&st, &headers, "integration.jira_webhook_changed", &user, json!({ "host": s.host, "fields": fields }));
    AxumJson(overview_json(&st, &user)).into_response()
}

async fn refresh(State(st): State<CompatState>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(s) = st.store.with_conn(|c| site(c, &id)).ok().flatten() else { return error(StatusCode::NOT_FOUND, "no such Jira site") };
    let j = match jira_for(&st.store, &s) {
        Ok(j) => j,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    match client::metadata(&st.store, &j).await {
        Ok(meta) => {
            let now = crate::time::format_ts(st.store.now_ms());
            let _ = st.store.with_conn(|c| {
                c.execute("UPDATE jira_sites SET metadata = ?2, metadata_at = ?3 WHERE id = ?1", params![id, meta.to_string(), now])?;
                // Space names follow renames in Jira.
                for sp in meta["spaces"].as_array().into_iter().flatten() {
                    c.execute("UPDATE jira_mappings SET space_name = ?3, space_id = ?4 WHERE site_id = ?1 AND space_key = ?2", params![id, sp["key"].as_str(), sp["name"].as_str(), sp["id"].as_str()])?;
                }
                Ok::<_, rusqlite::Error>(())
            });
            AxumJson(overview_json(&st, &user)).into_response()
        }
        Err(e) => error(StatusCode::BAD_GATEWAY, e),
    }
}

/// The site's stored metadata.
pub fn metadata(c: &Connection, site: &str) -> Json {
    c.query_row("SELECT metadata FROM jira_sites WHERE id = ?1", [site], |r| r.get::<_, Option<String>>(0)).ok().flatten().and_then(|m| serde_json::from_str(&m).ok()).unwrap_or(json!({}))
}

async fn add_mapping(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match body_json(&body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let site_id = input["site_id"].as_str().unwrap_or_default().to_string();
    let space = input["space_key"].as_str().unwrap_or_default().trim().to_uppercase();
    let team = input["team_id"].as_str().unwrap_or_default().to_string();
    let direction = input["direction"].as_str().unwrap_or("jira").to_string();
    if !DIRECTIONS.contains(&direction.as_str()) {
        return error(StatusCode::BAD_REQUEST, "`direction` is `jira` (Jira creates, edits both ways) or `both` (either side creates)");
    }
    let res = st.store.with_conn(|c| -> Result<String, String> {
        if site(c, &site_id).map_err(|e| e.to_string())?.is_none() {
            return Err("no such Jira site".into());
        }
        let team_ok: bool = c.query_row("SELECT 1 FROM teams WHERE id = ?1", [&team], |_| Ok(true)).optional().map_err(|e| e.to_string())?.unwrap_or(false);
        if !team_ok {
            return Err("no such team".into());
        }
        let meta = metadata(c, &site_id);
        let sp = meta["spaces"].as_array().into_iter().flatten().find(|s| s["key"].as_str() == Some(space.as_str())).cloned();
        let Some(sp) = sp else { return Err(format!("Jira has no space {space} that the connected account can see; refresh the metadata if it is new")) };
        if mapping_for_space(c, &site_id, &space).is_some() {
            return Err(format!("{space} already maps to a team; each Jira space maps to one team"));
        }
        let id = uuid::Uuid::new_v4().to_string();
        c.execute(
            "INSERT INTO jira_mappings (id, site_id, space_key, space_id, space_name, team_id, direction, sync_issues, created_by, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![id, site_id, space, sp["id"].as_str(), sp["name"].as_str(), team, direction, input["sync_issues"].as_bool().unwrap_or(true), user, crate::time::format_ts(st.store.now_ms())],
        )
        .map_err(|e| e.to_string())?;
        Ok(id)
    });
    match res {
        Ok(_) => {
            audit(&st, &headers, "integration.jira_mapping_changed", &user, json!({ "space": space, "team_id": team, "direction": direction, "change": "added" }));
            (StatusCode::CREATED, AxumJson(overview_json(&st, &user))).into_response()
        }
        Err(e) => error(StatusCode::BAD_REQUEST, e),
    }
}

async fn change_mapping(State(st): State<CompatState>, Path(id): Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match body_json(&body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Some(d) = input.get("direction") {
        if !d.as_str().is_some_and(|d| DIRECTIONS.contains(&d)) {
            return error(StatusCode::BAD_REQUEST, "`direction` is `jira` or `both`");
        }
    }
    let n = st.store.with_conn(|c| {
        c.execute(
            "UPDATE jira_mappings SET direction = COALESCE(?2, direction), sync_issues = COALESCE(?3, sync_issues) WHERE id = ?1",
            params![id, input["direction"].as_str(), input["sync_issues"].as_bool()],
        )
    });
    if n.unwrap_or(0) == 0 {
        return error(StatusCode::NOT_FOUND, "no such mapping");
    }
    audit(&st, &headers, "integration.jira_mapping_changed", &user, json!({ "mapping": id, "direction": input["direction"], "sync_issues": input["sync_issues"], "change": "changed" }));
    AxumJson(overview_json(&st, &user)).into_response()
}

async fn remove_mapping(State(st): State<CompatState>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let n = st.store.with_conn(|c| c.execute("DELETE FROM jira_mappings WHERE id = ?1", [&id])).unwrap_or(0);
    if n == 0 {
        return error(StatusCode::NOT_FOUND, "no such mapping");
    }
    audit(&st, &headers, "integration.jira_mapping_changed", &user, json!({ "mapping": id, "change": "removed" }));
    AxumJson(overview_json(&st, &user)).into_response()
}

async fn link_account(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match member(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match body_json(&body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(s) = st.store.with_conn(|c| site(c, input["site_id"].as_str().unwrap_or_default())).ok().flatten() else { return error(StatusCode::NOT_FOUND, "no such Jira site") };
    let email = input["email"].as_str().map(str::trim).filter(|e| !e.is_empty());
    let token = input["token"].as_str().unwrap_or_default();
    let j = match Jira::new(s.kind, &s.base, email, token, false, None) {
        Ok(j) => j,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    if let Err(e) = client::check_transport(&st.store, &j) {
        return error(StatusCode::BAD_REQUEST, e);
    }
    let (account, name) = match client::myself(&st.store, &j).await {
        Ok(v) => v,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("Jira did not accept those credentials: {e}")),
    };
    if let Some(other) = st.store.with_conn(|c| Ok::<_, rusqlite::Error>(user_for_account(c, &s.id, &account))).ok().flatten()
        && other != user
    {
        return error(StatusCode::CONFLICT, "that Atlassian account is already linked to someone else in this workspace");
    }
    let creds = json!({ "email": email, "token": token });
    let new = crate::connections::NewConnection { provider: SOURCE, user_id: Some(&user), account: Some(&s.host), credentials: &creds, created_by: &user };
    let conn = match crate::connections::save(&st.store, &new) {
        Ok(c) => c,
        Err(e) => return error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let now = crate::time::format_ts(st.store.now_ms());
    let _ = st.store.with_conn(|c| {
        c.execute(
            "INSERT INTO jira_accounts (user_id, site_id, account_id, display_name, connection_id, linked_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(user_id, site_id) DO UPDATE SET account_id = excluded.account_id, display_name = excluded.display_name, connection_id = excluded.connection_id, linked_at = excluded.linked_at",
            params![user, s.id, account, name, conn, now],
        )
    });
    audit(&st, &headers, "integration.jira_account_linked", &user, json!({ "host": s.host, "account": name }));
    (StatusCode::CREATED, AxumJson(overview_json(&st, &user))).into_response()
}

async fn unlink_account(State(st): State<CompatState>, Path(site_id): Path<String>, headers: HeaderMap) -> Response {
    let user = match member(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let conn: Option<String> = st.store.with_conn(|c| c.query_row("SELECT connection_id FROM jira_accounts WHERE user_id = ?1 AND site_id = ?2", params![user, site_id], |r| r.get(0)).optional()).ok().flatten().flatten();
    if let Some(c) = conn {
        let _ = crate::connections::delete(&st.store, &c);
    }
    let n = st.store.with_conn(|c| c.execute("DELETE FROM jira_accounts WHERE user_id = ?1 AND site_id = ?2", params![user, site_id])).unwrap_or(0);
    if n > 0 {
        audit(&st, &headers, "integration.jira_account_unlinked", &user, json!({ "site": site_id }));
    }
    AxumJson(overview_json(&st, &user)).into_response()
}

/// The banner on a synced issue or project (INT-37).
pub fn item_json(c: &Connection, viewer: &str, kind: &str, id: &str) -> rusqlite::Result<Option<Json>> {
    let (entity, link_kind) = match kind {
        "issues" => (&crate::schema::ISSUES, "issue"),
        "projects" => (&crate::schema::PROJECTS, "project"),
        _ => return Ok(None),
    };
    let Some(row) = crate::store::read_row(c, entity, id)? else { return Ok(None) };
    let access = crate::access::Access::for_user(c, viewer)?;
    if !access.sees_row(c, entity.name, &row)? {
        return Ok(None);
    }
    let found: Option<(String, String, String, String, Option<String>, Option<String>, Option<String>, Option<String>)> = c
        .query_row(
            "SELECT l.jira_key, s.base, s.host, l.state, l.error, l.error_at, l.synced_at, m.direction FROM jira_links l JOIN jira_sites s ON s.id = l.site_id LEFT JOIN jira_mappings m ON m.id = l.mapping_id WHERE l.kind = ?1 AND l.tangent_id = ?2",
            params![link_kind, id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
        )
        .optional()?;
    let Some((key, base, host, state, err, err_at, synced_at, direction)) = found else { return Ok(Some(json!({ "linked": false }))) };
    let site_id: String = c.query_row("SELECT site_id FROM jira_links WHERE kind = ?1 AND tangent_id = ?2", params![link_kind, id], |r| r.get(0))?;
    let linked_me = account_for_user(c, &site_id, viewer).is_some();
    Ok(Some(json!({
        "linked": true, "key": key, "url": browse_url(&base, &key), "host": host, "state": state, "error": err, "error_at": err_at,
        "synced_at": synced_at, "direction": direction, "account_linked": linked_me,
    })))
}

async fn item_status(State(st): State<CompatState>, Path((kind, id)): Path<(String, String)>, headers: HeaderMap) -> Response {
    let user = match member(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match st.store.with_conn(|c| item_json(c, &user, &kind, &id)) {
        Ok(Some(v)) => AxumJson(v).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "no such issue or project"),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
