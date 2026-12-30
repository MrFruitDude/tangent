//! Issue relations, milestones, project links and labels, favorites and reply threads: the
//! checks their mutations go through, and the clean-up that runs when a row they point at is
//! deleted. A child module of `store` (declared there), so it shares the store's helpers.

use super::{Ctx, Mutation, MutationError, delete_cascading, fail, friendly_db_error, merged, record, str_field};
use crate::schema::{self, Entity};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

fn exists(tx: &Transaction<'_>, table: &str, id: &str) -> rusqlite::Result<bool> {
    let n: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE id = ?1"), [id], |r| r.get(0))?;
    Ok(n > 0)
}

/// One past the largest `sort_order` among rows of `table` where `scope_col = scope`.
fn next_sort(tx: &Transaction<'_>, table: &str, scope_col: &str, scope: &str) -> rusqlite::Result<f64> {
    let max: f64 = tx.query_row(&format!("SELECT COALESCE(MAX(sort_order), 0) FROM {table} WHERE {scope_col} = ?1"), [scope], |r| r.get(0))?;
    Ok(max + 1.0)
}

/// A non-blank `field`, if it is being set.
fn check_name(m: &Mutation, data: &Map<String, Json>, field: &str) -> Result<(), MutationError> {
    match str_field(data, field) {
        Some(s) if s.trim().is_empty() => fail(m, format!("{field} cannot be blank")),
        _ => Ok(()),
    }
}

/// Private rows carry `user_id`, which defaults to (and must be) the caller.
fn own(ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, what: &str) -> Result<(), MutationError> {
    match data.get("user_id") {
        None | Some(Json::Null) => {
            data.insert("user_id".into(), json!(ctx.actor_id));
            Ok(())
        }
        Some(Json::String(u)) if u == ctx.actor_id => Ok(()),
        _ => fail(m, format!("you can only add your own {what}")),
    }
}

/// The id of the top-level comment of `comment_id`'s thread (itself, for a top-level comment).
fn thread_root(tx: &Transaction<'_>, comment_id: &str) -> rusqlite::Result<Option<String>> {
    let parent: Option<Option<String>> = tx.query_row("SELECT parent_id FROM comments WHERE id = ?1", [comment_id], |r| r.get(0)).optional()?;
    Ok(parent.map(|p| p.unwrap_or_else(|| comment_id.to_string())))
}

pub(crate) fn check_link(m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    if let Some(url) = str_field(data, "url") {
        let url = url.trim();
        let scheme_ok = url.split_once(':').is_some_and(|(s, rest)| {
            !s.is_empty() && !rest.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        });
        if !scheme_ok || url.len() > 2048 || url.contains(char::is_whitespace) {
            return fail(m, "url must be an absolute URL such as https://example.com");
        }
        data.insert("url".into(), json!(url));
    }
    // A link without a label shows its URL.
    let blank = |v: Option<&Json>| v.is_none_or(|v| v.as_str().is_none_or(|s| s.trim().is_empty()));
    if (data.contains_key("label") || before.is_none()) && blank(data.get("label")) {
        let url = merged(data, before, "url").cloned().unwrap_or(Json::Null);
        data.insert("label".into(), url);
    }
    Ok(())
}

fn check_date(m: &Mutation, data: &Map<String, Json>, field: &str) -> Result<(), MutationError> {
    match str_field(data, field) {
        Some(s) if !crate::time::is_date(s) => fail(m, format!("{field} must be a date (YYYY-MM-DD)")),
        _ => Ok(()),
    }
}

