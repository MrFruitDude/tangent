//! Exports (IMP-01, IMP-04, IMP-21): the workspace issue CSV and the admin tables as CSV.
//!
//! Workspace exports belong to owners (MEM-07); admins and members get 403.
//!
//! - **Workspace issue export** (`POST /api/exports/issues {includePrivate}`, owners): every
//!   issue of every public team, and with `includePrivate` also the private teams the admin
//!   belongs to (private teams stay invisible to admins outside them, `access.rs`). Trashed
//!   issues are left out; archived ones are in, with their archive date. The file is kept on
//!   the server and a link to it is emailed to the admin; the link works for [`LINK_TTL_MS`]
//!   (12 hours), after which the file is dropped and the link answers 410. Without email on the
//!   server the link is returned in the answer instead, as invite links are. The request and
//!   each download are written to the audit log (`workspace.export`,
//!   `workspace.export_downloaded`). The link's token is stored only as a SHA-256 hash.
//! - **Admin tables** (`GET /api/admin/export/{members,teams,team-members,api-keys}.csv`,
//!   owners): the member roster (people and pending invites), teams, team rosters (optionally
//!   one team: `?team=KEY`) and API keys (never the secret). AI usage history is
//!   `/api/ai/usage/export.csv` (`ai/mod.rs`). Each download is audited as `workspace.export`.
//!
//! Cells are quoted when needed, and a cell starting with `=`, `+`, `-` or `@` gets a leading
//! `'` so spreadsheets don't run it as a formula.

use crate::audit::{self, Origin};
use crate::auth::{AuthConfig, Email, error, internal, json_body, reply};
use crate::store::{Store, hash_token};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// How long an emailed export link works: 12 hours.
pub const LINK_TTL_MS: i64 = 12 * 60 * 60 * 1000;

pub const TABLES: &str = r#"
-- Server-side, never synced. `body` is dropped once the link expires.
CREATE TABLE IF NOT EXISTS exports (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  requester_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  include_private INTEGER NOT NULL DEFAULT 0,
  rows INTEGER NOT NULL DEFAULT 0,
  teams INTEGER NOT NULL DEFAULT 0,
  token_hash TEXT NOT NULL UNIQUE,
  file_name TEXT NOT NULL,
  body TEXT,
  emailed_to TEXT,
  downloads INTEGER NOT NULL DEFAULT 0,
  created_ms INTEGER NOT NULL,
  expires_ms INTEGER NOT NULL
);
"#;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(TABLES)
}

// ---- CSV ---------------------------------------------------------------------------------

/// One CSV cell: quoted when it holds a comma, quote or line break; formulas defused.
pub fn cell(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@']) { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

/// One CSV line, ending in CRLF (RFC 4180).
pub fn line<S: AsRef<str>>(cells: &[S]) -> String {
    let mut out = cells.iter().map(|c| cell(c.as_ref())).collect::<Vec<_>>().join(",");
    out.push_str("\r\n");
    out
}

pub fn priority_name(p: i64) -> &'static str {
    match p {
        1 => "Urgent",
        2 => "High",
        3 => "Medium",
        4 => "Low",
        _ => "No priority",
    }
}

/// The issue columns, the same in the workspace export and the app's view export
/// (`TangentKit/Export.swift`).
pub const ISSUE_HEADER: &[&str] = &[
    "ID", "Team", "Title", "Description", "Status", "Estimate", "Priority", "Project ID", "Project", "Creator", "Assignee", "Labels",
    "Cycle Number", "Cycle Name", "Cycle Start", "Cycle End", "Created", "Updated", "Started", "Triaged", "Completed", "Canceled",
    "Archived", "Due Date", "Parent issue", "Initiatives", "Project Milestone ID", "Project Milestone", "SLA Status",
];

