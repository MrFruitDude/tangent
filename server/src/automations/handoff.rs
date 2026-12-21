//! Handing issues to outside agents by rule (AUTO-43), with a person's identity.
//!
//! An outside agent's session (`agent_apps`) names the person responsible for it (`creator_id`),
//! whose identity the agent works with. A delegation a person makes names that person; a
//! delegation made automatically names the issue's assignee instead:
//!
//! - **Triage rules** (`rules.rs`, action `delegate_id`): the issue must have been assigned to a
//!   teammate automatically while it arrived in triage, by a triage rule (this one or another) or
//!   by triage responsibility. An assignment that was already there (made by hand), or a rule
//!   whose condition only checks the assignee, gives no identity: the delegation is skipped and
//!   the issue's history says why (`rule_skipped`).
//! - **Automations** (tool `delegate_issue`): the issue must have an active teammate as assignee,
//!   which may be a manual assignment, or the automation assigns one in the same call. The
//!   write is made by Tangent's system user so the session names the assignee, not the
//!   automation's owner.

use crate::Store;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;

/// An installed agent by name (or id).
fn agent_named(c: &Connection, name: &str) -> Result<crate::agent_apps::Agent, String> {
    let ids: Vec<String> = c
        .prepare("SELECT id FROM users WHERE (lower(name) = lower(?1) OR id = ?1) AND active = 1")
        .and_then(|mut s| s.query_map([name], |r| r.get(0))?.collect())
        .map_err(|e| e.to_string())?;
    for id in ids {
        if let Some(a) = crate::agent_apps::agent(c, &id).map_err(|e| e.to_string())? {
            return Ok(a);
        }
    }
    Err(format!("no installed agent is called {name}"))
}

/// An active person (not an app or a guest) who can be assigned an issue of `team`.
fn active_teammate(c: &Connection, user: &str, team: &str) -> rusqlite::Result<bool> {
    let person: bool = c.query_row("SELECT COUNT(*) > 0 FROM users WHERE id = ?1 AND kind = 'person' AND active = 1", [user], |r| r.get(0))?;
    Ok(person && crate::access::Access::for_user(c, user)?.sees_team(team))
}

/// `delegate_issue {issue, agent, assignee?}` in an automation run.
pub fn delegate_issue(store: &Arc<Store>, user: &str, automation: &Json, args: &Map<String, Json>) -> Result<Json, String> {
    let a = |k: &str| args.get(k).and_then(Json::as_str).unwrap_or_default().trim().to_string();
    let (issue, agent, assignee) = store.with_conn(|c| -> Result<(Json, crate::agent_apps::Agent, String), String> {
        let issue = crate::lookup::issue(c, &a("issue"))?;
        let access = super::capabilities::run_access(c, user, automation).map_err(|e| e.to_string())?;
        if !access.sees_row(c, "issues", &issue).map_err(|e| e.to_string())? {
            return Err("no issue matches that".into());
        }
        let team = issue["team_id"].as_str().unwrap_or_default().to_string();
        let agent = agent_named(c, &a("agent"))?;
        if let Some(why) = crate::agent_apps::delegate_problem(c, &agent.user_id, Some(&team)).map_err(|e| e.to_string())? {
            return Err(why);
        }
        let assignee = if a("assignee").is_empty() {
            issue["assignee_id"].as_str().unwrap_or_default().to_string()
        } else {
            crate::lookup::user(c, &a("assignee"), user)?["id"].as_str().unwrap_or_default().to_string()
        };
        if assignee.is_empty() || !active_teammate(c, &assignee, &team).map_err(|e| e.to_string())? {
            return Err("assign the issue to an active teammate before handing it to an agent: the agent works with that person's identity".into());
        }
        Ok((issue, agent, assignee))
    })?;
    let id = issue["id"].as_str().unwrap_or_default().to_string();
    let mut data = Map::new();
    if issue["assignee_id"].as_str() != Some(assignee.as_str()) {
        data.insert("assignee_id".into(), json!(assignee));
    }
    data.insert("delegate_id".into(), json!(agent.user_id));
    store.ensure_system_user(crate::store::lifecycle::SYSTEM_USER, "Tangent", "#6E79D6").map_err(|e| e.to_string())?;
    let m: crate::store::Mutation = serde_json::from_value(json!({ "entity": "issues", "id": id, "kind": "update", "data": Json::Object(data) })).map_err(|e| e.to_string())?;
    store.mutate(crate::store::lifecycle::SYSTEM_USER, Some(super::CLIENT), &[m]).map_err(|e| e.message)?;
    let (session, name): (Option<String>, String) = store.with_conn(|c| {
        let s = c
            .query_row("SELECT id FROM agent_sessions WHERE issue_id = ?1 AND app_user_id = ?2 ORDER BY created_at DESC LIMIT 1", [&id, &agent.user_id], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        let n = c.query_row("SELECT name FROM users WHERE id = ?1", [&assignee], |r| r.get(0)).unwrap_or_default();
        (s, n)
    });
    Ok(json!({ "delegated": true, "issue": store.with_conn(|c| crate::lookup::identifier(c, &issue)), "agent": agent.name, "identity": name, "session": session }))
}
