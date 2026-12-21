//! Project properties beyond the basics: the identifier (`P-KEY-n`, numbered by the lead team),
//! priority, lead team, members, fuzzy start and target dates, and soft delete with a purge
//! after `schema::PROJECT_PURGE_DAYS`. A child module of `store` (declared there), like
//! `structure`, so it shares the store's helpers.

use super::{Ctx, Mutation, MutationError, delete_cascading, fail, friendly_db_error, merged, record, str_field};
use crate::schema::{self, DATE_RESOLUTIONS};
use crate::time::{DAY_MS, civil_from_days, days_from_civil, format_ts, parse_ts};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

fn ymd(y: i64, m: i64, d: i64) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

/// The first (`end == false`) or last day of the `resolution` period that `date` falls in.
/// `None` for an unknown resolution or a date that does not parse.
#[cfg(test)]
pub fn snap(date: &str, resolution: &str, end: bool) -> Option<String> {
    snap_in(date, resolution, end, 1)
}

/// `snap`, with quarters, halves and years counted from the fiscal year's first month
/// (TEAM-03, `workspace.fiscal_year_start_month`; 1 is the calendar year).
pub fn snap_in(date: &str, resolution: &str, end: bool, fiscal_start: i64) -> Option<String> {
    let (y, mo, d) = civil_from_days(parse_ts(date)?.div_euclid(DAY_MS));
    let fiscal = if (1..=12).contains(&fiscal_start) { fiscal_start } else { 1 };
    let months = match resolution {
        "day" => return Some(ymd(y, mo, d)),
        "month" => 1,
        "quarter" => 3,
        "half" => 6,
        "year" => 12,
        _ => return None,
    };
    // Months since year 0, and the period's first month counted from the fiscal year's start.
    let idx = y * 12 + (mo - 1);
    let into_year = (mo - fiscal).rem_euclid(12);
    let first = if months == 1 { idx } else { idx - into_year + into_year / months * months };
    let at = |i: i64| (i.div_euclid(12), i.rem_euclid(12) + 1);
    if !end {
        let (fy, fm) = at(first);
        return Some(ymd(fy, fm, 1));
    }
    let (ny, nm) = at(first + months);
    let (ey, em, ed) = civil_from_days(days_from_civil(ny, nm, 1) - 1);
    Some(ymd(ey, em, ed))
}

/// Fuzzy dates: a `*_date_resolution` of year, half, quarter or month snaps the start date to
/// the first day of that period and the target date to its last day, so date comparisons and
/// filters keep working on plain `YYYY-MM-DD`. Clearing a date clears its resolution. Runs
/// before the generic date checks, which then see the snapped dates.
pub(super) fn snap_dates(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let fiscal = crate::workspace::fiscal_start(tx).map_err(db(m))?;
    for (date_field, res_field, end) in [("start_date", "start_date_resolution", false), ("target_date", "target_date_resolution", true)] {
        match data.get(res_field) {
            None | Some(Json::Null) => {}
            Some(Json::String(r)) if DATE_RESOLUTIONS.contains(&r.as_str()) => {}
            Some(_) => return fail(m, format!("{res_field} must be one of {}", DATE_RESOLUTIONS.join(", "))),
        }
        if !data.contains_key(date_field) && !data.contains_key(res_field) {
            continue;
        }
        let date = merged(data, before, date_field).and_then(Json::as_str).map(str::to_string);
        let Some(date) = date else {
            if data.contains_key(date_field) || before.is_none() {
                data.insert(res_field.into(), Json::Null);
            }
            continue;
        };
        if !crate::time::is_date(&date) {
            continue; // check_project rejects it with the usual message
        }
        let res = merged(data, before, res_field).and_then(Json::as_str).unwrap_or("day").to_string();
        if let Some(snapped) = snap_in(&date, &res, end, fiscal)
            && snapped != date
        {
            data.insert(date_field.into(), json!(snapped));
        }
    }
    Ok(())
}