/// Where an issue stands against its SLA at `now_ms`, as the app shows it
/// (`Workspace.slaStatus`): open issues by risk point, closed ones by whether they finished
/// (`done`) before the breach. Empty without an SLA.
pub fn sla_status(now_ms: i64, breaches: Option<&str>, high: Option<&str>, medium: Option<&str>, done: Option<&str>) -> &'static str {
    let at = |s: Option<&str>| s.and_then(crate::time::parse_ts);
    let Some(b) = at(breaches) else { return "" };
    if let Some(d) = done {
        return if at(Some(d)).is_some_and(|d| d <= b) { "Achieved" } else { "Failed" };
    }
    if now_ms >= b {
        "Breached"
    } else if at(high).is_some_and(|h| now_ms >= h) {
        "High risk"
    } else if at(medium).is_some_and(|m| now_ms >= m) {
        "Medium risk"
    } else {
        "Low risk"
    }
}

/// The issues of `team_ids` as CSV, ordered by team key and number. Returns (csv, rows).
/// `audience`: the teams whose issues the export's readers may see; a parent in any other team
/// is left blank in "Parent issue".
pub fn issues_csv(conn: &Connection, team_ids: &HashSet<String>, audience: &HashSet<String>, now_ms: i64) -> rusqlite::Result<(String, usize)> {
    let rows = issue_rows(conn, team_ids, audience, now_ms)?;
    let mut out = line(ISSUE_HEADER);
    for cells in &rows {
        out.push_str(&line(cells));
    }
    Ok((out, rows.len()))
}

/// The issues of `team_ids`, one row of [`ISSUE_HEADER`] cells each, ordered by team key and
/// number (shared by the CSV export and the Google Sheets sync, `google_sheets.rs`). "Parent
/// issue" names a parent only when its team is in `audience` (the sheet: public teams; the CSV
/// export: the exporter's teams).
pub fn issue_rows(conn: &Connection, team_ids: &HashSet<String>, audience: &HashSet<String>, now_ms: i64) -> rusqlite::Result<Vec<Vec<String>>> {
    let labels: HashMap<String, String> =
        conn.prepare("SELECT id, name FROM labels")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut initiatives: HashMap<String, Vec<String>> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT ip.project_id, i.name FROM initiative_projects ip JOIN initiatives i ON i.id = ip.initiative_id ORDER BY i.name COLLATE NOCASE")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (p, name) = row?;
            initiatives.entry(p).or_default().push(name);
        }
    }
    let mut stmt = conn.prepare(
        "SELECT i.team_id, t.key, t.name, i.number, i.title, i.description, s.name, i.estimate, i.priority, i.project_id, p.name, c.name, a.name, \
                i.label_ids, cy.number, cy.name, cy.starts_at, cy.ends_at, i.created_at, i.updated_at, i.started_at, i.completed_at, i.canceled_at, \
                i.archived_at, i.due_date, pt.key, pi.number, i.milestone_id, m.name, i.sla_breaches_at, i.sla_high_risk_at, i.sla_medium_risk_at, s.type, pi.team_id \
         FROM issues i JOIN teams t ON t.id = i.team_id \
         LEFT JOIN workflow_states s ON s.id = i.state_id \
         LEFT JOIN users a ON a.id = i.assignee_id \
         LEFT JOIN users c ON c.id = i.creator_id \
         LEFT JOIN projects p ON p.id = i.project_id \
         LEFT JOIN milestones m ON m.id = i.milestone_id \
         LEFT JOIN cycles cy ON cy.id = i.cycle_id \
         LEFT JOIN issues pi ON pi.id = i.parent_id \
         LEFT JOIN teams pt ON pt.id = pi.team_id \
         WHERE i.trashed_at IS NULL \
         ORDER BY t.key, i.number",
    )?;
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let team_id: String = r.get(0)?;
        if !team_ids.contains(&team_id) {
            continue;
        }
        let key: String = r.get(1)?;
        let s = |i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
        let label_ids: Vec<String> = serde_json::from_str(&s(13)?).unwrap_or_default();
        let mut label_names: Vec<&str> = label_ids.iter().filter_map(|l| labels.get(l).map(String::as_str)).collect();
        label_names.sort_unstable_by_key(|l| l.to_lowercase());
        let parent_team: Option<String> = r.get(33)?;
        let parent = match (r.get::<_, Option<String>>(25)?, r.get::<_, Option<i64>>(26)?) {
            (Some(k), Some(num)) if parent_team.as_ref().is_some_and(|t| audience.contains(t)) => format!("{k}-{num}"),
            _ => String::new(),
        };
        let project_id = s(9)?;
        let closed = matches!(r.get::<_, Option<String>>(32)?.as_deref(), Some("completed" | "canceled"));
        let done = closed.then(|| r.get::<_, Option<String>>(21).ok().flatten().or(r.get::<_, Option<String>>(22).ok().flatten()).or(r.get::<_, Option<String>>(19).ok().flatten())).flatten();
        let sla = sla_status(now_ms, r.get::<_, Option<String>>(29)?.as_deref(), r.get::<_, Option<String>>(30)?.as_deref(), r.get::<_, Option<String>>(31)?.as_deref(), done.as_deref());
        let cells = [
            format!("{key}-{}", r.get::<_, i64>(3)?),
            s(2)?,
            s(4)?,
            s(5)?,
            s(6)?,
            r.get::<_, Option<i64>>(7)?.map(|e| e.to_string()).unwrap_or_default(),
            priority_name(r.get::<_, Option<i64>>(8)?.unwrap_or(0)).to_string(),
            project_id.clone(),
            s(10)?,
            s(11)?,
            s(12)?,
            label_names.join(", "),
            r.get::<_, Option<i64>>(14)?.map(|c| c.to_string()).unwrap_or_default(),
            s(15)?,
            s(16)?,
            s(17)?,
            s(18)?,
            s(19)?,
            s(20)?,
            String::new(), // Triaged: Tangent does not record when an issue left triage yet.
            s(21)?,
            s(22)?,
            s(23)?,
            s(24)?,
            parent,
            initiatives.get(&project_id).map(|v| v.join(", ")).unwrap_or_default(),
            s(27)?,
            s(28)?,
            sla.to_string(),
        ];
        out.push(cells.to_vec());
    }
    Ok(out)
}

