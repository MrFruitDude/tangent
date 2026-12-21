//! An issue's lifecycle beyond its status: moving it to another team, the trash, and the
//! team rules that close idle issues and archive finished ones. A child module of `store`
//! (declared there), like `projects`, so it shares the store's helpers.
//!
//! - **Moving teams** is an update that changes `team_id`. The issue gets the next number of
//!   its new team; the old identifier is kept in `issue_aliases` (resolved by `lookup.rs`) and
//!   listed in `issues.previous_identifiers`. Its status maps to the new team's status of the
//!   same type (the same name if there is one), team labels map to the new team's label of the
//!   same name or are dropped, and the project (unless it includes the new team) and the cycle
//!   are dropped. Moving back to a team the issue was in gives it its old number again, so
//!   undoing a move restores the identifier. Sub-issues in the old team move with it, by the
//!   same rules, in the same batch. An assignee who could not see the new (private) team is
//!   cleared by the move, which history shows; naming such an assignee explicitly is refused.
//! - **The trash** is `issues.trashed_at`: setting it (to anything) moves the issue there at the
//!   server's time, `null` restores it. `TRASH_PURGE_DAYS` later the tick removes it for good.
//! - **Auto-close** (`teams.auto_close_months`): open issues with no change and no comment for
//!   that long move to the team's chosen closed status (`auto_close_state_id`, else its first
//!   canceled status), written by the "Tangent" system user so history shows who did it and
//!   subscribers hear about it. Issues in triage, in the running cycle, in an unfinished
//!   project, due in the future, or with an SLA (`rules.rs`) are left alone.
//! - **Auto-archive** (`teams.auto_archive_months`): completed and canceled issues idle that
//!   long are archived, telling their creator. An issue waits while a sub-issue is open, while
//!   its parent is not archived with it or its cycle finished too recently.

use super::{Ctx, Mutation, MutationError, apply_internal, delete_cascading, fail, friendly_db_error, push_access_op, record, str_field};
use crate::schema;
use crate::time::{DAY_MS, format_ts};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::collections::{HashMap, HashSet};

/// Days a trashed issue can be restored before the server removes it for good.
pub const TRASH_PURGE_DAYS: i64 = 30;
/// The periods (in months of 30 days) a team can pick for auto-close (0: off) and auto-archive.
/// Auto-archive is always on (`Team.autoArchivePeriod` is required); auto-close is
/// optional (`autoClosePeriod` is nullable).
pub const AUTO_CLOSE_MONTHS: &[i64] = &[0, 1, 3, 6, 9, 12];
pub const AUTO_ARCHIVE_MONTHS: &[i64] = &[1, 3, 6, 9, 12];
/// The auto-archive period of a new team, and of teams that had it off before it was required.
pub const DEFAULT_AUTO_ARCHIVE_MONTHS: i64 = 6;
const MONTH_MS: i64 = 30 * DAY_MS;
/// The system user that closes and archives issues on a team's behalf.
pub const SYSTEM_USER: &str = "system-tangent";

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

/// `issue_aliases`: identifiers an issue had in teams it left, as (team, number). The team is
/// kept by id so a later rename of that team's key still reaches the alias.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS issue_aliases (
            team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
            number INTEGER NOT NULL,
            issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
            identifier TEXT NOT NULL,
            created_at TEXT NOT NULL,
            PRIMARY KEY (team_id, number)
        );
        CREATE INDEX IF NOT EXISTS issue_aliases_issue ON issue_aliases(issue_id);
        CREATE INDEX IF NOT EXISTS issues_trashed ON issues(trashed_at) WHERE trashed_at IS NOT NULL;",
    )
}

/// The issue that once had `number` in team `team_id`, if it moved away.
pub fn alias(conn: &Connection, team_id: &str, number: i64) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT issue_id FROM issue_aliases WHERE team_id = ?1 AND number = ?2", params![team_id, number], |r| r.get(0)).optional()
}

