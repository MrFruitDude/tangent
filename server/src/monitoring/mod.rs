//! Error-monitoring and incident connectors: Sentry (INT-41 to INT-45) and the two-way
//! monitoring connectors Honeybadger, Spike, Flare, Rollbar, Laravel Nightwatch, Datadog and
//! Highlight (DIR-174, 196, 202, 203, 216, 324, 352).
//!
//! Every connector has the same two halves:
//!
//! - **Inbound.** The vendor's webhook files or updates an issue. The monitoring vendors post to
//!   an inbound address (`POST /api/inbound/<token>/<vendor>`, `adapters.rs`), which reuses the
//!   alert lifecycle of `alerts.rs` (file, reopen on regression, resolve, cancel, attach to an
//!   existing issue). Sentry posts to its own endpoints (`sentry.rs`): the issue-link form, the
//!   alert-rule action and the webhook. Spike also supports import and refresh over REST.
//! - **Outbound.** The linked vendor record hears what happens to its issue
//!   (`writeback.rs`): completed resolves it, canceled ignores or mutes it, reopening reopens it,
//!   and new comments are copied where the vendor's API takes comments. Sentry gets resolve and
//!   assignee sync (by email), and links made or removed in Tangent.
//!
//! A vendor record on an issue is an external link (`attachments.source` = the vendor id,
//! `external_id` = the record's id), so list and board views can show and filter by it, and the
//! write-back knows where to write. Credentials are a workspace connection (`connections.rs`,
//! encrypted at rest). Writes the connectors make carry their own client id, which only server
//! code can use (`store::CONNECTOR_IDS`), and the system user that made them, so the write-back
//! never echoes a vendor's own change back to it.
//!
//! ```text
//! POST     /api/monitoring/spike/sync              import or refresh an incident (admin)
//! GET      /api/monitoring                         every connector: connection, settings, what it writes back
//! POST     /api/monitoring/{vendor}/connection     connect (admin): the vendor's credential fields
//! DELETE   /api/monitoring/{vendor}/connection
//! PUT      /api/monitoring/{vendor}/settings       {sync_status, sync_comments}
//! ```

pub mod adapters;
pub mod sentry;
mod spike;
pub mod vendors;
pub mod writeback;

use crate::Store;
use crate::compat::CompatState;
use crate::store::external_links::{ExternalLink, upsert};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json as AxumJson, Router};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

/// Client id of links the monitoring adapters write (`store::CONNECTOR_IDS`).
pub const CLIENT_ID: &str = "monitoring";
/// Client id of the Sentry connector's writes.
pub const SENTRY_CLIENT_ID: &str = "sentry";
/// The system user Sentry's issues, links and alert-rule issues are made by.
pub const SENTRY_USER_ID: &str = "system-sentry";

/// A monitoring connector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Vendor {
    Sentry,
    Honeybadger,
    Spike,
    Flare,
    Rollbar,
    Nightwatch,
    Datadog,
    Highlight,
}

/// What the write-back can tell a vendor record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// The issue was completed.
    Resolve,
    /// A completed or canceled issue was opened again.
    Reopen,
    /// The issue was canceled.
    Cancel,
    /// The issue moved into a started status.
    Start,
    /// A new comment.
    Comment,
    /// The assignee changed (Sentry, by email).
    Assign,
    /// A link to the record was added in Tangent (Sentry shows the issue on its side).
    Link,
    /// The link was removed in Tangent.
    Unlink,
}

impl Action {
    pub fn id(self) -> &'static str {
        match self {
            Action::Resolve => "resolve",
            Action::Reopen => "reopen",
            Action::Cancel => "cancel",
            Action::Start => "start",
            Action::Comment => "comment",
            Action::Assign => "assign",
            Action::Link => "link",
            Action::Unlink => "unlink",
        }
    }

    pub fn parse(s: &str) -> Option<Action> {
        [Action::Resolve, Action::Reopen, Action::Cancel, Action::Start, Action::Comment, Action::Assign, Action::Link, Action::Unlink].into_iter().find(|a| a.id() == s)
    }
}

