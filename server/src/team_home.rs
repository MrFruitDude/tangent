//! Team home and workspace home: pinned pages and links in sections (NAV-05, NAV-13, DOC-02,
//! DOC-03), cycle documents and links (CYC-23), and project alerts when a page is added (INBOX-29).
//!
//! - **Sections** (`home_sections`): named groups on a home, in `sort_order`. A home is a team's
//!   (`team_id`) or the workspace's (`team_id` null).
//! - **Resources** (`home_resources`): one thing on a home, optionally in one of its sections
//!   (`section_id`): a page (`document_id`), an issue, a project, a view, or a link (`url`,
//!   `label`).
//!   - A home holds what its readers can open. The workspace home: what every member sees. A
//!     team home: the pages of the team, its projects, its issues and the workspace, and issues,
//!     projects and shared views the team sees. A thing shows once per home. A page that leaves
//!     the place that put it there leaves the home (with its sub-pages), and so does a page whose
//!     project drops the team or whose issue moves to another team. A deleted thing leaves
//!     every home.
//!   - **Pinning**: `pinned` puts a resource in the home's Pinned strip, last (`pin_order` is
//!     the home's highest plus one). Unpinning clears `pin_order`; reordering sets it between two
//!     neighbours.
//!   - Who sees and edits a home: a team's audience for a team home (a private team's members
//!     only), everyone but guests for the workspace home (`access.rs` falls back to `team_id`).
//! - **Cycles** (CYC-23): a cycle's links are resources with `cycle_id` (their `team_id` is the
//!   cycle's team, set here). A cycle's documents are team pages with `documents.cycle_id`; a
//!   page attaches only to a cycle of the team it lives in and leaves it when it leaves the team.
//! - **Document-added alerts** (INBOX-29): a page created in a project or moved into one alerts
//!   the project's followers (its lead and members follow it) with `project_document`.

use crate::access::{Access, Resolver};
use crate::documents::{self, Place};
use crate::inbox::notify_about;
use crate::schema::{Entity, Kind::*, OnDelete, req, ro, w};
use crate::store::{Ctx, Mutation, MutationError, delete_cascading, fail, read_row};
use crate::targets::Target;
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde_json::{Map, Value as Json, json};

pub static HOME_SECTIONS: Entity = Entity {
    name: "home_sections",
    fields: &[w("team_id", Text), req("name", Text), w("sort_order", Real), ro("creator_id", Text), ro("created_at", Text)],
};

pub static HOME_RESOURCES: Entity = Entity {
    name: "home_resources",
    fields: &[
        // The home: a team's (`team_id`), the workspace's (null), or a cycle's (`cycle_id`).
        w("team_id", Text),
        w("cycle_id", Text),
        w("section_id", Text),
        // A page, an issue, a project, a view or a link: exactly one.
        w("document_id", Text),
        w("issue_id", Text),
        w("project_id", Text),
        w("view_id", Text),
        w("url", Text),
        w("label", Text),
        w("pinned", Bool),
        w("pin_order", Real),
        w("sort_order", Real),
        ro("creator_id", Text),
        ro("created_at", Text),
    ],
};

