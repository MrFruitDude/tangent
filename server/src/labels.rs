//! Issue labels: names, scopes, groups, archiving, merging and where labels may be applied.
//! A child module of `store` (declared there), like `structure`, so it shares its helpers.
//!
//! - A label belongs to the workspace (`team_id` null) or to one team. Names are unique within
//!   a scope, ignoring case; a team label cannot share a name with a workspace label, but teams
//!   may each have their own "Bug" (clients treat those as one in filters).
//! - Built-in property names (`RESERVED`) cannot be label names, and names cannot hold "/",
//!   which the pickers read as Group/Name.
//! - A group (`is_group`) holds labels one level deep (`parent_id`), at most `GROUP_LIMIT`, in
//!   its own scope. A group is never applied to an issue itself. An `exclusive` group allows
//!   one of its labels per issue.
//! - Converting a label that issues carry into a group moves those issues to a new label of
//!   the same name inside the group.
//! - `team_id` changes move a label between the workspace and a team (a group moves with its
//!   labels); a label cannot move into a team while other teams' issues carry it.
//! - `archived_at` retires a label: it stays on issues and in views, but cannot be newly applied.
//! - `{"merge_into": id}` moves every issue to another label and deletes this one.
//! - Intake-address presets name labels; renames, merges and deletes keep those names right, and
//!   a label cannot move out of reach of an address that presets it.
//! - `label_usage` (server-side, not synced) remembers when a label was last applied in each
//!   team, for the settings page's "last used" (`GET /api/labels/usage`).

use super::{Ctx, Mutation, MutationError, delete_cascading, fail, friendly_db_error, merged, normalize_ts, push_access_op, read_row, record, str_field};
use crate::access::{Access, Resolver};
use crate::schema;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

/// Names that collide with built-in issue properties (compared ignoring case).
pub const RESERVED: &[&str] = &[
    "status", "priority", "estimate", "assignee", "creator", "project", "cycle", "milestone", "team", "title",
    "description", "due date", "label", "labels", "no label", "parent", "sub-issue", "sub-issues", "created",
    "updated", "completed", "canceled", "archived", "subscriber",
];

/// Labels one group may hold.
pub const GROUP_LIMIT: i64 = 250;
/// Longest label name, in characters.
pub const NAME_MAX: usize = 60;

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

fn flag(v: Option<&Json>) -> bool {
    v.is_some_and(|v| v.as_bool().unwrap_or_else(|| v.as_i64() == Some(1)))
}

fn ids_of(v: &Json) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect()
}

/// The server-side table behind "last used". Created on open; returns whether it was new.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<bool> {
    let existed: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'label_usage'", [], |r| r.get(0))?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS label_usage (
           label_id TEXT NOT NULL REFERENCES labels(id) ON DELETE CASCADE,
           team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
           last_applied_at TEXT NOT NULL,
           PRIMARY KEY (label_id, team_id)
         );",
    )?;
    Ok(existed == 0)
}

/// Older databases: labels get a `created_at` (their first op, else now), and when the usage
/// table is new it starts from the issues that carry each label (their latest `updated_at`,
/// the closest the database can tell without a record of when the label was added).
pub(crate) fn backfill(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, usage_is_new: bool) -> rusqlite::Result<()> {
    let ids: Vec<String> = tx.prepare("SELECT id FROM labels WHERE created_at IS NULL")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in ids {
        tx.execute(
            "UPDATE labels SET created_at = COALESCE((SELECT MIN(created_at) FROM ops WHERE entity = 'labels' AND entity_id = ?1), ?2) WHERE id = ?1",
            params![id, ctx.ts],
        )?;
        record(tx, ctx, &schema::LABELS, &id, None)?;
    }
    if usage_is_new {
        tx.execute(
            "INSERT OR IGNORE INTO label_usage (label_id, team_id, last_applied_at)
             SELECT j.value, i.team_id, MAX(i.updated_at) FROM issues i, json_each(i.label_ids) j
             WHERE j.value IN (SELECT id FROM labels) GROUP BY j.value, i.team_id",
            [],
        )?;
    }
    Ok(())
}

