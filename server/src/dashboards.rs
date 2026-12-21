//! Dashboards (INS-12 to INS-17): pages of insight tiles across teams and projects.
//!
//! - **`dashboards`**: a name, an owner (the creator; the owner or an admin hands it to another
//!   active member, who must see where it lives), a place (`team_id`, the workspace when null,
//!   or `personal`: its owner's alone), dashboard-wide `filters` (Tangent's view filter JSON,
//!   viewfilter.rs) that apply to every tile, `filters_hidden` (the filter bar folded away; the
//!   filters still apply) and `refreshed_at` ("Refresh data": any value sent becomes the
//!   server's time).
//! - **`dashboard_tiles`**: one insight each (`spec`: the client's InsightSpec JSON, measure,
//!   slice and segment), a `format` (chart, table or metric) and its own `filters`, layered on
//!   top of the dashboard's (both must match). `team_id` and `audience_id` are copies of the
//!   dashboard's place, kept by the server so each tile reaches exactly its dashboard's people.
//! - **Resolved when saved, not per viewer.** "My teams" (`@myTeams`) and "Current user"
//!   (`@me`) in either filter become the saver's teams and id as the row is written. Each
//!   reader's copy names only the teams they see (`trim_teams`).
//! - **Moving.** Only the owner or an admin moves a dashboard, and only to a place its owner
//!   sees.
//! - **Who sees it.** Personal: its owner. In a team: that team's members, never guests (a
//!   dashboard spans teams). Workspace: everyone but guests.
//! - **Data** (`GET /api/dashboards/{id}/data`): for each tile, the issues it analyses,
//!   computed on the server once and kept until a refresh (or a change to the dashboard's
//!   place, owner or filters, or a tile's filters or spec). Workspace and public-team
//!   dashboards leave out private-team issues; a private team's dashboard adds that team's,
//!   a personal one its owner's private teams (INS-17). Trashed issues never count; archived
//!   ones only with the tile's "archived" toggle; triage issues only when a filter names
//!   triage; unprioritized ones unless the tile leaves them out. The client draws the chart,
//!   table or number from those issues (TangentKit `Dashboards.swift`).

use crate::access::{Access, Scope};
use crate::schema::{Entity, Kind, req, ro, w};
use crate::store::{Ctx, Mutation, MutationError, Store, fail, read_row};
use crate::viewfilter::{Snapshot, ViewFilter};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub static DASHBOARDS: Entity = Entity {
    name: "dashboards",
    fields: &[
        req("name", Kind::Text),
        w("description", Kind::Text),
        w("icon", Kind::Text),
        w("color", Kind::Text),
        w("owner_id", Kind::Text),
        w("team_id", Kind::Text),
        w("personal", Kind::Bool),
        w("filters", Kind::Json),
        w("filters_hidden", Kind::Bool),
        w("refreshed_at", Kind::Text),
        w("sort_order", Kind::Real),
        ro("creator_id", Kind::Text),
        ro("created_at", Kind::Text),
        ro("updated_at", Kind::Text),
    ],
};

pub static DASHBOARD_TILES: Entity = Entity {
    name: "dashboard_tiles",
    fields: &[
        req("dashboard_id", Kind::Text),
        w("title", Kind::Text),
        w("format", Kind::Text),
        w("spec", Kind::Json),
        w("filters", Kind::Json),
        w("sort_order", Kind::Real),
        ro("team_id", Kind::Text),
        ro("audience_id", Kind::Text),
        ro("created_at", Kind::Text),
        ro("updated_at", Kind::Text),
    ],
};

/// Deleting a dashboard removes its tiles.
pub static DASHBOARD_DEPS: [(&Entity, &str, crate::schema::OnDelete); 1] = [(&DASHBOARD_TILES, "dashboard_id", crate::schema::OnDelete::Cascade)];