/// The workspace roster: people (active, suspended, departed) and pending invites. Teams the
/// exporting admin can't see (`visible`: private teams they are not in) are left out of the
/// Teams column, as `teams_csv` leaves them out.
pub fn members_csv(conn: &Connection, visible: &HashSet<String>, now_ms: i64) -> rusqlite::Result<(String, usize)> {
    let teams: HashMap<String, Vec<String>> = {
        let mut m: HashMap<String, Vec<String>> = HashMap::new();
        let mut stmt = conn.prepare("SELECT tm.user_id, t.key, t.id FROM team_members tm JOIN teams t ON t.id = tm.team_id WHERE t.deleted_at IS NULL ORDER BY t.key")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))? {
            let (u, k, t) = row?;
            if visible.contains(&t) {
                m.entry(u).or_default().push(k);
            }
        }
        m
    };
    let mut out = line(&["Name", "Email", "Role", "Status", "Teams", "Joined"]);
    let mut n = 0;
    let mut stmt = conn.prepare(
        "SELECT id, name, email, role, active, departed_at, created_at FROM users WHERE kind = 'person' ORDER BY name COLLATE NOCASE",
    )?;
    let people = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, bool>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, String>(6)?,
        ))
    })?;
    for p in people {
        let (id, name, email, role, active, departed, created) = p?;
        let status = if departed.is_some() { "Departed" } else if active { "Active" } else { "Suspended" };
        let role = role.unwrap_or_else(|| "member".into());
        let cells = [name, email.unwrap_or_default(), capitalize(&role), status.into(), teams.get(&id).map(|t| t.join(", ")).unwrap_or_default(), created];
        out.push_str(&line(&cells));
        n += 1;
    }
    let mut stmt = conn.prepare(
        "SELECT email, role, team_ids, created_at FROM invites WHERE accepted_at IS NULL AND revoked_at IS NULL AND expires_ms > ?1 ORDER BY email",
    )?;
    let keys: HashMap<String, String> =
        conn.prepare("SELECT id, key FROM teams")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let invites = stmt.query_map([now_ms], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?;
    for i in invites {
        let (email, role, team_ids, created) = i?;
        let ids: Vec<String> = serde_json::from_str(&team_ids).unwrap_or_default();
        let team_keys: Vec<&str> = ids.iter().filter(|t| visible.contains(*t)).filter_map(|t| keys.get(t).map(String::as_str)).collect();
        out.push_str(&line(&[String::new(), email, capitalize(&role), "Invited".into(), team_keys.join(", "), created]));
        n += 1;
    }
    Ok((out, n))
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Every live team the caller can see, with its member and issue counts.
pub fn teams_csv(conn: &Connection, visible: &HashSet<String>) -> rusqlite::Result<(String, usize)> {
    let mut out = line(&["Key", "Name", "Private", "Members", "Issues", "Created"]);
    let mut n = 0;
    let mut stmt = conn.prepare(
        "SELECT t.id, t.key, t.name, t.private, \
                (SELECT COUNT(*) FROM team_members m JOIN users u ON u.id = m.user_id WHERE m.team_id = t.id AND u.active = 1), \
                (SELECT COUNT(*) FROM issues i WHERE i.team_id = t.id AND i.trashed_at IS NULL), t.created_at \
         FROM teams t WHERE t.deleted_at IS NULL ORDER BY t.key",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, bool>(3)?, r.get::<_, i64>(4)?, r.get::<_, i64>(5)?, r.get::<_, String>(6)?))
    })?;
    for row in rows {
        let (id, key, name, private, members, issues, created) = row?;
        if !visible.contains(&id) {
            continue;
        }
        out.push_str(&line(&[key, name, if private { "Yes" } else { "No" }.into(), members.to_string(), issues.to_string(), created]));
        n += 1;
    }
    Ok((out, n))
}