struct Row {
    id: String,
    team: Option<String>,
    name: String,
    parent: Option<String>,
    group: bool,
    exclusive: bool,
    archived: bool,
}

fn label(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<Option<Row>> {
    tx.query_row("SELECT id, team_id, name, parent_id, is_group, exclusive, archived_at FROM labels WHERE id = ?1", [id], |r| {
        Ok(Row {
            id: r.get(0)?,
            team: r.get(1)?,
            name: r.get(2)?,
            parent: r.get(3)?,
            group: r.get::<_, i64>(4)? != 0,
            exclusive: r.get::<_, i64>(5)? != 0,
            archived: r.get::<_, Option<String>>(6)?.is_some(),
        })
    })
    .optional()
}

fn children(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<Vec<String>> {
    tx.prepare("SELECT id FROM labels WHERE parent_id = ?1 ORDER BY name")?.query_map([id], |r| r.get(0))?.collect()
}

/// Issues (id, team, label ids) that carry any of `ids`.
fn issues_with(tx: &Transaction<'_>, ids: &[String]) -> rusqlite::Result<Vec<(String, String, Vec<String>)>> {
    let mut out = vec![];
    let mut stmt = tx.prepare("SELECT id, team_id, label_ids FROM issues WHERE EXISTS (SELECT 1 FROM json_each(issues.label_ids) WHERE value = ?1)")?;
    for id in ids {
        for row in stmt.query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))? {
            let (i, t, l) = row?;
            if !out.iter().any(|(o, _, _): &(String, String, Vec<String>)| *o == i) {
                out.push((i, t, serde_json::from_str::<Json>(&l).map(|v| ids_of(&v)).unwrap_or_default()));
            }
        }
    }
    Ok(out)
}

fn check_name(m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let Some(name) = str_field(data, "name") else { return Ok(()) };
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return fail(m, "a label needs a name");
    }
    if name.chars().count() > NAME_MAX {
        return fail(m, format!("label names are at most {NAME_MAX} characters"));
    }
    if name.contains('/') {
        return fail(m, "label names cannot contain \"/\" (Group/Name creates a label in a group)");
    }
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(&name)) {
        return fail(m, format!("\"{name}\" is a built-in property; choose another label name"));
    }
    data.insert("name".into(), json!(name));
    Ok(())
}

/// The name must be free in the label's scope: among the team's labels and the workspace's
/// for a team label, among the workspace's for a workspace label. Groups and labels are
/// counted separately, so a group and the label it was converted from can share a name.
fn check_unique(tx: &Transaction<'_>, m: &Mutation, id: &str, name: &str, team: Option<&str>, group: bool) -> Result<(), MutationError> {
    let clash: Option<Option<String>> = tx
        .query_row(
            "SELECT team_id FROM labels WHERE id != ?1 AND lower(name) = lower(?2) AND is_group = ?3 AND (team_id IS NULL OR team_id = ?4) LIMIT 1",
            params![id, name, group, team],
            |r| r.get(0),
        )
        .optional()
        .map_err(db(m))?;
    match clash {
        None => Ok(()),
        Some(None) => fail(m, format!("a workspace {} named \"{name}\" already exists", if group { "label group" } else { "label" })),
        Some(Some(_)) => fail(m, format!("this team already has a {} named \"{name}\"", if group { "label group" } else { "label" })),
    }
}

pub(super) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if data.contains_key("merge_into") {
        return fail(m, "merge_into merges an existing label; it cannot be used on create");
    }
    check_name(m, data)?;
    for f in ["is_group", "exclusive"] {
        let v = flag(data.get(f));
        data.insert(f.into(), json!(v));
    }
    if data.get("archived_at").is_some_and(|v| !v.is_null()) {
        return fail(m, "a new label cannot start archived");
    }
    clean_description(data);
    check_shape(tx, m, &m.id, data, None)?;
    data.insert("created_at".into(), json!(ctx.ts));
    Ok(())
}

fn clean_description(data: &mut Map<String, Json>) {
    if let Some(d) = str_field(data, "description").map(str::trim) {
        let d = if d.is_empty() { Json::Null } else { json!(d.chars().take(500).collect::<String>()) };
        data.insert("description".into(), d);
    }
}