/// One credential field of a vendor's connection.
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub required: bool,
    pub secret: bool,
}

const fn f(key: &'static str, label: &'static str, required: bool, secret: bool) -> Field {
    Field { key, label, required, secret }
}

impl Vendor {
    pub const ALL: [Vendor; 8] = [Vendor::Sentry, Vendor::Honeybadger, Vendor::Spike, Vendor::Flare, Vendor::Rollbar, Vendor::Nightwatch, Vendor::Datadog, Vendor::Highlight];

    /// The id: provider of the connection, link source and inbound adapter name.
    pub fn id(self) -> &'static str {
        match self {
            Vendor::Sentry => "sentry",
            Vendor::Honeybadger => "honeybadger",
            Vendor::Spike => "spike",
            Vendor::Flare => "flare",
            Vendor::Rollbar => "rollbar",
            Vendor::Nightwatch => "nightwatch",
            Vendor::Datadog => "datadog",
            Vendor::Highlight => "highlight",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Vendor::Sentry => "Sentry",
            Vendor::Honeybadger => "Honeybadger",
            Vendor::Spike => "Spike",
            Vendor::Flare => "Flare",
            Vendor::Rollbar => "Rollbar",
            Vendor::Nightwatch => "Laravel Nightwatch",
            Vendor::Datadog => "Datadog",
            Vendor::Highlight => "Highlight",
        }
    }

    pub fn parse(s: &str) -> Option<Vendor> {
        Vendor::ALL.into_iter().find(|v| v.id() == s)
    }

    /// What the vendor's record is called.
    pub fn noun(self) -> &'static str {
        match self {
            Vendor::Sentry => "issue",
            Vendor::Honeybadger => "fault",
            Vendor::Spike => "incident",
            Vendor::Flare | Vendor::Highlight => "error",
            Vendor::Rollbar => "item",
            Vendor::Nightwatch => "issue",
            Vendor::Datadog => "case",
        }
    }

    /// The connection's credential fields. Every vendor also takes `api_url` (another API host,
    /// such as an EU region or a self-hosted install).
    pub fn fields(self) -> &'static [Field] {
        const SENTRY: &[Field] = &[
            f("organization", "Organization slug", true, false),
            f("client_secret", "Client secret", true, true),
            f("client_id", "Client ID (public integration)", false, false),
            f("token", "Token (internal integration)", false, true),
        ];
        const HONEYBADGER: &[Field] = &[f("api_token", "Personal auth token", true, true)];
        const SPIKE: &[Field] = &[f("api_key", "API key", true, true), f("team_id", "Team ID", false, false)];
        const FLARE: &[Field] = &[f("api_token", "API token (write scope)", true, true)];
        const ROLLBAR: &[Field] = &[f("access_token", "Project access token (write scope)", true, true)];
        const DATADOG: &[Field] = &[f("api_key", "API key", true, true), f("application_key", "Application key", true, true)];
        const HIGHLIGHT: &[Field] = &[f("api_key", "API key", true, true), f("project_id", "Project ID", false, false)];
        match self {
            Vendor::Sentry => SENTRY,
            Vendor::Honeybadger => HONEYBADGER,
            Vendor::Spike => SPIKE,
            Vendor::Flare => FLARE,
            Vendor::Rollbar => ROLLBAR,
            Vendor::Nightwatch => &[],
            Vendor::Datadog => DATADOG,
            Vendor::Highlight => HIGHLIGHT,
        }
    }

    /// Default API base.
    pub fn default_base(self) -> &'static str {
        match self {
            Vendor::Sentry => "https://sentry.io",
            Vendor::Honeybadger => "https://app.honeybadger.io",
            Vendor::Spike => "https://api.spike.sh",
            Vendor::Flare => "https://flareapp.io",
            Vendor::Rollbar => "https://api.rollbar.com",
            Vendor::Nightwatch => "https://nightwatch.laravel.com",
            Vendor::Datadog => "https://api.datadoghq.com",
            Vendor::Highlight => "https://pri.highlight.io",
        }
    }

    /// What the write-back tells this vendor. For Sentry:
    /// completing resolves, the assignee follows by email, and links made in the tracker show
    /// in Sentry. Each other vendor gets what its public API offers.
    pub fn writes(self) -> &'static [Action] {
        match self {
            Vendor::Sentry => &[Action::Resolve, Action::Assign, Action::Link, Action::Unlink],
            Vendor::Honeybadger => &[Action::Resolve, Action::Reopen, Action::Cancel, Action::Comment],
            Vendor::Spike => &[Action::Resolve, Action::Start, Action::Comment],
            Vendor::Flare => &[Action::Resolve, Action::Reopen, Action::Cancel, Action::Comment],
            Vendor::Rollbar => &[Action::Resolve, Action::Reopen, Action::Cancel],
            Vendor::Nightwatch => &[],
            Vendor::Datadog => &[Action::Resolve, Action::Reopen, Action::Cancel, Action::Start, Action::Comment],
            Vendor::Highlight => &[Action::Resolve, Action::Reopen, Action::Cancel, Action::Comment],
        }
    }

    /// Whether the vendor's issues are filed through an inbound address.
    pub fn inbound(self) -> bool {
        self != Vendor::Sentry
    }
}

