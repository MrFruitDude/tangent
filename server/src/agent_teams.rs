//! Which teams a person's agents are in, and what each does there (`agent_teams`).
//!
//! - An agent joins, leaves and creates teams itself, with the MCP tools in `mcp_teams.rs`. It
//!   says in its own words what it does in the team (`role`).
//! - Being in a team says where an agent works. It gives no access: what an agent may read and
//!   change is decided by its person's access, as everywhere (`agent_identity.rs`).
//! - The person's own memberships (`team_members`, which decide what their sidebar shows) never
//!   change when an agent joins or leaves.
//! - Everyone who sees the team, except guests, sees which agents are in it. When their person
//!   loses sight of a team, their agents leave it.

use crate::agent_identity::{AGENT_IDENTITIES, Writer};
use crate::schema::{Entity, Kind::*, ro};
use crate::store::{Ctx, Store, delete_cascading, record};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value as Json, json};

pub static AGENT_TEAMS: Entity = Entity {
    name: "agent_teams",
    fields: &[
        ro("agent_id", Text),
        ro("team_id", Text),
        // What the agent does in this team, in its own words.
        ro("role", Text),
        ro("created_at", Text),
    ],
};

pub fn migrate(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_teams (
           id TEXT PRIMARY KEY,
           agent_id TEXT NOT NULL REFERENCES agent_identities(id) ON DELETE CASCADE,
           team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
           role TEXT,
           created_at TEXT NOT NULL,
           UNIQUE (agent_id, team_id)
         );
         CREATE INDEX IF NOT EXISTS agent_teams_team ON agent_teams(team_id);",
    )
}

/// Whether the agent said who it is.
pub fn introduced(c: &Connection, agent: &str) -> rusqlite::Result<bool> {
    Ok(c.query_row("SELECT introduced FROM agent_identities WHERE id = ?1", [agent], |r| r.get(0)).optional()? == Some(true))
}

/// Why `agent` can't be in teams. Agents that never said who they are share one stand-in, so a
/// membership would be everyone's.
pub fn known(c: &Connection, agent: &Writer) -> rusqlite::Result<Result<(), String>> {
    if !introduced(c, &agent.id)? {
        return Ok(Err(WHO.into()));
    }
    if crate::auth::role_of(c, &agent.owner)?.as_deref() == Some("guest") {
        return Ok(Err("a guest's agents can't be in teams".into()));
    }
    Ok(Ok(()))
}

pub const WHO: &str = "teams need to know who you are. Call introduce_yourself first, then pass the id it returns as `agent`";

/// Why `agent` can't join `team`, one its person sees. A team that people join only by
/// invitation, or through the company directory, takes agents of people who are in it.
fn refusal(c: &Connection, agent: &Writer, team: &str) -> rusqlite::Result<Option<String>> {
    let (closed, retired, deleted): (bool, bool, bool) =
        c.query_row("SELECT join_policy = 'invite' OR idp_group IS NOT NULL, retired_at IS NOT NULL, deleted_at IS NOT NULL FROM teams WHERE id = ?1", [team], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    if deleted || retired {
        return Ok(Some(format!("that team was {}, so nobody can join it", if deleted { "deleted" } else { "retired" })));
    }
    // An admin knows of private teams without seeing into them.
    if !crate::access::Access::for_user(c, &agent.owner)?.sees_team(team) {
        return Ok(Some("your person can't see what is in that team".into()));
    }
    if closed && !crate::access::is_team_member(c, team, &agent.owner)? && !crate::teams::manages(c, team, &agent.owner)? {
        return Ok(Some("only agents of people in this team can join it, and your person isn't in it".into()));
    }
    Ok(None)
}

/// Put `agent` in `team`, or change what it says it does there. `None` keeps what it said.
pub(crate) fn join(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, agent: &Writer, team: &str, role: Option<Option<&str>>) -> rusqlite::Result<Result<(), String>> {
    if let Err(why) = known(tx, agent)? {
        return Ok(Err(why));
    }
    if let Some(why) = refusal(tx, agent, team)? {
        return Ok(Err(why));
    }
    let had: Option<(String, Option<String>)> =
        tx.query_row("SELECT id, role FROM agent_teams WHERE agent_id = ?1 AND team_id = ?2", [&agent.id, team], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let id = match had {
        Some((id, had)) => {
            let Some(role) = role.filter(|r| *r != had.as_deref()) else { return Ok(Ok(())) };
            tx.execute("UPDATE agent_teams SET role = ?2 WHERE id = ?1", params![id, role])?;
            id
        }
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute("INSERT INTO agent_teams (id, agent_id, team_id, role, created_at) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, agent.id, team, role.flatten(), ctx.ts])?;
            id
        }
    };
    record(tx, ctx, &AGENT_TEAMS, &id, None)?;
    Ok(Ok(()))
}

/// Take `agent` out of `team`. False when it wasn't in it.
pub fn leave(store: &Store, agent: &Writer, team: &str) -> anyhow::Result<bool> {
    store.write_internal(&agent.owner, |tx, ctx| {
        let id: Option<String> = tx.query_row("SELECT id FROM agent_teams WHERE agent_id = ?1 AND team_id = ?2", [&agent.id, team], |r| r.get(0)).optional()?;
        if let Some(id) = &id {
            delete_cascading(tx, ctx, &AGENT_TEAMS, id, None)?;
        }
        Ok(id.is_some())
    })
}

pub fn is_in(c: &Connection, agent: &str, team: &str) -> rusqlite::Result<bool> {
    Ok(c.query_row("SELECT 1 FROM agent_teams WHERE agent_id = ?1 AND team_id = ?2", [agent, team], |_| Ok(())).optional()?.is_some())
}

/// The teams of one agent, as it reads them about itself.
pub fn teams_of(c: &Connection, agent: &str) -> rusqlite::Result<Vec<Json>> {
    c.prepare("SELECT t.key, t.name, a.role FROM agent_teams a JOIN teams t ON t.id = a.team_id WHERE a.agent_id = ?1 AND t.deleted_at IS NULL ORDER BY t.key")?
        .query_map([agent], |r| Ok(json!({ "key": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "role": r.get::<_, Option<String>>(2)? })))?
        .collect()
}

/// `team` is out of sight for some people now: their agents leave it.
pub(crate) fn drop_outsiders(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let rows: Vec<(String, String)> = tx
        .prepare(&format!("SELECT a.id, i.owner_id FROM agent_teams a JOIN {} i ON i.id = a.agent_id WHERE a.team_id = ?1", AGENT_IDENTITIES.name))?
        .query_map([team], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, owner) in rows {
        if !crate::access::Access::for_user(tx, &owner)?.sees_team(team) {
            delete_cascading(tx, ctx, &AGENT_TEAMS, &id, mid)?;
        }
    }
    Ok(())
}