/// Name, group and parent rules on the row as it will be after this write.
fn check_shape(tx: &Transaction<'_>, m: &Mutation, id: &str, data: &Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let team = merged(data, before, "team_id").and_then(Json::as_str).map(str::to_string);
    let name = merged(data, before, "name").and_then(Json::as_str).unwrap_or_default().to_string();
    let group = flag(merged(data, before, "is_group"));
    let exclusive = flag(merged(data, before, "exclusive"));
    let parent = merged(data, before, "parent_id").and_then(Json::as_str).map(str::to_string);
    if exclusive && !group {
        return fail(m, "only a label group can be single-pick");
    }
    if let Some(p) = &parent {
        if group {
            return fail(m, "label groups cannot be nested; a group holds labels one level deep");
        }
        if p == id {
            return fail(m, "a label cannot be its own group");
        }
        let Some(g) = label(tx, p).map_err(db(m))? else { return fail(m, "label group does not exist") };
        if !g.group {
            return fail(m, format!("\"{}\" is a label, not a group; convert it to a group first", g.name));
        }
        if g.team != team {
            return fail(m, "a label and its group must have the same scope (the same team, or both workspace)");
        }
        let joining = before.is_none_or(|b| b["parent_id"].as_str() != Some(p.as_str()));
        if joining {
            let n: i64 = tx.query_row("SELECT COUNT(*) FROM labels WHERE parent_id = ?1 AND id != ?2", params![p, id], |r| r.get(0)).map_err(db(m))?;
            if n >= GROUP_LIMIT {
                return fail(m, format!("a label group holds at most {GROUP_LIMIT} labels"));
            }
            if g.exclusive && before.is_some() {
                let siblings = children(tx, p).map_err(db(m))?;
                let clash = issues_with(tx, &[id.to_string()]).map_err(db(m))?.iter().filter(|(_, _, l)| l.iter().any(|x| siblings.contains(x))).count();
                if clash > 0 {
                    return fail(m, format!("{clash} issue(s) carry this label and another from \"{}\", which allows one", g.name));
                }
            }
        }
    }
    check_unique(tx, m, id, &name, team.as_deref(), group)
}