fn team_key(tx: &Connection, team: &str) -> rusqlite::Result<Option<String>> {
    tx.query_row("SELECT key FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional()
}

// ---- moving between teams ----------------------------------------------------------------

/// An issue update that changes `team_id`: renumber, keep the old identifier, and remap what
/// belongs to a team. Runs before the usual issue checks, which then validate the result
/// against the new team.
pub(super) fn before_issue_move(tx: &Transaction<'_>, m: &Mutation, ctx: &Ctx<'_>, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let Some(to) = data.get("team_id").map(|v| v.as_str().map(str::to_string)) else { return Ok(()) };
    let Some(to) = to else { return fail(m, "an issue needs a team") };
    let from = before["team_id"].as_str().unwrap_or_default().to_string();
    if to == from {
        data.remove("team_id");
        return Ok(());
    }
    let target: Option<(String, Option<String>, Option<String>)> = tx
        .query_row("SELECT key, retired_at, deleted_at FROM teams WHERE id = ?1", [&to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(db(m))?;
    let Some((to_key, retired, deleted)) = target else { return fail(m, "team does not exist") };
    if retired.is_some() || deleted.is_some() {
        return fail(m, "issues cannot move into a retired or deleted team");
    }
    let old_number = before["number"].as_i64().unwrap_or_default();
    let old_ident = format!("{}-{old_number}", team_key(tx, &from).map_err(db(m))?.unwrap_or_default());

    // A team the issue was in before gives back its old number (an undone move).
    let returning: Option<(i64, String)> = tx
        .query_row("SELECT number, identifier FROM issue_aliases WHERE team_id = ?1 AND issue_id = ?2", params![to, m.id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(db(m))?;
    let number = match &returning {
        Some((n, _)) => {
            tx.execute("DELETE FROM issue_aliases WHERE team_id = ?1 AND number = ?2", params![to, n]).map_err(db(m))?;
            *n
        }
        None => tx.query_row("UPDATE teams SET issue_seq = issue_seq + 1 WHERE id = ?1 RETURNING issue_seq", [&to], |r| r.get(0)).map_err(db(m))?,
    };
    tx.execute(
        "INSERT OR REPLACE INTO issue_aliases (team_id, number, issue_id, identifier, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![from, old_number, m.id, old_ident, ctx.ts],
    )
    .map_err(db(m))?;
    data.insert("number".into(), json!(number));
    let mut previous: Vec<String> = serde_json::from_value(before["previous_identifiers"].clone()).unwrap_or_default();
    previous.retain(|p| p != &old_ident && Some(p) != returning.as_ref().map(|(_, i)| i) && p != &format!("{to_key}-{number}"));
    previous.push(old_ident);
    data.insert("previous_identifiers".into(), json!(previous));

    // Status: the new team's status of the same type, the same name first; else its default.
    if !data.contains_key("state_id") {
        let old: Option<(String, String)> = before["state_id"]
            .as_str()
            .map(|s| tx.query_row("SELECT type, name FROM workflow_states WHERE id = ?1", [s], |r| Ok((r.get(0)?, r.get(1)?))).optional())
            .transpose()
            .map_err(db(m))?
            .flatten();
        let mut mapped = None;
        if let Some((ty, name)) = old {
            mapped = tx
                .query_row(
                    "SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 ORDER BY lower(name) = lower(?3) DESC, locked, position LIMIT 1",
                    params![to, ty, name],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(db(m))?;
        }
        let state = match mapped {
            Some(s) => Some(s),
            None => super::workflow::default_state(tx, &to).map_err(db(m))?,
        };
        let Some(state) = state else { return fail(m, "that team has no status to move the issue into") };
        data.insert("state_id".into(), json!(state));
    }

    // Labels: workspace labels stay; a team label becomes the new team's label of that name.
    if !data.contains_key("label_ids") {
        let old: Vec<String> = serde_json::from_value(before["label_ids"].clone()).unwrap_or_default();
        let mut out: Vec<String> = vec![];
        for id in &old {
            let row: Option<(Option<String>, String)> =
                tx.query_row("SELECT team_id, name FROM labels WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db(m))?;
            let Some((team, name)) = row else { continue };
            let keep = match team {
                None => Some(id.clone()),
                Some(t) if t == to => Some(id.clone()),
                Some(_) => tx
                    .query_row(
                        "SELECT id FROM labels WHERE team_id = ?1 AND lower(name) = lower(?2) AND is_group = 0 AND archived_at IS NULL LIMIT 1",
                        params![to, name],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(db(m))?,
            };
            if let Some(k) = keep
                && !out.contains(&k)
            {
                out.push(k);
            }
        }
        if out != old {
            data.insert("label_ids".into(), json!(out));
        }
    }

    // Project (and its milestone) only if the project includes the new team; never the cycle.
    if !data.contains_key("project_id")
        && let Some(project) = before["project_id"].as_str()
    {
        let teams: Option<String> = tx.query_row("SELECT team_ids FROM projects WHERE id = ?1", [project], |r| r.get(0)).optional().map_err(db(m))?;
        let teams: Vec<String> = teams.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        if !teams.contains(&to) {
            data.insert("project_id".into(), Json::Null);
            data.insert("milestone_id".into(), Json::Null);
        }
    }
    if !data.contains_key("cycle_id") && before["cycle_id"].is_string() {
        data.insert("cycle_id".into(), Json::Null);
    }
    // An estimate the new team does not allow is dropped.
    if !data.contains_key("estimate") && !before["estimate"].is_null() {
        let mut probe = Map::new();
        probe.insert("estimate".into(), before["estimate"].clone());
        if super::workflow::check_estimate(tx, m, &to, &probe).is_err() {
            data.insert("estimate".into(), Json::Null);
        }
    }
    Ok(())
}

/// A move into a private team whose assignee is not a member: the assignee is cleared in the
/// same write (history shows it) rather than the move being refused. An assignee named in the
/// same write is checked as usual (`access::check_write`).
pub(super) fn clear_outside_assignee(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let Some(to) = str_field(data, "team_id").map(str::to_string) else { return Ok(()) };
    if data.contains_key("assignee_id") {
        return Ok(());
    }
    let Some(before) = super::read_row(tx, &schema::ISSUES, &m.id).map_err(db(m))? else { return Ok(()) };
    let Some(assignee) = before["assignee_id"].as_str() else { return Ok(()) };
    if before["team_id"].as_str() == Some(to.as_str()) {
        return Ok(());
    }
    let mut proposed = before.clone();
    if let Some(parent) = data.get("parent_id") {
        proposed["parent_id"] = parent.clone();
    }
    if !crate::access::can_assign_issue(tx, &to, assignee, &proposed).map_err(db(m))? {
        data.insert("assignee_id".into(), Json::Null);
    }
    Ok(())
}

/// After a move: the sub-issues that were in the issue's old team follow it, each through the
/// same checks and mapping (and, in turn, their own sub-issues).
pub(super) fn move_sub_issues(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json) -> Result<(), MutationError> {
    let from = before["team_id"].as_str().unwrap_or_default();
    let to: Option<String> = tx.query_row("SELECT team_id FROM issues WHERE id = ?1", [&m.id], |r| r.get(0)).optional().map_err(db(m))?;
    let Some(to) = to.filter(|t| t != from) else { return Ok(()) };
    let children: Vec<String> = tx
        .prepare("SELECT id FROM issues WHERE parent_id = ?1 AND team_id = ?2 ORDER BY number")
        .and_then(|mut s| s.query_map(params![m.id, from], |r| r.get(0))?.collect())
        .map_err(db(m))?;
    for child in children {
        let mv = Mutation {
            mutation_id: m.mutation_id.clone(),
            entity: "issues".into(),
            id: child,
            kind: "update".into(),
            data: Map::from_iter([("team_id".to_string(), json!(to))]),
        };
        apply_internal(tx, ctx, &mv)?;
    }
    Ok(())
}

/// After a move: people who could see the issue in its old team but not in the new one (a
/// private team) get it removed from their replicas.
pub(super) fn after_issue_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, before: &Json) -> rusqlite::Result<()> {
    let id = before["id"].as_str().unwrap_or_default();
    let Some(after) = super::read_row(tx, &schema::ISSUES, id)? else { return Ok(()) };
    if after["team_id"] == before["team_id"] {
        return Ok(());
    }
    let people: Vec<String> = tx.prepare("SELECT id FROM users WHERE kind = 'person' AND active = 1")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for user in people {
        let access = crate::access::Access::for_user(tx, &user)?;
        if access.sees_row(tx, "issues", before)? && !access.sees_row(tx, "issues", &after)? {
            push_access_op(tx, ctx, &schema::ISSUES, id, None, &user)?;
        }
    }
    Ok(())
}

// ---- trash ----------------------------------------------------------------------------------

/// `trashed_at` on an issue write: a create cannot start in the trash; any timestamp moves the
/// issue there at the server's time (the first time counts); `null` restores it.
pub(super) fn check_trash(m: &Mutation, ctx: &Ctx<'_>, before: Option<&Json>, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    // Restoring and editing are separate actions, even for stale or offline clients.
    if let Some(b) = before
        && b["archived_at"].is_string()
        && !ctx.actor_id.is_empty()
        && !(data.len() == 1 && (data.get("archived_at").is_some_and(Json::is_null) || data.contains_key("trashed_at")))
    {
        return fail(m, "Unarchive this issue before editing it.");
    }
    match (before, data.get("trashed_at")) {
        (_, None) => {}
        (None, Some(_)) => {
            data.remove("trashed_at");
        }
        (Some(_), Some(Json::Null)) => {}
        (Some(b), Some(Json::String(_))) => {
            let at = b["trashed_at"].as_str().map_or_else(|| ctx.ts.clone(), str::to_string);
            data.insert("trashed_at".into(), json!(at));
        }
        (Some(_), Some(_)) => return fail(m, "trashed_at must be a timestamp or null"),
    }
    Ok(())
}

/// Server tick: issues trashed more than `TRASH_PURGE_DAYS` ago are removed for good.
pub(crate) fn purge_trash(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let cutoff = format_ts(ctx.now_ms - TRASH_PURGE_DAYS * DAY_MS);
    tx.execute("DELETE FROM document_trash WHERE deleted_at <= ?1", [&cutoff])?;
    let ids: Vec<String> =
        tx.prepare("SELECT id FROM issues WHERE trashed_at IS NOT NULL AND trashed_at <= ?1")?.query_map([cutoff], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in ids {
        delete_cascading(tx, ctx, &schema::ISSUES, &id, None)?;
    }
    Ok(())
}

// ---- team settings ------------------------------------------------------------------------

/// Team writes: the auto-close and auto-archive periods, and the auto-close status (a
/// completed or canceled status of this team). A null auto-close period turns it off.
pub(super) fn check_team(tx: &Transaction<'_>, m: &Mutation, team_id: &str, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if data.get("auto_close_months").is_some_and(Json::is_null) {
        data.insert("auto_close_months".into(), json!(0));
    }
    for (field, allowed) in [("auto_close_months", AUTO_CLOSE_MONTHS), ("auto_archive_months", AUTO_ARCHIVE_MONTHS)] {
        if let Some(v) = data.get(field)
            && !v.as_i64().is_some_and(|n| allowed.contains(&n))
        {
            let list: Vec<String> = allowed.iter().map(i64::to_string).collect();
            return fail(m, format!("{field} must be one of {}", list.join(", ")));
        }
    }
    if let Some(state) = str_field(data, "auto_close_state_id") {
        let ok: Option<(String, String)> =
            tx.query_row("SELECT team_id, type FROM workflow_states WHERE id = ?1", [state], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db(m))?;
        if !ok.is_some_and(|(t, ty)| t == team_id && (ty == "completed" || ty == "canceled")) {
            return fail(m, "auto-close needs a closed status (completed or canceled) of this team");
        }
    }
    Ok(())
}

/// One-time upgrade: auto-archive became required, so teams that had it off (0) get the
/// default period, as an op so replicas follow.
pub(crate) fn backfill_auto_archive(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    if !super::first_run_of(tx, "auto_archive_always_on")? {
        return Ok(());
    }
    let allowed = AUTO_ARCHIVE_MONTHS.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
    let ids: Vec<String> = tx
        .prepare(&format!("UPDATE teams SET auto_archive_months = ?1 WHERE auto_archive_months NOT IN ({allowed}) RETURNING id"))?
        .query_map([DEFAULT_AUTO_ARCHIVE_MONTHS], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in ids {
        record(tx, ctx, &schema::TEAMS, &id, None)?;
    }
    Ok(())
}

/// The "Tangent" system user, created the first time it acts.
pub(super) fn system_user(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let n = tx.execute(
        "INSERT OR IGNORE INTO users (id, name, email, color, created_at, kind) VALUES (?1, 'Tangent', NULL, '#6E79D6', ?2, 'system')",
        params![SYSTEM_USER, ctx.ts],
    )?;
    if n > 0 {
        record(tx, ctx, &schema::USERS, SYSTEM_USER, None)?;
    }
    Ok(())
}

fn teams_with(tx: &Transaction<'_>, column: &str) -> rusqlite::Result<Vec<(String, i64, Option<String>, String)>> {
    tx.prepare(&format!(
        "SELECT id, {column}, auto_close_state_id, timezone FROM teams WHERE {column} > 0 AND retired_at IS NULL AND deleted_at IS NULL"
    ))?
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
    .collect()
}

/// Apply `m` as `actor` (ops, history and notifications name it), in a savepoint so one write
/// that fails its checks is skipped without undoing the others. Returns whether it applied.
pub(super) fn apply_as(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, actor: &str, client: Option<&str>, m: &Mutation) -> rusqlite::Result<bool> {
    Ok(apply_as_reason(tx, ctx, actor, client, m)?.is_none())
}

/// [`apply_as`], saying why a write was skipped (`Some(reason)`); `None` when it applied.
pub(super) fn apply_as_reason(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, actor: &str, client: Option<&str>, m: &Mutation) -> rusqlite::Result<Option<String>> {
    let mut inner = Ctx::new(actor, client, ctx.now_ms);
    tx.execute_batch("SAVEPOINT lifecycle")?;
    match apply_internal(tx, &mut inner, m).and_then(|_| super::finish_batch(tx, &mut inner).map_err(|e| MutationError { mutation_id: None, message: e.to_string() })) {
        Ok(()) => {
            tx.execute_batch("RELEASE lifecycle")?;
            ctx.ops.append(&mut inner.ops);
            Ok(None)
        }
        Err(e) => {
            tracing::warn!("lifecycle: skipped {} {}: {}", m.entity, m.id, e.message);
            tx.execute_batch("ROLLBACK TO lifecycle; RELEASE lifecycle")?;
            Ok(Some(e.message))
        }
    }
}

// ---- auto-close ---------------------------------------------------------------------------

/// Server tick: close idle open issues of teams with auto-close on.
pub(crate) fn auto_close(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let teams = teams_with(tx, "auto_close_months")?;
    for (team, months, chosen, tz) in teams {
        let state: Option<String> = match chosen {
            Some(s) => Some(s),
            None => tx
                .query_row(
                    "SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'canceled' ORDER BY locked, position LIMIT 1",
                    [&team],
                    |r| r.get(0),
                )
                .optional()?,
        };
        let Some(state) = state else { continue };
        let cutoff = format_ts(ctx.now_ms - months * MONTH_MS);
        let now = format_ts(ctx.now_ms);
        let today = crate::cycles::local_date(ctx.now_ms, &crate::cycles::zone(&tz)).to_string();
        let ids: Vec<String> = tx
            .prepare(
                "SELECT i.id FROM issues i JOIN workflow_states s ON s.id = i.state_id
                 WHERE i.team_id = ?1 AND s.type NOT IN ('completed', 'canceled', 'triage')
                   AND i.archived_at IS NULL AND i.trashed_at IS NULL AND i.sla_breaches_at IS NULL
                   AND COALESCE(i.updated_at, i.created_at) <= ?2
                   AND NOT EXISTS (SELECT 1 FROM comments c WHERE c.issue_id = i.id AND c.created_at > ?2)
                   AND (i.due_date IS NULL OR i.due_date < ?4)
                   AND NOT EXISTS (SELECT 1 FROM cycles c WHERE c.id = i.cycle_id AND c.completed_at IS NULL AND c.starts_at <= ?3 AND c.ends_at > ?3)
                   AND NOT EXISTS (SELECT 1 FROM projects p WHERE p.id = i.project_id AND p.deleted_at IS NULL AND p.status NOT IN ('completed', 'canceled'))
                 ORDER BY i.number",
            )?
            .query_map(params![team, cutoff, now, today], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if ids.is_empty() {
            continue;
        }
        system_user(tx, ctx)?;
        for id in ids {
            let m = Mutation { mutation_id: None, entity: "issues".into(), id, kind: "update".into(), data: Map::from_iter([("state_id".to_string(), json!(state))]) };
            apply_as(tx, ctx, SYSTEM_USER, Some("auto-close"), &m)?;
        }
    }
    Ok(())
}

// ---- auto-archive -------------------------------------------------------------------------

/// Server tick: archive finished, idle issues of teams with auto-archive on, family by family.
pub(crate) fn auto_archive(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let teams = teams_with(tx, "auto_archive_months")?;
    for (team, months, _, _) in teams {
        let cutoff = format_ts(ctx.now_ms - months * MONTH_MS);
        // Finished issues of this team that have been idle long enough, and are not waiting on
        // their cycle. An open project can contain archived issues.
        let ready: HashSet<String> = tx
            .prepare(
                "SELECT i.id FROM issues i JOIN workflow_states s ON s.id = i.state_id
                 WHERE i.team_id = ?1 AND s.type IN ('completed', 'canceled')
                   AND i.archived_at IS NULL AND i.trashed_at IS NULL
                   AND COALESCE(i.completed_at, i.canceled_at, i.updated_at) <= ?2
                   AND COALESCE(i.updated_at, i.created_at) <= ?2
                   AND NOT EXISTS (SELECT 1 FROM comments c WHERE c.issue_id = i.id AND c.created_at > ?2)
                   AND NOT EXISTS (SELECT 1 FROM cycles c WHERE c.id = i.cycle_id AND (c.completed_at IS NULL OR c.completed_at > ?2))",
            )?
            .query_map(params![team, cutoff], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if ready.is_empty() {
            continue;
        }
        // Families: an issue goes only when every sub-issue goes too (or is archived already),
        // and a sub-issue waits for its parent unless the parent is archived already.
        let mut parent: HashMap<String, Option<String>> = HashMap::new();
        let mut children: HashMap<String, Vec<(String, bool)>> = HashMap::new();
        {
            let mut stmt = tx.prepare("SELECT id, parent_id, archived_at IS NOT NULL OR trashed_at IS NOT NULL FROM issues WHERE parent_id IS NOT NULL OR id IN (SELECT value FROM json_each(?1))")?;
            let list = json!(ready.iter().collect::<Vec<_>>()).to_string();
            for r in stmt.query_map([list], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, bool>(2)?)))? {
                let (id, p, archived) = r?;
                if let Some(p) = &p {
                    children.entry(p.clone()).or_default().push((id.clone(), archived));
                }
                parent.insert(id, p);
            }
        }
        let parent_archived = |tx: &Transaction<'_>, id: &str| -> rusqlite::Result<bool> {
            tx.query_row("SELECT archived_at IS NOT NULL FROM issues WHERE id = ?1", [id], |r| r.get(0)).optional().map(|v| v.unwrap_or(true))
        };
        let mut go = ready.clone();
        loop {
            let mut drop: Vec<String> = vec![];
            for id in &go {
                let kids_ok = children.get(id).is_none_or(|k| k.iter().all(|(c, archived)| *archived || go.contains(c)));
                let parent_ok = match parent.get(id).cloned().flatten() {
                    None => true,
                    Some(p) => go.contains(&p) || parent_archived(tx, &p)?,
                };
                if !kids_ok || !parent_ok {
                    drop.push(id.clone());
                }
            }
            if drop.is_empty() {
                break;
            }
            for d in drop {
                go.remove(&d);
            }
        }
        if go.is_empty() {
            continue;
        }
        system_user(tx, ctx)?;
        let mut ids: Vec<String> = go.into_iter().collect();
        ids.sort();
        for id in ids {
            tx.execute("UPDATE issues SET archived_at = ?2 WHERE id = ?1", params![id, ctx.ts])?;
            let mut inner = Ctx::new(SYSTEM_USER, Some("server"), ctx.now_ms);
            record(tx, &mut inner, &schema::ISSUES, &id, None)?;
            let creator: Option<String> = tx.query_row("SELECT creator_id FROM issues WHERE id = ?1", [&id], |r| r.get(0))?;
            if let Some(creator) = creator {
                crate::inbox::notify_about(
                    tx,
                    &mut inner,
                    &creator,
                    "auto_archived",
                    &[crate::targets::Target::Issue(id.clone())],
                    None,
                    json!({"months": months}),
                    None,
                )?;
            }
            ctx.ops.append(&mut inner.ops);
        }
    }
    Ok(())
}

/// The team archive keeps the completed cycle, its graph and its historical links.
/// A restore or edit restarts the idle period. Run after issue archiving so the
/// last closed issue and its cycle can enter the archive on the same tick.
pub(crate) fn archive_cycles(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    for (team, months, _, _) in teams_with(tx, "auto_archive_months")? {
        let cutoff = format_ts(ctx.now_ms - months * MONTH_MS);
        let ids: Vec<String> = tx.prepare(
            "UPDATE cycles SET archived_at = ?3, updated_at = ?3
             WHERE team_id = ?1 AND archived_at IS NULL AND completed_at <= ?2
               AND (updated_at IS NULL OR updated_at <= ?2)
               AND NOT EXISTS (SELECT 1 FROM issues i WHERE i.cycle_id = cycles.id
                               AND i.archived_at IS NULL AND i.trashed_at IS NULL)
             RETURNING id",
        )?.query_map(params![team, cutoff, ctx.ts], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for id in ids {
            record(tx, ctx, &schema::CYCLES, &id, None)?;
        }
    }
    Ok(())
}
