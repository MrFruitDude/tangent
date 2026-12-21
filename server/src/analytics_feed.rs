//! Spreadsheet analytics feed (INS-18): the self-hosted equivalent of a live spreadsheet copy
//! of the workspace's issues and projects, for custom reports and charts.
//!
//! ```text
//! GET  /api/admin/analytics-feed          owners: on/off, the addresses, rows, last refresh
//! POST /api/admin/analytics-feed          owners: {enabled?, include_projects?}
//! POST /api/admin/analytics-feed/refresh  owners: refresh now ("Update now")
//! POST /api/admin/analytics-feed/rotate   owners: a new secret address; the old one stops
//! GET  /api/analytics-feed/{token}/issues.csv     the copy itself, no sign-in (the token is
//! GET  /api/analytics-feed/{token}/projects.csv   the key), for a spreadsheet's import-from-URL
//! GET  /api/analytics-feed/{token}/workbook.xlsx  both, as sheets "Issues" and "Projects"
//! ```
//!
//! - **What is in it.** Every issue of every public team (the workspace issue export's columns,
//!   exports.rs), and with projects on, every project that belongs to at least one public team.
//!   Data that lives only in private teams is never in it. Trashed issues and deleted projects
//!   are left out; archived ones are in, with their archive date.
//! - **Hourly.** The copy is stored on the server. The tick rebuilds it once an hour has passed
//!   since the last build and something in the workspace changed (a new op since); otherwise it
//!   waits. Turning it on and "Update now" rebuild it at once. Times are UTC.
//! - **Off revokes.** Turning the feed off forgets its secret address; turning it on again
//!   makes a new one, so an address shared before stays dead.
//! - **Audit.** `analytics_feed.enabled`, `.disabled`, `.refreshed` (Update now) and `.rotated`.

use crate::audit::{self, Origin};
use crate::auth::{AuthConfig, error, internal, json_body, reply};
use crate::exports::line;
use crate::store::{Ctx, Store};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub const HOUR_MS: i64 = 60 * 60 * 1000;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "-- Server-side, never synced: the one feed of this workspace and its stored copy.
         CREATE TABLE IF NOT EXISTS analytics_feed (
           id INTEGER PRIMARY KEY CHECK (id = 1),
           enabled INTEGER NOT NULL DEFAULT 0,
           include_projects INTEGER NOT NULL DEFAULT 1,
           token TEXT,
           issues_csv TEXT,
           projects_csv TEXT,
           issue_rows INTEGER NOT NULL DEFAULT 0,
           project_rows INTEGER NOT NULL DEFAULT 0,
           refreshed_ms INTEGER,
           seq INTEGER NOT NULL DEFAULT 0,
           updated_by TEXT
         );",
    )
}

pub const PROJECT_HEADER: &[&str] = &[
    "ID", "Name", "URL", "Description", "Status", "Priority", "Milestones", "Creator", "Lead", "Members", "Start Date", "Target Date", "Created At",
    "Updated At", "Completed At", "Canceled At", "Archived At", "Teams", "Initiatives", "Health", "Latest Update", "Latest Update Date", "Customer Count",
    "Customer Revenue",
];