// ---- schema -----------------------------------------------------------------------------------

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS monitoring_settings (vendor TEXT PRIMARY KEY, sync_status INTEGER NOT NULL DEFAULT 1, sync_comments INTEGER NOT NULL DEFAULT 1, updated_at TEXT);
         CREATE TABLE IF NOT EXISTS spike_imports (connection_id TEXT REFERENCES integration_connections(id) ON DELETE CASCADE, team_id TEXT NOT NULL, counter_id TEXT NOT NULL, issue_id TEXT NOT NULL, last_status TEXT NOT NULL, PRIMARY KEY(connection_id, team_id, counter_id));
         CREATE TABLE IF NOT EXISTS monitoring_seen (key TEXT PRIMARY KEY, state_id TEXT, assignee_id TEXT, seen_at INTEGER);
         CREATE TABLE IF NOT EXISTS monitoring_outbox (id INTEGER PRIMARY KEY AUTOINCREMENT, vendor TEXT NOT NULL, external_id TEXT NOT NULL, action TEXT NOT NULL, payload TEXT NOT NULL DEFAULT '{}', attempts INTEGER NOT NULL DEFAULT 0, next_at INTEGER NOT NULL DEFAULT 0, last_error TEXT, created_at TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS sentry_links (attachment_id TEXT PRIMARY KEY, issue_id TEXT NOT NULL, sentry_issue_id TEXT NOT NULL, external_issue_id TEXT);
         CREATE TABLE IF NOT EXISTS monitoring_records (attachment_id TEXT PRIMARY KEY, vendor TEXT NOT NULL, issue_id TEXT NOT NULL, external_id TEXT NOT NULL, url TEXT, pasted INTEGER NOT NULL DEFAULT 0);",
    )?;
    // Links the connectors wrote before this table existed (their system users made them).
    let _ = conn.execute(
        "INSERT OR IGNORE INTO monitoring_records (attachment_id, vendor, issue_id, external_id, url) \
         SELECT id, source, issue_id, external_id, url FROM attachments \
         WHERE creator_id IN (?1, ?2) AND external_id IS NOT NULL AND source IN ('sentry','honeybadger','spike','flare','rollbar','nightwatch','datadog','highlight')",
        params![crate::inbound::INBOUND_USER_ID, SENTRY_USER_ID],
    );
    Ok(())
}

// ---- vendor records -----------------------------------------------------------------------------

