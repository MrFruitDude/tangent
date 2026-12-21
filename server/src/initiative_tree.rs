//! Sub-initiatives, initiative labels, and what a new initiative update carries (init-advanced).
//!
//! - **Parents** (`initiative_parents`, INIT-20/21): `initiative_id` sits under `parent_id`. An
//!   initiative may have several parents. Chains are at most five
//!   levels deep, counted along the longest path through any parent, and never loop. The first
//!   parent is mirrored in `initiatives.parent_id`:
//!   - writing `parent_id` replaces the link to the previous first parent (other parents stay);
//!     clearing it removes that link, and the next remaining parent becomes the first;
//!   - creating a link to an initiative with no parent makes it the first; deleting the first
//!     parent's link moves the mirror to the earliest remaining one.
//!   A link never moves (delete it and make another). A link is seen only by people who see both
//!   initiatives (`both`, `access.rs`) and is deleted with either end. Its writer must see both
//!   ends: one they can't see answers like one that doesn't exist, and a loop or depth limit
//!   that only links hidden from them explain is refused without naming anything.
//! - **Labels** (`initiative_labels`, INIT-07): the project label-group model (project_taxonomy.rs)
//!   at workspace level: a name unique among labels (or among groups) ignoring case, a color and
//!   a description, one level of groups, a group single-choice when `exclusive` (new groups are
//!   unless they say otherwise). `initiatives.label_ids` holds labels, never groups, at most one
//!   per single-choice group. Deleting a label takes it off initiatives; deleting a group leaves
//!   its labels ungrouped. Never guests.
//! - **Changes since the last update** (`initiative_updates.changes`, INIT-24, read-only): when an
//!   update is posted, the server compares the initiative's owner, target date and status with
//!   what they were when the previous update was posted (from the op log) and stores each one
//!   that differs as `{field, from, to}`. A change undone in between is not listed; the first
//!   update lists nothing.
//! - **Lead team** (INIT-17): an initiative led by a private team is seen only by that team's
//!   members (`access.rs`), with what hangs off it (`initiative_children`). When the lead team
//!   changes, rows whose visibility changed are sent again in their new scope, and people who
//!   lose sight of a row are told to drop it.

use crate::schema::{Entity, Kind::*, OnDelete, req, ro, w};
use crate::store::{Ctx, Mutation, MutationError, fail, push_access_op, read_row, record};
use crate::access::{Access, Scope};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::collections::{HashMap, HashSet};

pub static INITIATIVE_PARENTS: Entity = Entity {
    name: "initiative_parents",
    fields: &[req("initiative_id", Text), req("parent_id", Text), w("sort_order", Real), ro("creator_id", Text), ro("created_at", Text)],
};

pub static INITIATIVE_LABELS: Entity = Entity {
    name: "initiative_labels",
    fields: &[
        req("name", Text),
        w("color", Text),
        w("description", Text),
        w("is_group", Bool),
        w("exclusive", Bool),
        w("parent_id", Text),
        ro("created_at", Text),
    ],
};

/// Deleting a label group leaves its labels, ungrouped.
pub static LABEL_DEPS: [(&Entity, &str, OnDelete); 1] = [(&INITIATIVE_LABELS, "parent_id", OnDelete::SetNull)];

/// The initiative fields a new update reports changes to, in this order.
pub const TRACKED: &[&str] = &["status", "owner_id", "target_date"];

pub use crate::initiatives::MAX_DEPTH;