fn names(conn: &Connection, sql: &str) -> rusqlite::Result<HashMap<String, String>> {
    conn.prepare(sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
}

/// The projects of `teams` (at least one of their teams), as CSV. Returns (csv, rows).
pub fn projects_csv(conn: &Connection, teams: &HashSet<String>, base: &str) -> rusqlite::Result<(String, usize)> {
    let users = names(conn, "SELECT id, name FROM users")?;
    let team_names = names(conn, "SELECT id, name FROM teams")?;
    let mut milestones: HashMap<String, Vec<String>> = HashMap::new();
    for row in conn.prepare("SELECT project_id, name FROM milestones ORDER BY sort_order")?.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (p, n) = row?;
        milestones.entry(p).or_default().push(n);
    }
    let mut initiatives: HashMap<String, Vec<String>> = HashMap::new();
    for row in conn
        .prepare("SELECT ip.project_id, i.name FROM initiative_projects ip JOIN initiatives i ON i.id = ip.initiative_id ORDER BY i.name COLLATE NOCASE")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
    {
        let (p, n) = row?;
        initiatives.entry(p).or_default().push(n);
    }
    let mut customers: HashMap<String, (i64, i64)> = HashMap::new();
    for row in conn
        .prepare("SELECT r.project_id, COUNT(DISTINCT r.customer_id), COALESCE(SUM(DISTINCT c.revenue), 0) FROM customer_requests r JOIN customers c ON c.id = r.customer_id WHERE r.project_id IS NOT NULL GROUP BY r.project_id")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))?
    {
        let (p, n, rev) = row?;
        customers.insert(p, (n, rev));
    }
    let mut stmt = conn.prepare(
        "SELECT p.id, p.name, p.description, COALESCE(ps.name, p.status), p.priority, p.creator_id, p.lead_id, p.member_ids, p.start_date, p.target_date, \
                p.created_at, p.updated_at, p.completed_at, p.canceled_at, p.archived_at, p.team_ids, p.health, p.identifier, \
                (SELECT u.body FROM project_updates u WHERE u.project_id = p.id ORDER BY u.created_at DESC LIMIT 1), \
                (SELECT u.created_at FROM project_updates u WHERE u.project_id = p.id ORDER BY u.created_at DESC LIMIT 1) \
         FROM projects p LEFT JOIN project_statuses ps ON ps.id = p.status_id \
         WHERE p.deleted_at IS NULL ORDER BY p.created_at, p.id",
    )?;
    let mut out = line(PROJECT_HEADER);
    let mut n = 0;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let s = |i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
        let team_ids: Vec<String> = serde_json::from_str(&s(15)?).unwrap_or_default();
        if !team_ids.iter().any(|t| teams.contains(t)) {
            continue;
        }
        let id = s(0)?;
        let member_ids: Vec<String> = serde_json::from_str(&s(7)?).unwrap_or_default();
        let user = |id: String| users.get(&id).cloned().unwrap_or_default();
        let (count, revenue) = customers.get(&id).copied().unwrap_or((0, 0));
        let slug = if s(17)?.is_empty() { id.clone() } else { s(17)? };
        let cells = [
            id.clone(),
            s(1)?,
            format!("{base}/project/{slug}"),
            s(2)?,
            s(3)?,
            crate::exports::priority_name(r.get::<_, Option<i64>>(4)?.unwrap_or(0)).to_string(),
            milestones.get(&id).map(|v| v.join(", ")).unwrap_or_default(),
            user(s(5)?),
            user(s(6)?),
            member_ids.into_iter().map(user).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", "),
            s(8)?,
            s(9)?,
            s(10)?,
            s(11)?,
            s(12)?,
            s(13)?,
            s(14)?,
            team_ids.iter().filter(|t| teams.contains(*t)).filter_map(|t| team_names.get(t).cloned()).collect::<Vec<_>>().join(", "),
            initiatives.get(&id).map(|v| v.join(", ")).unwrap_or_default(),
            s(16)?.replace('_', " "),
            s(18)?,
            s(19)?,
            count.to_string(),
            revenue.to_string(),
        ];
        out.push_str(&line(&cells));
        n += 1;
    }
    Ok((out, n))
}

/// Rebuild the stored copy from the public teams now.
pub fn refresh(conn: &Connection, now_ms: i64, base: &str) -> rusqlite::Result<()> {
    let include_projects: bool = conn.query_row("SELECT include_projects FROM analytics_feed WHERE id = 1", [], |r| r.get(0)).optional()?.unwrap_or(true);
    let teams = crate::access::visible_team_ids(conn, "")?;
    let (issues, issue_rows) = crate::exports::issues_csv(conn, &teams, &teams, now_ms)?;
    let (projects, project_rows) = if include_projects { projects_csv(conn, &teams, base)? } else { (line(PROJECT_HEADER), 0) };
    let seq: i64 = conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0))?;
    conn.execute(
        "UPDATE analytics_feed SET issues_csv = ?1, projects_csv = ?2, issue_rows = ?3, project_rows = ?4, refreshed_ms = ?5, seq = ?6 WHERE id = 1",
        params![issues, projects, issue_rows as i64, project_rows as i64, now_ms, seq],
    )?;
    Ok(())
}

/// The base the feed's project links use, kept from the last admin request (the tick has none).
fn stored_base(conn: &Connection) -> String {
    audit::setting(conn, "analytics_feed_base").ok().flatten().unwrap_or_default()
}