pub const FORMATS: &[&str] = &["chart", "table", "metric"];

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS dashboards (
           id TEXT PRIMARY KEY,
           name TEXT NOT NULL,
           description TEXT,
           icon TEXT,
           color TEXT,
           owner_id TEXT REFERENCES users(id) ON DELETE SET NULL,
           team_id TEXT REFERENCES teams(id) ON DELETE CASCADE,
           personal INTEGER NOT NULL DEFAULT 0,
           filters TEXT NOT NULL DEFAULT '{}',
           filters_hidden INTEGER NOT NULL DEFAULT 0,
           refreshed_at TEXT,
           sort_order REAL NOT NULL DEFAULT 0,
           creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
           created_at TEXT NOT NULL,
           updated_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS dashboard_tiles (
           id TEXT PRIMARY KEY,
           dashboard_id TEXT NOT NULL REFERENCES dashboards(id) ON DELETE CASCADE,
           title TEXT NOT NULL DEFAULT '',
           format TEXT NOT NULL DEFAULT 'chart',
           spec TEXT NOT NULL DEFAULT '{}',
           filters TEXT NOT NULL DEFAULT '{}',
           sort_order REAL NOT NULL DEFAULT 0,
           team_id TEXT,
           audience_id TEXT,
           created_at TEXT NOT NULL,
           updated_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS dashboard_tiles_dashboard ON dashboard_tiles(dashboard_id);
         -- Server-side, never synced: each dashboard's computed tile data (`data`).
         CREATE TABLE IF NOT EXISTS dashboard_data (
           dashboard_id TEXT PRIMARY KEY,
           key TEXT NOT NULL,
           body TEXT NOT NULL,
           computed_ms INTEGER NOT NULL
         );
         -- A dashboard's cached data goes with it (also when its team's deletion takes it).
         CREATE TRIGGER IF NOT EXISTS dashboard_data_gone AFTER DELETE ON dashboards
         BEGIN DELETE FROM dashboard_data WHERE dashboard_id = old.id; END;
         DELETE FROM dashboard_data WHERE dashboard_id NOT IN (SELECT id FROM dashboards);",
    )
}

// MARK: who sees what

fn personal(entity: &str, row: &Json) -> Option<String> {
    let s = |k: &str| row.get(k).and_then(Json::as_str).map(str::to_string);
    match entity {
        "dashboards" if row.get("personal").and_then(Json::as_bool) == Some(true) => s("owner_id"),
        "dashboard_tiles" => s("audience_id"),
        _ => None,
    }
}

/// The one person who sees a personal dashboard or its tiles (`store::audience_of`).
pub(crate) fn audience(entity: &str, row: &Json) -> Option<String> {
    personal(entity, row)
}

/// A row's scope (`access::Resolver::scope`): personal rows are their owner's (the audience
/// decides); in a team, its members but no guests; in the workspace, everyone but guests.
pub(crate) fn row_scope(entity: &str, row: &Json) -> Scope {
    if personal(entity, row).is_some() {
        return Scope::All;
    }
    match row.get("team_id").and_then(Json::as_str) {
        Some(t) => Scope::Members(vec![t.to_string()]),
        None => Scope::NonGuest,
    }
}

/// Whether `user` sees the dashboard `row`.
pub fn sees_dashboard(conn: &Connection, user: &str, row: &Json) -> rusqlite::Result<bool> {
    if let Some(owner) = personal("dashboards", row) {
        return Ok(owner == user);
    }
    Ok(Access::for_user(conn, user)?.sees(&row_scope("dashboards", row)))
}

/// Drop from `filter` the team ids `sees` rejects, in every group (`Access::redact`). A
/// filter resolved when saved ("My teams") holds the saver's teams, private ones too; a reader
/// gets only the teams they see. The data never needed the others: a dashboard draws only on
/// teams everyone who sees it sees (`domain_teams`), so a write without them changes nothing.
pub fn trim_teams(filter: &mut Json, sees: &dyn Fn(&str) -> bool) {
    if let Some(conds) = filter.get_mut("conditions").and_then(Json::as_array_mut) {
        for c in conds {
            if c.get("field").and_then(Json::as_str) != Some("team") {
                continue;
            }
            if let Some(values) = c.get_mut("values").and_then(Json::as_array_mut) {
                values.retain(|v| v.as_str().is_none_or(|t| t.starts_with('@') || sees(t)));
            }
        }
    }
    if let Some(groups) = filter.get_mut("groups").and_then(Json::as_array_mut) {
        for g in groups {
            trim_teams(g, sees);
        }
    }
}

// MARK: writes

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: e.to_string() }
}

fn role(tx: &Connection, user: &str) -> rusqlite::Result<Option<String>> {
    Ok(tx.query_row("SELECT role FROM users WHERE id = ?1", [user], |r| r.get::<_, Option<String>>(0)).optional()?.flatten())
}

fn is_admin(tx: &Connection, user: &str) -> rusqlite::Result<bool> {
    Ok(role(tx, user)?.as_deref().is_some_and(crate::access::is_admin_role))
}

