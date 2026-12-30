//! Cycles: generating upcoming ones, rescheduling, rolling unfinished issues over when one
//! ends, auto-adding issues, and the daily progress series (`cycle_snapshots`).
//!
//! Boundaries are midnight in the team's time zone (`teams.timezone`, an IANA name; unknown
//! names fall back to UTC). A cycle runs N×7 calendar days, so a boundary stays at local
//! midnight across daylight-saving changes. Cycles start on the team's start day, no earlier
//! than its first start date (`cycle_first_start`), and a cooldown of whole weeks may follow each.

use crate::schema;
use crate::store::{Ctx, Mutation, MutationError, delete_cascading, fail, record};
use crate::time::format_ts;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

/// State types whose issues stay in a cycle when it ends.
const STAYS: &str = "'backlog','triage','completed','canceled'";

/// What a batch of mutations asked the cycle machinery to do once every mutation applied.
#[derive(Default)]
pub(crate) struct Pending {
    /// Teams whose timing settings changed: re-time their upcoming cycles.
    pub retime: Vec<String>,
    /// A cycle was ended or started early: run the rollover now.
    pub rollover: bool,
    /// Late completions credited to a closed cycle, or taken back on reopening.
    pub credit: Vec<Credit>,
    /// Teams that switched on auto-add for started issues, and what to do with the started
    /// issues that have no cycle yet ("backlog" or "cycle").
    pub existing: Vec<(String, String)>,
}

/// A late credit (or its reversal) for one issue: how the cycle's frozen final numbers change
/// and what `cycle_close_issues` records.
pub(crate) struct Credit {
    cycle: String,
    issue: String,
    /// (scope, started, completed) added to the frozen final snapshot.
    deltas: (f64, f64, f64),
    /// None: taking a credit back. Some: the issue's close-time row (state type, weight, next
    /// cycle, stamp), written with the deltas.
    row: Option<(Option<String>, f64, Option<String>, Option<String>)>,
}

/// Server-only bookkeeping for late credit (CYC-15), kept out of the synced schema:
/// `cycle_close_issues` has one row per issue that rolled over out of a closing cycle (its state
/// type and weight at close, the cycle it moved into and its `cycle_added_at` stamp there), plus
/// one per loose issue auto-added to an ended cycle because it was finished (`state_type` NULL).
/// `credited_at` and the deltas say whether, and how, the issue's late completion changed the
/// cycle's frozen numbers, so reopening it can take exactly that back.
pub fn migrate(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS cycle_close_issues (
           cycle_id TEXT NOT NULL REFERENCES cycles(id) ON DELETE CASCADE,
           issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
           state_type TEXT,
           weight REAL NOT NULL DEFAULT 0,
           next_cycle_id TEXT,
           added_at TEXT,
           credited_at TEXT,
           d_scope REAL NOT NULL DEFAULT 0,
           d_started REAL NOT NULL DEFAULT 0,
           d_completed REAL NOT NULL DEFAULT 0,
           PRIMARY KEY (cycle_id, issue_id)
         );",
    )?;
    // Teams from before `cycles_off`: off now but on once means that someone switched them off.
    conn.execute(
        "UPDATE teams SET cycles_off = cycles_enabled = 0 AND (EXISTS(SELECT 1 FROM cycles c WHERE c.team_id = teams.id)
           OR EXISTS(SELECT 1 FROM ops o WHERE o.entity = 'teams' AND o.entity_id = teams.id AND json_extract(o.data, '$.cycles_enabled') = 1))
         WHERE cycles_off IS NULL",
        [],
    )?;
    Ok(())
}

/// An issue's row in `cycle_close_issues`.
struct Closing {
    state_type: Option<String>,
    weight: f64,
    next_cycle: Option<String>,
    added_at: Option<String>,
    credited: bool,
    deltas: (f64, f64, f64),
}

fn closing(tx: &rusqlite::Connection, cycle: &str, issue: &str) -> rusqlite::Result<Option<Closing>> {
    tx.query_row(
        "SELECT state_type, weight, next_cycle_id, added_at, credited_at IS NOT NULL, d_scope, d_started, d_completed FROM cycle_close_issues WHERE cycle_id = ?1 AND issue_id = ?2",
        [cycle, issue],
        |r| {
            Ok(Closing {
                state_type: r.get(0)?,
                weight: r.get(1)?,
                next_cycle: r.get(2)?,
                added_at: r.get(3)?,
                credited: r.get(4)?,
                deltas: (r.get(5)?, r.get(6)?, r.get(7)?),
            })
        },
    )
    .optional()
}

// ---- time ---------------------------------------------------------------------------------

/// The time zone for an IANA name, or UTC when the name is unknown.
pub fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap_or(TimeZone::UTC)
}

/// The calendar date in `tz` at epoch milliseconds `ms`.
pub fn local_date(ms: i64, tz: &TimeZone) -> Date {
    Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH).to_zoned(tz.clone()).date()
}

/// Epoch milliseconds of midnight starting `d` in `tz` (the first instant of the day when a
/// time-zone change skips midnight).
pub fn midnight(d: Date, tz: &TimeZone) -> i64 {
    d.to_zoned(tz.clone()).map(|z| z.timestamp().as_millisecond()).unwrap_or(0)
}

fn add_days(d: Date, n: i64) -> Date {
    d.checked_add(n.days()).unwrap_or(d)
}

/// 0 = Sunday … 6 = Saturday.
fn weekday(d: Date) -> i64 {
    i64::from(d.weekday().to_sunday_zero_offset())
}

fn on_or_after(d: Date, wd: i64) -> Date {
    add_days(d, (wd - weekday(d)).rem_euclid(7))
}

fn on_or_before(d: Date, wd: i64) -> Date {
    add_days(d, -(weekday(d) - wd).rem_euclid(7))
}

fn ms(s: &str) -> i64 {
    crate::time::parse_ts(s).unwrap_or(0)
}

// ---- team settings and cycle rows --------------------------------------------------------

pub(crate) struct Team {
    pub enabled: bool,
    pub weeks: i64,
    pub start_day: i64,
    pub cooldown: i64,
    pub upcoming: i64,
    pub first_start: Option<Date>,
    pub tz: TimeZone,
    pub auto_started: bool,
    pub auto_completed: bool,
    pub late_credit: bool,
    pub estimates: bool,
    pub blank_as_one: bool,
}

