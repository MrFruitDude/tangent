//! Tangent's planning, inbox and attachment entities seen as Linear objects: projects (with
//! their milestones, links, labels and statuses), cycles, issue relations, saved views
//! (`CustomView`), notifications, favorites, attachments and team memberships.
//!
//! Reads go through `Env::all`/`row`/`visible` like the rest of the layer, so access control
//! (`access.rs`) and private rows (`store::audience_of`) apply. Writes become Tangent mutations
//! applied by `Store::mutate`, so every rule the apps obey holds here too.

use super::db::{op_times, parse_ts, rows};
use super::filter::{Cx, F, Val, children, d, id_of, n, s};
use super::model::{Kind, Obj, Out, related, slug};
use super::mutation::{apply, current_seq, deleted, id_arg, input, mutation as op, need_write, payload, team_id, translate};
use super::query::{Scope, by_id, list, not_found};
use super::{Env, forbidden, invalid, unsupported};
use crate::schema as ts;
use crate::store::read_row;
use async_graphql::Result;
use serde_json::{Map, Value as Json, json};

fn get(row: &Json, k: &str) -> Json {
    row.get(k).cloned().unwrap_or(Json::Null)
}

fn str_of<'a>(row: &'a Json, k: &str) -> Option<&'a str> {
    row.get(k).and_then(Json::as_str)
}

