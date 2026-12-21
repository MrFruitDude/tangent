//! Spend limits (BILL-03), their reset schedule (BILL-04) and blocking new agent work when a cap
//! is reached (BILL-05).
//!
//! - Three scopes: the whole workspace, each person (their own agent work) and each automation
//!   (its runs). Person and automation limits have a default plus per-subject overrides that can
//!   be set for many subjects at once. A missing limit is no limit.
//! - Spend counts from the start of the current period: daily, weekly (a weekday) or monthly (a
//!   day of the month, the month's last day when shorter), at a time of day in an IANA time zone.
//! - Before every model call the gateway checks each scope that applies. At or over a cap the call
//!   is refused and the session waits (`blocked`); it continues when someone replies or runs it
//!   again after the cap was raised or the period reset.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

pub const PERIODS: &[&str] = &["daily", "weekly", "monthly"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Reset {
    pub period: String,
    /// `HH:MM`, 24-hour.
    pub time: String,
    /// 1 = Monday … 7 = Sunday (weekly).
    pub weekday: u8,
    /// 1…31 (monthly); a shorter month resets on its last day.
    pub month_day: u8,
    pub time_zone: String,
}

impl Default for Reset {
    fn default() -> Self {
        Reset { period: "monthly".into(), time: "00:00".into(), weekday: 1, month_day: 1, time_zone: "UTC".into() }
    }
}

impl Reset {
    pub fn validate(&self) -> Result<(), String> {
        if !PERIODS.contains(&self.period.as_str()) {
            return Err("period must be daily, weekly or monthly".into());
        }
        self.hm().ok_or("time must be HH:MM")?;
        if !(1..=7).contains(&self.weekday) {
            return Err("weekday must be 1 (Monday) to 7 (Sunday)".into());
        }
        if !(1..=31).contains(&self.month_day) {
            return Err("month day must be 1 to 31".into());
        }
        TimeZone::get(&self.time_zone).map_err(|_| format!("unknown time zone {}", self.time_zone))?;
        Ok(())
    }

    fn hm(&self) -> Option<(i8, i8)> {
        let (h, m) = self.time.split_once(':')?;
        let (h, m) = (h.parse::<i8>().ok()?, m.parse::<i8>().ok()?);
        ((0..24).contains(&h) && (0..60).contains(&m) && self.time.len() == 5).then_some((h, m))
    }

    fn tz(&self) -> TimeZone {
        TimeZone::get(&self.time_zone).unwrap_or(TimeZone::UTC)
    }

    fn at(&self, d: Date) -> Option<Zoned> {
        let (h, m) = self.hm()?;
        d.at(h, m, 0, 0).to_zoned(self.tz()).ok()
    }

    fn month_reset(&self, year: i16, month: i8) -> Option<Zoned> {
        let first = Date::new(year, month, 1).ok()?;
        let day = (self.month_day as i8).min(first.days_in_month());
        self.at(Date::new(year, month, day).ok()?)
    }

    /// The current period `[start, end)` in epoch ms.
    pub fn period_at(&self, now_ms: i64) -> (i64, i64) {
        let now = Timestamp::from_millisecond(now_ms).unwrap_or(Timestamp::UNIX_EPOCH).to_zoned(self.tz());
        let today = now.date();
        let ms = |z: &Zoned| z.timestamp().as_millisecond();
        let found = (|| -> Option<(i64, i64)> {
            match self.period.as_str() {
                "daily" => {
                    let mut start = self.at(today)?;
                    if start > now {
                        start = self.at(today.yesterday().ok()?)?;
                    }
                    let end = self.at(start.date().tomorrow().ok()?)?;
                    Some((ms(&start), ms(&end)))
                }
                "weekly" => {
                    let back = (today.weekday().to_monday_one_offset() as i64 - self.weekday as i64).rem_euclid(7);
                    let mut day = today.checked_sub(back.days()).ok()?;
                    if self.at(day)? > now {
                        day = day.checked_sub(7.days()).ok()?;
                    }
                    Some((ms(&self.at(day)?), ms(&self.at(day.checked_add(7.days()).ok()?)?)))
                }
                _ => {
                    let mut month = today.first_of_month();
                    if self.month_reset(month.year(), month.month())? > now {
                        month = month.checked_sub(1.month()).ok()?;
                    }
                    let next = month.checked_add(1.month()).ok()?;
                    Some((ms(&self.month_reset(month.year(), month.month())?), ms(&self.month_reset(next.year(), next.month())?)))
                }
            }
        })();
        found.unwrap_or((now_ms - 30 * 86_400_000, now_ms + 86_400_000))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Limits {
    pub workspace_micros: Option<i64>,
    pub person_default_micros: Option<i64>,
    pub automation_default_micros: Option<i64>,
    #[serde(default)]
    pub reset: Reset,
}

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_limit_overrides (
           scope TEXT NOT NULL,
           subject_id TEXT NOT NULL,
           limit_micros INTEGER,
           PRIMARY KEY (scope, subject_id)
         );",
    )
}

pub fn load(conn: &Connection) -> Limits {
    crate::ai::catalog::setting(conn, "limits").ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(conn: &Connection, l: &Limits) -> rusqlite::Result<()> {
    crate::ai::catalog::set_setting(conn, "limits", &serde_json::to_string(l).unwrap_or_default())
}

/// Apply a partial change (`PUT /api/ai/limits`): each key present replaces its value, `null`
/// meaning no limit.
pub fn apply(mut l: Limits, body: &Json) -> Result<Limits, String> {
    let money = |k: &str| -> Result<Option<Option<i64>>, String> {
        match body.get(k) {
            None => Ok(None),
            Some(Json::Null) => Ok(Some(None)),
            Some(v) => v.as_i64().filter(|n| *n >= 0).map(|n| Some(Some(n))).ok_or(format!("{k} must be a whole number of micro-dollars or null")),
        }
    };
    if let Some(v) = money("workspace_micros")? {
        l.workspace_micros = v;
    }
    if let Some(v) = money("person_default_micros")? {
        l.person_default_micros = v;
    }
    if let Some(v) = money("automation_default_micros")? {
        l.automation_default_micros = v;
    }
    if let Some(r) = body.get("reset") {
        let mut merged = serde_json::to_value(&l.reset).unwrap_or_default();
        if let (Some(m), Some(patch)) = (merged.as_object_mut(), r.as_object()) {
            for (k, v) in patch {
                m.insert(k.clone(), v.clone());
            }
        }
        let reset: Reset = serde_json::from_value(merged).map_err(|e| format!("reset: {e}"))?;
        reset.validate()?;
        l.reset = reset;
    }
    Ok(l)
}

/// The override for one person or automation: `Some(None)` is an explicit "no limit".
pub fn override_for(conn: &Connection, scope: &str, subject: &str) -> rusqlite::Result<Option<Option<i64>>> {
    conn.query_row("SELECT limit_micros FROM ai_limit_overrides WHERE scope = ?1 AND subject_id = ?2", params![scope, subject], |r| r.get(0)).optional()
}

/// Set (or, with `clear`, remove) the override of many subjects at once: the subjects whose
/// override actually changed (an override already at `limit`, or a clear of none, is not).
pub fn set_overrides(conn: &Connection, scope: &str, ids: &[String], limit: Option<i64>, clear: bool) -> rusqlite::Result<Vec<String>> {
    let mut changed = vec![];
    for id in ids {
        let n = if clear {
            conn.execute("DELETE FROM ai_limit_overrides WHERE scope = ?1 AND subject_id = ?2", params![scope, id])?
        } else if override_for(conn, scope, id)? == Some(limit) {
            0
        } else {
            conn.execute(
                "INSERT INTO ai_limit_overrides (scope, subject_id, limit_micros) VALUES (?1, ?2, ?3) ON CONFLICT(scope, subject_id) DO UPDATE SET limit_micros = excluded.limit_micros",
                params![scope, id, limit],
            )?
        };
        if n > 0 && !changed.contains(id) {
            changed.push(id.clone());
        }
    }
    Ok(changed)
}

pub fn effective(conn: &Connection, l: &Limits, scope: &str, subject: &str) -> rusqlite::Result<Option<i64>> {
    Ok(match override_for(conn, scope, subject)? {
        Some(v) => v,
        None if scope == "person" => l.person_default_micros,
        None => l.automation_default_micros,
    })
}

/// Settled spend since `start` for the workspace, one person's own work, or one automation.
pub fn spent(conn: &Connection, start_ms: i64, scope: &str, subject: Option<&str>) -> rusqlite::Result<i64> {
    spend(conn, start_ms, scope, subject, None)
}

/// `spent`, plus the reservations of calls still running (made after `reserved_since`).
fn spend(conn: &Connection, start_ms: i64, scope: &str, subject: Option<&str>, reserved_since: Option<i64>) -> rusqlite::Result<i64> {
    let (cond, arg) = match scope {
        "person" => ("AND automation_id IS NULL AND user_id = ?2", subject),
        "automation" => ("AND automation_id = ?2", subject),
        _ => ("AND ?2 IS NULL", None),
    };
    conn.query_row(
        &format!("SELECT COALESCE(SUM(cost_micros), 0) FROM ai_usage WHERE created_ms >= ?1 AND (pending = 0 OR (?3 IS NOT NULL AND created_ms >= ?3)) {cond}"),
        params![start_ms, arg, reserved_since],
        |r| r.get(0),
    )
}

/// Why new work is refused.
#[derive(Clone, Debug, PartialEq)]
pub struct Blocked {
    pub scope: String,
    pub subject: Option<String>,
    /// The person's or automation's name, for people who see someone else's block.
    pub subject_name: Option<String>,
    pub limit_micros: i64,
    pub spent_micros: i64,
    pub resets_at: String,
}

impl Blocked {
    /// What `viewer` reads: "Your …" only when it is their own limit; anyone else (an admin
    /// looking at someone's session) gets the neutral wording naming the scope.
    pub fn message_for(&self, viewer: Option<&str>) -> String {
        let rest = "New agent work waits until the limit is raised or it resets; then reply or run it again.";
        let own = self.scope == "person" && viewer.is_some() && viewer == self.subject.as_deref();
        if own {
            return format!("Your AI spend limit is reached. {rest}");
        }
        let whose = match self.scope.as_str() {
            "workspace" => "the workspace".to_string(),
            "person" => self.subject_name.clone().unwrap_or_else(|| "this person".into()),
            _ => self.subject_name.clone().map(|n| format!("the automation {n}")).unwrap_or_else(|| "this automation".into()),
        };
        format!("The AI spend limit for {whose} is reached. {rest}")
    }

    /// As `viewer` sees it (`None`: the neutral wording, which is what sessions store).
    pub fn json_for(&self, viewer: Option<&str>) -> Json {
        json!({
            "code": "spend_limit_reached", "scope": self.scope, "subject": self.subject, "subject_name": self.subject_name,
            "limit_micros": self.limit_micros, "spent_micros": self.spent_micros, "resets_at": self.resets_at,
            "message": self.message_for(viewer),
        })
    }

    pub fn json(&self) -> Json {
        self.json_for(None)
    }

    /// Read back what `json` stored.
    pub fn from_json(v: &Json) -> Option<Blocked> {
        Some(Blocked {
            scope: v["scope"].as_str()?.to_string(),
            subject: v["subject"].as_str().map(str::to_string),
            subject_name: v["subject_name"].as_str().map(str::to_string),
            limit_micros: v["limit_micros"].as_i64().unwrap_or(0),
            spent_micros: v["spent_micros"].as_i64().unwrap_or(0),
            resets_at: v["resets_at"].as_str().unwrap_or_default().to_string(),
        })
    }
}

/// Check every scope that applies to work by `user` (or by `automation`).
pub fn check(conn: &Connection, now_ms: i64, user: &str, automation: Option<&str>) -> rusqlite::Result<Result<(), Blocked>> {
    let l = load(conn);
    let (start, end) = l.reset.period_at(now_ms);
    let resets_at = crate::time::format_ts(end);
    let mut scopes: Vec<(&str, Option<&str>, Option<i64>)> = vec![("workspace", None, l.workspace_micros)];
    match automation {
        Some(a) => scopes.push(("automation", Some(a), effective(conn, &l, "automation", a)?)),
        None => scopes.push(("person", Some(user), effective(conn, &l, "person", user)?)),
    }
    let live = now_ms - crate::ai::usage::RESERVATION_TTL_MS;
    for (scope, subject, limit) in scopes {
        let Some(limit) = limit else { continue };
        // Calls still running count with their reservation, so parallel calls can't all pass.
        let spent = spend(conn, start, scope, subject, Some(live))?;
        if spent >= limit {
            let subject_name: Option<String> = match (scope, subject) {
                ("person", Some(u)) => conn.query_row("SELECT name FROM users WHERE id = ?1", [u], |r| r.get(0)).optional()?,
                ("automation", Some(a)) => conn
                    .query_row("SELECT automation_name FROM ai_usage WHERE automation_id = ?1 AND automation_name IS NOT NULL ORDER BY created_ms DESC LIMIT 1", [a], |r| r.get(0))
                    .optional()?,
                _ => None,
            };
            return Ok(Err(Blocked { scope: scope.into(), subject: subject.map(str::to_string), subject_name, limit_micros: limit, spent_micros: spent, resets_at }));
        }
    }
    Ok(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(s: &str) -> i64 {
        crate::time::parse_ts(s).unwrap()
    }
    fn fmt(p: (i64, i64)) -> (String, String) {
        (crate::time::format_ts(p.0), crate::time::format_ts(p.1))
    }

    #[test]
    fn periods_follow_the_schedule_and_time_zone() {
        let monthly = Reset { period: "monthly".into(), time: "09:00".into(), weekday: 1, month_day: 31, time_zone: "UTC".into() };
        // 2026-12-08: the last reset was 30 Nov 09:00 (November has 30 days), the next 31 Dec.
        assert_eq!(fmt(monthly.period_at(ts("2026-12-08T12:00:00.000Z"))), ("2026-11-30T09:00:00.000Z".into(), "2026-12-31T09:00:00.000Z".into()));
        let weekly = Reset { period: "weekly".into(), time: "08:30".into(), weekday: 1, month_day: 1, time_zone: "Europe/Zurich".into() };
        // Tue 2026-12-08 in Zurich (UTC+1): Monday 7 Dec 08:30 local = 07:30Z.
        assert_eq!(fmt(weekly.period_at(ts("2026-12-08T12:00:00.000Z"))), ("2026-12-07T07:30:00.000Z".into(), "2026-12-14T07:30:00.000Z".into()));
        // Monday before 08:30 local still belongs to the previous week.
        assert_eq!(fmt(weekly.period_at(ts("2026-12-07T07:00:00.000Z"))).0, "2026-11-30T07:30:00.000Z");
        let daily = Reset { period: "daily".into(), time: "00:00".into(), weekday: 1, month_day: 1, time_zone: "America/New_York".into() };
        assert_eq!(fmt(daily.period_at(ts("2026-12-08T03:00:00.000Z"))), ("2026-12-07T05:00:00.000Z".into(), "2026-12-08T05:00:00.000Z".into()));
    }

    #[test]
    fn partial_changes_validate() {
        let l = apply(Limits::default(), &json!({"workspace_micros": 5_000_000, "reset": {"period": "weekly", "weekday": 5}})).unwrap();
        assert_eq!(l.workspace_micros, Some(5_000_000));
        assert_eq!((l.reset.period.as_str(), l.reset.weekday, l.reset.time.as_str()), ("weekly", 5, "00:00"));
        assert_eq!(apply(l.clone(), &json!({"workspace_micros": null})).unwrap().workspace_micros, None);
        assert!(apply(l.clone(), &json!({"reset": {"time_zone": "Mars/Olympus"}})).is_err());
        assert!(apply(l.clone(), &json!({"reset": {"time": "25:00"}})).is_err());
        assert!(apply(l, &json!({"person_default_micros": -1})).is_err());
    }
}
