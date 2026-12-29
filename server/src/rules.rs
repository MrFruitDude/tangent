//! One ordered rule engine for a team's triage rules and SLA rules, plus triage responsibility.
//! A child module of `store` (declared there), like `lifecycle`, so it shares its helpers.
//!
//! **Rules** (`rules`, one row per rule, team-scoped): `kind` is `triage` or `sla`, `position`
//! orders them, `filters` is a view filter (`viewfilter.rs`, the same JSON and evaluator the apps
//! and saved views use, so `in` with several values is an any-of condition) and `actions` says
//! what a match does.
//!
//! - **Triage rules** run when an issue arrives in a team's triage: created there, moved into it,
//!   or moved into the team by another rule. Every matching rule applies in order; for a field an
//!   earlier rule already set, the later rule is skipped (the first wins), and `label_ids` adds
//!   labels. Actions: `team_id`, `state_id`, `assignee_id`, `label_ids`, `project_id`,
//!   `priority`. A rule that moves the issue to another team lands it in that team's triage,
//!   which runs that team's rules too; an issue never runs the same team's rules twice in one
//!   chain, and a chain stops after `MAX_CHAIN` teams. Rule writes are made by the "Tangent"
//!   system user, so history shows the rule did it.
//! - **Whose access.** A rule acts within its author's access (`author_id`: whoever last saved its
//!   actions or filters). Saving checks its team, project, labels and assignee against the
//!   author's access, and what they can't see reads exactly like what doesn't exist. At run time
//!   each action is checked again against the author's current access: an action they can no
//!   longer perform is skipped, the rest applies, and the skip is recorded in the issue's history
//!   (`rule_skipped`). Each matching rule applies on its own, in order, so a rule that can't apply
//!   (its changes refused) is skipped and recorded without undoing the others.
//! - **Triage responsibility** runs after the rules when the issue is still in that team's triage
//!   with nobody assigned. `teams.triage_duty_mode` is `assign` (round robin through the people on
//!   duty: the one after `teams.triage_rotation_last`, skipping people who left the team, are
//!   suspended or away until later; workload is ignored) or `alert` (each person on duty gets a
//!   `triage_duty` notification). Who is on duty: the people whose `triage_shifts` row covers now
//!   (a custom schedule written through the API), else `teams.triage_owner_ids`.
//! - **SLA rules** (`teams.sla_enabled`) run on every create and update of an open issue: the
//!   first matching rule wins. `{"sla": {"value": n, "unit": "hours"|"days"|"business_days"|
//!   "weeks"}}` sets the deadline (`sla_breaches_at`), `{"sla": "remove"}` or no match removes a
//!   rule's SLA. Business days count only the team's work week (`sla_work_week`: `mon_fri` or
//!   `sun_thu`, in the team's time zone). The timer starts when the issue is filed outside triage
//!   or leaves triage, or at creation when `sla_start_at_creation` is on (TRI-18). Turning SLAs on
//!   for a team with no SLA rules adds the defaults: Urgent 24 hours, High 1 week. Moving an issue
//!   into a team with SLAs off, turning a team's SLAs off, and creating, editing or deleting an SLA
//!   rule clear or work out again the rule-set SLAs of the open issues concerned, each recorded as
//!   an op (a change of work week applies to deadlines worked out from then on).
//! - **Manual SLA**: writing `sla_breaches_at` on an issue applies a deadline by hand
//!   (`sla_rule_id` "manual") and clears its due date; setting a due date or `sla_breaches_at:
//!   null` removes it (`sla_rule_id` "none"). Rules leave hand-set and hand-removed SLAs alone.
//! - Risk: medium from half the window, high from three quarters (both stored, as work time for
//!   business days); breached past the deadline. Achieved and failed follow from `completed_at`.
//!   The apps compute the buckets (`Workspace+Rules.swift`).

use super::lifecycle::{SYSTEM_USER, apply_as, apply_as_reason, system_user};
use super::{Ctx, Mutation, MutationError, fail, friendly_db_error, read_row, record};
use crate::schema::{self, Entity, Kind::*, req, ro, w};
use crate::time::{DAY_MS, format_ts};
use crate::viewfilter::{Snapshot, ViewFilter};
use jiff::Timestamp;
use jiff::civil::Weekday;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::cell::RefCell;