/// Team rosters: one line per person per team (only `team` when given).
pub fn team_members_csv(conn: &Connection, visible: &HashSet<String>, team: Option<&str>) -> rusqlite::Result<(String, usize)> {
    let mut out = line(&["Team", "Name", "Email", "Workspace role", "Team role", "Status", "Added"]);
    let mut n = 0;
    let mut stmt = conn.prepare(
        "SELECT t.id, t.key, u.name, u.email, u.role, m.role, u.active, u.departed_at, m.created_at \
         FROM team_members m JOIN teams t ON t.id = m.team_id JOIN users u ON u.id = m.user_id \
         WHERE t.deleted_at IS NULL AND u.kind = 'person' ORDER BY t.key, u.name COLLATE NOCASE",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, bool>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, String>(8)?,
        ))
    })?;
    for row in rows {
        let (id, key, name, email, role, team_role, active, departed, added) = row?;
        if !visible.contains(&id) || team.is_some_and(|t| t != id && !t.eq_ignore_ascii_case(&key)) {
            continue;
        }
        let status = if departed.is_some() { "Departed" } else if active { "Active" } else { "Suspended" };
        let cells = [key, name, email.unwrap_or_default(), capitalize(&role.unwrap_or_else(|| "member".into())), capitalize(&team_role.unwrap_or_else(|| "member".into())), status.into(), added];
        out.push_str(&line(&cells));
        n += 1;
    }
    Ok((out, n))
}

