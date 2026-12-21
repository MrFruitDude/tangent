//! Google Sheets export (INT-67, INT-68, INT-69): a spreadsheet in an admin's Google Drive that
//! Tangent keeps up to date with every issue of the workspace's public teams, and optionally
//! with projects and initiatives.
//!
//! - An admin connects a Google account (OAuth, scope `drive.file`: Tangent can only touch the
//!   files it creates). Tangent creates "Tangent Issues" in that Drive at once. One account per
//!   workspace; connecting again replaces it.
//! - "Projects" and "Initiatives" switches add a spreadsheet each ("Tangent Projects",
//!   "Tangent Initiatives"), created on the next update.
//! - Every hour, when anything in the workspace changed since the last update (the op log moved
//!   on), each spreadsheet's first sheet is cleared and rewritten: a header row and one row per
//!   record. Edits made in the sheet are overwritten; renaming the file or moving it keeps the
//!   sync working, because it is addressed by id. A spreadsheet deleted in Drive is created again.
//! - Owners update at once with "Update now" in settings or "Update Google Sheets" in the
//!   command menu (`POST …/sync`), whether or not anything changed.
//! - Only public teams' issues are written, and projects linked to at least one public team;
//!   nothing that lives only in private teams. Times are UTC (ISO 8601). Values are written
//!   `RAW`, so a cell is never run as a formula.
//!
//! ```text
//! GET    /api/integrations/google-sheets            state (no tokens): account, switches, sheets, last update
//! POST   /api/integrations/google-sheets/connect    the Google consent page to open: {url}
//! GET    /api/integrations/google-sheets/callback   Google sends the browser back here (code, state)
//! PUT    /api/integrations/google-sheets/settings   {projects?, initiatives?}
//! POST   /api/integrations/google-sheets/sync       update now
//! DELETE /api/integrations/google-sheets            disconnect (the spreadsheets stay in Drive)
//! ```
//!
//! The Google OAuth client is the operator's (`TANGENT_GOOGLE_CLIENT_ID`,
//! `TANGENT_GOOGLE_CLIENT_SECRET`; the redirect URI to register is
//! `<public URL>/api/integrations/google-sheets/callback`). `TANGENT_GOOGLE_AUTH_URL`,
//! `TANGENT_GOOGLE_TOKEN_URL` and `TANGENT_GOOGLE_SHEETS_URL` point at other endpoints (tests and
//! evidence use local mocks). Google calls go through `outbound.rs`: the URL guard, a client
//! pinned to the checked address with no redirects, and failures reported by status only.

use crate::Store;
use crate::compat::CompatState;
use axum::Json as AxumJson;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use base64::Engine;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

pub const PROVIDER: &str = "google-sheets";
const SETTINGS_KEY: &str = "google_sheets_settings";
/// The scopes asked for: files Tangent creates, and the account's address to show.
pub const SCOPES: &str = "https://www.googleapis.com/auth/drive.file openid email";
/// How often the workspace is checked for changes, and the least time between two updates.
pub const EVERY_MS: i64 = 60 * 60 * 1000;
const TICK: Duration = Duration::from_secs(60);
const STATE_TTL_MS: i64 = 10 * 60 * 1000;
/// Google Sheets keeps at most 50,000 characters in a cell.
const MAX_CELL: usize = 49_000;

/// The operator's Google OAuth client and the endpoints to call.
#[derive(Debug, Clone)]
pub struct GoogleConfig {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub auth_url: String,
    pub token_url: String,
    /// Sheets API base, without a trailing slash.
    pub sheets_url: String,
}

impl Default for GoogleConfig {
    fn default() -> Self {
        GoogleConfig {
            client_id: None,
            client_secret: None,
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_url: "https://oauth2.googleapis.com/token".into(),
            sheets_url: "https://sheets.googleapis.com".into(),
        }
    }
}

impl GoogleConfig {
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let mut c = GoogleConfig { client_id: var("TANGENT_GOOGLE_CLIENT_ID"), client_secret: var("TANGENT_GOOGLE_CLIENT_SECRET"), ..Default::default() };
        if let Some(v) = var("TANGENT_GOOGLE_AUTH_URL") {
            c.auth_url = v;
        }
        if let Some(v) = var("TANGENT_GOOGLE_TOKEN_URL") {
            c.token_url = v;
        }
        if let Some(v) = var("TANGENT_GOOGLE_SHEETS_URL") {
            c.sheets_url = v.trim_end_matches('/').to_string();
        }
        c
    }

    pub fn configured(&self) -> bool {
        self.client_id.is_some() && self.client_secret.is_some()
    }
}

// ---- the three spreadsheets ------------------------------------------------------------------

/// Which spreadsheet: issues (always), projects and initiatives (switches).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Issues,
    Projects,
    Initiatives,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Issues, Kind::Projects, Kind::Initiatives];

    pub fn key(self) -> &'static str {
        match self {
            Kind::Issues => "issues",
            Kind::Projects => "projects",
            Kind::Initiatives => "initiatives",
        }
    }

    /// The spreadsheet's file name in Drive.
    pub fn title(self) -> &'static str {
        match self {
            Kind::Issues => "Tangent Issues",
            Kind::Projects => "Tangent Projects",
            Kind::Initiatives => "Tangent Initiatives",
        }
    }

    fn tab(self) -> &'static str {
        match self {
            Kind::Issues => "Issues",
            Kind::Projects => "Projects",
            Kind::Initiatives => "Initiatives",
        }
    }
}