pub static RULES: Entity = Entity {
    name: "rules",
    fields: &[
        req("team_id", Text),
        req("kind", Text),
        w("name", Text),
        w("position", Real),
        w("enabled", Bool),
        w("filters", Json),
        w("actions", Json),
        ro("creator_id", Text),
        // Whose access the rule acts within: whoever last saved its actions or filters.
        ro("author_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

/// A custom triage schedule (TRI-13): `user_id` is on `team_id`'s triage duty from `starts_at`
/// until `ends_at`. Written through the API like any other row.
pub static TRIAGE_SHIFTS: Entity = Entity {
    name: "triage_shifts",
    fields: &[req("team_id", Text), req("user_id", Text), req("starts_at", Text), req("ends_at", Text), ro("created_at", Text)],
};

pub const RULE_KINDS: &[&str] = &["triage", "sla"];
pub const DUTY_MODES: &[&str] = &["assign", "alert"];
pub const WORK_WEEKS: &[&str] = &["mon_fri", "sun_thu"];
pub const SLA_UNITS: &[&str] = &["hours", "days", "business_days", "weeks"];
/// `delegate_id` hands the issue to an installed agent with the identity of the teammate a rule
/// or triage responsibility assigned while it arrived (AUTO-43, `automations/handoff.rs`).
const TRIAGE_ACTIONS: &[&str] = &["team_id", "state_id", "assignee_id", "label_ids", "project_id", "priority", "delegate_id"];
/// The most teams one issue's rules may pass it through in one arrival.
pub const MAX_CHAIN: usize = 8;
/// `sla_rule_id` of an SLA set by hand, and of one removed by hand.
pub const MANUAL: &str = "manual";
pub const NONE: &str = "none";
const HOUR_MS: i64 = 3_600_000;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS rules (
            id TEXT PRIMARY KEY,
            team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
            kind TEXT NOT NULL,
            name TEXT,
            position REAL NOT NULL DEFAULT 0,
            enabled INTEGER NOT NULL DEFAULT 1,
            filters TEXT NOT NULL DEFAULT '{\"match\":\"all\",\"conditions\":[]}',
            actions TEXT NOT NULL DEFAULT '{}',
            creator_id TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT
        );
        CREATE INDEX IF NOT EXISTS rules_team ON rules(team_id, kind, position);
        CREATE TABLE IF NOT EXISTS triage_shifts (
            id TEXT PRIMARY KEY,
            team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            starts_at TEXT NOT NULL,
            ends_at TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS triage_shifts_team ON triage_shifts(team_id, starts_at);
        -- Server-written notes in an issue's history that no op carries: a triage rule action
        -- that was skipped, and why (history.rs).
        CREATE TABLE IF NOT EXISTS issue_history_notes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            issue_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            field TEXT,
            data TEXT NOT NULL DEFAULT '{}',
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS issue_history_notes_issue ON issue_history_notes(issue_id, id);",
    )?;
    let has: bool = conn.query_row("SELECT COUNT(*) > 0 FROM pragma_table_info('rules') WHERE name = 'author_id'", [], |r| r.get(0))?;
    if !has {
        conn.execute_batch("ALTER TABLE rules ADD COLUMN author_id TEXT; UPDATE rules SET author_id = creator_id WHERE creator_id != '';")?;
    }
    Ok(())
}

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

fn ts_ms(s: &str) -> Option<i64> {
    s.parse::<Timestamp>().ok().map(|t| t.as_millisecond())
}

// ---- checks before a write ----------------------------------------------------------------

/// Checks and fills in rules, shifts, the team settings and an issue's manual SLA.
pub(crate) fn before_write(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if m.kind == "delete" {
        return Ok(());
    }
    match entity.name {
        "rules" => check_rule(tx, ctx, m, data),
        "triage_shifts" => check_shift(tx, ctx, m, data),
        "teams" => {
            if let Some(v) = data.get("triage_duty_mode")
                && !v.as_str().is_some_and(|s| DUTY_MODES.contains(&s))
            {
                return fail(m, "triage_duty_mode must be assign or alert");
            }
            if let Some(v) = data.get("sla_work_week")
                && !v.as_str().is_some_and(|s| WORK_WEEKS.contains(&s))
            {
                return fail(m, "sla_work_week must be mon_fri or sun_thu");
            }
            for k in ["sla_enabled", "sla_start_at_creation"] {
                if data.get(k).is_some_and(Json::is_null) {
                    data.insert(k.into(), json!(false));
                }
            }
            Ok(())
        }
        "issues" => manual_sla(tx, ctx, m, data),
        _ => Ok(()),
    }
}

fn check_rule(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let before = if m.kind == "update" { read_row(tx, &RULES, &m.id).map_err(db(m))? } else { None };
    if m.kind == "update" && before.is_none() {
        return fail(m, format!("rules '{}' does not exist", m.id));
    }
    let get = |k: &str| data.get(k).cloned().or_else(|| before.as_ref().map(|b| b[k].clone())).unwrap_or(Json::Null);
    if let Some(b) = &before {
        if data.get("kind").is_some_and(|k| *k != b["kind"]) {
            return fail(m, "a rule's kind cannot change");
        }
        if data.get("team_id").is_some_and(|k| *k != b["team_id"]) {
            return fail(m, "a rule cannot move to another team");
        }
    }
    let kind = get("kind").as_str().unwrap_or_default().to_string();
    if !RULE_KINDS.contains(&kind.as_str()) {
        return fail(m, "rule kind must be triage or sla");
    }
    let team = get("team_id").as_str().unwrap_or_default().to_string();
    let exists: i64 = tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1", [&team], |r| r.get(0)).map_err(db(m))?;
    if exists == 0 {
        return fail(m, "team does not exist");
    }
    match data.get("filters") {
        None => {}
        Some(Json::Null) => {
            data.insert("filters".into(), json!({"match": "all", "conditions": []}));
        }
        Some(f) => {
            if let Err(e) = ViewFilter::parse(f) {
                return fail(m, e);
            }
        }
    }
    if let Some(name) = data.get("name").and_then(Json::as_str)
        && name.chars().count() > 200
    {
        return fail(m, "a rule name has at most 200 characters");
    }
    if data.contains_key("actions") || before.is_none() {
        let actions = match data.get("actions") {
            Some(Json::Object(a)) => a.clone(),
            None | Some(Json::Null) => Map::new(),
            Some(_) => return fail(m, "actions must be an object"),
        };
        if kind == "triage" {
            check_triage_actions(tx, m, ctx.actor_id, &team, &actions)?;
        } else {
            check_sla_action(m, &actions)?;
        }
        data.insert("actions".into(), Json::Object(actions));
    }
    let ts = json!(ctx.ts);
    if before.is_none() {
        if !data.contains_key("position") || data["position"].is_null() {
            let max: f64 = tx
                .query_row("SELECT COALESCE(MAX(position), 0) FROM rules WHERE team_id = ?1 AND kind = ?2", params![team, kind], |r| r.get(0))
                .map_err(db(m))?;
            data.insert("position".into(), json!(max + 1.0));
        }
        data.entry("enabled").or_insert(json!(true));
        data.entry("filters").or_insert(json!({"match": "all", "conditions": []}));
        data.insert("creator_id".into(), json!(ctx.actor_id));
        data.insert("created_at".into(), ts.clone());
    }
    if (before.is_none() || data.contains_key("actions") || data.contains_key("filters")) && !ctx.actor_id.is_empty() {
        data.insert("author_id".into(), json!(ctx.actor_id));
    }
    if data.get("enabled").is_some_and(Json::is_null) {
        data.insert("enabled".into(), json!(true));
    }
    data.insert("updated_at".into(), ts);
    Ok(())
}

/// Checks a triage rule's actions, against what `author` can see (the server: everything). What
/// the author can't see is refused with the same words as what doesn't exist.
fn check_triage_actions(tx: &Transaction<'_>, m: &Mutation, author: &str, team: &str, a: &Map<String, Json>) -> Result<(), MutationError> {
    let db = db(m);
    if let Some(k) = a.keys().find(|k| !TRIAGE_ACTIONS.contains(&k.as_str())) {
        return fail(m, format!("unknown triage rule action '{k}'"));
    }
    let access = if author.is_empty() { None } else { Some(crate::access::Access::for_user(tx, author).map_err(&db)?) };
    let sees_team = |t: &str| access.as_ref().is_none_or(|ac| ac.sees_team(t));
    let mut target = team.to_string();
    if let Some(t) = a.get("team_id") {
        let Some(t) = t.as_str() else { return fail(m, "team_id must be a team id") };
        let ok: Option<bool> =
            tx.query_row("SELECT retired_at IS NULL AND deleted_at IS NULL FROM teams WHERE id = ?1", [t], |r| r.get(0)).optional().map_err(&db)?;
        if ok != Some(true) || !sees_team(t) {
            return fail(m, "the rule's team does not exist or is retired");
        }
        target = t.to_string();
    }
    if let Some(s) = a.get("state_id") {
        let st: Option<String> = match s.as_str() {
            Some(s) => tx.query_row("SELECT team_id FROM workflow_states WHERE id = ?1", [s], |r| r.get(0)).optional().map_err(&db)?,
            None => None,
        };
        if st.as_deref() != Some(target.as_str()) {
            return fail(m, "the rule's status must belong to the team the issue ends up in");
        }
    }
    if let Some(u) = a.get("assignee_id") {
        let ok = match u.as_str() {
            Some(u) => can_be_assigned(tx, u, &target).map_err(&db)?,
            None => false,
        };
        if !ok {
            return fail(m, "the rule's assignee must be an active member who can see the team the issue ends up in");
        }
    }
    if let Some(l) = a.get("label_ids") {
        let Some(ids) = l.as_array().filter(|ids| !ids.is_empty()) else { return fail(m, "label_ids must be a list of label ids") };
        for id in ids {
            let label: Option<Option<String>> = match id.as_str() {
                Some(id) => tx.query_row("SELECT team_id FROM labels WHERE id = ?1 AND is_group = 0", [id], |r| r.get(0)).optional().map_err(&db)?,
                None => None,
            };
            if !label.is_some_and(|t| t.as_deref().is_none_or(sees_team)) {
                return fail(m, "a rule's label does not exist");
            }
        }
    }
    if let Some(p) = a.get("project_id") {
        let row = match p.as_str() {
            Some(p) => read_row(tx, &schema::PROJECTS, p).map_err(&db)?,
            None => None,
        };
        let seen = match (&row, &access) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(r), Some(ac)) => ac.sees_row(tx, "projects", r).map_err(&db)?,
        };
        if !seen {
            return fail(m, "the rule's project does not exist");
        }
    }
    if let Some(p) = a.get("priority")
        && !p.as_i64().is_some_and(|p| (0..=4).contains(&p))
    {
        return fail(m, "the rule's priority must be 0-4");
    }
    if let Some(d) = a.get("delegate_id") {
        let Some(d) = d.as_str() else { return fail(m, "delegate_id must be an agent's id") };
        if let Some(why) = crate::agent_apps::delegate_problem(tx, d, Some(&target)).map_err(&db)? {
            return fail(m, why);
        }
        if let Some(a) = crate::agent_apps::agent(tx, d).map_err(&db)?.filter(|a| a.private) {
            return fail(m, format!("{} takes work only from the person who connected it, so a rule can't hand it issues", a.name));
        }
    }
    Ok(())
}