/// Whether `id` has the form of a record id at `v`, as each vendor documents it. The write-back
/// puts ids into API paths with the workspace's token, so anything else is refused, never sent.
/// - Sentry: a numeric issue id, or `metric:<numeric incident id>` (never written back).
/// - Honeybadger: `<numeric project id>/<numeric fault id>`.
/// - Flare and Rollbar: numeric error and item ids.
/// - Spike: an incident counter id such as `ops-116`, or its hex `_id`.
/// - Laravel Nightwatch: a slug or UUID (nothing is written back).
/// - Datadog: `case:<case UUID or key>`, or `monitor:<numeric id>[:<group>]` (never written back).
/// - Highlight: an alphanumeric error-group secure id.
pub fn valid_external_id(v: Vendor, id: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit());
    let slug = |s: &str| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    match v {
        Vendor::Sentry => digits(id) || id.strip_prefix("metric:").is_some_and(digits),
        Vendor::Honeybadger => id.split_once('/').is_some_and(|(p, f)| digits(p) && digits(f)),
        Vendor::Flare | Vendor::Rollbar => digits(id),
        Vendor::Spike | Vendor::Nightwatch => slug(id),
        Vendor::Datadog => {
            if let Some(case) = id.strip_prefix("case:") {
                return slug(case);
            }
            let Some(rest) = id.strip_prefix("monitor:") else { return false };
            let (monitor, group) = rest.split_once(':').map_or((rest, None), |(m, g)| (m, Some(g)));
            digits(monitor) && group.is_none_or(|g| !g.is_empty() && g.len() <= 200 && !g.chars().any(char::is_control))
        }
        Vendor::Highlight => !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric()),
    }
}

/// `s` as one URL path segment: everything but unreserved characters percent-encoded, so `/`,
/// `.`-segments, `?` and `#` can never change which API path is called.
pub fn segment(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// Remember a vendor record a connector put on an issue. The write-back acts only on these:
/// `attachments.source` and `external_id` are client-writable, so a link someone wrote by hand
/// (or edited) never aims a write-back with the workspace's token.
pub(crate) fn remember_record(store: &Store, attachment_id: &str, link: &ExternalLink, pasted: bool) {
    let _ = store.with_conn(|c| {
        c.execute(
            "INSERT INTO monitoring_records (attachment_id, vendor, issue_id, external_id, url, pasted) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(attachment_id) DO UPDATE SET vendor = excluded.vendor, issue_id = excluded.issue_id, external_id = excluded.external_id, url = excluded.url, pasted = excluded.pasted",
            params![attachment_id, link.source, link.issue_id, link.external_id, link.url, pasted],
        )?;
        if link.source == "spike" {
            // Only a signed delivery or explicit import can bind an issue to this account.
            // Empty status means webhook-only. Never poll on a webhook sender's behalf.
            c.execute(
                "INSERT OR IGNORE INTO spike_imports(connection_id,team_id,counter_id,issue_id,last_status)
                 SELECT x.id,i.team_id,?1,i.id,'' FROM integration_connections x, issues i
                 WHERE x.provider='spike' AND x.user_id IS NULL AND i.id=?2",
                params![link.external_id, link.issue_id],
            )?;
        }
        Ok::<_, rusqlite::Error>(())
    });
}

// ---- settings ---------------------------------------------------------------------------------

/// Whether status changes and comments go back to a vendor (Spike comment sharing is opt-in). Sentry has no switches: its automations are always on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub sync_status: bool,
    pub sync_comments: bool,
}

pub fn settings(c: &Connection, v: Vendor) -> Settings {
    c.query_row("SELECT sync_status, sync_comments FROM monitoring_settings WHERE vendor = ?1", [v.id()], |r| Ok(Settings { sync_status: r.get(0)?, sync_comments: r.get(1)? }))
        .optional()
        .ok()
        .flatten()
        .unwrap_or(Settings { sync_status: true, sync_comments: v != Vendor::Spike })
}

// ---- connections ------------------------------------------------------------------------------

