//! Saved views beyond their filters: owners, team tabs, following a view and display defaults.
//!
//! - **Owner** (`views.owner_id`): the creator, set by the server. The owner (or a workspace
//!   admin) can hand a *shared* view to another active member; a personal view stays with the
//!   person it belongs to.
//! - **Scope**: a view lives at workspace level (`team_id` null), in one team (`team_id`), in
//!   one project (`project_id`, a project tab; project_page.rs) or on one initiative
//!   (`initiative_id`, VIEW-09: seen like the initiative, so never by guests; its issues are
//!   those of the initiative's projects and its sub-initiatives' projects). Moving a shared
//!   view to another scope first sends a delete to the old scope, so people who lose it drop it.
//! - **Team tabs**: a team's issue view with `pinned` shows next to the team's built-in issue
//!   tabs (All, Active, Backlog). Like every tab it is shared and ordered by `sort_order`
//!   (project_page.rs fills those in).
//! - **Following** (`view_subscriptions`, private to `user_id`): after every issue write the
//!   server evaluates each followed view on the issue before and after the change (the shared
//!   evaluator, viewfilter.rs) and notifies the follower when the issue entered the view
//!   (`view_entered`) or was closed while in it (`view_closed`). The person who made the change
//!   is never notified (inbox.rs), nor anyone who cannot see the view or the issue.
//! - **Display preferences** (`view_preferences`): one row per view key. With `user_id`, that
//!   person's own display options for the view, private to them. Without, the workspace default
//!   (a saved view's own `display` is its default). The clients read personal, then the
//!   workspace default, then their built-in default. A default for a team's page (`team/<id>`,
//!   `triage/<id>`) or a project's (`project/<id>…`) reaches only people who see that team or
//!   project, and only admins and people allowed to configure that team (owners, when the team
//!   has owner-only configuration) write it.

use crate::schema;
use crate::store::{Ctx, Mutation, MutationError, fail, read_row};
use crate::targets::Target;
use crate::viewfilter::{Snapshot, ViewFilter};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: e.to_string() }
}

fn role(tx: &Transaction<'_>, user: &str) -> rusqlite::Result<Option<String>> {
    Ok(tx.query_row("SELECT role FROM users WHERE id = ?1", [user], |r| r.get::<_, Option<String>>(0)).optional()?.flatten())
}

fn is_guest(tx: &Transaction<'_>, user: &str) -> rusqlite::Result<bool> {
    Ok(role(tx, user)?.as_deref().is_none_or(|r| r == "guest"))
}

/// Whether `user` can see the saved view `row` (a personal view only its owner).
pub(crate) fn sees_view(tx: &Transaction<'_>, user: &str, row: &Json) -> rusqlite::Result<bool> {
    let shared = row["shared"].as_bool().unwrap_or(false);
    if !shared {
        return Ok(row["owner_id"].as_str() == Some(user));
    }
    crate::access::Access::for_user(tx, user)?.sees_row(tx, "views", row)
}

// MARK: views

/// A view update: hand-over of the owner, and a move to another scope.
pub(crate) fn view_before_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if let Some(owner) = data.get("owner_id").cloned() {
        if owner.as_str() == before["owner_id"].as_str() {
            data.remove("owner_id");
        } else {
            let is_owner = before["owner_id"].as_str() == Some(ctx.actor_id);
            let admin = role(tx, ctx.actor_id).map_err(db(m))?.as_deref().is_some_and(crate::access::is_admin_role);
            if !is_owner && !admin {
                return fail(m, "only the owner or an admin can hand a view to someone else");
            }
            let shared = data.get("shared").and_then(Json::as_bool).unwrap_or_else(|| before["shared"].as_bool().unwrap_or(false));
            if !shared {
                return fail(m, "a personal view stays with its owner; share it first");
            }
            let Some(new) = owner.as_str() else { return fail(m, "a view always has an owner") };
            let ok: i64 = tx
                .query_row("SELECT COUNT(*) FROM users WHERE id = ?1 AND kind = 'person' AND active = 1 AND role IS NOT 'guest'", [new], |r| r.get(0))
                .map_err(db(m))?;
            if ok == 0 {
                return fail(m, "the new owner must be an active member of the workspace");
            }
            // The new owner must see where the view lives (its team or project, as it will be
            // after this write).
            let mut after = before.clone();
            for k in ["team_id", "project_id", "initiative_id", "shared"] {
                if let Some(v) = data.get(k) {
                    after[k] = v.clone();
                }
            }
            after["shared"] = json!(true);
            if !crate::access::Access::for_user(tx, new).map_err(db(m))?.sees_row(tx, "views", &after).map_err(db(m))? {
                return fail(m, "the new owner cannot see this view's team or project");
            }
        }
    }
    Ok(())
}