/// The tick (store.rs): rebuild once an hour when something changed.
pub(crate) fn tick(tx: &Connection, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let row: Option<(bool, Option<i64>, i64)> = tx.query_row("SELECT enabled, refreshed_ms, seq FROM analytics_feed WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let Some((true, refreshed, seq)) = row else { return Ok(()) };
    if refreshed.is_some_and(|t| ctx.now_ms - t < HOUR_MS) {
        return Ok(());
    }
    let latest: i64 = tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0))?;
    if refreshed.is_some() && latest <= seq {
        return Ok(());
    }
    refresh(tx, ctx.now_ms, &stored_base(tx))
}

// MARK: routes

#[derive(Clone)]
struct FeedState {
    store: Arc<Store>,
    config: Arc<AuthConfig>,
}

pub fn router(store: Arc<Store>, config: Arc<AuthConfig>) -> Router {
    Router::new()
        .route("/api/admin/analytics-feed", get(status).post(configure))
        .route("/api/admin/analytics-feed/refresh", axum::routing::post(refresh_now))
        .route("/api/admin/analytics-feed/rotate", axum::routing::post(rotate))
        .route("/api/analytics-feed/{token}/{file}", get(download))
        .with_state(FeedState { store, config })
}

fn new_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

fn remember_base(conn: &Connection, base: &str) -> rusqlite::Result<()> {
    audit::set_setting(conn, "analytics_feed_base", Some(base))
}

fn status_json(conn: &Connection, base: &str) -> rusqlite::Result<Json> {
    let row: Option<(bool, bool, Option<String>, i64, i64, Option<i64>)> = conn
        .query_row("SELECT enabled, include_projects, token, issue_rows, project_rows, refreshed_ms FROM analytics_feed WHERE id = 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })
        .optional()?;
    let (enabled, include_projects, token, issues, projects, refreshed) = row.unwrap_or((false, true, None, 0, 0, None));
    let urls = match (&token, enabled) {
        (Some(t), true) => json!({
            "issues_csv": format!("{base}/api/analytics-feed/{t}/issues.csv"),
            "projects_csv": format!("{base}/api/analytics-feed/{t}/projects.csv"),
            "xlsx": format!("{base}/api/analytics-feed/{t}/workbook.xlsx"),
        }),
        _ => Json::Null,
    };
    Ok(json!({
        "enabled": enabled,
        "include_projects": include_projects,
        "urls": urls,
        "issues": issues,
        "projects": projects,
        "refreshed_at": refreshed.map(crate::time::format_ts),
        "next_refresh_at": refreshed.filter(|_| enabled).map(|t| crate::time::format_ts(t + HOUR_MS)),
    }))
}

async fn status(State(st): State<FeedState>, headers: HeaderMap) -> Response {
    if let Err(r) = crate::members::owner(&st.store, &headers, "run the analytics feed, a live copy of every public issue") {
        return r;
    }
    let base = st.config.trusted_base();
    match st.store.with_conn(|c| status_json(c, &base)) {
        Ok(j) => reply(StatusCode::OK, j),
        Err(e) => internal(e),
    }
}

async fn configure(State(st): State<FeedState>, headers: HeaderMap, body: Bytes) -> Response {
    let admin = match crate::members::owner(&st.store, &headers, "run the analytics feed, a live copy of every public issue") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let opts = match json_body(&body, "send {\"enabled\": true|false, \"include_projects\": true|false}") {
        Ok(o) => o,
        Err(r) => return r,
    };
    let enabled = opts.get("enabled").and_then(Json::as_bool);
    let projects = opts.get("include_projects").and_then(Json::as_bool);
    let origin = Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let base = st.config.trusted_base();
    let done = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        c.execute("INSERT OR IGNORE INTO analytics_feed (id) VALUES (1)", [])?;
        remember_base(c, &base)?;
        let (was, token): (bool, Option<String>) = c.query_row("SELECT enabled, token FROM analytics_feed WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if let Some(p) = projects {
            c.execute("UPDATE analytics_feed SET include_projects = ?1, updated_by = ?2 WHERE id = 1", params![p, admin])?;
        }
        match enabled {
            Some(true) if !was => {
                let token = token.unwrap_or_else(new_token);
                c.execute("UPDATE analytics_feed SET enabled = 1, token = ?1, updated_by = ?2 WHERE id = 1", params![token, admin])?;
                refresh(c, now, &base)?;
                audit::log(c, &origin, now, "analytics_feed.enabled", Some(&admin), None, json!({ "include_projects": projects }))?;
            }
            Some(false) if was => {
                // Turning the feed off revokes its address: turning it on again makes a new one.
                c.execute("UPDATE analytics_feed SET enabled = 0, token = NULL, issues_csv = NULL, projects_csv = NULL, updated_by = ?1 WHERE id = 1", [&admin])?;
                audit::log(c, &origin, now, "analytics_feed.disabled", Some(&admin), None, json!({}))?;
            }
            _ if projects.is_some() && was => refresh(c, now, &base)?,
            _ => {}
        }
        status_json(c, &base)
    });
    match done {
        Ok(j) => reply(StatusCode::OK, j),
        Err(e) => internal(e),
    }
}