fn ids(row: &Json, k: &str) -> Vec<String> {
    row.get(k).and_then(Json::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect()
}

/// `updatedAt` for rows without their own column: the last op that touched the row.
fn updated(env: &Env, kind: Kind, r: &Json) -> Result<Json> {
    if let Some(u) = str_of(r, "updated_at") {
        return Ok(json!(u));
    }
    let name = kind.entity().map(|e| e.name).unwrap_or_default();
    let last = env.db(|c| op_times(c, name, str_of(r, "id").unwrap_or_default()))?.1;
    Ok(last.map(Json::from).unwrap_or_else(|| get(r, "created_at")))
}

fn empty_connection() -> Obj {
    Obj::Connection {
        nodes: vec![],
        cursors: vec![],
        page: json!({ "hasNextPage": false, "hasPreviousPage": false, "startCursor": null, "endCursor": null }),
        total: 0,
    }
}

// ---- project statuses -------------------------------------------------------------------

const STATUSES: [(&str, &str, &str); 6] = [
    ("backlog", "Backlog", "#bec2c8"),
    ("planned", "Planned", "#e2e2e2"),
    ("started", "In Progress", "#f2c94c"),
    ("paused", "Paused", "#8a8f98"),
    ("completed", "Completed", "#6e79d6"),
    ("canceled", "Canceled", "#95a2b3"),
];

/// Tangent's fixed project statuses as `ProjectStatus` rows. The id is the status type, so
/// `statusId` takes the same values a Tangent project's `status` column holds.
pub fn project_statuses() -> Vec<Json> {
    STATUSES
        .iter()
        .enumerate()
        .map(|(i, (ty, name, color))| json!({ "id": ty, "type": ty, "name": name, "color": color, "position": i as f64, "created_at": "2024-01-01T00:00:00.000Z" }))
        .collect()
}

fn status_row(status: &str) -> Option<Json> {
    project_statuses().into_iter().find(|s| s["id"] == status)
}

// ---- derived values ---------------------------------------------------------------------

/// (total, completed) issues pointing at `id` through `column`, counting what the caller sees.
/// Canceled issues leave the scope, as they do in the apps' progress rings.
fn tally(env: &Env, column: &str, id: &str) -> Result<(f64, f64)> {
    let found = env.db(|c| rows(c, &ts::ISSUES, &format!("WHERE {column} = ?1 AND archived_at IS NULL AND trashed_at IS NULL"), [id]))?;
    let found = env.visible(Kind::Issue, found)?;
    let types: std::collections::HashMap<String, String> = env
        .db(|c| rows(c, &ts::WORKFLOW_STATES, "", []))?
        .into_iter()
        .filter_map(|s| Some((str_of(&s, "id")?.to_string(), str_of(&s, "type")?.to_string())))
        .collect();
    let (mut total, mut done) = (0.0, 0.0);
    for i in &found {
        match str_of(i, "state_id").and_then(|s| types.get(s)).map(String::as_str) {
            Some("canceled") => {}
            Some("completed") => {
                total += 1.0;
                done += 1.0;
            }
            _ => total += 1.0,
        }
    }
    Ok((total, done))
}

fn progress(env: &Env, column: &str, id: &str) -> Result<f64> {
    let (total, done) = tally(env, column, id)?;
    Ok(if total == 0.0 { 0.0 } else { done / total })
}

#[derive(Default)]
struct CycleTiming {
    active: bool,
    future: bool,
    past: bool,
    next: bool,
    previous: bool,
}

fn cycle_timing(env: &Env, r: &Json) -> Result<CycleTiming> {
    let now = env.store.now_ms();
    let span = |c: &Json| (str_of(c, "starts_at").and_then(parse_ts).unwrap_or(0), str_of(c, "ends_at").and_then(parse_ts).unwrap_or(0));
    let (start, end) = span(r);
    let team = str_of(r, "team_id").unwrap_or_default();
    let siblings = env.db(|c| rows(c, &ts::CYCLES, "WHERE team_id = ?1 AND archived_at IS NULL", [team]))?;
    let next = siblings.iter().filter(|c| span(c).0 > now).min_by_key(|c| span(c).0).and_then(|c| str_of(c, "id"));
    let previous = siblings.iter().filter(|c| span(c).1 <= now).max_by_key(|c| span(c).1).and_then(|c| str_of(c, "id"));
    let id = str_of(r, "id");
    Ok(CycleTiming {
        active: start <= now && now < end && r["completed_at"].is_null() && r["archived_at"].is_null(),
        future: start > now && r["archived_at"].is_null(),
        past: end <= now,
        next: id.is_some() && next == id,
        previous: id.is_some() && previous == id,
    })
}

/// The team's cycle running now, if any.
pub fn active_cycle(env: &Env, team: &str) -> Result<Out> {
    let cycles = env.visible(Kind::Cycle, env.db(|c| rows(c, &ts::CYCLES, "WHERE team_id = ?1 AND archived_at IS NULL", [team]))?)?;
    for c in cycles {
        if cycle_timing(env, &c)?.active {
            return Ok(Out::One(Kind::Cycle.wrap(c)));
        }
    }
    Ok(Out::Null)
}

/// Tangent's notification kinds as Linear notification types and categories.
fn notification_type(kind: &str) -> (&str, &'static str) {
    match kind {
        "assigned" => ("issueAssignedToYou", "assignments"),
        "mention" => ("issueMention", "mentions"),
        "comment" => ("issueNewComment", "commentsAndReplies"),
        "status" => ("issueStatusChanged", "statusChanges"),
        "priority" => ("issuePriorityChanged", "statusChanges"),
        other => (other, "system"),
    }
}

fn resolution_out(v: Option<&str>) -> Out {
    match v {
        Some("month") => Out::Enum("month"),
        Some("quarter") => Out::Enum("quarter"),
        Some("half") => Out::Enum("halfYear"),
        Some("year") => Out::Enum("year"),
        _ => Out::Null,
    }
}

fn resolution_in(v: &Json) -> Json {
    match v.as_str() {
        Some("halfYear") => json!("half"),
        _ => v.clone(),
    }
}

/// A favorite's `kind` and Linear's name for it.
fn favorite_type(kind: &str) -> &str {
    match kind {
        "view" => "customView",
        "page" => "predefinedView",
        other => other,
    }
}

// ---- fields -----------------------------------------------------------------------------

/// Resolve `field` on a row of one of this module's kinds.
pub fn field(env: &Env, args: &Map<String, Json>, kind: Kind, r: &Json, field: &str) -> Result<Option<Out>> {
    let id = str_of(r, "id").unwrap_or_default();
    // Shared by every kind here.
    match field {
        "id" => return Ok(Some(Out::Val(get(r, "id")))),
        "createdAt" => return Ok(Some(Out::Val(get(r, "created_at")))),
        "updatedAt" => return Ok(Some(Out::Val(updated(env, kind, r)?))),
        _ => {}
    }
    Ok(Some(match (kind, field) {
        // Project
        (Kind::Project, "name" | "icon") => Out::Val(get(r, field)),
        (Kind::Project, "description") => Out::Val(json!(env.file_links(str_of(r, "description").unwrap_or("")))),
        (Kind::Project, "color") => Out::Val(json!(str_of(r, "color").unwrap_or("#8A8F98"))),
        (Kind::Project, "status") => match status_row(str_of(r, "status").unwrap_or("backlog")) {
            Some(s) => Out::One(Kind::ProjectStatus.wrap(s)),
            None => return Err(super::internal(format!("project {id} has an unknown status"))),
        },
        (Kind::Project, "state") => Out::Val(json!(str_of(r, "status").unwrap_or("backlog"))),
        (Kind::Project, "priority") => Out::Val(json!(r["priority"].as_i64().unwrap_or(0))),
        (Kind::Project, "priorityLabel") => {
            let p = r["priority"].as_i64().unwrap_or(0) as usize;
            Out::Val(json!(super::PRIORITY_LABELS.get(p).copied().unwrap_or("No priority")))
        }
        (Kind::Project, "prioritySortOrder") => {
            let p = r["priority"].as_i64().unwrap_or(0);
            Out::Val(json!(if p == 0 { 5 } else { p }))
        }
        (Kind::Project, "sortOrder") => Out::Val(json!(r["sort_order"].as_f64().unwrap_or(0.0))),
        (Kind::Project, "lead") => related(env, Kind::User, str_of(r, "lead_id"))?,
        (Kind::Project, "creator") => related(env, Kind::User, str_of(r, "creator_id"))?,
        (Kind::Project, "teams") => Out::One(list(env, Kind::Team, args, Scope::Ids(ids(r, "team_ids")))?),
        (Kind::Project, "members") => Out::One(list(env, Kind::User, args, Scope::Ids(ids(r, "member_ids")))?),
        (Kind::Project, "labelIds") => Out::Val(json!(ids(r, "label_ids"))),
        (Kind::Project, "labels") => Out::One(list(env, Kind::ProjectLabel, args, Scope::Ids(ids(r, "label_ids")))?),
        (Kind::Project, "startDate") => Out::Val(get(r, "start_date")),
        (Kind::Project, "targetDate") => Out::Val(get(r, "target_date")),
        (Kind::Project, "startDateResolution") => resolution_out(str_of(r, "start_date_resolution")),
        (Kind::Project, "targetDateResolution") => resolution_out(str_of(r, "target_date_resolution")),
        (Kind::Project, "completedAt") => Out::Val(get(r, "completed_at")),
        (Kind::Project, "canceledAt") => Out::Val(get(r, "canceled_at")),
        // Archived or in the trash, as in Linear (a trashed project has `archivedAt` too).
        (Kind::Project, "archivedAt") => Out::Val(r.get("archived_at").filter(|v| v.is_string()).or(r.get("deleted_at")).cloned().unwrap_or(Json::Null)),
        (Kind::Project, "autoArchivedAt") => Out::Val(get(r, "auto_archived_at")),
        (Kind::Project, "trashed") => Out::Val(json!(!r["deleted_at"].is_null())),
        (Kind::Project, "slugId") => Out::Val(json!(str_of(r, "identifier").unwrap_or(id))),
        (Kind::Project, "url") => Out::Val(json!(project_url(env, r))),
        (Kind::Project, "projectUpdates") => Out::One(list(env, Kind::ProjectUpdate, args, Scope::Eq("project_id", id.into()))?),
        (Kind::Project, "health") => health_out(str_of(r, "health")).map(Out::Enum).unwrap_or(Out::Null),
        (Kind::Project, "healthUpdatedAt") => Out::Val(get(r, "last_update_at")),
        (Kind::Project, "lastUpdate") => {
            let latest = env.db(|c| rows(c, &ts::PROJECT_UPDATES, "WHERE project_id = ?1 ORDER BY created_at DESC LIMIT 1", [id]))?;
            match env.visible(Kind::ProjectUpdate, latest)?.pop() {
                Some(u) => Out::One(Kind::ProjectUpdate.wrap(u)),
                None => Out::Null,
            }
        }

        // ProjectUpdate
        (Kind::ProjectUpdate, "body") => Out::Val(json!(env.file_links(str_of(r, "body").unwrap_or("")))),
        (Kind::ProjectUpdate, "health") => Out::Enum(health_out(str_of(r, "health")).unwrap_or("onTrack")),
        (Kind::ProjectUpdate, "editedAt") => Out::Val(get(r, "edited_at")),
        (Kind::ProjectUpdate, "user") => related(env, Kind::User, str_of(r, "user_id"))?,
        (Kind::ProjectUpdate, "project") => related(env, Kind::Project, str_of(r, "project_id"))?,
        (Kind::ProjectUpdate, "url") => Out::Val(json!(project_update_url(env, r, &format!("update-{id}")))),
        (Kind::ProjectUpdate, "slugId") => Out::Val(json!(id)),
        (Kind::ProjectUpdate, "diff") => Out::Val(get(r, "diff")),
        (Kind::ProjectUpdate, "isDiffHidden") => Out::Val(json!(r["diff"].is_null())),
        (Kind::ProjectUpdate, "comments") => Out::One(list(env, Kind::Comment, args, Scope::Eq("project_update_id", id.into()))?),
        (Kind::ProjectUpdate, "commentCount") => {
            let all = env.db(|c| rows(c, &ts::COMMENTS, "WHERE project_update_id = ?1", [id]))?;
            Out::Val(json!(env.visible(Kind::Comment, all)?.len()))
        }
        (Kind::ProjectUpdate, "isStale") => {
            // The project's latest update goes stale when the next one is overdue or missing.
            let project = env.row(Kind::Project, str_of(r, "project_id").unwrap_or_default())?;
            let stale = project.is_some_and(|p| {
                matches!(str_of(&p, "update_staleness"), Some("overdue" | "missing")) && str_of(&p, "last_update_at") == str_of(r, "created_at")
            });
            Out::Val(json!(stale))
        }
        (Kind::Project, "issues") => Out::One(list(env, Kind::Issue, args, Scope::Eq("project_id", id.into()))?),
        (Kind::Project, "needs") => super::customers::needs_of(env, args, "project_id", id)?,
        (Kind::Project, "initiatives") => Out::One(list(
            env,
            Kind::Initiative,
            args,
            Scope::Sql("WHERE id IN (SELECT initiative_id FROM initiative_projects WHERE project_id = ?1) ORDER BY sort_order", id.into()),
        )?),

        // Document (documents.rs): a page. Writes merge like the apps' (doc_collab.rs).
        (Kind::Document, "title" | "icon" | "color") => Out::Val(get(r, field)),
        (Kind::Document, "content") => {
            // What this caller has seen: its next `documentUpdate` merges against it.
            let rev = r["revision"].as_i64().unwrap_or(0);
            let now = crate::time::format_ts(env.store.now_ms());
            env.db(|c| crate::doc_collab::record_read(c, &env.caller.user_id, id, rev, &now))?;
            Out::Val(json!(env.file_links(str_of(r, "body").unwrap_or(""))))
        }
        (Kind::Document, "slugId") => Out::Val(json!(id)),
        // A web address like every other entity's (`links.rs` opens the page in the app).
        (Kind::Document, "url") => Out::Val(json!(format!("{}/document/{id}", env.config.public_url.trim_end_matches('/')))),
        (Kind::Document, "creator") => related(env, Kind::User, str_of(r, "creator_id"))?,
        (Kind::Document, "updatedBy") => related(env, Kind::User, str_of(r, "updated_by"))?,
        (Kind::Document, "project") => related(env, Kind::Project, str_of(r, "project_id"))?,
        (Kind::Document, "initiative") => related(env, Kind::Initiative, str_of(r, "initiative_id"))?,
        (Kind::Document, "team") => related(env, Kind::Team, str_of(r, "team_id"))?,
        (Kind::Document, "issue") => related(env, Kind::Issue, str_of(r, "issue_id"))?,
        (Kind::Document, "parentDocument") => related(env, Kind::Document, str_of(r, "parent_id"))?,

        // Initiative (initiatives.rs)
        (Kind::Initiative, "archivedAt") => Out::Val(get(r, "archived_at")),
        (Kind::Initiative, "trashed") => Out::Val(if r["deleted_at"].is_string() { json!(true) } else { Json::Null }),
        (Kind::Initiative, "name" | "icon" | "color") => Out::Val(get(r, field)),
        (Kind::Initiative, "description" | "content") => Out::Val(json!(env.file_links(str_of(r, "description").unwrap_or("")))),
        (Kind::Initiative, "status") => Out::Enum(match str_of(r, "status") {
            Some("proposed") => "Proposed",
            Some("active") => "Active",
            Some("done") => "Completed",
            Some("canceled") => "Canceled",
            _ => "Planned",
        }),
        (Kind::Initiative, "priority") => Out::Val(json!(r["priority"].as_i64().unwrap_or(0))),
        (Kind::Initiative, "prioritySortOrder") => {
            let p = r["priority"].as_i64().unwrap_or(0);
            Out::Val(json!(if p == 0 { 5 } else { p }))
        }
        (Kind::Initiative, "sortOrder") => Out::Val(json!(r["sort_order"].as_f64().unwrap_or(0.0))),
        (Kind::Initiative, "slugId") => Out::Val(json!(str_of(r, "identifier").unwrap_or(id))),
        (Kind::Initiative, "url") => Out::Val(json!(format!("{}/initiative/{}", env.config.public_url.trim_end_matches('/'), str_of(r, "identifier").unwrap_or(id)))),
        (Kind::Initiative, "owner") => related(env, Kind::User, str_of(r, "owner_id"))?,
        (Kind::Initiative, "creator") => related(env, Kind::User, str_of(r, "creator_id"))?,
        (Kind::Initiative, "leadTeam") => related(env, Kind::Team, str_of(r, "lead_team_id"))?,
        (Kind::Initiative, "parentInitiative") => related(env, Kind::Initiative, str_of(r, "parent_id"))?,
        // Every initiative with a link to this one, not only those whose first parent it is.
        (Kind::Initiative, "subInitiatives") => Out::One(list(
            env,
            Kind::Initiative,
            args,
            Scope::Sql("WHERE id IN (SELECT initiative_id FROM initiative_parents WHERE parent_id = ?1)", id.into()),
        )?),
        (Kind::Initiative, "targetDate") => Out::Val(get(r, "target_date")),
        (Kind::Initiative, "targetDateResolution") => resolution_out(str_of(r, "target_date_resolution")),
        (Kind::Initiative, "startedAt") => Out::Val(get(r, "started_at")),
        (Kind::Initiative, "completedAt") => Out::Val(get(r, "completed_at")),
        (Kind::Initiative, "health") => health_out(str_of(r, "health")).map(Out::Enum).unwrap_or(Out::Null),
        (Kind::Initiative, "healthUpdatedAt") => Out::Val(get(r, "last_update_at")),
        (Kind::Initiative, "frequencyResolution") => Out::Enum("weekly"),
        (Kind::Initiative, "projects") => Out::One(list(
            env,
            Kind::Project,
            args,
            Scope::Sql("WHERE deleted_at IS NULL AND id IN (SELECT project_id FROM initiative_projects WHERE initiative_id = ?1)", id.into()),
        )?),
        (Kind::Initiative, "initiativeUpdates") => Out::One(list(env, Kind::InitiativeUpdate, args, Scope::Eq("initiative_id", id.into()))?),
        (Kind::Initiative, "lastUpdate") => {
            let latest = env.db(|c| rows(c, &crate::initiatives::INITIATIVE_UPDATES, "WHERE initiative_id = ?1 ORDER BY created_at DESC LIMIT 1", [id]))?;
            match env.visible(Kind::InitiativeUpdate, latest)?.pop() {
                Some(u) => Out::One(Kind::InitiativeUpdate.wrap(u)),
                None => Out::Null,
            }
        }

        // InitiativeRelation (initiative_tree.rs): `initiative` is the parent, `relatedInitiative`
        // the child. Seen only by people who see both.
        (Kind::InitiativeRelation, "initiative") => related(env, Kind::Initiative, str_of(r, "parent_id"))?,
        (Kind::InitiativeRelation, "relatedInitiative") => related(env, Kind::Initiative, str_of(r, "initiative_id"))?,
        (Kind::InitiativeRelation, "sortOrder") => Out::Val(json!(r["sort_order"].as_f64().unwrap_or(0.0))),
        (Kind::InitiativeRelation, "user") => related(env, Kind::User, str_of(r, "creator_id"))?,
        (Kind::InitiativeRelation, "archivedAt") => Out::Null,

        // InitiativeUpdate
        (Kind::InitiativeUpdate, "body") => Out::Val(json!(env.file_links(str_of(r, "body").unwrap_or("")))),
        (Kind::InitiativeUpdate, "health") => Out::Enum(health_out(str_of(r, "health")).unwrap_or("onTrack")),
        (Kind::InitiativeUpdate, "editedAt") => Out::Val(get(r, "edited_at")),
        (Kind::InitiativeUpdate, "user") => related(env, Kind::User, str_of(r, "user_id"))?,
        (Kind::InitiativeUpdate, "initiative") => related(env, Kind::Initiative, str_of(r, "initiative_id"))?,
        (Kind::InitiativeUpdate, "slugId") => Out::Val(json!(id)),
        (Kind::InitiativeUpdate, "comments") => Out::One(list(env, Kind::Comment, args, Scope::Eq("initiative_update_id", id.into()))?),
        (Kind::InitiativeUpdate, "commentCount") => {
            let all = env.db(|c| rows(c, &ts::COMMENTS, "WHERE initiative_update_id = ?1", [id]))?;
            Out::Val(json!(env.visible(Kind::Comment, all)?.len()))
        }
        (Kind::Project, "projectMilestones") => Out::One(list(env, Kind::Milestone, args, Scope::Eq("project_id", id.into()))?),
        (Kind::Project, "externalLinks") => Out::One(list(env, Kind::ProjectLink, args, Scope::Eq("project_id", id.into()))?),
        (Kind::Project, "resourceCount") => {
            let links = env.db(|c| c.query_row("SELECT COUNT(*) FROM project_links WHERE project_id = ?1", [id], |r| r.get::<_, i64>(0)))?;
            Out::Val(json!(links))
        }
        (Kind::Project, "progress") => Out::Val(json!(progress(env, "project_id", id)?)),
        (Kind::Project, "scope") => Out::Val(json!(tally(env, "project_id", id)?.0)),
        (Kind::Project, "frequencyResolution") => Out::Enum("weekly"),
        // A project's and an initiative's pages (DIR-252, DIR-237), as far as the caller sees them.
        (Kind::Project, "documents") => Out::One(list(env, Kind::Document, args, Scope::Eq("project_id", id.into()))?),
        (Kind::Initiative, "documents") => Out::One(list(env, Kind::Document, args, Scope::Eq("initiative_id", id.into()))?),
        (
            Kind::Project,
            "comments" | "history" | "initiativeToProjects" | "relations"
            | "inverseRelations" | "attachments",
        ) => Out::One(empty_connection()),

        // Cycle
        (Kind::Cycle, "archivedAt") => Out::Val(get(r, "archived_at")),
        (Kind::Cycle, "name") => Out::Val(get(r, "name")),
        (Kind::Cycle, "number") => Out::Val(json!(r["number"].as_f64().unwrap_or(0.0))),
        (Kind::Cycle, "startsAt") => Out::Val(get(r, "starts_at")),
        (Kind::Cycle, "endsAt") => Out::Val(get(r, "ends_at")),
        (Kind::Cycle, "completedAt") => Out::Val(get(r, "completed_at")),
        (Kind::Cycle, "team") => related(env, Kind::Team, str_of(r, "team_id"))?,
        (Kind::Cycle, "issues") => Out::One(list(env, Kind::Issue, args, Scope::Eq("cycle_id", id.into()))?),
        (
            Kind::Cycle,
            "uncompletedIssuesUponClose" | "scopeHistory" | "completedScopeHistory" | "inProgressScopeHistory" | "issueCountHistory"
            | "completedIssueCountHistory",
        ) => return super::analytics::cycle_field(env, args, r, field),
        (Kind::Cycle, "progress") => Out::Val(json!(progress(env, "cycle_id", id)?)),
        (Kind::Cycle, "isActive") => Out::Val(json!(cycle_timing(env, r)?.active)),
        (Kind::Cycle, "isFuture") => Out::Val(json!(cycle_timing(env, r)?.future)),
        (Kind::Cycle, "isPast") => Out::Val(json!(cycle_timing(env, r)?.past)),
        (Kind::Cycle, "isNext") => Out::Val(json!(cycle_timing(env, r)?.next)),
        (Kind::Cycle, "isPrevious") => Out::Val(json!(cycle_timing(env, r)?.previous)),

        // ProjectMilestone
        (Kind::Milestone, "name" | "description") => Out::Val(get(r, field)),
        (Kind::Milestone, "targetDate") => Out::Val(get(r, "target_date")),
        (Kind::Milestone, "sortOrder") => Out::Val(json!(r["sort_order"].as_f64().unwrap_or(0.0))),
        (Kind::Milestone, "project") => related(env, Kind::Project, str_of(r, "project_id"))?,
        (Kind::Milestone, "issues") => Out::One(list(env, Kind::Issue, args, Scope::Eq("milestone_id", id.into()))?),
        (Kind::Milestone, "progress") => Out::Val(json!(progress(env, "milestone_id", id)?)),
        (Kind::Milestone, "status") => {
            let (total, done) = tally(env, "milestone_id", id)?;
            let today = crate::time::format_ts(env.store.now_ms());
            let overdue = str_of(r, "target_date").is_some_and(|t| t < &today[..10]);
            Out::Enum(if total > 0.0 && done == total {
                "done"
            } else if overdue {
                "overdue"
            } else if done > 0.0 {
                "next"
            } else {
                "unstarted"
            })
        }

        // IssueRelation
        (Kind::Relation, "type") => Out::Val(get(r, "type")),
        // A relation or attachment listed with `includeArchived: true` may point at a trashed
        // issue; its non-null `issue` then still resolves (with `trashed: true`).
        (Kind::Relation, "issue") => related_issue_with_trash(env, str_of(r, "issue_id"))?,
        (Kind::Relation, "relatedIssue") => related_issue_with_trash(env, str_of(r, "related_issue_id"))?,

        // CustomView (a Tangent saved view). `filterData` is Tangent's own view filter JSON.
        (Kind::View, "name" | "description" | "icon" | "color") => Out::Val(get(r, field)),
        (Kind::View, "shared") => Out::Val(json!(r["shared"].as_bool().unwrap_or(false))),
        (Kind::View, "filterData" | "filters") => Out::Val(r.get("filters").cloned().filter(Json::is_object).unwrap_or_else(|| json!({}))),
        (Kind::View, "modelName") => Out::Val(json!("Issue")),
        (Kind::View, "slugId") => Out::Val(json!(id)),
        (Kind::View, "creator" | "owner") => related(env, Kind::User, str_of(r, "owner_id"))?,
        (Kind::View, "team") => related(env, Kind::Team, str_of(r, "team_id"))?,
        (Kind::View, "organization") => Out::One(Obj::Organization),
        (Kind::View, "issues") => {
            let matching = view_issue_ids(env, r)?;
            Out::One(list(env, Kind::Issue, args, Scope::Ids(matching))?)
        }
        (Kind::View, "projects" | "initiatives") => Out::One(empty_connection()),

        // IssueNotification
        (Kind::Notification, "type") => Out::Val(json!(notification_type(str_of(r, "kind").unwrap_or_default()).0)),
        (Kind::Notification, "category") => Out::Enum(notification_type(str_of(r, "kind").unwrap_or_default()).1),
        (Kind::Notification, "readAt") => Out::Val(get(r, "read_at")),
        (Kind::Notification, "snoozedUntilAt") => Out::Val(get(r, "snoozed_until")),
        (Kind::Notification, "archivedAt") => Out::Val(get(r, "deleted_at")),
        (Kind::Notification, "actor") => related(env, Kind::User, str_of(r, "actor_id"))?,
        (Kind::Notification, "user") => related(env, Kind::User, str_of(r, "user_id"))?,
        (Kind::Notification, "issueId") => Out::Val(get(r, "issue_id")),
        (Kind::Notification, "issue") => related(env, Kind::Issue, str_of(r, "issue_id"))?,
        (Kind::Notification, "commentId") => Out::Val(get(r, "comment_id")),
        (Kind::Notification, "comment") => related(env, Kind::Comment, str_of(r, "comment_id"))?,
        (Kind::Notification, "team") => {
            let issue = env.row(Kind::Issue, str_of(r, "issue_id").unwrap_or_default())?;
            related(env, Kind::Team, issue.as_ref().and_then(|i| str_of(i, "team_id")))?
        }

        // Favorite
        (Kind::Favorite, "type") => Out::Val(json!(favorite_type(str_of(r, "kind").unwrap_or_default()))),
        (Kind::Favorite, "sortOrder") => Out::Val(json!(r["sort_order"].as_f64().unwrap_or(0.0))),
        (Kind::Favorite, "owner" | "user") => related(env, Kind::User, str_of(r, "user_id"))?,
        (Kind::Favorite, "url") => Out::Null,
        (Kind::Favorite, "children") => Out::One(empty_connection()),
        (Kind::Favorite, "issue" | "project" | "cycle" | "customView" | "team" | "label" | "projectLabel" | "predefinedViewType") => {
            let target = str_of(r, "target_id");
            match (str_of(r, "kind").unwrap_or_default(), field) {
                ("issue", "issue") => related(env, Kind::Issue, target)?,
                ("project", "project") => related(env, Kind::Project, target)?,
                ("cycle", "cycle") => related(env, Kind::Cycle, target)?,
                ("view", "customView") => related(env, Kind::View, target)?,
                ("team", "team") => related(env, Kind::Team, target)?,
                ("label", "label") => related(env, Kind::Label, target)?,
                ("label", "projectLabel") => related(env, Kind::ProjectLabel, target)?,
                ("page", "predefinedViewType") => Out::Val(json!(target)),
                _ => Out::Null,
            }
        }

        // Attachment
        (Kind::Attachment, "title") => Out::Val(json!(str_of(r, "title").or(str_of(r, "url")).unwrap_or("Attachment"))),
        (Kind::Attachment, "subtitle") => Out::Val(get(r, "subtitle")),
        (Kind::Attachment, "url") => Out::Val(json!(env.file_links(str_of(r, "url").unwrap_or_default()))),
        (Kind::Attachment, "metadata") => Out::Val(r.get("metadata").cloned().filter(Json::is_object).unwrap_or_else(|| json!({}))),
        (Kind::Attachment, "groupBySource") => Out::Val(json!(false)),
        (Kind::Attachment, "creator") => related(env, Kind::User, str_of(r, "creator_id"))?,
        (Kind::Attachment, "issue") => related_issue_with_trash(env, str_of(r, "issue_id"))?,
        // The product a link points into (`zendesk`, `slack`, …), as Linear names it; otherwise
        // the attachment's kind.
        (Kind::Attachment, "sourceType") => Out::Val(json!(str_of(r, "source").or(str_of(r, "kind")).unwrap_or("link"))),
        (Kind::Attachment, "source") => {
            let mut src = json!({ "type": str_of(r, "kind").unwrap_or("link") });
            if let Some(icon) = str_of(r, "icon_url") {
                src["iconUrl"] = json!(icon);
            }
            Out::Val(src)
        }

        // EntityExternalLink (a project resource)
        (Kind::ProjectLink, "label") => Out::Val(json!(str_of(r, "label").or(str_of(r, "url")).unwrap_or_default())),
        (Kind::ProjectLink, "url") => Out::Val(get(r, "url")),
        (Kind::ProjectLink, "sortOrder") => Out::Val(json!(r["sort_order"].as_f64().unwrap_or(0.0))),
        (Kind::ProjectLink, "project") => related(env, Kind::Project, str_of(r, "project_id"))?,

        // ProjectLabel
        (Kind::ProjectLabel, "name") => Out::Val(get(r, "name")),
        (Kind::ProjectLabel, "color") => Out::Val(json!(str_of(r, "color").unwrap_or("#8A8F98"))),
        (Kind::ProjectLabel, "isGroup") => Out::Val(json!(false)),
        (Kind::ProjectLabel, "organization") => Out::One(Obj::Organization),
        (Kind::ProjectLabel, "children") => Out::One(empty_connection()),
        (Kind::ProjectLabel, "projects") => {
            Out::One(list(env, Kind::Project, args, Scope::Sql("WHERE EXISTS (SELECT 1 FROM json_each(projects.label_ids) WHERE value = ?1)", id.into()))?)
        }

        // TeamMembership
        (Kind::Membership, "team") => related(env, Kind::Team, str_of(r, "team_id"))?,
        (Kind::Membership, "user") => related(env, Kind::User, str_of(r, "user_id"))?,
        (Kind::Membership, "owner") => Out::Val(json!(str_of(r, "role") == Some("owner"))),
        (Kind::Membership, "sortOrder") => Out::Val(json!(0.0)),

        // ProjectStatus
        (Kind::ProjectStatus, "name" | "color" | "position") => Out::Val(get(r, field)),
        (Kind::ProjectStatus, "type") => Out::Val(get(r, "type")),
        (Kind::ProjectStatus, "indefinite") => Out::Val(json!(matches!(str_of(r, "type"), Some("backlog" | "paused")))),
        _ => return Ok(None),
    }))
}

/// The issues a saved view lists for the caller, by Tangent's own view filter (`viewfilter.rs`),
/// over the issues the caller can see.
fn view_issue_ids(env: &Env, view: &Json) -> Result<Vec<String>> {
    let filter = crate::viewfilter::ViewFilter::parse(view.get("filters").unwrap_or(&json!({}))).map_err(invalid)?;
    let mut entities = Map::new();
    for kind in [Kind::Issue, Kind::State, Kind::Relation, Kind::Attachment, Kind::Team, Kind::Membership] {
        let name = kind.entity().map(|e| e.name).unwrap_or_default();
        entities.insert(name.into(), Json::Array(env.all(kind)?));
    }
    let subs = env.db(|c| rows(c, &ts::ISSUE_SUBSCRIPTIONS, "", []))?;
    entities.insert("issue_subscriptions".into(), Json::Array(subs));
    // Customer and release filters (CUST-17, RLS-09): the rows the caller sees (guests see no
    // customer data), and releases of live pipelines only.
    let live = env.db(crate::releases::live_release_ids)?;
    for (name, entity) in [
        ("customer_requests", &crate::customers::CUSTOMER_REQUESTS),
        ("customers", &crate::customers::CUSTOMERS),
        ("issue_releases", &crate::releases::ISSUE_RELEASES),
        ("releases", &crate::releases::RELEASES),
    ] {
        let mut found = env.db(|c| crate::access::rows_for(c, &env.access, entity, "", []))?;
        if matches!(name, "issue_releases" | "releases") {
            let key = if name == "releases" { "id" } else { "release_id" };
            found.retain(|r| r[key].as_str().is_some_and(|id| live.contains(id)));
        }
        entities.insert(name.into(), Json::Array(found));
    }
    let snap = crate::viewfilter::Snapshot::from_entities(&Json::Object(entities), Some(&env.caller.user_id));
    let mut matching = snap.matching(&filter, env.store.now_ms(), &jiff::tz::TimeZone::UTC);
    if let Some(team) = str_of(view, "team_id") {
        matching.retain(|i| snap.issue(i).and_then(|row| str_of(row, "team_id")) == Some(team));
    }
    Ok(matching)
}

// ---- root queries -----------------------------------------------------------------------

fn by_url(env: &Env, args: &Map<String, Json>) -> Result<Obj> {
    let url = args.get("url").and_then(Json::as_str).ok_or_else(|| invalid("`url` is required"))?;
    let mut a = args.clone();
    a.remove("url");
    list(env, Kind::Attachment, &a, Scope::Eq("url", url.into()))
}

/// A project by id, or by its identifier (`P-TNG-3`, Linear's `slugId`).
fn project_ref(env: &Env, r: &str) -> Result<Option<Json>> {
    if let Some(p) = env.row(Kind::Project, r)? {
        return Ok(Some(p));
    }
    let found = env.db(|c| rows(c, &ts::PROJECTS, "WHERE identifier = ?1 COLLATE NOCASE", [r]))?;
    Ok(env.visible(Kind::Project, found)?.pop())
}

/// A project's web address: its identifier, else a slug of its name.
pub(crate) fn project_url(env: &Env, r: &Json) -> String {
    let id = str_of(r, "id").unwrap_or_default();
    let key = str_of(r, "identifier").map(str::to_string).unwrap_or_else(|| slug(str_of(r, "name").unwrap_or(id)));
    format!("{}/project/{key}", env.config.public_url)
}

/// Where a project update lives: its project's Updates tab, anchored at the update.
pub(crate) fn project_update_url(env: &Env, update: &Json, anchor: &str) -> String {
    let project = env.store.with_conn(|c| read_row(c, &ts::PROJECTS, str_of(update, "project_id").unwrap_or_default())).ok().flatten();
    let base = project.map(|p| project_url(env, &p)).unwrap_or_else(|| env.config.public_url.clone());
    format!("{base}/updates#{anchor}")
}

/// Linear's spelling of a project health (`onTrack`, `atRisk`, `offTrack`).
pub(crate) fn health_out(h: Option<&str>) -> Option<&'static str> {
    match h? {
        "on_track" => Some("onTrack"),
        "at_risk" => Some("atRisk"),
        "off_track" => Some("offTrack"),
        _ => None,
    }
}