/// An SLA rule's duration, or `None` for a rule that removes the SLA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Duration {
    pub value: i64,
    pub unit: Unit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Hours,
    Days,
    BusinessDays,
    Weeks,
}

fn sla_action(a: &Map<String, Json>) -> Result<Option<Duration>, String> {
    match a.get("sla") {
        Some(Json::String(s)) if s == "remove" => Ok(None),
        Some(Json::Object(d)) => {
            let value = d.get("value").and_then(Json::as_i64).filter(|v| (1..=10_000).contains(v)).ok_or("an SLA needs a whole number from 1 to 10000")?;
            let unit = match d.get("unit").and_then(Json::as_str) {
                Some("hours") => Unit::Hours,
                Some("days") => Unit::Days,
                Some("business_days") => Unit::BusinessDays,
                Some("weeks") => Unit::Weeks,
                _ => return Err("an SLA unit is hours, days, business_days or weeks".into()),
            };
            Ok(Some(Duration { value, unit }))
        }
        _ => Err("an SLA rule needs actions {\"sla\": {\"value\": n, \"unit\": …}} or {\"sla\": \"remove\"}".into()),
    }
}

fn check_sla_action(m: &Mutation, a: &Map<String, Json>) -> Result<(), MutationError> {
    if let Some(k) = a.keys().find(|k| *k != "sla") {
        return fail(m, format!("unknown SLA rule action '{k}'"));
    }
    sla_action(a).map(|_| ()).or_else(|e| fail(m, e))
}

fn check_shift(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let before = if m.kind == "update" { read_row(tx, &TRIAGE_SHIFTS, &m.id).map_err(db(m))? } else { None };
    let get = |data: &Map<String, Json>, k: &str| data.get(k).cloned().or_else(|| before.as_ref().map(|b| b[k].clone())).unwrap_or(Json::Null);
    let team = get(data, "team_id").as_str().unwrap_or_default().to_string();
    let user = get(data, "user_id").as_str().unwrap_or_default().to_string();
    if before.as_ref().is_some_and(|b| b["team_id"].as_str() != Some(team.as_str())) {
        return fail(m, "a shift cannot move to another team");
    }
    let mut norm = |k: &str| -> Result<i64, MutationError> {
        let Some(ms) = get(data, k).as_str().and_then(ts_ms) else { return Err(MutationError { mutation_id: m.mutation_id.clone(), message: format!("{k} must be a timestamp") }) };
        if data.contains_key(k) {
            data.insert(k.into(), json!(format_ts(ms)));
        }
        Ok(ms)
    };
    let (start, end) = (norm("starts_at")?, norm("ends_at")?);
    if end <= start {
        return fail(m, "a shift must end after it starts");
    }
    let member: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM users u JOIN team_members t ON t.user_id = u.id AND t.team_id = ?1 WHERE u.id = ?2 AND u.kind = 'person' AND u.active = 1",
            params![team, user],
            |r| r.get(0),
        )
        .map_err(db(m))?;
    if member == 0 && (data.contains_key("user_id") || before.is_none()) {
        return fail(m, "only active members of the team can be on its triage schedule");
    }
    if before.is_none() {
        data.insert("created_at".into(), json!(ctx.ts));
    }
    Ok(())
}

/// Writing `sla_breaches_at` applies or removes an SLA by hand; a due date replaces it.
fn manual_sla(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let before = if m.kind == "update" { read_row(tx, &schema::ISSUES, &m.id).map_err(db(m))? } else { None };
    let had_sla = before.as_ref().is_some_and(|b| b["sla_breaches_at"].is_string());
    let clear = |data: &mut Map<String, Json>| {
        for k in ["sla_started_at", "sla_breaches_at", "sla_medium_risk_at", "sla_high_risk_at"] {
            data.insert(k.into(), Json::Null);
        }
        data.insert("sla_rule_id".into(), json!(NONE));
    };
    match data.get("sla_breaches_at").cloned() {
        None => {
            if data.get("due_date").is_some_and(Json::is_string) && had_sla {
                clear(data);
            }
        }
        Some(Json::Null) => {
            if had_sla { clear(data) } else { data.remove("sla_breaches_at"); }
        }
        Some(Json::String(s)) => {
            let Some(breach) = ts_ms(&s) else { return fail(m, "sla_breaches_at must be a timestamp") };
            if breach <= ctx.now_ms {
                return fail(m, "an SLA deadline must be in the future");
            }
            if data.get("due_date").is_some_and(Json::is_string) {
                return fail(m, "an issue has an SLA or a due date, not both");
            }
            let (medium, high) = risk_points(ctx.now_ms, breach);
            data.insert("sla_started_at".into(), json!(ctx.ts));
            data.insert("sla_breaches_at".into(), json!(format_ts(breach)));
            data.insert("sla_medium_risk_at".into(), json!(format_ts(medium)));
            data.insert("sla_high_risk_at".into(), json!(format_ts(high)));
            data.insert("sla_rule_id".into(), json!(MANUAL));
            if before.as_ref().is_none_or(|b| !b["due_date"].is_null()) {
                data.insert("due_date".into(), Json::Null);
            }
        }
        Some(_) => return fail(m, "sla_breaches_at must be a timestamp"),
    }
    Ok(())
}