/// The workspace connection of a vendor, if any.
pub fn connection_id(store: &Store, v: Vendor) -> Option<String> {
    store
        .with_conn(|c| c.query_row("SELECT id FROM integration_connections WHERE provider = ?1 AND user_id IS NULL ORDER BY created_at LIMIT 1", [v.id()], |r| r.get::<_, String>(0)).optional())
        .ok()
        .flatten()
}

/// A vendor's stored credentials with the connection id.
pub fn credentials(store: &Store, v: Vendor) -> Result<(String, Json), String> {
    let id = connection_id(store, v).ok_or_else(|| format!("{} is not connected: an admin connects it in Settings › Integrations", v.name()))?;
    let c = crate::connections::credentials(store, &id).map_err(|e| e.to_string())?.ok_or("the connection is gone")?;
    Ok((id, c))
}

/// Put the vendor record on an issue as an external link, written as the inbound connector.
pub fn link_record(store: &Store, link: &ExternalLink) {
    let Some(v) = Vendor::parse(&link.source) else { return };
    if !valid_external_id(v, &link.external_id) {
        tracing::warn!("monitoring: {} sent a record id that is not one of its ids; not linked", v.name());
        return;
    }
    let _ = store.ensure_system_user(crate::inbound::INBOUND_USER_ID, "Inbound", "#8A8F98");
    // A link someone pasted (same URL, no record id yet) becomes the record's link.
    let pasted: Option<String> = store
        .with_conn(|c| c.query_row("SELECT id FROM attachments WHERE issue_id = ?1 AND url = ?2 AND external_id IS NULL AND kind = 'link' LIMIT 1", params![link.issue_id, link.url], |r| r.get(0)).optional())
        .ok()
        .flatten();
    if let Some(id) = pasted {
        let m = crate::store::Mutation {
            mutation_id: None,
            entity: "attachments".into(),
            id: id.clone(),
            kind: "update".into(),
            data: json!({ "source": link.source, "external_id": link.external_id }).as_object().cloned().unwrap_or_default(),
        };
        match store.mutate_connector(crate::inbound::INBOUND_USER_ID, CLIENT_ID, &[m]) {
            Ok(_) => remember_record(store, &id, link, false),
            Err(e) => tracing::warn!("monitoring: could not adopt the link for {} {}: {}", link.source, link.external_id, e.message),
        }
        return;
    }
    match upsert(store, crate::inbound::INBOUND_USER_ID, Some(CLIENT_ID), link) {
        Ok((id, _)) => remember_record(store, &id, link, false),
        Err(e) => tracing::warn!("monitoring: could not link {} {}: {}", link.source, link.external_id, e.message),
    }
}

// ---- routes -----------------------------------------------------------------------------------

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/monitoring", get(list))
        .route("/api/monitoring/{vendor}/connection", post(connect).delete(disconnect))
        .route("/api/monitoring/{vendor}/settings", put(put_settings))
        .route("/api/monitoring/spike/sync", post(spike::sync))
        .merge(sentry::routes())
}

pub(crate) fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, AxumJson(json!({ "error": { "message": message.into() } }))).into_response()
}

fn vendor(v: &str) -> Result<Vendor, Response> {
    Vendor::parse(v).ok_or_else(|| error(StatusCode::NOT_FOUND, format!("no such monitoring integration; use one of {}", Vendor::ALL.map(Vendor::id).join(", "))))
}