/// The teams `user` belongs to, for "My teams".
fn my_teams(tx: &Connection, user: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = tx.prepare_cached("SELECT DISTINCT team_id FROM team_members WHERE user_id = ?1 ORDER BY team_id")?;
    let ids = stmt.query_map([user], |r| r.get(0))?.collect::<Result<_, _>>()?;
    Ok(ids)
}

/// "My teams" and "Current user" in `filter` become `user`'s teams and id, in every group.
pub fn resolve(filter: &mut Json, user: &str, teams: &[String]) {
    if let Some(conds) = filter.get_mut("conditions").and_then(Json::as_array_mut) {
        for c in conds {
            let team = c.get("field").and_then(Json::as_str) == Some("team");
            if let Some(values) = c.get_mut("values").and_then(Json::as_array_mut) {
                let mut out: Vec<Json> = vec![];
                for v in values.drain(..) {
                    match v.as_str() {
                        Some(crate::viewfilter::MY_TEAMS) if team => out.extend(teams.iter().map(|t| json!(t))),
                        Some("@me") => out.push(json!(user)),
                        _ => out.push(v),
                    }
                }
                let mut seen = HashSet::new();
                out.retain(|v| seen.insert(v.to_string()));
                *values = out;
            }
        }
    }
    if let Some(groups) = filter.get_mut("groups").and_then(Json::as_array_mut) {
        for g in groups {
            resolve(g, user, teams);
        }
    }
}

/// Resolve and check `data[key]` as a filter (an empty object when cleared).
fn check_filters(tx: &Connection, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, key: &str) -> Result<(), MutationError> {
    match data.get_mut(key) {
        None => Ok(()),
        Some(v @ Json::Null) => {
            *v = json!({});
            Ok(())
        }
        Some(v @ Json::Object(_)) => {
            let teams = my_teams(tx, ctx.actor_id).map_err(db(m))?;
            resolve(v, ctx.actor_id, &teams);
            if let Err(e) = ViewFilter::parse(v) {
                return fail(m, e);
            }
            Ok(())
        }
        Some(_) => fail(m, format!("{key} must be a filter object")),
    }
}

fn check_name(m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if let Some(n) = data.get("name") {
        let t = n.as_str().unwrap_or_default().trim().to_string();
        if t.is_empty() || t.chars().count() > 200 {
            return fail(m, "a dashboard name must be 1-200 characters");
        }
        data.insert("name".into(), json!(t));
    }
    Ok(())
}

/// A team a dashboard may live in: it exists and is not deleted.
fn check_team(tx: &Connection, m: &Mutation, team: Option<&str>) -> Result<(), MutationError> {
    let Some(t) = team else { return Ok(()) };
    let ok: i64 = tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1 AND deleted_at IS NULL", [t], |r| r.get(0)).map_err(db(m))?;
    if ok == 0 {
        return fail(m, format!("team '{t}' does not exist"));
    }
    Ok(())
}

fn merged<'a>(data: &'a Map<String, Json>, before: Option<&'a Json>, key: &str) -> Option<&'a Json> {
    data.get(key).or_else(|| before.and_then(|b| b.get(key)))
}