impl Team {
    pub(crate) fn load(tx: &rusqlite::Connection, id: &str) -> rusqlite::Result<Option<Team>> {
        tx.query_row(
            "SELECT cycles_enabled, cycle_duration_weeks, cycle_start_day, cycle_cooldown_weeks, upcoming_cycle_count, cycle_first_start, timezone, \
             cycle_auto_add_started, cycle_auto_add_completed, cycle_late_credit, estimates_enabled, estimate_blank_as_one FROM teams WHERE id = ?1",
            [id],
            |r| {
                let first: Option<String> = r.get(5)?;
                let tz: String = r.get(6)?;
                Ok(Team {
                    enabled: r.get::<_, i64>(0)? != 0,
                    weeks: r.get::<_, i64>(1)?.clamp(1, 8),
                    start_day: r.get::<_, i64>(2)?.rem_euclid(7),
                    cooldown: r.get::<_, i64>(3)?.max(0),
                    upcoming: r.get::<_, i64>(4)?.clamp(1, 15),
                    first_start: first.and_then(|f| f.parse::<Date>().ok()),
                    tz: zone(&tz),
                    auto_started: r.get::<_, i64>(7)? != 0,
                    auto_completed: r.get::<_, i64>(8)? != 0,
                    late_credit: r.get::<_, i64>(9)? != 0,
                    estimates: r.get::<_, i64>(10)? != 0,
                    blank_as_one: r.get::<_, i64>(11)? != 0,
                })
            },
        )
        .optional()
    }

    /// The first cycle start on or after `d`: the team's start day, no earlier than its first
    /// start date.
    fn start_from(&self, d: Date) -> Date {
        let d = on_or_after(d, self.start_day);
        match self.first_start.map(|f| on_or_after(f, self.start_day)) {
            Some(f) if f > d => f,
            _ => d,
        }
    }

    /// Where the next cycle starts after one that ends at `end_ms`: after the cooldown, on the
    /// start day.
    fn after(&self, end_ms: i64) -> Date {
        self.start_from(add_days(local_date(end_ms, &self.tz), self.cooldown * 7))
    }

    fn end_of(&self, start: Date) -> Date {
        add_days(start, self.weeks * 7)
    }