pub fn query(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    let all = |kind| -> Result<Option<Out>> { Ok(Some(Out::One(list(env, kind, args, Scope::All)?))) };
    let one = |kind| -> Result<Option<Out>> { by_id(env, kind, args).map(Some) };
    match field {
        "projects" => all(Kind::Project),
        "project" => {
            let id = args.get("id").and_then(Json::as_str).ok_or_else(|| invalid("`id` is required"))?;
            project_ref(env, id)?.map(|p| Some(Out::One(Kind::Project.wrap(p)))).ok_or_else(|| not_found("Project"))
        }
        "projectStatuses" => all(Kind::ProjectStatus),
        "projectStatus" => one(Kind::ProjectStatus),
        "cycles" => all(Kind::Cycle),
        "cycle" => one(Kind::Cycle),
        "projectMilestones" => all(Kind::Milestone),
        "projectMilestone" => one(Kind::Milestone),
        "issueRelations" => all(Kind::Relation),
        "issueRelation" => one(Kind::Relation),
        "customViews" => all(Kind::View),
        "customView" => one(Kind::View),
        "notifications" => all(Kind::Notification),
        "notification" => one(Kind::Notification),
        "favorites" => all(Kind::Favorite),
        "favorite" => one(Kind::Favorite),
        "attachments" => all(Kind::Attachment),
        "attachment" => one(Kind::Attachment),
        "attachmentsForURL" => Ok(Some(Out::One(by_url(env, args)?))),
        "attachmentIssue" => {
            let id = args.get("id").and_then(Json::as_str).ok_or_else(|| invalid("`id` is required"))?;
            let a = env.row(Kind::Attachment, id)?.ok_or_else(|| not_found("Attachment"))?;
            related(env, Kind::Issue, str_of(&a, "issue_id")).map(Some)
        }
        "projectLabels" => all(Kind::ProjectLabel),
        "projectLabel" => one(Kind::ProjectLabel),
        "teamMemberships" => all(Kind::Membership),
        "teamMembership" => one(Kind::Membership),
        "entityExternalLink" => one(Kind::ProjectLink),
        "projectUpdates" => all(Kind::ProjectUpdate),
        "projectUpdate" => one(Kind::ProjectUpdate),
        "initiatives" => all(Kind::Initiative),
        // By id or by its slug (the identifier in its web address), as Linear's `initiative(id:)`.
        "initiative" => match by_id(env, Kind::Initiative, args) {
            Ok(out) => Ok(Some(out)),
            Err(e) => {
                let id = args.get("id").and_then(Json::as_str).unwrap_or_default();
                let found = env.all(Kind::Initiative)?.into_iter().find(|i| str_of(i, "identifier").is_some_and(|k| k.eq_ignore_ascii_case(id)));
                found.map(|i| Some(Out::One(Kind::Initiative.wrap(i)))).ok_or(e)
            }
        },
        "initiativeUpdates" => all(Kind::InitiativeUpdate),
        "initiativeUpdate" => one(Kind::InitiativeUpdate),
        "initiativeRelations" => all(Kind::InitiativeRelation),
        "initiativeRelation" => one(Kind::InitiativeRelation),
        "documents" => all(Kind::Document),
        "document" => one(Kind::Document),
        _ => match super::releases::query(env, args, field)? {
            Some(out) => Ok(Some(out)),
            None => match super::triage_api::query(env, args, field)? {
                Some(out) => Ok(Some(out)),
                None => match super::customers::query(env, args, field)? {
                    Some(out) => Ok(Some(out)),
                    None => super::agent_api::query(env, args, field),
                },
            },
        },
    }
}