/// Whether `user` is an active person who can see `team` (so can be assigned its issues).
fn can_be_assigned(c: &Connection, user: &str, team: &str) -> rusqlite::Result<bool> {
    let person: bool = c.query_row("SELECT COUNT(*) > 0 FROM users WHERE id = ?1 AND kind = 'person' AND active = 1", [user], |r| r.get(0))?;
    Ok(person && crate::access::visible_team_ids(c, user)?.contains(team))
}

/// Medium risk from half the window, high from three quarters (calendar time).
fn risk_points(start: i64, breach: i64) -> (i64, i64) {
    let span = (breach - start).max(0);
    (start + span / 2, start + span * 3 / 4)
}

// ---- after a write ------------------------------------------------------------------------

thread_local! {
    /// (issue, team) arrivals running on this thread: a rule chain never revisits a team.
    static CHAIN: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
}

/// After an issue or team write applied: run triage rules, triage responsibility and SLA rules.
pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> Result<(), MutationError> {
    let r = match entity.name {
        "issues" if m.kind != "delete" => on_issue(tx, ctx, &m.id, before),
        // A Salesforce case linked to an issue still in triage: its case properties are filters
        // the rules may use (INT-66), so the team's rules run again (not triage responsibility).
        "attachments" if m.kind == "create" => on_case_link(tx, ctx, &m.id),
        "teams" if m.kind != "delete" => default_sla_rules(tx, ctx, &m.id, before, m.mutation_id.as_deref()).and_then(|_| on_team_sla_settings(tx, ctx, &m.id, before)),
        // An SLA rule created, edited or deleted: the team's rule-set SLAs are worked out again.
        "rules" => {
            let row = read_row(tx, &RULES, &m.id).map_err(db(m))?;
            match row.as_ref().or(before) {
                Some(r) if r["kind"] == "sla" => recompute_team_slas(tx, ctx, r["team_id"].as_str().unwrap_or_default()),
                _ => Ok(()),
            }
        }
        _ => Ok(()),
    };
    r.map_err(db(m))
}

/// A team switched its SLAs off: its open issues' rule-set SLAs go. (Other SLA settings, like the
/// work week, apply to deadlines worked out from then on; existing ones stay.)
fn on_team_sla_settings(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team: &str, before: Option<&Json>) -> rusqlite::Result<()> {
    let Some(before) = before else { return Ok(()) };
    let Some(after) = read_row(tx, &schema::TEAMS, team)? else { return Ok(()) };
    if before["sla_enabled"] == json!(true) && after["sla_enabled"] != json!(true) {
        recompute_team_slas(tx, ctx, team)?;
    }
    Ok(())
}

/// Work out again (or clear) the SLA of every open issue in `team` whose SLA a rule set.
fn recompute_team_slas(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team: &str) -> rusqlite::Result<()> {
    let ids: Vec<String> = tx
        .prepare("SELECT id FROM issues WHERE team_id = ?1 AND sla_rule_id IS NOT NULL AND sla_rule_id NOT IN (?2, ?3) AND trashed_at IS NULL AND archived_at IS NULL")?
        .query_map(params![team, MANUAL, NONE], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in ids {
        apply_sla(tx, ctx, &id)?;
    }
    Ok(())
}

fn state_type(tx: &Connection, state: Option<&str>) -> rusqlite::Result<Option<String>> {
    match state {
        Some(s) => tx.query_row("SELECT type FROM workflow_states WHERE id = ?1", [s], |r| r.get(0)).optional(),
        None => Ok(None),
    }
}

fn on_issue(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, id: &str, before: Option<&Json>) -> rusqlite::Result<()> {
    let Some(after) = read_row(tx, &schema::ISSUES, id)? else { return Ok(()) };
    if after["trashed_at"].is_string() || after["archived_at"].is_string() {
        return Ok(());
    }
    let imported = ctx.client_id == Some(crate::imports::CLIENT_ID);
    if !imported && !ctx.actor_id.is_empty() {
        let team = after["team_id"].as_str().unwrap_or_default().to_string();
        let now_triage = state_type(tx, after["state_id"].as_str())?.as_deref() == Some("triage");
        let arrived = now_triage
            && match before {
                None => true,
                Some(b) => b["team_id"] != after["team_id"] || state_type(tx, b["state_id"].as_str())?.as_deref() != Some("triage"),
            };
        if arrived {
            arrive(tx, ctx, id, &team)?;
        }
    }
    apply_sla(tx, ctx, id)
}

fn team_zone(tx: &Connection, team: &str) -> rusqlite::Result<jiff::tz::TimeZone> {
    let tz: Option<String> = tx.query_row("SELECT timezone FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional()?;
    Ok(crate::cycles::zone(tz.as_deref().unwrap_or("UTC")))
}

struct Rule {
    id: String,
    name: String,
    /// Whose access the rule acts within ("" for the server's own rules).
    author: String,
    filter: ViewFilter,
    actions: Map<String, Json>,
}

/// A team's enabled rules of one kind, in order. A rule whose stored filter no longer parses
/// never matches.
fn rules_of(tx: &Connection, team: &str, kind: &str) -> rusqlite::Result<Vec<Rule>> {
    let mut stmt = tx.prepare_cached(
        "SELECT id, filters, actions, COALESCE(name, ''), COALESCE(author_id, creator_id, '') FROM rules WHERE team_id = ?1 AND kind = ?2 AND enabled = 1 ORDER BY position, created_at, id",
    )?;
    let rows: Vec<(String, String, String, String, String)> = stmt.query_map(params![team, kind], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<Result<_, _>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, f, a, name, author)| {
            let filter = ViewFilter::parse(&serde_json::from_str::<Json>(&f).ok()?).ok()?;
            let actions = serde_json::from_str::<Json>(&a).ok()?.as_object()?.clone();
            Some(Rule { id, name, author, filter, actions })
        })
        .collect())
}

