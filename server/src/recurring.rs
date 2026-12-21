//! Recurring issues (`recurring_issues`): an issue template that the server files again on a
//! cadence. A child module of `store` (declared there).
//!
//! - The cadence is every `every` days, weeks, months or years from `starts_on`. Dates are
//!   counted from `starts_on` each time, so a monthly series that starts on the 31st files on
//!   the last day of shorter months without drifting.
//! - `next_on` (server-owned) is the next date an issue is filed: the first date from today on
//!   when the series is created, rescheduled or resumed. The tick files one issue on that date
//!   (in the team's time zone) as the series' creator, then moves `next_on` past today, so a
//!   long pause or outage never files a backlog of copies.
//! - Each issue gets the series' title, description, priority, assignee, labels, estimate,
//!   project and status, `recurring_id`, and, with `due_in_days`, a due date that many days
//!   after its date. It joins whichever of the team's cycles covers that due date (CYC-24).
//! - `source_issue_id` names an issue converted into a series: it is the first of the series.

use super::lifecycle::{SYSTEM_USER, apply_as, system_user};
use super::{Ctx, Mutation, MutationError, fail, friendly_db_error, record, str_field};
use crate::cycles::{local_date, midnight, zone};
use crate::schema;
use crate::time::format_ts;
use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

pub const UNITS: &[&str] = &["day", "week", "month", "year"];

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS recurring_issues (
            id TEXT PRIMARY KEY,
            team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
            title TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            priority INTEGER NOT NULL DEFAULT 0,
            assignee_id TEXT,
            state_id TEXT,
            label_ids TEXT NOT NULL DEFAULT '[]',
            estimate INTEGER,
            project_id TEXT,
            starts_on TEXT NOT NULL,
            every INTEGER NOT NULL DEFAULT 1,
            unit TEXT NOT NULL DEFAULT 'week',
            due_in_days INTEGER,
            paused INTEGER NOT NULL DEFAULT 0,
            source_issue_id TEXT,
            next_on TEXT,
            last_issue_id TEXT,
            spawned_count INTEGER NOT NULL DEFAULT 0,
            creator_id TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS recurring_issues_next ON recurring_issues(next_on) WHERE paused = 0;",
    )
}

/// The `k`-th date of a series (`k = 0` is `start`).
pub fn occurrence(start: Date, every: i64, unit: &str, k: i64) -> Date {
    let n = every * k;
    let span = match unit {
        "day" => n.days(),
        "week" => (n * 7).days(),
        "month" => n.months(),
        _ => n.years(),
    };
    start.checked_add(span).unwrap_or(start)
}

/// The first date of the series on or after `from`.
pub fn first_from(start: Date, every: i64, unit: &str, from: Date) -> Date {
    let mut k = 0;
    loop {
        let d = occurrence(start, every, unit, k);
        if d >= from || k > 100_000 {
            return d;
        }
        k += 1;
    }
}

fn parse_date(s: &str) -> Option<Date> {
    if !crate::time::is_date(s) {
        return None;
    }
    s.parse().ok()
}