    /// An issue's weight in progress numbers (the scope rule in `metrics`).
    fn weight(&self, estimate: Option<i64>) -> f64 {
        if self.estimates { estimate.unwrap_or(if self.blank_as_one { 1 } else { 0 }) as f64 } else { 1.0 }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CycleRow {
    pub id: String,
    pub number: i64,
    pub start: i64,
    pub end: i64,
    pub completed: bool,
    pub archived: bool,
}

impl CycleRow {
    fn scheduled(&self) -> bool {
        !self.completed && !self.archived
    }
}

pub(crate) fn team_cycles(tx: &rusqlite::Connection, team: &str) -> rusqlite::Result<Vec<CycleRow>> {
    let mut stmt = tx.prepare("SELECT id, number, starts_at, ends_at, completed_at, archived_at FROM cycles WHERE team_id = ?1 ORDER BY number")?;
    let rows = stmt.query_map([team], |r| {
        Ok(CycleRow {
            id: r.get(0)?,
            number: r.get(1)?,
            start: ms(&r.get::<_, String>(2)?),
            end: ms(&r.get::<_, String>(3)?),
            completed: r.get::<_, Option<String>>(4)?.is_some(),
            archived: r.get::<_, Option<String>>(5)?.is_some(),
        })
    })?;
    rows.collect()
}

/// The cycle running at `now`, if any.
fn running(cycles: &[CycleRow], now: i64) -> Option<&CycleRow> {
    cycles.iter().find(|c| c.scheduled() && c.start <= now && now < c.end)
}

/// The first cycle that has not started yet.
fn next_upcoming(cycles: &[CycleRow], now: i64) -> Option<&CycleRow> {
    cycles.iter().filter(|c| c.scheduled() && c.start > now).min_by_key(|c| (c.start, c.number))
}

/// The most recently ended (completed) cycle, when no cycle is running.
fn just_ended(cycles: &[CycleRow], now: i64) -> Option<&CycleRow> {
    if running(cycles, now).is_some() {
        return None;
    }
    cycles.iter().filter(|c| c.completed && c.end <= now).max_by_key(|c| (c.end, c.number)).filter(|c| !c.archived)
}

fn set_dates(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, id: &str, start: i64, end: i64) -> rusqlite::Result<()> {
    let n = tx.execute(
        "UPDATE cycles SET starts_at = ?1, ends_at = ?2 WHERE id = ?3 AND (starts_at != ?1 OR ends_at != ?2)",
        params![format_ts(start), format_ts(end), id],
    )?;
    if n > 0 {
        record(tx, ctx, &schema::CYCLES, id, None)?;
    }
    Ok(())
}

// ---- generation -------------------------------------------------------------------------

/// Generate missing cycles for every team with cycles on, roll over ended cycles, and record
/// today's progress of every running cycle.
pub(crate) fn tick(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare("SELECT id FROM teams WHERE cycles_enabled = 1 AND retired_at IS NULL AND deleted_at IS NULL")?;
    let teams: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    drop(stmt);
    for team in &teams {
        ensure_cycles(tx, ctx, team)?;
    }
    align_sub_teams(tx, ctx, &teams)?;
    rollover(tx, ctx)?;
    record_snapshots(tx, ctx, None)
}

// ---- sub-teams (CYC-22) ---------------------------------------------------------------------

/// The team's parent, when the parent runs cycles: a sub-team follows that schedule.
fn cycle_parent(tx: &rusqlite::Connection, team: &str) -> rusqlite::Result<Option<String>> {
    let Some(p) = crate::subteams::parent_of(tx, team)? else { return Ok(None) };
    let on: bool = tx.query_row("SELECT cycles_enabled = 1 FROM teams WHERE id = ?1", [&p], |r| r.get(0)).optional()?.unwrap_or(false);
    Ok(on.then_some(p))
}

/// Align the cycles of every sub-team among `teams` (and below them) with its parent's,
/// parents first. Returns whether a cycle now ends at or before now (a rollover is due).
fn align_sub_teams(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, teams: &[String]) -> rusqlite::Result<bool> {
    let mut all: Vec<(usize, String)> = vec![];
    for t in teams {
        for x in std::iter::once(t.clone()).chain(crate::subteams::descendants(tx, t)?) {
            if !all.iter().any(|(_, y)| *y == x) {
                all.push((crate::subteams::ancestors(tx, &x)?.len(), x));
            }
        }
    }
    all.sort();
    let mut due = false;
    for (depth, team) in all {
        if depth > 0 {
            due |= align_to_parent(tx, ctx, &team)?;
        }
    }
    Ok(due)
}

/// A sub-team's cycles take its parent's dates. Past cycles stay as they are. The running cycle
/// keeps its start and ends where the parent's current cycle ends (now, when the parent has
/// none running). Cycles that have not started take the dates of the parent's following
/// cycles, in order; missing ones are created. A sub-team shares its parent's cycles exactly:
/// the work in upcoming cycles beyond the parent's moves into the parent-aligned cycle that
/// covers their dates (the last one, when the parent's plan ends first), and they are deleted.
/// Numbers, names and issues stay the sub-team's own.
fn align_to_parent(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team: &str) -> rusqlite::Result<bool> {
    let Some(parent) = cycle_parent(tx, team)? else { return Ok(false) };
    if !Team::load(tx, team)?.is_some_and(|t| t.enabled) {
        return Ok(false);
    }
    let now = ctx.now_ms;
    let theirs: Vec<CycleRow> = {
        let mut v: Vec<CycleRow> = team_cycles(tx, &parent)?.into_iter().filter(|c| c.scheduled()).collect();
        v.sort_by_key(|c| (c.start, c.number));
        v
    };
    let mine = team_cycles(tx, team)?;
    let mut rest: &[CycleRow] = &theirs;
    let mut due = false;
    if let Some(cur) = mine.iter().filter(|c| c.scheduled() && c.start <= now).min_by_key(|c| (c.start, c.number)) {
        let end = match theirs.first() {
            Some(p) if p.start <= now => {
                rest = &theirs[1..];
                p.end.max(cur.start + 1)
            }
            _ => now.max(cur.start + 1),
        };
        if end <= now {
            due = true;
        }
        set_dates(tx, ctx, &cur.id, cur.start, end)?;
    }
    let upcoming: Vec<&CycleRow> = {
        let mut v: Vec<&CycleRow> = mine.iter().filter(|c| c.scheduled() && c.start > now).collect();
        v.sort_by_key(|c| (c.start, c.number));
        v
    };
    let mut number = mine.iter().map(|c| c.number).max().unwrap_or(0);
    // The sub-team's upcoming cycles once aligned: (id, start).
    let mut aligned: Vec<(String, i64)> = vec![];
    for (i, p) in rest.iter().enumerate() {
        match upcoming.get(i) {
            Some(c) => {
                set_dates(tx, ctx, &c.id, p.start, p.end)?;
                aligned.push((c.id.clone(), p.start));
            }
            None => {
                number += 1;
                let id = uuid::Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO cycles (id, team_id, number, name, starts_at, ends_at, completed_at, created_at) VALUES (?1, ?2, ?3, NULL, ?4, ?5, NULL, ?6)",
                    params![id, team, number, format_ts(p.start), format_ts(p.end), ctx.ts],
                )?;
                record(tx, ctx, &schema::CYCLES, &id, None)?;
                aligned.push((id, p.start));
            }
        }
    }
    for c in upcoming.iter().skip(rest.len()) {
        // Its work moves to the aligned cycle that starts last at or before it (the one that
        // covers its dates, or the parent's last when the parent's plan ends first).
        if let Some((to, _)) = aligned.iter().rev().find(|(_, s)| *s <= c.start).or(aligned.last()) {
            for issue in issues_in(tx, &c.id, false)? {
                tx.execute("UPDATE issues SET cycle_id = ?1, cycle_added_at = ?2, updated_at = ?2 WHERE id = ?3", params![to, ctx.ts, issue])?;
                record(tx, ctx, &schema::ISSUES, &issue, None)?;
            }
        }
        let issues: i64 = tx.query_row("SELECT COUNT(*) FROM issues WHERE cycle_id = ?1", [&c.id], |r| r.get(0))?;
        if issues == 0 {
            delete_cascading(tx, ctx, &schema::CYCLES, &c.id, None)?;
        }
    }
    Ok(due)
}

/// Make sure a team with cycles on has a current (or, during a cooldown or before its first
/// start date, a next) cycle and `upcoming_cycle_count` cycles that have not started yet.
/// Idempotent.
pub(crate) fn ensure_cycles(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team_id: &str) -> rusqlite::Result<()> {
    let Some(t) = Team::load(tx, team_id)? else { return Ok(()) };
    if !t.enabled {
        return Ok(());
    }
    let now = ctx.now_ms;
    let cycles = team_cycles(tx, team_id)?;
    // An explicitly archived slot reserves its original dates and number for restoration.
    let live: Vec<&CycleRow> = cycles.iter().filter(|c| !c.completed && c.end > now).collect();
    let mut number = cycles.iter().map(|c| c.number).max().unwrap_or(0);
    let mut start = match live.iter().max_by_key(|c| c.number) {
        Some(last) => t.after(last.end),
        // Nothing live (cycles just turned on, or a long outage): begin on the most recent start
        // day, so one is running today, unless the first start date is still ahead.
        None => {
            let today = local_date(now, &t.tz);
            let mut back = on_or_before(today, t.start_day);
            // A migration may end with a closed slot during its cooldown. Respect the
            // break even when the source did not include any upcoming slots.
            if ctx.connector == Some(crate::imports::CLIENT_ID)
                && let Some(end) = cycles.iter().filter(|c| c.completed).map(|c| c.end).max()
            {
                back = back.max(t.after(end));
            }
            match t.first_start.map(|f| on_or_after(f, t.start_day)) {
                Some(f) if f > back => f,
                _ => back,
            }
        }
    };
    let mut not_started = cycles.iter().filter(|c| c.scheduled() && c.start > now).count() as i64;
    let mut any_live = !live.is_empty();
    let mut guard = 0;
    while (not_started < t.upcoming || !any_live) && guard < 64 {
        guard += 1;
        number += 1;
        let end = t.end_of(start);
        let (s, e) = (midnight(start, &t.tz), midnight(end, &t.tz));
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO cycles (id, team_id, number, name, starts_at, ends_at, completed_at, created_at) VALUES (?1, ?2, ?3, NULL, ?4, ?5, NULL, ?6)",
            params![id, team_id, number, format_ts(s), format_ts(e), ctx.ts],
        )?;
        record(tx, ctx, &schema::CYCLES, &id, None)?;
        if s > now {
            not_started += 1;
        }
        any_live = true;
        start = t.after(e);
    }
    Ok(())
}

/// Timing settings changed: lay the cycles that have not started out again on the new cadence
/// (same rows, issues kept), after the running cycle or, with none running, from the next
/// start day. Upcoming cycles beyond the count go when they hold no issues.
fn retime(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team_id: &str) -> rusqlite::Result<()> {
    let Some(t) = Team::load(tx, team_id)? else { return Ok(()) };
    if !t.enabled {
        return Ok(());
    }
    let now = ctx.now_ms;
    let cycles = team_cycles(tx, team_id)?;
    let mut start = match running(&cycles, now) {
        Some(c) => t.after(c.end),
        None => {
            let today = t.start_from(local_date(now, &t.tz));
            match cycles.iter().filter(|c| !c.archived && c.end <= now).max_by_key(|c| c.end) {
                Some(last) => t.after(last.end).max(today),
                None => today,
            }
        }
    };
    let upcoming: Vec<&CycleRow> = cycles.iter().filter(|c| c.scheduled() && c.start > now).collect();
    for (i, c) in upcoming.iter().enumerate() {
        if i as i64 >= t.upcoming {
            let issues: i64 = tx.query_row("SELECT COUNT(*) FROM issues WHERE cycle_id = ?1", [&c.id], |r| r.get(0))?;
            if issues == 0 {
                delete_cascading(tx, ctx, &schema::CYCLES, &c.id, None)?;
                continue;
            }
        }
        let end = t.end_of(start);
        let (s, e) = (midnight(start, &t.tz), midnight(end, &t.tz));
        set_dates(tx, ctx, &c.id, s, e)?;
        start = t.after(e);
    }
    Ok(())
}