/// What the matching triage rules would set on `issue` (only what differs), with the rules that
/// matched. Every match applies in order; a field an earlier rule set stays; labels add up.
pub fn triage_changes(issue: &Json, rules: &[(ViewFilter, Map<String, Json>)], snap: &Snapshot, now_ms: i64, tz: &jiff::tz::TimeZone) -> (Map<String, Json>, Vec<usize>) {
    let mut set = Map::new();
    let mut matched = vec![];
    let mut labels: Vec<Json> = issue["label_ids"].as_array().cloned().unwrap_or_default();
    let mut labels_changed = false;
    for (i, (filter, actions)) in rules.iter().enumerate() {
        if !filter.matches(issue, snap, now_ms, tz) {
            continue;
        }
        matched.push(i);
        for (k, v) in actions {
            if k == "label_ids" {
                for l in v.as_array().into_iter().flatten() {
                    if !labels.contains(l) {
                        labels.push(l.clone());
                        labels_changed = true;
                    }
                }
            } else if !set.contains_key(k) {
                set.insert(k.clone(), v.clone());
            }
        }
    }
    set.retain(|k, v| issue.get(k) != Some(v));
    if labels_changed {
        set.insert("label_ids".into(), Json::Array(labels));
    }
    (set, matched)
}

/// What each matching triage rule would change on `issue`, rule by rule in order: the fields it
/// is the first to set (and that differ), and in `label_ids` only the labels it adds.
pub fn triage_plan(issue: &Json, rules: &[(ViewFilter, Map<String, Json>)], snap: &Snapshot, now_ms: i64, tz: &jiff::tz::TimeZone) -> Vec<(usize, Map<String, Json>)> {
    let mut claimed: Vec<String> = vec![];
    let mut labels: Vec<Json> = issue["label_ids"].as_array().cloned().unwrap_or_default();
    let mut out = vec![];
    for (i, (filter, actions)) in rules.iter().enumerate() {
        if !filter.matches(issue, snap, now_ms, tz) {
            continue;
        }
        let mut mine = Map::new();
        for (k, v) in actions {
            if k == "label_ids" {
                let added: Vec<Json> = v.as_array().into_iter().flatten().filter(|l| !labels.contains(l)).cloned().collect();
                if !added.is_empty() {
                    labels.extend(added.iter().cloned());
                    mine.insert(k.clone(), Json::Array(added));
                }
            } else if !claimed.contains(k) {
                claimed.push(k.clone());
                if issue.get(k) != Some(v) {
                    mine.insert(k.clone(), v.clone());
                }
            }
        }
        out.push((i, mine));
    }
    out
}

/// What applies of one rule's changes, and what is skipped: (field, why).
type Vetted = (Map<String, Json>, Vec<(String, String)>);

/// One rule's changes as its author may still make them now: (what applies, what is skipped and
/// why). `label_ids` comes back as the issue's whole new list.
fn vet(tx: &Transaction<'_>, author: &str, issue: &Json, changes: &Map<String, Json>) -> rusqlite::Result<Vetted> {
    let team_now = issue["team_id"].as_str().unwrap_or_default().to_string();
    let current: Vec<Json> = issue["label_ids"].as_array().cloned().unwrap_or_default();
    let full_labels = |added: &[Json]| {
        let mut l = current.clone();
        l.extend(added.iter().filter(|x| !current.contains(x)).cloned());
        Json::Array(l)
    };
    if author.is_empty() {
        let mut all = changes.clone();
        if let Some(added) = changes.get("label_ids").and_then(Json::as_array) {
            all.insert("label_ids".into(), full_labels(added));
        }
        return Ok((all, vec![]));
    }
    let skip_all = |why: &str| (Map::new(), changes.keys().map(|k| (k.clone(), why.to_string())).collect::<Vec<_>>());
    if crate::auth::role_of(tx, author)?.is_none() {
        return Ok(skip_all("the rule's author is no longer an active member"));
    }
    let access = crate::access::Access::for_user(tx, author)?;
    if !access.sees_team(&team_now) {
        return Ok(skip_all("the rule's author can no longer see this team"));
    }
    let mut out = Map::new();
    let mut skipped: Vec<(String, String)> = vec![];
    let mut target = team_now.clone();
    if let Some(t) = changes.get("team_id").and_then(Json::as_str) {
        let live: bool = tx.query_row("SELECT retired_at IS NULL AND deleted_at IS NULL FROM teams WHERE id = ?1", [t], |r| r.get(0)).optional()?.unwrap_or(false);
        if live && access.sees_team(t) {
            out.insert("team_id".into(), json!(t));
            target = t.to_string();
        } else {
            skipped.push(("team_id".into(), "the rule's author can no longer move issues into that team".into()));
        }
    }
    if let Some(s) = changes.get("state_id").and_then(Json::as_str) {
        let st: Option<String> = tx.query_row("SELECT team_id FROM workflow_states WHERE id = ?1", [s], |r| r.get(0)).optional()?;
        if st.as_deref() == Some(target.as_str()) {
            out.insert("state_id".into(), json!(s));
        } else {
            skipped.push(("state_id".into(), "that status belongs to a team the issue isn't in".into()));
        }
    }
    if let Some(u) = changes.get("assignee_id").and_then(Json::as_str) {
        if can_be_assigned(tx, u, &target)? {
            out.insert("assignee_id".into(), json!(u));
        } else {
            skipped.push(("assignee_id".into(), "the assignee is no longer an active member who can see this team".into()));
        }
    }
    if let Some(p) = changes.get("project_id").and_then(Json::as_str) {
        match read_row(tx, &schema::PROJECTS, p)? {
            Some(row) if access.sees_row(tx, "projects", &row)? => {
                out.insert("project_id".into(), json!(p));
            }
            _ => skipped.push(("project_id".into(), "the rule's author can no longer see that project".into())),
        }
    }
    if let Some(added) = changes.get("label_ids").and_then(Json::as_array) {
        let mut kept = vec![];
        for l in added {
            let team: Option<Option<String>> = match l.as_str() {
                Some(id) => tx.query_row("SELECT team_id FROM labels WHERE id = ?1", [id], |r| r.get(0)).optional()?,
                None => None,
            };
            if team.is_some_and(|t| t.as_deref().is_none_or(|t| access.sees_team(t))) {
                kept.push(l.clone());
            } else {
                skipped.push(("label_ids".into(), "the rule's author can no longer see one of its labels".into()));
            }
        }
        if !kept.is_empty() {
            out.insert("label_ids".into(), full_labels(&kept));
        }
    }
    for (k, v) in changes {
        if !matches!(k.as_str(), "team_id" | "state_id" | "assignee_id" | "project_id" | "label_ids") {
            out.insert(k.clone(), v.clone());
        }
    }
    Ok((out, skipped))
}

