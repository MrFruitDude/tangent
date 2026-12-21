//! Cycle calendar feed: a team's cycles, and the cooldowns between them, as an iCalendar (.ics)
//! file at a secret URL, for calendar apps to subscribe to.
//!
//! ```text
//! GET  /api/teams/{team}/calendar         your feed URL for the team (made on first request),
//!                                         plus webcal:// and Google Calendar subscribe links
//! POST /api/teams/{team}/calendar/rotate  a new secret for your URL; your old URL stops working
//! GET  /api/calendar/{token}.ics          the feed itself, no sign-in (the token is the key);
//!                                         `?download=1` sends it as an .ics attachment
//! ```
//!
//! Each person who can see the team has their own address (one row per team and person in
//! `calendar_feed_tokens`). An address works only while its person can still see the team, so
//! someone who leaves takes only their own address with them.

use crate::api::{ApiError, AppState, bearer_user};
use crate::cycles::{local_date, zone};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS calendar_feed_tokens (
           token TEXT PRIMARY KEY,
           team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
           user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           created_at TEXT NOT NULL,
           UNIQUE (team_id, user_id)
         );",
    )?;
    // Databases from before per-person addresses kept one per team (`calendar_feeds`): it
    // becomes its creator's own address, so calendars subscribed to it keep updating.
    let old: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'calendar_feeds'", [], |r| r.get(0))?;
    if old > 0 {
        conn.execute_batch(
            "INSERT OR IGNORE INTO calendar_feed_tokens (token, team_id, user_id, created_at)
               SELECT token, team_id, creator_id, created_at FROM calendar_feeds WHERE creator_id IS NOT NULL;
             DROP TABLE calendar_feeds;",
        )?;
    }
    Ok(())
}

#[derive(Clone)]
struct Feed {
    store: AppState,
    public_url: Arc<String>,
}

pub fn router(store: AppState, public_url: &str) -> Router {
    let state = Feed { store, public_url: Arc::new(public_url.trim_end_matches('/').to_string()) };
    Router::new()
        .route("/api/teams/{team}/calendar", get(feed_url))
        .route("/api/teams/{team}/calendar/rotate", post(rotate))
        .route("/api/calendar/{file}", get(ics))
        .with_state(state)
}

fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, json!({ "message": "team not found" }))
}

fn internal(e: impl std::fmt::Display) -> ApiError {
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, json!({ "message": e.to_string() }))
}

/// Whether `user` may see `team` (and the team exists).
fn sees(conn: &Connection, user: &str, team: &str) -> rusqlite::Result<bool> {
    let exists: i64 = conn.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1", [team], |r| r.get(0))?;
    if exists == 0 || crate::auth::role_of(conn, user)?.is_none() {
        return Ok(false);
    }
    Ok(crate::access::Access::for_user(conn, user)?.sees_team(team))
}

fn new_token() -> String {
    format!("cal_{}", uuid::Uuid::new_v4().simple())
}

fn links(base: &str, token: &str, team_name: &str) -> Value {
    let url = format!("{base}/api/calendar/{token}.ics");
    let webcal = url.replacen("https://", "webcal://", 1).replacen("http://", "webcal://", 1);
    let google = format!("https://calendar.google.com/calendar/r?cid={}", percent(&webcal));
    let download = format!("{url}?download=1");
    json!({ "url": url, "webcal": webcal, "google": google, "download": download, "name": format!("{team_name} cycles") })
}

fn percent(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn signed_in(f: &Feed, headers: &HeaderMap) -> Result<String, ApiError> {
    bearer_user(&f.store, headers).ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, json!({ "message": "missing or unrecognised token" })))
}