fn today(tx: &Connection, team: &str, now_ms: i64) -> rusqlite::Result<Date> {
    let tz: Option<String> = tx.query_row("SELECT timezone FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional()?;
    Ok(local_date(now_ms, &zone(tz.as_deref().unwrap_or("UTC"))))
}

/// Create and update checks; fills in the defaults and the server-owned fields.
pub(super) fn before_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let get = |k: &str| data.get(k).or_else(|| before.and_then(|b| b.get(k))).cloned().unwrap_or(Json::Null);
    if before.is_some() && data.contains_key("team_id") && data["team_id"] != before.map_or(Json::Null, |b| b["team_id"].clone()) {
        return fail(m, "a recurring issue cannot move to another team");
    }
    let team = get("team_id").as_str().unwrap_or_default().to_string();
    if str_field(data, "title").is_some_and(|t| t.trim().is_empty()) {
        return fail(m, "a recurring issue needs a title");
    }
    let unit = get("unit").as_str().unwrap_or("week").to_string();
    if !UNITS.contains(&unit.as_str()) {
        return fail(m, format!("unit must be one of {}", UNITS.join(", ")));
    }
    let every = if get("every").is_null() { 1 } else { get("every").as_i64().unwrap_or(0) };
    if !(1..=365).contains(&every) {
        return fail(m, "every must be between 1 and 365");
    }
    let Some(start) = get("starts_on").as_str().and_then(parse_date) else { return fail(m, "starts_on must be a date (YYYY-MM-DD)") };
    if let Some(d) = data.get("due_in_days")
        && !d.is_null()
        && !d.as_i64().is_some_and(|n| (0..=365).contains(&n))
    {
        return fail(m, "due_in_days must be between 0 and 365");
    }
    if let Some(p) = data.get("priority")
        && !p.as_i64().is_some_and(|p| (0..=4).contains(&p))
    {
        return fail(m, "priority must be 0-4");
    }
    if let Some(state) = str_field(data, "state_id") {
        let t: Option<String> = tx.query_row("SELECT team_id FROM workflow_states WHERE id = ?1", [state], |r| r.get(0)).optional().map_err(db(m))?;
        if t.as_deref() != Some(team.as_str()) {
            return fail(m, "state does not belong to this team");
        }
    }
    check_refs(tx, m, &team, data)?;
    if before.is_none() {
        data.insert("every".into(), json!(every));
        data.insert("unit".into(), json!(unit));
        data.insert("creator_id".into(), json!(ctx.actor_id));
        data.insert("created_at".into(), json!(ctx.ts));
        if let Some(src) = str_field(data, "source_issue_id").map(str::to_string) {
            let t: Option<String> = tx.query_row("SELECT team_id FROM issues WHERE id = ?1", [&src], |r| r.get(0)).optional().map_err(db(m))?;
            if t.as_deref() != Some(team.as_str()) {
                return fail(m, "the issue to make recurring must be in the same team");
            }
            tx.execute("UPDATE issues SET recurring_id = ?1 WHERE id = ?2", params![m.id, src]).map_err(db(m))?;
            record(tx, ctx, &schema::ISSUES, &src, m.mutation_id.as_deref()).map_err(db(m))?;
            data.insert("last_issue_id".into(), json!(src));
        }
    } else if data.contains_key("source_issue_id") {
        return fail(m, "source_issue_id is set when the series is created");
    }
    // Created, rescheduled or resumed: the next date is the first one from today on.
    let resumed = before.is_some_and(|b| b["paused"].as_bool() == Some(true)) && data.get("paused").and_then(Json::as_bool) == Some(false);
    let rescheduled = ["starts_on", "every", "unit"].iter().any(|k| data.contains_key(*k));
    if before.is_none() || resumed || rescheduled {
        let today = today(tx, &team, ctx.now_ms).map_err(db(m))?;
        data.insert("next_on".into(), json!(first_from(start, every, &unit, today).to_string()));
    }
    data.insert("updated_at".into(), json!(ctx.ts));
    Ok(())
}

/// The series' assignee, labels and project, checked when written (not only when an issue is
/// filed): an active person who can work in the team, labels usable in the team, and a live
/// project that includes the team.
fn check_refs(tx: &Transaction<'_>, m: &Mutation, team: &str, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if let Some(assignee) = str_field(data, "assignee_id") {
        let person: Option<(String, bool)> =
            tx.query_row("SELECT kind, active FROM users WHERE id = ?1", [assignee], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db(m))?;
        if !person.as_ref().is_some_and(|(kind, active)| kind == "person" && *active) {
            return fail(m, "the assignee must be an active workspace member");
        }
        let private = crate::access::team_is_private(tx, team).map_err(db(m))?;
        let sees = crate::access::Access::for_user(tx, assignee).map_err(db(m))?.sees_team(team);
        if !sees || (private && !crate::access::is_team_member(tx, team, assignee).map_err(db(m))?) {
            return fail(m, "the assignee cannot work in this team");
        }
    }
    match data.get("label_ids") {
        None => {}
        Some(Json::Null) => {
            data.insert("label_ids".into(), json!([]));
        }
        Some(Json::Array(list)) => {
            let mut clean: Vec<String> = vec![];
            for l in list {
                let Some(id) = l.as_str() else { return fail(m, "label_ids must be a list of label ids") };
                let row: Option<(Option<String>, String, bool, Option<String>)> = tx
                    .query_row("SELECT team_id, name, is_group, archived_at FROM labels WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                    .optional()
                    .map_err(db(m))?;
                let Some((label_team, name, group, archived)) = row else { return fail(m, format!("label '{id}' does not exist")) };
                if label_team.as_deref().is_some_and(|t| t != team && !crate::subteams::is_self_or_ancestor(tx, t, team).unwrap_or(false)) {
                    return fail(m, "a label of another team cannot be applied to this team's issues");
                }
                if group {
                    return fail(m, format!("\"{name}\" is a label group; pick one of its labels"));
                }
                if archived.is_some() {
                    return fail(m, format!("\"{name}\" is archived and cannot be applied"));
                }
                if !clean.iter().any(|c| c == id) {
                    clean.push(id.to_string());
                }
            }
            data.insert("label_ids".into(), json!(clean));
        }
        Some(_) => return fail(m, "label_ids must be a list of label ids"),
    }
    if let Some(project) = str_field(data, "project_id") {
        let row: Option<(String, Option<String>)> =
            tx.query_row("SELECT team_ids, deleted_at FROM projects WHERE id = ?1", [project], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db(m))?;
        let Some((teams, deleted)) = row else { return fail(m, "project does not exist") };
        if deleted.is_some() {
            return fail(m, "that project was deleted; restore it first");
        }
        let teams: Vec<String> = serde_json::from_str(&teams).unwrap_or_default();
        if !teams.iter().any(|t| t == team) {
            return fail(m, "the project does not include this team");
        }
    }
    Ok(())
}