fn admin(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    let ok = st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", &user)).unwrap_or(false);
    if ok { Ok(user) } else { Err(error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace")) }
}

/// One vendor as Settings › Integrations shows it.
pub fn vendor_answer(st: &CompatState, v: Vendor) -> Json {
    let row = connection_id(&st.store, v).and_then(|id| st.store.with_conn(|c| crate::connections::public_row(c, &id)).ok().flatten());
    let base = st.config.public_url.trim_end_matches('/').to_string();
    // Read before taking the connection below: the store's lock is not re-entrant.
    let sentry_creds = if v == Vendor::Sentry { credentials(&st.store, v).ok().map(|(_, c)| c) } else { None };
    st.store.with_conn(|c| {
        // Issues, not links: an issue can hold several of the vendor's records.
        let links: i64 = c.query_row("SELECT COUNT(DISTINCT issue_id) FROM attachments WHERE source = ?1", [v.id()], |r| r.get(0)).unwrap_or(0);
        let s = settings(c, v);
        let mut out = json!({
            "id": v.id(), "name": v.name(), "noun": v.noun(),
            "connected": row.is_some(), "connection": row, "links": links,
            "settings": { "sync_status": s.sync_status, "sync_comments": s.sync_comments },
            "has_settings": v != Vendor::Sentry && !v.writes().is_empty(),
            "writes": v.writes().iter().map(|a| a.id()).collect::<Vec<_>>(),
            "fields": v.fields().iter().map(|f| json!({ "key": f.key, "label": f.label, "required": f.required, "secret": f.secret })).collect::<Vec<_>>(),
            "inbound_adapter": v.inbound().then_some(v.id()),
        });
        if v == Vendor::Sentry {
            out["sentry"] = sentry::registration(&base);
            if let Some(creds) = &sentry_creds {
                out["sentry"]["organization"] = creds["organization"].clone();
                out["sentry"]["installation"] = creds["installation_id"].clone();
                out["sentry"]["has_token"] = json!(creds["token"].as_str().is_some_and(|t| !t.is_empty()));
            }
        }
        out
    })
}

async fn list(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    AxumJson(json!({ "vendors": Vendor::ALL.iter().map(|v| vendor_answer(&st, *v)).collect::<Vec<_>>() })).into_response()
}

async fn put_settings(State(st): State<CompatState>, Path(v): Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let v = match vendor(&v) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if v == Vendor::Sentry || v.writes().is_empty() {
        return error(StatusCode::BAD_REQUEST, format!("{} has no write-back settings", v.name()));
    }
    let Ok(Json::Object(patch)) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let mut s = st.store.with_conn(|c| settings(c, v));
    for (k, val) in &patch {
        let Some(b) = val.as_bool() else { return error(StatusCode::BAD_REQUEST, format!("`{k}` must be true or false")) };
        match k.as_str() {
            "sync_status" => s.sync_status = b,
            "sync_comments" if v.writes().contains(&Action::Comment) => s.sync_comments = b,
            "sync_comments" => return error(StatusCode::BAD_REQUEST, format!("{}'s API takes no comments", v.name())),
            _ => return error(StatusCode::BAD_REQUEST, format!("unknown setting `{k}`")),
        }
    }
    let now_ms = st.store.now_ms();
    let origin = crate::audit::Origin::from_headers(&headers);
    let saved = st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute(
            "INSERT INTO monitoring_settings (vendor, sync_status, sync_comments, updated_at) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(vendor) DO UPDATE SET sync_status = excluded.sync_status, sync_comments = excluded.sync_comments, updated_at = excluded.updated_at",
            params![v.id(), s.sync_status, s.sync_comments, crate::time::format_ts(now_ms)],
        )?;
        crate::audit::log(c, &origin, now_ms, "integration.monitoring_settings_changed", Some(&user), None, json!({ "vendor": v.id(), "fields": patch.keys().collect::<Vec<_>>() }))
    });
    if let Err(e) = saved {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    AxumJson(vendor_answer(&st, v)).into_response()
}

async fn connect(State(st): State<CompatState>, Path(v): Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let v = match vendor(&v) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if v.fields().is_empty() {
        return error(StatusCode::BAD_REQUEST, format!("{} needs no connection: it files issues through an inbound address", v.name()));
    }
    let Ok(Json::Object(input)) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let allowed: Vec<&str> = v.fields().iter().map(|f| f.key).chain(["api_url"]).collect();
    let mut creds = serde_json::Map::new();
    for (k, val) in &input {
        if !allowed.contains(&k.as_str()) {
            return error(StatusCode::BAD_REQUEST, format!("unknown field `{k}`; {} takes {}", v.name(), allowed.join(", ")));
        }
        let Some(s) = val.as_str() else { return error(StatusCode::BAD_REQUEST, format!("`{k}` must be text")) };
        if !s.trim().is_empty() {
            creds.insert(k.clone(), json!(s.trim()));
        }
    }
    for f in v.fields().iter().filter(|f| f.required) {
        if !creds.contains_key(f.key) {
            return error(StatusCode::BAD_REQUEST, format!("`{}` is required ({})", f.key, f.label));
        }
    }
    if let Some(u) = creds.get("api_url").and_then(Json::as_str)
        && !(u.starts_with("https://") || u.starts_with("http://"))
    {
        return error(StatusCode::BAD_REQUEST, "`api_url` must be an http(s) URL");
    }
    if v == Vendor::Sentry {
        let org = creds.get("organization").and_then(Json::as_str).unwrap_or_default();
        if !org.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_') {
            return error(StatusCode::BAD_REQUEST, "`organization` is the organization slug, such as `acme`");
        }
        // One Sentry organization per workspace: connecting another replaces the first, and an
        // installation from the same organization carries over.
        if let Ok((_, old)) = credentials(&st.store, v)
            && old["organization"].as_str() == Some(org)
        {
            for k in ["installation_id", "refresh_token", "expires_at"] {
                if !creds.contains_key(k) && !old[k].is_null() {
                    creds.insert(k.into(), old[k].clone());
                }
            }
            if !creds.contains_key("token") && old["installation_id"].is_string() && !old["token"].is_null() {
                creds.insert("token".into(), old["token"].clone());
            }
        }
        // Without an installation, connecting starts one: Sentry's `installation.created` for
        // this organization is accepted while it is pending (`sentry::INSTALL_WINDOW_MS`).
        if !creds.contains_key("installation_id") {
            creds.insert("pending_install_at".into(), json!(st.store.now_ms()));
        }
    }
    let mut creds = Json::Object(creds);
    let account = match vendors::verify(&st.store, v, &creds).await {
        Ok(a) => a,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("{} did not accept those credentials: {e}", v.name())),
    };
    if let Some(extra) = account.1.as_object() {
        for (k, val) in extra {
            creds[k] = val.clone();
        }
    }
    if let Some(old) = connection_id(&st.store, v) {
        let _ = crate::connections::delete(&st.store, &old);
    }
    if v == Vendor::Spike {
        // Older versions stored a default-on flag even though Spike did not accept comments.
        // Require consent for each new account and discard pending writes to the previous one.
        if st.store.with_conn(|c| c.execute_batch("DELETE FROM monitoring_outbox WHERE vendor = 'spike'; UPDATE monitoring_settings SET sync_comments = 0 WHERE vendor = 'spike'")).is_err() {
            return error(StatusCode::INTERNAL_SERVER_ERROR, "Could not reset Spike settings");
        }
    }
    let new = crate::connections::NewConnection { provider: v.id(), user_id: None, account: Some(&account.0), credentials: &creds, created_by: &user };
    if let Err(e) = crate::connections::save(&st.store, &new) {
        return error(StatusCode::BAD_REQUEST, e.to_string());
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, "integration.monitoring_connected", Some(&user), None, json!({ "vendor": v.id(), "account": account.0 })));
    (StatusCode::CREATED, AxumJson(vendor_answer(&st, v))).into_response()
}

async fn disconnect(State(st): State<CompatState>, Path(v): Path<String>, headers: HeaderMap) -> Response {
    let v = match vendor(&v) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Some(id) = connection_id(&st.store, v) {
        let _ = crate::connections::delete(&st.store, &id);
        let origin = crate::audit::Origin::from_headers(&headers);
        let now = st.store.now_ms();
        let _ = st.store.with_conn(|c| {
            c.execute("DELETE FROM monitoring_outbox WHERE vendor = ?1", [v.id()])?;
            crate::audit::log(c, &origin, now, "integration.monitoring_disconnected", Some(&user), None, json!({ "vendor": v.id() }))
        });
    }
    AxumJson(vendor_answer(&st, v)).into_response()
}