fn check_favorite_target(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, kind: &str, target: &str) -> Result<(), MutationError> {
    if target.is_empty() || target.len() > 64 {
        return fail(m, "target_id must be 1-64 characters");
    }
    let found = match kind {
        "page" => return check_favorite_page(tx, m, target),
        // A folder's target is itself; `before_create` checks that and its name.
        "folder" => true,
        "issue" => exists(tx, "issues", target).map_err(db(m))?,
        "project" => exists(tx, "projects", target).map_err(db(m))?,
        "cycle" => exists(tx, "cycles", target).map_err(db(m))?,
        "team" => exists(tx, "teams", target).map_err(db(m))?,
        // Customers are never shown to guests (customers.rs).
        "customer" => exists(tx, "customers", target).map_err(db(m))? && !crate::customers::is_guest(tx, ctx.actor_id).map_err(db(m))?,
        "label" => exists(tx, "labels", target).map_err(db(m))? || exists(tx, "project_labels", target).map_err(db(m))?,
        // Pages, initiatives, dashboards, releases and pull requests: only ones the person sees
        // (a private page, someone's personal dashboard or their review list is not theirs to pin).
        "document" => visible_to(tx, ctx.actor_id, "documents", target).map_err(db(m))?,
        "initiative" => visible_to(tx, ctx.actor_id, "initiatives", target).map_err(db(m))?,
        "dashboard" => visible_to(tx, ctx.actor_id, "dashboards", target).map_err(db(m))?,
        "release" => visible_to(tx, ctx.actor_id, "releases", target).map_err(db(m))?,
        "pull_request" => visible_to(tx, ctx.actor_id, "pull_requests", target).map_err(db(m))?,
        "view" => {
            let n: i64 = tx
                .query_row("SELECT COUNT(*) FROM views WHERE id = ?1 AND (shared = 1 OR owner_id = ?2)", params![target, ctx.actor_id], |r| r.get(0))
                .map_err(db(m))?;
            n > 0
        }
        _ => return fail(m, format!("favorite kind must be one of {}", schema::FAVORITE_KINDS.join(", "))),
    };
    if !found {
        return fail(m, format!("{kind} '{target}' does not exist"));
    }
    Ok(())
}

/// Whether row `id` of `entity` exists and `actor` may see it (its audience and its scope).
fn visible_to(tx: &Transaction<'_>, actor: &str, entity: &str, id: &str) -> rusqlite::Result<bool> {
    let Some(def) = schema::entity(entity) else { return Ok(false) };
    let Some(row) = super::read_row(tx, def, id)? else { return Ok(false) };
    if actor.is_empty() {
        return Ok(true);
    }
    if super::audience_of(entity, &row).is_some_and(|u| u != actor) {
        return Ok(false);
    }
    crate::access::Access::for_user(tx, actor)?.sees_row(tx, entity, &row)
}

/// Built-in pages a favorite may point at: workspace pages by name, and a team's pages as
/// `team:<team id>:<page>` (its issue tabs, board, and its current or upcoming cycle).
pub const FAVORITE_PAGES: &[&str] = &["inbox", "mine", "projects", "views", "drafts", "search", "customers"];
pub const FAVORITE_TEAM_PAGES: &[&str] = &["all", "active", "backlog", "board", "cycle-current", "cycle-upcoming"];

fn check_favorite_page(tx: &Transaction<'_>, m: &Mutation, target: &str) -> Result<(), MutationError> {
    if FAVORITE_PAGES.contains(&target) {
        return Ok(());
    }
    let Some(rest) = target.strip_prefix("team:") else {
        return fail(m, format!("page must be one of {} or team:<team id>:<page>", FAVORITE_PAGES.join(", ")));
    };
    let Some((team, page)) = rest.rsplit_once(':') else { return fail(m, "a team page is team:<team id>:<page>") };
    if !FAVORITE_TEAM_PAGES.contains(&page) {
        return fail(m, format!("team page must be one of {}", FAVORITE_TEAM_PAGES.join(", ")));
    }
    if !exists(tx, "teams", team).map_err(db(m))? {
        return fail(m, format!("team '{team}' does not exist"));
    }
    Ok(())
}