pub(super) fn before_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if data.contains_key("merge_into") {
        return merge(tx, ctx, m, before, data);
    }
    let changes = |data: &Map<String, Json>, f: &str| data.get(f).is_some_and(|v| *v != before[f]);
    check_name(m, data)?;
    for f in ["is_group", "exclusive"] {
        if data.contains_key(f) {
            let v = flag(data.get(f));
            data.insert(f.into(), json!(v));
        }
    }
    clean_description(data);
    normalize_ts(m, data, "archived_at")?;
    let id = m.id.clone();
    let was_group = flag(before.get("is_group"));
    let group = flag(merged(data, Some(before), "is_group"));
    if was_group && !group && !children(tx, &id).map_err(db(m))?.is_empty() {
        return fail(m, "empty the group (or delete it) before turning it back into a label");
    }
    // Moving between the workspace and a team: a label in a group moves only with its group.
    let moving = changes(data, "team_id");
    if moving && merged(data, Some(before), "parent_id").is_some_and(|p| !p.is_null()) && !changes(data, "parent_id") {
        return fail(m, "move the whole group, or take the label out of its group first");
    }
    if changes(data, "exclusive") && flag(data.get("exclusive")) {
        let kids = children(tx, &id).map_err(db(m))?;
        let n = issues_with(tx, &kids).map_err(db(m))?.iter().filter(|(_, _, l)| l.iter().filter(|x| kids.contains(x)).count() > 1).count();
        if n > 0 {
            return fail(m, format!("{n} issue(s) carry more than one label of this group; leave one on each before making it single-pick"));
        }
    }
    check_shape(tx, m, &id, data, Some(before))?;
    // Intake presets name labels, some as `Group/Name`: a rename, a group rename or a move in or
    // out of a group takes them along, in this same write (PROP-11).
    let renamed = data.get("name").and_then(Json::as_str).filter(|n| Some(*n) != before["name"].as_str()).map(str::to_string);
    let regrouped = changes(data, "parent_id");
    if !was_group && (renamed.is_some() || regrouped) {
        let name = renamed.clone().unwrap_or_else(|| before["name"].as_str().unwrap_or_default().to_string());
        let parent = merged(data, Some(before), "parent_id").and_then(Json::as_str).map(str::to_string);
        let group = match parent {
            Some(p) => label(tx, &p).map_err(db(m))?.map(|g| g.name),
            None => None,
        };
        rename_in_presets(tx, &id, &name, group.as_deref(), false).map_err(db(m))?;
    }
    if was_group && let Some(group) = &renamed {
        for kid in children(tx, &id).map_err(db(m))? {
            let Some(k) = label(tx, &kid).map_err(db(m))? else { continue };
            rename_in_presets(tx, &kid, &k.name, Some(group), false).map_err(db(m))?;
        }
    }
    let old_team = before["team_id"].as_str().map(str::to_string);
    let new_team = merged(data, Some(before), "team_id").and_then(Json::as_str).map(str::to_string);
    let mut moved: Vec<String> = vec![];
    if moving {
        let mut affected = vec![id.clone()];
        if was_group {
            affected.extend(children(tx, &id).map_err(db(m))?);
        }
        if let Some(t) = &new_team {
            let below = team_and_below(tx, t).map_err(db(m))?;
            let elsewhere = issues_with(tx, &affected).map_err(db(m))?.iter().filter(|(_, team, _)| !below.contains(team)).count();
            if elsewhere > 0 {
                return fail(m, format!("{elsewhere} issue(s) in other teams carry this label; it can move into a team only when that team and its sub-teams alone use it"));
            }
            presets_allow_team(tx, m, &affected, t)?;
        }
        // The group's labels follow it; each name must be free in the new scope too.
        for kid in affected.iter().skip(1) {
            let (name,): (String,) = tx.query_row("SELECT name FROM labels WHERE id = ?1", [kid], |r| Ok((r.get(0)?,))).map_err(db(m))?;
            check_unique(tx, m, kid, &name, new_team.as_deref(), false)?;
            tx.execute("UPDATE labels SET team_id = ?1 WHERE id = ?2", params![new_team, kid]).map_err(db(m))?;
            record(tx, ctx, &schema::LABELS, kid, m.mutation_id.as_deref()).map_err(db(m))?;
        }
        moved = affected;
    }
    // A label that issues carry becomes a group: the issues move to a new label of the same
    // name inside it, because a group is never applied to an issue itself.
    if !was_group && group {
        let users = issues_with(tx, std::slice::from_ref(&id)).map_err(db(m))?;
        // Intake presets naming it need the label too, or they would name the group.
        let preset = !presets_naming(tx, &id).map_err(db(m))?.is_empty();
        if !users.is_empty() || preset {
            let kid = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO labels (id, team_id, name, color, description, parent_id, is_group, exclusive, created_at) \
                 SELECT ?1, ?2, ?3, color, description, id, 0, 0, ?4 FROM labels WHERE id = ?5",
                params![kid, new_team, merged(data, Some(before), "name").and_then(Json::as_str), ctx.ts, id],
            )
            .map_err(db(m))?;
            record(tx, ctx, &schema::LABELS, &kid, m.mutation_id.as_deref()).map_err(db(m))?;
            for (issue, team, mut list) in users {
                for x in list.iter_mut().filter(|x| **x == id) {
                    *x = kid.clone();
                }
                tx.execute("UPDATE issues SET label_ids = ?1 WHERE id = ?2", params![json!(list).to_string(), issue]).map_err(db(m))?;
                record(tx, ctx, &schema::ISSUES, &issue, m.mutation_id.as_deref()).map_err(db(m))?;
                touch_usage(tx, &kid, &team, &ctx.ts).map_err(db(m))?;
            }
        }
    }
    if !moved.is_empty() && old_team != new_team {
        forget_for_lost_viewers(tx, ctx, &moved, old_team.as_deref(), new_team.as_deref()).map_err(db(m))?;
    }
    Ok(())
}