async fn refresh_now(State(st): State<FeedState>, headers: HeaderMap) -> Response {
    let admin = match crate::members::owner(&st.store, &headers, "run the analytics feed, a live copy of every public issue") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let origin = Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let base = st.config.trusted_base();
    let done = st.store.with_conn(|c| -> rusqlite::Result<Option<Json>> {
        let on: bool = c.query_row("SELECT enabled FROM analytics_feed WHERE id = 1", [], |r| r.get(0)).optional()?.unwrap_or(false);
        if !on {
            return Ok(None);
        }
        remember_base(c, &base)?;
        refresh(c, now, &base)?;
        audit::log(c, &origin, now, "analytics_feed.refreshed", Some(&admin), None, json!({}))?;
        status_json(c, &base).map(Some)
    });
    match done {
        Ok(Some(j)) => reply(StatusCode::OK, j),
        Ok(None) => error(StatusCode::CONFLICT, "turn the analytics feed on first"),
        Err(e) => internal(e),
    }
}

async fn rotate(State(st): State<FeedState>, headers: HeaderMap) -> Response {
    let admin = match crate::members::owner(&st.store, &headers, "run the analytics feed, a live copy of every public issue") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let origin = Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let base = st.config.trusted_base();
    let done = st.store.with_conn(|c| -> rusqlite::Result<Option<Json>> {
        let n = c.execute("UPDATE analytics_feed SET token = ?1, updated_by = ?2 WHERE id = 1 AND enabled = 1", params![new_token(), admin])?;
        if n == 0 {
            return Ok(None);
        }
        audit::log(c, &origin, now, "analytics_feed.rotated", Some(&admin), None, json!({}))?;
        status_json(c, &base).map(Some)
    });
    match done {
        Ok(Some(j)) => reply(StatusCode::OK, j),
        Ok(None) => error(StatusCode::CONFLICT, "turn the analytics feed on first"),
        Err(e) => internal(e),
    }
}