/// Cycles turned off: the running cycle (and any ended one not yet closed) closes now with its
/// progress frozen, its unfinished issues leave it, and cycles that have not started are
/// deleted (their issues lose the cycle). Completed cycles stay as history.
fn disable(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team_id: &str) -> rusqlite::Result<()> {
    let now = ctx.now_ms;
    let cycles = team_cycles(tx, team_id)?;
    for c in cycles.iter().filter(|c| c.scheduled() && c.start <= now) {
        let end = c.end.min(now);
        if end != c.end {
            set_dates(tx, ctx, &c.id, c.start, end)?;
        }
        freeze(tx, ctx, &c.id)?;
        for issue in issues_in(tx, &c.id, true)? {
            tx.execute("UPDATE issues SET cycle_id = NULL, cycle_added_at = NULL, updated_at = ?1 WHERE id = ?2", params![ctx.ts, issue])?;
            record(tx, ctx, &schema::ISSUES, &issue, None)?;
        }
        tx.execute("UPDATE cycles SET completed_at = ?1 WHERE id = ?2", params![ctx.ts, c.id])?;
        record(tx, ctx, &schema::CYCLES, &c.id, None)?;
    }
    for c in cycles.iter().filter(|c| c.scheduled() && c.start > now) {
        for issue in issues_in(tx, &c.id, false)? {
            tx.execute("UPDATE issues SET cycle_id = NULL, cycle_added_at = NULL, updated_at = ?1 WHERE id = ?2", params![ctx.ts, issue])?;
            record(tx, ctx, &schema::ISSUES, &issue, None)?;
        }
        delete_cascading(tx, ctx, &schema::CYCLES, &c.id, None)?;
    }
    Ok(())
}

/// Issues in a cycle; with `open_only`, the ones a rollover would move (not archived, not in
/// the trash: a trashed issue keeps its cycle and gets it back if restored).
fn issues_in(tx: &Transaction<'_>, cycle: &str, open_only: bool) -> rusqlite::Result<Vec<String>> {
    let sql = if open_only {
        format!(
            "SELECT i.id FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.cycle_id = ?1 AND i.archived_at IS NULL AND i.trashed_at IS NULL AND s.type NOT IN ({STAYS})"
        )
    } else {
        "SELECT id FROM issues WHERE cycle_id = ?1".to_string()
    };
    let mut stmt = tx.prepare(&sql)?;
    let out = stmt.query_map([cycle], |r| r.get(0))?.collect();
    out
}