/// A favorite's `name` (folders only) and `folder_id` (one of the owner's folders; folders do
/// not nest).
fn check_favorite_folder(tx: &Transaction<'_>, m: &Mutation, owner: &str, kind: &str, data: &mut Map<String, Json>, creating: bool) -> Result<(), MutationError> {
    if kind == "folder" {
        let named = str_field(data, "name").is_some_and(|n| !n.trim().is_empty());
        if (creating || data.contains_key("name")) && !named {
            return fail(m, "a folder needs a name");
        }
        if data.get("folder_id").is_some_and(|v| !v.is_null()) {
            return fail(m, "folders cannot go inside other folders");
        }
    } else if data.get("name").is_some_and(|v| !v.is_null()) {
        return fail(m, "only folders have a name");
    }
    if let Some(folder) = str_field(data, "folder_id").map(str::to_string) {
        let ok: i64 = tx
            .query_row("SELECT COUNT(*) FROM favorites WHERE id = ?1 AND user_id = ?2 AND kind = 'folder'", params![folder, owner], |r| r.get(0))
            .map_err(db(m))?;
        if ok == 0 {
            return fail(m, format!("'{folder}' is not a folder of yours"));
        }
    }
    Ok(())
}

pub(super) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let ts = json!(ctx.ts);
    match entity.name {
        "issue_relations" => {
            let a = str_field(data, "issue_id").unwrap_or_default().to_string();
            let b = str_field(data, "related_issue_id").unwrap_or_default().to_string();
            let ty = str_field(data, "type").unwrap_or_default().to_string();
            if !schema::RELATION_TYPES.contains(&ty.as_str()) {
                return fail(m, format!("relation type must be one of {}", schema::RELATION_TYPES.join(", ")));
            }
            if a == b {
                return fail(m, "an issue cannot be related to itself");
            }
            for id in [&a, &b] {
                if !exists(tx, "issues", id).map_err(db(m))? {
                    return fail(m, format!("issue '{id}' does not exist"));
                }
            }
            let dup: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM issue_relations WHERE type = ?3 AND \
                     ((issue_id = ?1 AND related_issue_id = ?2) OR (?3 = 'related' AND issue_id = ?2 AND related_issue_id = ?1))",
                    params![a, b, ty],
                    |r| r.get(0),
                )
                .map_err(db(m))?;
            if dup > 0 {
                return fail(m, "these issues are already related that way");
            }
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts);
        }
        "milestones" => {
            let project = str_field(data, "project_id").unwrap_or_default().to_string();
            if !exists(tx, "projects", &project).map_err(db(m))? {
                return fail(m, "project does not exist");
            }
            check_name(m, data, "name")?;
            check_date(m, data, "target_date")?;
            if data.get("sort_order").is_none_or(Json::is_null) {
                data.insert("sort_order".into(), json!(next_sort(tx, "milestones", "project_id", &project).map_err(db(m))?));
            }
            data.insert("created_at".into(), ts);
        }
        "project_links" => {
            // On a project or an initiative (INIT-11, documents.rs).
            crate::documents::check_link_target(m, data, None)?;
            let (table, column) = if str_field(data, "project_id").is_some() { ("projects", "project_id") } else { ("initiatives", "initiative_id") };
            let owner = str_field(data, column).unwrap_or_default().to_string();
            if !exists(tx, table, &owner).map_err(db(m))? {
                return fail(m, if table == "projects" { "project does not exist" } else { "initiative does not exist" });
            }
            check_link(m, data, None)?;
            if data.get("sort_order").is_none_or(Json::is_null) {
                data.insert("sort_order".into(), json!(next_sort(tx, "project_links", column, &owner).map_err(db(m))?));
            }
            data.insert("created_at".into(), ts);
        }
        "project_labels" => {
            check_name(m, data, "name")?;
            data.insert("created_at".into(), ts);
        }
        "favorites" => {
            own(ctx, m, data, "favorites")?;
            let kind = str_field(data, "kind").unwrap_or_default().to_string();
            let target = str_field(data, "target_id").unwrap_or_default().to_string();
            if kind == "folder" && target != m.id {
                return fail(m, "a folder's target_id is its own id");
            }
            check_favorite_target(tx, ctx, m, &kind, &target)?;
            check_favorite_folder(tx, m, ctx.actor_id, &kind, data, true)?;
            let dup: i64 = tx
                .query_row("SELECT COUNT(*) FROM favorites WHERE user_id = ?1 AND kind = ?2 AND target_id = ?3", params![ctx.actor_id, kind, target], |r| r.get(0))
                .map_err(db(m))?;
            if dup > 0 {
                return fail(m, "that is already a favorite");
            }
            if data.get("sort_order").is_none_or(Json::is_null) {
                data.insert("sort_order".into(), json!(next_sort(tx, "favorites", "user_id", ctx.actor_id).map_err(db(m))?));
            }
            data.insert("created_at".into(), ts);
        }
        "thread_subscriptions" => {
            own(ctx, m, data, "thread subscriptions")?;
            let comment = str_field(data, "comment_id").unwrap_or_default().to_string();
            // Following a reply means following its thread.
            let Some(root) = thread_root(tx, &comment).map_err(db(m))? else { return fail(m, "comment does not exist") };
            let dup: i64 = tx
                .query_row("SELECT COUNT(*) FROM thread_subscriptions WHERE comment_id = ?1 AND user_id = ?2", params![root, ctx.actor_id], |r| r.get(0))
                .map_err(db(m))?;
            if dup > 0 {
                return fail(m, "you already follow this thread");
            }
            data.insert("comment_id".into(), json!(root));
            data.insert("created_at".into(), ts);
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn before_update(
    _tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    m: &Mutation,
    entity: &Entity,
    before: &Json,
    data: &mut Map<String, Json>,
) -> Result<(), MutationError> {
    let changes = |field: &str| data.get(field).is_some_and(|v| *v != before[field]);
    match entity.name {
        "issue_relations" => return fail(m, "relations cannot be changed; delete one and create another"),
        "thread_subscriptions" | "favorites" if before["user_id"].as_str() != Some(ctx.actor_id) => {
            return fail(m, format!("{} '{}' does not exist", entity.name, m.id));
        }
        "thread_subscriptions" => return fail(m, "thread subscriptions cannot be changed; delete one and create another"),
        "favorites" => {
            if changes("user_id") || changes("kind") || changes("target_id") {
                return fail(m, "a favorite's owner, kind and target cannot change");
            }
            let kind = before["kind"].as_str().unwrap_or_default().to_string();
            check_favorite_folder(_tx, m, ctx.actor_id, &kind, data, false)?;
        }
        "milestones" => {
            if changes("project_id") {
                return fail(m, "milestones cannot move between projects");
            }
            check_name(m, data, "name")?;
            check_date(m, data, "target_date")?;
            if data.get("sort_order").is_some_and(Json::is_null) {
                data.insert("sort_order".into(), json!(0.0));
            }
        }
        "project_links" => {
            crate::documents::check_link_target(m, data, Some(before))?;
            if changes("project_id") {
                return fail(m, "links cannot move between projects");
            }
            check_link(m, data, Some(before))?;
            if data.get("sort_order").is_some_and(Json::is_null) {
                data.insert("sort_order".into(), json!(0.0));
            }
        }
        _ => {}
    }
    Ok(())
}

/// A reply's `parent_id` must be a top-level comment on the same issue (one level of threads).
pub(super) fn check_comment_parent(tx: &Transaction<'_>, m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    crate::targets::check_comment_parent(tx, m, data)
}

/// An issue's milestone must belong to the issue's project. When the project changes or is
/// cleared and the current milestone no longer fits, the same write clears `milestone_id`.
pub(super) fn check_issue_milestone(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let project = merged(data, before, "project_id").and_then(Json::as_str).map(str::to_string);
    let project_of = |id: &str| -> Result<Option<String>, MutationError> {
        tx.query_row("SELECT project_id FROM milestones WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(db(m))
    };
    match data.get("milestone_id") {
        Some(Json::String(ms)) => match project_of(ms)? {
            None => return fail(m, "milestone does not exist"),
            Some(_) if project.is_none() => return fail(m, "an issue needs a project before it can have a milestone"),
            Some(p) if Some(&p) != project.as_ref() => return fail(m, "the milestone belongs to another project"),
            Some(_) => {}
        },
        Some(_) => {} // null clears it
        None if data.contains_key("project_id") => {
            if let Some(current) = before.and_then(|b| b["milestone_id"].as_str())
                && project_of(current)? != project
            {
                data.insert("milestone_id".into(), Json::Null);
            }
        }
        None => {}
    }
    Ok(())
}

/// `projects.label_ids` (project labels, deduplicated) and `projects.icon` (an SF Symbol name
/// or an emoji; blank clears it).
pub(super) fn check_project_extras(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match data.get("label_ids") {
        None => {}
        Some(Json::Null) => {
            data.insert("label_ids".into(), json!([]));
        }
        Some(Json::Array(ids)) => {
            let mut clean: Vec<String> = vec![];
            for id in ids {
                let Some(id) = id.as_str() else { return fail(m, "label_ids must be a list of project label ids") };
                if !exists(tx, "project_labels", id).map_err(db(m))? {
                    return fail(m, format!("project label '{id}' does not exist"));
                }
                if !clean.iter().any(|c| c == id) {
                    clean.push(id.to_string());
                }
            }
            data.insert("label_ids".into(), json!(clean));
        }
        Some(_) => return fail(m, "label_ids must be a list of project label ids"),
    }
    if let Some(icon) = str_field(data, "icon").map(str::trim) {
        if icon.is_empty() {
            data.insert("icon".into(), Json::Null);
        } else if icon.chars().count() > 64 || icon.contains(char::is_whitespace) {
            return fail(m, "icon must be the name of an icon or an emoji");
        } else {
            let icon = icon.to_string();
            data.insert("icon".into(), json!(icon));
        }
    }
    Ok(())
}

/// Before `entity` row `id` is deleted: drop favorites that point at it and remove its id from
/// JSON id lists (issue labels from `issues.label_ids`, project labels from
/// `projects.label_ids`). Each change is an op.
pub(super) fn forget_references(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, entity: &Entity, id: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    if let Some(kind) = schema::favorite_kind(entity.name) {
        // A team also takes the favorites of its pages (`team:<id>:active` and the like). The
        // prefix is compared as text, not with LIKE, so an id holding `%` or `_` matches only
        // itself.
        let mut stmt = tx.prepare(
            "SELECT id FROM favorites WHERE (kind = ?1 AND target_id = ?2) OR (?1 = 'team' AND kind = 'page' AND substr(target_id, 1, length(?3)) = ?3)",
        )?;
        let ids: Vec<String> = stmt.query_map(params![kind, id, format!("team:{id}:")], |r| r.get(0))?.collect::<Result<_, _>>()?;
        drop(stmt);
        for fav in ids {
            delete_cascading(tx, ctx, &schema::FAVORITES, &fav, mid)?;
        }
    }
    for (table, column) in schema::id_list_refs(entity.name) {
        let sql = format!("SELECT id, {column} FROM {} WHERE EXISTS (SELECT 1 FROM json_each({0}.{column}) WHERE value = ?1)", table.name);
        let mut stmt = tx.prepare(&sql)?;
        let rows: Vec<(String, String)> = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        drop(stmt);
        for (row_id, list) in rows {
            let mut ids: Vec<Json> = serde_json::from_str(&list).unwrap_or_default();
            ids.retain(|v| v.as_str() != Some(id));
            tx.execute(&format!("UPDATE {} SET {column} = ?1 WHERE id = ?2", table.name), params![Json::Array(ids).to_string(), row_id])?;
            record(tx, ctx, table, &row_id, mid)?;
        }
    }
    Ok(())
}