// ---- filters ----------------------------------------------------------------------------

fn b(v: bool) -> F {
    F::Scalar(Val::Bool(Some(v)))
}

/// Filter keys of this module's kinds, and keys every kind shares.
pub(crate) fn filter_field(cx: &Cx, kind: Kind, row: &Json, key: &str) -> Result<Option<F>> {
    use F::*;
    let env = cx.env;
    let rel = |k: Kind, col: &str| -> Result<F> { Ok(Rel(k, cx.lookup(k, id_of(row, col))?)) };
    let many = |k: Kind, col: &str| -> Result<F> {
        let rows = ids(row, col).into_iter().filter_map(|i| cx.lookup(k, Some(&i)).transpose()).collect::<Result<Vec<_>>>()?;
        Ok(Coll(k, rows))
    };
    Ok(Some(match (kind, key) {
        (Kind::Project, "name") => Scalar(s(row, "name")),
        (Kind::Project, "slugId") => Scalar(s(row, "identifier")),
        (Kind::Project, "state") => Scalar(s(row, "status")),
        (Kind::Project, "status") => Rel(Kind::ProjectStatus, status_row(str_of(row, "status").unwrap_or("backlog"))),
        (Kind::Project, "priority") => Scalar(n(row, "priority")),
        (Kind::Project, "startDate") => Scalar(d(row, "start_date")),
        (Kind::Project, "targetDate") => Scalar(d(row, "target_date")),
        (Kind::Project, "completedAt") => Scalar(d(row, "completed_at")),
        (Kind::Project, "canceledAt") => Scalar(d(row, "canceled_at")),
        (Kind::Project, "lead") => rel(Kind::User, "lead_id")?,
        (Kind::Project, "creator") => rel(Kind::User, "creator_id")?,
        (Kind::Project, "leadTeam") => rel(Kind::Team, "lead_team_id")?,
        (Kind::Project, "members") => many(Kind::User, "member_ids")?,
        (Kind::Project, "accessibleTeams") => many(Kind::Team, "team_ids")?,
        (Kind::Project, "labels") => many(Kind::ProjectLabel, "label_ids")?,
        (Kind::Project, "issues") => Coll(Kind::Issue, children(cx, Kind::Issue, "project_id", row)?),
        (Kind::Project, "projectMilestones") => Coll(Kind::Milestone, children(cx, Kind::Milestone, "project_id", row)?),
        (Kind::Project, "searchableContent") => {
            Scalar(Val::Str(Some(format!("{} {}", str_of(row, "name").unwrap_or(""), str_of(row, "description").unwrap_or("")))))
        }
        (Kind::ProjectStatus, "name") => Scalar(s(row, "name")),
        (Kind::ProjectStatus, "type") => Scalar(s(row, "type")),
        (Kind::ProjectStatus, "position") => Scalar(n(row, "position")),
        (Kind::Cycle, "archivedAt") => Scalar(d(row, "archived_at")),
        (Kind::Cycle, "name") => Scalar(s(row, "name")),
        (Kind::Cycle, "number") => Scalar(n(row, "number")),
        (Kind::Cycle, "startsAt") => Scalar(d(row, "starts_at")),
        (Kind::Cycle, "endsAt") => Scalar(d(row, "ends_at")),
        (Kind::Cycle, "completedAt") => Scalar(d(row, "completed_at")),
        (Kind::Cycle, "team") => rel(Kind::Team, "team_id")?,
        (Kind::Cycle, "issues") => Coll(Kind::Issue, children(cx, Kind::Issue, "cycle_id", row)?),
        (Kind::Cycle, "isActive") => b(cycle_timing(env, row)?.active),
        (Kind::Cycle, "isFuture") => b(cycle_timing(env, row)?.future),
        (Kind::Cycle, "isPast") => b(cycle_timing(env, row)?.past),
        (Kind::Cycle, "isNext") => b(cycle_timing(env, row)?.next),
        (Kind::Cycle, "isPrevious") => b(cycle_timing(env, row)?.previous),
        (Kind::Milestone, "name") => Scalar(s(row, "name")),
        (Kind::Milestone, "targetDate") => Scalar(d(row, "target_date")),
        (Kind::Milestone, "project") => rel(Kind::Project, "project_id")?,
        (Kind::View, "name") => Scalar(s(row, "name")),
        (Kind::View, "modelName") => Scalar(Val::Str(Some("Issue".into()))),
        (Kind::View, "shared") => b(row["shared"].as_bool().unwrap_or(false)),
        (Kind::View, "team") => rel(Kind::Team, "team_id")?,
        (Kind::View, "creator") => rel(Kind::User, "owner_id")?,
        (Kind::Notification, "type") => Scalar(Val::Str(Some(notification_type(str_of(row, "kind").unwrap_or_default()).0.to_string()))),
        (Kind::Notification, "archivedAt") => Scalar(d(row, "deleted_at")),
        (Kind::Attachment, "title") => Scalar(s(row, "title")),
        (Kind::Attachment, "subtitle") => Scalar(s(row, "subtitle")),
        (Kind::Attachment, "url") => Scalar(s(row, "url")),
        (Kind::Attachment, "creator") => rel(Kind::User, "creator_id")?,
        (Kind::ProjectLabel, "name") => Scalar(s(row, "name")),
        (Kind::ProjectLabel, "isGroup") => b(false),
        // Pages and initiatives, for crawlers and knowledge tools (DIR-220, DIR-237).
        (Kind::Document, "title") => Scalar(s(row, "title")),
        (Kind::Document, "content" | "searchableContent") => {
            Scalar(Val::Str(Some(format!("{} {}", str_of(row, "title").unwrap_or(""), str_of(row, "body").unwrap_or("")))))
        }
        (Kind::Document, "creator") => rel(Kind::User, "creator_id")?,
        (Kind::Document, "project") => rel(Kind::Project, "project_id")?,
        (Kind::Document, "initiative") => rel(Kind::Initiative, "initiative_id")?,
        (Kind::Document, "issue") => rel(Kind::Issue, "issue_id")?,
        (Kind::Initiative, "name") => Scalar(s(row, "name")),
        (Kind::Initiative, "slugId") => Scalar(s(row, "identifier")),
        (Kind::Initiative, "targetDate") => Scalar(d(row, "target_date")),
        (Kind::Initiative, "owner") => rel(Kind::User, "owner_id")?,
        (_, "createdAt") if row.get("created_at").is_some() => Scalar(d(row, "created_at")),
        (_, "updatedAt") => {
            let at = updated(env, kind, row)?;
            Scalar(Val::Date(at.as_str().and_then(parse_ts)))
        }
        _ => return super::customers::filter_field(cx, kind, row, key),
    }))
}