/// Before a shared view moves to another team or project: a delete in the old scope.
pub(crate) fn moves_scope(before: &Json, data: &Map<String, Json>) -> bool {
    let shared = before["shared"].as_bool().unwrap_or(false);
    let moved = |k: &str| data.get(k).is_some_and(|v| v.as_str() != before[k].as_str());
    shared && (moved("team_id") || moved("project_id") || moved("initiative_id"))
}

// MARK: view_subscriptions and view_preferences

/// What a display-preference key belongs to, when it is a team's or a project's page.
pub(crate) enum KeyTarget {
    Team(String),
    Project(String),
}

/// `team/<id>` and `triage/<id>` are a team's pages; `project/<id>` (and `project/<id>/view/…`)
/// a project's.
pub(crate) fn key_target(key: &str) -> Option<KeyTarget> {
    let mut parts = key.split('/');
    match (parts.next(), parts.next()) {
        (Some("team" | "triage"), Some(id)) if !id.is_empty() => Some(KeyTarget::Team(id.to_string())),
        (Some("project"), Some(id)) if !id.is_empty() => Some(KeyTarget::Project(id.to_string())),
        _ => None,
    }
}

/// A workspace default for a team's or project's page: admins, and people allowed to configure
/// that team (with owner-only configuration, its owners; for a project, of each of its teams).
fn may_set_default(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, key: &str) -> Result<(), MutationError> {
    if ctx.actor_id.is_empty() {
        return Ok(());
    }
    if is_guest(tx, ctx.actor_id).map_err(db(m))? {
        return fail(m, "guests cannot change the workspace default");
    }
    let teams: Vec<String> = match key_target(key) {
        None => return Ok(()),
        Some(KeyTarget::Team(t)) => vec![t],
        Some(KeyTarget::Project(p)) => {
            let ids: Option<String> = tx.query_row("SELECT team_ids FROM projects WHERE id = ?1", [&p], |r| r.get(0)).optional().map_err(db(m))?;
            ids.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
        }
    };
    for team in teams {
        let owner_only: bool = tx.query_row("SELECT owner_only_config FROM teams WHERE id = ?1", [&team], |r| r.get(0)).optional().map_err(db(m))?.unwrap_or(false);
        if owner_only && !crate::teams::manages(tx, &team, ctx.actor_id).map_err(db(m))? {
            return fail(m, "only admins and team owners can change this team's default display");
        }
    }
    Ok(())
}