/// Record in the issue's history that a rule's action was skipped, and why.
fn note_skipped(tx: &Connection, ctx: &Ctx<'_>, issue: &str, rule: &Rule, field: &str, why: &str) -> rusqlite::Result<()> {
    tracing::info!("triage rule {} skipped {field} on {issue}: {why}", rule.id);
    crate::history::note(tx, issue, "rule_skipped", Some(field), &json!({ "rule_id": rule.id, "rule_name": rule.name, "reason": why }), &ctx.ts)
}

fn arrive(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue: &str, team: &str) -> rusqlite::Result<()> {
    arrive_with(tx, ctx, issue, team, true)
}

fn on_case_link(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, attachment: &str) -> rusqlite::Result<()> {
    let Some(a) = read_row(tx, &schema::ATTACHMENTS, attachment)? else { return Ok(()) };
    if a["source"].as_str() != Some("salesforce") || ctx.actor_id.is_empty() {
        return Ok(());
    }
    let Some(issue) = a["issue_id"].as_str().and_then(|i| read_row(tx, &schema::ISSUES, i).ok().flatten()) else { return Ok(()) };
    if issue["trashed_at"].is_string() || issue["archived_at"].is_string() || state_type(tx, issue["state_id"].as_str())?.as_deref() != Some("triage") {
        return Ok(());
    }
    let (id, team) = (issue["id"].as_str().unwrap_or_default().to_string(), issue["team_id"].as_str().unwrap_or_default().to_string());
    arrive_with(tx, ctx, &id, &team, false)
}

fn arrive_with(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue: &str, team: &str, duty_too: bool) -> rusqlite::Result<()> {
    let key = (issue.to_string(), team.to_string());
    let refused = CHAIN.with(|c| {
        let c = c.borrow();
        c.contains(&key) || c.iter().filter(|(i, _)| i == issue).count() >= MAX_CHAIN
    });
    if refused {
        tracing::warn!("triage rules: {issue} came back to team {team}; the chain stops here");
        return Ok(());
    }
    CHAIN.with(|c| c.borrow_mut().push(key.clone()));
    let out = arrive_inner(tx, ctx, issue, team, duty_too);
    CHAIN.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(i) = c.iter().rposition(|k| *k == key) {
            c.remove(i);
        }
    });
    out
}

fn arrive_inner(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue: &str, team: &str, duty_too: bool) -> rusqlite::Result<()> {
    let rules = rules_of(tx, team, "triage")?;
    // Who was assigned when it arrived: a delegation needs someone assigned automatically now.
    let assignee_at_arrival: Option<String> = tx.query_row("SELECT assignee_id FROM issues WHERE id = ?1", [issue], |r| r.get(0)).optional()?.flatten();
    let mut delegation: Option<(usize, Json)> = None;
    if !rules.is_empty() {
        let Some(row) = read_row(tx, &schema::ISSUES, issue)? else { return Ok(()) };
        let entities = crate::saved_views::issue_entities(tx, issue, &row, None)?;
        let snap = Snapshot::from_entities(&entities, None);
        let pairs: Vec<(ViewFilter, Map<String, Json>)> = rules.iter().map(|r| (r.filter.clone(), r.actions.clone())).collect();
        // Each matching rule applies on its own, in order, within its author's current access:
        // what can't apply is skipped and recorded, never undoing the others.
        for (i, changes) in triage_plan(&row, &pairs, &snap, ctx.now_ms, &team_zone(tx, team)?) {
            if changes.is_empty() {
                continue;
            }
            let rule = &rules[i];
            let mut changes = changes;
            // Handing to an agent waits until the rules and triage responsibility have assigned.
            if let Some(d) = changes.remove("delegate_id") {
                delegation.get_or_insert((i, d));
            }
            if changes.is_empty() {
                continue;
            }
            let Some(now) = read_row(tx, &schema::ISSUES, issue)? else { break };
            let (mut set, skipped) = vet(tx, &rule.author, &now, &changes)?;
            for (field, why) in &skipped {
                note_skipped(tx, ctx, issue, rule, field, why)?;
            }
            set.retain(|k, v| now.get(k) != Some(v));
            if set.is_empty() {
                continue;
            }
            system_user(tx, ctx)?;
            tracing::debug!("triage rule {} on {issue}: {set:?}", rule.id);
            let m = Mutation { mutation_id: None, entity: "issues".into(), id: issue.to_string(), kind: "update".into(), data: set };
            if let Some(why) = apply_as_reason(tx, ctx, SYSTEM_USER, Some("triage-rule"), &m)? {
                for field in m.data.keys() {
                    note_skipped(tx, ctx, issue, rule, field, &why)?;
                }
            }
        }
    }
    // Still in this team's triage with nobody assigned: triage responsibility.
    let Some(row) = read_row(tx, &schema::ISSUES, issue)? else { return Ok(()) };
    let here = row["team_id"].as_str() == Some(team) && state_type(tx, row["state_id"].as_str())?.as_deref() == Some("triage");
    if duty_too && here && row["assignee_id"].is_null() {
        duty(tx, ctx, issue, team)?;
    }
    if let Some((i, agent)) = delegation {
        delegate(tx, ctx, issue, &rules[i], &agent, assignee_at_arrival.as_deref())?;
    }
    Ok(())
}

/// A triage rule's hand-off to an agent (AUTO-43): only with a teammate assigned automatically
/// during this arrival (by a rule or triage responsibility), whose identity the agent's session
/// takes. An assignment made before (by hand) doesn't count.
fn delegate(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue: &str, rule: &Rule, agent: &Json, before: Option<&str>) -> rusqlite::Result<()> {
    let Some(row) = read_row(tx, &schema::ISSUES, issue)? else { return Ok(()) };
    let Some(agent) = agent.as_str() else { return Ok(()) };
    if row["delegate_id"].as_str() == Some(agent) {
        return Ok(());
    }
    let now = row["assignee_id"].as_str();
    let automatic = before.is_none() && now.is_some();
    if !automatic {
        let why = if before.is_some() {
            "the issue was already assigned by hand; an agent takes the identity of a teammate a rule or triage responsibility assigns"
        } else {
            "nobody was assigned automatically; add an assignee to a rule or set up triage responsibility so the agent has a teammate's identity"
        };
        return note_skipped(tx, ctx, issue, rule, "delegate_id", why);
    }
    let team = row["team_id"].as_str().unwrap_or_default();
    if let Some(why) = crate::agent_apps::delegate_problem(tx, agent, Some(team))? {
        return note_skipped(tx, ctx, issue, rule, "delegate_id", &why);
    }
    system_user(tx, ctx)?;
    let m = Mutation { mutation_id: None, entity: "issues".into(), id: issue.to_string(), kind: "update".into(), data: Map::from_iter([("delegate_id".to_string(), json!(agent))]) };
    if let Some(why) = apply_as_reason(tx, ctx, SYSTEM_USER, Some("triage-rule"), &m)? {
        note_skipped(tx, ctx, issue, rule, "delegate_id", &why)?;
    }
    Ok(())
}