// ---- mutations --------------------------------------------------------------------------

fn new_id(data: &mut Map<String, Json>) -> String {
    data.remove("id").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
}

fn create(env: &Env, kind: Kind, id: &str, data: Map<String, Json>) -> Result<Out> {
    let entity = kind.entity().ok_or_else(|| invalid("not writable"))?;
    let seq = apply(env, &[op(entity.name, id, "create", data)])?;
    payload(env, seq, kind, id)
}

fn update(env: &Env, kind: Kind, id: &str, data: Map<String, Json>) -> Result<Out> {
    let entity = kind.entity().ok_or_else(|| invalid("not writable"))?;
    let seq = apply(env, &[op(entity.name, id, "update", data)])?;
    payload(env, seq, kind, id)
}

/// Delete a row the caller can see; rows they cannot see do not exist for them.
fn remove(env: &Env, kind: Kind, id: &str) -> Result<Out> {
    need_write(env, None)?;
    let entity = kind.entity().ok_or_else(|| invalid("not writable"))?;
    env.row(kind, id)?.ok_or_else(|| not_found(kind.linear_name()))?;
    let seq = apply(env, &[op(entity.name, id, "delete", Map::new())])?;
    Ok(deleted(seq, id))
}

/// The id of a row the caller can see, for updates.
fn existing(env: &Env, kind: Kind, args: &Map<String, Json>) -> Result<String> {
    let id = id_arg(args)?;
    let row = match kind {
        Kind::Project => project_ref(env, id)?,
        _ => env.row(kind, id)?,
    };
    row.and_then(|r| str_of(&r, "id").map(str::to_string)).ok_or_else(|| not_found(kind.linear_name()))
}

fn team_ids(env: &Env, data: &mut Map<String, Json>) -> Result<()> {
    if let Some(list) = data.get("team_ids").and_then(Json::as_array).cloned() {
        let resolved = list.iter().map(|t| team_id(env, t.as_str().unwrap_or_default()).map(Json::from)).collect::<Result<Vec<_>>>()?;
        data.insert("team_ids".into(), Json::Array(resolved));
    }
    Ok(())
}

fn issue_id(env: &Env, data: &mut Map<String, Json>, col: &str) -> Result<()> {
    if let Some(r) = data.get(col).and_then(Json::as_str).map(str::to_string) {
        let issue = env.issue_ref(&r)?.ok_or_else(|| not_found("Issue"))?;
        data.insert(col.into(), issue["id"].clone());
    }
    Ok(())
}

const PROJECT_FIELDS: &[(&str, &str)] = &[
    ("name", "name"),
    ("description", "description"),
    ("icon", "icon"),
    ("color", "color"),
    ("leadId", "lead_id"),
    ("teamIds", "team_ids"),
    ("memberIds", "member_ids"),
    ("labelIds", "label_ids"),
    ("priority", "priority"),
    ("sortOrder", "sort_order"),
    ("startDate", "start_date"),
    ("targetDate", "target_date"),
    ("startDateResolution", "start_date_resolution"),
    ("targetDateResolution", "target_date_resolution"),
    ("statusId", "status"),
];

fn project_input(env: &Env, op: &str, args: &Map<String, Json>, extra: &[(&str, &str)]) -> Result<Map<String, Json>> {
    let mut fields = PROJECT_FIELDS.to_vec();
    fields.extend_from_slice(extra);
    let mut data = translate(op, input(args)?, &fields, &["useDefaultTemplate"])?;
    team_ids(env, &mut data)?;
    for col in ["start_date_resolution", "target_date_resolution"] {
        if let Some(v) = data.get(col).cloned() {
            data.insert(col.into(), resolution_in(&v));
        }
    }
    if let Some(st) = data.get("status").and_then(Json::as_str) {
        let st = st.to_ascii_lowercase();
        if status_row(&st).is_none() {
            return Err(invalid(format!("unknown project status `{st}`; use one of the ids from `projectStatuses`")));
        }
        data.insert("status".into(), json!(st));
    }
    Ok(data)
}

fn project_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let mut data = project_input(env, "projectCreate", args, &[("id", "id")])?;
    let id = new_id(&mut data);
    data.retain(|_, v| !v.is_null());
    let later = super::uploads::rehost_markdown(env, &mut data, "description")?;
    let out = create(env, Kind::Project, &id, data)?;
    super::uploads::rehost_external_later(env, "projects", "description", &id, &later);
    Ok(out)
}

fn project_update(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let id = existing(env, Kind::Project, args)?;
    let mut data = project_input(env, "projectUpdate", args, &[("trashed", "+trashed")])?;
    if let Some(t) = data.remove("+trashed") {
        data.insert("deleted_at".into(), if t.as_bool() == Some(true) { json!(crate::store::now()) } else { Json::Null });
    }
    let later = super::uploads::rehost_markdown(env, &mut data, "description")?;
    let out = update(env, Kind::Project, &id, data)?;
    super::uploads::rehost_external_later(env, "projects", "description", &id, &later);
    Ok(out)
}

/// `projectDelete` (and the deprecated `projectArchive`) move a project to Recently deleted
/// (Tangent's soft delete, Linear's trash); `projectUnarchive` brings it back from there and
/// from the archive. Only the server archives projects (`projects::auto_archive`).
fn project_trash(env: &Env, args: &Map<String, Json>, trash: bool) -> Result<Out> {
    need_write(env, None)?;
    let id = id_arg(args)?;
    let found = env.row(Kind::Project, id)?.or(project_ref(env, id)?).ok_or_else(|| not_found("Project"))?;
    let id = str_of(&found, "id").unwrap_or_default().to_string();
    let mut data = Map::new();
    data.insert("deleted_at".into(), if trash { json!(crate::store::now()) } else { Json::Null });
    if !trash && found["archived_at"].is_string() {
        data.insert("archived_at".into(), Json::Null);
    }
    update(env, Kind::Project, &id, data)
}

fn project_label_toggle(env: &Env, args: &Map<String, Json>, add: bool) -> Result<Out> {
    need_write(env, None)?;
    let id = existing(env, Kind::Project, args)?;
    let label = args.get("labelId").and_then(Json::as_str).ok_or_else(|| invalid("`labelId` is required"))?;
    let row = env.row(Kind::Project, &id)?.ok_or_else(|| not_found("Project"))?;
    let mut labels = ids(&row, "label_ids");
    labels.retain(|l| l != label);
    if add {
        labels.push(label.to_string());
    }
    let mut data = Map::new();
    data.insert("label_ids".into(), json!(labels));
    update(env, Kind::Project, &id, data)
}

fn cycle_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let fields = [("id", "id"), ("teamId", "team_id"), ("startsAt", "starts_at"), ("endsAt", "ends_at"), ("name", "name")];
    let mut data = translate("cycleCreate", input(args)?, &fields, &[])?;
    let id = new_id(&mut data);
    let team = team_id(env, data.get("team_id").and_then(Json::as_str).ok_or_else(|| invalid("`teamId` is required"))?)?;
    data.insert("team_id".into(), json!(team));
    data.retain(|_, v| !v.is_null());
    create(env, Kind::Cycle, &id, data)
}

/// `projectUpdateCreate`: a status update on a project (its body and health), written as the
/// caller, as reporting apps post them (`project_updates.rs` keeps the snapshot and diff).
fn project_update_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let mut data = translate("projectUpdateCreate", input(args)?, &[("id", "id"), ("projectId", "project_id"), ("body", "body"), ("health", "health")], &["isDiffHidden"])?;
    let id = new_id(&mut data);
    let p = data.get("project_id").and_then(Json::as_str).ok_or_else(|| invalid("`projectId` is required"))?.to_string();
    let project = project_ref(env, &p)?.ok_or_else(|| not_found("Project"))?;
    data.insert("project_id".into(), project["id"].clone());
    let health = match data.get("health").and_then(Json::as_str) {
        None | Some("onTrack") => "on_track",
        Some("atRisk") => "at_risk",
        Some("offTrack") => "off_track",
        Some(other) => return Err(invalid(format!("unknown health `{other}`"))),
    };
    data.insert("health".into(), json!(health));
    data.retain(|_, v| !v.is_null());
    create(env, Kind::ProjectUpdate, &id, data)
}

/// `documentCreate`: a page in one container (a team, project or issue), under a parent page,
/// or, with no container, private to its creator, as Linear's `DocumentCreateInput` has it.
/// Apps and agents write their reports and change records this way.
fn document_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let i = input(args)?;
    let fields = [
        ("id", "id"),
        ("title", "title"),
        ("content", "body"),
        ("icon", "icon"),
        ("color", "color"),
        ("teamId", "team_id"),
        ("projectId", "project_id"),
        ("issueId", "issue_id"),
        ("parentDocumentId", "parent_id"),
        ("sortOrder", "sort_order"),
        ("personalUserId", "+personal"),
    ];
    let mut data = translate("documentCreate", i, &fields, &[])?;
    let id = new_id(&mut data);
    if data.get("title").and_then(Json::as_str).is_none_or(|t| t.trim().is_empty()) {
        return Err(invalid("`title` is required"));
    }
    if let Some(p) = data.remove("+personal").filter(|v| !v.is_null())
        && p.as_str() != Some(env.caller.user_id.as_str())
    {
        return Err(invalid("`personalUserId` must be the acting user"));
    }
    let containers = ["team_id", "project_id", "issue_id"].iter().filter(|k| data.get(**k).is_some_and(|v| !v.is_null())).count();
    if containers > 1 {
        return Err(invalid("a document lives in one place: pass only one of `teamId`, `projectId` or `issueId`"));
    }
    if let Some(p) = data.get("project_id").and_then(Json::as_str).map(str::to_string) {
        let project = project_ref(env, &p)?.ok_or_else(|| not_found("Project"))?;
        data.insert("project_id".into(), project["id"].clone());
    }
    if let Some(t) = data.get("team_id").and_then(Json::as_str).map(str::to_string) {
        env.row(Kind::Team, &t)?.ok_or_else(|| not_found("Team"))?;
    }
    issue_id(env, &mut data, "issue_id")?;
    if let Some(parent) = data.get("parent_id").and_then(Json::as_str).map(str::to_string) {
        env.row(Kind::Document, &parent)?.ok_or_else(|| not_found("Document (parentDocumentId)"))?;
        // A page is always in its parent's container.
        for k in ["team_id", "project_id", "issue_id"] {
            data.remove(k);
        }
    }
    data.retain(|_, v| !v.is_null());
    create(env, Kind::Document, &id, data)
}