/// Complete every cycle that has ended, oldest first, moving its unfinished issues (any state
/// except backlog, triage, completed and canceled) into the team's next cycle. The ended
/// cycle's progress is frozen first.
pub(crate) fn rollover(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let now_ts = format_ts(ctx.now_ms);
    let mut stmt = tx.prepare("SELECT id, team_id, ends_at FROM cycles WHERE archived_at IS NULL AND completed_at IS NULL AND ends_at <= ?1 ORDER BY ends_at, number")?;
    let ended: Vec<(String, String, String)> = stmt.query_map([&now_ts], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    drop(stmt);
    for (cycle, team, ends_at) in ended {
        freeze(tx, ctx, &cycle)?;
        let next: Option<(String, String)> = tx
            .query_row(
                "SELECT id, starts_at FROM cycles WHERE team_id = ?1 AND id != ?2 AND archived_at IS NULL AND completed_at IS NULL AND starts_at >= ?3 ORDER BY starts_at, number LIMIT 1",
                params![team, cycle, ends_at],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((next, next_start)) = next {
            // Carried-over work counts as planned for the next cycle, not added after its start.
            let added = if next_start < ctx.ts { next_start } else { ctx.ts.clone() };
            let t = Team::load(tx, &team)?;
            for issue in issues_in(tx, &cycle, true)? {
                // Remember how it stood at close, for a late credit (and taking one back).
                let (ty, estimate): (String, Option<i64>) = tx.query_row(
                    "SELECT s.type, i.estimate FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.id = ?1",
                    [&issue],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let w = t.as_ref().map_or(1.0, |t| t.weight(estimate));
                tx.execute(
                    "INSERT OR REPLACE INTO cycle_close_issues (cycle_id, issue_id, state_type, weight, next_cycle_id, added_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![cycle, issue, ty, w, next, added],
                )?;
                tx.execute("UPDATE issues SET cycle_id = ?1, cycle_added_at = ?2, updated_at = ?3 WHERE id = ?4", params![next, added, ctx.ts, issue])?;
                record(tx, ctx, &schema::ISSUES, &issue, None)?;
            }
        }
        tx.execute("UPDATE cycles SET completed_at = ?1 WHERE id = ?2", params![ctx.ts, cycle])?;
        record(tx, ctx, &schema::CYCLES, &cycle, None)?;
    }
    Ok(())
}

// ---- progress snapshots -----------------------------------------------------------------

/// A cycle's scope, started and completed work right now: estimate points when the team uses
/// estimates (an unestimated issue counts as the team default: 1 with "blank counts as one",
/// else 0), otherwise one per issue. Canceled, archived and trashed issues don't count.
pub(crate) fn metrics(tx: &rusqlite::Connection, cycle: &str) -> rusqlite::Result<(f64, f64, f64, &'static str)> {
    let team: String = tx.query_row("SELECT team_id FROM cycles WHERE id = ?1", [cycle], |r| r.get(0))?;
    let t = Team::load(tx, &team)?;
    let (points, blank) = t.map(|t| (t.estimates, t.blank_as_one)).unwrap_or((false, false));
    let mut stmt = tx.prepare(
        "SELECT s.type, i.estimate FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.cycle_id = ?1 AND i.archived_at IS NULL AND i.trashed_at IS NULL AND s.type != 'canceled'",
    )?;
    let rows: Vec<(String, Option<i64>)> = stmt.query_map([cycle], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let (mut scope, mut started, mut completed) = (0.0, 0.0, 0.0);
    for (ty, estimate) in rows {
        let w = if points { estimate.unwrap_or(if blank { 1 } else { 0 }) as f64 } else { 1.0 };
        scope += w;
        match ty.as_str() {
            "started" => started += w,
            "completed" => completed += w,
            _ => {}
        }
    }
    Ok((scope, started, completed, if points { "points" } else { "issues" }))
}

/// Write the cycle's progress for `day` when it differs from what is stored.
fn snapshot(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, cycle: &str, team: &str, day: Date) -> rusqlite::Result<()> {
    let (scope, started, completed, unit) = metrics(tx, cycle)?;
    let id = format!("{cycle}:{day}");
    let stored: Option<(f64, f64, f64, String)> =
        tx.query_row("SELECT scope, started, completed, unit FROM cycle_snapshots WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional()?;
    if stored.as_ref().is_some_and(|(s, st, c, u)| *s == scope && *st == started && *c == completed && u == unit) {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO cycle_snapshots (id, cycle_id, team_id, day, scope, started, completed, unit, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
         ON CONFLICT(id) DO UPDATE SET scope = excluded.scope, started = excluded.started, completed = excluded.completed, unit = excluded.unit, updated_at = excluded.updated_at",
        params![id, cycle, team, day.to_string(), scope, started, completed, unit, ctx.ts],
    )?;
    record(tx, ctx, &schema::CYCLE_SNAPSHOTS, &id, None)
}

/// The cycle's final progress, on its last day. Called as a cycle closes; afterwards only a
/// late completion credited to it rewrites this row.
pub(crate) fn freeze(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, cycle: &str) -> rusqlite::Result<()> {
    let row: Option<(String, String, String)> =
        tx.query_row("SELECT team_id, starts_at, ends_at FROM cycles WHERE id = ?1", [cycle], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let Some((team, start, end)) = row else { return Ok(()) };
    let tz = Team::load(tx, &team)?.map(|t| t.tz).unwrap_or(TimeZone::UTC);
    let last = (ms(&end) - 1).max(ms(&start));
    snapshot(tx, ctx, cycle, &team, local_date(last, &tz))
}

/// A late completion credited to a closed cycle: adjust its frozen final numbers instead of
/// recomputing them, since work that rolled over has left the cycle but was in its scope when
/// it closed.
fn credit(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, cycle: &str, scope: f64, started: f64, completed: f64) -> rusqlite::Result<()> {
    let last: Option<String> = tx.query_row("SELECT id FROM cycle_snapshots WHERE cycle_id = ?1 ORDER BY day DESC LIMIT 1", [cycle], |r| r.get(0)).optional()?;
    let Some(id) = last else { return freeze(tx, ctx, cycle) };
    tx.execute(
        "UPDATE cycle_snapshots SET scope = MAX(0, scope + ?1), started = MAX(0, started + ?2), completed = MAX(0, completed + ?3), updated_at = ?4 WHERE id = ?5",
        params![scope, started, completed, ctx.ts, id],
    )?;
    record(tx, ctx, &schema::CYCLE_SNAPSHOTS, &id, None)
}

/// Today's progress of every running cycle (of `team`, or of all teams).
fn record_snapshots(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team: Option<&str>) -> rusqlite::Result<()> {
    let now_ts = format_ts(ctx.now_ms);
    let mut stmt = tx.prepare(
        "SELECT c.id, c.team_id FROM cycles c JOIN teams t ON t.id = c.team_id \
         WHERE c.archived_at IS NULL AND c.completed_at IS NULL AND c.starts_at <= ?1 AND c.ends_at > ?1 AND t.cycles_enabled = 1 AND t.retired_at IS NULL AND t.deleted_at IS NULL AND (?2 IS NULL OR c.team_id = ?2)",
    )?;
    let live: Vec<(String, String)> = stmt.query_map(params![now_ts, team], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    drop(stmt);
    for (cycle, team) in live {
        let tz = Team::load(tx, &team)?.map(|t| t.tz).unwrap_or(TimeZone::UTC);
        snapshot(tx, ctx, &cycle, &team, local_date(ctx.now_ms, &tz))?;
    }
    Ok(())
}

// ---- batch hooks (called from store.rs) ----------------------------------------------------

/// After every mutation of a batch applied: turn cycles off, re-time, generate, roll over,
/// credit late completions, handle existing started issues, and record today's progress.
pub(crate) fn finish_batch(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, mut teams: Vec<String>) -> rusqlite::Result<()> {
    let pending = std::mem::take(&mut ctx.cycles);
    teams.extend(pending.retime.iter().cloned());
    teams.extend(pending.existing.iter().map(|(t, _)| t.clone()));
    teams.sort();
    teams.dedup();
    for team in &teams {
        if !Team::load(tx, team)?.is_some_and(|t| t.enabled) {
            disable(tx, ctx, team)?;
            continue;
        }
        if pending.retime.contains(team) {
            retime(tx, ctx, team)?;
        }
        ensure_cycles(tx, ctx, team)?;
    }
    // Sub-teams follow: a parent's reschedule, "start next now" or "end today" reaches them
    // before the rollover closes the cycles that ended.
    let mut rolling = pending.rollover;
    rolling |= align_sub_teams(tx, ctx, &teams)?;
    if rolling {
        rollover(tx, ctx)?;
        let mut stmt = tx.prepare("SELECT id FROM teams WHERE cycles_enabled = 1 AND retired_at IS NULL AND deleted_at IS NULL")?;
        let all: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        drop(stmt);
        for team in &all {
            ensure_cycles(tx, ctx, team)?;
        }
        align_sub_teams(tx, ctx, &all)?;
        teams.extend(all);
        teams.sort();
        teams.dedup();
    }
    for (team, choice) in &pending.existing {
        existing_started(tx, ctx, team, choice)?;
    }
    for c in &pending.credit {
        let (scope, started, completed) = c.deltas;
        credit(tx, ctx, &c.cycle, scope, started, completed)?;
        match &c.row {
            Some((ty, weight, next, added)) => {
                tx.execute(
                    "INSERT INTO cycle_close_issues (cycle_id, issue_id, state_type, weight, next_cycle_id, added_at, credited_at, d_scope, d_started, d_completed) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) ON CONFLICT(cycle_id, issue_id) DO UPDATE SET \
                     credited_at = excluded.credited_at, d_scope = excluded.d_scope, d_started = excluded.d_started, d_completed = excluded.d_completed",
                    params![c.cycle, c.issue, ty, weight, next, added, ctx.ts, scope, started, completed],
                )?;
            }
            None => {
                tx.execute("DELETE FROM cycle_close_issues WHERE cycle_id = ?1 AND issue_id = ?2 AND state_type IS NULL", params![c.cycle, c.issue])?;
                tx.execute(
                    "UPDATE cycle_close_issues SET credited_at = NULL, d_scope = 0, d_started = 0, d_completed = 0 WHERE cycle_id = ?1 AND issue_id = ?2",
                    params![c.cycle, c.issue],
                )?;
            }
        }
    }
    for team in &teams {
        record_snapshots(tx, ctx, Some(team))?;
    }
    Ok(())
}

/// Auto-add for started issues was switched on: the team's started issues without a cycle go
/// to the backlog ("backlog") or into the running (else next) cycle ("cycle").
fn existing_started(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team: &str, choice: &str) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare(
        "SELECT i.id FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.team_id = ?1 AND s.type = 'started' AND i.cycle_id IS NULL AND i.archived_at IS NULL AND i.trashed_at IS NULL",
    )?;
    let loose: Vec<String> = stmt.query_map([team], |r| r.get(0))?.collect::<Result<_, _>>()?;
    drop(stmt);
    if choice == "backlog" {
        let backlog: Option<String> =
            tx.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'backlog' ORDER BY position LIMIT 1", [team], |r| r.get(0)).optional()?;
        let Some(backlog) = backlog else { return Ok(()) };
        for issue in loose {
            tx.execute("UPDATE issues SET state_id = ?1, started_at = NULL, updated_at = ?2 WHERE id = ?3", params![backlog, ctx.ts, issue])?;
            record(tx, ctx, &schema::ISSUES, &issue, None)?;
        }
    } else {
        let cycles = team_cycles(tx, team)?;
        let Some(target) = running(&cycles, ctx.now_ms).or_else(|| next_upcoming(&cycles, ctx.now_ms)).map(|c| c.id.clone()) else { return Ok(()) };
        for issue in loose {
            tx.execute("UPDATE issues SET cycle_id = ?1, cycle_added_at = ?2, updated_at = ?2 WHERE id = ?3", params![target, ctx.ts, issue])?;
            record(tx, ctx, &schema::ISSUES, &issue, None)?;
        }
    }
    Ok(())
}

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

fn as_bool(v: &Json) -> Option<bool> {
    v.as_bool().or_else(|| v.as_i64().map(|n| n != 0))
}

/// Team writes: check the cycle fields this module owns and note what the batch must do.
pub(crate) fn before_team_write(ctx: &mut Ctx<'_>, m: &Mutation, before: Option<&Json>, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match data.get("cycle_first_start") {
        None | Some(Json::Null) => {}
        Some(Json::String(s)) if s.len() == 10 && s.parse::<Date>().is_ok() => {}
        Some(_) => return fail(m, "cycle_first_start must be a date (YYYY-MM-DD)"),
    }
    match data.get("cycle_auto_add_existing") {
        None | Some(Json::Null) => {}
        Some(Json::String(s)) if s == "backlog" || s == "cycle" => {}
        Some(_) => return fail(m, "cycle_auto_add_existing must be \"backlog\" or \"cycle\""),
    }
    for f in ["cycle_auto_add_started", "cycle_auto_add_completed", "cycle_late_credit"] {
        match data.get(f) {
            None => {}
            Some(Json::Null) => return fail(m, format!("field '{f}' cannot be cleared")),
            Some(v) => {
                let on = as_bool(v).unwrap_or(false);
                data.insert(f.into(), Json::Bool(on));
            }
        }
    }
    let timing = ["cycle_duration_weeks", "cycle_start_day", "cycle_cooldown_weeks", "cycle_first_start", "timezone"];
    if let Some(b) = before
        && timing.iter().any(|f| data.get(*f).is_some_and(|v| b.get(*f) != Some(v)))
    {
        ctx.cycles.retime.push(m.id.clone());
    }
    if data.contains_key("cycle_first_start") || data.contains_key("timezone") {
        ctx.cycle_teams.push(m.id.clone());
    }
    // Becoming a sub-team (or moving to another parent): its future cycles realign (CYC-22).
    if let Some(Json::String(p)) = data.get("parent_team_id")
        && before.is_none_or(|b| b["parent_team_id"].as_str() != Some(p.as_str()))
    {
        ctx.cycle_teams.push(m.id.clone());
    }
    let was = before.and_then(|b| b.get("cycle_auto_add_started")).and_then(as_bool).unwrap_or(false);
    if data.get("cycle_auto_add_started").and_then(as_bool) == Some(true) && !was {
        let choice = data
            .get("cycle_auto_add_existing")
            .and_then(Json::as_str)
            .or_else(|| before.and_then(|b| b["cycle_auto_add_existing"].as_str()))
            .map(str::to_string);
        if let Some(choice) = choice {
            ctx.cycles.existing.push((m.id.clone(), choice));
        }
    }
    Ok(())
}

/// Issue writes, after the state and references were checked: auto-add to a cycle, late
/// completion credit, and when the issue joined its cycle (`cycle_added_at`).
pub(crate) fn before_issue_write(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    m: &Mutation,
    team_id: &str,
    before: Option<&Json>,
    data: &mut Map<String, Json>,
) -> Result<(), MutationError> {
    let db = db(m);
    let explicit = data.contains_key("cycle_id");
    // Whether this write already takes a late credit back.
    let mut reversed = false;
    // The stamp to keep when reopened work returns to the cycle it rolled over into.
    let mut restamp: Option<Json> = None;
    let current: Option<String> =
        if explicit { data["cycle_id"].as_str().map(str::to_string) } else { before.and_then(|b| b["cycle_id"].as_str()).map(str::to_string) };
    let new_state = data.get("state_id").and_then(Json::as_str).filter(|s| before.and_then(|b| b["state_id"].as_str()) != Some(*s)).map(str::to_string);
    if let Some(state) = new_state {
        let ty = crate::store::state_type(tx, &state).map_err(&db)?.map(|(_, t)| t);
        let Some(t) = Team::load(tx, team_id).map_err(&db)? else { return Ok(()) };
        let cycles = if t.enabled { team_cycles(tx, team_id).map_err(&db)? } else { vec![] };
        let now = ctx.now_ms;
        // The issue's weight in progress numbers (the scope rule in `metrics`).
        let estimate = if data.contains_key("estimate") { data["estimate"].as_i64() } else { before.and_then(|b| b["estimate"].as_i64()) };
        let w = t.weight(estimate);
        let before_type = match before.and_then(|b| b["state_id"].as_str()) {
            Some(s) => crate::store::state_type(tx, s).map_err(&db)?.map(|(_, t)| t),
            None => None,
        };
        let issue = m.id.clone();
        let added_before = before.and_then(|b| b["cycle_added_at"].as_str()).map(str::to_string);
        // Reopened (or canceled) after a late credit: take the credit back. Work that rolled over
        // returns to the cycle it rolled into, still counted as carried over; loose work that only
        // joined because it was finished leaves the cycle again.
        let target = if before_type.as_deref() == Some("completed")
            && ty.as_deref() != Some("completed")
            && let Some(cur) = before.and_then(|b| b["cycle_id"].as_str()).map(str::to_string)
            && let Some(c) = closing(tx, &cur, &issue).map_err(&db)?
            && c.credited
        {
            let (ds, dst, dc) = c.deltas;
            ctx.cycles.credit.push(Credit { cycle: cur.clone(), issue: issue.clone(), deltas: (-ds, -dst, -dc), row: None });
            reversed = true;
            if explicit {
                // The person chose the cycle themselves.
            } else if c.state_type.is_none() {
                data.insert("cycle_id".into(), Json::Null);
            } else {
                let back = c.next_cycle.as_deref().and_then(|n| cycles.iter().find(|x| x.id == n && x.scheduled()));
                match back {
                    Some(n) => {
                        data.insert("cycle_id".into(), Json::String(n.id.clone()));
                        restamp = c.added_at.clone().map(Json::String);
                    }
                    None => {
                        let to = running(&cycles, now).or_else(|| next_upcoming(&cycles, now)).map(|x| x.id.clone());
                        data.insert("cycle_id".into(), to.map_or(Json::Null, Json::String));
                    }
                }
            }
            None
        } else if explicit {
            None
        } else {
            match ty.as_deref() {
                Some("started") if t.auto_started && current.is_none() => running(&cycles, now).or_else(|| next_upcoming(&cycles, now)).map(|c| c.id.clone()),
                Some("completed") => {
                    let ended = just_ended(&cycles, now).map(|c| c.id.clone());
                    let in_next = current.is_some() && current.as_deref() == next_upcoming(&cycles, now).map(|c| c.id.as_str());
                    // Rolled over from the ended cycle and not moved since: the rollover recorded
                    // the issue, its next cycle and its stamp there (`cycle_close_issues`). Moving
                    // the issue again (or planning it into the next cycle) gives it another stamp.
                    // Databases from before that table: the stamp equals the ended cycle's close.
                    let rolled: Option<Closing> = match (&ended, in_next) {
                        (Some(e), true) => match closing(tx, e, &issue).map_err(&db)? {
                            Some(c) if c.state_type.is_some() => (c.next_cycle == current && c.added_at == added_before && !c.credited).then_some(c),
                            Some(_) => None,
                            None => {
                                let closed: Option<String> =
                                    tx.query_row("SELECT completed_at FROM cycles WHERE id = ?1", [e], |r| r.get(0)).optional().map_err(&db)?.flatten();
                                (closed.is_some() && closed == added_before).then(|| Closing {
                                    state_type: Some(if before_type.as_deref() == Some("started") { "started" } else { "unstarted" }.into()),
                                    weight: w,
                                    next_cycle: current.clone(),
                                    added_at: added_before.clone(),
                                    credited: false,
                                    deltas: (0.0, 0.0, 0.0),
                                })
                            }
                        },
                        _ => None,
                    };
                    if t.late_credit && let (Some(e), Some(c)) = (&ended, rolled) {
                        // Finished after its cycle closed, before the next began: credit the old
                        // one. It was in that cycle's scope when it closed; if it was started then,
                        // its weight moves from started to completed.
                        let d = (0.0, if c.state_type.as_deref() == Some("started") { -c.weight } else { 0.0 }, c.weight);
                        ctx.cycles.credit.push(Credit { cycle: e.clone(), issue: issue.clone(), deltas: d, row: Some((c.state_type, c.weight, c.next_cycle, c.added_at)) });
                        ended
                    } else if t.auto_completed && current.is_none() {
                        match running(&cycles, now) {
                            Some(c) => Some(c.id.clone()),
                            // Between cycles, done work belongs to the one that just ended.
                            None => {
                                if let Some(e) = &ended {
                                    ctx.cycles.credit.push(Credit { cycle: e.clone(), issue: issue.clone(), deltas: (w, 0.0, w), row: Some((None, w, None, None)) });
                                }
                                ended
                            }
                        }
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some(target) = target {
            data.insert("cycle_id".into(), Json::String(target));
        }
    }
    // Credited work that leaves the closed cycle without being reopened (moved by hand to another
    // cycle while still done, trashed or archived) takes the credit back too. Restoring it later
    // doesn't credit it again.
    if !reversed
        && let Some(b) = before
        && let Some(cur) = b["cycle_id"].as_str()
    {
        let moved = explicit && data["cycle_id"].as_str() != Some(cur);
        let leaves = |k: &str| data.get(k).is_some_and(|v| !v.is_null()) && b[k].is_null();
        if (moved || leaves("trashed_at") || leaves("archived_at"))
            && let Some(c) = closing(tx, cur, &m.id).map_err(&db)?
            && c.credited
        {
            let (ds, dst, dc) = c.deltas;
            ctx.cycles.credit.push(Credit { cycle: cur.to_string(), issue: m.id.clone(), deltas: (-ds, -dst, -dc), row: None });
        }
    }
    let old = before.and_then(|b| b["cycle_id"].as_str());
    if let Some(v) = data.get("cycle_id").cloned()
        && v.as_str() != old
    {
        let stamp = if v.is_null() { Json::Null } else { restamp.unwrap_or_else(|| json!(ctx.ts)) };
        data.insert("cycle_added_at".into(), stamp);
    }
    Ok(())
}

/// Cycle updates: rename (a plain number renumbers this and later cycles), reschedule (later
/// cycles shift with it), start the next cycle now, or end the running one today.
pub(crate) fn before_cycle_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let db = db(m);
    if data.contains_key("team_id") {
        return fail(m, "cycles cannot move between teams");
    }
    let team = before["team_id"].as_str().unwrap_or_default().to_string();
    if let Some(value) = data.get("archived_at") {
        if data.len() != 1 {
            return fail(m, "Archive or restore the cycle separately from edits.");
        }
        if !crate::teams::manages(tx, &team, ctx.actor_id).map_err(&db)? {
            return fail(m, "Only team owners and workspace admins can archive or restore cycles.");
        }
        let archive = !value.is_null();
        if archive == before["archived_at"].is_string() {
            data.clear();
            return Ok(());
        }
        if (archive || before["completed_at"].is_null()) && cycle_parent(tx, &team).map_err(&db)?.is_some() {
            return fail(m, "Manage inherited cycles through the parent team.");
        }
        if archive {
            if before["completed_at"].is_null() && ms(before["starts_at"].as_str().unwrap_or_default()) <= ctx.now_ms {
                let tz = Team::load(tx, &team).map_err(&db)?.map(|t| t.tz).unwrap_or(TimeZone::UTC);
                let last = ctx.now_ms.min(ms(before["ends_at"].as_str().unwrap_or_default()) - 1);
                snapshot(tx, ctx, &m.id, &team, local_date(last, &tz)).map_err(&db)?;
            }
            // The explicit cycleArchive operation releases assignments, without deleting
            // issues, changing their status, or recalculating the frozen graph.
            for issue in issues_in(tx, &m.id, false).map_err(&db)? {
                tx.execute("UPDATE issues SET cycle_id = NULL, cycle_added_at = NULL, updated_at = ?1 WHERE id = ?2", params![ctx.ts, issue]).map_err(&db)?;
                record(tx, ctx, &schema::ISSUES, &issue, None).map_err(&db)?;
            }
            data.insert("archived_at".into(), json!(ctx.ts));
        } else if before["completed_at"].is_null() {
            if ms(before["ends_at"].as_str().unwrap_or_default()) <= ctx.now_ms {
                // A suspended cycle that elapsed in the archive is history. It must
                // never roll over into the current schedule on restore.
                data.insert("completed_at".into(), before["ends_at"].clone());
            } else {
                let overlaps: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM cycles WHERE team_id = ?1 AND archived_at IS NULL
                     AND completed_at IS NULL AND starts_at < ?2 AND ends_at > ?3)",
                    params![team, before["ends_at"].as_str(), before["starts_at"].as_str()], |r| r.get(0),
                ).map_err(&db)?;
                if overlaps {
                    return fail(m, "Another cycle now uses these dates. Resolve the overlap before restoring.");
                }
            }
        }
        data.insert("updated_at".into(), json!(ctx.ts));
        return Ok(());
    }
    if before["archived_at"].is_string() {
        return fail(m, "Restore the archived cycle before editing it.");
    }
    if !data.is_empty() {
        data.insert("updated_at".into(), json!(ctx.ts));
    }
    let number = before["number"].as_i64().unwrap_or(0);
    let tz = Team::load(tx, &team).map_err(&db)?.map(|t| t.tz).unwrap_or(TimeZone::UTC);
    let cycles = team_cycles(tx, &team).map_err(&db)?;
    let now = ctx.now_ms;

    if let Some(Json::String(name)) = data.get("name").cloned() {
        let name = name.trim().to_string();
        if name.is_empty() {
            data.insert("name".into(), Json::Null);
        } else if name.len() <= 6 && name.chars().all(|c| c.is_ascii_digit()) {
            let n: i64 = name.parse().unwrap_or(0);
            if n != number {
                let prev = cycles.iter().filter(|c| c.number < number).map(|c| c.number).max().unwrap_or(0);
                if n <= prev {
                    return fail(m, format!("cycle numbers keep increasing: use a number above {prev}"));
                }
                if cycles.iter().any(|c| c.number > number && c.archived) {
                    return fail(m, "Restore later archived cycles before renumbering.");
                }
                // Two passes so the (team, number) uniqueness holds at every step.
                tx.execute("UPDATE cycles SET number = -number - 1000000 WHERE team_id = ?1 AND number >= ?2", params![team, number]).map_err(&db)?;
                let later: Vec<&CycleRow> = cycles.iter().filter(|c| c.number > number).collect();
                for (i, c) in later.iter().enumerate() {
                    tx.execute("UPDATE cycles SET number = ?1 WHERE id = ?2", params![n + 1 + i as i64, c.id]).map_err(&db)?;
                }
                for c in later {
                    record(tx, ctx, &schema::CYCLES, &c.id, m.mutation_id.as_deref()).map_err(&db)?;
                }
                data.insert("number".into(), json!(n));
            }
            data.insert("name".into(), Json::Null);
        } else {
            data.insert("name".into(), Json::String(name));
        }
    }

    if !data.contains_key("starts_at") && !data.contains_key("ends_at") {
        return Ok(());
    }
    if before["completed_at"].is_string() {
        return fail(m, "a completed cycle cannot be rescheduled");
    }
    if let Some(p) = cycle_parent(tx, &team).map_err(&db)? {
        let name: String = tx.query_row("SELECT name FROM teams WHERE id = ?1", [&p], |r| r.get(0)).map_err(&db)?;
        return fail(m, format!("this team follows the cycle schedule of {name}; change it there"));
    }
    let parse = |field: &str| -> Result<Option<i64>, MutationError> {
        let bad = || fail(m, format!("{field} must be a date or an RFC 3339 timestamp"));
        match data.get(field) {
            None => Ok(None),
            Some(Json::String(s)) if s.len() == 10 => s.parse::<Date>().map(|d| Some(midnight(d, &tz))).or_else(|_| bad()),
            Some(Json::String(s)) => crate::time::parse_ts(s).map(Some).map_or_else(bad, Ok),
            Some(_) => bad(),
        }
    };
    let (old_s, old_e) = (ms(before["starts_at"].as_str().unwrap_or_default()), ms(before["ends_at"].as_str().unwrap_or_default()));
    let mut s = parse("starts_at")?.unwrap_or(old_s);
    let mut e = parse("ends_at")?.unwrap_or(old_e);
    let started = old_s <= now;
    let mut ending_now = false;

    if s != old_s {
        if started {
            return fail(m, "a cycle that has started keeps its start date");
        }
        if s <= now {
            // Start this cycle now: it must be the next one, and the running cycle ends here.
            if next_upcoming(&cycles, now).map(|c| c.id.as_str()) != Some(m.id.as_str()) {
                return fail(m, "only the next cycle can start now");
            }
            s = now;
            if let Some(cur) = running(&cycles, now) {
                set_dates(tx, ctx, &cur.id, cur.start, now).map_err(&db)?;
            }
            ctx.cycles.rollover = true;
        } else if let Some(prev) = cycles.iter().filter(|c| !c.archived && c.number < number).max_by_key(|c| c.number)
            && s < prev.end
        {
            return fail(m, format!("that start overlaps Cycle {}", prev.number));
        }
    }
    if e != old_e && e <= now {
        // End the running cycle today: its open work moves to the next cycle.
        if !started {
            return fail(m, "a cycle that has not started cannot end in the past");
        }
        e = now;
        ending_now = true;
        ctx.cycles.rollover = true;
    }
    if e <= s {
        return fail(m, "ends_at must be after starts_at");
    }
    // Later cycles keep their spacing: they move by as many days as this cycle's end did.
    if e != old_e && !ending_now {
        let delta = (local_date(e, &tz) - local_date(old_e, &tz)).get_days() as i64;
        if delta != 0 {
            for c in cycles.iter().filter(|c| c.number > number && c.scheduled()) {
                let ns = midnight(add_days(local_date(c.start, &tz), delta), &tz);
                let ne = midnight(add_days(local_date(c.end, &tz), delta), &tz);
                set_dates(tx, ctx, &c.id, ns, ne).map_err(&db)?;
            }
        }
    }
    data.insert("starts_at".into(), json!(format_ts(s)));
    data.insert("ends_at".into(), json!(format_ts(e)));
    ctx.cycle_teams.push(team);
    Ok(())
}

/// Databases from before `cycle_added_at`: issues already in a cycle count as planned for it
/// (joined at its start), since when they joined was not recorded.
pub(crate) fn backfill(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare("SELECT i.id, c.starts_at FROM issues i JOIN cycles c ON c.id = i.cycle_id WHERE i.cycle_added_at IS NULL")?;
    let rows: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    drop(stmt);
    for (issue, start) in rows {
        tx.execute("UPDATE issues SET cycle_added_at = ?1 WHERE id = ?2", params![start, issue])?;
        record(tx, ctx, &schema::ISSUES, &issue, None)?;
    }
    Ok(())
}