/// Deleting a section keeps its resources, outside any section.
pub static SECTION_DEPS: [(&Entity, &str, OnDelete); 1] = [(&HOME_RESOURCES, "section_id", OnDelete::SetNull)];

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS home_sections (
  id TEXT PRIMARY KEY,
  team_id TEXT REFERENCES teams(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  sort_order REAL NOT NULL DEFAULT 0,
  creator_id TEXT,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS home_resources (
  id TEXT PRIMARY KEY,
  team_id TEXT REFERENCES teams(id) ON DELETE CASCADE,
  cycle_id TEXT REFERENCES cycles(id) ON DELETE CASCADE,
  section_id TEXT REFERENCES home_sections(id) ON DELETE SET NULL,
  document_id TEXT REFERENCES documents(id) ON DELETE CASCADE,
  url TEXT,
  label TEXT,
  pinned INTEGER NOT NULL DEFAULT 0,
  pin_order REAL,
  sort_order REAL NOT NULL DEFAULT 0,
  creator_id TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS home_resources_team ON home_resources(team_id);
CREATE INDEX IF NOT EXISTS home_resources_document ON home_resources(document_id);
"#;

/// Tables, and the page's cycle (`documents.cycle_id`). Runs after `documents::migrate`.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)?;
    for (column, table) in [("issue_id", "issues"), ("project_id", "projects"), ("view_id", "views")] {
        let has: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('home_resources') WHERE name = ?1", [column], |r| r.get(0))?;
        if has == 0 {
            conn.execute_batch(&format!("ALTER TABLE home_resources ADD COLUMN {column} TEXT REFERENCES {table}(id) ON DELETE CASCADE"))?;
        }
        conn.execute_batch(&format!("CREATE INDEX IF NOT EXISTS home_resources_{column} ON home_resources({column}) WHERE {column} IS NOT NULL"))?;
    }
    let has: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('documents') WHERE name = 'cycle_id'", [], |r| r.get(0))?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE documents ADD COLUMN cycle_id TEXT REFERENCES cycles(id) ON DELETE SET NULL")?;
    }
    Ok(())
}

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

fn s<'a>(data: &'a Map<String, Json>, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Json::as_str).filter(|v| !v.is_empty())
}

pub(crate) fn check_cycle_edit(conn: &Connection, m: &Mutation, cycle: Option<&str>) -> Result<(), MutationError> {
    if let Some(id) = cycle
        && conn.query_row("SELECT EXISTS(SELECT 1 FROM cycles WHERE id = ?1 AND archived_at IS NOT NULL)", [id], |r| r.get::<_, bool>(0)).map_err(db(m))?
    {
        return fail(m, "Restore the archived cycle before editing its resources.");
    }
    Ok(())
}

fn cycle_team(conn: &Connection, cycle: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT team_id FROM cycles WHERE id = ?1", [cycle], |r| r.get(0)).optional()
}

/// The `WHERE` clause and parameter that select one home's rows (`team` None: the workspace).
fn home_filter(team: Option<&str>, cycle: Option<&str>) -> (String, Vec<String>) {
    match (cycle, team) {
        (Some(c), _) => ("cycle_id = ?1".into(), vec![c.to_string()]),
        (None, Some(t)) => ("team_id = ?1 AND cycle_id IS NULL".into(), vec![t.to_string()]),
        (None, None) => ("team_id IS NULL AND cycle_id IS NULL".into(), vec![]),
    }
}

fn next_in(tx: &Transaction<'_>, table: &str, column: &str, team: Option<&str>, cycle: Option<&str>, extra: &str) -> rusqlite::Result<f64> {
    let (filter, args) = home_filter(team, cycle);
    let filter = if table == "home_sections" { filter.replace(" AND cycle_id IS NULL", "") } else { filter };
    let sql = format!("SELECT COALESCE(MAX({column}), 0) FROM {table} WHERE {filter} {extra}");
    tx.query_row(&sql, rusqlite::params_from_iter(args.iter()), |r| r.get(0))
}

/// The things besides pages and links that go on a home.
const THINGS: &[(&str, &str, &str)] = &[("issue_id", "issues", "issue"), ("project_id", "projects", "project"), ("view_id", "views", "view")];

/// Whether everyone who reads the home of `team` (None: the workspace home) can open `row`.
fn readers_see(conn: &Connection, entity: &str, row: &Json, team: Option<&str>) -> rusqlite::Result<bool> {
    // A team's own readers see the public teams too, unless they are guests: those just don't
    // get the rows they may not open.
    Access::outsider_with(conn, team)?.sees_row(conn, entity, row)
}