async fn feed_url(State(f): State<Feed>, headers: HeaderMap, Path(team): Path<String>) -> Result<Json<Value>, ApiError> {
    let user = signed_in(&f, &headers)?;
    f.store.with_conn(|c| {
        if !sees(c, &user, &team).map_err(internal)? {
            return Err(not_found());
        }
        let existing: Option<String> =
            c.query_row("SELECT token FROM calendar_feed_tokens WHERE team_id = ?1 AND user_id = ?2", [&team, &user], |r| r.get(0)).optional().map_err(internal)?;
        let token = match existing {
            Some(t) => t,
            None => {
                let t = new_token();
                c.execute("INSERT INTO calendar_feed_tokens (token, team_id, user_id, created_at) VALUES (?1, ?2, ?3, ?4)", params![t, team, user, crate::store::now()])
                    .map_err(internal)?;
                t
            }
        };
        let name: String = c.query_row("SELECT name FROM teams WHERE id = ?1", [&team], |r| r.get(0)).map_err(internal)?;
        Ok(Json(links(&f.public_url, &token, &name)))
    })
}

async fn rotate(State(f): State<Feed>, headers: HeaderMap, Path(team): Path<String>) -> Result<Json<Value>, ApiError> {
    let user = signed_in(&f, &headers)?;
    f.store.with_conn(|c| {
        if !sees(c, &user, &team).map_err(internal)? {
            return Err(not_found());
        }
        let t = new_token();
        c.execute(
            "INSERT INTO calendar_feed_tokens (token, team_id, user_id, created_at) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(team_id, user_id) DO UPDATE SET token = excluded.token, created_at = excluded.created_at",
            params![t, team, user, crate::store::now()],
        )
        .map_err(internal)?;
        let name: String = c.query_row("SELECT name FROM teams WHERE id = ?1", [&team], |r| r.get(0)).map_err(internal)?;
        Ok(Json(links(&f.public_url, &t, &name)))
    })
}

