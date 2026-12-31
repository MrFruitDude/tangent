//! Issues delegated to a person's own agents (`issues.delegate_agent_id`).
//!
//! - As with installed agents (`delegate_id`, agent_apps/), a person stays the assignee and the
//!   agent is the one working on the issue. It has a column of its own because everything that
//!   reads `delegate_id` takes it for a user: it starts a session, sends webhooks, and older apps
//!   look it up among the users. An issue has one delegate at most: setting either clears the other.
//! - Delegating to one of these agents only says who works on the issue. It starts, sends and
//!   prompts nothing. An agent that never looks isn't told.
//! - A person, or an agent of theirs, delegates to that person's agents, in teams the person sees.
//!   Anyone who may edit the issue can take the delegate away.
//! - It gives no access: what an agent may do is its person's access, as everywhere.
//! - When the agent's person leaves the workspace, becomes a guest or loses sight of the team, the
//!   issue has no delegate any more. That is an ordinary change, so its history keeps who it was.

use crate::access::Access;
use crate::agent_identity::{AGENT_IDENTITIES, is_one};
use crate::schema::ISSUES;
use crate::store::{Ctx, Mutation, MutationError, fail, record};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json};

pub const FIELD: &str = "delegate_agent_id";

fn owner_of(c: &Connection, agent: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT owner_id FROM agent_identities WHERE id = ?1", [agent], |r| r.get(0)).optional()
}

/// Why `agent` can't have an issue in `team` (`None`: it can). `issue` is set for one that stays
/// in its team, which its person may also see because it was shared with them.
fn problem(c: &Connection, agent: &str, team: &str, issue: Option<&str>) -> rusqlite::Result<Option<String>> {
    let Some(owner) = owner_of(c, agent)? else { return Ok(Some("no agent has that id".into())) };
    if !is_one(c, agent)? {
        return Ok(Some("that stands in for agents that never said who they are, so nobody would be responsible".into()));
    }
    let active: bool = c.query_row("SELECT active FROM users WHERE id = ?1", [&owner], |r| r.get(0)).optional()?.unwrap_or(false);
    if !active || crate::auth::role_of(c, &owner)?.as_deref() == Some("guest") {
        return Ok(Some("that agent's person can't be given work here".into()));
    }
    if !Access::for_user(c, &owner)?.sees_team(team) && !issue.map_or(Ok(false), |i| crate::access::user_sees_issue(c, &owner, i))? {
        return Ok(Some("that agent's person can't see this team".into()));
    }
    Ok(None)
}

/// Checks a new delegate, keeps the two kinds apart, and lets go of an agent whose person can't
/// follow the issue into another team. Runs after `agent_apps::before_write`, which turns an
/// installed agent picked as assignee into the delegate.
pub(crate) fn before_write(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: e.to_string() };
    if ctx.actor_id.is_empty() || m.kind == "delete" || !["delegate_id", FIELD, "team_id"].iter().any(|k| data.contains_key(*k)) {
        return Ok(());
    }
    let before: Option<(String, Option<String>)> =
        tx.query_row("SELECT team_id, delegate_agent_id FROM issues WHERE id = ?1", [&m.id], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db)?;
    let had = before.as_ref().and_then(|b| b.1.clone());
    let team = data.get("team_id").and_then(Json::as_str).or(before.as_ref().map(|b| b.0.as_str())).unwrap_or_default().to_string();
    let stays = before.as_ref().is_some_and(|b| b.0 == team).then_some(m.id.as_str());
    if let Some(agent) = data.get(FIELD).and_then(Json::as_str).map(str::to_string) {
        if data.get("delegate_id").is_some_and(Json::is_string) {
            return fail(m, "an issue has one delegate: pass delegate_id or delegate_agent_id, not both");
        }
        if had.as_deref() != Some(agent.as_str()) && owner_of(tx, &agent).map_err(db)?.is_some_and(|o| o != ctx.actor_id) {
            return fail(m, "only the person an agent works for can delegate issues to it");
        }
        if let Some(why) = problem(tx, &agent, &team, stays).map_err(db)? {
            return fail(m, why);
        }
        data.insert("delegate_id".into(), Json::Null);
    } else if data.get("delegate_id").is_some_and(Json::is_string) {
        data.insert(FIELD.into(), Json::Null);
    } else if let Some(agent) = had
        && stays.is_none()
        && problem(tx, &agent, &team, None).map_err(db)?.is_some()
    {
        data.insert(FIELD.into(), Json::Null);
    }
    Ok(())
}