pub(crate) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let actor = ctx.actor_id.to_string();
    if !actor.is_empty() && role(tx, &actor).map_err(db(m))?.as_deref().is_none_or(|r| r == "guest") {
        return fail(m, "guests cannot make dashboards");
    }
    match entity.name {
        "dashboards" => {
            check_name(m, data)?;
            match data.get("owner_id") {
                None | Some(Json::Null) => {
                    data.insert("owner_id".into(), json!(actor));
                }
                Some(Json::String(o)) if *o == actor => {}
                _ => return fail(m, "a new dashboard belongs to the person who makes it"),
            }
            let personal = data.get("personal").and_then(Json::as_bool).unwrap_or(false);
            let team = data.get("team_id").and_then(Json::as_str).map(str::to_string);
            if personal && team.is_some() {
                return fail(m, "a personal dashboard is not in a team");
            }
            check_team(tx, m, team.as_deref())?;
            if !data.contains_key("filters") {
                data.insert("filters".into(), json!({}));
            }
            check_filters(tx, ctx, m, data, "filters")?;
            data.insert("creator_id".into(), json!(actor));
            data.insert("created_at".into(), json!(ctx.ts));
            data.insert("updated_at".into(), json!(ctx.ts));
            data.insert("refreshed_at".into(), json!(ctx.ts));
        }
        "dashboard_tiles" => {
            let dash = dashboard_for(tx, ctx, m, data.get("dashboard_id").and_then(Json::as_str).unwrap_or_default())?;
            check_tile(tx, ctx, m, data)?;
            if !data.contains_key("sort_order") {
                let max: Option<f64> = tx.query_row("SELECT MAX(sort_order) FROM dashboard_tiles WHERE dashboard_id = ?1", [dash["id"].as_str()], |r| r.get(0)).map_err(db(m))?;
                data.insert("sort_order".into(), json!(max.map_or(0.0, |x| x + 1.0)));
            }
            data.entry("format").or_insert(json!("chart"));
            data.entry("spec").or_insert(json!({}));
            data.entry("filters").or_insert(json!({}));
            data.entry("title").or_insert(json!(""));
            let (team, aud) = tile_place(&dash);
            data.insert("team_id".into(), team.map_or(Json::Null, |t| json!(t)));
            data.insert("audience_id".into(), aud.map_or(Json::Null, |a| json!(a)));
            data.insert("created_at".into(), json!(ctx.ts));
            data.insert("updated_at".into(), json!(ctx.ts));
        }
        _ => {}
    }
    Ok(())
}

/// The dashboard a tile is on, when the actor sees it; else "does not exist".
fn dashboard_for(tx: &Connection, ctx: &Ctx<'_>, m: &Mutation, id: &str) -> Result<Json, MutationError> {
    let Some(dash) = read_row(tx, &DASHBOARDS, id).map_err(db(m))? else { return fail(m, format!("dashboard '{id}' does not exist")) };
    if !ctx.actor_id.is_empty() && !sees_dashboard(tx, ctx.actor_id, &dash).map_err(db(m))? {
        return fail(m, format!("dashboard '{id}' does not exist"));
    }
    Ok(dash)
}

fn check_tile(tx: &Connection, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if let Some(f) = data.get("format")
        && !f.as_str().is_some_and(|f| FORMATS.contains(&f))
    {
        return fail(m, "a tile's format is chart, table or metric");
    }
    match data.get_mut("spec") {
        None | Some(Json::Object(_)) => {}
        Some(v @ Json::Null) => *v = json!({}),
        Some(_) => return fail(m, "spec must be an object"),
    }
    if let Some(t) = data.get("title").and_then(Json::as_str)
        && t.chars().count() > 200
    {
        return fail(m, "a tile title is at most 200 characters");
    }
    check_filters(tx, ctx, m, data, "filters")
}

/// Where a dashboard's tiles live: its team, and its owner when it is personal.
fn tile_place(dash: &Json) -> (Option<String>, Option<String>) {
    match personal("dashboards", dash) {
        Some(owner) => (None, Some(owner)),
        None => (dash["team_id"].as_str().map(str::to_string), None),
    }
}