fn cycle_update(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let id = existing(env, Kind::Cycle, args)?;
    let data = translate("cycleUpdate", input(args)?, &[("startsAt", "starts_at"), ("endsAt", "ends_at"), ("name", "name")], &[])?;
    update(env, Kind::Cycle, &id, data)
}

fn milestone_write(env: &Env, args: &Map<String, Json>, create_it: bool) -> Result<Out> {
    need_write(env, None)?;
    let mut fields = vec![("name", "name"), ("description", "description"), ("targetDate", "target_date"), ("sortOrder", "sort_order"), ("projectId", "project_id")];
    if create_it {
        fields.push(("id", "id"));
        let mut data = translate("projectMilestoneCreate", input(args)?, &fields, &[])?;
        let id = new_id(&mut data);
        if let Some(p) = data.get("project_id").and_then(Json::as_str) {
            let project = project_ref(env, p)?.ok_or_else(|| not_found("Project"))?;
            data.insert("project_id".into(), project["id"].clone());
        }
        data.retain(|_, v| !v.is_null());
        let later = super::uploads::rehost_markdown(env, &mut data, "description")?;
        let out = create(env, Kind::Milestone, &id, data)?;
        super::uploads::rehost_external_later(env, "milestones", "description", &id, &later);
        Ok(out)
    } else {
        let id = existing(env, Kind::Milestone, args)?;
        let mut data = translate("projectMilestoneUpdate", input(args)?, &fields, &[])?;
        let later = super::uploads::rehost_markdown(env, &mut data, "description")?;
        let out = update(env, Kind::Milestone, &id, data)?;
        super::uploads::rehost_external_later(env, "milestones", "description", &id, &later);
        Ok(out)
    }
}

fn relation_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let fields = [("id", "id"), ("issueId", "issue_id"), ("relatedIssueId", "related_issue_id"), ("type", "type")];
    let mut data = translate("issueRelationCreate", input(args)?, &fields, &[])?;
    if data.get("type").and_then(Json::as_str) == Some("similar") {
        return Err(unsupported("Tangent has no `similar` relations; use `related`"));
    }
    let id = new_id(&mut data);
    issue_id(env, &mut data, "issue_id")?;
    issue_id(env, &mut data, "related_issue_id")?;
    create(env, Kind::Relation, &id, data)
}

const VIEW_FIELDS: &[(&str, &str)] = &[("name", "name"), ("description", "description"), ("icon", "icon"), ("color", "color"), ("teamId", "team_id"), ("shared", "shared")];

fn view_write(env: &Env, args: &Map<String, Json>, create_it: bool) -> Result<Out> {
    need_write(env, None)?;
    let i = input(args)?;
    if i.get("filterData").is_some_and(|v| !v.is_null()) {
        return Err(unsupported(
            "Tangent views keep their own filter format (see `CustomView.filterData`); set a view's filter in the app or through /api/mutate",
        ));
    }
    if let Some(owner) = i.get("ownerId").and_then(Json::as_str)
        && owner != env.caller.user_id
    {
        return Err(unsupported("a view belongs to whoever creates it"));
    }
    let mut fields = VIEW_FIELDS.to_vec();
    fields.push(("ownerId", "+owner"));
    if create_it {
        fields.push(("id", "id"));
    }
    let mut data = translate(if create_it { "customViewCreate" } else { "customViewUpdate" }, i, &fields, &[])?;
    data.remove("+owner");
    if let Some(t) = data.get("team_id").and_then(Json::as_str).map(str::to_string) {
        data.insert("team_id".into(), json!(team_id(env, &t)?));
    }
    if create_it {
        let id = new_id(&mut data);
        data.retain(|_, v| !v.is_null());
        create(env, Kind::View, &id, data)
    } else {
        let id = existing(env, Kind::View, args)?;
        update(env, Kind::View, &id, data)
    }
}

fn notification_update(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let id = existing(env, Kind::Notification, args)?;
    let data = translate("notificationUpdate", input(args)?, &[("readAt", "read_at"), ("snoozedUntilAt", "snoozed_until")], &[])?;
    update(env, Kind::Notification, &id, data)
}

fn notification_archive(env: &Env, args: &Map<String, Json>, archive: bool) -> Result<Out> {
    need_write(env, None)?;
    let id = existing(env, Kind::Notification, args)?;
    let mut data = Map::new();
    data.insert("deleted_at".into(), if archive { json!(crate::store::now()) } else { Json::Null });
    update(env, Kind::Notification, &id, data)
}

/// `notificationMarkReadAll` / `notificationMarkUnreadAll` / `notificationArchiveAll` over the
/// caller's notifications for one issue (or one notification).
fn notification_batch(env: &Env, args: &Map<String, Json>, column: &str, value: Json) -> Result<Out> {
    need_write(env, None)?;
    let i = input(args)?;
    let target: Box<dyn Fn(&Json) -> bool> = if let Some(id) = i.get("id").and_then(Json::as_str) {
        let id = id.to_string();
        Box::new(move |n| str_of(n, "id") == Some(id.as_str()))
    } else if let Some(issue) = i.get("issueId").and_then(Json::as_str) {
        let issue = env.issue_ref(issue)?.ok_or_else(|| not_found("Issue"))?;
        let issue = str_of(&issue, "id").unwrap_or_default().to_string();
        Box::new(move |n| str_of(n, "issue_id") == Some(issue.as_str()))
    } else {
        return Err(unsupported("Tangent notifications belong to issues: pass `id` or `issueId`"));
    };
    let mine = env.all(Kind::Notification)?;
    let chosen: Vec<Json> = mine.into_iter().filter(|n| target(n)).collect();
    let muts: Vec<_> = chosen
        .iter()
        .map(|n| {
            let mut data = Map::new();
            data.insert(column.into(), value.clone());
            op("notifications", str_of(n, "id").unwrap_or_default(), "update", data)
        })
        .collect();
    let seq = if muts.is_empty() { current_seq(env)? } else { apply(env, &muts)? };
    let mut nodes = vec![];
    for n in chosen {
        if let Some(r) = env.row(Kind::Notification, str_of(&n, "id").unwrap_or_default())? {
            nodes.push(Kind::Notification.wrap(r));
        }
    }
    Ok(Out::One(Obj::Batch { sync_id: seq, nodes }))
}

fn favorite_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let i = input(args)?;
    let targets = [
        ("issueId", "issue"),
        ("projectId", "project"),
        ("cycleId", "cycle"),
        ("customViewId", "view"),
        ("teamId", "team"),
        ("labelId", "label"),
        ("projectLabelId", "label"),
        ("predefinedViewType", "page"),
    ];
    let mut fields: Vec<(&str, &str)> = targets.iter().map(|(k, _)| (*k, *k)).collect();
    fields.extend([("id", "id"), ("sortOrder", "sort_order")]);
    let mut data = translate("favoriteCreate", i, &fields, &[])?;
    let id = new_id(&mut data);
    let mut chosen = None;
    for (k, kind) in targets {
        if let Some(v) = data.remove(k).filter(|v| !v.is_null()) {
            if chosen.is_some() {
                return Err(invalid("a favorite points at one thing"));
            }
            let mut target = v.as_str().unwrap_or_default().to_string();
            if kind == "issue" {
                target = env.issue_ref(&target)?.and_then(|r| str_of(&r, "id").map(str::to_string)).ok_or_else(|| not_found("Issue"))?;
            } else if kind == "project" {
                target = project_ref(env, &target)?.and_then(|r| str_of(&r, "id").map(str::to_string)).ok_or_else(|| not_found("Project"))?;
            }
            chosen = Some((kind, target));
        }
    }
    let Some((kind, target)) = chosen else { return Err(unsupported("Tangent favorites point at an issue, project, cycle, view, team or label")) };
    data.insert("kind".into(), json!(kind));
    data.insert("target_id".into(), json!(target));
    data.retain(|_, v| !v.is_null());
    create(env, Kind::Favorite, &id, data)
}

fn attachment_fields(env: &Env, i: &Map<String, Json>, op: &str) -> Result<Map<String, Json>> {
    for k in ["createAsUser", "displayIconUrl"] {
        if i.get(k).is_some_and(|v| !v.is_null()) {
            return Err(unsupported(format!("`{op}`: Tangent shows attachments as created by the caller; `{k}` is not supported")));
        }
    }
    let fields = [
        ("id", "id"),
        ("issueId", "issue_id"),
        ("title", "title"),
        ("subtitle", "subtitle"),
        ("url", "url"),
        ("iconUrl", "icon_url"),
        ("metadata", "metadata"),
        ("commentBody", "+comment"),
    ];
    let mut data = translate(op, i, &fields, &["groupBySource", "createAsUser", "displayIconUrl"])?;
    issue_id(env, &mut data, "issue_id")?;
    if let Some(m) = data.get("metadata")
        && !m.is_null()
        && !m.is_object()
    {
        return Err(invalid("`metadata` must be an object"));
    }
    if let Some(icon) = data.get("icon_url").and_then(Json::as_str)
        && !(icon.starts_with("https://") || icon.starts_with("http://"))
    {
        return Err(invalid("`iconUrl` must be an http(s) URL"));
    }
    Ok(data)
}