const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS initiative_parents (
  id TEXT PRIMARY KEY,
  initiative_id TEXT NOT NULL REFERENCES initiatives(id) ON DELETE CASCADE,
  parent_id TEXT NOT NULL REFERENCES initiatives(id) ON DELETE CASCADE,
  sort_order REAL NOT NULL DEFAULT 0,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  UNIQUE (initiative_id, parent_id)
);
CREATE INDEX IF NOT EXISTS initiative_parents_parent ON initiative_parents(parent_id);
CREATE TABLE IF NOT EXISTS initiative_labels (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  color TEXT,
  description TEXT,
  is_group INTEGER NOT NULL DEFAULT 0,
  exclusive INTEGER NOT NULL DEFAULT 0,
  parent_id TEXT REFERENCES initiative_labels(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL
);
"#;

/// Tables and columns; runs right after `initiatives::MIGRATIONS`. A database from before
/// sub-initiatives gets a link for every `parent_id`.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let links_are_new: bool = conn.query_row("SELECT COUNT(*) = 0 FROM sqlite_master WHERE type = 'table' AND name = 'initiative_parents'", [], |r| r.get(0))?;
    conn.execute_batch(MIGRATIONS)?;
    for (table, column, decl) in [("initiatives", "deleted_at", "TEXT"), ("initiatives", "archived_at", "TEXT"), ("initiatives", "label_ids", "TEXT NOT NULL DEFAULT '[]'"), ("initiative_updates", "changes", "TEXT NOT NULL DEFAULT '[]'")] {
        let has: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| r.get(0))?;
        if has == 0 {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
        }
    }
    conn.execute_batch("CREATE INDEX IF NOT EXISTS initiative_trash ON initiatives(deleted_at) WHERE deleted_at IS NOT NULL")?;
    if links_are_new {
        conn.execute_batch(
            "INSERT OR IGNORE INTO initiative_parents (id, initiative_id, parent_id, sort_order, creator_id, created_at) \
             SELECT lower(hex(randomblob(16))), id, parent_id, 0, NULL, updated_at FROM initiatives WHERE parent_id IS NOT NULL",
        )?;
    }
    Ok(())
}

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

fn s<'a>(data: &'a Map<String, Json>, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Json::as_str)
}

fn flag(v: Option<&Json>) -> bool {
    matches!(v, Some(Json::Bool(true))) || v.and_then(Json::as_i64) == Some(1)
}

fn merged<'a>(data: &'a Map<String, Json>, before: Option<&'a Json>, key: &str) -> Option<&'a Json> {
    match data.get(key) {
        Some(v) => Some(v),
        None => before.and_then(|b| b.get(key)),
    }
}

fn ids_of(v: Option<&Json>) -> Vec<String> {
    match v {
        Some(Json::Array(a)) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
        Some(Json::String(t)) => serde_json::from_str::<Vec<String>>(t).unwrap_or_default(),
        _ => vec![],
    }
}

// ---- nesting -----------------------------------------------------------------------------------

/// The parent links as child → parents and parent → children. With `seen`, only the links whose
/// two ends it holds: the structure one person can see.
#[derive(Default)]
struct Graph {
    up: HashMap<String, Vec<String>>,
    down: HashMap<String, Vec<String>>,
}

impl Graph {
    fn load(tx: &Connection, seen: Option<&HashSet<String>>) -> rusqlite::Result<Self> {
        let mut g = Graph::default();
        let mut stmt = tx.prepare("SELECT initiative_id, parent_id FROM initiative_parents")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (child, parent) = row?;
            if seen.is_some_and(|s| !s.contains(&child) || !s.contains(&parent)) {
                continue;
            }
            g.up.entry(child.clone()).or_default().push(parent.clone());
            g.down.entry(parent).or_default().push(child);
        }
        Ok(g)
    }

    /// Levels from `node` along `edges`, `node` counting as `lvl` (the longest path). `skip`
    /// leaves one (child, parent) link out: the one a `parent_id` write is about to replace.
    fn longest(edges: &HashMap<String, Vec<String>>, node: &str, lvl: usize, skip: Option<(&str, &str)>) -> usize {
        if lvl > MAX_DEPTH + 1 {
            return lvl;
        }
        edges
            .get(node)
            .into_iter()
            .flatten()
            .filter(|next| skip != Some((node, next.as_str())))
            .map(|next| Self::longest(edges, next, lvl + 1, skip))
            .max()
            .unwrap_or(lvl)
    }

    /// Whether `other` is `id` or sits somewhere below it.
    fn is_below(&self, id: &str, other: &str) -> bool {
        let mut stack = vec![(id.to_string(), 0)];
        while let Some((node, lvl)) = stack.pop() {
            if node == other {
                return true;
            }
            if lvl <= MAX_DEPTH + 1 {
                stack.extend(self.down.get(&node).into_iter().flatten().map(|c| (c.clone(), lvl + 1)));
            }
        }
        false
    }

    /// Why `child` may not go under `parent` in this graph, if it may not.
    fn problem(&self, child: &str, parent: &str, replacing: Option<&str>) -> Option<String> {
        if self.is_below(child, parent) {
            return Some("that parent would put the initiative inside itself".into());
        }
        let up = Self::longest(&self.up, parent, 1, replacing.map(|r| (child, r)));
        let down = Self::longest(&self.down, child, 1, None);
        (up + down > MAX_DEPTH).then(|| format!("initiatives nest at most {MAX_DEPTH} levels deep"))
    }
}