/// Whether `user` can take `team`'s triage duty at `now`: an active person in the team who is
/// not away.
fn available(c: &Connection, team: &str, user: &str, now: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT COUNT(*) FROM users u JOIN team_members m ON m.user_id = u.id AND m.team_id = ?1 \
         WHERE u.id = ?2 AND u.kind = 'person' AND u.active = 1 AND (u.away_until IS NULL OR u.away_until <= ?3)",
        params![team, user, now],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
}

/// Who is on `team`'s triage duty at `now_ms`, in order: the people on a shift that covers now
/// (the custom schedule), else the team's list. People who cannot take it are skipped.
pub fn on_duty(c: &Connection, team: &str, now_ms: i64) -> rusqlite::Result<Vec<String>> {
    let now = format_ts(now_ms);
    let shifts: Vec<String> = c
        .prepare_cached("SELECT user_id FROM triage_shifts WHERE team_id = ?1 AND starts_at <= ?2 AND ends_at > ?2 ORDER BY starts_at, created_at, id")?
        .query_map(params![team, now], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let listed: Vec<String> = if shifts.is_empty() {
        let raw: Option<String> = c.query_row("SELECT triage_owner_ids FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional()?.flatten();
        raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default()
    } else {
        shifts
    };
    let mut out: Vec<String> = vec![];
    for id in listed {
        if !out.contains(&id) && available(c, team, &id, &now)? {
            out.push(id);
        }
    }
    Ok(out)
}

/// The next person in turn after `last` (round robin); the first when `last` is not on duty.
pub fn next_in_turn(on_duty: &[String], last: Option<&str>) -> Option<String> {
    let i = last.and_then(|l| on_duty.iter().position(|o| o == l)).map_or(0, |i| (i + 1) % on_duty.len().max(1));
    on_duty.get(i).cloned()
}

fn duty(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue: &str, team: &str) -> rusqlite::Result<()> {
    let people = on_duty(tx, team, ctx.now_ms)?;
    if people.is_empty() {
        return Ok(());
    }
    let (mode, last): (Option<String>, Option<String>) =
        tx.query_row("SELECT triage_duty_mode, triage_rotation_last FROM teams WHERE id = ?1", [team], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if mode.as_deref() == Some("alert") {
        for p in &people {
            crate::inbox::notify_about(tx, ctx, p, "triage_duty", &[crate::targets::Target::Issue(issue.to_string())], None, json!({"team_id": team}), None)?;
        }
        return Ok(());
    }
    let Some(next) = next_in_turn(&people, last.as_deref()) else { return Ok(()) };
    system_user(tx, ctx)?;
    let m = Mutation { mutation_id: None, entity: "issues".into(), id: issue.to_string(), kind: "update".into(), data: Map::from_iter([("assignee_id".to_string(), json!(next))]) };
    if apply_as(tx, ctx, SYSTEM_USER, Some("triage-duty"), &m)? {
        tx.execute("UPDATE teams SET triage_rotation_last = ?2 WHERE id = ?1", params![team, next])?;
        record(tx, ctx, &schema::TEAMS, team, None)?;
    }
    Ok(())
}

// ---- SLAs ---------------------------------------------------------------------------------

/// Whether `d` is a work day of `week` (`mon_fri` or `sun_thu`).
fn work_day(week: &str, d: Weekday) -> bool {
    match week {
        "sun_thu" => !matches!(d, Weekday::Friday | Weekday::Saturday),
        _ => !matches!(d, Weekday::Saturday | Weekday::Sunday),
    }
}

/// `start` plus `ms` of work-week time in `tz`: time on days off does not count.
pub fn add_work_time(start_ms: i64, ms: i64, week: &str, tz: &jiff::tz::TimeZone) -> i64 {
    let mut t = start_ms;
    let mut left = ms;
    for _ in 0..20_000 {
        let date = crate::cycles::local_date(t, tz);
        let next = date.tomorrow().map(|d| crate::cycles::midnight(d, tz)).unwrap_or(t + DAY_MS);
        if work_day(week, date.weekday()) {
            if left <= next - t {
                return t + left;
            }
            left -= next - t;
        }
        t = next;
    }
    t + left
}

/// (medium risk, high risk, breach) for a window of `d` starting at `start_ms`.
pub fn deadline(start_ms: i64, d: Duration, week: &str, tz: &jiff::tz::TimeZone) -> (i64, i64, i64) {
    let unit = match d.unit {
        Unit::Hours => HOUR_MS,
        Unit::Days | Unit::BusinessDays => DAY_MS,
        Unit::Weeks => 7 * DAY_MS,
    };
    let span = d.value * unit;
    if d.unit == Unit::BusinessDays {
        let at = |ms: i64| add_work_time(start_ms, ms, week, tz);
        (at(span / 2), at(span * 3 / 4), at(span))
    } else {
        let breach = start_ms + span;
        let (m, h) = risk_points(start_ms, breach);
        (m, h, breach)
    }
}

fn apply_sla(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, id: &str) -> rusqlite::Result<()> {
    let Some(issue) = read_row(tx, &schema::ISSUES, id)? else { return Ok(()) };
    let team = issue["team_id"].as_str().unwrap_or_default().to_string();
    let settings: Option<(bool, String, bool)> = tx
        .query_row("SELECT sla_enabled, sla_work_week, sla_start_at_creation FROM teams WHERE id = ?1", [&team], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let Some((enabled, week, from_creation)) = settings else { return Ok(()) };
    let current = issue["sla_rule_id"].as_str().map(str::to_string);
    if matches!(current.as_deref(), Some(MANUAL | NONE)) {
        return Ok(());
    }
    let ty = state_type(tx, issue["state_id"].as_str())?;
    if matches!(ty.as_deref(), Some("completed" | "canceled")) {
        return Ok(()); // a finished issue keeps its SLA: achieved or failed
    }
    if !enabled {
        // SLAs are off here (turned off, or the issue moved into a team without them): a rule's
        // SLA goes.
        if current.is_none() {
            return Ok(());
        }
        for k in ["sla_started_at", "sla_breaches_at", "sla_medium_risk_at", "sla_high_risk_at", "sla_rule_id"] {
            tx.execute(&format!("UPDATE issues SET {k} = NULL WHERE id = ?1"), [id])?;
        }
        return record(tx, ctx, &schema::ISSUES, id, None);
    }
    if ty.as_deref() == Some("triage") && !from_creation {
        return Ok(()); // the timer starts when the issue leaves triage
    }
    let rules = rules_of(tx, &team, "sla")?;
    let tz = team_zone(tx, &team)?;
    let first = if rules.is_empty() {
        None
    } else {
        let entities = crate::saved_views::issue_entities(tx, id, &issue, None)?;
        let snap = Snapshot::from_entities(&entities, None);
        rules.iter().find(|r| r.filter.matches(&issue, &snap, ctx.now_ms, &tz))
    };
    let target: Option<(String, Duration)> = first.and_then(|r| sla_action(&r.actions).ok().flatten().map(|d| (r.id.clone(), d)));
    let mut set: Vec<(&str, Json)> = vec![];
    match target {
        None => {
            if current.is_some() {
                for k in ["sla_started_at", "sla_breaches_at", "sla_medium_risk_at", "sla_high_risk_at", "sla_rule_id"] {
                    set.push((k, Json::Null));
                }
            }
        }
        Some((rule, d)) => {
            let created = issue["created_at"].as_str().and_then(ts_ms).unwrap_or(ctx.now_ms);
            let start = if from_creation {
                created
            } else {
                issue["sla_started_at"].as_str().filter(|_| current.is_some()).and_then(ts_ms).unwrap_or(ctx.now_ms)
            };
            let (medium, high, breach) = deadline(start, d, &week, &tz);
            set = vec![
                ("sla_started_at", json!(format_ts(start))),
                ("sla_breaches_at", json!(format_ts(breach))),
                ("sla_medium_risk_at", json!(format_ts(medium))),
                ("sla_high_risk_at", json!(format_ts(high))),
                ("sla_rule_id", json!(rule)),
            ];
        }
    }
    set.retain(|(k, v)| issue[*k] != *v);
    if set.is_empty() {
        return Ok(());
    }
    for (k, v) in &set {
        tx.execute(&format!("UPDATE issues SET {k} = ?2 WHERE id = ?1"), params![id, v.as_str()])?;
    }
    record(tx, ctx, &schema::ISSUES, id, None)
}

/// Turning SLAs on for a team without SLA rules adds the defaults: Urgent 24 hours, High 1 week.
fn default_sla_rules(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team: &str, before: Option<&Json>, mid: Option<&str>) -> rusqlite::Result<()> {
    let on: bool = tx.query_row("SELECT sla_enabled FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional()?.unwrap_or(false);
    let was = before.and_then(|b| b["sla_enabled"].as_bool()).unwrap_or(false);
    if !on || was {
        return Ok(());
    }
    let n: i64 = tx.query_row("SELECT COUNT(*) FROM rules WHERE team_id = ?1 AND kind = 'sla'", [team], |r| r.get(0))?;
    if n > 0 {
        return Ok(());
    }
    let defaults = [("Urgent issues", "1", 24, "hours"), ("High priority issues", "2", 1, "weeks")];
    for (i, (name, priority, value, unit)) in defaults.iter().enumerate() {
        let id = uuid::Uuid::new_v4().to_string();
        let filters = json!({"match": "all", "conditions": [{"field": "priority", "op": "in", "values": [priority]}]});
        tx.execute(
            "INSERT INTO rules (id, team_id, kind, name, position, enabled, filters, actions, creator_id, created_at, updated_at) VALUES (?1, ?2, 'sla', ?3, ?4, 1, ?5, ?6, ?7, ?8, ?8)",
            params![id, team, name, (i + 1) as f64, filters.to_string(), json!({"sla": {"value": value, "unit": unit}}).to_string(), ctx.actor_id, ctx.ts],
        )?;
        record(tx, ctx, &RULES, &id, mid)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_robin_wraps_and_restarts_when_the_last_left() {
        let p = vec!["a".to_string(), "b".into(), "c".into()];
        assert_eq!(next_in_turn(&p, None).as_deref(), Some("a"));
        assert_eq!(next_in_turn(&p, Some("a")).as_deref(), Some("b"));
        assert_eq!(next_in_turn(&p, Some("c")).as_deref(), Some("a"));
        assert_eq!(next_in_turn(&p, Some("gone")).as_deref(), Some("a"));
        assert_eq!(next_in_turn(&[], Some("a")), None);
    }

    #[test]
    fn business_days_skip_the_weekend_of_each_work_week() {
        let utc = jiff::tz::TimeZone::UTC;
        let ms = |s: &str| s.parse::<Timestamp>().unwrap().as_millisecond();
        // Friday 15:00 plus one business day: Monday 15:00 (Mon-Fri); Sun-Thu starts Sunday at midnight.
        let fri = ms("2026-12-11T15:00:00Z");
        assert_eq!(add_work_time(fri, DAY_MS, "mon_fri", &utc), ms("2026-12-14T15:00:00Z"));
        assert_eq!(add_work_time(fri, DAY_MS, "sun_thu", &utc), ms("2026-12-14T00:00:00Z"));
        // Filed on a Saturday: the clock starts Monday at midnight.
        let sat = ms("2026-12-12T10:00:00Z");
        assert_eq!(add_work_time(sat, 2 * DAY_MS, "mon_fri", &utc), ms("2026-12-16T00:00:00Z"));
        // Risk points are work time too: 2 business days from Friday 15:00 → medium Monday 15:00.
        let (m, h, b) = deadline(fri, Duration { value: 2, unit: Unit::BusinessDays }, "mon_fri", &utc);
        assert_eq!(m, ms("2026-12-14T15:00:00Z"));
        assert_eq!(h, ms("2026-12-15T03:00:00Z"));
        assert_eq!(b, ms("2026-12-15T15:00:00Z"));
        // Calendar units ignore the week.
        let (_, _, b) = deadline(fri, Duration { value: 1, unit: Unit::Weeks }, "mon_fri", &utc);
        assert_eq!(b, ms("2026-12-18T15:00:00Z"));
        // In the team's zone: Friday 23:00 in Zurich is already Saturday after midnight local.
        let zurich = jiff::tz::TimeZone::get("Europe/Zurich").unwrap();
        let late = ms("2026-12-11T22:30:00Z"); // 23:30 Friday local
        assert_eq!(add_work_time(late, HOUR_MS, "mon_fri", &zurich), ms("2026-12-13T23:30:00Z")); // Monday 00:30 local
    }
}