/// Whether page `doc` goes on the home of `team`: a page of the team, of one of its projects or
/// issues, or of the workspace. On the workspace home (`team` None) every page all members see.
pub fn page_belongs(conn: &Connection, doc: &str, team: Option<&str>) -> rusqlite::Result<bool> {
    let Some(row) = read_row(conn, &documents::DOCUMENTS, doc)? else { return Ok(false) };
    let Some(team) = team else { return readers_see(conn, "documents", &row, None) };
    Ok(match Place::of(&documents::chain(conn, &row)?.top) {
        Place::Workspace => true,
        Place::Team(t) => t == team,
        Place::Project(p) => {
            let ids: Option<String> = conn.query_row("SELECT team_ids FROM projects WHERE id = ?1", [&p], |r| r.get(0)).optional()?;
            ids.and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()).is_some_and(|v| v.iter().any(|t| t == team))
        }
        Place::Issue(i) => {
            let t: Option<String> = conn.query_row("SELECT team_id FROM issues WHERE id = ?1", [&i], |r| r.get(0)).optional()?;
            t.as_deref() == Some(team)
        }
        _ => false,
    })
}

/// An issue, a project or a view put on a home: it is there, and all readers can open it.
fn check_thing(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, team: Option<&str>, column: &str, entity: &'static str, name: &str, id: &str) -> Result<(), MutationError> {
    let missing = || format!("that {name} does not exist");
    let Some(row) = read_row(tx, crate::schema::entity(entity).expect("a synced entity"), id).map_err(db(m))? else { return fail(m, missing()) };
    if ["trashed_at", "deleted_at", "archived_at"].iter().any(|k| row[*k].is_string()) {
        return fail(m, format!("that {name} was deleted or archived"));
    }
    if !ctx.actor_id.is_empty() && !Access::for_user(tx, ctx.actor_id).map_err(db(m))?.sees_row(tx, entity, &row).map_err(db(m))? {
        return fail(m, missing());
    }
    if entity == "views" && row["shared"].as_bool() != Some(true) {
        return fail(m, "share the view first: only you can open it");
    }
    if !readers_see(tx, entity, &row, team).map_err(db(m))? {
        return fail(m, format!("not everyone who sees this page can open that {name}"));
    }
    once(tx, m, team, column, id, name)
}

/// A thing shows once per home.
fn once(tx: &Transaction<'_>, m: &Mutation, team: Option<&str>, column: &str, id: &str, name: &str) -> Result<(), MutationError> {
    let (filter, mut args) = home_filter(team, None);
    let n = args.len() + 1;
    args.push(id.to_string());
    let there: i64 = tx
        .query_row(&format!("SELECT COUNT(*) FROM home_resources WHERE {filter} AND {column} = ?{n}"), rusqlite::params_from_iter(args.iter()), |r| r.get(0))
        .map_err(db(m))?;
    if there > 0 { fail(m, format!("that {name} is already on this home")) } else { Ok(()) }
}

fn check_section(tx: &Transaction<'_>, m: &Mutation, section: Option<&str>, team: Option<&str>, cycle: Option<&str>) -> Result<(), MutationError> {
    let Some(section) = section else { return Ok(()) };
    if cycle.is_some() {
        return fail(m, "a cycle's links are not in sections");
    }
    let home: Option<Option<String>> = tx.query_row("SELECT team_id FROM home_sections WHERE id = ?1", [section], |r| r.get(0)).optional().map_err(db(m))?;
    match home {
        Some(t) if t.as_deref() == team => Ok(()),
        Some(_) => fail(m, "that section is on another home"),
        None => fail(m, "that section does not exist"),
    }
}

/// Pins go last among the home's pins; an unpinned resource has no pin order.
fn settle_pin(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>, team: Option<&str>, cycle: Option<&str>) -> Result<(), MutationError> {
    let was = before.is_some_and(|b| b["pinned"].as_bool() == Some(true));
    let pinned = match data.get("pinned") {
        Some(v) => v.as_bool() == Some(true),
        None => was,
    };
    if !pinned {
        if before.is_none() || was || data.contains_key("pin_order") {
            data.insert("pin_order".into(), Json::Null);
        }
        return Ok(());
    }
    let needs = !was && data.get("pin_order").is_none_or(Json::is_null) || was && data.get("pin_order").is_some_and(Json::is_null);
    if needs {
        let max = next_in(tx, "home_resources", "pin_order", team, cycle, "AND pinned = 1").map_err(db(m))?;
        data.insert("pin_order".into(), json!(max + 1.0));
    }
    Ok(())
}