/// Priority, members, lead team, the identifier and soft delete, after `check_project` has
/// normalised `team_ids`.
pub(super) fn check(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    match data.get("priority") {
        None => {}
        Some(Json::Null) => {
            data.insert("priority".into(), json!(0));
        }
        Some(v) if v.as_i64().is_some_and(|p| (0..=4).contains(&p)) => {}
        Some(_) => return fail(m, "priority must be 0-4 (none, urgent, high, medium, low)"),
    }

    match data.get("member_ids") {
        None => {}
        Some(Json::Null) => {
            data.insert("member_ids".into(), json!([]));
        }
        Some(Json::Array(ids)) => {
            let mut clean: Vec<String> = vec![];
            for id in ids {
                let Some(id) = id.as_str() else { return fail(m, "member_ids must be a list of user ids") };
                let kind: Option<String> = tx.query_row("SELECT kind FROM users WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(db(m))?;
                match kind.as_deref() {
                    None => return fail(m, format!("user '{id}' does not exist")),
                    Some("person") => {}
                    Some(_) => return fail(m, "only workspace members can join a project"),
                }
                if !clean.iter().any(|c| c == id) {
                    clean.push(id.to_string());
                }
            }
            data.insert("member_ids".into(), json!(clean));
        }
        Some(_) => return fail(m, "member_ids must be a list of user ids"),
    }

    // The lead team is one of the project's teams: naming another team adds it, and when the
    // lead team leaves the list (or is cleared) the first remaining team takes over.
    let mut teams: Vec<String> = merged(data, before, "team_ids")
        .and_then(Json::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let lead: Option<String> = match data.get("lead_team_id").cloned() {
        Some(Json::String(t)) => {
            let exists: i64 = tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1", [&t], |r| r.get(0)).map_err(db(m))?;
            if exists == 0 {
                return fail(m, format!("team '{t}' does not exist"));
            }
            if !teams.contains(&t) {
                teams.push(t.clone());
                data.insert("team_ids".into(), json!(teams));
            }
            Some(t)
        }
        Some(Json::Null) => None,
        Some(_) => return fail(m, "lead_team_id must be a team id"),
        None => before.and_then(|b| b["lead_team_id"].as_str()).map(str::to_string),
    };
    // A project with teams always has a lead team.
    let lead = match lead {
        Some(t) if teams.contains(&t) => Some(t),
        _ => teams.first().cloned(),
    };
    if before.is_none() || before.and_then(|b| b["lead_team_id"].as_str()) != lead.as_deref() {
        data.insert("lead_team_id".into(), json!(lead));
    }

    // The identifier is given once, by the first lead team, and never changes after.
    let has_identifier = before.is_some_and(|b| b["identifier"].is_string());
    if !has_identifier && let Some(team) = &lead {
        let row: (i64, String) = tx
            .query_row("UPDATE teams SET project_seq = project_seq + 1 WHERE id = ?1 RETURNING project_seq, key", [team], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db(m))?;
        data.insert("identifier".into(), json!(format!("P-{}-{}", row.1, row.0)));
        record(tx, ctx, &schema::TEAMS, team, m.mutation_id.as_deref()).map_err(db(m))?;
    }

    match (before, data.get("deleted_at")) {
        (_, None) => {}
        (None, Some(_)) => {
            data.remove("deleted_at");
        }
        (Some(_), Some(Json::Null)) => {} // restore
        (Some(b), Some(Json::String(_))) => {
            // Deleting stamps the server's time; deleting again keeps the first stamp.
            let at = b["deleted_at"].as_str().map_or_else(|| ctx.ts.clone(), str::to_string);
            data.insert("deleted_at".into(), json!(at));
        }
        (Some(_), Some(_)) => return fail(m, "deleted_at must be a timestamp or null"),
    }
    // Archiving is the server's (`auto_archive`): a write can only restore, which clears both
    // stamps. Reopening is a separate edit after restoration.
    if before.is_some_and(|b| b["archived_at"].is_string()) {
        let restore = m.data.get("archived_at").is_some_and(Json::is_null)
            && m.data.iter().all(|(k, v)| matches!(k.as_str(), "archived_at" | "deleted_at") && v.is_null());
        let trash = m.data.len() == 1 && m.data.contains_key("deleted_at");
        if !restore && !trash {
            return fail(m, "Restore the archived project first.");
        }
    }
    match data.get("archived_at") {
        None => {}
        Some(Json::Null) => {
            data.insert("auto_archived_at".into(), Json::Null);
        }
        Some(_) => return fail(m, "projects are archived automatically once closed for the lead team's auto-archive period; delete moves one to the trash"),
    }
    if before.is_none() {
        data.insert("creator_id".into(), json!(ctx.actor_id));
        data.remove("archived_at");
    }
    Ok(())
}

/// Server tick: completed and canceled projects closed and untouched for their lead team's
/// auto-archive period (six months without a lead team) are archived, telling the lead.
/// Counted from `completed_at`/`canceled_at`; a restore (an update) starts the period again.
pub(crate) fn auto_archive(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let rows: Vec<(String, i64, Option<String>)> = tx
        .prepare(
            "SELECT p.id, COALESCE(t.auto_archive_months, ?2), p.lead_id FROM projects p LEFT JOIN teams t ON t.id = p.lead_team_id
             WHERE p.status IN ('completed', 'canceled') AND p.archived_at IS NULL AND p.deleted_at IS NULL
               AND COALESCE(p.completed_at, p.canceled_at) IS NOT NULL
               AND julianday(COALESCE(p.completed_at, p.canceled_at)) <= julianday(?1) - 30 * COALESCE(t.auto_archive_months, ?2)
               AND julianday(COALESCE(p.updated_at, p.created_at)) <= julianday(?1) - 30 * COALESCE(t.auto_archive_months, ?2)
               AND (p.last_update_at IS NULL OR julianday(p.last_update_at) <= julianday(?1) - 30 * COALESCE(t.auto_archive_months, ?2))
               AND NOT EXISTS (SELECT 1 FROM issues i WHERE i.project_id = p.id AND i.archived_at IS NULL AND i.trashed_at IS NULL)
             ORDER BY p.id",
        )?
        .query_map(params![ctx.ts, super::lifecycle::DEFAULT_AUTO_ARCHIVE_MONTHS], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    if rows.is_empty() {
        return Ok(());
    }
    super::lifecycle::system_user(tx, ctx)?;
    for (id, months, lead) in rows {
        tx.execute("UPDATE projects SET archived_at = ?2, auto_archived_at = ?2 WHERE id = ?1", params![id, ctx.ts])?;
        let mut inner = Ctx::new(super::lifecycle::SYSTEM_USER, Some("server"), ctx.now_ms);
        record(tx, &mut inner, &schema::PROJECTS, &id, None)?;
        if let Some(lead) = lead {
            crate::inbox::notify_about(tx, &mut inner, &lead, "project_auto_archived", &[crate::targets::Target::Project(id.clone())], None, json!({"months": months}), None)?;
        }
        ctx.ops.append(&mut inner.ops);
    }
    Ok(())
}

/// An issue brought `team` into a project (`check_issue_refs`). A project that had no teams
/// gets it as lead team, and with it the identifier.
pub(super) fn team_joined(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, project: &str, team: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let (lead, identifier): (Option<String>, Option<String>) =
        tx.query_row("SELECT lead_team_id, identifier FROM projects WHERE id = ?1", [project], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if lead.is_none() {
        tx.execute("UPDATE projects SET lead_team_id = ?1 WHERE id = ?2", params![team, project])?;
        super::project_taxonomy::after_lead_team_set(tx, ctx, project)?;
    }
    if identifier.is_none() {
        let lead = lead.as_deref().unwrap_or(team);
        let (seq, key): (i64, String) =
            tx.query_row("UPDATE teams SET project_seq = project_seq + 1 WHERE id = ?1 RETURNING project_seq, key", [lead], |r| Ok((r.get(0)?, r.get(1)?)))?;
        tx.execute("UPDATE projects SET identifier = ?1 WHERE id = ?2", params![format!("P-{key}-{seq}"), project])?;
        record(tx, ctx, &schema::TEAMS, lead, mid)?;
    }
    Ok(())
}

/// Block edits through related records as well as direct property changes. Check both
/// ends of a move, including updates and deletes that omit the original host ID.
pub(super) fn check_archived_hosts(tx: &Transaction<'_>, m: &Mutation, entity: &schema::Entity, data: &Map<String, Json>) -> Result<(), MutationError> {
    let keys: &[&str] = match entity.name {
        "initiatives" if data.contains_key("parent_id") => &["parent_id"],
        "initiative_parents" => &["initiative_id", "parent_id"],
        "initiative_updates" => &["initiative_id"],
        "project_relations" => &["project_id", "related_project_id"],
        "milestones" | "project_updates" | "views" => &["project_id"],
        "project_links" | "initiative_projects" | "comments" => &["project_id", "initiative_id"],
        "documents" if data.contains_key("project_id") || data.contains_key("initiative_id") => &["project_id", "initiative_id"],
        _ => return Ok(()),
    };
    let old = if m.kind == "create" { None } else { super::read_row(tx, entity, &m.id).map_err(db(m))? };
    for &key in keys {
        let project = matches!(key, "project_id" | "related_project_id");
        let query = if project { "SELECT archived_at IS NOT NULL FROM projects WHERE id = ?1" }
            else { "SELECT archived_at IS NOT NULL FROM initiatives WHERE id = ?1" };
        for id in [old.as_ref().and_then(|r| r[key].as_str()), str_field(data, key)].into_iter().flatten() {
            if tx.query_row(query, [id], |r| r.get::<_, bool>(0)).optional().map_err(db(m))? == Some(true) {
                return fail(m, if project { "Restore the archived project first." } else { "Restore the archived initiative first." });
            }
        }
    }
    Ok(())
}

/// Issues can't join a project that sits in the archive or Recently deleted.
pub(super) fn check_issue_project(tx: &Transaction<'_>, m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    let Some(project) = str_field(data, "project_id") else { return Ok(()) };
    let state = tx.query_row("SELECT deleted_at IS NOT NULL, archived_at IS NOT NULL FROM projects WHERE id = ?1", [project], |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?))).optional().map_err(db(m))?;
    match state {
        Some((true, _)) => fail(m, "that project was deleted; restore it first"),
        Some((_, true)) => fail(m, "Restore the archived project first."),
        _ => Ok(()),
    }
}

/// Server tick: projects deleted more than `PROJECT_PURGE_DAYS` ago are removed for good,
/// with their milestones and links; their issues lose the project.
/// Projects from before identifiers and lead teams: each project with teams gets a lead team
/// (its first team) and an identifier, numbered in the order the projects were created.
pub(crate) fn backfill(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare("SELECT id, team_ids, lead_team_id FROM projects WHERE identifier IS NULL ORDER BY created_at, id")?;
    let rows: Vec<(String, String, Option<String>)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    drop(stmt);
    for (id, team_ids, lead) in rows {
        let teams: Vec<String> = serde_json::from_str(&team_ids).unwrap_or_default();
        let Some(lead) = lead.filter(|l| teams.contains(l)).or_else(|| teams.first().cloned()) else { continue };
        let (seq, key): (i64, String) = tx.query_row("UPDATE teams SET project_seq = project_seq + 1 WHERE id = ?1 RETURNING project_seq, key", [&lead], |r| Ok((r.get(0)?, r.get(1)?)))?;
        tx.execute("UPDATE projects SET lead_team_id = ?2, identifier = ?3 WHERE id = ?1", params![id, lead, format!("P-{key}-{seq}")])?;
        record(tx, ctx, &schema::TEAMS, &lead, None)?;
        record(tx, ctx, &schema::PROJECTS, &id, None)?;
    }
    Ok(())
}

pub(crate) fn purge(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let cutoff = format_ts(ctx.now_ms - schema::PROJECT_PURGE_DAYS * DAY_MS);
    let mut stmt = tx.prepare("SELECT id FROM projects WHERE deleted_at IS NOT NULL AND deleted_at <= ?1")?;
    let ids: Vec<String> = stmt.query_map(params![cutoff], |r| r.get(0))?.collect::<Result<_, _>>()?;
    drop(stmt);
    for id in ids {
        delete_cascading(tx, ctx, &schema::PROJECTS, &id, None)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::snap;

    #[test]
    fn snaps_to_period_edges() {
        assert_eq!(snap("2027-05-10", "quarter", false).as_deref(), Some("2027-04-01"));
        assert_eq!(snap("2027-05-10", "quarter", true).as_deref(), Some("2027-06-30"));
        assert_eq!(snap("2027-11-02", "half", true).as_deref(), Some("2027-12-31"));
        assert_eq!(snap("2027-03-02", "half", false).as_deref(), Some("2027-01-01"));
        assert_eq!(snap("2028-02-10", "month", true).as_deref(), Some("2028-02-29"), "leap year");
        assert_eq!(snap("2027-08-15", "year", false).as_deref(), Some("2027-01-01"));
        assert_eq!(snap("2027-08-15", "day", true).as_deref(), Some("2027-08-15"));
        assert_eq!(snap("2027-08-15", "week", true), None);
    }

    #[test]
    fn fiscal_years_move_quarters_halves_and_years() {
        use super::snap_in;
        // A fiscal year from April: Q1 is April-June, the year runs April to March.
        assert_eq!(snap_in("2027-02-10", "year", false, 4).as_deref(), Some("2026-04-01"));
        assert_eq!(snap_in("2027-02-10", "year", true, 4).as_deref(), Some("2027-03-31"));
        assert_eq!(snap_in("2027-02-10", "quarter", false, 4).as_deref(), Some("2027-01-01"));
        assert_eq!(snap_in("2027-05-10", "half", true, 4).as_deref(), Some("2027-09-30"));
        // From February: May falls in the quarter May-July.
        assert_eq!(snap_in("2027-05-10", "quarter", false, 2).as_deref(), Some("2027-05-01"));
        assert_eq!(snap_in("2027-05-10", "quarter", true, 2).as_deref(), Some("2027-07-31"));
        assert_eq!(snap_in("2027-12-10", "half", true, 8).as_deref(), Some("2028-01-31"));
        // January is the calendar year.
        assert_eq!(snap_in("2027-05-10", "quarter", true, 1), snap("2027-05-10", "quarter", true));
    }
}