fn link_exists(tx: &Connection, child: &str, parent: &str) -> rusqlite::Result<bool> {
    tx.query_row("SELECT COUNT(*) > 0 FROM initiative_parents WHERE initiative_id = ?1 AND parent_id = ?2", params![child, parent], |r| r.get(0))
}

/// Who is writing: `None` for the server itself, which sees everything.
fn writer(tx: &Connection, actor: &str) -> rusqlite::Result<Option<Access>> {
    if actor.is_empty() { Ok(None) } else { Access::for_user(tx, actor).map(Some) }
}

/// Whether initiative `id` exists and `access` sees it.
fn sees_initiative(tx: &Connection, access: Option<&Access>, id: &str) -> rusqlite::Result<bool> {
    let lead: Option<Option<String>> = tx.query_row("SELECT lead_team_id FROM initiatives WHERE id = ?1", [id], |r| r.get(0)).optional()?;
    match (lead, access) {
        (None, _) => Ok(false),
        (Some(_), None) => Ok(true),
        (Some(lead), Some(a)) => Ok(a.sees(&lead_scope(tx, lead.as_deref())?)),
    }
}

/// The initiatives `access` sees, or `None` when it sees them all.
fn seen_initiatives(tx: &Connection, access: Option<&Access>) -> rusqlite::Result<Option<HashSet<String>>> {
    let Some(a) = access.filter(|a| !a.sees_all()) else { return Ok(None) };
    let all: Vec<(String, Option<String>)> =
        tx.prepare("SELECT id, lead_team_id FROM initiatives")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let mut out = HashSet::new();
    for (id, lead) in all {
        if a.sees(&lead_scope(tx, lead.as_deref())?) {
            out.insert(id);
        }
    }
    Ok(Some(out))
}

fn hidden_parent(m: &Mutation, parent: &str) -> Result<(), MutationError> {
    fail(m, format!("initiative '{parent}' does not exist"))
}

/// Whether `child` may go under `parent`: the writer sees the parent (one they don't see reads
/// as one that doesn't exist), no loop, and the longest chain through the new link stays within
/// five levels. A loop or depth that only links the writer can't see explain is refused without
/// saying which, so the refusal names nothing hidden. `replacing`: the child's current first
/// parent, whose link a `parent_id` write removes.
pub(crate) fn check_parent(tx: &Connection, m: &Mutation, actor: &str, child: &str, parent: &str, replacing: Option<&str>) -> Result<(), MutationError> {
    if child == parent {
        return fail(m, "an initiative cannot be its own parent");
    }
    let access = writer(tx, actor).map_err(db(m))?;
    if !sees_initiative(tx, access.as_ref(), parent).map_err(db(m))? {
        return hidden_parent(m, parent);
    }
    let Some(problem) = Graph::load(tx, None).map_err(db(m))?.problem(child, parent, replacing) else { return Ok(()) };
    let explained = match seen_initiatives(tx, access.as_ref()).map_err(db(m))? {
        None => Some(problem),
        Some(seen) => Graph::load(tx, Some(&seen)).map_err(db(m))?.problem(child, parent, replacing),
    };
    fail(m, explained.unwrap_or_else(|| format!("initiative '{parent}' can't be a parent of this one")))
}