pub(crate) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let ts = json!(ctx.ts);
    match entity.name {
        "home_sections" => {
            let team = s(data, "team_id").map(str::to_string);
            check_team(tx, m, team.as_deref())?;
            check_name(m, data)?;
            if data.get("sort_order").is_none_or(Json::is_null) {
                let max = next_in(tx, "home_sections", "sort_order", team.as_deref(), None, "").map_err(db(m))?;
                data.insert("sort_order".into(), json!(max + 1.0));
            }
        }
        "home_resources" => {
            let cycle = s(data, "cycle_id").map(str::to_string);
            if let Some(c) = &cycle {
                let Some(t) = cycle_team(tx, c).map_err(db(m))? else { return fail(m, "that cycle does not exist") };
                if s(data, "team_id").is_some_and(|x| x != t) {
                    return fail(m, "a cycle's links live on the cycle's team");
                }
                if !ctx.actor_id.is_empty() && !Access::for_user(tx, ctx.actor_id).map_err(db(m))?.sees(&crate::access::Scope::Teams(vec![t.clone()])) {
                    return fail(m, "you don't have access to that team");
                }
                check_cycle_edit(tx, m, Some(c))?;
                data.insert("team_id".into(), json!(t));
                if data.contains_key("document_id") && !data["document_id"].is_null() {
                    return fail(m, "a cycle's pages are attached on the page (its cycle); a cycle resource is a link");
                }
            }
            let team = s(data, "team_id").map(str::to_string);
            check_team(tx, m, team.as_deref())?;
            let doc = s(data, "document_id").map(str::to_string);
            let things: Vec<_> = THINGS.iter().filter_map(|(column, entity, name)| s(data, column).map(|id| (*column, *entity, *name, id.to_string()))).collect();
            if usize::from(doc.is_some()) + usize::from(s(data, "url").is_some()) + things.len() != 1 {
                return fail(m, "a resource is one thing: a page (document_id), an issue, a project, a view or a link (url)");
            }
            if let Some((column, entity, name, id)) = things.first() {
                if cycle.is_some() {
                    return fail(m, "a cycle resource is a link");
                }
                check_thing(tx, ctx, m, team.as_deref(), column, entity, name, id)?;
                data.remove("label");
            } else if let Some(doc) = &doc {
                let Some(page) = read_row(tx, &documents::DOCUMENTS, doc).map_err(db(m))? else { return fail(m, "that page does not exist") };
                if !ctx.actor_id.is_empty() && !documents::rights(tx, ctx.actor_id, &page).map_err(db(m))?.0 {
                    return fail(m, "that page does not exist");
                }
                if !page_belongs(tx, doc, team.as_deref()).map_err(db(m))? {
                    return fail(m, if team.is_some() { "only pages of the team, its projects and issues, and of the workspace go on a team's page" } else { "not everyone in the workspace can open that page" });
                }
                once(tx, m, team.as_deref(), "document_id", doc, "page")?;
                data.remove("label");
            } else {
                crate::store::structure::check_link(m, data, None)?;
            }
            check_section(tx, m, s(data, "section_id"), team.as_deref(), cycle.as_deref())?;
            settle_pin(tx, m, data, None, team.as_deref(), cycle.as_deref())?;
            if data.get("sort_order").is_none_or(Json::is_null) {
                let max = next_in(tx, "home_resources", "sort_order", team.as_deref(), cycle.as_deref(), "").map_err(db(m))?;
                data.insert("sort_order".into(), json!(max + 1.0));
            }
        }
        _ => return Ok(()),
    }
    data.insert("creator_id".into(), json!(ctx.actor_id));
    data.insert("created_at".into(), ts);
    Ok(())
}

fn check_team(tx: &Transaction<'_>, m: &Mutation, team: Option<&str>) -> Result<(), MutationError> {
    if let Some(t) = team {
        let n: i64 = tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1 AND deleted_at IS NULL", [t], |r| r.get(0)).map_err(db(m))?;
        if n == 0 {
            return fail(m, "that team does not exist");
        }
    }
    Ok(())
}