/// The feed behind `token` as (team key, iCalendar text), or None when the token is unknown or
/// its person can no longer see the team.
fn feed(c: &Connection, token: &str) -> rusqlite::Result<Option<(String, String)>> {
    let row: Option<(String, String)> =
        c.query_row("SELECT team_id, user_id FROM calendar_feed_tokens WHERE token = ?1", [token], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((team, user)) = row else { return Ok(None) };
    if !sees(c, &user, &team)? {
        return Ok(None);
    }
    let key: String = c.query_row("SELECT key FROM teams WHERE id = ?1", [&team], |r| r.get(0))?;
    Ok(Some((key, render(c, &team, &crate::store::now())?)))
}

/// The iCalendar text a token serves (None when it serves nothing).
pub fn feed_body(store: &crate::Store, token: &str) -> rusqlite::Result<Option<String>> {
    store.with_conn(|c| feed(c, token)).map(|f| f.map(|(_, body)| body))
}

async fn ics(State(f): State<Feed>, Path(file): Path<String>, Query(q): Query<HashMap<String, String>>) -> Response {
    let token = file.strip_suffix(".ics").unwrap_or(&file).to_string();
    let download = q.get("download").is_some_and(|v| v == "1" || v == "true");
    match f.store.with_conn(|c| feed(c, &token)) {
        Ok(Some((key, text))) => {
            let mut res = ([(header::CONTENT_TYPE, "text/calendar; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], text).into_response();
            if download {
                let name: String = key.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
                if let Ok(v) = header::HeaderValue::from_str(&format!("attachment; filename=\"{name}-cycles.ics\"")) {
                    res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
                }
            }
            res
        }
        Ok(None) => (StatusCode::NOT_FOUND, "not found").into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// Escape a TEXT value (RFC 5545 §3.3.11).
fn text(s: &str) -> String {
    s.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace("\r\n", "\\n").replace('\n', "\\n")
}

/// Fold a content line at 75 octets (RFC 5545 §3.1), without splitting a UTF-8 character.
fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut len = 0;
    for ch in line.chars() {
        let w = ch.len_utf8();
        if len + w > 75 {
            out.push_str("\r\n ");
            len = 1;
        }
        out.push(ch);
        len += w;
    }
    out.push_str("\r\n");
    out
}

fn compact_date(d: jiff::civil::Date) -> String {
    format!("{:04}{:02}{:02}", d.year(), d.month(), d.day())
}

/// The team's cycles as an iCalendar document: one all-day event per cycle, dated in the
/// team's time zone (the end date is exclusive, as iCalendar all-day events are).
pub fn render(conn: &Connection, team: &str, now_ts: &str) -> rusqlite::Result<String> {
    let (name, key, tz): (String, String, String) = conn.query_row("SELECT name, key, timezone FROM teams WHERE id = ?1", [team], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let zone = zone(&tz);
    let stamp: String = now_ts.chars().filter(|c| c.is_ascii_digit() || *c == 'T').take(15).collect::<String>() + "Z";
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".into(),
        "PRODID:-//Tangent//Cycles//EN".into(),
        "CALSCALE:GREGORIAN".into(),
        "METHOD:PUBLISH".into(),
        format!("X-WR-CALNAME:{}", text(&format!("{name} cycles"))),
        format!("X-WR-TIMEZONE:{}", text(&tz)),
    ];
    let mut stmt = conn.prepare("SELECT id, number, name, description, starts_at, ends_at, archived_at IS NOT NULL FROM cycles WHERE team_id = ?1 ORDER BY number")?;
    let rows: Vec<(String, i64, Option<String>, Option<String>, String, String, bool)> =
        stmt.query_map([team], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?.collect::<Result<_, _>>()?;
    // The day after the previous cycle's last day: a later start leaves a cooldown between them.
    let mut gap_from: Option<jiff::civil::Date> = None;
    for (id, number, cname, desc, start, end, archived) in rows {
        if archived {
            // A hidden cycle must not turn into a fictitious cooldown event.
            gap_from = None;
            continue;
        }
        let (s, e) = (crate::time::parse_ts(&start).unwrap_or(0), crate::time::parse_ts(&end).unwrap_or(0));
        let first = local_date(s, &zone);
        if let Some(from) = gap_from.filter(|f| *f < first) {
            // A cooldown: the days between two cycles, as its own all-day event (calendar
            // subscribers such as capacity planners show it next to the cycles).
            lines.push("BEGIN:VEVENT".into());
            lines.push(format!("UID:cooldown-{id}@tangent"));
            lines.push(format!("DTSTAMP:{stamp}"));
            lines.push(format!("DTSTART;VALUE=DATE:{}", compact_date(from)));
            lines.push(format!("DTEND;VALUE=DATE:{}", compact_date(first)));
            lines.push(format!("SUMMARY:{}", text(&format!("{key} Cooldown"))));
            lines.push("CATEGORIES:Cooldown".into());
            lines.push("TRANSP:TRANSPARENT".into());
            lines.push("END:VEVENT".into());
        }
        // A cycle ends at midnight local time; the event's exclusive end is that date. A cycle
        // ended early in the day still covers that day.
        let last = local_date(e - 1, &zone);
        let summary = match cname {
            Some(n) if !n.is_empty() => format!("{key} {n}"),
            _ => format!("{key} Cycle {number}"),
        };
        lines.push("BEGIN:VEVENT".into());
        lines.push(format!("UID:cycle-{id}@tangent"));
        lines.push(format!("DTSTAMP:{stamp}"));
        lines.push(format!("DTSTART;VALUE=DATE:{}", compact_date(first)));
        lines.push(format!("DTEND;VALUE=DATE:{}", compact_date(last.checked_add(jiff::Span::new().days(1)).unwrap_or(last))));
        lines.push(format!("SUMMARY:{}", text(&summary)));
        if let Some(d) = desc.filter(|d| !d.is_empty()) {
            lines.push(format!("DESCRIPTION:{}", text(&d)));
        }
        lines.push("CATEGORIES:Cycle".into());
        lines.push("TRANSP:TRANSPARENT".into());
        lines.push("END:VEVENT".into());
        let after = last.checked_add(jiff::Span::new().days(1)).unwrap_or(last);
        gap_from = Some(gap_from.map_or(after, |g| g.max(after)));
    }
    lines.push("END:VCALENDAR".into());
    Ok(lines.iter().map(|l| fold(l)).collect())
}
