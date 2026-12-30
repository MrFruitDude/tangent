//! Project updates, project subscriptions, reactions, reminders and the project activity feed.
//!
//! - **Updates** (`project_updates`): a health (on track, at risk, off track), a Markdown body
//!   (files embed through `/api/files`) and, filled in by the server, a `snapshot` of the
//!   project (progress, target date, lead, milestones) and the `diff` against the previous
//!   update's snapshot: the automatic progress summary. Only the author edits an update; the
//!   author or an admin deletes it. The project row carries the latest `health` and
//!   `last_update_at`.
//! - **Following** (`project_subscriptions`): the creator, the lead and members follow a project
//!   automatically; anyone who can see it can follow or stop. Followers hear about new issues in
//!   the project, description edits, the project closing and new updates. Comments on an update
//!   notify its author and everyone who commented on it before.
//! - **Reactions** (`reactions`): any emoji on an issue, a comment or an update (`targets.rs`).
//! - **Reminders**: a workspace schedule (`workspace_settings.project_update_reminders`: every
//!   `weeks` weeks on `day` (0 = Sunday) at `hour` UTC; 0 weeks = never, the default) that a
//!   project follows, replaces with its own `update_schedule`, or turns off with `{"weeks": 0}`.
//!   `Store::tick` reminds the lead of a started project whose update is due, nudges once more a
//!   day later, and keeps `update_staleness` on the row: "current", "overdue" from the due time,
//!   "missing" after a grace period.
//! - **Activity** (`GET /api/projects/{id}/activity`): updates and property changes (status,
//!   lead, dates, members, milestones…) from the op log, oldest first.
//!
//! Every notification checks that its recipient can see what it is about (`inbox::notify_about`).

use crate::inbox::{mentioned_users, notify_about};
use crate::schema::{self, Entity};
use crate::store::{Ctx, Mutation, MutationError, fail, read_row, record};
use crate::targets::Target;
use crate::time::{DAY_MS, format_ts, parse_ts, weekday};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

/// The `workspace_settings` key holding the workspace reminder schedule.
pub const SETTING: &str = "project_update_reminders";
/// After the due time, a lead gets one more nudge this much later.
pub const NUDGE_MS: i64 = DAY_MS;
/// After the due time, a missing update turns the health grey ("missing") this much later.
pub const GRACE_MS: i64 = 3 * DAY_MS;
const HOUR_MS: i64 = 3_600_000;

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

fn s<'a>(data: &'a Map<String, Json>, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Json::as_str)
}

fn is_admin(tx: &Connection, user: &str) -> rusqlite::Result<bool> {
    Ok(crate::auth::role_of(tx, user)?.as_deref().is_some_and(crate::access::is_admin_role))
}

// ---- writes ------------------------------------------------------------------------------