fn check_name(m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if let Some(v) = data.get("name") {
        match v.as_str().map(str::trim) {
            Some(n) if !n.is_empty() && n.chars().count() <= 120 => {
                let n = n.to_string();
                data.insert("name".into(), json!(n));
            }
            _ => return fail(m, "a section needs a name (up to 120 characters)"),
        }
    }
    Ok(())
}

pub(crate) fn before_update(tx: &Transaction<'_>, _ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let changes = |k: &str, data: &Map<String, Json>| data.get(k).is_some_and(|v| *v != before[k]);
    match entity.name {
        "home_sections" => {
            if changes("team_id", data) {
                return fail(m, "a section cannot move to another home");
            }
            check_name(m, data)?;
            if data.get("sort_order").is_some_and(Json::is_null) {
                data.insert("sort_order".into(), json!(0.0));
            }
        }
        "home_resources" => {
            for k in ["team_id", "cycle_id", "document_id", "issue_id", "project_id", "view_id"] {
                if changes(k, data) {
                    return fail(m, "a resource cannot move to another home or change what it points at");
                }
            }
            let team = before["team_id"].as_str();
            let cycle = before["cycle_id"].as_str();
            check_cycle_edit(tx, m, cycle)?;
            if !before["url"].is_string() {
                if data.contains_key("url") {
                    return fail(m, "only a link has a URL");
                }
                data.remove("label");
            } else {
                if data.get("url").is_some_and(Json::is_null) {
                    return fail(m, "a link needs a URL");
                }
                crate::store::structure::check_link(m, data, Some(before))?;
            }
            if changes("section_id", data) {
                check_section(tx, m, s(data, "section_id"), team, cycle)?;
            }
            settle_pin(tx, m, data, Some(before), team, cycle)?;
            if data.get("sort_order").is_some_and(Json::is_null) {
                data.insert("sort_order".into(), json!(0.0));
            }
        }
        _ => {}
    }
    Ok(())
}

// ---- pages: their cycle, their homes, and project alerts ---------------------------------------

/// A page's cycle: only a top page living in a team, on one of that team's cycles. A page that
/// leaves the team leaves its cycle. Runs after `documents::check_page` (the place is settled).
pub(crate) fn check_page_cycle(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let mut row = before.cloned().unwrap_or_else(|| json!({}));
    if let Some(o) = row.as_object_mut() {
        for (k, v) in data.iter() {
            o.insert(k.clone(), v.clone());
        }
    }
    let Some(cycle) = row["cycle_id"].as_str().filter(|c| !c.is_empty()).map(str::to_string) else { return Ok(()) };
    let team = cycle_team(tx, &cycle).map_err(db(m))?;
    let lives = if row["parent_id"].is_string() { None } else { row["team_id"].as_str().map(str::to_string) };
    let setting = data.get("cycle_id").is_some_and(|v| before.is_none_or(|b| b["cycle_id"] != *v));
    if team.is_some() && lives == team {
        if setting {
            check_cycle_edit(tx, m, Some(&cycle))?;
        }
        return Ok(());
    }
    if setting {
        return fail(m, if team.is_none() { "that cycle does not exist" } else { "a page attaches to a cycle of the team it lives in" });
    }
    // The page moved away from the cycle's team: it leaves the cycle.
    data.insert("cycle_id".into(), Json::Null);
    Ok(())
}

