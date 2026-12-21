//! Tables the Linear-compatible layer owns, plus small read helpers over the store.
//!
//! None of these tables are synced to the native apps: they hold credentials, OAuth state
//! and webhook configuration, which stay on the server like `tokens` does.

use crate::schema::Entity;
use crate::store::row_to_json;
use rusqlite::{Connection, OptionalExtension, Params, params};
use serde_json::Value as Json;

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS compat_meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS oauth_apps (
  client_id TEXT PRIMARY KEY,
  secret_hash TEXT NOT NULL,
  name TEXT NOT NULL,
  redirect_uris TEXT NOT NULL,
  owner_id TEXT REFERENCES users(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS oauth_codes (
  code_hash TEXT PRIMARY KEY,
  client_id TEXT NOT NULL REFERENCES oauth_apps(client_id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  redirect_uri TEXT NOT NULL,
  scopes TEXT NOT NULL,
  challenge TEXT,
  challenge_method TEXT,
  expires_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS oauth_tokens (
  token_hash TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  grant_id TEXT NOT NULL,
  client_id TEXT NOT NULL REFERENCES oauth_apps(client_id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  scopes TEXT NOT NULL,
  expires_at INTEGER,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS oauth_tokens_grant ON oauth_tokens(grant_id);

CREATE TABLE IF NOT EXISTS webhooks (
  id TEXT PRIMARY KEY,
  label TEXT,
  url TEXT NOT NULL,
  secret TEXT NOT NULL,
  team_id TEXT REFERENCES teams(id) ON DELETE CASCADE,
  all_public_teams INTEGER NOT NULL DEFAULT 0,
  resource_types TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS webhook_failures (
  id TEXT PRIMARY KEY,
  webhook_id TEXT NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE,
  execution_id TEXT NOT NULL,
  url TEXT NOT NULL,
  http_status INTEGER,
  response_or_error TEXT,
  created_at TEXT NOT NULL
);
"#;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)?;
    conn.execute_batch(super::uploads::MIGRATIONS)?;
    conn.execute_batch(super::keys::MIGRATIONS)?;
    super::apps::migrate(conn)?;
    crate::app_actions::ensure(conn)?;
    super::webhook_streams::migrate(conn)?;
    super::rest_hooks::migrate(conn)?;
    super::keys::backfill(conn)?;
    replace_empty_webhook_secrets(conn)
}

/// Webhooks created before secrets were checked may have an empty one, which signs deliveries
/// with an empty key and proves nothing. Give each a fresh random secret (admins read it with
/// `webhook { secret }`); receivers that verified against the empty key will start rejecting
/// deliveries, which is the visible failure we want rather than silent forgery.
fn replace_empty_webhook_secrets(conn: &Connection) -> rusqlite::Result<()> {
    let ids: Vec<String> = conn.prepare("SELECT id FROM webhooks WHERE trim(secret) = ''")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in ids {
        conn.execute("UPDATE webhooks SET secret = ?1 WHERE id = ?2", [super::mutation::new_webhook_secret(), id.clone()])?;
        tracing::warn!("webhook {id} had an empty signing secret; it now has a random one");
    }
    Ok(())
}

/// Rows of a synced entity, as the same JSON objects the sync protocol uses.
pub fn rows(conn: &Connection, entity: &Entity, clause: &str, params: impl Params) -> rusqlite::Result<Vec<Json>> {
    let sql = format!("SELECT * FROM {} {clause}", entity.name);
    let mut stmt = conn.prepare_cached(&sql)?;
    let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
    let rows = stmt.query_map(params, |row| Ok(row_to_json(entity, &names, row)))?;
    rows.collect()
}

/// Rows of a compat-owned table (not a synced entity), as JSON objects.
pub fn plain_rows(conn: &Connection, sql: &str, params: impl Params) -> rusqlite::Result<Vec<Json>> {
    use rusqlite::types::ValueRef;
    let mut stmt = conn.prepare_cached(sql)?;
    let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
    let rows = stmt.query_map(params, |row| {
        let mut obj = serde_json::Map::new();
        for (i, name) in names.iter().enumerate() {
            let v = match row.get_ref(i)? {
                ValueRef::Null | ValueRef::Blob(_) => Json::Null,
                ValueRef::Integer(n) => Json::from(n),
                ValueRef::Real(f) => Json::from(f),
                ValueRef::Text(t) => Json::String(String::from_utf8_lossy(t).into_owned()),
            };
            obj.insert(name.clone(), v);
        }
        Ok(Json::Object(obj))
    })?;
    rows.collect()
}

/// When a record first appeared in and last changed in the op log. Used for entities whose
/// table has no timestamps of its own (teams' updates, states, labels, users).
pub fn op_times(conn: &Connection, entity: &str, id: &str) -> rusqlite::Result<(Option<String>, Option<String>)> {
    conn.query_row(
        "SELECT MIN(created_at), MAX(created_at) FROM ops WHERE entity = ?1 AND entity_id = ?2",
        params![entity, id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

pub fn meta_get(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM compat_meta WHERE key = ?1", [key], |r| r.get(0)).optional()
}

pub fn meta_set(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute("INSERT INTO compat_meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value])?;
    Ok(())
}

/// A stable id for the workspace, used as `organization.id` and in webhook payloads.
pub fn organization_id(conn: &Connection) -> rusqlite::Result<String> {
    if let Some(id) = meta_get(conn, "organization_id")? {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute("INSERT OR IGNORE INTO compat_meta (key, value) VALUES ('organization_id', ?1)", [&id])?;
    Ok(meta_get(conn, "organization_id")?.unwrap_or(id))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse `YYYY-MM-DD` or an RFC 3339 UTC/offset timestamp into epoch milliseconds.
pub fn parse_ts(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let days = days_from_civil(num(0..4)?, num(5..7)?, num(8..10)?);
    let mut ms = days * 86_400_000;
    if b.len() == 10 {
        return Some(ms);
    }
    if b.len() < 19 || !(b[10] == b'T' || b[10] == b' ') {
        return None;
    }
    ms += (num(11..13)? * 3600 + num(14..16)? * 60 + num(17..19)?) * 1000;
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        let digits: String = frac.chars().take_while(char::is_ascii_digit).collect();
        rest = &frac[digits.len()..];
        let padded = format!("{digits:0<3}");
        ms += padded[..3].parse::<i64>().ok()?;
    }
    match rest {
        "" | "Z" | "z" => Some(ms),
        off if off.len() == 6 && (off.starts_with('+') || off.starts_with('-')) => {
            let h: i64 = off[1..3].parse().ok()?;
            let m: i64 = off[4..6].parse().ok()?;
            let sign = if off.starts_with('+') { 1 } else { -1 };
            Some(ms - sign * (h * 3600 + m * 60) * 1000)
        }
        _ => None,
    }
}

/// Parse an ISO 8601 duration such as `P2W`, `-P1D` or `PT12H` into milliseconds.
pub fn parse_duration(s: &str) -> Option<i64> {
    let (sign, body) = match s.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, s.strip_prefix('+').unwrap_or(s)),
    };
    let body = body.strip_prefix('P')?;
    let (date, time) = body.split_once('T').unwrap_or((body, ""));
    let mut total = 0i64;
    for (part, units) in [(date, &[('Y', 365 * 86_400), ('M', 30 * 86_400), ('W', 7 * 86_400), ('D', 86_400)][..]), (time, &[('H', 3600), ('M', 60), ('S', 1)][..])] {
        let mut num = String::new();
        for c in part.chars() {
            if c.is_ascii_digit() || c == '.' {
                num.push(c);
            } else {
                let secs = units.iter().find(|(u, _)| *u == c)?.1;
                total += (num.parse::<f64>().ok()? * secs as f64 * 1000.0) as i64;
                num.clear();
            }
        }
        if !num.is_empty() {
            return None;
        }
    }
    Some(sign * total)
}

/// A date filter value: an absolute date/time or a duration relative to the system clock.
pub fn parse_date_or_duration(s: &str) -> Option<i64> {
    parse_date_or_duration_at(s, now_ms())
}

/// A date filter value: an absolute date/time or a duration relative to `now` (epoch ms).
pub fn parse_date_or_duration_at(s: &str, now: i64) -> Option<i64> {
    parse_ts(s).or_else(|| parse_duration(s).map(|d| now + d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dates_and_durations() {
        assert_eq!(parse_ts("1970-01-02"), Some(86_400_000));
        assert_eq!(parse_ts("1970-01-01T00:00:01.5Z"), Some(1500));
        assert_eq!(parse_ts("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(parse_ts("2026-12-07T10:00:00.000Z"), parse_ts("2026-12-07T10:00:00Z"));
        assert_eq!(parse_duration("P1D"), Some(86_400_000));
        assert_eq!(parse_duration("-P2W"), Some(-14 * 86_400_000));
        assert_eq!(parse_duration("PT1H30M"), Some(5_400_000));
        assert_eq!(parse_duration("nope"), None);
    }
}