pub(crate) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let ts = Json::String(ctx.ts.clone());
    match entity.name {
        "project_updates" => {
            let project = s(data, "project_id").unwrap_or_default().to_string();
            let deleted: Option<Option<String>> = tx.query_row("SELECT deleted_at FROM projects WHERE id = ?1", [&project], |r| r.get(0)).optional().map_err(db(m))?;
            match deleted {
                None => return fail(m, "project does not exist"),
                Some(Some(_)) => return fail(m, "that project was deleted; restore it first"),
                Some(None) => {}
            }
            check_health(m, data, true)?;
            if data.get("body").is_none_or(Json::is_null) {
                data.insert("body".into(), json!(""));
            }
            let snap = snapshot(tx, &project).map_err(db(m))?;
            let prev: Option<(String, String)> = tx
                .query_row(
                    "SELECT snapshot, created_at FROM project_updates WHERE project_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    [&project],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(db(m))?;
            let prev = prev.map(|(snap, at)| (serde_json::from_str::<Json>(&snap).unwrap_or(Json::Null), at));
            data.insert("diff".into(), diff(prev.as_ref().map(|(s, a)| (s, a.as_str())), &snap));
            data.insert("snapshot".into(), snap);
            data.insert("user_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        "project_subscriptions" => {
            if data.get("user_id").is_none_or(Json::is_null) {
                data.insert("user_id".into(), json!(ctx.actor_id));
            }
            let user = s(data, "user_id").unwrap_or_default().to_string();
            let project = s(data, "project_id").unwrap_or_default().to_string();
            let person: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE id = ?1 AND kind = 'person'", [&user], |r| r.get(0)).map_err(db(m))?;
            if person == 0 {
                return fail(m, "only workspace members can follow projects");
            }
            if !crate::targets::user_sees(tx, &user, &Target::Project(project)).map_err(db(m))? {
                return fail(m, "that person cannot see this project, so they cannot follow it");
            }
            data.insert("created_at".into(), ts);
        }
        "reactions" => {
            crate::targets::before_create_reaction(ctx.actor_id, &ctx.ts, m, data)?;
            crate::comments::check_reaction_emoji(tx, m, data)?;
            let Some(target) = crate::targets::target_of(&Json::Object(data.clone()), crate::targets::REACTION_TARGETS) else {
                return fail(m, "a reaction needs a target");
            };
            if !ctx.actor_id.is_empty() && !crate::targets::user_sees(tx, ctx.actor_id, &target).map_err(db(m))? {
                return fail(m, "you cannot react to something you cannot see");
            }
            let (col, id) = target.column();
            let dup: i64 = tx
                .query_row(&format!("SELECT COUNT(*) FROM reactions WHERE {col} = ?1 AND user_id = ?2 AND emoji = ?3"), params![id, ctx.actor_id, s(data, "emoji")], |r| r.get(0))
                .map_err(db(m))?;
            if dup > 0 {
                return fail(m, "you already reacted with that emoji");
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn check_health(m: &Mutation, data: &mut Map<String, Json>, creating: bool) -> Result<(), MutationError> {
    match data.get("health") {
        None | Some(Json::Null) if creating => {
            data.insert("health".into(), json!("on_track"));
        }
        Some(Json::Null) => return fail(m, "field 'health' cannot be cleared"),
        Some(Json::String(h)) if schema::PROJECT_HEALTHS.contains(&h.as_str()) => {}
        Some(_) => return fail(m, format!("health must be one of {}", schema::PROJECT_HEALTHS.join(", "))),
        None => {}
    }
    Ok(())
}

pub(crate) fn before_update(
    _tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    m: &Mutation,
    entity: &Entity,
    before: &Json,
    data: &mut Map<String, Json>,
) -> Result<(), MutationError> {
    match entity.name {
        "project_updates" => {
            if before["user_id"].as_str() != Some(ctx.actor_id) {
                return fail(m, "only the author can edit an update");
            }
            if data.contains_key("project_id") && data["project_id"] != before["project_id"] {
                return fail(m, "an update cannot move to another project");
            }
            check_health(m, data, false)?;
            if data.get("body").is_some_and(Json::is_null) {
                data.insert("body".into(), json!(""));
            }
            let changed = ["health", "body"].iter().any(|k| data.get(*k).is_some_and(|v| *v != before[*k]));
            if changed {
                data.insert("updated_at".into(), json!(ctx.ts));
                data.insert("edited_at".into(), json!(ctx.ts));
            }
            Ok(())
        }
        "project_subscriptions" => fail(m, "subscriptions cannot be changed; delete one and create another"),
        "reactions" => fail(m, "reactions cannot be changed; delete one and create another"),
        _ => Ok(()),
    }
}

pub(crate) fn before_delete(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> Result<(), MutationError> {
    let mine = before["user_id"].as_str() == Some(ctx.actor_id) || ctx.actor_id.is_empty();
    match entity.name {
        "project_updates" if !mine && !is_admin(tx, ctx.actor_id).map_err(db(m))? => fail(m, "only the author or an admin can delete an update"),
        "reactions" if !mine => fail(m, "only the person who reacted can remove a reaction"),
        _ => Ok(()),
    }
}

/// A project's `update_schedule`: null (the workspace's), `{"weeks": 0}` (never) or
/// `{"weeks": 1-8, "day": 0-6, "hour": 0-23}`.
pub(crate) fn check_schedule(m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match data.get("update_schedule") {
        None | Some(Json::Null) => Ok(()),
        Some(v) => match Schedule::parse(v) {
            Ok(sched) => {
                data.insert("update_schedule".into(), sched.to_json());
                Ok(())
            }
            Err(e) => fail(m, format!("update_schedule: {e}")),
        },
    }
}

/// Derived fields and notifications after a create (`before` is None) or an update.
pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> rusqlite::Result<()> {
    let mid = m.mutation_id.as_deref();
    // Server housekeeping and imports notify nobody.
    let people = !ctx.actor_id.is_empty() && ctx.client_id != Some(crate::imports::CLIENT_ID);
    match entity.name {
        "project_updates" => {
            let Some(after) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let project = after["project_id"].as_str().unwrap_or_default().to_string();
            refresh_project(tx, ctx, &project, mid)?;
            if !people {
                return Ok(());
            }
            let me = ctx.actor_id.to_string();
            let targets = [Target::Project(project.clone()), Target::ProjectUpdate(m.id.clone())];
            let body = after["body"].as_str().unwrap_or_default();
            let old = mentioned_users(tx, before.and_then(|b| b["body"].as_str()).unwrap_or_default())?;
            let fresh: Vec<String> = mentioned_users(tx, body)?.into_iter().filter(|u| !old.contains(u)).collect();
            for user in &fresh {
                notify_about(tx, ctx, user, "update_mention", &targets, None, json!({}), mid)?;
            }
            if before.is_none() {
                subscribe(tx, ctx, &project, &me, mid)?;
                let health = after["health"].clone();
                for user in subscribers(tx, &project)? {
                    if !fresh.contains(&user) {
                        notify_about(tx, ctx, &user, "project_update", &targets, None, json!({ "health": health }), mid)?;
                    }
                }
            }
        }
        "projects" => {
            let Some(after) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let project = m.id.clone();
            let text = |r: Option<&Json>, k: &str| r.and_then(|r| r[k].as_str()).unwrap_or_default().to_string();
            if before.is_none() && people {
                let me = ctx.actor_id.to_string();
                subscribe(tx, ctx, &project, &me, mid)?;
            }
            // The lead and members follow the project.
            let lead = text(Some(&after), "lead_id");
            if !lead.is_empty() && lead != text(before, "lead_id") {
                subscribe(tx, ctx, &project, &lead, mid)?;
            }
            let ids = |r: Option<&Json>| -> Vec<String> { r.and_then(|r| r["member_ids"].as_array()).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect() };
            let old_members = ids(before);
            for u in ids(Some(&after)).iter().filter(|u| !old_members.contains(u)) {
                subscribe(tx, ctx, &project, u, mid)?;
            }
            let Some(b) = before else {
                return refresh_project(tx, ctx, &project, mid);
            };
            if b["update_schedule"] != after["update_schedule"] || b["status"] != after["status"] || b["deleted_at"] != after["deleted_at"] {
                refresh_project(tx, ctx, &project, mid)?;
            }
            if !people {
                return Ok(());
            }
            let targets = [Target::Project(project.clone())];
            if b["description"] != after["description"] {
                for user in subscribers(tx, &project)? {
                    // Typing saves often: one unread alert per person, project and editor.
                    let pending: i64 = tx.query_row(
                        "SELECT COUNT(*) FROM notifications WHERE user_id = ?1 AND project_id = ?2 AND kind = 'project_description' AND actor_id = ?3 AND read_at IS NULL AND deleted_at IS NULL",
                        params![user, project, ctx.actor_id],
                        |r| r.get(0),
                    )?;
                    if pending == 0 {
                        notify_about(tx, ctx, &user, "project_description", &targets, None, json!({}), mid)?;
                    }
                }
            }
            let closed = |r: &Json| matches!(r["status"].as_str(), Some("completed" | "canceled"));
            if closed(&after) && !closed(b) {
                for user in subscribers(tx, &project)? {
                    notify_about(tx, ctx, &user, "project_closed", &targets, None, json!({ "status": after["status"] }), mid)?;
                }
            }
        }
        "issues" => {
            if !people {
                return Ok(());
            }
            let Some(after) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let Some(project) = after["project_id"].as_str().map(str::to_string) else { return Ok(()) };
            if before.and_then(|b| b["project_id"].as_str()) == Some(project.as_str()) {
                return Ok(());
            }
            // Followers must see the issue itself, not only the project: a project can span a
            // public team while this issue sits in a private one.
            let targets = [Target::Issue(m.id.clone()), Target::Project(project.clone())];
            for user in subscribers(tx, &project)? {
                notify_about(tx, ctx, &user, "project_issue", &targets, None, json!({}), mid)?;
            }
        }
        "comments" => {
            if !people {
                return Ok(());
            }
            let Some(after) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let Some(update) = after["project_update_id"].as_str().map(str::to_string) else { return Ok(()) };
            let Some(project) = crate::targets::update_project(tx, &update)? else { return Ok(()) };
            let targets = [Target::Project(project), Target::ProjectUpdate(update.clone())];
            let data = after["parent_id"].as_str().map_or_else(|| json!({}), |r| json!({ "thread_id": r }));
            let old = mentioned_users(tx, before.and_then(|b| b["body"].as_str()).unwrap_or_default())?;
            let fresh: Vec<String> = mentioned_users(tx, after["body"].as_str().unwrap_or_default())?.into_iter().filter(|u| !old.contains(u)).collect();
            for user in &fresh {
                notify_about(tx, ctx, user, "update_mention", &targets, Some(&m.id), data.clone(), mid)?;
            }
            if before.is_none() {
                // The update's author and everyone who commented on it before.
                let mut people: Vec<String> = tx
                    .query_row("SELECT user_id FROM project_updates WHERE id = ?1", [&update], |r| r.get::<_, Option<String>>(0))
                    .optional()?
                    .flatten()
                    .into_iter()
                    .collect();
                let mut stmt = tx.prepare_cached("SELECT user_id FROM comments WHERE project_update_id = ?1 AND user_id IS NOT NULL AND id != ?2 ORDER BY created_at")?;
                let others: Vec<String> = stmt.query_map(params![update, m.id], |r| r.get(0))?.collect::<Result<_, _>>()?;
                drop(stmt);
                for u in others {
                    if !people.contains(&u) {
                        people.push(u);
                    }
                }
                for user in people {
                    if !fresh.contains(&user) {
                        notify_about(tx, ctx, &user, "update_comment", &targets, Some(&m.id), data.clone(), mid)?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// After a delete: a project whose update went away shows the latest one left.
pub(crate) fn after_delete(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> rusqlite::Result<()> {
    if entity.name == "project_updates"
        && let Some(project) = before["project_id"].as_str()
    {
        refresh_project(tx, ctx, project, m.mutation_id.as_deref())?;
    }
    Ok(())
}

/// Follow a project unless already following, or unable to see it.
pub(crate) fn subscribe(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, project: &str, user: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    if user.is_empty() || !crate::targets::user_sees(tx, user, &Target::Project(project.to_string()))? {
        return Ok(());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let inserted = tx.execute(
        "INSERT OR IGNORE INTO project_subscriptions (id, project_id, user_id, created_at) SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM users WHERE id = ?3 AND kind = 'person')",
        params![id, project, user, ctx.ts],
    )?;
    if inserted == 1 {
        record(tx, ctx, &schema::PROJECT_SUBSCRIPTIONS, &id, mid)?;
    }
    Ok(())
}

pub(crate) fn subscribers(tx: &Transaction<'_>, project: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = tx.prepare_cached("SELECT user_id FROM project_subscriptions WHERE project_id = ?1 ORDER BY created_at")?;
    stmt.query_map([project], |r| r.get(0))?.collect()
}

// ---- automatic progress summary ----------------------------------------------------------

/// The project as an update records it: progress, target date, lead, status and milestones.
pub fn snapshot(conn: &Connection, project: &str) -> rusqlite::Result<Json> {
    let p = read_row(conn, &schema::PROJECTS, project)?.unwrap_or(Json::Null);
    let counts = |column: &str, arg: &str| -> rusqlite::Result<(i64, i64, i64)> {
        conn.query_row(
            &format!(
                "SELECT COALESCE(SUM(s.type != 'canceled'), 0), COALESCE(SUM(s.type = 'completed'), 0), COALESCE(SUM(s.type = 'started'), 0) \
                 FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.archived_at IS NULL AND i.trashed_at IS NULL AND i.{column} = ?1"
            ),
            [arg],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    };
    let (total, completed, started) = counts("project_id", project)?;
    let mut stmt = conn.prepare_cached("SELECT id, name, target_date FROM milestones WHERE project_id = ?1 ORDER BY sort_order, created_at")?;
    let rows: Vec<(String, String, Option<String>)> = stmt.query_map([project], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    drop(stmt);
    let mut milestones = vec![];
    for (id, name, target) in rows {
        let (t, c, _) = counts("milestone_id", &id)?;
        milestones.push(json!({ "id": id, "name": name, "target_date": target, "total": t, "completed": c }));
    }
    Ok(json!({
        "progress": { "total": total, "completed": completed, "started": started, "percent": percent(completed, total) },
        "target_date": p["target_date"],
        "lead_id": p["lead_id"],
        "status": p["status"],
        "milestones": milestones,
    }))
}

fn percent(done: i64, total: i64) -> i64 {
    if total == 0 { 0 } else { (done * 100 + total / 2) / total }
}

/// What changed between the previous update's snapshot (and when it was posted) and now:
/// progress, the target date (a later one is a delay, in days), the lead and milestones
/// (added, removed, renamed, moved, completed). The first update has only progress.
pub fn diff(prev: Option<(&Json, &str)>, now: &Json) -> Json {
    let mut d = Map::new();
    let p = |s: &Json, k: &str| s["progress"][k].clone();
    let Some((before, at)) = prev else {
        d.insert("since".into(), Json::Null);
        d.insert(
            "progress".into(),
            json!({ "from": Json::Null, "to": p(now, "percent"), "completed": { "from": Json::Null, "to": p(now, "completed") }, "scope": { "from": Json::Null, "to": p(now, "total") } }),
        );
        return Json::Object(d);
    };
    d.insert("since".into(), json!(at));
    d.insert(
        "progress".into(),
        json!({
            "from": p(before, "percent"), "to": p(now, "percent"),
            "completed": { "from": p(before, "completed"), "to": p(now, "completed") },
            "scope": { "from": p(before, "total"), "to": p(now, "total") },
        }),
    );
    if before["target_date"] != now["target_date"] {
        let days = match (before["target_date"].as_str().and_then(parse_ts), now["target_date"].as_str().and_then(parse_ts)) {
            (Some(a), Some(b)) => json!((b - a) / DAY_MS),
            _ => Json::Null,
        };
        d.insert("target_date".into(), json!({ "from": before["target_date"], "to": now["target_date"], "delay_days": days }));
    }
    if before["lead_id"] != now["lead_id"] {
        d.insert("lead".into(), json!({ "from": before["lead_id"], "to": now["lead_id"] }));
    }
    let list = |s: &Json| s["milestones"].as_array().cloned().unwrap_or_default();
    let (old, new) = (list(before), list(now));
    let find = |l: &[Json], id: &Json| l.iter().find(|m| m["id"] == *id).cloned();
    let done = |m: &Json| m["total"].as_i64().unwrap_or(0) > 0 && m["total"] == m["completed"];
    let mut changes = vec![];
    for m in &new {
        match find(&old, &m["id"]) {
            None => changes.push(json!({ "id": m["id"], "name": m["name"], "change": "added" })),
            Some(o) => {
                if o["name"] != m["name"] {
                    changes.push(json!({ "id": m["id"], "name": m["name"], "change": "renamed", "from": o["name"], "to": m["name"] }));
                }
                if o["target_date"] != m["target_date"] {
                    changes.push(json!({ "id": m["id"], "name": m["name"], "change": "target_date", "from": o["target_date"], "to": m["target_date"] }));
                }
                if done(m) && !done(&o) {
                    changes.push(json!({ "id": m["id"], "name": m["name"], "change": "completed" }));
                }
            }
        }
    }
    for o in &old {
        if find(&new, &o["id"]).is_none() {
            changes.push(json!({ "id": o["id"], "name": o["name"], "change": "removed" }));
        }
    }
    if !changes.is_empty() {
        d.insert("milestones".into(), Json::Array(changes));
    }
    Json::Object(d)
}

// ---- reminders and staleness -------------------------------------------------------------

/// When updates are due: every `weeks` weeks (0 = never) on `day` (0 = Sunday) at `hour` UTC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub weeks: i64,
    pub day: i64,
    pub hour: i64,
}

impl Schedule {
    pub const NEVER: Schedule = Schedule { weeks: 0, day: 5, hour: 9 };

    pub fn parse(v: &Json) -> Result<Schedule, String> {
        let Some(o) = v.as_object() else { return Err("must be an object with weeks, day and hour".into()) };
        let get = |k: &str, lo: i64, hi: i64, default: i64| -> Result<i64, String> {
            match o.get(k) {
                None | Some(Json::Null) => Ok(default),
                Some(n) => n.as_i64().filter(|n| (lo..=hi).contains(n)).ok_or_else(|| format!("{k} must be {lo}-{hi}")),
            }
        };
        let weeks = get("weeks", 0, 8, -1)?;
        if weeks < 0 {
            return Err("weeks is required (0 for never)".into());
        }
        Ok(Schedule { weeks, day: get("day", 0, 6, 5)?, hour: get("hour", 0, 23, 9)? })
    }

    pub fn to_json(self) -> Json {
        json!({ "weeks": self.weeks, "day": self.day, "hour": self.hour })
    }

    fn on_grid(self, day: i64) -> bool {
        // Weeks start on Monday; epoch day 0 was a Thursday.
        weekday(day) == self.day && (day + 3).div_euclid(7).rem_euclid(self.weeks) == 0
    }

    /// The first due time at or after `t`.
    pub fn next_due(self, t: i64) -> Option<i64> {
        if self.weeks == 0 {
            return None;
        }
        let d0 = t.div_euclid(DAY_MS);
        (0..=7 * self.weeks + 1).map(|i| d0 + i).filter(|d| self.on_grid(*d)).map(|d| d * DAY_MS + self.hour * HOUR_MS).find(|m| *m >= t)
    }

    /// The last due time at or before `t`.
    pub fn last_due(self, t: i64) -> Option<i64> {
        if self.weeks == 0 {
            return None;
        }
        let d0 = t.div_euclid(DAY_MS);
        (0..=7 * self.weeks + 1).map(|i| d0 - i).filter(|d| self.on_grid(*d)).map(|d| d * DAY_MS + self.hour * HOUR_MS).find(|m| *m <= t)
    }
}

/// The workspace schedule (never, unless an admin set one).
pub fn workspace_schedule(conn: &Connection) -> rusqlite::Result<Schedule> {
    Ok(crate::audit::setting(conn, SETTING)?.and_then(|s| serde_json::from_str::<Json>(&s).ok()).and_then(|v| Schedule::parse(&v).ok()).unwrap_or(Schedule::NEVER))
}

/// The schedule a project follows: its own, or the workspace's.
pub fn effective_schedule(project: &Json, workspace: Schedule) -> Schedule {
    match &project["update_schedule"] {
        Json::Null => workspace,
        v => Schedule::parse(v).unwrap_or(workspace),
    }
}

/// Where a project stands: (staleness, the due time of the update now owed, if any).
/// Only started projects with a schedule have one. An update is owed once a full period has
/// passed since the last one (or since the project was created): "overdue" from the first due
/// time after that, "missing" after `GRACE_MS` more.
pub fn standing(project: &Json, workspace: Schedule, now: i64) -> (Option<&'static str>, Option<i64>) {
    let sched = effective_schedule(project, workspace);
    let live = project["status"].as_str() == Some("started") && project["deleted_at"].is_null();
    if sched.weeks == 0 || !live {
        return (None, None);
    }
    let anchor = project["last_update_at"].as_str().or(project["created_at"].as_str()).and_then(parse_ts).unwrap_or(now);
    let Some(first) = sched.next_due(anchor + sched.weeks * 7 * DAY_MS) else { return (None, None) };
    if now < first {
        return (Some("current"), None);
    }
    let latest = sched.last_due(now).filter(|d| *d >= first).unwrap_or(first);
    (Some(if now >= first + GRACE_MS { "missing" } else { "overdue" }), Some(latest))
}

/// Recompute a project's health, latest update time and staleness; record it if they changed.
pub(crate) fn refresh_project(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, project: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let latest: Option<(String, String)> = tx
        .query_row("SELECT health, created_at FROM project_updates WHERE project_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1", [project], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some(current) = read_row(tx, &schema::PROJECTS, project)? else { return Ok(()) };
    let (health, at) = latest.map_or((Json::Null, Json::Null), |(h, a)| (json!(h), json!(a)));
    let mut row = current.clone();
    row["last_update_at"] = at.clone();
    let (staleness, _) = standing(&row, workspace_schedule(tx)?, ctx.now_ms);
    if current["health"] == health && current["last_update_at"] == at && current["update_staleness"] == json!(staleness) {
        return Ok(());
    }
    tx.execute("UPDATE projects SET health = ?2, last_update_at = ?3, update_staleness = ?4 WHERE id = ?1", params![project, health.as_str(), at.as_str(), staleness])?;
    record(tx, ctx, &schema::PROJECTS, project, mid)?;
    // A new health is news to the followers of project views (INBOX-27).
    let initiatives = crate::project_views::initiatives_of(tx, project, None)?;
    crate::project_views::after_project_change(tx, ctx, project, Some(&current), &initiatives, mid)
}

/// Server tick: staleness on every live project, and reminders (then one nudge) to the lead of
/// a started project whose update is owed. Idempotent: the reminded and nudged due times are
/// kept on the row, so a second tick at the same time sends nothing.
pub(crate) fn tick(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let workspace = workspace_schedule(tx)?;
    let mut stmt = tx.prepare("SELECT id FROM projects WHERE deleted_at IS NULL AND (status = 'started' OR update_staleness IS NOT NULL)")?;
    let ids: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    drop(stmt);
    for id in ids {
        let Some(p) = read_row(tx, &schema::PROJECTS, &id)? else { continue };
        let (staleness, owed) = standing(&p, workspace, ctx.now_ms);
        let mut changed = p["update_staleness"] != json!(staleness);
        if changed {
            tx.execute("UPDATE projects SET update_staleness = ?2 WHERE id = ?1", params![id, staleness])?;
        }
        if let (Some(due), Some(lead)) = (owed, p["lead_id"].as_str()) {
            let mark = |k: &str| p[k].as_str().and_then(parse_ts).unwrap_or(i64::MIN);
            let targets = [Target::Project(id.clone())];
            let due_at = format_ts(due);
            if mark("update_reminded_at") < due {
                notify_about(tx, ctx, lead, "update_reminder", &targets, None, json!({ "due_at": due_at, "follow_up": false }), None)?;
                tx.execute("UPDATE projects SET update_reminded_at = ?2 WHERE id = ?1", params![id, due_at])?;
                changed = true;
            } else if ctx.now_ms >= due + NUDGE_MS && mark("update_nudged_at") < due {
                notify_about(tx, ctx, lead, "update_reminder", &targets, None, json!({ "due_at": due_at, "follow_up": true }), None)?;
                tx.execute("UPDATE projects SET update_nudged_at = ?2 WHERE id = ?1", params![id, due_at])?;
                changed = true;
            }
        }
        if changed {
            record(tx, ctx, &schema::PROJECTS, &id, None)?;
        }
    }
    Ok(())
}

/// Staleness on every project, after the workspace schedule changed.
pub(crate) fn refresh_all(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let ids: Vec<String> = tx.prepare("SELECT id FROM projects WHERE deleted_at IS NULL")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in ids {
        refresh_project(tx, ctx, &id, None)?;
    }
    Ok(())
}

// ---- HTTP: activity feed and the workspace schedule -------------------------------------

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use std::sync::Arc;

/// Project fields the activity feed lists.
pub const FEED_FIELDS: &[&str] = &["status", "lead_id", "start_date", "target_date", "member_ids", "agent_ids", "priority", "team_ids", "name", "update_schedule"];

pub fn router(store: Arc<crate::Store>) -> Router {
    Router::new()
        .route("/api/workspace/update-reminders", get(get_schedule).put(put_schedule))
        .route("/api/projects/{id}/activity", get(activity))
        .with_state(store)
}

fn schedule_json(conn: &Connection) -> rusqlite::Result<Json> {
    let s = workspace_schedule(conn)?;
    Ok(json!({ "weeks": s.weeks, "day": s.day, "hour": s.hour, "nudge_hours": NUDGE_MS / HOUR_MS, "grace_days": GRACE_MS / DAY_MS }))
}

/// `GET /api/workspace/update-reminders`: the workspace schedule, for anyone signed in.
async fn get_schedule(State(store): State<Arc<crate::Store>>, headers: HeaderMap) -> Response {
    if let Err(r) = crate::auth::signed_in(&store, &headers) {
        return r;
    }
    match store.with_conn(schedule_json) {
        Ok(j) => crate::auth::reply(StatusCode::OK, j),
        Err(e) => crate::auth::internal(e),
    }
}

/// `PUT /api/workspace/update-reminders` `{"weeks": 0-8, "day": 0-6, "hour": 0-23}`: admins set
/// the cadence (0 weeks turns reminders off). Projects' staleness follows at once.
async fn put_schedule(State(store): State<Arc<crate::Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match crate::auth::json_body(&body, "send {\"weeks\": 0-8, \"day\": 0-6, \"hour\": 0-23}") {
        Ok(i) => Json::Object(i),
        Err(r) => return r,
    };
    let sched = match Schedule::parse(&input) {
        Ok(s) => s,
        Err(e) => return crate::auth::error(StatusCode::BAD_REQUEST, e),
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    let result = store.write_internal(&user, |tx, ctx| {
        let before = workspace_schedule(tx)?;
        crate::audit::set_setting(tx, SETTING, Some(&sched.to_json().to_string()))?;
        if before != sched {
            crate::audit::log(tx, &origin, ctx.now_ms, "workspace.update_reminders_changed", Some(&user), None, json!({ "from": before.to_json(), "to": sched.to_json() }))?;
            refresh_all(tx, ctx)?;
        }
        schedule_json(tx)
    });
    match result {
        Ok(j) => crate::auth::reply(StatusCode::OK, j),
        Err(e) => crate::auth::internal(e),
    }
}

/// `GET /api/projects/{id}/activity` → `{"entries": [...]}`, oldest first: the project's creation,
/// changes to `FEED_FIELDS`, milestones added, renamed, moved or removed, and updates posted.
/// A project hidden from the caller does not exist for them.
async fn activity(State(store): State<Arc<crate::Store>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let viewer = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match store.with_conn(|c| feed(c, &viewer, &id)) {
        Ok(Some(entries)) => crate::auth::reply(StatusCode::OK, json!({ "entries": entries })),
        Ok(None) => crate::auth::error(StatusCode::NOT_FOUND, "no such project"),
        Err(e) => crate::auth::internal(e),
    }
}

/// The activity feed of a project as `viewer` may see it (`None`: hidden or gone).
pub fn feed(conn: &Connection, viewer: &str, project: &str) -> rusqlite::Result<Option<Vec<Json>>> {
    let Some(row) = read_row(conn, &schema::PROJECTS, project)? else { return Ok(None) };
    if !crate::access::Access::for_user(conn, viewer)?.sees_row(conn, "projects", &row)? {
        return Ok(None);
    }
    // Only the shared log: per-person access ops (an audience) are not changes to the project.
    let ops = |sql: &str, arg: &str| -> rusqlite::Result<Vec<(String, crate::history::Snapshot)>> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([arg], |r| {
            let data: Option<String> = r.get(3)?;
            Ok((r.get::<_, String>(0)?, crate::history::Snapshot { actor_id: r.get(1)?, agent_id: r.get(4)?, at: r.get(2)?, row: data.and_then(|d| serde_json::from_str(&d).ok()) }))
        })?;
        rows.collect()
    };
    let mut out: Vec<Json> = vec![];
    let snaps: Vec<crate::history::Snapshot> =
        ops("SELECT entity_id, actor_id, created_at, data, agent_id FROM ops WHERE entity = 'projects' AND entity_id = ?1 AND audience IS NULL ORDER BY seq", project)?.into_iter().map(|(_, s)| s).collect();
    for e in crate::history::entries_for(&snaps, FEED_FIELDS) {
        out.push(serde_json::to_value(&e).unwrap_or(Json::Null));
    }
    // Milestones: every op of every milestone that was ever in this project.
    let milestone_ops = ops(
        "SELECT entity_id, actor_id, created_at, data, agent_id FROM ops WHERE entity = 'milestones' AND audience IS NULL AND entity_id IN \
         (SELECT entity_id FROM ops WHERE entity = 'milestones' AND json_extract(data, '$.project_id') = ?1) ORDER BY seq",
        project,
    )?;
    let mut last: std::collections::HashMap<String, Json> = std::collections::HashMap::new();
    for (mid, s) in milestone_ops {
        let entry = |action: &str, name: &Json, from: Json, to: Json| {
            json!({ "kind": "milestone", "action": action, "milestone_id": mid, "name": name, "from": from, "to": to, "at": s.at, "actor_id": s.actor_id, "agent_id": s.agent_id })
        };
        let prev = last.get(&mid).cloned();
        match (&prev, &s.row) {
            (None, Some(r)) if r["project_id"] == project => out.push(entry("added", &r["name"], Json::Null, Json::Null)),
            (Some(p), Some(r)) if r["project_id"] == project => {
                if p["project_id"] != project {
                    out.push(entry("added", &r["name"], Json::Null, Json::Null));
                } else {
                    if p["name"] != r["name"] {
                        out.push(entry("renamed", &r["name"], p["name"].clone(), r["name"].clone()));
                    }
                    if p["target_date"] != r["target_date"] {
                        out.push(entry("target_date", &r["name"], p["target_date"].clone(), r["target_date"].clone()));
                    }
                }
            }
            (Some(p), Some(_)) if p["project_id"] == project => out.push(entry("removed", &p["name"], Json::Null, Json::Null)),
            (Some(p), None) if p["project_id"] == project => out.push(entry("removed", &p["name"], Json::Null, Json::Null)),
            _ => {}
        }
        if let Some(r) = s.row {
            last.insert(mid.clone(), r);
        } else {
            last.remove(&mid);
        }
    }
    let mut stmt = conn.prepare("SELECT id, user_id, created_at, health FROM project_updates WHERE project_id = ?1")?;
    let updates: Vec<Json> = stmt
        .query_map([project], |r| {
            Ok(json!({ "kind": "update", "update_id": r.get::<_, String>(0)?, "actor_id": r.get::<_, Option<String>>(1)?, "at": r.get::<_, String>(2)?, "health": r.get::<_, String>(3)? }))
        })?
        .collect::<Result<_, _>>()?;
    out.extend(updates);
    out.sort_by(|a, b| a["at"].as_str().cmp(&b["at"].as_str()));
    Ok(Some(out))
}