/// Every API key: its label, owner, limits and creation date (never the secret). A key's private
/// teams the exporting admin is not in (outside `visible`) are counted, not named.
pub fn api_keys_csv(conn: &Connection, visible: &HashSet<String>) -> rusqlite::Result<(String, usize)> {
    let keys: HashMap<String, String> =
        conn.prepare("SELECT id, key FROM teams")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    // Private teams the admin is not in; other teams (deleted ones too) are named as before.
    let hidden_teams: HashSet<String> =
        conn.prepare("SELECT id FROM teams WHERE private = 1")?.query_map([], |r| r.get::<_, String>(0))?.filter_map(Result::ok).filter(|t| !visible.contains(t)).collect();
    let mut out = line(&["Label", "Owner", "Owner email", "Permissions", "Teams", "Created"]);
    let mut n = 0;
    let mut stmt = conn.prepare(
        "SELECT k.label, u.name, u.email, k.scopes, k.team_ids, k.created_at FROM api_keys k JOIN users u ON u.id = k.user_id ORDER BY k.created_at DESC, k.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, String>(5)?))
    })?;
    for row in rows {
        let (label, owner, email, scopes, teams, created) = row?;
        let list = |raw: Option<String>| -> Option<Vec<String>> { raw.and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()) };
        let scopes = list(scopes).map(|s| s.join(" ")).unwrap_or_else(|| "Full access".into());
        let teams = list(teams)
            .map(|t| {
                let mut named: Vec<String> = t.iter().filter(|id| !hidden_teams.contains(*id)).map(|id| keys.get(id).cloned().unwrap_or_else(|| id.clone())).collect();
                let hidden = t.iter().filter(|id| hidden_teams.contains(*id)).count();
                if hidden > 0 {
                    named.push(if hidden == 1 { "1 other team".to_string() } else { format!("{hidden} other teams") });
                }
                named.join(", ")
            })
            .unwrap_or_else(|| "All teams".into());
        out.push_str(&line(&[label, owner, email.unwrap_or_default(), scopes, teams, created]));
        n += 1;
    }
    Ok((out, n))
}

// ---- routes ------------------------------------------------------------------------------

#[derive(Clone)]
struct ExportState {
    store: Arc<Store>,
    config: Arc<AuthConfig>,
}

pub fn router(store: Arc<Store>, config: Arc<AuthConfig>) -> Router {
    Router::new()
        .route("/api/exports", get(list))
        .route("/api/exports/issues", post(create_issue_export))
        .route("/exports/{token}", get(download))
        .route("/api/admin/export/{table}", get(admin_table))
        .with_state(ExportState { store, config })
}

/// Drop the files of expired exports (the rows stay, for the list).
fn purge(conn: &Connection, now_ms: i64) -> rusqlite::Result<()> {
    conn.execute("UPDATE exports SET body = NULL WHERE body IS NOT NULL AND expires_ms <= ?1", [now_ms])?;
    Ok(())
}