pub(crate) fn before_create(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &str, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match entity {
        "view_subscriptions" => {
            match data.get("user_id") {
                None | Some(Json::Null) => {
                    data.insert("user_id".into(), json!(ctx.actor_id));
                }
                Some(Json::String(u)) if u == ctx.actor_id => {}
                _ => return fail(m, "you can only follow a view yourself"),
            }
            let view_id = data.get("view_id").and_then(Json::as_str).unwrap_or_default().to_string();
            let Some(view) = read_row(tx, &schema::VIEWS, &view_id).map_err(db(m))? else { return fail(m, format!("view '{view_id}' does not exist")) };
            if !sees_view(tx, ctx.actor_id, &view).map_err(db(m))? {
                return fail(m, format!("view '{view_id}' does not exist"));
            }
            // Project views too (INBOX-27, project_views.rs).
            if !matches!(view["kind"].as_str().unwrap_or("issues"), "issues" | "projects") {
                return fail(m, "only issue and project views can be followed");
            }
            let dup: i64 = tx
                .query_row("SELECT COUNT(*) FROM view_subscriptions WHERE view_id = ?1 AND user_id = ?2", params![view_id, ctx.actor_id], |r| r.get(0))
                .map_err(db(m))?;
            if dup > 0 {
                return fail(m, "you already follow this view");
            }
            data.insert("created_at".into(), json!(ctx.ts));
        }
        "view_preferences" => {
            match data.get("user_id") {
                None => {
                    data.insert("user_id".into(), json!(ctx.actor_id));
                }
                // The workspace default (an explicit null owner): see `may_set_default`.
                Some(Json::Null) => may_set_default(tx, ctx, m, data.get("view_key").and_then(Json::as_str).unwrap_or_default())?,
                Some(Json::String(u)) if u == ctx.actor_id => {}
                _ => return fail(m, "you can only change your own display options"),
            }
            let key = data.get("view_key").and_then(Json::as_str).unwrap_or_default().to_string();
            if key.trim().is_empty() || key.len() > 200 {
                return fail(m, "a view key must be 1-200 characters");
            }
            check_display(m, data)?;
            let user = data.get("user_id").and_then(Json::as_str).unwrap_or_default().to_string();
            let dup: i64 = tx
                .query_row("SELECT COUNT(*) FROM view_preferences WHERE COALESCE(user_id, '') = ?1 AND view_key = ?2", params![user, key], |r| r.get(0))
                .map_err(db(m))?;
            if dup > 0 {
                return fail(m, format!("display options for '{key}' already exist; update them"));
            }
            data.insert("created_at".into(), json!(ctx.ts));
            data.insert("updated_at".into(), json!(ctx.ts));
        }
        _ => {}
    }
    Ok(())
}

fn check_display(m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match data.get("display") {
        None => {}
        Some(Json::Null) => {
            data.insert("display".into(), json!({}));
        }
        Some(Json::Object(_)) => {}
        Some(_) => return fail(m, "display must be an object"),
    }
    Ok(())
}

/// Who may change or remove a row: your own, and the workspace default (`may_set_default`).
fn may_touch(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &str, before: &Json) -> Result<(), MutationError> {
    match before["user_id"].as_str() {
        Some(u) if u == ctx.actor_id => Ok(()),
        Some(_) => fail(m, format!("{entity} '{}' does not exist", m.id)),
        None if entity == "view_preferences" => may_set_default(tx, ctx, m, before["view_key"].as_str().unwrap_or_default()),
        None => fail(m, "guests cannot change the workspace default"),
    }
}