async fn download(State(st): State<FeedState>, Path((token, file)): Path<(String, String)>) -> Response {
    let found = st.store.with_conn(|c| -> rusqlite::Result<Option<(String, String)>> {
        c.query_row("SELECT COALESCE(issues_csv, ''), COALESCE(projects_csv, '') FROM analytics_feed WHERE id = 1 AND enabled = 1 AND token = ?1", [&token], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
    });
    let (issues, projects) = match found {
        Ok(Some(f)) => f,
        Ok(None) => return error(StatusCode::NOT_FOUND, "no such feed"),
        Err(e) => return internal(e),
    };
    let csv = |body: String, name: &str| {
        ([(header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()), (header::CONTENT_DISPOSITION, format!("inline; filename=\"{name}\""))], body).into_response()
    };
    match file.as_str() {
        "issues.csv" => csv(issues, "tangent-issues.csv"),
        "projects.csv" => csv(projects, "tangent-projects.csv"),
        "workbook.xlsx" => {
            let book = xlsx::workbook(&[("Issues", parse_csv(&issues)), ("Projects", parse_csv(&projects))]);
            (
                [
                    (header::CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_string()),
                    (header::CONTENT_DISPOSITION, "attachment; filename=\"tangent-analytics.xlsx\"".to_string()),
                ],
                book,
            )
                .into_response()
        }
        _ => error(StatusCode::NOT_FOUND, "no such file; ask for issues.csv, projects.csv or workbook.xlsx"),
    }
}

/// RFC 4180 back into rows (the stored copy is CSV; the workbook is built from it).
pub fn parse_csv(s: &str) -> Vec<Vec<String>> {
    let mut rows = vec![];
    let mut row = vec![];
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    field.push('"');
                    chars.next();
                }
                '"' => quoted = false,
                _ => field.push(c),
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            ',' => row.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            _ => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// A minimal Office Open XML workbook: one sheet per table, every cell an inline string,
/// packed in an uncompressed ZIP.
pub mod xlsx {
    fn esc(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                // XML 1.0 has no place for other control characters.
                '\t' | '\n' | '\r' => out.push(c),
                c if (c as u32) < 0x20 => {}
                c => out.push(c),
            }
        }
        out
    }

    fn column(mut i: usize) -> String {
        let mut s = String::new();
        loop {
            s.insert(0, (b'A' + (i % 26) as u8) as char);
            if i < 26 {
                break;
            }
            i = i / 26 - 1;
        }
        s
    }

    fn sheet(rows: &[Vec<String>]) -> String {
        let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData>");
        for (r, row) in rows.iter().enumerate() {
            x.push_str(&format!("<row r=\"{}\">", r + 1));
            for (c, v) in row.iter().enumerate() {
                if v.is_empty() {
                    continue;
                }
                x.push_str(&format!("<c r=\"{}{}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>", column(c), r + 1, esc(v)));
            }
            x.push_str("</row>");
        }
        x.push_str("</sheetData></worksheet>");
        x
    }

    pub fn workbook(sheets: &[(&str, Vec<Vec<String>>)]) -> Vec<u8> {
        let mut files: Vec<(String, String)> = vec![];
        let overrides: String = (1..=sheets.len())
            .map(|i| format!("<Override PartName=\"/xl/worksheets/sheet{i}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"))
            .collect();
        files.push((
            "[Content_Types].xml".into(),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
                 <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
                 <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
                 <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>{overrides}</Types>"
            ),
        ));
        files.push((
            "_rels/.rels".into(),
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
             <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"
                .into(),
        ));
        let sheet_list: String = sheets.iter().enumerate().map(|(i, (name, _))| format!("<sheet name=\"{}\" sheetId=\"{}\" r:id=\"rId{}\"/>", esc(name), i + 1, i + 1)).collect();
        files.push((
            "xl/workbook.xml".into(),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
                 xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets>{sheet_list}</sheets></workbook>"
            ),
        ));
        let rels: String = (1..=sheets.len())
            .map(|i| format!("<Relationship Id=\"rId{i}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{i}.xml\"/>"))
            .collect();
        files.push((
            "xl/_rels/workbook.xml.rels".into(),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{rels}</Relationships>"),
        ));
        for (i, (_, rows)) in sheets.iter().enumerate() {
            files.push((format!("xl/worksheets/sheet{}.xml", i + 1), sheet(rows)));
        }
        zip(&files)
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut table = [0u32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *slot = c;
        }
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
        }
        crc ^ 0xFFFF_FFFF
    }

    /// Stored (uncompressed) ZIP entries.
    fn zip(files: &[(String, String)]) -> Vec<u8> {
        let mut out = vec![];
        let mut central = vec![];
        for (name, body) in files {
            let data = body.as_bytes();
            let crc = crc32(data);
            let offset = out.len() as u32;
            let header = |sig: u32, central_dir: bool| {
                let mut h = vec![];
                h.extend_from_slice(&sig.to_le_bytes());
                if central_dir {
                    h.extend_from_slice(&20u16.to_le_bytes()); // made by
                }
                h.extend_from_slice(&20u16.to_le_bytes()); // needed
                h.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
                h.extend_from_slice(&0u16.to_le_bytes()); // stored
                h.extend_from_slice(&0u16.to_le_bytes()); // time
                h.extend_from_slice(&0x21u16.to_le_bytes()); // 1980-01-01
                h.extend_from_slice(&crc.to_le_bytes());
                h.extend_from_slice(&(data.len() as u32).to_le_bytes());
                h.extend_from_slice(&(data.len() as u32).to_le_bytes());
                h.extend_from_slice(&(name.len() as u16).to_le_bytes());
                h.extend_from_slice(&0u16.to_le_bytes()); // extra
                if central_dir {
                    h.extend_from_slice(&0u16.to_le_bytes()); // comment
                    h.extend_from_slice(&0u16.to_le_bytes()); // disk
                    h.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
                    h.extend_from_slice(&0u32.to_le_bytes()); // external attrs
                    h.extend_from_slice(&offset.to_le_bytes());
                }
                h.extend_from_slice(name.as_bytes());
                h
            };
            out.extend(header(0x0403_4b50, false));
            out.extend_from_slice(data);
            central.extend(header(0x0201_4b50, true));
        }
        let cd_offset = out.len() as u32;
        let cd_len = central.len() as u32;
        out.extend(central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_len.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }
}