/// 122 random bits as 32 hex characters (short enough to keep the emailed link on one line).
fn new_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// `POST /api/exports/issues {includePrivate?}` (owners): build the CSV, email a 12-hour link.
async fn create_issue_export(State(st): State<ExportState>, headers: HeaderMap, body: Bytes) -> Response {
    let admin = match crate::members::owner(&st.store, &headers, "export workspace data") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let opts = if body.is_empty() { Default::default() } else {
        match json_body(&body, "send {\"includePrivate\": true|false}") {
            Ok(o) => o,
            Err(r) => return r,
        }
    };
    let include_private = opts.get("includePrivate").or_else(|| opts.get("include_private")).and_then(Json::as_bool).unwrap_or(false);
    let origin = Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let token = new_token();
    let id = uuid::Uuid::new_v4().to_string();
    let expires = now + LINK_TTL_MS;
    let built = st.store.with_conn(|c| -> rusqlite::Result<_> {
        purge(c, now)?;
        let visible = crate::access::visible_team_ids(c, &admin)?;
        let mut teams = visible.clone();
        if !include_private {
            teams.retain(|t| !crate::access::team_is_private(c, t).unwrap_or(true));
        }
        let (csv, rows) = issues_csv(c, &teams, &visible, now)?;
        let email: Option<String> = c.query_row("SELECT email FROM users WHERE id = ?1", [&admin], |r| r.get(0)).optional()?.flatten();
        Ok((csv, rows, teams.len(), email))
    });
    let (csv, rows, team_count, email) = match built {
        Ok(b) => b,
        Err(e) => return internal(e),
    };
    let day = crate::time::format_ts(now)[..10].to_string();
    let file_name = format!("tangent-issues-{day}.csv");
    let mail = st.config.mailer.is_configured() && email.is_some();
    let emailed_to = if mail { email.clone() } else { None };
    let saved = st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute(
            "INSERT INTO exports (id, kind, requester_id, include_private, rows, teams, token_hash, file_name, body, emailed_to, created_ms, expires_ms) \
             VALUES (?1, 'issues', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![id, admin, include_private, rows as i64, team_count as i64, hash_token(&token), file_name, csv, emailed_to, now, expires],
        )?;
        audit::log(
            c,
            &origin,
            now,
            "workspace.export",
            Some(&admin),
            Some(("export", &id)),
            json!({ "kind": "issues", "include_private": include_private, "rows": rows, "teams": team_count, "emailed_to": emailed_to, "expires_at": crate::time::format_ts(expires) }),
        )
    });
    if let Err(e) = saved {
        return internal(e);
    }
    let link = format!("{}/exports/{token}", st.config.trusted_base());
    let expires_at = crate::time::format_ts(expires);
    if mail {
        let to = email.clone().unwrap_or_default();
        // Lines stay under 76 characters so the email goes out as plain 7-bit text and the
        // link stays on one line.
        let scope = if include_private { "\nincluding the private teams you belong to" } else { "" };
        let message = Email {
            to: to.clone(),
            subject: format!("Your {} issue export is ready", st.config.server_name),
            body: format!(
                "Your issue export from {server} is ready:\n\
                 {rows} issue{s} from {team_count} team{ts}{scope}.\n\n\
                 Download the CSV with this link. It works for 12 hours,\n\
                 until {expires_at} UTC:\n{link}\n\n\
                 If you did not ask for this export, tell a workspace owner.\n\
                 Every export is listed in the audit log.\n",
                server = st.config.server_name,
                s = if rows == 1 { "" } else { "s" },
                ts = if team_count == 1 { "" } else { "s" },
            ),
        };
        if let Err(e) = st.config.mailer.send(&message).await {
            return error(StatusCode::BAD_GATEWAY, format!("the export is ready but the email could not be sent: {e}"));
        }
        return reply(StatusCode::ACCEPTED, json!({ "id": id, "rows": rows, "teams": team_count, "includePrivate": include_private, "emailedTo": to, "expiresAt": expires_at }));
    }
    // No email on this server (or no address on the admin): hand the link back, as invites do.
    let why = if st.config.mailer.is_configured() { "no_address" } else { "not_configured" };
    reply(StatusCode::ACCEPTED, json!({ "id": id, "rows": rows, "teams": team_count, "includePrivate": include_private, "emailedTo": Json::Null, "link": link, "expiresAt": expires_at, "notEmailed": why }))
}