/// A label moved from `old` to `new` scope: people who could see it before but cannot now
/// (outsiders and guests of a private team it moved into) drop it from their replicas.
fn forget_for_lost_viewers(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, ids: &[String], old: Option<&str>, new: Option<&str>) -> rusqlite::Result<()> {
    let scope = |t: Option<&str>| t.map(|t| crate::access::Scope::Teams(vec![t.to_string()])).unwrap_or(crate::access::Scope::All);
    let (was, now) = (scope(old), scope(new));
    let people: Vec<String> = tx.prepare("SELECT id FROM users WHERE kind = 'person' AND active = 1")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for u in people {
        let a = Access::for_user(tx, &u)?;
        if a.sees(&was) && !a.sees(&now) {
            // Labels first, the group last, so no replica holds a label whose group is gone.
            for id in ids.iter().rev() {
                push_access_op(tx, ctx, &schema::LABELS, id, None, &u)?;
            }
        }
    }
    Ok(())
}

// MARK: intake-address presets
//
// An intake address's template (`inbound_token_settings.template`) names labels the way people
// type them, and each name is resolved in the address's team when a delivery arrives. So the
// server keeps those names pointing at the same labels: a rename rewrites them, a merge writes
// the target's name, a delete drops names that no longer resolve, and a label cannot leave the
// scope an address's team can use.

/// One intake address whose presets name a label.
struct Preset {
    token: String,
    team: String,
    template: Map<String, Json>,
    /// Positions in `template.labels` that name the label.
    at: Vec<usize>,
}

impl Preset {
    fn names(&self) -> Vec<String> {
        ids_of(self.template.get("labels").unwrap_or(&Json::Null))
    }

    fn save(&mut self, tx: &Transaction<'_>, names: Vec<String>) -> rusqlite::Result<()> {
        // One entry per label, ignoring case, in the order first named.
        let mut out: Vec<String> = vec![];
        for n in names {
            if !out.iter().any(|o| o.eq_ignore_ascii_case(&n)) {
                out.push(n);
            }
        }
        self.template.insert("labels".into(), json!(out));
        tx.execute("UPDATE inbound_token_settings SET template = ?1 WHERE token_id = ?2", params![Json::Object(self.template.clone()).to_string(), self.token])?;
        Ok(())
    }
}

/// Intake addresses whose label presets resolve to `id` in their team.
fn presets_naming(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<Vec<Preset>> {
    let rows: Vec<(String, String, String)> = tx
        .prepare("SELECT s.token_id, t.team_id, s.template FROM inbound_token_settings s JOIN inbound_tokens t ON t.id = s.token_id WHERE s.template LIKE '%\"labels\"%'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let mut out = vec![];
    for (token, team, template) in rows {
        let Ok(template) = serde_json::from_str::<Map<String, Json>>(&template) else { continue };
        let mut p = Preset { token, team, template, at: vec![] };
        p.at = p.names().iter().enumerate().filter(|(_, n)| resolves_to(tx, &p.team, n, id)).map(|(i, _)| i).collect();
        if !p.at.is_empty() {
            out.push(p);
        }
    }
    Ok(out)
}

fn resolves_to(tx: &Transaction<'_>, team: &str, name: &str, id: &str) -> bool {
    crate::lookup::label(tx, team, name).is_ok_and(|l| l["id"].as_str() == Some(id))
}

/// Refuses moving `ids` into `team` (or merging them into a label of `team`) while an intake
/// address of another team presets one of them.
fn presets_allow_team(tx: &Transaction<'_>, m: &Mutation, ids: &[String], team: &str) -> Result<(), MutationError> {
    let below = team_and_below(tx, team).map_err(db(m))?;
    let mut n = 0;
    for id in ids {
        n += presets_naming(tx, id).map_err(db(m))?.iter().filter(|p| !below.contains(&p.team)).count();
    }
    if n > 0 {
        return fail(m, format!("{n} intake address(es) of other teams preset this label; change their presets first"));
    }
    Ok(())
}

/// `team` and every team nested under it: a team label is usable by all of them (sub-teams use
/// the labels of every team above, PROP-08), so their issues and intake presets don't stop a
/// label from moving into, or merging into a label of, the team above (PROP-12).
fn team_and_below(c: &Connection, team: &str) -> rusqlite::Result<std::collections::HashSet<String>> {
    let mut out: std::collections::HashSet<String> = crate::subteams::descendants(c, team)?.into_iter().collect();
    out.insert(team.to_string());
    Ok(out)
}

/// Presets naming `id` name `to` instead (a rename, a move in or out of a group, or a merge into
/// the label called `to`). `group` is the group the label is in after the write. A preset written
/// as `Group/Name` stays qualified with the new group (or plain once it has none); a plain name
/// stays plain unless `qualify` (a merge, whose target may share its name with other labels).
/// Runs before the label row is written, so presets still resolve by the old names.
fn rename_in_presets(tx: &Transaction<'_>, id: &str, to: &str, group: Option<&str>, qualify: bool) -> rusqlite::Result<()> {
    for mut p in presets_naming(tx, id)? {
        let names = p
            .names()
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                if !p.at.contains(&i) {
                    return n;
                }
                match group {
                    Some(g) if qualify || n.contains('/') => format!("{g}/{to}"),
                    _ => to.to_string(),
                }
            })
            .collect();
        p.save(tx, names)?;
    }
    Ok(())
}

