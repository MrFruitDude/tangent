//! Usage accounting: every model call is one `ai_usage` row with its tokens and cost, tied to a
//! session, a person, a team, a feature and (for automation runs) an automation. The usage
//! explorer (BILL-01) and the CSV export (BILL-02) read it.
//!
//! The explorer buckets by day, week (from Monday) or month in the workspace's limit time zone and
//! groups by team, feature, actor (the person, or the automation for automation runs) or model.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rusqlite::{Connection, params};
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const GROUPS: &[&str] = &["none", "team", "feature", "actor", "model"];
pub const BUCKETS: &[&str] = &["day", "week", "month"];

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_sessions (
           id TEXT PRIMARY KEY,
           user_id TEXT NOT NULL,
           team_id TEXT,
           issue_id TEXT,
           feature TEXT NOT NULL,
           automation_id TEXT,
           automation_name TEXT,
           provider_id TEXT,
           provider_kind TEXT NOT NULL,
           model TEXT NOT NULL,
           config TEXT NOT NULL,
           system TEXT,
           status TEXT NOT NULL,
           blocked TEXT,
           last_error TEXT,
           created_ms INTEGER NOT NULL,
           updated_ms INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS ai_messages (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           session_id TEXT NOT NULL REFERENCES ai_sessions(id) ON DELETE CASCADE,
           role TEXT NOT NULL,
           content TEXT NOT NULL,
           created_ms INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS ai_messages_session ON ai_messages(session_id, id);
         CREATE TABLE IF NOT EXISTS ai_usage (
           id TEXT PRIMARY KEY,
           session_id TEXT,
           created_ms INTEGER NOT NULL,
           user_id TEXT NOT NULL,
           team_id TEXT,
           feature TEXT NOT NULL,
           automation_id TEXT,
           automation_name TEXT,
           provider_kind TEXT NOT NULL,
           model TEXT NOT NULL,
           input_tokens INTEGER NOT NULL,
           output_tokens INTEGER NOT NULL,
           cost_micros INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS ai_usage_time ON ai_usage(created_ms);",
    )?;
    // A reservation (`pending = 1`): a call's estimated cost, held while the call runs so
    // concurrent calls see it in the spend-limit check (`gateway::step`). Settled into a normal
    // row when the call returns, removed when it fails.
    let has_pending: bool = conn.prepare("SELECT 1 FROM pragma_table_info('ai_usage') WHERE name = 'pending'")?.exists([])?;
    if !has_pending {
        conn.execute_batch("ALTER TABLE ai_usage ADD COLUMN pending INTEGER NOT NULL DEFAULT 0;")?;
    }
    // Native tool calls (`providers::Message::blocks`): the calls an assistant message made and
    // the provider's own output items, or the tool results a user message carries.
    let has_blocks: bool = conn.prepare("SELECT 1 FROM pragma_table_info('ai_messages') WHERE name = 'blocks'")?.exists([])?;
    if !has_blocks {
        conn.execute_batch("ALTER TABLE ai_messages ADD COLUMN blocks TEXT;")?;
    }
    // The tools a session offers natively (a JSON list of {name, description, input_schema}).
    let has_tools: bool = conn.prepare("SELECT 1 FROM pragma_table_info('ai_sessions') WHERE name = 'tools'")?.exists([])?;
    if !has_tools {
        conn.execute_batch("ALTER TABLE ai_sessions ADD COLUMN tools TEXT;")?;
    }
    // The reasoning level the session asks the provider for (an automation's, AUTO-36).
    let has_reasoning: bool = conn.prepare("SELECT 1 FROM pragma_table_info('ai_sessions') WHERE name = 'reasoning'")?.exists([])?;
    if !has_reasoning {
        conn.execute_batch("ALTER TABLE ai_sessions ADD COLUMN reasoning TEXT;")?;
    }
    Ok(())
}

/// How long a reservation counts if its call never settles (a crash mid-call).
pub const RESERVATION_TTL_MS: i64 = 15 * 60 * 1000;

pub struct Record<'a> {
    pub session_id: Option<&'a str>,
    pub user_id: &'a str,
    pub team_id: Option<&'a str>,
    pub feature: &'a str,
    pub automation_id: Option<&'a str>,
    pub automation_name: Option<&'a str>,
    pub provider_kind: &'a str,
    pub model: &'a str,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_micros: i64,
}