pub(crate) fn before_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let actor = ctx.actor_id.to_string();
    match entity.name {
        "dashboards" => {
            let owner = before["owner_id"].as_str() == Some(actor.as_str());
            let was_personal = before["personal"].as_bool() == Some(true);
            if was_personal && !owner && !actor.is_empty() {
                return fail(m, format!("dashboards '{}' does not exist", m.id));
            }
            check_name(m, data)?;
            check_filters(tx, ctx, m, data, "filters")?;
            if data.contains_key("refreshed_at") {
                data.insert("refreshed_at".into(), json!(ctx.ts));
            }
            let personal = merged(data, Some(before), "personal").and_then(Json::as_bool).unwrap_or(false);
            let team = merged(data, Some(before), "team_id").and_then(Json::as_str).map(str::to_string);
            if personal && team.is_some() {
                return fail(m, "a personal dashboard is not in a team");
            }
            if personal != was_personal && !owner && !actor.is_empty() {
                return fail(m, "only the owner moves a dashboard into or out of their personal dashboards");
            }
            let moves = personal != was_personal || team.as_deref() != before["team_id"].as_str();
            if moves {
                // Only the owner or an admin moves it, and only to a place its owner sees: anyone
                // else could take it away from its owner.
                if !owner && !actor.is_empty() && !is_admin(tx, &actor).map_err(db(m))? {
                    return fail(m, "only the owner or an admin can move a dashboard");
                }
                check_team(tx, m, team.as_deref())?;
            }
            // Hand-over (INS-16).
            if let Some(new) = data.get("owner_id").cloned() {
                if new.as_str() == before["owner_id"].as_str() {
                    data.remove("owner_id");
                } else {
                    if !owner && !actor.is_empty() && !is_admin(tx, &actor).map_err(db(m))? {
                        return fail(m, "only the owner or an admin can hand a dashboard to someone else");
                    }
                    if personal {
                        return fail(m, "a personal dashboard stays with its owner; move it out first");
                    }
                    let Some(new) = new.as_str() else { return fail(m, "a dashboard always has an owner") };
                    let ok: i64 = tx
                        .query_row("SELECT COUNT(*) FROM users WHERE id = ?1 AND kind = 'person' AND active = 1 AND role IS NOT 'guest'", [new], |r| r.get(0))
                        .map_err(db(m))?;
                    if ok == 0 {
                        return fail(m, "the new owner must be an active member of the workspace");
                    }
                    let after = json!({ "team_id": team, "personal": false });
                    if !Access::for_user(tx, new).map_err(db(m))?.sees(&row_scope("dashboards", &after)) {
                        return fail(m, "the new owner cannot see the team this dashboard lives in");
                    }
                }
            }
            if moves && !personal {
                let owner_after = merged(data, Some(before), "owner_id").and_then(Json::as_str).unwrap_or_default().to_string();
                let after = json!({ "team_id": team, "personal": false });
                if !owner_after.is_empty() && !Access::for_user(tx, &owner_after).map_err(db(m))?.sees(&row_scope("dashboards", &after)) {
                    return fail(m, "its owner cannot see that team; hand the dashboard to someone who can first");
                }
            }
            let moved_team = !personal && !was_personal && team.as_deref() != before["team_id"].as_str();
            if moved_team {
                // Its old team's people drop it first (as a saved view's move does).
                crate::store::push_op(tx, ctx, &DASHBOARDS, &m.id, m.mutation_id.as_deref(), None, None).map_err(db(m))?;
            }
            if personal != was_personal || moved_team {
                let owner_after = merged(data, Some(before), "owner_id").and_then(Json::as_str).map(str::to_string);
                let place = json!({ "personal": personal, "team_id": team, "owner_id": owner_after });
                move_tiles(tx, ctx, m, &place, moved_team)?;
            }
            data.insert("updated_at".into(), json!(ctx.ts));
        }
        "dashboard_tiles" => {
            dashboard_for(tx, ctx, m, before["dashboard_id"].as_str().unwrap_or_default())?;
            if data.get("dashboard_id").is_some_and(|d| *d != before["dashboard_id"]) {
                return fail(m, "a tile stays on its dashboard");
            }
            check_tile(tx, ctx, m, data)?;
            data.insert("updated_at".into(), json!(ctx.ts));
        }
        _ => {}
    }
    Ok(())
}