/// The presets that name label `id`, taken just before it is deleted (`delete_cascading`).
pub(crate) struct PresetsBeforeDelete(Vec<Preset>);

pub(crate) fn before_delete(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<PresetsBeforeDelete> {
    presets_naming(tx, id).map(PresetsBeforeDelete)
}

/// After the delete: names that no longer resolve to any label are dropped. A name another label
/// now answers to stays (promote merges a team "Bug" into a workspace "Bug").
pub(crate) fn after_delete(tx: &Transaction<'_>, before: PresetsBeforeDelete) -> rusqlite::Result<()> {
    for mut p in before.0 {
        let names = p.names();
        let keep = names.into_iter().enumerate().filter(|(i, n)| !p.at.contains(i) || crate::lookup::label(tx, &p.team, n).is_ok()).map(|(_, n)| n).collect();
        p.save(tx, keep)?;
    }
    Ok(())
}

/// Why `label` (a labels row) cannot be newly applied, if it cannot: a group, or archived (itself
/// or its group). Intake reports such presets as ignored instead of failing the delivery.
pub fn not_applicable(conn: &Connection, label: &Json) -> Option<String> {
    let name = label["name"].as_str().unwrap_or_default();
    if flag(label.get("is_group")) {
        return Some(format!("\"{name}\" is a label group; pick one of its labels"));
    }
    let group_archived = label["parent_id"].as_str().is_some_and(|p| {
        conn.query_row("SELECT archived_at IS NOT NULL FROM labels WHERE id = ?1", [p], |r| r.get::<_, bool>(0)).unwrap_or(false)
    });
    if !label["archived_at"].is_null() || group_archived {
        return Some(format!("\"{name}\" is archived and cannot be applied"));
    }
    None
}

fn touch_usage(tx: &Transaction<'_>, label: &str, team: &str, ts: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO label_usage (label_id, team_id, last_applied_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT (label_id, team_id) DO UPDATE SET last_applied_at = MAX(last_applied_at, excluded.last_applied_at)",
        params![label, team, ts],
    )?;
    Ok(())
}

