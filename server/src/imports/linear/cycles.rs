//! Import the schedule separately from its slots. A new team starts with generation off,
//! so the scheduler can extend the source dates without renumbering or retiming them.
use super::{Cycle, Json, json, model};
use crate::{
    cycles, schema,
    store::{Ctx, record},
    time::parse_ts,
};
use jiff::{ToSpan, tz::TimeZone};
use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Schedule {
    pub(crate) enabled: bool,
    timezone: String,
    duration: i64,
    cooldown: i64,
    weekday: i64,
    upcoming: i64,
    started: bool,
    completed: bool,
}

impl Schedule {
    pub(super) fn read(team: &Json) -> Option<Self> {
        let integer = |field: &str, min: i64, max: i64| {
            team[field]
                .as_f64()
                .filter(|v| v.fract() == 0. && (min as f64..=max as f64).contains(v))
                .map(|n| n as i64)
        };
        let timezone = team["timezone"]
            .as_str()
            .filter(|s| s.len() <= 64 && TimeZone::get(s).is_ok())?;
        Some(Self {
            enabled: team["cyclesEnabled"].as_bool()?,
            timezone: timezone.into(),
            duration: integer("cycleDuration", 1, 8)?,
            cooldown: integer("cycleCooldownTime", 0, 4)?,
            weekday: integer("cycleStartDay", 0, 6)?,
            upcoming: integer("upcomingCycleCount", 1, 15)?,
            started: team["cycleIssueAutoAssignStarted"].as_bool()?,
            completed: team["cycleIssueAutoAssignCompleted"].as_bool()?,
        })
    }

    pub(super) fn configure(&self, data: &mut Json) {
        data["timezone"] = json!(self.timezone);
        data["cycle_duration_weeks"] = json!(self.duration);
        data["cycle_cooldown_weeks"] = json!(self.cooldown);
        data["cycle_start_day"] = json!(self.weekday);
        data["upcoming_cycle_count"] = json!(self.upcoming);
        data["cycle_auto_add_started"] = json!(self.started);
        data["cycle_auto_add_completed"] = json!(self.completed);
    }
}

pub(super) fn read(c: &Json, b: &mut model::Bundle) -> Result<(), String> {
    let id = c["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Missing Linear cycle ID.")?;
    let stamp = |field: &str| {
        c[field]
            .as_str()
            .and_then(model::ts)
            .ok_or_else(|| format!("Invalid {field} in Linear cycle {id}."))
    };
    let starts_at = stamp("startsAt")?;
    let ends_at = stamp("endsAt")?;
    if ends_at <= starts_at {
        return Err(format!("Invalid dates in Linear cycle {id}."));
    }
    let completed_at = (!c["completedAt"].is_null())
        .then(|| stamp("completedAt"))
        .transpose()?;
    let archived_at = (!c["archivedAt"].is_null())
        .then(|| stamp("archivedAt"))
        .transpose()?;
    let number = c["number"]
        .as_f64()
        .filter(|n| n.fract() == 0. && (1.0..=i32::MAX as f64).contains(n))
        .map(|n| n as i64);
    // These three arrays share one index per local calendar day. Never shift a later
    // sample onto an earlier day if a single value is missing.
    let history = [
        "scopeHistory",
        "inProgressScopeHistory",
        "completedScopeHistory",
    ]
    .map(|key| c[key].as_array().map(Vec::as_slice).unwrap_or_default());
    let mut progress = vec![];
    let n = history[0].len();
    if history.iter().all(|a| a.len() == n) {
        for i in 0..n {
            let [Some(scope), Some(started), Some(done)] =
                history.map(|a| a[i].as_f64().filter(|v| *v >= 0.))
            else {
                break;
            };
            progress.push([scope, started, done]);
        }
    }
    if history.iter().any(|a| a.len() != progress.len()) {
        progress.clear();
        b.warnings.push(format!(
            "Skipped incomplete progress history for Linear cycle {id}."
        ));
    }
    b.cycles.push(Cycle {
        id: id.into(),
        number,
        starts_at,
        ends_at,
        completed_at,
        archived_at,
        progress,
        name: c["name"].as_str().map(str::to_owned),
        description: c["description"].as_str().map(str::to_owned),
    });
    Ok(())
}

/// Close imported slots after their issue links have passed normal validation but before
/// scheduling and rollover. Only newly inserted cycles enter this list, never reused slots.
pub(crate) fn restore(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    team: &str,
    b: &model::Bundle,
    created: &[(String, &Cycle)],
) -> rusqlite::Result<()> {
    let Some(flow) = b.workflow.as_ref() else {
        return Ok(());
    };
    let zone = flow
        .schedule
        .as_ref()
        .map(|s| cycles::zone(&s.timezone))
        .unwrap_or(TimeZone::UTC);
    let unit = if flow.uses_points() {
        "points"
    } else {
        "issues"
    };
    for (id, cy) in created {
        let closed = cy
            .completed_at
            .as_ref()
            .or_else(|| (cy.ends_at <= ctx.ts).then_some(&cy.ends_at));
        if closed.is_some() || cy.archived_at.is_some() {
            tx.execute(
                "UPDATE cycles SET completed_at=?1, archived_at=?2 WHERE id=?3",
                params![closed, cy.archived_at, id],
            )?;
            record(tx, ctx, &schema::CYCLES, id, None)?;
        }
        let (Some(start), Some(end)) = (parse_ts(&cy.starts_at), parse_ts(&cy.ends_at)) else {
            return Err(rusqlite::Error::InvalidQuery);
        };
        let first = cycles::local_date(start, &zone);
        let last = cycles::local_date(end - 1, &zone);
        let today = cycles::local_date(ctx.now_ms, &zone);
        for (offset, [scope, started, done]) in cy.progress.iter().enumerate() {
            let Ok(day) = first.checked_add((offset as i64).days()) else {
                break;
            };
            if day > last || day > today {
                break;
            }
            let key = format!("{id}:{day}");
            tx.execute("INSERT INTO cycle_snapshots(id,cycle_id,team_id,day,scope,started,completed,unit,updated_at)
                        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![key, id, team, day.to_string(), scope, started, done, unit, ctx.ts])?;
            record(tx, ctx, &schema::CYCLE_SNAPSHOTS, &key, None)?;
        }
        if closed.is_some() && cy.progress.is_empty() {
            cycles::freeze(tx, ctx, id)?;
        }
    }
    Ok(())
}