/// `attachmentCreate` and `attachmentLinkURL`: one attachment per issue and URL. Creating one
/// for a URL the issue already links updates that attachment instead of adding a second.
///
/// The lookup and the write are two steps: two callers racing on the same new URL can both
/// create. The apps never do that; integrations retrying a create after a timeout find the
/// first one.
pub(crate) fn attachment_upsert(env: &Env, mut data: Map<String, Json>) -> Result<Out> {
    // Linear documents `issues:create` as "create new issues and their attachments": a narrow
    // grant adds attachments only to issues its person created, and never edits an existing
    // attachment (the same-URL upsert below); repeating the same attachment unchanged is a
    // retry and answers with it, writing nothing. Everything else needs full `write`. A comment
    // posted with the attachment still needs `comments:create`, checked below.
    need_write(env, Some("issues:create"))?;
    let narrow = !env.caller.can_write(None);
    let issue = data.get("issue_id").and_then(Json::as_str).ok_or_else(|| invalid("`issueId` is required"))?.to_string();
    let url = data.get("url").and_then(Json::as_str).filter(|u| !u.is_empty()).ok_or_else(|| invalid("`url` is required"))?.to_string();
    let comment = data.remove("+comment").filter(|c| c.as_str().is_some_and(|c| !c.trim().is_empty()));
    if narrow {
        let row = env.row(Kind::Issue, &issue)?.ok_or_else(|| not_found("Issue"))?;
        if row["creator_id"].as_str() != Some(env.caller.user_id.as_str()) {
            return Err(forbidden("this token lacks the `write` scope: `issues:create` attaches only to issues it created"));
        }
    }
    // A support link (`attachmentLinkZendesk` and friends) is one per ticket on an issue, as the
    // native connectors keep it (`external_links.rs`): the same ticket under a new URL updates it.
    let ext = match (data.get("source").and_then(Json::as_str), data.get("external_id").and_then(Json::as_str)) {
        (Some(s), Some(e)) => Some((s.to_string(), e.to_string())),
        _ => None,
    };
    // By ticket first. The URL is a fallback only for a link that has no ticket id yet: a row
    // that already belongs to another ticket is never taken over because its URL matches.
    let found = match &ext {
        Some((source, id)) => {
            let by_ticket = env.db(|c| rows(c, &ts::ATTACHMENTS, "WHERE issue_id = ?1 AND source = ?2 AND external_id = ?3", [&issue, source, id]))?;
            if by_ticket.is_empty() { env.db(|c| rows(c, &ts::ATTACHMENTS, "WHERE issue_id = ?1 AND url = ?2 AND (external_id IS NULL OR external_id = '')", [&issue, &url]))? } else { by_ticket }
        }
        None => env.db(|c| rows(c, &ts::ATTACHMENTS, "WHERE issue_id = ?1 AND url = ?2", [&issue, &url]))?,
    };
    let mut muts = vec![];
    let id = match found.first() {
        Some(existing) if narrow => {
            let unchanged = comment.is_none()
                && data.iter().filter(|(k, _)| !matches!(k.as_str(), "id" | "issue_id" | "url")).all(|(k, v)| existing.get(k).unwrap_or(&Json::Null) == v);
            if !unchanged {
                return Err(forbidden("this token lacks the `write` scope: `issues:create` cannot change an existing attachment"));
            }
            let id = str_of(existing, "id").unwrap_or_default().to_string();
            return payload(env, current_seq(env)?, Kind::Attachment, &id);
        }
        Some(existing) => {
            let id = str_of(existing, "id").unwrap_or_default().to_string();
            data.remove("id");
            data.remove("issue_id");
            if ext.is_none() || existing.get("url").and_then(Json::as_str) == Some(url.as_str()) {
                data.remove("url");
            }
            muts.push(op("attachments", &id, "update", data));
            id
        }
        None => {
            let id = new_id(&mut data);
            data.insert("kind".into(), json!("link"));
            data.retain(|_, v| !v.is_null());
            muts.push(op("attachments", &id, "create", data));
            id
        }
    };
    if let Some(body) = comment {
        need_write(env, Some("comments:create"))?;
        let mut c = Map::new();
        c.insert("issue_id".into(), json!(issue));
        c.insert("body".into(), body);
        muts.push(op("comments", &uuid::Uuid::new_v4().to_string(), "create", c));
    }
    let seq = apply(env, &muts)?;
    payload(env, seq, Kind::Attachment, &id)
}

fn attachment_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    let data = attachment_fields(env, input(args)?, "attachmentCreate")?;
    attachment_upsert(env, data)
}

fn attachment_link_url(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    let mut i = args.clone();
    if i.get("title").is_none_or(Json::is_null) {
        let url = i.get("url").cloned().unwrap_or(Json::Null);
        i.insert("title".into(), url);
    }
    let data = attachment_fields(env, &i, "attachmentLinkURL")?;
    attachment_upsert(env, data)
}

/// Linear's support-ticket links (`attachmentLinkZendesk`, `…Intercom`, `…Front`, `…Slack`): an
/// attachment that is also an external link (`source` + `external_id`, `external_links.rs`), so a
/// help desk calling the API makes the same kind of link the native connectors make, one per
/// ticket on an issue, and the issue may hold many tickets.
fn attachment_link_ticket(env: &Env, args: &Map<String, Json>, op_name: &str) -> Result<Out> {
    let arg = |k: &str| args.get(k).and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    // The default title says what the record is; the apps add the product and its number on
    // the second line ("Zendesk #4512"), from `source` and `external_id`.
    let (source, external_id, url, title, thread) = match op_name {
        "attachmentLinkZendesk" => {
            let ticket = arg("ticketId").ok_or_else(|| invalid("`ticketId` is required"))?;
            let url = arg("url").ok_or_else(|| invalid("`url` is required: Tangent does not know which Zendesk account the ticket is in"))?;
            ("zendesk", ticket, url, "Zendesk ticket".to_string(), None)
        }
        "attachmentLinkIntercom" => {
            let conv = arg("conversationId").ok_or_else(|| invalid("`conversationId` is required"))?;
            let mut url = format!("https://app.intercom.com/a/inbox/_/inbox/conversation/{}", urlencoding(&conv));
            let mut ext = conv.clone();
            if let Some(part) = arg("partId") {
                url.push_str(&format!("#part_id={}", urlencoding(&part)));
                ext = format!("{conv}#{part}");
            }
            ("intercom", ext, url, "Intercom conversation".to_string(), None)
        }
        "attachmentLinkFront" => {
            let conv = arg("conversationId").ok_or_else(|| invalid("`conversationId` is required"))?;
            ("front", conv.clone(), format!("https://app.frontapp.com/open/{}", urlencoding(&conv)), "Front conversation".to_string(), None)
        }
        _ => {
            let url = arg("url").ok_or_else(|| invalid("`url` is required"))?;
            let (channel, ts, thread_ts) = slack_permalink(&url).ok_or_else(|| invalid("`url` must be a Slack message link (https://<workspace>.slack.com/archives/<channel>/p<timestamp>)"))?;
            ("slack", format!("{channel}/{ts}"), url, "Slack message".to_string(), Some((channel, thread_ts)))
        }
    };
    let mut i = Map::new();
    for k in ["id", "issueId", "createAsUser", "displayIconUrl"] {
        if let Some(v) = args.get(k) {
            i.insert(k.into(), v.clone());
        }
    }
    i.insert("url".into(), json!(url));
    i.insert("title".into(), json!(arg("title").unwrap_or(title)));
    let mut data = attachment_fields(env, &i, op_name)?;
    data.insert("source".into(), json!(source));
    data.insert("external_id".into(), json!(external_id.chars().take(crate::store::external_links::EXTERNAL_ID_MAX).collect::<String>()));
    // `syncToCommentThread`: the thread becomes a synced thread of the Slack connector, so its
    // replies become comments and the issue's comments and closing reach the thread.
    let sync = thread.filter(|_| args.get("syncToCommentThread").and_then(Json::as_bool) == Some(true));
    let workspace = match &sync {
        // A synced thread posts the issue's comments to Slack: full `write`, not `issues:create`.
        Some(_) => {
            need_write(env, None)?;
            Some(slack_workspace(env, &sync.as_ref().map(|(c, _)| c.clone()).unwrap_or_default())?)
        }
        None => None,
    };
    let issue = data.get("issue_id").and_then(Json::as_str).map(str::to_string).ok_or_else(|| not_found("Issue"))?;
    // Only a thread in a channel connected to the issue's team becomes synced: otherwise anyone
    // who may edit an issue could make it post its comments into any channel. Elsewhere the
    // link is kept unsynced, as linking a message from Slack does.
    let sync = match sync {
        Some((channel, thread_ts)) if env.db(|c| channel_serves_issue_team(c, &channel, &issue))? => Some((channel, thread_ts)),
        _ => None,
    };
    // A synced thread reads as one on the issue, as threads synced from Slack do.
    if sync.is_some() && workspace.is_some() {
        data.insert("subtitle".into(), json!("Synced thread"));
    }
    let out = attachment_upsert(env, data)?;
    if let (Some((channel, thread_ts)), Some(workspace)) = (sync, workspace) {
        let now = crate::time::format_ts(env.store.now_ms());
        env.db(|c| {
            let state: Option<String> = c.query_row("SELECT state_id FROM issues WHERE id = ?1", [&issue], |r| r.get(0))?;
            c.execute(
                "INSERT INTO chat_threads (id, provider, workspace_id, issue_id, channel, thread_ts, synced, permalink, last_state, created_at) VALUES (?1, 'slack', ?2, ?3, ?4, ?5, 1, ?6, ?7, ?8) \
                 ON CONFLICT(provider, channel, thread_ts, issue_id) DO UPDATE SET synced = 1",
                rusqlite::params![uuid::Uuid::new_v4().to_string(), workspace, issue, channel, thread_ts, url, state, now],
            )
        })?;
    }
    Ok(out)
}

/// Whether Slack channel `channel` is connected to the team of `issue`: it posts that team's
/// updates (a subscription), files its Asks (the Slack Asks channel or an Asks configuration of
/// that channel that includes the team).
fn channel_serves_issue_team(c: &rusqlite::Connection, channel: &str, issue: &str) -> rusqlite::Result<bool> {
    use rusqlite::OptionalExtension;
    let Some(team) = c.query_row("SELECT team_id FROM issues WHERE id = ?1", [issue], |r| r.get::<_, String>(0)).optional()? else { return Ok(false) };
    let subscribed: bool = c.query_row(
        "SELECT COUNT(*) > 0 FROM chat_subscriptions WHERE provider = 'slack' AND target_kind = 'team' AND target_id = ?1 AND channel_id = ?2",
        [&team, channel],
        |r| r.get(0),
    )?;
    let asks: bool = c.query_row("SELECT COUNT(*) > 0 FROM chat_asks WHERE provider = 'slack' AND channel_id = ?1 AND team_id = ?2", [channel, &team], |r| r.get(0))?;
    let intake: bool = c.query_row(
        "SELECT COUNT(*) > 0 FROM intake_channels ic, json_each(ic.teams) t WHERE ic.kind = 'slack' AND ic.external_ref = ?1 AND json_extract(t.value, '$.team_id') = ?2",
        [channel, &team],
        |r| r.get(0),
    )?;
    Ok(subscribed || asks || intake)
}

/// The Slack workspace a synced thread belongs to: the one Slack install, or with several
/// (INT-02) the one whose channel this is (a route, an Asks channel or a known name there).
fn slack_workspace(env: &Env, channel: &str) -> Result<String> {
    let found: Vec<String> = env.db(|c| {
        let mut st = c.prepare("SELECT workspace_id FROM chat_installs WHERE provider = 'slack' ORDER BY created_at")?;
        let v = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>();
        v
    })?;
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(invalid("`syncToCommentThread` needs the Slack integration: connect Slack in Settings › Integrations first")),
        many => {
            let known: Option<String> = env.db(|c| {
                use rusqlite::OptionalExtension;
                c.query_row(
                    "SELECT workspace_id FROM chat_subscriptions WHERE provider = 'slack' AND channel_id = ?1
                     UNION ALL SELECT workspace_id FROM chat_asks WHERE provider = 'slack' AND channel_id = ?1
                     UNION ALL SELECT workspace_id FROM chat_channels WHERE provider = 'slack' AND channel_id = ?1 LIMIT 1",
                    [channel],
                    |r| r.get(0),
                )
                .optional()
            })?;
            known.filter(|w| many.contains(w)).ok_or_else(|| invalid("`syncToCommentThread`: several Slack workspaces are connected and this channel isn't known in any of them"))
        }
    }
}

/// `(channel, message ts, thread ts)` of a Slack message link:
/// `https://acme.slack.com/archives/C024BE91L/p1700000000123456?thread_ts=1699999999.000100`.
pub(crate) fn slack_permalink(url: &str) -> Option<(String, String, String)> {
    let host = crate::store::external_links::host_of(url)?;
    if !(host == "slack.com" || host.ends_with(".slack.com")) {
        return None;
    }
    let path = url.split("://").nth(1)?.split_once('/')?.1;
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let mut parts = path.split('/');
    if parts.next()? != "archives" {
        return None;
    }
    let channel = parts.next().filter(|c| !c.is_empty() && c.chars().all(|ch| ch.is_ascii_alphanumeric()))?;
    let p = parts.next()?.strip_prefix('p').filter(|d| d.len() > 6 && d.chars().all(|ch| ch.is_ascii_digit()))?;
    let ts = format!("{}.{}", &p[..p.len() - 6], &p[p.len() - 6..]);
    let thread = query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == "thread_ts")
        .map(|(_, v)| v.to_string())
        .filter(|v| v.chars().all(|ch| ch.is_ascii_digit() || ch == '.'))
        .unwrap_or_else(|| ts.clone());
    Some((channel.to_string(), ts, thread))
}