fn clear(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issues: Vec<String>, mid: Option<&str>) -> rusqlite::Result<()> {
    for id in issues {
        tx.execute("UPDATE issues SET delegate_agent_id = NULL, updated_at = ?2 WHERE id = ?1", params![id, ctx.ts])?;
        record(tx, ctx, &ISSUES, &id, mid)?;
    }
    Ok(())
}

/// `person` left the workspace or became a guest: their agents are gone with them.
pub(crate) fn person_left(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, person: &str) -> rusqlite::Result<()> {
    let issues = tx
        .prepare(&format!("SELECT i.id FROM issues i JOIN {} a ON a.id = i.delegate_agent_id WHERE a.owner_id = ?1 ORDER BY i.id", AGENT_IDENTITIES.name))?
        .query_map([person], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    clear(tx, ctx, issues, None)
}

/// `team` is out of sight for some people now: their agents let go of its issues.
pub(crate) fn drop_outsiders(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let rows: Vec<(String, String)> = tx
        .prepare("SELECT id, delegate_agent_id FROM issues WHERE team_id = ?1 AND delegate_agent_id IS NOT NULL ORDER BY id")?
        .query_map([team], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut gone = vec![];
    for (issue, agent) in rows {
        if problem(tx, &agent, team, Some(&issue))?.is_some() {
            gone.push(issue);
        }
    }
    clear(tx, ctx, gone, mid)
}

/// Which delegate `name` is for `person` ("me": the agent that asks), as the column and the id.
/// An agent of theirs, by id or name, comes before an installed one.
pub fn named(c: &Connection, person: &str, name: &str) -> Result<(&'static str, String), String> {
    let name = name.trim();
    if name.eq_ignore_ascii_case("me") {
        let me = crate::agent_identity::current().filter(|a| a.owner == person).ok_or("say which agent you are: call introduce_yourself first, then pass the id it returns as `agent`")?;
        return Ok((FIELD, me.id));
    }
    let e = |e: rusqlite::Error| e.to_string();
    // Names can come back after a while (agent_identity.rs), so the one last heard from wins.
    let own = format!("SELECT id FROM agent_identities WHERE owner_id = ?1 AND (id = ?2 OR lower(name) = lower(?2)) AND {} ORDER BY id != ?2, updated_at DESC LIMIT 1", crate::agent_identity::ONE_AGENT);
    if let Some(id) = c.query_row(&own, [person, name], |r| r.get(0)).optional().map_err(e)? {
        return Ok((FIELD, id));
    }
    let installed = "SELECT id FROM users WHERE agent IS NOT NULL AND active = 1 AND (id = ?1 OR lower(name) = lower(?1))";
    let found: Option<String> = c.query_row(installed, [name], |r| r.get(0)).optional().map_err(e)?;
    found.map(|id| ("delegate_id", id)).ok_or_else(|| format!("no agent of yours and no installed agent is called {name}"))
}

/// An issue as it goes to webhooks: this delegate is for the people and agents of the workspace,
/// and a change of nothing else is no event.
pub(crate) fn unlisted(mut row: Json) -> Json {
    if let Some(o) = row.as_object_mut() {
        o.remove(FIELD);
    }
    row
}

/// Whether two versions of an issue differ in this delegate alone.
pub(crate) fn only_change(before: &Json, after: &Json) -> bool {
    // Versions from before this column existed don't have it.
    let same = |k: &str| before.get(k).unwrap_or(&Json::Null) == after.get(k).unwrap_or(&Json::Null);
    !same(FIELD) && before.as_object().is_some_and(|b| b.keys().all(|k| k == FIELD || k == "updated_at" || same(k)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_change_of_the_delegate_alone() {
        let a = json!({"title": "x", "delegate_agent_id": null, "updated_at": "1"});
        assert!(only_change(&a, &json!({"title": "x", "delegate_agent_id": "h", "updated_at": "2"})));
        assert!(only_change(&json!({"title": "x", "updated_at": "1"}), &json!({"title": "x", "delegate_agent_id": "h", "updated_at": "2"})));
        assert!(!only_change(&a, &json!({"title": "y", "delegate_agent_id": "h", "updated_at": "2"})));
        assert!(!only_change(&a, &json!({"title": "x", "delegate_agent_id": null, "updated_at": "2"})));
    }
}