pub fn record(conn: &Connection, now_ms: i64, r: &Record<'_>) -> rusqlite::Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO ai_usage (id, session_id, created_ms, user_id, team_id, feature, automation_id, automation_name, provider_kind, model, input_tokens, output_tokens, cost_micros)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![id, r.session_id, now_ms, r.user_id, r.team_id, r.feature, r.automation_id, r.automation_name, r.provider_kind, r.model, r.input_tokens, r.output_tokens, r.cost_micros],
    )?;
    Ok(id)
}

pub fn feature_label(f: &str) -> String {
    match f {
        "coding" => "Coding agent".into(),
        "chat" => "Chat".into(),
        "triage" => "Triage suggestions".into(),
        "summary" => "Summaries".into(),
        "connection_test" => "Connection tests".into(),
        other => {
            let mut s = other.replace(['_', '-'], " ");
            if let Some(c) = s.get(0..1) {
                s.replace_range(0..1, &c.to_uppercase());
            }
            s
        }
    }
}

/// Explorer and export filters, from the query string.
#[derive(Debug, Clone)]
pub struct Filter {
    pub from: Date,
    pub to: Date,
    pub tz: TimeZone,
    pub tz_name: String,
    pub bucket: String,
    pub group: String,
    pub team: Option<String>,
    pub feature: Option<String>,
    pub person: Option<String>,
    pub automation: Option<String>,
}

impl Filter {
    pub fn parse(q: &HashMap<String, String>, tz_name: &str, now_ms: i64) -> Result<Filter, String> {
        let tz = TimeZone::get(tz_name).unwrap_or(TimeZone::UTC);
        let today = Timestamp::from_millisecond(now_ms).unwrap_or(Timestamp::UNIX_EPOCH).to_zoned(tz.clone()).date();
        let date = |k: &str| -> Result<Option<Date>, String> {
            q.get(k).filter(|v| !v.is_empty()).map(|v| v.parse::<Date>().map_err(|_| format!("{k} must be YYYY-MM-DD"))).transpose()
        };
        let to = date("to")?.unwrap_or(today);
        let from = date("from")?.unwrap_or_else(|| to.checked_sub(jiff::Span::new().days(29)).unwrap_or(to));
        if from > to {
            return Err("from must be on or before to".into());
        }
        let pick = |k: &str, allowed: &[&str], default: &str| -> Result<String, String> {
            let v = q.get(k).map(String::as_str).filter(|v| !v.is_empty()).unwrap_or(default);
            allowed.contains(&v).then(|| v.to_string()).ok_or(format!("{k} must be one of {}", allowed.join(", ")))
        };
        let opt = |k: &str| q.get(k).filter(|v| !v.is_empty()).cloned();
        Ok(Filter {
            from,
            to,
            tz,
            tz_name: tz_name.to_string(),
            bucket: pick("bucket", BUCKETS, "day")?,
            group: pick("group", GROUPS, "none")?,
            team: opt("team"),
            feature: opt("feature"),
            person: opt("person"),
            automation: opt("automation"),
        })
    }

    fn range_ms(&self) -> (i64, i64) {
        let start = self.from.to_zoned(self.tz.clone()).map(|z| z.timestamp().as_millisecond()).unwrap_or(0);
        let end = self.to.tomorrow().ok().and_then(|d| d.to_zoned(self.tz.clone()).ok()).map(|z| z.timestamp().as_millisecond()).unwrap_or(i64::MAX);
        (start, end)
    }