/// The issue columns, in the order the sheet shows them.
pub const ISSUE_COLUMNS: &[&str] = &[
    "ID", "Team", "Title", "Description", "Status", "Estimate", "Priority", "Project ID", "Project", "Creator", "Assignee", "Labels",
    "Cycle Number", "Cycle Name", "Cycle Start", "Cycle End", "Due Date", "Parent issue", "Initiatives", "Project Milestone ID",
    "Project Milestone", "SLA Status", "Roadmaps", "Created", "Updated", "Started", "Triaged", "Completed", "Canceled", "Archived",
];

pub const PROJECT_COLUMNS: &[&str] = &[
    "ID", "Name", "URL", "Summary", "Description", "Status", "Priority", "Milestones", "Creator", "Lead", "Members",
    "Start Date (Start)", "Start Date (End)", "Target Date (Start)", "Target Date (End)", "Created At", "Started At", "Updated At",
    "Completed At", "Canceled At", "Archived At", "Teams", "Initiatives", "Health", "Latest Update", "Latest Update Date",
    "Customer Count", "Customer Revenue",
];

pub const INITIATIVE_COLUMNS: &[&str] = &[
    "ID", "Parent ID", "Name", "URL", "Description", "Details", "Status", "Creator", "Owner", "Target Date (Start)",
    "Target Date (End)", "Created At", "Started At", "Updated At", "Completed At", "Archived At", "Teams", "Health", "Latest Update",
    "Latest Update Date",
];

/// Ids of the teams whose data goes to the sheets: public, not deleted.
pub fn public_teams(c: &Connection) -> rusqlite::Result<HashSet<String>> {
    c.prepare("SELECT id FROM teams WHERE COALESCE(private, 0) = 0 AND deleted_at IS NULL")?.query_map([], |r| r.get::<_, String>(0))?.collect()
}

fn cut(s: String) -> String {
    if s.chars().count() <= MAX_CELL { s } else { s.chars().take(MAX_CELL).collect::<String>() + "…" }
}

/// The issue sheet: header and rows. Built from the CSV export's columns (`exports.rs`).
pub fn issue_table(c: &Connection, now_ms: i64) -> rusqlite::Result<Vec<Vec<String>>> {
    let teams = public_teams(c)?;
    let rows = crate::exports::issue_rows(c, &teams, &teams, now_ms)?;
    let at: HashMap<&str, usize> = crate::exports::ISSUE_HEADER.iter().enumerate().map(|(i, h)| (*h, i)).collect();
    let mut out = vec![ISSUE_COLUMNS.iter().map(|s| s.to_string()).collect::<Vec<_>>()];
    for r in rows {
        // Tangent has no roadmaps: the column stays empty.
        out.push(ISSUE_COLUMNS.iter().map(|col| at.get(col).and_then(|i| r.get(*i)).cloned().map(cut).unwrap_or_default()).collect());
    }
    Ok(out)
}

/// A list of ids from a JSON column (an array, or its text as SQLite keeps it).
fn id_list(v: &Json) -> Vec<String> {
    match v {
        Json::String(s) => serde_json::from_str(s).unwrap_or_default(),
        other => serde_json::from_value(other.clone()).unwrap_or_default(),
    }
}

/// The names of the public teams among `ids` (a private team is never named in a sheet).
fn public_team_names(c: &Connection, ids: &Json, public: &HashSet<String>) -> String {
    let kept: Vec<String> = id_list(ids).into_iter().filter(|t| public.contains(t)).collect();
    names(c, &json!(kept), "teams")
}

fn names(c: &Connection, ids: &Json, table: &str) -> String {
    let ids = id_list(ids);
    let mut out: Vec<String> = ids.iter().filter_map(|id| c.query_row(&format!("SELECT name FROM {table} WHERE id = ?1"), [id], |r| r.get::<_, String>(0)).ok()).collect();
    out.sort_by_key(|n| n.to_lowercase());
    out.join(", ")
}

