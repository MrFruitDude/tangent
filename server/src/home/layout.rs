//! Which widgets a home shows, in what order and how wide (`home_layouts`).
//!
//! One row per home, shared by everyone who sees that home: `home` for the workspace's and
//! `home-<team id>` for a team's. No row means the standard layout, which the clients know, so
//! "Reset to default" deletes the row. Admins arrange the workspace's home; a team's owners (and
//! admins) arrange the team's. It syncs like every other record, so a change shows at once
//! everywhere.
//!
//! `widgets` is `[{"kind": "glance", "width": "full"}, …]`. The server checks its shape and not
//! the kinds: a newer app may know widgets this server doesn't, and clients skip the ones they
//! don't know.

use crate::schema::{Entity, Kind::*, req, ro, w};
use crate::store::{Ctx, Mutation, MutationError, fail};
use rusqlite::{Connection, Transaction};
use serde_json::{Map, Value as Json, json};
use std::collections::HashSet;

pub static HOME_LAYOUTS: Entity = Entity {
    name: "home_layouts",
    fields: &[w("team_id", Text), req("widgets", Json), ro("updated_by", Text), ro("updated_at", Text)],
};

const MOST: usize = 24;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS home_layouts (
           id TEXT PRIMARY KEY,
           team_id TEXT REFERENCES teams(id) ON DELETE CASCADE,
           widgets TEXT NOT NULL,
           updated_by TEXT,
           updated_at TEXT
         );
         CREATE INDEX IF NOT EXISTS home_layouts_team ON home_layouts(team_id);",
    )
}

/// The id of a home's layout (`team` None: the workspace's).
pub fn id_of(team: Option<&str>) -> String {
    team.map_or_else(|| "home".into(), |t| format!("home-{t}"))
}

/// Before a create (`before` None), an update or a delete (`data` None).
pub(crate) fn before_write(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, before: Option<&Json>, data: Option<&mut Map<String, Json>>) -> Result<(), MutationError> {
    let team = match (before, &data) {
        (Some(b), _) => b["team_id"].as_str().map(str::to_string),
        (None, Some(d)) => d.get("team_id").and_then(Json::as_str).map(str::to_string),
        (None, None) => None,
    };
    may_arrange(tx, ctx, m, team.as_deref())?;
    let Some(data) = data else { return Ok(()) };
    if before.is_some_and(|b| data.get("team_id").is_some_and(|t| *t != b["team_id"])) {
        return fail(m, "a layout belongs to one home");
    }
    if before.is_none() && m.id != id_of(team.as_deref()) {
        return fail(m, format!("the layout of this home has the id '{}'", id_of(team.as_deref())));
    }
    if let Some(widgets) = data.get("widgets") {
        let clean = check(widgets).map_err(|why| MutationError { mutation_id: m.mutation_id.clone(), message: why })?;
        data.insert("widgets".into(), clean);
    }
    data.insert("updated_by".into(), if ctx.actor_id.is_empty() { Json::Null } else { json!(ctx.actor_id) });
    data.insert("updated_at".into(), json!(ctx.ts));
    Ok(())
}

fn may_arrange(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, team: Option<&str>) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") };
    if ctx.actor_id.is_empty() {
        return Ok(());
    }
    match team {
        Some(t) if crate::teams::manages(tx, t, ctx.actor_id).map_err(db)? => Ok(()),
        Some(_) => fail(m, "only the team's owners and admins can customize this page"),
        None if crate::auth::role_of(tx, ctx.actor_id).map_err(db)?.as_deref().is_some_and(crate::access::is_admin_role) => Ok(()),
        None => fail(m, "only admins can customize this page"),
    }
}

/// The widgets with nothing in them but a kind and a width, or what is wrong with them.
fn check(widgets: &Json) -> Result<Json, String> {
    let list = widgets.as_array().ok_or("widgets must be a list")?;
    if list.len() > MOST {
        return Err(format!("a page has at most {MOST} widgets"));
    }
    let mut seen = HashSet::new();
    let mut out = vec![];
    for w in list {
        let kind = w["kind"].as_str().filter(|k| !k.is_empty() && k.len() <= 40).ok_or("each widget needs a kind")?;
        let width = match w["width"].as_str() {
            Some("half") => "half",
            Some("full") | None => "full",
            Some(_) => return Err("a widget is half or full width".into()),
        };
        if !seen.insert(kind) {
            return Err(format!("the page already has the widget '{kind}'"));
        }
        out.push(json!({ "kind": kind, "width": width }));
    }
    Ok(Json::Array(out))
}