    fn bucket_of(&self, ms: i64) -> String {
        let d = Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH).to_zoned(self.tz.clone()).date();
        let d = match self.bucket.as_str() {
            "week" => d.checked_sub(jiff::Span::new().days(d.weekday().to_monday_zero_offset() as i64)).unwrap_or(d),
            "month" => d.first_of_month(),
            _ => d,
        };
        d.to_string()
    }

    /// Every bucket in the range, so charts show empty days.
    fn all_buckets(&self) -> Vec<String> {
        let mut out = vec![];
        let mut d = self.from;
        let mut last = String::new();
        while d <= self.to && out.len() < 1000 {
            let ms = d.to_zoned(self.tz.clone()).map(|z| z.timestamp().as_millisecond()).unwrap_or(0);
            let b = self.bucket_of(ms);
            if b != last {
                out.push(b.clone());
                last = b;
            }
            let Ok(next) = d.tomorrow() else { break };
            d = next;
        }
        out
    }
}

/// One usage row with its names resolved. `session` is `None` for calls outside a session
/// (connection tests): they count as spend and runs, never as sessions.
struct Row {
    session: Option<String>,
    created_ms: i64,
    user: String,
    user_name: String,
    team: Option<String>,
    team_name: Option<String>,
    feature: String,
    automation: Option<String>,
    automation_name: Option<String>,
    model: String,
    input: i64,
    output: i64,
    cost: i64,
}

fn rows(conn: &Connection, f: &Filter) -> rusqlite::Result<Vec<Row>> {
    let (start, end) = f.range_ms();
    let mut stmt = conn.prepare(
        "SELECT u.session_id, u.created_ms, u.user_id, COALESCE(p.name, 'Unknown'), u.team_id, t.name, u.feature, u.automation_id, u.automation_name,
                u.model, u.input_tokens, u.output_tokens, u.cost_micros
         FROM ai_usage u LEFT JOIN users p ON p.id = u.user_id LEFT JOIN teams t ON t.id = u.team_id
         WHERE u.created_ms >= ?1 AND u.created_ms < ?2 AND u.pending = 0
           AND (?3 IS NULL OR u.team_id = ?3) AND (?4 IS NULL OR u.feature = ?4)
           AND (?5 IS NULL OR (u.user_id = ?5 AND u.automation_id IS NULL)) AND (?6 IS NULL OR u.automation_id = ?6)
         ORDER BY u.created_ms",
    )?;
    stmt.query_map(params![start, end, f.team, f.feature, f.person, f.automation], |r| {
        Ok(Row {
            session: r.get(0)?,
            created_ms: r.get(1)?,
            user: r.get(2)?,
            user_name: r.get(3)?,
            team: r.get(4)?,
            team_name: r.get(5)?,
            feature: r.get(6)?,
            automation: r.get(7)?,
            automation_name: r.get(8)?,
            model: r.get(9)?,
            input: r.get(10)?,
            output: r.get(11)?,
            cost: r.get(12)?,
        })
    })?
    .collect()
}

fn group_of(f: &Filter, r: &Row) -> (String, String) {
    match f.group.as_str() {
        "team" => match &r.team {
            Some(t) => (t.clone(), r.team_name.clone().unwrap_or_else(|| "Unknown team".into())),
            None => ("none".into(), "No team".into()),
        },
        "feature" => (r.feature.clone(), feature_label(&r.feature)),
        "actor" => match &r.automation {
            Some(a) => (format!("automation:{a}"), format!("Automation · {}", r.automation_name.clone().unwrap_or_else(|| a.clone()))),
            None => (format!("person:{}", r.user), r.user_name.clone()),
        },
        "model" => (r.model.clone(), r.model.clone()),
        _ => ("all".into(), "All usage".into()),
    }
}

#[derive(Default, Clone)]
struct Agg {
    spend: i64,
    runs: i64,
    input: i64,
    output: i64,
    sessions: HashSet<String>,
}

impl Agg {
    fn add(&mut self, r: &Row) {
        self.spend += r.cost;
        self.runs += 1;
        self.input += r.input;
        self.output += r.output;
        if let Some(session) = &r.session {
            self.sessions.insert(session.clone());
        }
    }
    fn json(&self) -> Json {
        let sessions = self.sessions.len() as i64;
        json!({
            "spend_micros": self.spend, "sessions": sessions, "runs": self.runs, "input_tokens": self.input, "output_tokens": self.output,
            "avg_session_micros": if sessions > 0 { self.spend / sessions } else { 0 },
        })
    }
}