fn s(v: &Json) -> String {
    match v {
        Json::Null => String::new(),
        Json::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn status_name(status: &str) -> String {
    match status {
        "backlog" => "Backlog",
        "planned" => "Planned",
        "started" => "In Progress",
        "paused" => "Paused",
        "completed" => "Completed",
        "canceled" => "Canceled",
        "active" => "Active",
        "" => "",
        other => return other.to_string(),
    }
    .to_string()
}

fn health_name(h: &str) -> String {
    match h {
        "onTrack" | "on_track" => "On track",
        "atRisk" | "at_risk" => "At risk",
        "offTrack" | "off_track" => "Off track",
        other => other,
    }
    .to_string()
}

fn rows(c: &Connection, sql: &str, p: impl rusqlite::Params) -> rusqlite::Result<Vec<Json>> {
    crate::compat::db::plain_rows(c, sql, p)
}

/// Period end of a fuzzy date (`2026-04-01` with `quarter` → `2026-06-30`); the date itself
/// when it is a plain day.
fn period_end(c: &Connection, date: &str, resolution: &str) -> String {
    if date.is_empty() {
        return String::new();
    }
    let fiscal = crate::workspace::fiscal_start(c).unwrap_or(1);
    crate::store::projects::snap_in(date, resolution, true, fiscal).unwrap_or_else(|| date.to_string())
}

fn period_start(c: &Connection, date: &str, resolution: &str) -> String {
    if date.is_empty() {
        return String::new();
    }
    let fiscal = crate::workspace::fiscal_start(c).unwrap_or(1);
    crate::store::projects::snap_in(date, resolution, false, fiscal).unwrap_or_else(|| date.to_string())
}

/// The project sheet: projects linked to at least one public team, not in the trash.
pub fn project_table(c: &Connection, public_url: &str) -> rusqlite::Result<Vec<Vec<String>>> {
    let teams = public_teams(c)?;
    let mut out = vec![PROJECT_COLUMNS.iter().map(|s| s.to_string()).collect::<Vec<_>>()];
    for p in rows(c, "SELECT * FROM projects WHERE deleted_at IS NULL ORDER BY name COLLATE NOCASE", [])? {
        let team_ids = id_list(&p["team_ids"]);
        if !team_ids.iter().any(|t| teams.contains(t)) {
            continue;
        }
        let id = s(&p["id"]);
        let user = |k: &str| c.query_row("SELECT name FROM users WHERE id = ?1", [s(&p[k])], |r| r.get::<_, String>(0)).unwrap_or_default();
        let milestones: Vec<String> = c.prepare("SELECT name FROM milestones WHERE project_id = ?1 ORDER BY sort_order, created_at")?.query_map([&id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let initiatives: Vec<String> = c
            .prepare("SELECT i.name FROM initiative_projects ip JOIN initiatives i ON i.id = ip.initiative_id WHERE ip.project_id = ?1 ORDER BY i.name COLLATE NOCASE")?
            .query_map([&id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let latest: Option<(String, String)> = c
            .query_row("SELECT COALESCE(body, ''), created_at FROM project_updates WHERE project_id = ?1 ORDER BY created_at DESC LIMIT 1", [&id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        // Requests on the project itself, or on its issues in public teams (a private team's
        // request would tell the sheet's readers what that team works on).
        let (customers, revenue): (i64, i64) = c
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(revenue), 0) FROM customers WHERE id IN (SELECT cr.customer_id FROM customer_requests cr \
                 LEFT JOIN issues i ON i.id = cr.issue_id \
                 WHERE (cr.project_id = ?1 OR i.project_id = ?1) \
                   AND (cr.issue_id IS NULL OR (i.trashed_at IS NULL AND i.team_id IN (SELECT id FROM teams WHERE COALESCE(private, 0) = 0 AND deleted_at IS NULL))))",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or((0, 0));
        let started: String = c
            .query_row("SELECT MIN(started_at) FROM issues WHERE project_id = ?1 AND started_at IS NOT NULL", [&id], |r| r.get::<_, Option<String>>(0))
            .ok()
            .flatten()
            .unwrap_or_default();
        let key = p["identifier"].as_str().filter(|k| !k.is_empty()).unwrap_or(&id).to_string();
        let (sd, sr, td, tr) = (s(&p["start_date"]), s(&p["start_date_resolution"]), s(&p["target_date"]), s(&p["target_date_resolution"]));
        let status = c
            .query_row("SELECT name FROM project_statuses WHERE id = ?1", [s(&p["status_id"])], |r| r.get::<_, String>(0))
            .unwrap_or_else(|_| status_name(&s(&p["status"])));
        out.push(
            vec![
                id.clone(),
                s(&p["name"]),
                format!("{}/project/{key}", public_url.trim_end_matches('/')),
                String::new(), // Summary: Tangent projects have one description.
                s(&p["description"]),
                status,
                crate::exports::priority_name(p["priority"].as_i64().unwrap_or(0)).to_string(),
                milestones.join(", "),
                user("creator_id"),
                user("lead_id"),
                names(c, &p["member_ids"], "users"),
                period_start(c, &sd, &sr),
                period_end(c, &sd, &sr),
                period_start(c, &td, &tr),
                period_end(c, &td, &tr),
                s(&p["created_at"]),
                started,
                s(&p["updated_at"]),
                s(&p["completed_at"]),
                s(&p["canceled_at"]),
                s(&p["archived_at"]),
                public_team_names(c, &p["team_ids"], &teams),
                initiatives.join(", "),
                health_name(&s(&p["health"])),
                latest.as_ref().map(|l| l.0.clone()).unwrap_or_default(),
                latest.as_ref().map(|l| l.1.clone()).unwrap_or_default(),
                if customers > 0 { customers.to_string() } else { String::new() },
                if revenue > 0 { revenue.to_string() } else { String::new() },
            ]
            .into_iter()
            .map(cut)
            .collect(),
        );
    }
    Ok(out)
}

/// The initiative sheet: every initiative.
pub fn initiative_table(c: &Connection, public_url: &str) -> rusqlite::Result<Vec<Vec<String>>> {
    let public = public_teams(c)?;
    let mut out = vec![INITIATIVE_COLUMNS.iter().map(|s| s.to_string()).collect::<Vec<_>>()];
    for i in rows(c, "SELECT * FROM initiatives ORDER BY sort_order, name COLLATE NOCASE", [])? {
        let id = s(&i["id"]);
        let user = |k: &str| c.query_row("SELECT name FROM users WHERE id = ?1", [s(&i[k])], |r| r.get::<_, String>(0)).unwrap_or_default();
        let latest: Option<(String, String)> = c
            .query_row("SELECT COALESCE(body, ''), created_at FROM initiative_updates WHERE initiative_id = ?1 ORDER BY created_at DESC LIMIT 1", [&id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let mut teams: Vec<String> = Vec::new();
        for p in rows(c, "SELECT p.team_ids FROM initiative_projects ip JOIN projects p ON p.id = ip.project_id WHERE ip.initiative_id = ?1 AND p.deleted_at IS NULL", [&id])? {
            for t in public_team_names(c, &p["team_ids"], &public).split(", ").filter(|t| !t.is_empty()) {
                if !teams.iter().any(|x| x == t) {
                    teams.push(t.to_string());
                }
            }
        }
        teams.sort_by_key(|t| t.to_lowercase());
        let parent = c
            .query_row("SELECT parent_id FROM initiative_parents WHERE initiative_id = ?1 ORDER BY sort_order LIMIT 1", [&id], |r| r.get::<_, String>(0))
            .ok()
            .or_else(|| i["parent_id"].as_str().map(str::to_string))
            .unwrap_or_default();
        let key = i["identifier"].as_str().filter(|k| !k.is_empty()).unwrap_or(&id).to_string();
        let (td, tr) = (s(&i["target_date"]), s(&i["target_date_resolution"]));
        out.push(
            vec![
                id.clone(),
                parent,
                s(&i["name"]),
                format!("{}/initiative/{key}", public_url.trim_end_matches('/')),
                s(&i["description"]),
                String::new(), // Details: Tangent initiatives have one description.
                status_name(&s(&i["status"])),
                user("creator_id"),
                user("owner_id"),
                period_start(c, &td, &tr),
                period_end(c, &td, &tr),
                s(&i["created_at"]),
                s(&i["started_at"]),
                s(&i["updated_at"]),
                s(&i["completed_at"]),
                String::new(), // Archived At: Tangent initiatives are not archived.
                teams.join(", "),
                health_name(&s(&i["health"])),
                latest.as_ref().map(|l| l.0.clone()).unwrap_or_default(),
                latest.as_ref().map(|l| l.1.clone()).unwrap_or_default(),
            ]
            .into_iter()
            .map(cut)
            .collect(),
        );
    }
    Ok(out)
}

// ---- settings and sync state -------------------------------------------------------------------

/// One spreadsheet Tangent maintains.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sheet {
    pub id: String,
    pub url: String,
    pub rows: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub projects: bool,
    pub initiatives: bool,
    pub sheets: HashMap<String, Sheet>,
    /// When the last update finished (ms) and the op log position it wrote.
    pub last_sync_ms: i64,
    pub last_seq: i64,
    pub last_error: Option<String>,
    pub last_error_ms: i64,
}

impl Settings {
    fn json(&self) -> Json {
        let sheets: serde_json::Map<String, Json> =
            self.sheets.iter().map(|(k, v)| (k.clone(), json!({"id": v.id, "url": v.url, "rows": v.rows, "updated_at": v.updated_at}))).collect();
        json!({
            "projects": self.projects, "initiatives": self.initiatives, "sheets": sheets, "last_sync_ms": self.last_sync_ms,
            "last_seq": self.last_seq, "last_error": self.last_error, "last_error_ms": self.last_error_ms,
        })
    }

    fn from(v: &Json) -> Settings {
        let sheets = v["sheets"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, x)| {
                        (
                            k.clone(),
                            Sheet { id: s(&x["id"]), url: s(&x["url"]), rows: x["rows"].as_i64().unwrap_or(0), updated_at: s(&x["updated_at"]) },
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        Settings {
            projects: v["projects"].as_bool().unwrap_or(false),
            initiatives: v["initiatives"].as_bool().unwrap_or(false),
            sheets,
            last_sync_ms: v["last_sync_ms"].as_i64().unwrap_or(0),
            last_seq: v["last_seq"].as_i64().unwrap_or(0),
            last_error: v["last_error"].as_str().map(str::to_string),
            last_error_ms: v["last_error_ms"].as_i64().unwrap_or(0),
        }
    }

    fn wants(&self, k: Kind) -> bool {
        match k {
            Kind::Issues => true,
            Kind::Projects => self.projects,
            Kind::Initiatives => self.initiatives,
        }
    }
}

pub fn settings(c: &Connection) -> Settings {
    crate::audit::setting(c, SETTINGS_KEY).ok().flatten().and_then(|s| serde_json::from_str::<Json>(&s).ok()).map(|v| Settings::from(&v)).unwrap_or_default()
}

fn save_settings(c: &Connection, s: &Settings) -> rusqlite::Result<()> {
    crate::audit::set_setting(c, SETTINGS_KEY, Some(&s.json().to_string()))
}

fn op_seq(c: &Connection) -> i64 {
    c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0)).unwrap_or(0)
}

pub fn connection_id(store: &Store) -> Option<String> {
    store
        .with_conn(|c| c.query_row("SELECT id FROM integration_connections WHERE provider = ?1 AND user_id IS NULL ORDER BY created_at LIMIT 1", [PROVIDER], |r| r.get::<_, String>(0)))
        .ok()
}

// ---- Google calls ------------------------------------------------------------------------------

/// Why a Google call failed, by status only: never what Google wrote back.
pub fn reason(e: &crate::outbound::OutboundError) -> String {
    match e.status {
        Some(400 | 401) => "Google refused Tangent's access (it may have been revoked): connect Google Sheets again".into(),
        Some(403) => "Google refused the request (HTTP 403): the account may lack access to the spreadsheet or the Sheets API is off".into(),
        Some(429) => "Google is limiting requests (HTTP 429): Tangent tries again at the next update".into(),
        Some(s) if (300..400).contains(&s) => format!("Google answered with a redirect (HTTP {s}), which Tangent doesn't follow"),
        Some(s) => format!("Google answered HTTP {s}"),
        None => "Google could not be reached".into(),
    }
}

enum Req<'a> {
    Form(&'a [(&'a str, &'a str)]),
    Json(&'a Json),
}

/// One call, guarded and pinned, without redirects. `Err((status, reason))`.
async fn call(store: &Store, url: &str, bearer: Option<&str>, req: Req<'_>) -> Result<Json, (Option<u16>, String)> {
    let (host, addr) = crate::outbound::guard(store, url).await.map_err(|e| (None, format!("Google can't be called at that address: {e}")))?;
    let http = crate::outbound::pinned_client(&host, addr, Duration::from_secs(60));
    let res = crate::outbound::send(store, None, &[Duration::from_millis(300), Duration::from_secs(2)], || {
        let mut b = http.post(url);
        if let Some(t) = bearer {
            b = b.bearer_auth(t);
        }
        match &req {
            Req::Form(f) => b.header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(f).unwrap_or_default()),
            Req::Json(j) => b.header("content-type", "application/json").body(j.to_string()),
        }
    })
    .await
    .map_err(|e| (e.status, reason(&e)))?;
    let text = res.text().await.map_err(|_| (None, "Google's answer could not be read".to_string()))?;
    if text.trim().is_empty() {
        return Ok(Json::Null);
    }
    serde_json::from_str(&text).map_err(|_| (None, "Google's answer was not the JSON Tangent expects".to_string()))
}

/// The account's address from an OpenID `id_token` (taken straight from Google's token
/// endpoint over TLS, so its payload is read without checking the signature).
fn id_token_email(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice::<Json>(&bytes).ok()?["email"].as_str().map(str::to_string)
}

/// A usable access token: the saved one while it lasts, else a fresh one from the refresh
/// token (saved back).
async fn access_token(store: &Store, config: &GoogleConfig, id: &str) -> anyhow::Result<String> {
    let creds = crate::connections::credentials(store, id)?.ok_or_else(|| anyhow::anyhow!("the Google connection is gone"))?;
    let now = store.now_ms();
    if let Some(t) = creds["access_token"].as_str()
        && creds["expires_at_ms"].as_i64().unwrap_or(0) > now + 60_000
    {
        return Ok(t.to_string());
    }
    let refresh = creds["refresh_token"].as_str().ok_or_else(|| anyhow::anyhow!("Google gave no refresh token: connect Google Sheets again"))?;
    let (cid, secret) = (config.client_id.clone().unwrap_or_default(), config.client_secret.clone().unwrap_or_default());
    let form = [("grant_type", "refresh_token"), ("refresh_token", refresh), ("client_id", cid.as_str()), ("client_secret", secret.as_str())];
    let out = call(store, &config.token_url, None, Req::Form(&form)).await.map_err(|e| anyhow::anyhow!(e.1))?;
    let token = out["access_token"].as_str().ok_or_else(|| anyhow::anyhow!("Google sent no access token"))?.to_string();
    let mut next = creds.clone();
    next["access_token"] = json!(token);
    next["expires_at_ms"] = json!(now + out["expires_in"].as_i64().unwrap_or(3600) * 1000);
    let account: Option<String> = store.with_conn(|c| c.query_row("SELECT account FROM integration_connections WHERE id = ?1", [id], |r| r.get(0))).ok().flatten();
    let by: String = store.with_conn(|c| c.query_row("SELECT created_by FROM integration_connections WHERE id = ?1", [id], |r| r.get(0))).unwrap_or_default();
    crate::connections::save(store, &crate::connections::NewConnection { provider: PROVIDER, user_id: None, account: account.as_deref(), credentials: &next, created_by: &by })?;
    Ok(token)
}

/// Create a spreadsheet; `(id, url)`.
async fn create_sheet(store: &Store, config: &GoogleConfig, token: &str, kind: Kind) -> Result<(String, String), (Option<u16>, String)> {
    let body = json!({
        "properties": {"title": kind.title()},
        "sheets": [{"properties": {"title": kind.tab(), "gridProperties": {"frozenRowCount": 1}}}],
    });
    let out = call(store, &format!("{}/v4/spreadsheets", config.sheets_url), Some(token), Req::Json(&body)).await?;
    let id = out["spreadsheetId"].as_str().ok_or((None, "Google sent no spreadsheet id".to_string()))?.to_string();
    let url = out["spreadsheetUrl"].as_str().map(str::to_string).unwrap_or_else(|| format!("https://docs.google.com/spreadsheets/d/{id}/edit"));
    Ok((id, url))
}

/// Replace the first sheet's contents with `table`.
async fn write_sheet(store: &Store, config: &GoogleConfig, token: &str, id: &str, table: &[Vec<String>]) -> Result<(), (Option<u16>, String)> {
    let base = format!("{}/v4/spreadsheets/{id}/values", config.sheets_url);
    call(store, &format!("{base}:batchClear"), Some(token), Req::Json(&json!({"ranges": ["A:AZ"]}))).await?;
    let body = json!({"valueInputOption": "RAW", "data": [{"range": "A1", "majorDimension": "ROWS", "values": table}]});
    call(store, &format!("{base}:batchUpdate"), Some(token), Req::Json(&body)).await?;
    Ok(())
}

/// What one update did.
#[derive(Debug, Clone, Default)]
pub struct SyncResult {
    /// `(kind, rows written, created)` per spreadsheet.
    pub sheets: Vec<(&'static str, usize, bool)>,
}

impl SyncResult {
    pub fn json(&self) -> Json {
        json!({ "sheets": self.sheets.iter().map(|(k, n, c)| json!({"kind": k, "rows": n, "created": c})).collect::<Vec<_>>() })
    }
}

static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Write every wanted spreadsheet now (one update at a time).
pub async fn sync(store: &Store, config: &GoogleConfig, public_url: &str) -> anyhow::Result<SyncResult> {
    let _one = RUNNING.lock().await;
    let id = connection_id(store).ok_or_else(|| anyhow::anyhow!("Google Sheets is not connected"))?;
    let result = sync_inner(store, config, public_url, &id).await;
    let now = store.now_ms();
    store.with_conn(|c| {
        let mut s = settings(c);
        match &result {
            Ok(_) => {
                s.last_error = None;
                s.last_error_ms = 0;
            }
            Err(e) => {
                s.last_error = Some(e.to_string());
                s.last_error_ms = now;
            }
        }
        let _ = save_settings(c, &s);
    });
    match &result {
        Ok(_) => crate::connections::record_success(store, &id),
        Err(e) => crate::connections::record_failure(store, &id, &e.to_string()),
    }
    result
}

async fn sync_inner(store: &Store, config: &GoogleConfig, public_url: &str, id: &str) -> anyhow::Result<SyncResult> {
    let token = access_token(store, config, id).await?;
    let mut result = SyncResult::default();
    let seq = store.with_conn(op_seq);
    for kind in Kind::ALL {
        let s = store.with_conn(settings);
        if !s.wants(kind) {
            continue;
        }
        let now = store.now_ms();
        let table = store.with_conn(|c| match kind {
            Kind::Issues => issue_table(c, now),
            Kind::Projects => project_table(c, public_url),
            Kind::Initiatives => initiative_table(c, public_url),
        })?;
        let mut created = false;
        let mut sheet = s.sheets.get(kind.key()).cloned().unwrap_or_default();
        if sheet.id.is_empty() {
            let (sid, url) = create_sheet(store, config, &token, kind).await.map_err(|e| anyhow::anyhow!(e.1))?;
            sheet = Sheet { id: sid, url, ..Default::default() };
            created = true;
        }
        match write_sheet(store, config, &token, &sheet.id, &table).await {
            Ok(()) => {}
            // Deleted in Drive (or no longer reachable with this grant): make a new one.
            Err((Some(404), _)) if !created => {
                let (sid, url) = create_sheet(store, config, &token, kind).await.map_err(|e| anyhow::anyhow!(e.1))?;
                sheet = Sheet { id: sid, url, ..Default::default() };
                created = true;
                write_sheet(store, config, &token, &sheet.id, &table).await.map_err(|e| anyhow::anyhow!(e.1))?;
            }
            Err(e) => return Err(anyhow::anyhow!(e.1)),
        }
        sheet.rows = table.len() as i64 - 1;
        sheet.updated_at = crate::time::format_ts(store.now_ms());
        store.with_conn(|c| {
            let mut s = settings(c);
            s.sheets.insert(kind.key().to_string(), sheet.clone());
            save_settings(c, &s)
        })?;
        result.sheets.push((kind.key(), table.len() - 1, created));
    }
    let now = store.now_ms();
    store.with_conn(|c| {
        let mut s = settings(c);
        s.last_sync_ms = now;
        s.last_seq = seq;
        save_settings(c, &s)
    })?;
    Ok(result)
}

/// The hourly rule: update when connected, an hour has passed since the last update and the
/// workspace changed since. Returns what was done, or `None` when nothing was due.
pub async fn tick(store: &Store, config: &GoogleConfig, public_url: &str) -> Option<anyhow::Result<SyncResult>> {
    connection_id(store)?;
    let (s, seq) = store.with_conn(|c| (settings(c), op_seq(c)));
    let now = store.now_ms();
    // A failed update is tried again an hour after the failure, like a regular one.
    let last = s.last_sync_ms.max(s.last_error_ms);
    if now - last < EVERY_MS || (seq <= s.last_seq && s.last_error.is_none()) {
        return None;
    }
    Some(sync(store, config, public_url).await)
}

pub fn spawn(store: Arc<Store>, config: Arc<crate::compat::Config>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(TICK).await;
            if let Some(Err(e)) = tick(&store, &config.google, &config.public_url).await {
                tracing::warn!("Google Sheets update failed: {e}");
            }
        }
    })
}

// ---- HTTP --------------------------------------------------------------------------------------

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, AxumJson(json!({ "error": { "message": message.into() } }))).into_response()
}

fn admin(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    // Owners only: the sync copies every public issue into a spreadsheet, which makes it a
    // workspace export, and exports are an owner power (MEM-07).
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &user)).ok().flatten();
    if role.as_deref() == Some("owner") { Ok(user) } else { Err(error(StatusCode::FORBIDDEN, "only workspace owners can manage the Google Sheets export")) }
}

pub fn redirect_uri(config: &crate::compat::Config) -> String {
    format!("{}/api/integrations/google-sheets/callback", config.public_url)
}

pub fn summary(st: &CompatState) -> Json {
    let id = connection_id(&st.store);
    let row = id.as_deref().and_then(|id| st.store.with_conn(|c| crate::connections::public_row(c, id)).ok().flatten());
    let s = st.store.with_conn(settings);
    let sheets: Vec<Json> = Kind::ALL
        .iter()
        .filter(|k| s.wants(**k) || s.sheets.contains_key(k.key()))
        .map(|k| {
            let sh = s.sheets.get(k.key()).cloned().unwrap_or_default();
            json!({
                "kind": k.key(), "title": k.title(), "enabled": s.wants(*k), "spreadsheet_id": (!sh.id.is_empty()).then_some(sh.id.clone()),
                "url": (!sh.url.is_empty()).then_some(sh.url.clone()), "rows": sh.rows, "updated_at": (!sh.updated_at.is_empty()).then_some(sh.updated_at.clone()),
            })
        })
        .collect();
    let connected = row.is_some();
    json!({
        "configured": st.config.google.configured(),
        "connected": connected,
        "account": row.as_ref().and_then(|r| r["account"].as_str().map(str::to_string)),
        "connection": row,
        "redirect_uri": redirect_uri(&st.config),
        "settings": {"projects": s.projects, "initiatives": s.initiatives},
        "sheets": sheets,
        "last_sync_at": (s.last_sync_ms > 0).then(|| crate::time::format_ts(s.last_sync_ms)),
        "next_sync_at": (connected && s.last_sync_ms > 0).then(|| crate::time::format_ts(s.last_sync_ms + EVERY_MS)),
        "last_error": s.last_error,
    })
}

pub async fn get_state(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    AxumJson(summary(&st)).into_response()
}

/// `POST …/connect`: the Google page to open (state remembered for ten minutes).
pub async fn connect(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !st.config.google.configured() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Google isn't set up on this server: the operator sets TANGENT_GOOGLE_CLIENT_ID and TANGENT_GOOGLE_CLIENT_SECRET");
    }
    let state = uuid::Uuid::new_v4().simple().to_string();
    let now = st.store.now_ms();
    let saved = st.store.with_conn(|c| {
        c.execute("DELETE FROM chat_oauth_states WHERE created_at_ms < ?1", [now - STATE_TTL_MS])?;
        c.execute("INSERT INTO chat_oauth_states (state, provider, user_id, personal, created_at_ms) VALUES (?1, ?2, ?3, 0, ?4)", params![state, PROVIDER, user, now])
    });
    if let Err(e) = saved {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let g = &st.config.google;
    let q = [
        ("client_id", g.client_id.clone().unwrap_or_default()),
        ("redirect_uri", redirect_uri(&st.config)),
        ("response_type", "code".into()),
        ("scope", SCOPES.into()),
        ("access_type", "offline".into()),
        ("prompt", "consent".into()),
        ("include_granted_scopes", "true".into()),
        ("state", state),
    ];
    AxumJson(json!({ "url": format!("{}?{}", g.auth_url, serde_urlencoded::to_string(q).unwrap_or_default()) })).into_response()
}

fn page(title: &str, text: &str) -> Response {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    Html(format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'><title>{t}</title>\
         <body style='font:15px -apple-system,system-ui,sans-serif;max-width:32rem;margin:15vh auto;padding:0 1rem;color:#222'>\
         <h1 style='font-size:20px'>{t}</h1><p>{x}</p><p style='color:#888'>You can close this window and go back to Tangent.</p></body>",
        t = esc(title),
        x = esc(text)
    ))
    .into_response()
}

#[derive(serde::Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// `GET …/callback`: trade Google's code for tokens, save the connection, create the sheets.
pub async fn callback(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<Callback>) -> Response {
    let fail = "Google Sheets was not connected";
    let now = st.store.now_ms();
    let Some(state) = q.state.as_deref() else { return page(fail, "The link is missing its state. Start again from Tangent's settings.") };
    let row: Option<(String, i64)> = st
        .store
        .with_conn(|c| c.query_row("SELECT user_id, created_at_ms FROM chat_oauth_states WHERE state = ?1 AND provider = ?2", params![state, PROVIDER], |r| Ok((r.get(0)?, r.get(1)?))).optional())
        .ok()
        .flatten();
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM chat_oauth_states WHERE state = ?1", [state]));
    let Some((user, _)) = row.filter(|r| now - r.1 <= STATE_TTL_MS) else {
        return page(fail, "This link has expired or was already used. Start again from Tangent's settings.");
    };
    if q.error.is_some() {
        return page(fail, "Google did not grant access.");
    }
    let Some(code) = q.code else { return page(fail, "Google sent no code.") };
    let g = st.config.google.clone();
    let (cid, secret, redirect) = (g.client_id.clone().unwrap_or_default(), g.client_secret.clone().unwrap_or_default(), redirect_uri(&st.config));
    let form = [("grant_type", "authorization_code"), ("code", code.as_str()), ("client_id", cid.as_str()), ("client_secret", secret.as_str()), ("redirect_uri", redirect.as_str())];
    let out = match call(&st.store, &g.token_url, None, Req::Form(&form)).await {
        Ok(o) => o,
        Err(e) => return page(fail, &e.1),
    };
    let Some(refresh) = out["refresh_token"].as_str() else { return page(fail, "Google gave no lasting access. Start again and allow access.") };
    let account = out["id_token"].as_str().and_then(id_token_email).unwrap_or_else(|| "Google account".into());
    let creds = json!({
        "refresh_token": refresh, "access_token": out["access_token"], "expires_at_ms": now + out["expires_in"].as_i64().unwrap_or(3600) * 1000,
        "scope": out["scope"],
    });
    // One account per workspace: connecting again replaces the old one and starts new sheets.
    if let Some(old) = connection_id(&st.store) {
        let _ = crate::connections::delete(&st.store, &old);
    }
    if let Err(e) = crate::connections::save(&st.store, &crate::connections::NewConnection { provider: PROVIDER, user_id: None, account: Some(&account), credentials: &creds, created_by: &user }) {
        return page(fail, &e.to_string());
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let _ = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let mut s = settings(c);
        s.sheets.clear();
        s.last_sync_ms = 0;
        s.last_seq = 0;
        save_settings(c, &s)?;
        crate::audit::log(c, &origin, now, "integration.google_sheets_connected", Some(&user), None, json!({ "account": account }))
    });
    match sync(&st.store, &g, &st.config.public_url).await {
        Ok(_) => page("Google Sheets connected", &format!("Tangent created “Tangent Issues” in the Google Drive of {account} and keeps it up to date every hour.")),
        Err(e) => page("Google Sheets connected", &format!("The account {account} is connected, but the first update failed: {e}. Use Update now in Tangent's settings.")),
    }
}