/// After a page write: a page that left the place that put it on a home leaves that home, and a
/// page added to a project (created there or moved in) alerts the project's followers.
pub(crate) fn after_document_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: Option<&Json>) -> rusqlite::Result<()> {
    let mid = m.mutation_id.as_deref();
    let Some(after) = read_row(tx, &documents::DOCUMENTS, &m.id)? else { return Ok(()) };
    let moved = before.is_some_and(|b| ["team_id", "project_id", "issue_id", "workspace", "parent_id", "initiative_id"].iter().any(|k| b[*k] != after[*k]));
    if moved {
        // The page and every page under it: a sub-page's home follows its top page's place.
        prune_homes(
            tx,
            ctx,
            "WITH RECURSIVE tree(id) AS (SELECT ?1 UNION SELECT d.id FROM documents d JOIN tree ON d.parent_id = tree.id) \
             SELECT h.id, h.team_id, h.document_id FROM home_resources h WHERE h.document_id IN (SELECT id FROM tree)",
            &m.id,
            None,
            mid,
        )?;
    }
    if ctx.actor_id.is_empty() {
        return Ok(());
    }
    let project = after["project_id"].as_str().filter(|p| !p.is_empty() && after["parent_id"].is_null());
    let Some(project) = project.map(str::to_string) else { return Ok(()) };
    if before.is_some_and(|b| b["project_id"].as_str() == Some(project.as_str()) && b["parent_id"].is_null()) {
        return Ok(());
    }
    let followers: Vec<String> =
        tx.prepare_cached("SELECT user_id FROM project_subscriptions WHERE project_id = ?1 ORDER BY created_at")?.query_map([&project], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let targets = [Target::Project(project.clone()), Target::Document(m.id.clone())];
    for user in followers {
        notify_about(tx, ctx, &user, "project_document", &targets, None, json!({ "title": after["title"] }), mid)?;
    }
    Ok(())
}

/// Delete the page resources `sql` lists (`id, team_id, document_id`, `?1` bound to `arg`) whose
/// page no longer belongs on that home ([`page_belongs`]), each with an op. With `moved`, only
/// pages that live there.
fn prune_homes(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, sql: &str, arg: &str, moved: Option<&Place>, mid: Option<&str>) -> rusqlite::Result<()> {
    let homes: Vec<(String, Option<String>, String)> = tx.prepare(sql)?.query_map([arg], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    for (id, team, doc) in homes {
        if let Some(moved) = moved
            && read_row(tx, &documents::DOCUMENTS, &doc)?.map(|row| documents::chain(tx, &row)).transpose()?.is_none_or(|c| Place::of(&c.top) != *moved)
        {
            continue;
        }
        if !page_belongs(tx, &doc, team.as_deref())? {
            delete_cascading(tx, ctx, &HOME_RESOURCES, &id, mid)?;
        }
    }
    Ok(())
}

/// After an update that may move pages off a team: a project that dropped teams, or an issue
/// that moved team. Their pages (and sub-pages) leave the homes of the teams they left.
pub(crate) fn after_place_change(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> rusqlite::Result<()> {
    let mid = m.mutation_id.as_deref();
    let left: Vec<String> = match entity.name {
        "projects" => {
            let Some(after) = read_row(tx, &crate::schema::PROJECTS, &m.id)? else { return Ok(()) };
            let teams = |r: &Json| -> Vec<String> { r["team_ids"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect() };
            let now = teams(&after);
            teams(before).into_iter().filter(|t| !now.contains(t)).collect()
        }
        "issues" => {
            let now: Option<String> = tx.query_row("SELECT team_id FROM issues WHERE id = ?1", [&m.id], |r| r.get(0)).optional()?;
            match before["team_id"].as_str() {
                Some(old) if now.as_deref() != Some(old) => vec![old.to_string()],
                _ => vec![],
            }
        }
        _ => return Ok(()),
    };
    let moved = if entity.name == "projects" { Place::Project(m.id.clone()) } else { Place::Issue(m.id.clone()) };
    for team in left {
        prune_homes(tx, ctx, "SELECT id, team_id, document_id FROM home_resources WHERE team_id = ?1 AND document_id IS NOT NULL AND cycle_id IS NULL", &team, Some(&moved), mid)?;
    }
    Ok(())
}

/// Whether `user` may see home rows of `team` (None: the workspace home).
pub fn sees_home(conn: &Connection, user: &str, team: Option<&str>) -> rusqlite::Result<bool> {
    let row = json!({ "team_id": team });
    let scope = Resolver::new(conn).scope("home_resources", &row)?;
    Ok(Access::for_user(conn, user)?.sees(&scope))
}