/// `{"merge_into": target}`: every issue carrying this label carries the target instead,
/// saved views that filter on it filter on the target, and this label is deleted. Nothing
/// else may change in the same write. Clears `data`, so the store writes nothing more.
fn merge(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if data.len() != 1 {
        return fail(m, "merge_into must be sent on its own");
    }
    let Some(target) = str_field(data, "merge_into").map(str::to_string) else { return fail(m, "merge_into needs the id of the label to merge into") };
    let source = m.id.clone();
    if target == source {
        return fail(m, "a label cannot be merged into itself");
    }
    let Some(t) = label(tx, &target).map_err(db(m))? else { return fail(m, "the label to merge into does not exist") };
    // A label the actor cannot see does not exist for them.
    if !ctx.actor_id.is_empty() {
        let a = Access::for_user(tx, ctx.actor_id).map_err(db(m))?;
        let row = read_row(tx, &schema::LABELS, &target).map_err(db(m))?.unwrap_or(Json::Null);
        if !a.sees(&Resolver::new(tx).scope("labels", &row).map_err(db(m))?) {
            return fail(m, "the label to merge into does not exist");
        }
    }
    if t.group || flag(before.get("is_group")) {
        return fail(m, "label groups cannot be merged; merge the labels inside them");
    }
    if t.archived {
        return fail(m, "unarchive the label before merging into it");
    }
    let users = issues_with(tx, std::slice::from_ref(&source)).map_err(db(m))?;
    if let Some(team) = &t.team {
        let below = team_and_below(tx, team).map_err(db(m))?;
        let elsewhere = users.iter().filter(|(_, i, _)| !below.contains(i)).count();
        if elsewhere > 0 {
            return fail(m, format!("the target is a team label, but {elsewhere} issue(s) in other teams (outside it and its sub-teams) carry this one"));
        }
        presets_allow_team(tx, m, std::slice::from_ref(&source), team)?;
    }
    let mid = m.mutation_id.as_deref();
    for (issue, team, list) in users {
        let mut out: Vec<String> = vec![];
        for x in list {
            let x = if x == source { target.clone() } else { x };
            if !out.contains(&x) {
                out.push(x);
            }
        }
        tx.execute("UPDATE issues SET label_ids = ?1 WHERE id = ?2", params![json!(out).to_string(), issue]).map_err(db(m))?;
        record(tx, ctx, &schema::ISSUES, &issue, mid).map_err(db(m))?;
        touch_usage(tx, &target, &team, &ctx.ts).map_err(db(m))?;
    }
    rewrite_views(tx, ctx, &source, &target, mid).map_err(db(m))?;
    let target_group = match &t.parent {
        Some(p) => label(tx, p).map_err(db(m))?.map(|g| g.name),
        None => None,
    };
    rename_in_presets(tx, &source, &t.name, target_group.as_deref(), true).map_err(db(m))?;
    delete_cascading(tx, ctx, &schema::LABELS, &source, mid).map_err(db(m))?;
    data.clear();
    Ok(())
}

/// Saved views whose filters name `from` in a label condition name `to` instead.
fn rewrite_views(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, from: &str, to: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    fn walk(f: &mut Json, from: &str, to: &str) -> bool {
        let mut changed = false;
        if let Some(conds) = f.get_mut("conditions").and_then(Json::as_array_mut) {
            for c in conds.iter_mut().filter(|c| c["field"] == "label") {
                if let Some(vals) = c.get_mut("values").and_then(Json::as_array_mut) {
                    let had_to = vals.iter().any(|v| v == to);
                    let before = vals.len();
                    // Already listing the target: drop the source. Otherwise rename it.
                    vals.retain(|v| !(had_to && v == from));
                    if vals.len() != before {
                        changed = true;
                    } else if let Some(v) = vals.iter_mut().find(|v| *v == from) {
                        *v = json!(to);
                        changed = true;
                    }
                }
            }
        }
        if let Some(groups) = f.get_mut("groups").and_then(Json::as_array_mut) {
            for g in groups {
                changed |= walk(g, from, to);
            }
        }
        changed
    }
    let rows: Vec<(String, String)> = tx
        .prepare("SELECT id, filters FROM views WHERE filters LIKE '%' || ?1 || '%'")?
        .query_map([from], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, filters) in rows {
        let Ok(mut f) = serde_json::from_str::<Json>(&filters) else { continue };
        if walk(&mut f, from, to) {
            tx.execute("UPDATE views SET filters = ?1 WHERE id = ?2", params![f.to_string(), id])?;
            record(tx, ctx, &schema::VIEWS, &id, mid)?;
        }
    }
    Ok(())
}