/// `GET /api/ai/usage`: spend, sessions and averages per bucket and group, plus totals.
pub fn explore(conn: &Connection, f: &Filter) -> rusqlite::Result<Json> {
    let rows = rows(conn, f)?;
    let mut labels: BTreeMap<String, String> = BTreeMap::new();
    let mut cells: BTreeMap<(String, String), Agg> = BTreeMap::new();
    let mut totals: BTreeMap<String, Agg> = BTreeMap::new();
    let mut total = Agg::default();
    for r in &rows {
        let (key, label) = group_of(f, r);
        labels.insert(key.clone(), label);
        cells.entry((f.bucket_of(r.created_ms), key.clone())).or_default().add(r);
        totals.entry(key).or_default().add(r);
        total.add(r);
    }
    let mut groups: Vec<Json> = totals
        .iter()
        .map(|(k, a)| {
            let mut j = a.json();
            j["key"] = json!(k);
            j["label"] = json!(labels[k]);
            j
        })
        .collect();
    groups.sort_by_key(|g| -g["spend_micros"].as_i64().unwrap_or(0));
    let points: Vec<Json> = cells
        .iter()
        .map(|((b, k), a)| {
            let mut j = a.json();
            j["bucket"] = json!(b);
            j["key"] = json!(k);
            j
        })
        .collect();
    Ok(json!({
        "from": f.from.to_string(), "to": f.to.to_string(), "bucket": f.bucket, "group": f.group, "time_zone": f.tz_name,
        "buckets": f.all_buckets(), "groups": groups, "points": points, "total": total.json(),
    }))
}

/// Per-session totals within the filters, newest first.
pub fn sessions(conn: &Connection, f: &Filter) -> rusqlite::Result<Vec<Json>> {
    let rows = rows(conn, f)?;
    let mut by: HashMap<String, (Agg, i64, &Row)> = HashMap::new();
    for r in &rows {
        let Some(session) = &r.session else { continue };
        let e = by.entry(session.clone()).or_insert_with(|| (Agg::default(), r.created_ms, r));
        e.0.add(r);
        e.1 = e.1.min(r.created_ms);
    }
    let mut out: Vec<Json> = by
        .into_iter()
        .map(|(id, (a, first, r))| {
            let status: Option<String> = conn.query_row("SELECT status FROM ai_sessions WHERE id = ?1", [&id], |x| x.get(0)).ok();
            json!({
                "id": id, "started_at": crate::time::format_ts(first), "user_id": r.user, "user_name": r.user_name,
                "team_id": r.team, "team_name": r.team_name, "feature": r.feature, "feature_label": feature_label(&r.feature),
                "automation_id": r.automation, "automation_name": r.automation_name, "model": r.model, "status": status,
                "spend_micros": a.spend, "runs": a.runs, "input_tokens": a.input, "output_tokens": a.output,
            })
        })
        .collect();
    // Sessions without calls yet (waiting at a spend limit, or failed) are listed too.
    let (start, end) = f.range_ms();
    let seen: HashSet<String> = out.iter().filter_map(|s| s["id"].as_str().map(str::to_string)).collect();
    let mut stmt = conn.prepare(
        "SELECT s.id, s.created_ms, s.user_id, COALESCE(p.name, 'Unknown'), s.team_id, t.name, s.feature, s.automation_id, s.automation_name, s.model, s.status
         FROM ai_sessions s LEFT JOIN users p ON p.id = s.user_id LEFT JOIN teams t ON t.id = s.team_id
         WHERE s.created_ms >= ?1 AND s.created_ms < ?2 AND NOT EXISTS (SELECT 1 FROM ai_usage u WHERE u.session_id = s.id)
           AND (?3 IS NULL OR s.team_id = ?3) AND (?4 IS NULL OR s.feature = ?4)
           AND (?5 IS NULL OR (s.user_id = ?5 AND s.automation_id IS NULL)) AND (?6 IS NULL OR s.automation_id = ?6)",
    )?;
    let idle = stmt.query_map(params![start, end, f.team, f.feature, f.person, f.automation], |r| {
        let feature: String = r.get(6)?;
        Ok(json!({
            "id": r.get::<_, String>(0)?, "started_at": crate::time::format_ts(r.get(1)?), "user_id": r.get::<_, String>(2)?, "user_name": r.get::<_, String>(3)?,
            "team_id": r.get::<_, Option<String>>(4)?, "team_name": r.get::<_, Option<String>>(5)?, "feature_label": feature_label(&feature), "feature": feature,
            "automation_id": r.get::<_, Option<String>>(7)?, "automation_name": r.get::<_, Option<String>>(8)?, "model": r.get::<_, String>(9)?,
            "status": r.get::<_, String>(10)?, "spend_micros": 0, "runs": 0, "input_tokens": 0, "output_tokens": 0,
        }))
    })?;
    for s in idle {
        let s = s?;
        if !seen.contains(s["id"].as_str().unwrap_or_default()) {
            out.push(s);
        }
    }
    out.sort_by(|a, b| b["started_at"].as_str().cmp(&a["started_at"].as_str()).then(a["id"].as_str().cmp(&b["id"].as_str())));
    Ok(out)
}