/// Percent-encode `s` for a URL path segment: unreserved ASCII stays, every other byte of its
/// UTF-8 is `%XX`.
fn urlencoding(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn attachment_update(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let id = existing(env, Kind::Attachment, args)?;
    let mut data = attachment_fields(env, input(args)?, "attachmentUpdate")?;
    for k in ["id", "issue_id", "url", "+comment"] {
        if data.remove(k).is_some_and(|v| !v.is_null()) {
            return Err(invalid(format!("`attachmentUpdate` cannot change `{k}`")));
        }
    }
    update(env, Kind::Attachment, &id, data)
}

fn project_label_write(env: &Env, args: &Map<String, Json>, create_it: bool) -> Result<Out> {
    need_write(env, None)?;
    if args.get("replaceTeamLabels").and_then(Json::as_bool) == Some(true) {
        return Err(unsupported("`replaceTeamLabels` is not supported by Tangent"));
    }
    let mut fields = vec![("name", "name"), ("color", "color")];
    if create_it {
        fields.push(("id", "id"));
        let mut data = translate("projectLabelCreate", input(args)?, &fields, &[])?;
        let id = new_id(&mut data);
        data.retain(|_, v| !v.is_null());
        create(env, Kind::ProjectLabel, &id, data)
    } else {
        let id = existing(env, Kind::ProjectLabel, args)?;
        let data = translate("projectLabelUpdate", input(args)?, &fields, &[])?;
        update(env, Kind::ProjectLabel, &id, data)
    }
}

fn membership_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let mut data = translate("teamMembershipCreate", input(args)?, &[("id", "id"), ("teamId", "team_id"), ("userId", "user_id")], &["sortOrder"])?;
    let id = new_id(&mut data);
    let team = team_id(env, data.get("team_id").and_then(Json::as_str).unwrap_or_default())?;
    data.insert("team_id".into(), json!(team));
    create(env, Kind::Membership, &id, data)
}

fn link_write(env: &Env, args: &Map<String, Json>, create_it: bool) -> Result<Out> {
    need_write(env, None)?;
    let mut fields = vec![("label", "label"), ("url", "url"), ("sortOrder", "sort_order")];
    if create_it {
        fields.extend([("id", "id"), ("projectId", "project_id")]);
        let mut data = translate("entityExternalLinkCreate", input(args)?, &fields, &[])?;
        let id = new_id(&mut data);
        let p = data.get("project_id").and_then(Json::as_str).ok_or_else(|| unsupported("Tangent links belong to projects: `projectId` is required"))?;
        let project = project_ref(env, p)?.ok_or_else(|| not_found("Project"))?;
        data.insert("project_id".into(), project["id"].clone());
        data.retain(|_, v| !v.is_null());
        create(env, Kind::ProjectLink, &id, data)
    } else {
        let id = existing(env, Kind::ProjectLink, args)?;
        let data = translate("entityExternalLinkUpdate", input(args)?, &fields, &[])?;
        update(env, Kind::ProjectLink, &id, data)
    }
}

/// `issueSubscribe` / `issueUnsubscribe`: follow or unfollow an issue, for the caller or for
/// a person named by `userId` or `userEmail`. Repeating either is a no-op.
fn issue_subscribe(env: &Env, args: &Map<String, Json>, on: bool) -> Result<Out> {
    use rusqlite::OptionalExtension;
    need_write(env, None)?;
    let issue = env.issue_ref(id_arg(args)?)?.ok_or_else(|| not_found("Issue"))?;
    let issue_id = issue["id"].as_str().unwrap_or_default().to_string();
    let by_id = args.get("userId").and_then(Json::as_str);
    let by_email = args.get("userEmail").and_then(Json::as_str);
    let user_id = match (by_id, by_email) {
        (Some(_), Some(_)) => return Err(invalid("`userId` and `userEmail` cannot be combined")),
        (Some(id), None) => env.row(Kind::User, id)?.ok_or_else(|| not_found("User"))?["id"].as_str().unwrap_or_default().to_string(),
        (None, Some(email)) => {
            let id: Option<String> = env.db(|c| c.query_row("SELECT id FROM users WHERE lower(email) = lower(?1)", [email], |r| r.get(0)).optional())?;
            let id = id.ok_or_else(|| not_found("User"))?;
            env.row(Kind::User, &id)?.ok_or_else(|| not_found("User"))?;
            id
        }
        (None, None) => env.caller.user_id.clone(),
    };
    let current: Option<String> = env.db(|c| {
        c.query_row("SELECT id FROM issue_subscriptions WHERE issue_id = ?1 AND user_id = ?2", [&issue_id, &user_id], |r| r.get(0)).optional()
    })?;
    let seq = match (on, current) {
        (true, None) => {
            let mut data = Map::new();
            data.insert("issue_id".into(), json!(issue_id));
            data.insert("user_id".into(), json!(user_id));
            apply(env, &[op(ts::ISSUE_SUBSCRIPTIONS.name, &uuid::Uuid::new_v4().to_string(), "create", data)])?
        }
        (false, Some(id)) => apply(env, &[op(ts::ISSUE_SUBSCRIPTIONS.name, &id, "delete", Map::new())])?,
        _ => current_seq(env)?,
    };
    payload(env, seq, Kind::Issue, &issue_id)
}

fn delete_of(env: &Env, args: &Map<String, Json>, kind: Kind) -> Result<Out> {
    let id = id_arg(args)?.to_string();
    remove(env, kind, &id)
}

pub fn mutation(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    Ok(Some(match field {
        "fileUpload" => super::uploads::file_upload(env, args)?,
        "projectCreate" => project_create(env, args)?,
        "projectUpdate" => project_update(env, args)?,
        "projectDelete" | "projectArchive" => {
            if args.get("trash").and_then(Json::as_bool) == Some(false) {
                return Err(unsupported("Tangent has no project archive apart from Recently deleted"));
            }
            project_trash(env, args, true)?
        }
        "projectUnarchive" => project_trash(env, args, false)?,
        "projectAddLabel" => project_label_toggle(env, args, true)?,
        "projectRemoveLabel" => project_label_toggle(env, args, false)?,
        "projectUpdateCreate" => project_update_create(env, args)?,
        "cycleCreate" => cycle_create(env, args)?,
        "cycleUpdate" => cycle_update(env, args)?,
        // Keep the cycle and its snapshot. The store releases assignments atomically.
        "cycleArchive" => {
            let id = existing(env, Kind::Cycle, args)?;
            let mut data = Map::new();
            data.insert("archived_at".into(), json!(crate::time::format_ts(env.store.now_ms())));
            update(env, Kind::Cycle, &id, data)?
        }
        "projectMilestoneCreate" => milestone_write(env, args, true)?,
        "projectMilestoneUpdate" => milestone_write(env, args, false)?,
        "projectMilestoneDelete" => delete_of(env, args, Kind::Milestone)?,
        "issueRelationCreate" => relation_create(env, args)?,
        "issueRelationDelete" => delete_of(env, args, Kind::Relation)?,
        "issueRelationUpdate" => return Err(unsupported("relations cannot be changed; delete one and create another")),
        "customViewCreate" => view_write(env, args, true)?,
        "customViewUpdate" => view_write(env, args, false)?,
        "customViewDelete" => delete_of(env, args, Kind::View)?,
        "notificationUpdate" => notification_update(env, args)?,
        "notificationArchive" => notification_archive(env, args, true)?,
        "notificationUnarchive" => notification_archive(env, args, false)?,
        "notificationMarkReadAll" => {
            let at = args.get("readAt").cloned().unwrap_or_else(|| json!(crate::store::now()));
            notification_batch(env, args, "read_at", at)?
        }
        "notificationMarkUnreadAll" => notification_batch(env, args, "read_at", Json::Null)?,
        "notificationArchiveAll" => notification_batch(env, args, "deleted_at", json!(crate::store::now()))?,
        "favoriteCreate" => favorite_create(env, args)?,
        "favoriteUpdate" => {
            need_write(env, None)?;
            let id = existing(env, Kind::Favorite, args)?;
            let data = translate("favoriteUpdate", input(args)?, &[("sortOrder", "sort_order")], &[])?;
            update(env, Kind::Favorite, &id, data)?
        }
        "favoriteDelete" => delete_of(env, args, Kind::Favorite)?,
        "attachmentCreate" => attachment_create(env, args)?,
        "attachmentLinkURL" => attachment_link_url(env, args)?,
        "attachmentLinkZendesk" | "attachmentLinkIntercom" | "attachmentLinkFront" | "attachmentLinkSlack" => attachment_link_ticket(env, args, field)?,
        "attachmentUpdate" => attachment_update(env, args)?,
        "attachmentDelete" => delete_of(env, args, Kind::Attachment)?,
        "projectLabelCreate" => project_label_write(env, args, true)?,
        "projectLabelUpdate" => project_label_write(env, args, false)?,
        "projectLabelDelete" => delete_of(env, args, Kind::ProjectLabel)?,
        "teamMembershipCreate" => membership_create(env, args)?,
        "teamMembershipDelete" => delete_of(env, args, Kind::Membership)?,
        "issueSubscribe" => issue_subscribe(env, args, true)?,
        "issueUnsubscribe" => issue_subscribe(env, args, false)?,
        "entityExternalLinkCreate" => link_write(env, args, true)?,
        "entityExternalLinkUpdate" => link_write(env, args, false)?,
        "entityExternalLinkDelete" => delete_of(env, args, Kind::ProjectLink)?,
        "documentCreate" => document_create(env, args)?,
        // An app or agent edits a page: its revision records it as an agent (doc_collab.rs).
        "documentUpdate" => {
            need_write(env, None)?;
            let id = existing(env, Kind::Document, args)?;
            let mut data = translate("documentUpdate", input(args)?, &[("title", "title"), ("content", "body"), ("icon", "icon"), ("color", "color")], &[])?;
            // The API has no base revision: merge against the revision this caller last read,
            // so typing made since by someone else is kept (doc_collab.rs).
            if data.contains_key("body")
                && let Some(base) = env.db(|c| crate::doc_collab::api_base(c, &env.caller.user_id, &id))?
            {
                data.insert("base_revision".into(), json!(base));
            }
            update(env, Kind::Document, &id, data)?
        }
        _ => match super::triage_api::mutation_root(env, args, field)? {
            Some(out) => out,
            None => match super::customers::mutation_root(env, args, field)? {
                Some(out) => out,
                None => match super::app_scopes::mutation_root(env, args, field)? {
                    Some(out) => out,
                    None => return super::agent_api::mutation_root(env, args, field),
                },
            },
        },
    }))
}

/// An issue a listed row points at, trashed or not (the row itself is only listed with
/// `includeArchived: true` when its issue is trashed).
fn related_issue_with_trash(env: &Env, id: Option<&str>) -> Result<Out> {
    let Some(id) = id else { return Ok(Out::Null) };
    let row = env.db(|c| crate::store::read_row(c, &crate::schema::ISSUES, id))?;
    Ok(env.visible_in(Kind::Issue, row.into_iter().collect(), true)?.pop().map(|r| Out::One(Kind::Issue.wrap(r))).unwrap_or(Out::Null))
}