struct Series {
    id: String,
    team: String,
    row: Json,
    start: Date,
    every: i64,
    unit: String,
    next: Date,
}

/// Server tick: file the issues whose date has come.
pub(crate) fn tick(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let ids: Vec<String> = tx
        .prepare(
            "SELECT r.id FROM recurring_issues r JOIN teams t ON t.id = r.team_id
             WHERE r.paused = 0 AND r.next_on IS NOT NULL AND t.retired_at IS NULL AND t.deleted_at IS NULL ORDER BY r.next_on, r.id",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in ids {
        let Some(row) = super::read_row(tx, &schema::RECURRING_ISSUES, &id)? else { continue };
        let s = |k: &str| row[k].as_str().unwrap_or_default().to_string();
        let (Some(start), Some(next)) = (parse_date(&s("starts_on")), parse_date(&s("next_on"))) else { continue };
        let series = Series { id: id.clone(), team: s("team_id"), start, every: row["every"].as_i64().unwrap_or(1).max(1), unit: s("unit"), next, row: row.clone() };
        let today = today(tx, &series.team, ctx.now_ms)?;
        if series.next > today {
            continue;
        }
        // The latest date that has come (one issue, however many dates were missed).
        let mut k = 0;
        let mut date = series.next;
        loop {
            let d = occurrence(series.start, series.every, &series.unit, k);
            if d > today || k > 100_000 {
                break;
            }
            if d >= series.next {
                date = d;
            }
            k += 1;
        }
        let following = first_from(series.start, series.every, &series.unit, today.checked_add(1.day()).unwrap_or(today));
        let issue = spawn(tx, ctx, &series, date)?;
        tx.execute(
            "UPDATE recurring_issues SET next_on = ?2, last_issue_id = COALESCE(?3, last_issue_id), spawned_count = spawned_count + ?4, updated_at = ?5 WHERE id = ?1",
            params![series.id, following.to_string(), issue, i64::from(issue.is_some()), ctx.ts],
        )?;
        record(tx, ctx, &schema::RECURRING_ISSUES, &series.id, None)?;
    }
    Ok(())
}

/// File one issue of `series` for `date`. Returns its id, or `None` when even a plain copy was
/// refused (the series is then retried on its next date).
fn spawn(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, series: &Series, date: Date) -> rusqlite::Result<Option<String>> {
    let r = &series.row;
    let team = series.team.as_str();
    let tz: String = tx.query_row("SELECT timezone FROM teams WHERE id = ?1", [team], |r| r.get(0))?;
    let creator = r["creator_id"].as_str().unwrap_or_default();
    let person: bool = tx
        .query_row("SELECT kind = 'person' AND active = 1 FROM users WHERE id = ?1", [creator], |r| r.get(0))
        .optional()?
        .unwrap_or(false);
    let actor = if person {
        creator.to_string()
    } else {
        system_user(tx, ctx)?;
        SYSTEM_USER.to_string()
    };
    let mut data = Map::new();
    data.insert("team_id".into(), json!(team));
    data.insert("title".into(), r["title"].clone());
    data.insert("description".into(), r["description"].clone());
    let due = r["due_in_days"].as_i64().and_then(|n| date.checked_add(n.days()).ok());
    if let Some(due) = due {
        data.insert("due_date".into(), json!(due.to_string()));
        let at = format_ts(midnight(due, &zone(&tz)));
        let cycle: Option<String> = tx
            .query_row(
                "SELECT id FROM cycles WHERE team_id = ?1 AND completed_at IS NULL AND archived_at IS NULL AND starts_at <= ?2 AND ends_at > ?2 ORDER BY number LIMIT 1",
                params![team, at],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(c) = cycle {
            data.insert("cycle_id".into(), json!(c));
        }
    }
    let plain = data.clone();
    for k in ["priority", "assignee_id", "label_ids", "estimate", "state_id"] {
        if !r[k].is_null() {
            data.insert(k.into(), r[k].clone());
        }
    }
    if let Some(p) = r["project_id"].as_str() {
        let live: bool = tx.query_row("SELECT deleted_at IS NULL FROM projects WHERE id = ?1", [p], |r| r.get(0)).optional()?.unwrap_or(false);
        if live {
            data.insert("project_id".into(), json!(p));
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    let mut made = false;
    for attempt in [data, plain] {
        let m = Mutation { mutation_id: None, entity: "issues".into(), id: id.clone(), kind: "create".into(), data: attempt };
        if apply_as(tx, ctx, &actor, Some("recurring"), &m)? {
            made = true;
            break;
        }
    }
    if !made {
        return Ok(None);
    }
    tx.execute("UPDATE issues SET recurring_id = ?1 WHERE id = ?2", params![series.id, id])?;
    let mut inner = Ctx::new(&actor, Some("recurring"), ctx.now_ms);
    record(tx, &mut inner, &schema::ISSUES, &id, None)?;
    ctx.ops.append(&mut inner.ops);
    Ok(Some(id))
}