/// A parent link's two ends, before the scope check (`access::check_write`): an end the writer
/// can't see is refused as one that doesn't exist, and a link never moves.
pub(crate) fn check_link_sight(tx: &Connection, access: &Access, m: &Mutation, before: Option<&Json>, data: &Map<String, Json>) -> Result<(), MutationError> {
    match m.kind.as_str() {
        "create" => {
            for key in ["initiative_id", "parent_id"] {
                if let Some(id) = s(data, key)
                    && !sees_initiative(tx, Some(access), id).map_err(db(m))?
                {
                    let exists: bool = tx.query_row("SELECT COUNT(*) > 0 FROM initiatives WHERE id = ?1", [id], |r| r.get(0)).map_err(db(m))?;
                    if exists {
                        return hidden_parent(m, id);
                    }
                }
            }
            Ok(())
        }
        "update" => {
            if let Some(b) = before {
                for k in ["initiative_id", "parent_id"] {
                    if data.contains_key(k) && data[k] != b[k] {
                        return fail(m, "a parent link cannot move; remove it and add another");
                    }
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The earliest remaining parent of `child`.
fn first_parent(tx: &Connection, child: &str) -> rusqlite::Result<Option<String>> {
    tx.query_row("SELECT parent_id FROM initiative_parents WHERE initiative_id = ?1 ORDER BY created_at, rowid LIMIT 1", [child], |r| r.get(0)).optional()
}

fn set_mirror(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, child: &str, parent: Option<&str>, mid: Option<&str>) -> rusqlite::Result<()> {
    let current: Option<Option<String>> = tx.query_row("SELECT parent_id FROM initiatives WHERE id = ?1", [child], |r| r.get(0)).optional()?;
    let Some(current) = current else { return Ok(()) };
    if current.as_deref() == parent {
        return Ok(());
    }
    tx.execute("UPDATE initiatives SET parent_id = ?2 WHERE id = ?1", params![child, parent])?;
    record(tx, ctx, &crate::initiatives::INITIATIVES, child, mid)
}

fn insert_link(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, child: &str, parent: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    if link_exists(tx, child, parent)? {
        return Ok(());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let order: f64 = tx.query_row("SELECT COALESCE(MAX(sort_order), 0) + 1 FROM initiative_parents WHERE parent_id = ?1", [parent], |r| r.get(0))?;
    tx.execute(
        "INSERT INTO initiative_parents (id, initiative_id, parent_id, sort_order, creator_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, child, parent, order, (!ctx.actor_id.is_empty()).then_some(ctx.actor_id), ctx.ts],
    )?;
    record(tx, ctx, &INITIATIVE_PARENTS, &id, mid)
}

fn remove_link(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, child: &str, parent: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let id: Option<String> =
        tx.query_row("SELECT id FROM initiative_parents WHERE initiative_id = ?1 AND parent_id = ?2", params![child, parent], |r| r.get(0)).optional()?;
    if let Some(id) = id {
        tx.execute("DELETE FROM initiative_parents WHERE id = ?1", [&id])?;
        record(tx, ctx, &INITIATIVE_PARENTS, &id, mid)?;
    }
    Ok(())
}

/// `initiatives.parent_id` on create (`before` None) and update, before it is written.
pub(crate) fn check_parent_field(tx: &Transaction<'_>, m: &Mutation, actor: &str, data: &Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let Some(parent) = s(data, "parent_id") else { return Ok(()) };
    let old = before.and_then(|b| b["parent_id"].as_str());
    if old == Some(parent) {
        return Ok(());
    }
    if parent != m.id && !sees_initiative(tx, writer(tx, actor).map_err(db(m))?.as_ref(), parent).map_err(db(m))? {
        return hidden_parent(m, parent);
    }
    if link_exists(tx, &m.id, parent).map_err(db(m))? {
        return Ok(()); // already one of its parents: only the mirror moves
    }
    check_parent(tx, m, actor, &m.id, parent, old)
}

// ---- labels ------------------------------------------------------------------------------------

struct ILabel {
    name: String,
    parent: Option<String>,
    group: bool,
    exclusive: bool,
}

fn ilabel(conn: &Connection, id: &str) -> rusqlite::Result<Option<ILabel>> {
    conn.query_row("SELECT name, parent_id, is_group, exclusive FROM initiative_labels WHERE id = ?1", [id], |r| {
        Ok(ILabel { name: r.get(0)?, parent: r.get(1)?, group: r.get::<_, i64>(2)? != 0, exclusive: r.get::<_, i64>(3)? != 0 })
    })
    .optional()
}

fn label_before_write(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    for f in ["is_group", "exclusive"] {
        if let Some(v) = data.get(f) {
            let v = flag(Some(v));
            data.insert(f.into(), json!(v));
        } else if before.is_none() {
            let default = f == "exclusive" && flag(data.get("is_group"));
            data.insert(f.into(), json!(default));
        }
    }
    if let Some(name) = s(data, "name") {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            return fail(m, "an initiative label needs a name");
        }
        if name.chars().count() > 60 {
            return fail(m, "initiative label names are at most 60 characters");
        }
        data.insert("name".into(), json!(name));
    }
    if let Some(d) = s(data, "description").map(str::trim) {
        let d = if d.is_empty() { Json::Null } else { json!(d.chars().take(500).collect::<String>()) };
        data.insert("description".into(), d);
    }
    let name = merged(data, before, "name").and_then(Json::as_str).unwrap_or_default().to_string();
    let group = flag(merged(data, before, "is_group"));
    let clash: bool = tx
        .query_row(
            "SELECT COUNT(*) > 0 FROM initiative_labels WHERE id != ?1 AND lower(name) = lower(?2) AND is_group = ?3",
            params![m.id, name, group],
            |r| r.get(0),
        )
        .map_err(db(m))?;
    if clash {
        return fail(m, format!("an initiative {} named \"{name}\" already exists", if group { "label group" } else { "label" }));
    }
    if flag(merged(data, before, "exclusive")) && !group {
        return fail(m, "only a label group can be single-choice");
    }
    if let Some(b) = before
        && group != flag(b.get("is_group"))
    {
        return fail(m, "a label cannot turn into a group, or a group into a label");
    }
    let parent = merged(data, before, "parent_id").and_then(Json::as_str).map(str::to_string);
    if let Some(p) = &parent {
        if group {
            return fail(m, "label groups cannot be nested");
        }
        let Some(g) = ilabel(tx, p).map_err(db(m))? else { return fail(m, format!("initiative label '{p}' does not exist")) };
        if !g.group {
            return fail(m, format!("\"{}\" is not a label group", g.name));
        }
    }
    // A label moving into a single-choice group, or a group turning single-choice, must not leave
    // an initiative with two of its labels.
    let exclusive_group = match (&parent, group) {
        (_, true) if flag(merged(data, before, "exclusive")) => Some(m.id.clone()),
        (Some(p), false) if ilabel(tx, p).map_err(db(m))?.is_some_and(|g| g.exclusive) => Some(p.clone()),
        _ => None,
    };
    if let Some(g) = exclusive_group {
        let mut members: Vec<String> =
            tx.prepare("SELECT id FROM initiative_labels WHERE parent_id = ?1").map_err(db(m))?.query_map([&g], |r| r.get(0)).map_err(db(m))?.collect::<Result<_, _>>().map_err(db(m))?;
        if !group && !members.contains(&m.id) {
            members.push(m.id.clone());
        }
        let n: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM initiatives i WHERE (SELECT COUNT(*) FROM json_each(i.label_ids) j WHERE j.value IN (SELECT value FROM json_each(?1))) > 1",
                [serde_json::to_string(&members).unwrap_or_default()],
                |r| r.get(0),
            )
            .map_err(db(m))?;
        if n > 0 {
            return fail(m, format!("{n} initiative{} would carry more than one label of a single-choice group", if n == 1 { "" } else { "s" }));
        }
    }
    Ok(())
}

/// An initiative's final `label_ids`: labels that exist, never groups, one per single-choice group.
pub(crate) fn check_labels(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let Some(v) = data.get("label_ids") else { return Ok(()) };
    if v.is_null() {
        data.insert("label_ids".into(), json!([]));
        return Ok(());
    }
    let ids = ids_of(Some(v));
    let mut keep: Vec<String> = vec![];
    let mut picked: Vec<(String, String)> = vec![];
    for id in &ids {
        let Some(l) = ilabel(tx, id).map_err(db(m))? else { return fail(m, format!("initiative label '{id}' does not exist")) };
        if l.group {
            return fail(m, format!("\"{}\" is a label group; pick one of its labels", l.name));
        }
        if let Some(p) = &l.parent
            && let Some(g) = ilabel(tx, p).map_err(db(m))?.filter(|g| g.exclusive)
        {
            if let Some((_, other)) = picked.iter().find(|(gid, _)| gid == p) {
                return fail(m, format!("\"{}\" allows one label per initiative (\"{other}\" and \"{}\")", g.name, l.name));
            }
            picked.push((p.clone(), l.name.clone()));
        }
        if !keep.contains(id) {
            keep.push(id.clone());
        }
    }
    data.insert("label_ids".into(), json!(keep));
    Ok(())
}

// ---- hooks -------------------------------------------------------------------------------------

pub(crate) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match entity.name {
        "initiative_parents" => {
            let child = s(data, "initiative_id").unwrap_or_default().to_string();
            let parent = s(data, "parent_id").unwrap_or_default().to_string();
            let exists: bool = tx.query_row("SELECT COUNT(*) > 0 FROM initiatives WHERE id = ?1", [&child], |r| r.get(0)).map_err(db(m))?;
            if !exists {
                return fail(m, format!("initiative '{child}' does not exist"));
            }
            if link_exists(tx, &child, &parent).map_err(db(m))? {
                return fail(m, "that initiative is already a parent of this one");
            }
            check_parent(tx, m, ctx.actor_id, &child, &parent, None)?;
            if data.get("sort_order").is_none_or(Json::is_null) {
                let max: f64 = tx.query_row("SELECT COALESCE(MAX(sort_order), 0) FROM initiative_parents WHERE parent_id = ?1", [&parent], |r| r.get(0)).map_err(db(m))?;
                data.insert("sort_order".into(), json!(max + 1.0));
            }
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), json!(ctx.ts));
        }
        "initiative_labels" => {
            label_before_write(tx, m, data, None)?;
            data.insert("created_at".into(), json!(ctx.ts));
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn before_update(tx: &Transaction<'_>, _ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match entity.name {
        "initiative_parents" => {
            for k in ["initiative_id", "parent_id"] {
                if data.contains_key(k) && data[k] != before[k] {
                    return fail(m, "a parent link cannot move; remove it and add another");
                }
            }
            Ok(())
        }
        "initiative_labels" => label_before_write(tx, m, data, Some(before)),
        _ => Ok(()),
    }
}

/// After a write to any entity (called from `initiatives::after_write`).
pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> rusqlite::Result<()> {
    let mid = m.mutation_id.as_deref();
    match entity.name {
        "initiative_parents" if before.is_none() => {
            let Some(row) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let (child, parent) = (row["initiative_id"].as_str().unwrap_or_default(), row["parent_id"].as_str().unwrap_or_default());
            let mirror: Option<Option<String>> = tx.query_row("SELECT parent_id FROM initiatives WHERE id = ?1", [child], |r| r.get(0)).optional()?;
            if mirror == Some(None) {
                set_mirror(tx, ctx, child, Some(parent), mid)?;
            }
        }
        "initiatives" => {
            let Some(after) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let old = before.and_then(|b| b["parent_id"].as_str()).map(str::to_string);
            let new = after["parent_id"].as_str().map(str::to_string);
            if old != new {
                if let Some(o) = &old {
                    remove_link(tx, ctx, &m.id, o, mid)?;
                }
                match &new {
                    Some(n) => insert_link(tx, ctx, &m.id, n, mid)?,
                    // Cleared: the next remaining parent becomes the first.
                    None => {
                        let next = first_parent(tx, &m.id)?;
                        set_mirror(tx, ctx, &m.id, next.as_deref(), mid)?;
                    }
                }
            }
            if let Some(b) = before
                && b["lead_team_id"] != after["lead_team_id"]
            {
                drop_for_outsiders(tx, ctx, &m.id, b, &after)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// After a delete of any entity (called from `initiatives::after_delete`).
pub(crate) fn after_delete(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> rusqlite::Result<()> {
    let mid = m.mutation_id.as_deref();
    match entity.name {
        "initiative_parents" => {
            let (child, parent) = (before["initiative_id"].as_str().unwrap_or_default(), before["parent_id"].as_str().unwrap_or_default());
            let mirror: Option<Option<String>> = tx.query_row("SELECT parent_id FROM initiatives WHERE id = ?1", [child], |r| r.get(0)).optional()?;
            if mirror.flatten().as_deref() == Some(parent) {
                let next = first_parent(tx, child)?;
                set_mirror(tx, ctx, child, next.as_deref(), mid)?;
            }
        }
        "initiatives" => {
            // Children of the deleted initiative lost their first parent (SET NULL); one that has
            // another parent takes it.
            let orphans: Vec<String> = tx
                .prepare("SELECT DISTINCT i.id FROM initiatives i JOIN initiative_parents ip ON ip.initiative_id = i.id WHERE i.parent_id IS NULL")?
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for child in orphans {
                let next = first_parent(tx, &child)?;
                set_mirror(tx, ctx, &child, next.as_deref(), mid)?;
            }
        }
        "initiative_labels" => {
            let carriers: Vec<(String, String)> = tx
                .prepare("SELECT id, label_ids FROM initiatives WHERE EXISTS (SELECT 1 FROM json_each(initiatives.label_ids) WHERE value = ?1)")?
                .query_map([&m.id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            for (id, labels) in carriers {
                let kept: Vec<String> = serde_json::from_str::<Vec<String>>(&labels).unwrap_or_default().into_iter().filter(|l| *l != m.id).collect();
                tx.execute("UPDATE initiatives SET label_ids = ?2 WHERE id = ?1", params![id, serde_json::to_string(&kept).unwrap_or_default()])?;
                record(tx, ctx, &crate::initiatives::INITIATIVES, &id, mid)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The rows that hang off initiative `id` and follow its visibility, parents before children:
/// its updates, its parent links either way, view tabs, resource links, project links, comments
/// on it and on its updates, reactions on those updates and comments, and those comments'
/// thread subscriptions.
fn initiative_children(conn: &Connection, id: &str) -> rusqlite::Result<Vec<(&'static Entity, String)>> {
    const UPDATES: &str = "SELECT id FROM initiative_updates WHERE initiative_id = ?1";
    let comments = format!("SELECT id FROM comments WHERE initiative_id = ?1 OR initiative_update_id IN ({UPDATES})");
    let mut out = vec![];
    for (entity, sql) in [
        (&crate::initiatives::INITIATIVE_UPDATES, UPDATES.to_string()),
        (&INITIATIVE_PARENTS, "SELECT id FROM initiative_parents WHERE initiative_id = ?1 OR parent_id = ?1".into()),
        (&crate::schema::VIEWS, "SELECT id FROM views WHERE initiative_id = ?1".into()),
        (&crate::schema::PROJECT_LINKS, "SELECT id FROM project_links WHERE initiative_id = ?1".into()),
        (&crate::initiatives::INITIATIVE_PROJECTS, "SELECT id FROM initiative_projects WHERE initiative_id = ?1".into()),
        (&crate::schema::COMMENTS, format!("{comments} ORDER BY created_at, rowid")),
        (&crate::schema::REACTIONS, format!("SELECT id FROM reactions WHERE initiative_update_id IN ({UPDATES}) OR comment_id IN ({comments})")),
        (&crate::schema::THREAD_SUBSCRIPTIONS, format!("SELECT id FROM thread_subscriptions WHERE comment_id IN ({comments})")),
    ] {
        let ids: Vec<String> = conn.prepare(&sql)?.query_map([id], |r| r.get(0))?.collect::<Result<_, _>>()?;
        out.extend(ids.into_iter().map(|i| (entity, i)));
    }
    Ok(out)
}

/// Each child row with its scope as the database stands now.
fn child_scopes(conn: &Connection, children: &[(&'static Entity, String)]) -> rusqlite::Result<Vec<Option<(Json, Scope)>>> {
    let mut r = crate::access::Resolver::new(conn);
    children
        .iter()
        .map(|(entity, id)| match read_row(conn, entity, id)? {
            Some(row) => {
                let scope = r.scope(entity.name, &row)?;
                Ok(Some((row, scope)))
            }
            None => Ok(None),
        })
        .collect()
}

/// The lead team changed: everyone who saw the initiative, or one of the rows hanging off it,
/// and no longer does is told to drop it; rows whose visibility changed get an op in their new
/// scope, so people who see them now receive them, and later changes and deletes reach them
/// (the initiative's own op reaches its new audience through its new scope).
fn drop_for_outsiders(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, id: &str, before: &Json, after: &Json) -> rusqlite::Result<()> {
    let was = lead_scope(tx, before["lead_team_id"].as_str())?;
    let now = lead_scope(tx, after["lead_team_id"].as_str())?;
    if was == now {
        return Ok(());
    }
    // Initiatives under this one: who may read their `parent_id` changed (`Access::redact`).
    rerecord_children(tx, ctx, id, None)?;
    let children = initiative_children(tx, id)?;
    // The rows' scopes as they were: the old lead team put back for a moment, then undone.
    tx.execute_batch("SAVEPOINT initiative_lead_before")?;
    let old = tx
        .execute("UPDATE initiatives SET lead_team_id = ?2 WHERE id = ?1", params![id, before["lead_team_id"].as_str()])
        .and_then(|_| child_scopes(tx, &children));
    tx.execute_batch("ROLLBACK TO initiative_lead_before; RELEASE initiative_lead_before")?;
    let old = old?;
    let new = child_scopes(tx, &children)?;
    for ((entity, child), (o, n)) in children.iter().zip(old.iter().zip(&new)) {
        if let (Some((_, o)), Some((_, n))) = (o, n)
            && o != n
        {
            record(tx, ctx, entity, child, None)?;
        }
    }
    for user in crate::access::people(tx)? {
        let access = crate::access::Access::for_user(tx, &user)?;
        let mine = |row: &Json, entity: &Entity| crate::store::audience_of(entity.name, row).is_none_or(|a| a == user);
        // Children first, then the initiative.
        for ((entity, child), (o, n)) in children.iter().zip(old.iter().zip(&new)).rev() {
            let (Some((row, o)), Some((_, n))) = (o, n) else { continue };
            if mine(row, entity) && access.sees(o) && !access.sees(n) {
                push_access_op(tx, ctx, entity, child, None, &user)?;
            }
        }
        if access.sees(&was) && !access.sees(&now) {
            push_access_op(tx, ctx, &crate::initiatives::INITIATIVES, id, None, &user)?;
        }
    }
    Ok(())
}

/// Record again the initiatives whose first parent is `parent`, so every reader gets their
/// `parent_id` as they may now read it (hidden while the parent is out of their sight).
fn rerecord_children(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, parent: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let kids: Vec<String> = tx.prepare_cached("SELECT id FROM initiatives WHERE parent_id = ?1 ORDER BY created_at, rowid")?.query_map([parent], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for kid in kids {
        record(tx, ctx, &crate::initiatives::INITIATIVES, &kid, mid)?;
    }
    Ok(())
}

/// A team turned private or public: the initiatives under the ones it leads are recorded again
/// (`access::after_write`), so their `parent_id` reaches each reader as they may read it.
pub(crate) fn rerecord_children_of_led(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let led: Vec<String> = tx.prepare_cached("SELECT id FROM initiatives WHERE lead_team_id = ?1")?.query_map([team], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in led {
        rerecord_children(tx, ctx, &id, mid)?;
    }
    Ok(())
}

/// The scope of a row tied to two initiatives (a parent link): only people who see both.
pub fn both(a: Scope, b: Scope) -> Scope {
    match (a, b) {
        (Scope::Members(mut x), Scope::Members(y)) => {
            for t in y {
                if !x.contains(&t) {
                    x.push(t);
                }
            }
            if x.len() == 1 { Scope::Members(x) } else { Scope::MembersOfAll(x) }
        }
        (Scope::Members(x), _) | (_, Scope::Members(x)) => Scope::Members(x),
        (a, _) => a,
    }
}

// ---- changes since the last update ------------------------------------------------------------

/// The tracked fields of `initiative` that changed since its previous update was posted, as
/// `[{field, from, to}]` (empty for the first update).
pub(crate) fn changes_since_last_update(tx: &Connection, initiative: &str) -> rusqlite::Result<Json> {
    // The op that created the newest existing update marks "then".
    let then: Option<i64> = tx
        .query_row(
            "SELECT MIN(o.seq) FROM ops o WHERE o.entity = 'initiative_updates' AND o.entity_id = \
             (SELECT id FROM initiative_updates WHERE initiative_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1)",
            [initiative],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let Some(then) = then else { return Ok(json!([])) };
    let old: Option<String> = tx
        .query_row(
            "SELECT data FROM ops WHERE entity = 'initiatives' AND entity_id = ?1 AND seq < ?2 AND data IS NOT NULL AND audience IS NULL ORDER BY seq DESC LIMIT 1",
            params![initiative, then],
            |r| r.get(0),
        )
        .optional()?;
    let Some(old) = old.and_then(|o| serde_json::from_str::<Json>(&o).ok()) else { return Ok(json!([])) };
    let Some(now) = read_row(tx, &crate::initiatives::INITIATIVES, initiative)? else { return Ok(json!([])) };
    let mut out = vec![];
    for f in TRACKED {
        let (a, b) = (old.get(*f).cloned().unwrap_or(Json::Null), now.get(*f).cloned().unwrap_or(Json::Null));
        if a != b {
            out.push(json!({ "field": f, "from": a, "to": b }));
        }
    }
    Ok(Json::Array(out))
}

/// The scope of rows hanging off an initiative (`access.rs`): everyone but guests, or only the
/// lead team's members when a private team leads it.
pub fn scope_of(conn: &Connection, initiative: Option<&str>) -> rusqlite::Result<crate::access::Scope> {
    let Some(id) = initiative else { return Ok(crate::access::Scope::NonGuest) };
    let lead: Option<Option<String>> = conn.query_row("SELECT lead_team_id FROM initiatives WHERE id = ?1", [id], |r| r.get(0)).optional()?;
    lead_scope(conn, lead.flatten().as_deref())
}

/// The scope an initiative led by `team` has.
pub fn lead_scope(conn: &Connection, team: Option<&str>) -> rusqlite::Result<crate::access::Scope> {
    let private: bool = match team {
        Some(t) => conn.query_row("SELECT private = 1 AND deleted_at IS NULL FROM teams WHERE id = ?1", [t], |r| r.get(0)).optional()?.unwrap_or(false),
        None => false,
    };
    Ok(match team {
        Some(t) if private => crate::access::Scope::Members(vec![t.to_string()]),
        _ => crate::access::Scope::NonGuest,
    })
}