fn csv_cell(s: &str) -> String {
    // Quote when needed; neutralise spreadsheet formulas.
    let s = if s.starts_with(['=', '+', '-', '@']) { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

fn usd(micros: i64) -> String {
    format!("{:.6}", micros as f64 / 1_000_000.0)
}

/// `GET /api/ai/usage/export.csv?kind=grouped|sessions`: the explorer's grouped totals per bucket,
/// or one line per session, for the same filters.
pub fn csv(conn: &Connection, f: &Filter, kind: &str) -> rusqlite::Result<String> {
    let mut out = String::new();
    if kind == "sessions" {
        out.push_str("session_id,started_at,person,team,feature,automation,model,status,runs,input_tokens,output_tokens,cost_usd\n");
        for s in sessions(conn, f)? {
            let cells = [
                s["id"].as_str().unwrap_or_default().to_string(),
                s["started_at"].as_str().unwrap_or_default().to_string(),
                s["user_name"].as_str().unwrap_or_default().to_string(),
                s["team_name"].as_str().unwrap_or_default().to_string(),
                s["feature_label"].as_str().unwrap_or_default().to_string(),
                s["automation_name"].as_str().unwrap_or_default().to_string(),
                s["model"].as_str().unwrap_or_default().to_string(),
                s["status"].as_str().unwrap_or_default().to_string(),
                s["runs"].to_string(),
                s["input_tokens"].to_string(),
                s["output_tokens"].to_string(),
                usd(s["spend_micros"].as_i64().unwrap_or(0)),
            ];
            out.push_str(&cells.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(","));
            out.push('\n');
        }
        return Ok(out);
    }
    let report = explore(conn, f)?;
    let labels: HashMap<String, String> = report["groups"].as_array().into_iter().flatten().map(|g| (g["key"].as_str().unwrap_or_default().to_string(), g["label"].as_str().unwrap_or_default().to_string())).collect();
    out.push_str(&format!("{},group,cost_usd,sessions,runs,average_session_usd,input_tokens,output_tokens\n", f.bucket));
    for p in report["points"].as_array().into_iter().flatten() {
        let key = p["key"].as_str().unwrap_or_default();
        let cells = [
            p["bucket"].as_str().unwrap_or_default().to_string(),
            labels.get(key).cloned().unwrap_or_else(|| key.to_string()),
            usd(p["spend_micros"].as_i64().unwrap_or(0)),
            p["sessions"].to_string(),
            p["runs"].to_string(),
            usd(p["avg_session_micros"].as_i64().unwrap_or(0)),
            p["input_tokens"].to_string(),
            p["output_tokens"].to_string(),
        ];
        out.push_str(&cells.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(","));
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_cells_quote_and_defuse() {
        assert_eq!(csv_cell("plain"), "plain");
        assert_eq!(csv_cell("a,b"), "\"a,b\"");
        assert_eq!(csv_cell("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_cell("=SUM(A1)"), "'=SUM(A1)");
        assert_eq!(usd(1_234_500), "1.234500");
    }
}