pub(crate) fn before_update(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &str, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match entity {
        "view_subscriptions" => fail(m, "a view subscription cannot change; delete it and follow again"),
        "view_preferences" => {
            may_touch(tx, ctx, m, entity, before)?;
            for field in ["user_id", "view_key"] {
                if data.get(field).is_some_and(|v| *v != before[field]) {
                    return fail(m, "display options keep their owner and view");
                }
            }
            check_display(m, data)?;
            data.insert("updated_at".into(), json!(ctx.ts));
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(crate) fn before_delete(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &str, before: &Json) -> Result<(), MutationError> {
    match entity {
        "view_subscriptions" | "view_preferences" => may_touch(tx, ctx, m, entity, before),
        _ => Ok(()),
    }
}

/// Workspace defaults written before a team's or project's page default followed that team or
/// project were sent to every non-guest. Their ops take the row's scope now (a delete, the
/// scope of the row's last op), so a later sync does not hand them to people outside.
pub(crate) fn rescope_default_ops(conn: &rusqlite::Connection) -> rusqlite::Result<usize> {
    let ops: Vec<(i64, String, Option<String>)> = conn
        .prepare("SELECT seq, entity_id, data FROM ops WHERE entity = 'view_preferences' AND audience IS NULL ORDER BY seq")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut resolver = crate::access::Resolver::new(conn);
    let mut last: std::collections::HashMap<String, Option<String>> = std::collections::HashMap::new();
    let mut update = conn.prepare("UPDATE ops SET scope = ?2 WHERE seq = ?1")?;
    let mut changed = 0;
    for (seq, id, data) in ops {
        let scope = match data.as_deref().and_then(|d| serde_json::from_str::<Json>(d).ok()) {
            Some(row) => resolver.scope("view_preferences", &row)?.encode(),
            None => last.get(&id).cloned().flatten(),
        };
        if data.is_some() {
            last.insert(id, scope.clone());
        }
        if scope.is_some() {
            changed += update.execute(rusqlite::params![seq, scope])?;
        }
    }
    Ok(changed)
}

// MARK: notifications

/// Notification kinds this module sends.
pub const ENTERED: &str = "view_entered";
pub const CLOSED: &str = "view_closed";

struct Followed {
    user: String,
    view: Json,
}

/// After an issue was created or changed: tell the followers of every view the issue entered,
/// or was closed in. `before` is the row before the change (`None` for a new issue).
pub(crate) fn after_issue_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue_id: &str, before: Option<&Json>, after: &Json, mid: Option<&str>) -> rusqlite::Result<()> {
    let followed: Vec<Followed> = {
        // One query for the followed views (the view's columns, then the follower).
        let mut stmt = tx.prepare_cached(
            "SELECT v.*, vs.user_id AS follower FROM view_subscriptions vs JOIN views v ON v.id = vs.view_id \
             WHERE v.kind = 'issues' AND vs.user_id != ?1 ORDER BY vs.created_at",
        )?;
        let names: Vec<String> = stmt.column_names().map(str::to_string).collect();
        let view_cols = &names[..names.len() - 1];
        stmt.query_map([ctx.actor_id], |r| {
            Ok(Followed { user: r.get(names.len() - 1)?, view: crate::store::row_to_json(&schema::VIEWS, view_cols, r) })
        })?
        .collect::<Result<_, _>>()?
    };
    if followed.is_empty() {
        return Ok(());
    }
    let mut entities = issue_entities(tx, issue_id, after, before)?;
    let closed_now = {
        let ty = |row: Option<&Json>| -> rusqlite::Result<Option<String>> {
            match row.and_then(|r| r["state_id"].as_str()) {
                Some(s) => tx.query_row("SELECT type FROM workflow_states WHERE id = ?1", [s], |r| r.get(0)).optional(),
                None => Ok(None),
            }
        };
        let done = |t: &Option<String>| matches!(t.as_deref(), Some("completed" | "canceled"));
        before.is_some() && done(&ty(Some(after))?) && !done(&ty(before)?)
    };
    let tz = jiff::tz::TimeZone::UTC;
    for f in followed {
        if !sees_view(tx, &f.user, &f.view)? {
            continue;
        }
        let Ok(filter) = ViewFilter::parse(f.view.get("filters").unwrap_or(&json!({}))) else { continue };
        let in_view = |row: &Json, entities: &Json| -> rusqlite::Result<bool> {
            if !scope_holds(tx, &f.view, row)? {
                return Ok(false);
            }
            let snap = Snapshot::from_entities(entities, Some(&f.user));
            Ok(filter.matches(row, &snap, ctx.now_ms, &tz))
        };
        let now = in_view(after, &entities)?;
        let was = match before {
            Some(b) => {
                set_issue(&mut entities, issue_id, b);
                let w = in_view(b, &entities)?;
                set_issue(&mut entities, issue_id, after);
                w
            }
            None => false,
        };
        let kind = if closed_now && (was || now) {
            CLOSED
        } else if !was && now {
            ENTERED
        } else {
            continue;
        };
        let data = json!({"view_id": f.view["id"], "view_name": f.view["name"]});
        crate::inbox::notify_about(tx, ctx, &f.user, kind, &[Target::Issue(issue_id.to_string())], None, data, mid)?;
    }
    Ok(())
}

/// What a saved view lists before its filter: its team's or project's issues, never archived
/// or triage ones (the app leaves those out too).
pub(crate) fn scope_holds(tx: &rusqlite::Connection, view: &Json, issue: &Json) -> rusqlite::Result<bool> {
    if let Some(t) = view["team_id"].as_str()
        && issue["team_id"].as_str() != Some(t)
    {
        return Ok(false);
    }
    if let Some(p) = view["project_id"].as_str()
        && issue["project_id"].as_str() != Some(p)
    {
        return Ok(false);
    }
    if let Some(i) = view["initiative_id"].as_str() {
        let Some(project) = issue["project_id"].as_str() else { return Ok(false) };
        let inside: bool = tx.query_row(
            "WITH RECURSIVE tree(id) AS (SELECT ?1 UNION SELECT c.id FROM initiatives c JOIN tree ON c.parent_id = tree.id) \
             SELECT COUNT(*) > 0 FROM initiative_projects WHERE project_id = ?2 AND initiative_id IN (SELECT id FROM tree)",
            params![i, project],
            |r| r.get(0),
        )?;
        if !inside {
            return Ok(false);
        }
    }
    if issue["archived_at"].is_string() || issue["deleted_at"].is_string() || issue["trashed_at"].is_string() {
        return Ok(false);
    }
    let triage: Option<String> = match issue["state_id"].as_str() {
        Some(s) => tx.query_row("SELECT type FROM workflow_states WHERE id = ?1", [s], |r| r.get(0)).optional()?,
        None => None,
    };
    Ok(triage.as_deref() != Some("triage"))
}

/// Everything the filter evaluator may look at, as `access` sees it. Archived and trashed issues
/// are left out: no view lists them.
pub(crate) fn view_entities(c: &rusqlite::Connection, access: &crate::access::Access) -> rusqlite::Result<Json> {
    let mut entities = Map::new();
    entities.insert("issues".into(), Json::Array(crate::access::rows_for(c, access, &schema::ISSUES, "WHERE trashed_at IS NULL AND archived_at IS NULL", [])?));
    for entity in [
        &schema::WORKFLOW_STATES,
        &schema::ISSUE_RELATIONS,
        &schema::ATTACHMENTS,
        &schema::TEAMS,
        &schema::TEAM_MEMBERS,
        &schema::ISSUE_SUBSCRIPTIONS,
        &schema::LABELS,
        &schema::PROJECTS,
        &schema::PROJECT_LABELS,
        &schema::CYCLES,
        &crate::customers::CUSTOMER_REQUESTS,
        &crate::customers::CUSTOMERS,
        &crate::releases::ISSUE_RELEASES,
        &crate::releases::RELEASES,
    ] {
        entities.insert(entity.name.into(), Json::Array(crate::access::rows_for(c, access, entity, "", [])?));
    }
    Ok(Json::Object(entities))
}

/// The issues a saved view lists for whoever holds `access`, last changed first.
pub(crate) fn listed_issues(c: &rusqlite::Connection, access: &crate::access::Access, view: &Json, viewer: Option<&str>, now_ms: i64) -> Result<Vec<Json>, String> {
    let filter = ViewFilter::parse(view.get("filters").unwrap_or(&json!({})))?;
    let snap = Snapshot::from_entities(&view_entities(c, access).map_err(|e| e.to_string())?, viewer);
    let mut out = vec![];
    for id in snap.matching(&filter, now_ms, &jiff::tz::TimeZone::UTC) {
        let Some(issue) = snap.issue(&id) else { continue };
        if scope_holds(c, view, issue).map_err(|e| e.to_string())? {
            out.push(issue.clone());
        }
    }
    out.sort_by(|a, b| b["updated_at"].as_str().cmp(&a["updated_at"].as_str()).then_with(|| a["id"].as_str().cmp(&b["id"].as_str())));
    Ok(out)
}

fn set_issue(entities: &mut Json, id: &str, row: &Json) {
    if let Some(list) = entities.get_mut("issues").and_then(Json::as_array_mut)
        && let Some(slot) = list.iter_mut().find(|i| i["id"].as_str() == Some(id))
    {
        *slot = row.clone();
    }
}

/// Rows of `entity` matching `clause` (with `?1` bound to `arg`), in one query.
fn select(conn: &rusqlite::Connection, entity: &schema::Entity, clause: &str, arg: &str) -> rusqlite::Result<Vec<Json>> {
    let mut stmt = conn.prepare_cached(&format!("SELECT * FROM {} {clause}", entity.name))?;
    let names: Vec<String> = stmt.column_names().map(str::to_string).collect();
    stmt.query_map([arg], |r| Ok(crate::store::row_to_json(entity, &names, r)))?.collect()
}

/// Bootstrap-shaped rows the evaluator needs for one issue (`before` too, when it changed): the
/// issue and the issues it relates to, and only the statuses, teams, memberships and labels
/// those issues reference (labels with their groups), its followers, relations, links and
/// cycle. Each table is one query over the referenced ids, never a walk of the workspace.
pub(crate) fn issue_entities(tx: &rusqlite::Connection, issue_id: &str, issue: &Json, before: Option<&Json>) -> rusqlite::Result<Json> {
    let relations = select(tx, &schema::ISSUE_RELATIONS, "WHERE issue_id = ?1 OR related_issue_id = ?1", issue_id)?;
    let mut issues = vec![issue.clone()];
    for r in &relations {
        for k in ["issue_id", "related_issue_id"] {
            if let Some(other) = r[k].as_str().filter(|o| *o != issue_id)
                && let Some(row) = read_row(tx, &schema::ISSUES, other)?
            {
                issues.push(row);
            }
        }
    }
    let cycles = match issue["cycle_id"].as_str() {
        Some(c) => read_row(tx, &schema::CYCLES, c)?.into_iter().collect(),
        None => vec![],
    };
    let ids = |k: &str| -> String {
        let mut out: Vec<Json> = vec![];
        for row in issues.iter().chain(before) {
            match &row[k] {
                Json::String(s) => out.push(json!(s)),
                Json::Array(list) => out.extend(list.iter().filter(|v| v.is_string()).cloned()),
                _ => {}
            }
        }
        out.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        out.dedup();
        Json::Array(out).to_string()
    };
    let (states, teams, labels) = (ids("state_id"), ids("team_id"), ids("label_ids"));
    let in_list = "IN (SELECT value FROM json_each(?1))";
    // CUST-17: customer filters need the issues' requests and those customers; release filters
    // need their releases (of live pipelines only: releases.rs).
    let issue_ids = ids("id");
    let requests = select(tx, &crate::customers::CUSTOMER_REQUESTS, &format!("WHERE issue_id {in_list}"), &issue_ids)?;
    let customer_ids = Json::Array(requests.iter().map(|r| r["customer_id"].clone()).filter(Json::is_string).collect()).to_string();
    let customers = select(tx, &crate::customers::CUSTOMERS, &format!("WHERE id {in_list}"), &customer_ids)?;
    let issue_refs: Vec<&str> = issues.iter().filter_map(|i| i["id"].as_str()).collect();
    let (issue_releases, releases) = crate::releases::issue_release_rows(tx, &issue_refs)?;
    Ok(json!({
        "customer_requests": requests,
        "customers": customers,
        "issue_releases": issue_releases,
        "releases": releases,
        "issues": issues,
        "workflow_states": select(tx, &schema::WORKFLOW_STATES, &format!("WHERE id {in_list}"), &states)?,
        "teams": select(tx, &schema::TEAMS, &format!("WHERE id {in_list}"), &teams)?,
        "team_members": select(tx, &schema::TEAM_MEMBERS, &format!("WHERE team_id {in_list}"), &teams)?,
        "labels": select(tx, &schema::LABELS, &format!("WHERE id {in_list} OR id IN (SELECT parent_id FROM labels WHERE id {in_list})"), &labels)?,
        "issue_subscriptions": select(tx, &schema::ISSUE_SUBSCRIPTIONS, "WHERE issue_id = ?1", issue_id)?,
        "issue_relations": relations,
        "attachments": select(tx, &schema::ATTACHMENTS, "WHERE issue_id = ?1", issue_id)?,
        "cycles": cycles,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Mutation;

    fn mutation(entity: &str, id: &str, data: Json) -> Mutation {
        serde_json::from_value(json!({"entity": entity, "id": id, "kind": "create", "data": data})).unwrap()
    }

    /// Following a view must not make every issue write read the whole workspace: the
    /// evaluator gets only the rows the issue references, each table in one indexed query.
    #[test]
    fn view_evaluation_loads_only_the_rows_an_issue_references() {
        let store = crate::Store::open_memory().unwrap();
        let admin = store.create_user("Admin", None, "#000").unwrap();
        let mut teams = vec![];
        for i in 0..6 {
            teams.push(crate::seed::create_team(&store, &admin, &format!("T{i}"), "Team", "#000").unwrap().0);
        }
        let mut writes = vec![mutation("labels", "area", json!({"name": "Area", "is_group": true}))];
        writes.push(mutation("labels", "area-ui", json!({"name": "UI", "parent_id": "area"})));
        for i in 0..40 {
            writes.push(mutation("labels", &format!("l{i}"), json!({"name": format!("Label {i}")})));
        }
        writes.push(mutation("issues", "i", json!({"team_id": teams[0], "title": "One", "label_ids": ["area-ui", "l3"]})));
        store.mutate(&admin, None, &writes).unwrap();
        let issue = store.with_conn(|c| read_row(c, &schema::ISSUES, "i")).unwrap().unwrap();
        let e = store.with_conn(|c| issue_entities(c, "i", &issue, None)).unwrap();
        let ids = |k: &str| -> Vec<String> {
            let mut v: Vec<String> = e[k].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
            v.sort();
            v
        };
        assert_eq!(ids("labels"), vec!["area", "area-ui", "l3"], "the issue's labels and their group only");
        assert_eq!(ids("teams"), vec![teams[0].clone()]);
        assert_eq!(ids("workflow_states"), vec![issue["state_id"].as_str().unwrap().to_string()]);
        assert!(e["team_members"].as_array().unwrap().iter().all(|r| r["team_id"] == teams[0].as_str()));

        // The id lists are looked up by primary key, never by scanning the table.
        for (table, clause) in [
            ("workflow_states", "WHERE id IN (SELECT value FROM json_each(?1))"),
            ("teams", "WHERE id IN (SELECT value FROM json_each(?1))"),
            ("labels", "WHERE id IN (SELECT value FROM json_each(?1)) OR id IN (SELECT parent_id FROM labels WHERE id IN (SELECT value FROM json_each(?1)))"),
        ] {
            let plan: Vec<String> = store.with_conn(|c| {
                let mut stmt = c.prepare(&format!("EXPLAIN QUERY PLAN SELECT * FROM {table} {clause}")).unwrap();
                stmt.query_map(["[]"], |r| r.get::<_, String>(3)).unwrap().collect::<Result<_, _>>().unwrap()
            });
            assert!(plan.iter().all(|step| !step.starts_with(&format!("SCAN {table}"))), "{table}: {plan:?}");
        }
    }
}