pub async fn put_settings(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(input) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let now = st.store.now_ms();
    let r = st.store.with_conn(|c| -> Result<(), String> {
        let mut s = settings(c);
        if let Some(v) = input.get("projects") {
            s.projects = v.as_bool().ok_or("`projects` must be true or false")?;
        }
        if let Some(v) = input.get("initiatives") {
            s.initiatives = v.as_bool().ok_or("`initiatives` must be true or false")?;
        }
        save_settings(c, &s).map_err(|e| e.to_string())?;
        let origin = crate::audit::Origin::from_headers(&headers);
        crate::audit::log(c, &origin, now, "integration.google_sheets_settings_changed", Some(&user), None, json!({ "projects": s.projects, "initiatives": s.initiatives }))
            .map_err(|e| e.to_string())
    });
    match r {
        Ok(()) => AxumJson(summary(&st)).into_response(),
        Err(m) => error(StatusCode::BAD_REQUEST, m),
    }
}

/// `POST …/sync`: update now (an admin from settings or the command menu).
pub async fn sync_now(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if connection_id(&st.store).is_none() {
        return error(StatusCode::NOT_FOUND, "Google Sheets is not connected");
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, "integration.google_sheets_refreshed", Some(&user), None, json!({})));
    match sync(&st.store, &st.config.google, &st.config.public_url).await {
        Ok(r) => {
            let mut out = summary(&st);
            out["sync"] = r.json();
            AxumJson(out).into_response()
        }
        Err(e) => error(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

pub async fn disconnect(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Some(id) = connection_id(&st.store) {
        let _ = crate::connections::delete(&st.store, &id);
        let origin = crate::audit::Origin::from_headers(&headers);
        let now = st.store.now_ms();
        let _ = st.store.with_conn(|c| -> rusqlite::Result<()> {
            let mut s = settings(c);
            s.sheets.clear();
            s.last_sync_ms = 0;
            s.last_seq = 0;
            s.last_error = None;
            save_settings(c, &s)?;
            crate::audit::log(c, &origin, now, "integration.google_sheets_disconnected", Some(&user), None, json!({}))
        });
    }
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_and_id_tokens() {
        assert_eq!(ISSUE_COLUMNS.len(), 30);
        assert_eq!(PROJECT_COLUMNS.len(), 28);
        assert_eq!(INITIATIVE_COLUMNS.len(), 20);
        for c in crate::exports::ISSUE_HEADER {
            assert!(ISSUE_COLUMNS.contains(c), "{c} is in the sheet");
        }
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"email":"ada@example.com"}"#);
        assert_eq!(id_token_email(&format!("h.{payload}.sig")).as_deref(), Some("ada@example.com"));
        assert_eq!(id_token_email("nope"), None);
    }
}