/// An issue's `label_ids` as written to team `team_id`. Ids of labels that no longer exist
/// are dropped (an offline client may still hold one). Labels being newly added must be
/// usable here: not a group, not archived, the workspace's or this team's, and at most one
/// per single-pick group. Labels already on the issue are never refused.
pub(super) fn check_issue_labels(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    m: &Mutation,
    team_id: &str,
    data: &mut Map<String, Json>,
    before: Option<&Json>,
) -> Result<(), MutationError> {
    let list = match data.get("label_ids") {
        None => return Ok(()),
        Some(Json::Null) => vec![],
        Some(v @ Json::Array(_)) => {
            if v.as_array().is_some_and(|a| a.iter().any(|x| !x.is_string())) {
                return fail(m, "label_ids must be a list of label ids");
            }
            ids_of(v)
        }
        Some(_) => return fail(m, "label_ids must be a list of label ids"),
    };
    let prev = before.map(|b| ids_of(&b["label_ids"])).unwrap_or_default();
    let mut clean: Vec<String> = vec![];
    let mut rows: Vec<Row> = vec![];
    for id in list {
        if clean.contains(&id) {
            continue;
        }
        let Some(row) = label(tx, &id).map_err(db(m))? else { continue };
        let added = !prev.contains(&id);
        if added {
            if row.group {
                return fail(m, format!("\"{}\" is a label group; pick one of its labels", row.name));
            }
            // Sub-teams use the labels of every team above them (subteams.rs, TEAM-21).
            if row.team.as_deref().is_some_and(|t| t != team_id && !crate::subteams::is_self_or_ancestor(tx, t, team_id).unwrap_or(false)) {
                return fail(m, "a label of another team cannot be applied to this team's issues");
            }
            let group_archived = match &row.parent {
                Some(p) => label(tx, p).map_err(db(m))?.is_some_and(|g| g.archived),
                None => false,
            };
            if row.archived || group_archived {
                return fail(m, format!("\"{}\" is archived and cannot be applied", row.name));
            }
        }
        clean.push(id);
        rows.push(row);
    }
    for r in rows.iter().filter(|r| r.parent.is_some()) {
        let parent = r.parent.clone().unwrap_or_default();
        let same: Vec<&Row> = rows.iter().filter(|x| x.parent.as_deref() == Some(parent.as_str())).collect();
        if same.len() > 1 && same.iter().any(|x| !prev.contains(&x.id))
            && let Some(g) = label(tx, &parent).map_err(db(m))?
            && g.exclusive
        {
            return fail(m, format!("only one label of \"{}\" can be applied", g.name));
        }
    }
    for id in clean.iter().filter(|id| !prev.contains(id)) {
        touch_usage(tx, id, team_id, &ctx.ts).map_err(db(m))?;
    }
    data.insert("label_ids".into(), json!(clean));
    Ok(())
}

/// `GET /api/labels/usage`: for each label the caller can see, how many issues they can see
/// carry it and when it was last applied in a team they can see.
pub async fn usage(
    axum::extract::State(store): axum::extract::State<crate::api::AppState>,
    crate::api::Actor(viewer): crate::api::Actor,
) -> Result<axum::Json<Json>, crate::api::ApiError> {
    let fail = |e: rusqlite::Error| crate::api::ApiError(axum::http::StatusCode::INTERNAL_SERVER_ERROR, json!({ "message": e.to_string() }));
    let out = store
        .with_conn(|c| -> rusqlite::Result<Json> {
            let access = Access::for_user(c, &viewer)?;
            let labels = crate::access::rows_for(c, &access, &schema::LABELS, "", [])?;
            let issues = crate::access::rows_for(c, &access, &schema::ISSUES, "WHERE label_ids != '[]'", [])?;
            let mut stmt = c.prepare("SELECT team_id, last_applied_at FROM label_usage WHERE label_id = ?1")?;
            let mut out = vec![];
            for l in labels {
                let id = l["id"].as_str().unwrap_or_default();
                let count = issues.iter().filter(|i| i["label_ids"].as_array().is_some_and(|a| a.iter().any(|x| x == id))).count();
                let mut last: Option<String> = None;
                for row in stmt.query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
                    let (team, at) = row?;
                    if access.sees_team(&team) && last.as_ref().is_none_or(|l| at > *l) {
                        last = Some(at);
                    }
                }
                out.push(json!({ "id": id, "issues": count, "last_applied_at": last }));
            }
            Ok(json!({ "labels": out }))
        })
        .map_err(fail)?;
    Ok(axum::Json(out))
}