/// `GET /exports/{token}`: the CSV while the link lasts; 410 after.
async fn download(State(st): State<ExportState>, headers: HeaderMap, Path(token): Path<String>) -> Response {
    let now = st.store.now_ms();
    let origin = Origin::from_headers(&headers);
    let found = st.store.with_conn(|c| -> rusqlite::Result<_> {
        purge(c, now)?;
        let row: Option<(String, Option<String>, String, Option<String>, i64)> = c
            .query_row("SELECT id, requester_id, file_name, body, expires_ms FROM exports WHERE token_hash = ?1", [hash_token(&token)], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .optional()?;
        if let Some((id, requester, _, Some(_), expires)) = &row
            && *expires > now
        {
            c.execute("UPDATE exports SET downloads = downloads + 1 WHERE id = ?1", [id])?;
            audit::log(c, &origin, now, "workspace.export_downloaded", requester.as_deref(), Some(("export", id)), json!({ "kind": "issues" }))?;
        }
        Ok(row)
    });
    match found {
        Err(e) => internal(e),
        Ok(None) => error(StatusCode::NOT_FOUND, "no such export"),
        Ok(Some((_, _, name, Some(body), expires))) if expires > now => {
            ([(header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))], body).into_response()
        }
        Ok(Some(_)) => error(StatusCode::GONE, "this export link has expired; ask for a new export in Settings › Import / Export"),
    }
}

/// `GET /api/exports` (owners): recent exports, newest first.
async fn list(State(st): State<ExportState>, headers: HeaderMap) -> Response {
    if let Err(r) = crate::members::owner(&st.store, &headers, "export workspace data") {
        return r;
    }
    let now = st.store.now_ms();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
        purge(c, now)?;
        let mut stmt = c.prepare(
            "SELECT e.id, e.kind, e.include_private, e.rows, e.teams, e.emailed_to, e.downloads, e.created_ms, e.expires_ms, u.name \
             FROM exports e LEFT JOIN users u ON u.id = e.requester_id ORDER BY e.created_ms DESC LIMIT 50",
        )?;
        stmt.query_map([], |r| {
            let expires: i64 = r.get(8)?;
            Ok(json!({
                "id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?, "includePrivate": r.get::<_, bool>(2)?,
                "rows": r.get::<_, i64>(3)?, "teams": r.get::<_, i64>(4)?, "emailedTo": r.get::<_, Option<String>>(5)?,
                "downloads": r.get::<_, i64>(6)?, "createdAt": crate::time::format_ts(r.get(7)?),
                "expiresAt": crate::time::format_ts(expires), "expired": expires <= now, "requester": r.get::<_, Option<String>>(9)?,
            }))
        })?
        .collect()
    });
    match out {
        Ok(list) => reply(StatusCode::OK, json!({ "exports": list, "linkHours": LINK_TTL_MS / 3_600_000 })),
        Err(e) => internal(e),
    }
}

/// `GET /api/admin/export/{members|teams|team-members|api-keys}.csv` (owners).
async fn admin_table(State(st): State<ExportState>, headers: HeaderMap, Path(table): Path<String>, Query(q): Query<HashMap<String, String>>) -> Response {
    let admin = match crate::members::owner(&st.store, &headers, "export workspace data") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let kind = table.strip_suffix(".csv").unwrap_or(&table).to_string();
    let now = st.store.now_ms();
    let origin = Origin::from_headers(&headers);
    let team = q.get("team").map(String::as_str).filter(|t| !t.is_empty());
    let built = st.store.with_conn(|c| -> rusqlite::Result<Option<(String, usize)>> {
        let visible = crate::access::visible_team_ids(c, &admin)?;
        let out = match kind.as_str() {
            "members" => members_csv(c, &visible, now)?,
            "teams" => teams_csv(c, &visible)?,
            "team-members" => team_members_csv(c, &visible, team)?,
            "api-keys" => api_keys_csv(c, &visible)?,
            _ => return Ok(None),
        };
        audit::log(c, &origin, now, "workspace.export", Some(&admin), None, json!({ "kind": kind, "rows": out.1, "team": team }))?;
        Ok(Some(out))
    });
    match built {
        Err(e) => internal(e),
        Ok(None) => error(StatusCode::NOT_FOUND, "export members, teams, team-members or api-keys (.csv)"),
        Ok(Some((csv, _))) => {
            let day = crate::time::format_ts(now)[..10].to_string();
            let name = format!("tangent-{kind}-{day}.csv");
            ([(header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))], csv).into_response()
        }
    }
}