/// The dashboard moved: each tile takes its new place, each write recorded so replicas follow.
fn move_tiles(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, place: &Json, moved_team: bool) -> Result<(), MutationError> {
    let (team, aud) = tile_place(place);
    let mut stmt = tx.prepare("SELECT id, audience_id FROM dashboard_tiles WHERE dashboard_id = ?1").map_err(db(m))?;
    let tiles: Vec<(String, Option<String>)> = stmt.query_map([&m.id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(db(m))?.collect::<Result<_, _>>().map_err(db(m))?;
    drop(stmt);
    for (id, prev) in tiles {
        if moved_team {
            crate::store::push_op(tx, ctx, &DASHBOARD_TILES, &id, m.mutation_id.as_deref(), None, None).map_err(db(m))?;
        }
        tx.execute("UPDATE dashboard_tiles SET team_id = ?1, audience_id = ?2 WHERE id = ?3", params![team, aud, id]).map_err(db(m))?;
        crate::store::record_full(tx, ctx, &DASHBOARD_TILES, &id, m.mutation_id.as_deref(), Some(prev)).map_err(db(m))?;
    }
    Ok(())
}

pub(crate) fn before_delete(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> Result<(), MutationError> {
    if ctx.actor_id.is_empty() {
        return Ok(());
    }
    match entity.name {
        "dashboards" => {
            let owner = before["owner_id"].as_str() == Some(ctx.actor_id);
            if before["personal"].as_bool() == Some(true) && !owner {
                return fail(m, format!("dashboards '{}' does not exist", m.id));
            }
            if !owner && !is_admin(tx, ctx.actor_id).map_err(db(m))? {
                return fail(m, "only the owner or an admin can delete a dashboard");
            }
            Ok(())
        }
        "dashboard_tiles" => dashboard_for(tx, ctx, m, before["dashboard_id"].as_str().unwrap_or_default()).map(|_| ()),
        _ => Ok(()),
    }
}

// MARK: data

/// What the cached data depends on: the dashboard's place, owner, filters and refresh time,
/// and each tile's filters and spec.
fn data_key(dash: &Json, tiles: &[Json]) -> String {
    let mut parts = vec![json!([dash["filters"], dash["team_id"], dash["personal"], dash["owner_id"], dash["refreshed_at"]])];
    for t in tiles {
        parts.push(json!([t["id"], t["filters"], t["spec"]]));
    }
    let digest = Sha256::digest(Json::Array(parts).to_string().as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn tiles_of(conn: &Connection, dashboard: &str) -> rusqlite::Result<Vec<Json>> {
    let mut stmt = conn.prepare("SELECT id FROM dashboard_tiles WHERE dashboard_id = ?1 ORDER BY sort_order, id")?;
    let ids: Vec<String> = stmt.query_map([dashboard], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let mut out = vec![];
    for id in ids {
        if let Some(t) = read_row(conn, &DASHBOARD_TILES, &id)? {
            out.push(t);
        }
    }
    Ok(out)
}

/// The teams whose issues a dashboard may show (INS-17): public teams; plus its own team when
/// that is private; plus, for a personal dashboard, the private teams its owner is in.
pub fn domain_teams(conn: &Connection, dash: &Json) -> rusqlite::Result<HashSet<String>> {
    let mut teams = crate::access::visible_team_ids(conn, "")?;
    if let Some(owner) = personal("dashboards", dash) {
        teams.extend(crate::access::visible_team_ids(conn, &owner)?);
    } else if let Some(t) = dash["team_id"].as_str() {
        teams.insert(t.to_string());
    }
    Ok(teams)
}

/// Whether a filter names triage (a "status type is triage" condition), which lets triage
/// issues in, as the list's rule does.
fn names_triage(f: &Json, triage_states: &HashSet<String>) -> bool {
    let conds = f.get("conditions").and_then(Json::as_array).into_iter().flatten();
    for c in conds {
        let vals: Vec<&str> = c.get("values").and_then(Json::as_array).into_iter().flatten().filter_map(Json::as_str).collect();
        match c.get("field").and_then(Json::as_str) {
            Some("statusType") if vals.contains(&"triage") => return true,
            Some("status") if vals.iter().any(|v| triage_states.contains(*v)) => return true,
            _ => {}
        }
    }
    f.get("groups").and_then(Json::as_array).into_iter().flatten().any(|g| names_triage(g, triage_states))
}

/// Each tile's issues, computed from the whole workspace (not one viewer's sight).
fn compute(entities: &Json, dash: &Json, tiles: &[Json], domain: &HashSet<String>, now_ms: i64) -> Result<Map<String, Json>, String> {
    let snap = Snapshot::from_entities(entities, None);
    let triage_states: HashSet<String> = entities["workflow_states"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["type"] == "triage")
        .filter_map(|s| s["id"].as_str().map(str::to_string))
        .collect();
    let dash_filter = ViewFilter::parse(&dash["filters"])?;
    let mut out = Map::new();
    for t in tiles {
        let tile_filter = ViewFilter::parse(&t["filters"])?;
        let both = ViewFilter { match_: Default::default(), conditions: vec![], time_zone: dash_filter.time_zone.clone().or(tile_filter.time_zone.clone()), groups: vec![dash_filter.clone(), tile_filter] };
        let spec = &t["spec"];
        let archived = spec["archived"].as_bool() == Some(true);
        let unprioritized = spec["unprioritized"].as_bool() != Some(false);
        let triage = names_triage(&dash["filters"], &triage_states) || names_triage(&t["filters"], &triage_states);
        let mut ids: Vec<String> = vec![];
        for issue in entities["issues"].as_array().into_iter().flatten() {
            let s = |k: &str| issue.get(k).and_then(Json::as_str);
            if !s("team_id").is_some_and(|t| domain.contains(t)) || s("trashed_at").is_some() {
                continue;
            }
            if s("archived_at").is_some() && !archived {
                continue;
            }
            if !triage && s("state_id").is_some_and(|st| triage_states.contains(st)) {
                continue;
            }
            if !unprioritized && issue["priority"].as_i64().unwrap_or(0) == 0 {
                continue;
            }
            if both.matches(issue, &snap, now_ms, &jiff::tz::TimeZone::UTC) {
                ids.push(s("id").unwrap_or_default().to_string());
            }
        }
        ids.sort();
        out.insert(t["id"].as_str().unwrap_or_default().to_string(), json!(ids));
    }
    Ok(out)
}

/// `GET /api/dashboards/{id}/data` for `viewer`: `{computed_at, tiles: {tile id: [issue ids]}}`,
/// from the cache when nothing it depends on changed. `None` when the viewer can't see it.
pub fn data(store: &Store, viewer: &str, id: &str) -> anyhow::Result<Option<Json>> {
    let found = store.with_conn(|c| -> rusqlite::Result<Option<(Json, Vec<Json>, Option<(String, String)>)>> {
        let Some(dash) = read_row(c, &DASHBOARDS, id)? else { return Ok(None) };
        if !sees_dashboard(c, viewer, &dash)? {
            return Ok(None);
        }
        let tiles = tiles_of(c, id)?;
        let cached = c.query_row("SELECT key, body FROM dashboard_data WHERE dashboard_id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        Ok(Some((dash, tiles, cached)))
    })?;
    let Some((dash, tiles, cached)) = found else { return Ok(None) };
    let key = data_key(&dash, &tiles);
    let body: Json = match cached.filter(|(k, _)| *k == key).and_then(|(_, b)| serde_json::from_str(&b).ok()) {
        Some(b) => b,
        None => {
            let now = store.now_ms();
            let all = store.bootstrap()?;
            let entities = &all["entities"];
            let domain = store.with_conn(|c| domain_teams(c, &dash))?;
            let tiles_out = compute(entities, &dash, &tiles, &domain, now).map_err(anyhow::Error::msg)?;
            let body = json!({ "computed_at": crate::time::format_ts(now), "tiles": tiles_out });
            store.with_conn(|c| {
                c.execute(
                    "INSERT INTO dashboard_data (dashboard_id, key, body, computed_ms) VALUES (?1, ?2, ?3, ?4) \
                     ON CONFLICT(dashboard_id) DO UPDATE SET key = excluded.key, body = excluded.body, computed_ms = excluded.computed_ms",
                    params![id, key, body.to_string(), now],
                )
            })?;
            body
        }
    };
    // What the viewer receives: only issues that are, now, in the dashboard's teams and in teams
    // the viewer sees. The cache keeps ids only: an issue moved into a private team since it was
    // computed drops out at once, before any refresh.
    let access = store.access_for(viewer)?;
    let all_ids: Vec<String> = body["tiles"].as_object().into_iter().flatten().flat_map(|(_, v)| v.as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string)).collect();
    let (teams, domain): (HashMap<String, String>, HashSet<String>) = store.with_conn(|c| -> rusqlite::Result<_> {
        let mut stmt = c.prepare("SELECT id, team_id FROM issues WHERE id IN (SELECT value FROM json_each(?1)) AND trashed_at IS NULL")?;
        let teams = stmt.query_map([json!(all_ids).to_string()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok((teams, domain_teams(c, &dash)?))
    })?;
    let mut tiles_out = Map::new();
    for (tile, ids) in body["tiles"].as_object().into_iter().flatten() {
        let kept: Vec<Json> = ids.as_array().into_iter().flatten().filter(|i| i.as_str().and_then(|i| teams.get(i)).is_some_and(|t| domain.contains(t) && access.sees_team(t))).cloned().collect();
        tiles_out.insert(tile.clone(), Json::Array(kept));
    }
    Ok(Some(json!({ "computed_at": body["computed_at"], "refreshed_at": dash["refreshed_at"], "tiles": tiles_out })))
}

pub fn router(store: Arc<Store>) -> Router {
    Router::new().route("/api/dashboards/{id}/data", get(data_route)).with_state(store)
}

async fn data_route(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let viewer = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match data(&store, &viewer, &id) {
        Ok(Some(body)) => crate::auth::reply(StatusCode::OK, body),
        Ok(None) => crate::auth::error(StatusCode::NOT_FOUND, format!("dashboard '{id}' does not exist")),
        Err(e) => crate::auth::internal(e),
    }
}
