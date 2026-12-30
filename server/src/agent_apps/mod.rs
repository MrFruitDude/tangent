//! Agent apps (API-27…31, AI-39…42): outside agents that work in the workspace as their own
//! app user.
//!
//! - **Agent app users.** An OAuth app installed for the workspace (`actor=app`) with the
//!   `app:mentionable` or `app:assignable` scope is an agent. Its system user (`compat::apps`)
//!   never counts as a member; `users.agent` says it is one, what people can do with it
//!   (`mentionable`: `app:mentionable`, `assignable`: `app:assignable`) and which teams it
//!   reaches (`{"teams": null}` every team its install sees, or a list an admin picked; each
//!   viewer gets only the teams they see, `Access::redact`). Admins choose the reach when
//!   installing and change it later (`PUT /api/agents/{client}/teams`); the app user's access
//!   (`access.rs`) is narrowed to it, so an agent never sees more than that. Narrowing it ends
//!   the agent's sessions on issues it no longer reaches (`end_session`), and replies there no
//!   longer reach it; uninstalling ends every open session and clears its delegations.
//! - **Delegation.** `issues.delegate_id` names the agent working on an issue while a person
//!   stays the assignee. Assigning an issue to an agent delegates it instead (and makes the
//!   person assigning it the assignee when nobody is). Only an `app:assignable`
//!   install can be delegated to, and only an `app:mentionable` one starts a session when
//!   @mentioned.
//! - **Sessions** (`agent_sessions`): one unit of an agent's work, started by delegation, by an
//!   @mention in a comment or description, or by the agent itself through the API
//!   (`agentSessionCreateOnIssue` / `OnComment`). A session has a status (pending, active,
//!   awaitingInput, complete, error, stale, stopping), an optional title, a plan (a checklist
//!   with per-step status) and external links.
//! - **Timing**: a session waiting on its agent (after it started or after a
//!   prompt) with no activity from the agent for 10 seconds is marked unresponsive
//!   (`unresponsive_at`, a soft state the apps show; the status is unchanged). A session
//!   nothing happened in for 30 minutes goes `stale`. The agent can still answer later: its
//!   next activity revives the session (thought or action: `active`) and clears both. A
//!   session ended because the agent can no longer work on it (`end_session`: `stale` with
//!   `ended_at`) stays ended.
//! - **Activities** (`agent_activities`): the session's timeline. Agents publish thought,
//!   action, elicitation, response and error entries (thought and action may be ephemeral);
//!   people's replies in the session thread arrive as prompt entries. Signals: `stop` (a person
//!   asks the agent to stop), `auth` (an elicitation asking someone to link an account),
//!   `select` (an elicitation offering options), `continue` (a response that keeps the turn
//!   going). Responses, elicitations and errors are also posted as the app user's comments in
//!   the session's thread, so they read like any other reply.
//! - **Events.** Each new session and each prompt is sent to the app's webhook URL as an
//!   `AgentSessionEvent` (`created` / `prompted`) with the workspace and team guidance
//!   (`events.rs`), through `outbound.rs`.
//! - **Guidance** (AI-41): Markdown for every agent at the workspace level (the setting the
//!   built-in agent uses) and per team, each save kept as a revision; the team's wins.
//!
//! Sessions and activities sync like any entity (scoped to the issue's team) but only the
//! server writes them: people act through `/api/agent-sessions/*`, agents through GraphQL.

pub mod events;
pub(crate) mod board;
pub mod routes;

use crate::schema::{Entity, Kind::*, ro};
use crate::store::{Ctx, Mutation, MutationError, fail, read_row, record};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

pub static AGENT_SESSIONS: Entity = Entity {
    name: "agent_sessions",
    fields: &[
        ro("app_user_id", Text),
        ro("issue_id", Text),
        // The team of the issue, which decides who sees the session.
        ro("team_id", Text),
        // The root comment of the session's thread, and the comment that started it.
        ro("comment_id", Text),
        ro("source_comment_id", Text),
        // The person responsible for the session (who started it, or the assignee).
        ro("creator_id", Text),
        // `mention`, `delegation` or `api`.
        ro("source", Text),
        ro("status", Text),
        ro("summary", Text),
        // `{entries: [{content, status}], updatedAt}`, or null.
        ro("plan", Json),
        // `[{label, url}]`.
        ro("external_links", Json),
        ro("created_at", Text),
        ro("updated_at", Text),
        ro("started_at", Text),
        ro("ended_at", Text),
        ro("dismissed_at", Text),
        ro("dismissed_by", Text),
        // When the agent was found unresponsive: no activity 10 seconds after the session
        // started or was prompted. Cleared by the next activity.
        ro("unresponsive_at", Text),
    ],
};

pub static AGENT_ACTIVITIES: Entity = Entity {
    name: "agent_activities",
    fields: &[
        ro("session_id", Text),
        ro("team_id", Text),
        ro("user_id", Text),
        // thought, action, elicitation, response, error or prompt.
        ro("type", Text),
        ro("body", Text),
        // Actions: what the agent did, its target and an optional Markdown result.
        ro("action", Text),
        ro("parameter", Text),
        ro("result", Text),
        ro("reason_code", Text),
        ro("ephemeral", Bool),
        ro("signal", Text),
        ro("signal_metadata", Json),
        // The comment the activity came from (a prompt), or the one it was posted as.
        ro("source_comment_id", Text),
        ro("comment_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

pub static SESSION_DEPS: [(&Entity, &str, crate::schema::OnDelete); 1] = [(&AGENT_ACTIVITIES, "session_id", crate::schema::OnDelete::Cascade)];

pub const STATUSES: &[&str] = &["pending", "active", "awaitingInput", "complete", "error", "stale", "stopping"];
pub const ACTIVITY_TYPES: &[&str] = &["thought", "action", "elicitation", "response", "error", "prompt"];
pub const PLAN_STATUSES: &[&str] = &["pending", "inProgress", "completed", "canceled"];
/// Scopes that make an installed app an agent people can mention or delegate to.
pub const AGENT_SCOPES: &[&str] = &["app:mentionable", "app:assignable"];
/// Guidance is limited like the built-in agent's.
pub const MAX_GUIDANCE: usize = 8000;
/// A session waiting on its agent this long without an answer is unresponsive.
pub const UNRESPONSIVE_MS: i64 = 10_000;
/// A session nothing happened in for this long is stale.
pub const STALE_MS: i64 = 30 * 60_000;

const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS agent_sessions (
  id TEXT PRIMARY KEY,
  app_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  issue_id TEXT REFERENCES issues(id) ON DELETE CASCADE,
  team_id TEXT,
  comment_id TEXT,
  source_comment_id TEXT,
  creator_id TEXT,
  source TEXT NOT NULL,
  status TEXT NOT NULL,
  summary TEXT,
  plan TEXT,
  external_links TEXT NOT NULL DEFAULT '[]',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  started_at TEXT,
  ended_at TEXT,
  dismissed_at TEXT,
  dismissed_by TEXT
);
CREATE INDEX IF NOT EXISTS agent_sessions_issue ON agent_sessions(issue_id);
CREATE INDEX IF NOT EXISTS agent_sessions_comment ON agent_sessions(comment_id);
CREATE INDEX IF NOT EXISTS agent_sessions_updated ON agent_sessions(updated_at);
CREATE TABLE IF NOT EXISTS agent_activities (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
  team_id TEXT,
  user_id TEXT,
  type TEXT NOT NULL,
  body TEXT,
  action TEXT,
  parameter TEXT,
  result TEXT,
  reason_code TEXT,
  ephemeral INTEGER NOT NULL DEFAULT 0,
  signal TEXT,
  signal_metadata TEXT,
  source_comment_id TEXT,
  comment_id TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS agent_activities_session ON agent_activities(session_id, created_at);
CREATE TABLE IF NOT EXISTS agent_team_guidance (
  team_id TEXT PRIMARY KEY REFERENCES teams(id) ON DELETE CASCADE,
  body TEXT NOT NULL,
  updated_by TEXT,
  updated_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS agent_guidance_revisions (
  id TEXT PRIMARY KEY,
  team_id TEXT,
  body TEXT NOT NULL,
  author_id TEXT,
  created_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS agent_guidance_revisions_team ON agent_guidance_revisions(team_id, created_ms);
"#;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    board::migrate(conn)?;
    let has: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('app_installs') WHERE name = 'team_reach'", [], |r| r.get(0))?;
    if has == 0 {
        // NULL: every team the install sees. Otherwise a JSON list of team ids.
        conn.execute_batch("ALTER TABLE app_installs ADD COLUMN team_reach TEXT")?;
    }
    // Who may give the agent work (`owner`, or NULL for everyone in its teams, as before the
    // column existed), and whether its owner paused it.
    for (name, decl) in [("work_from", "TEXT"), ("paused", "INTEGER NOT NULL DEFAULT 0")] {
        let has: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('app_installs') WHERE name = ?1", [name], |r| r.get(0))?;
        if has == 0 {
            conn.execute_batch(&format!("ALTER TABLE app_installs ADD COLUMN {name} {decl}"))?;
        }
    }
    conn.execute_batch(MIGRATIONS)?;
    let has: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('agent_sessions') WHERE name = 'unresponsive_at'", [], |r| r.get(0))?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE agent_sessions ADD COLUMN unresponsive_at TEXT")?;
    }
    let has: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('agent_sessions') WHERE name = 'person_started'", [], |r| r.get(0))?;
    if has == 0 {
        // 1 when the session's person started it themselves (delegated the issue or mentioned
        // the agent), not an agent on their behalf. Not synced: commit signing reads it.
        // Existing sessions: the op that created the row tells who did.
        conn.execute_batch(
            "ALTER TABLE agent_sessions ADD COLUMN person_started INTEGER NOT NULL DEFAULT 0;
             UPDATE agent_sessions SET person_started = 1 WHERE creator_id IS NOT NULL AND creator_id = (
               SELECT o.actor_id FROM ops o WHERE o.entity = 'agent_sessions' AND o.entity_id = agent_sessions.id ORDER BY o.seq LIMIT 1);",
        )?;
    }
    Ok(())
}

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

fn s<'a>(row: &'a Json, k: &str) -> Option<&'a str> {
    row.get(k).and_then(Json::as_str)
}

// ---- who is an agent ---------------------------------------------------------------------

/// Whether `id` is a person (not an app or connector user).
pub fn is_person(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(c.query_row("SELECT kind = 'person' FROM users WHERE id = ?1", [id], |r| r.get(0)).optional()?.unwrap_or(false))
}

/// An installed agent: its app user and the teams it reaches (`None`: every team it sees).
#[derive(Clone, Debug)]
pub struct Agent {
    pub user_id: String,
    pub client_id: String,
    pub name: String,
    pub teams: Option<Vec<String>>,
    /// `app:mentionable`: an @mention starts (or prompts) a session.
    pub mentionable: bool,
    /// `app:assignable`: issues can be delegated to it.
    pub assignable: bool,
    /// The person who connected it through the sign-in page. It works with their access and stops
    /// when their account does. `None` for an app an admin installed for the workspace.
    pub owner: Option<String>,
    /// Only its owner may give it work.
    pub private: bool,
    pub paused: bool,
}
impl Agent {
    /// Whether `user` may give it work: a person, or an agent that belongs to the same person.
    pub fn works_for(&self, c: &Connection, user: &str) -> rusqlite::Result<bool> {
        Ok(!self.private || self.owner.is_some() && (self.owner.as_deref() == Some(user) || agent(c, user)?.is_some_and(|a| a.owner == self.owner)))
    }
}

fn has_scope(scopes: &str, scope: &str) -> bool {
    scopes.split_whitespace().any(|s| s == scope)
}

/// The person an agent belongs to, while they may have one: an active member or admin.
pub(crate) fn active_owner(c: &Connection, owner: Option<&str>) -> rusqlite::Result<bool> {
    let Some(owner) = owner else { return Ok(false) };
    Ok(crate::auth::role_of(c, owner)?.is_some_and(|role| role != "guest"))
}

/// The agent behind `user`, if that user is an installed agent app's user. An agent whose owner
/// has left or become a guest is none.
pub fn agent(c: &Connection, user: &str) -> rusqlite::Result<Option<Agent>> {
    match connected_agent(c, user)? {
        Some(a) if a.owner.is_some() && !active_owner(c, a.owner.as_deref())? => Ok(None),
        found => Ok(found),
    }
}

/// `agent`, also when its owner can no longer have one, so that an admin can still remove it.
pub(crate) fn connected_agent(c: &Connection, user: &str) -> rusqlite::Result<Option<Agent>> {
    type Row = (String, String, String, Option<String>, bool, Option<String>, Option<String>, bool);
    let row: Option<Row> = c
        .query_row(
            "SELECT a.client_id, u.name, i.scopes, i.team_reach, a.dynamic, i.installer_id, i.work_from, i.paused FROM oauth_apps a JOIN app_installs i ON i.client_id = a.client_id \
             JOIN users u ON u.id = a.actor_user_id WHERE a.actor_user_id = ?1 AND u.active = 1",
            [user],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
        )
        .optional()?;
    Ok(row.and_then(|(client_id, name, scopes, reach, dynamic, installer, work_from, paused)| {
        scopes.split_whitespace().any(|s| AGENT_SCOPES.contains(&s)).then(|| Agent {
            user_id: user.to_string(),
            client_id,
            name,
            teams: reach.and_then(|r| serde_json::from_str(&r).ok()),
            mentionable: has_scope(&scopes, "app:mentionable"),
            assignable: has_scope(&scopes, "app:assignable"),
            // An empty owner is nobody: an agent that lost the record of its person stops too.
            owner: dynamic.then(|| installer.unwrap_or_default()),
            private: work_from.is_some(),
            paused,
        })
    }))
}

/// Whether the agent may work in `team`: its reach includes it and its install sees it.
pub fn reaches(c: &Connection, a: &Agent, team: &str) -> rusqlite::Result<bool> {
    if a.teams.as_ref().is_some_and(|t| !t.iter().any(|x| x == team)) {
        return Ok(false);
    }
    Ok(crate::access::Access::for_user(c, &a.user_id)?.sees_team(team))
}

/// Keep `users.agent` in step with the install (`{"teams", "mentionable", "assignable",
/// "client_id"}` for an agent, else null).
pub(crate) fn sync_user(store: &crate::Store, client_id: &str) -> anyhow::Result<()> {
    store.write_internal("", |tx, ctx| sync_user_tx(tx, ctx, client_id))
}

pub(crate) fn sync_user_tx(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, client_id: &str) -> rusqlite::Result<()> {
    let row: Option<(Option<String>, Option<String>, Option<Option<String>>, Option<String>, Option<bool>, Option<String>)> = tx
        .query_row(
            "SELECT a.actor_user_id, i.scopes, CASE WHEN i.client_id IS NULL THEN NULL ELSE i.team_reach END, CASE WHEN i.work_from IS NOT NULL THEN i.installer_id END, i.paused, i.installer_id FROM oauth_apps a LEFT JOIN app_installs i ON i.client_id = a.client_id WHERE a.client_id = ?1",
            [client_id],
            |r| Ok((r.get(0)?, r.get(1)?, Some(r.get(2)?), r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()?;
    let Some((Some(user), scopes, reach, only, paused, owner)) = row else { return Ok(()) };
    let scopes = scopes.unwrap_or_default();
    let is_agent = scopes.split_whitespace().any(|x| AGENT_SCOPES.contains(&x));
    let value = if is_agent {
        let teams: Option<Json> = reach.flatten().and_then(|r| serde_json::from_str(&r).ok());
        let mut value = json!({
            "teams": teams,
            "mentionable": has_scope(&scopes, "app:mentionable"),
            "assignable": has_scope(&scopes, "app:assignable"),
            "client_id": client_id,
        });
        // Whose agent it is, shown next to its name.
        if let Some(owner) = owner {
            value["owner_id"] = json!(owner);
        }
        if let Some(only) = only {
            value["only_for"] = json!(only);
        }
        if paused == Some(true) {
            value["paused"] = json!(true);
        }
        Some(value.to_string())
    } else {
        None
    };
    let current: Option<String> = tx.query_row("SELECT agent FROM users WHERE id = ?1", [&user], |r| r.get(0)).optional()?.flatten();
    if current != value {
        tx.execute("UPDATE users SET agent = ?1 WHERE id = ?2", params![value, user])?;
        record(tx, ctx, &crate::schema::USERS, &user, None)?;
    }
    Ok(())
}

// ---- sessions and activities ---------------------------------------------------------------

/// Start a session for `agent` on `issue_id` (and the thread `comment_id`, when a comment
/// started it). Returns the new session's id.
#[allow(clippy::too_many_arguments)]
pub(crate) fn start_session(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    app_user: &str,
    issue_id: &str,
    comment_id: Option<&str>,
    source_comment_id: Option<&str>,
    creator: Option<&str>,
    source: &str,
    status: &str,
    external_links: &Json,
) -> rusqlite::Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    let team: Option<String> = tx.query_row("SELECT team_id FROM issues WHERE id = ?1", [issue_id], |r| r.get(0)).optional()?;
    let started = (status == "active").then(|| ctx.ts.clone());
    // The person responsible started it only when they are the one writing (a delegation or a
    // mention of theirs); an agent that opens a session on someone's comment, or hands an issue
    // to another agent, names a person who did not.
    let person_started = creator.is_some_and(|c| !ctx.actor_id.is_empty() && c == ctx.actor_id);
    tx.execute(
        "INSERT INTO agent_sessions (id, app_user_id, issue_id, team_id, comment_id, source_comment_id, creator_id, source, status, external_links, created_at, updated_at, started_at, person_started) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12, ?13)",
        params![id, app_user, issue_id, team, comment_id, source_comment_id, creator, source, status, external_links.to_string(), ctx.ts, started, person_started],
    )?;
    record(tx, ctx, &AGENT_SESSIONS, &id, None)?;
    Ok(id)
}

/// One new activity's fields.
#[derive(Default, Clone, Debug)]
pub struct NewActivity {
    pub id: Option<String>,
    pub kind: String,
    pub user_id: String,
    pub body: Option<String>,
    pub action: Option<String>,
    pub parameter: Option<String>,
    pub result: Option<String>,
    pub reason_code: Option<String>,
    pub ephemeral: bool,
    pub signal: Option<String>,
    pub signal_metadata: Option<Json>,
    pub source_comment_id: Option<String>,
    pub comment_id: Option<String>,
}

/// The status a session moves to after `a`, from `current`.
fn next_status(current: &str, a: &NewActivity) -> &'static str {
    match (a.kind.as_str(), a.signal.as_deref()) {
        ("prompt", Some("stop")) => "stopping",
        ("prompt", _) => "pending",
        ("elicitation", _) => "awaitingInput",
        ("response", Some("continue")) => "active",
        ("response", _) => "complete",
        ("error", _) => "error",
        // Progress: a stopping session stays stopping until the agent answers.
        _ if current == "stopping" => "stopping",
        _ => "active",
    }
}

/// Add an activity to `session_id` and move the session's status. Returns the activity id.
pub(crate) fn add_activity(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, session_id: &str, a: &NewActivity) -> rusqlite::Result<String> {
    let id = a.id.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let (team, status): (Option<String>, String) = tx.query_row("SELECT team_id, status FROM agent_sessions WHERE id = ?1", [session_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    tx.execute(
        "INSERT INTO agent_activities (id, session_id, team_id, user_id, type, body, action, parameter, result, reason_code, ephemeral, signal, signal_metadata, source_comment_id, comment_id, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16)",
        params![
            id,
            session_id,
            team,
            a.user_id,
            a.kind,
            a.body,
            a.action,
            a.parameter,
            a.result,
            a.reason_code,
            a.ephemeral,
            a.signal,
            a.signal_metadata.as_ref().map(Json::to_string),
            a.source_comment_id,
            a.comment_id,
            ctx.ts
        ],
    )?;
    record(tx, ctx, &AGENT_ACTIVITIES, &id, None)?;
    let next = next_status(&status, a);
    // Any activity answers (or restarts) the unresponsive clock.
    let mut sets = vec!["status = ?2", "updated_at = ?3", "unresponsive_at = NULL"];
    if next == "active" && status != "active" {
        sets.push("started_at = ?3");
    }
    if next == "complete" {
        sets.push("ended_at = ?3");
    } else if matches!(next, "active" | "pending" | "stopping") {
        sets.push("ended_at = NULL");
    }
    // Entering error clears the plan.
    if next == "error" {
        sets.push("plan = NULL");
    }
    tx.execute(&format!("UPDATE agent_sessions SET {} WHERE id = ?1", sets.join(", ")), params![session_id, next, ctx.ts])?;
    record(tx, ctx, &AGENT_SESSIONS, session_id, None)?;
    Ok(id)
}

/// A session's own row, if it exists.
pub fn session(c: &Connection, id: &str) -> rusqlite::Result<Option<Json>> {
    read_row(c, &AGENT_SESSIONS, id)
}

// ---- hooks in the write path (`store.rs`) ----------------------------------------------------

/// Sessions and activities are the server's; assigning an issue to an agent delegates it.
pub(crate) fn before_write(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if matches!(entity.name, "agent_sessions" | "agent_activities") {
        return fail(m, format!("{} are written by the server; use /api/agent-sessions or the agent API", entity.name));
    }
    if entity.name != "issues" || ctx.actor_id.is_empty() {
        return Ok(());
    }
    // An agent picked as assignee becomes the delegate; a person stays (or becomes) assignee.
    if let Some(assignee) = data.get("assignee_id").and_then(Json::as_str).map(str::to_string)
        && agent(tx, &assignee).map_err(db(m))?.is_some()
    {
        data.insert("delegate_id".into(), json!(assignee));
        let before_assignee: Option<String> = if m.kind == "update" {
            tx.query_row("SELECT assignee_id FROM issues WHERE id = ?1", [&m.id], |r| r.get(0)).optional().map_err(db(m))?.flatten()
        } else {
            None
        };
        let me_person = is_person(tx, ctx.actor_id).map_err(db(m))?;
        match before_assignee {
            Some(_) => {
                data.remove("assignee_id");
            }
            None if me_person => {
                data.insert("assignee_id".into(), json!(ctx.actor_id));
            }
            None => {
                data.remove("assignee_id");
            }
        }
    }
    if let Some(d) = data.get("delegate_id").and_then(Json::as_str).map(str::to_string) {
        let team = match data.get("team_id").and_then(Json::as_str) {
            Some(t) => Some(t.to_string()),
            None => tx.query_row("SELECT team_id FROM issues WHERE id = ?1", [&m.id], |r| r.get(0)).optional().map_err(db(m))?,
        };
        let before: Option<String> = tx.query_row("SELECT delegate_id FROM issues WHERE id = ?1", [&m.id], |r| r.get(0)).optional().map_err(db(m))?.flatten();
        let new = before.as_deref() != Some(d.as_str());
        let why = if new { handing_problem(tx, &d, team.as_deref(), ctx.actor_id) } else { delegate_problem(tx, &d, team.as_deref()) };
        if let Some(why) = why.map_err(db(m))? {
            return fail(m, why);
        }
    }
    Ok(())
}

/// Why `user` can't be delegated an issue in `team` (`None`: it can). The checks `before_write`
/// makes: an installed agent, delegation allowed, and the team in its reach.
pub fn delegate_problem(c: &Connection, user: &str, team: Option<&str>) -> rusqlite::Result<Option<String>> {
    let Some(a) = agent(c, user)? else { return Ok(Some("only an installed agent can be delegated an issue".into())) };
    if !a.assignable {
        return Ok(Some(format!("{} can't be delegated issues: it was installed to be mentioned only", a.name)));
    }
    if let Some(team) = team
        && !reaches(c, &a, team)?
    {
        return Ok(Some(format!("{} can't work in this team; an admin can add the team to the agent's reach", a.name)));
    }
    Ok(None)
}

/// Why `by` can't hand `user` an issue in `team` now: `delegate_problem`, and whether the agent
/// takes work at the moment, and from them.
pub fn handing_problem(c: &Connection, user: &str, team: Option<&str>, by: &str) -> rusqlite::Result<Option<String>> {
    if let Some(why) = delegate_problem(c, user, team)? {
        return Ok(Some(why));
    }
    let Some(a) = agent(c, user)? else { return Ok(None) };
    if a.paused {
        return Ok(Some(format!("{} is paused", a.name)));
    }
    if !a.works_for(c, by)? {
        return Ok(Some(format!("{} takes work only from the person who connected it", a.name)));
    }
    Ok(None)
}

/// Drop a template's preset agent from an issue create (`data`) when `by` can't hand it the
/// issue: uninstalled, mention-only, out of the team's reach, paused, or only for its owner. The issue is still filed, without the agent, as the composer leaves out an agent
/// that isn't available. Returns a note saying which agent was skipped and why.
pub fn skip_unavailable_delegate(c: &Connection, by: &str, data: &mut Map<String, Json>) -> rusqlite::Result<Option<String>> {
    let Some(d) = data.get("delegate_id").and_then(Json::as_str).map(str::to_string) else { return Ok(None) };
    let team = data.get("team_id").and_then(Json::as_str).map(str::to_string);
    let Some(why) = handing_problem(c, &d, team.as_deref(), by)? else { return Ok(None) };
    data.remove("delegate_id");
    let name: Option<String> = c.query_row("SELECT name FROM users WHERE id = ?1", [&d], |r| r.get(0)).optional()?;
    let name = name.unwrap_or_else(|| "an agent that no longer exists".into());
    let why = if why.starts_with("only an installed agent") { "it is no longer installed".to_string() } else { why };
    Ok(Some(format!("skipped the template's agent {name}: {why}")))
}

/// Start sessions for delegation and mentions, and turn replies in a session thread into prompts.
pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> Result<(), MutationError> {
    if ctx.actor_id.is_empty() {
        return Ok(());
    }
    if !is_person(tx, ctx.actor_id).map_err(db(m))? {
        // An app (an agent or an integration acting as itself) that delegates an issue to
        // another agent hands it work, as a person would: that agent gets a delegation session,
        // with the issue's assignee as the person responsible. Mentions and replies by apps
        // start nothing, so agents don't set each other off.
        if entity.name == "issues"
            && let Some(after) = read_row(tx, entity, &m.id).map_err(db(m))?
            && !after["trashed_at"].is_string()
        {
            let delegate = s(&after, "delegate_id");
            if let Some(d) = delegate
                && d != ctx.actor_id
                && before.and_then(|b| s(b, "delegate_id")) != Some(d)
                && open_session(tx, d, &m.id, None).map_err(db(m))?.is_none()
            {
                let creator = s(&after, "assignee_id").map(str::to_string);
                start_session(tx, ctx, d, &m.id, None, None, creator.as_deref(), "delegation", "pending", &json!([])).map_err(db(m))?;
            }
            // Removing the delegate dismisses its open sessions on the issue, whoever writes it:
            // an agent that hands the issue on (A to B) or clears its own delegation too.
            if let Some(old) = before.and_then(|b| s(b, "delegate_id"))
                && delegate != Some(old)
            {
                dismiss_open(tx, ctx, old, &m.id).map_err(db(m))?;
            }
        }
        return Ok(());
    }
    match entity.name {
        "issues" => {
            let Some(after) = read_row(tx, entity, &m.id).map_err(db(m))? else { return Ok(()) };
            if after["trashed_at"].is_string() {
                return Ok(());
            }
            let delegate = s(&after, "delegate_id");
            if let Some(d) = delegate
                && before.and_then(|b| s(b, "delegate_id")) != Some(d)
            {
                let creator = Some(ctx.actor_id.to_string());
                if open_session(tx, d, &m.id, None).map_err(db(m))?.is_none() {
                    start_session(tx, ctx, d, &m.id, None, None, creator.as_deref(), "delegation", "pending", &json!([])).map_err(db(m))?;
                }
            }
            // Removing the delegate dismisses its open sessions on the issue.
            if let Some(old) = before.and_then(|b| s(b, "delegate_id"))
                && delegate != Some(old)
            {
                dismiss_open(tx, ctx, old, &m.id).map_err(db(m))?;
            }
            let old: Vec<String> = before.map(|b| crate::inbox::mentioned_user_ids(s(b, "description").unwrap_or(""))).unwrap_or_default();
            for user in crate::inbox::mentioned_user_ids(s(&after, "description").unwrap_or("")) {
                if old.contains(&user) {
                    continue;
                }
                let Some(a) = agent(tx, &user).map_err(db(m))?.filter(|a| a.mentionable) else { continue };
                if !reaches(tx, &a, s(&after, "team_id").unwrap_or_default()).map_err(db(m))? {
                    continue;
                }
                if open_session(tx, &a.user_id, &m.id, None).map_err(db(m))?.is_none() {
                    start_session(tx, ctx, &a.user_id, &m.id, None, None, Some(ctx.actor_id), "mention", "pending", &json!([])).map_err(db(m))?;
                }
            }
        }
        "comments" if m.kind == "create" => {
            let Some(c) = read_row(tx, entity, &m.id).map_err(db(m))? else { return Ok(()) };
            let Some(issue_id) = s(&c, "issue_id").map(str::to_string) else { return Ok(()) };
            let team: Option<String> = tx.query_row("SELECT team_id FROM issues WHERE id = ?1", [&issue_id], |r| r.get(0)).optional().map_err(db(m))?;
            let root = s(&c, "parent_id").unwrap_or(&m.id).to_string();
            let body = s(&c, "body").unwrap_or("").to_string();
            let mut prompted: Vec<String> = vec![];
            for user in crate::inbox::mentioned_user_ids(&body) {
                let Some(a) = agent(tx, &user).map_err(db(m))?.filter(|a| a.mentionable) else { continue };
                if !reaches(tx, &a, team.as_deref().unwrap_or_default()).map_err(db(m))? {
                    continue;
                }
                match open_session(tx, &a.user_id, &issue_id, Some(&root)).map_err(db(m))? {
                    Some(sid) => {
                        prompt(tx, ctx, &sid, &body, Some(&m.id), None).map_err(db(m))?;
                        prompted.push(sid);
                    }
                    None => {
                        let sid = start_session(tx, ctx, &a.user_id, &issue_id, Some(&root), Some(&m.id), Some(ctx.actor_id), "mention", "pending", &json!([])).map_err(db(m))?;
                        prompted.push(sid);
                    }
                }
            }
            // A reply in a session's thread prompts that session's agent.
            if s(&c, "parent_id").is_some() {
                let sessions: Vec<String> = tx
                    .prepare("SELECT id FROM agent_sessions WHERE comment_id = ?1 AND dismissed_at IS NULL AND NOT (status = 'stale' AND ended_at IS NOT NULL)")
                    .and_then(|mut st| st.query_map([&root], |r| r.get(0))?.collect())
                    .map_err(db(m))?;
                for sid in sessions.into_iter().filter(|sid| !prompted.contains(sid)) {
                    prompt(tx, ctx, &sid, &body, Some(&m.id), None).map_err(db(m))?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// The agent's session on this issue (and thread) that is not dismissed or ended for good
/// (`stale`), if any.
fn open_session(c: &Connection, app_user: &str, issue_id: &str, thread: Option<&str>) -> rusqlite::Result<Option<String>> {
    match thread {
        Some(t) => c
            .query_row(
                "SELECT id FROM agent_sessions WHERE app_user_id = ?1 AND issue_id = ?2 AND comment_id = ?3 AND dismissed_at IS NULL AND NOT (status = 'stale' AND ended_at IS NOT NULL)",
                params![app_user, issue_id, t],
                |r| r.get(0),
            )
            .optional(),
        None => c
            .query_row(
                "SELECT id FROM agent_sessions WHERE app_user_id = ?1 AND issue_id = ?2 AND source != 'mention' AND dismissed_at IS NULL AND status NOT IN ('complete', 'error', 'stale') \
                 UNION ALL SELECT id FROM agent_sessions WHERE app_user_id = ?1 AND issue_id = ?2 AND comment_id IS NULL AND dismissed_at IS NULL AND status NOT IN ('complete', 'error', 'stale') LIMIT 1",
                params![app_user, issue_id],
                |r| r.get(0),
            )
            .optional(),
    }
}

/// A person's message to the session's agent (a reply, a choice, or a stop request). The agent's
/// current reach is checked first: when it can no longer work on the session's issue (its reach
/// was narrowed, or it was uninstalled) the session ends instead (`end_session`) and `None` is
/// returned.
pub(crate) fn prompt(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, session_id: &str, body: &str, source_comment: Option<&str>, signal: Option<&str>) -> rusqlite::Result<Option<String>> {
    let (app_user, team, status, ended): (String, Option<String>, String, Option<String>) =
        tx.query_row("SELECT app_user_id, team_id, status, ended_at FROM agent_sessions WHERE id = ?1", [session_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    if app_user == crate::ai::CODER {
        // The worker seals the last revision and starts publication in one transaction.
        // Never acknowledge a redirect that arrived after that boundary.
        if !matches!(status.as_str(), "active" | "pending" | "awaitingInput")
            || source_comment.is_some()
            || !tx.query_row(
                "SELECT creator_id=?2 AND dismissed_at IS NULL AND NOT EXISTS
                 (SELECT 1 FROM agent_activities WHERE session_id=?1 AND signal='publishing')
                 FROM agent_sessions WHERE id=?1",
                params![session_id, ctx.actor_id], |r| r.get::<_,bool>(0))? {
            return Ok(None);
        }
        let activity = if signal == Some("stop") {
            NewActivity { kind: "error".into(), user_id: app_user, body: Some("Stopped by request.".into()), ..Default::default() }
        } else {
            NewActivity { kind: "prompt".into(), user_id: ctx.actor_id.into(), body: Some(body.into()), ..Default::default() }
        };
        return add_activity(tx, ctx, session_id, &activity).map(Some);
    }
    // Ended for good (the agent can no longer work on it); a session that only went stale
    // from silence can still be prompted.
    if status == "stale" && ended.is_some() {
        return Ok(None);
    }
    match agent(tx, &app_user)? {
        Some(a) if reaches(tx, &a, team.as_deref().unwrap_or_default())? => {}
        found => {
            let why = match found {
                Some(a) => format!("{} can no longer work in this team, so it stopped working on this session.", a.name),
                None => "This agent was uninstalled, so it stopped working on this session.".to_string(),
            };
            end_session(tx, ctx, session_id, &app_user, &why)?;
            return Ok(None);
        }
    }
    add_activity(
        tx,
        ctx,
        session_id,
        &NewActivity {
            kind: "prompt".into(),
            user_id: ctx.actor_id.to_string(),
            body: Some(body.to_string()),
            signal: signal.map(str::to_string),
            source_comment_id: source_comment.map(str::to_string),
            ..Default::default()
        },
    )
    .map(Some)
}

/// End a session its agent can no longer work on (uninstalled, or the issue's team left its
/// reach): an `error` activity from the agent's user saying why, and the session goes `stale`,
/// The state for a session its agent will not answer. Its plan is kept.
pub(crate) fn end_session(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, session_id: &str, app_user: &str, why: &str) -> rusqlite::Result<()> {
    let team: Option<String> = tx.query_row("SELECT team_id FROM agent_sessions WHERE id = ?1", [session_id], |r| r.get(0))?;
    let id = uuid::Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO agent_activities (id, session_id, team_id, user_id, type, body, ephemeral, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 'error', ?5, 0, ?6, ?6)",
        params![id, session_id, team, app_user, why, ctx.ts],
    )?;
    record(tx, ctx, &AGENT_ACTIVITIES, &id, None)?;
    tx.execute("UPDATE agent_sessions SET status = 'stale', ended_at = ?2, updated_at = ?2 WHERE id = ?1", params![session_id, ctx.ts])?;
    record(tx, ctx, &AGENT_SESSIONS, session_id, None)
}

/// The agent's sessions that are still open (not ended, not dismissed): (id, team).
fn open_sessions_of(tx: &Transaction<'_>, app_user: &str) -> rusqlite::Result<Vec<(String, Option<String>)>> {
    tx.prepare("SELECT id, team_id FROM agent_sessions WHERE app_user_id = ?1 AND dismissed_at IS NULL AND status NOT IN ('complete', 'error', 'stale') ORDER BY created_at, rowid")?
        .query_map([app_user], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

/// After an agent's reach changed: end its open sessions on issues outside the new reach.
pub(crate) fn after_reach_change(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, client_id: &str) -> rusqlite::Result<()> {
    let user: Option<String> = tx.query_row("SELECT actor_user_id FROM oauth_apps WHERE client_id = ?1", [client_id], |r| r.get(0)).optional()?.flatten();
    let Some(user) = user else { return Ok(()) };
    let Some(a) = agent(tx, &user)? else { return Ok(()) };
    for (sid, team) in open_sessions_of(tx, &user)? {
        if !reaches(tx, &a, team.as_deref().unwrap_or_default())? {
            end_session(tx, ctx, &sid, &user, &format!("{} can no longer work in this team, so it stopped working on this session.", a.name))?;
        }
    }
    Ok(())
}

/// Before an app is uninstalled (its install row still exists): end the open sessions of its
/// agent and clear the issues delegated to it, each an ordinary issue change (history shows the
/// delegate removed).
pub(crate) fn before_uninstall(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, client_id: &str) -> rusqlite::Result<()> {
    let row: Option<(Option<String>, String)> =
        tx.query_row("SELECT a.actor_user_id, a.name FROM oauth_apps a WHERE a.client_id = ?1", [client_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((Some(user), name)) = row else { return Ok(()) };
    for (sid, _) in open_sessions_of(tx, &user)? {
        end_session(tx, ctx, &sid, &user, &format!("{name} was uninstalled, so it stopped working on this session."))?;
    }
    let issues: Vec<String> = tx.prepare("SELECT id FROM issues WHERE delegate_id = ?1 ORDER BY id")?.query_map([&user], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    for id in issues {
        tx.execute("UPDATE issues SET delegate_id = NULL, updated_at = ?2 WHERE id = ?1", params![id, ctx.ts])?;
        record(tx, ctx, &crate::schema::ISSUES, &id, None)?;
    }
    Ok(())
}

/// Server tick for session timing: sessions waiting on their agent for 10 seconds without an
/// answer become unresponsive; sessions nothing happened in for 30 minutes go stale (not
/// ended: the agent's next activity revives them).
pub(crate) fn tick(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    type Row = (String, String, Option<String>, String, Option<String>, Option<String>, Option<String>);
    let rows: Vec<Row> = tx
        .prepare(
            "SELECT s.id, s.status, s.unresponsive_at, s.created_at,
                    (SELECT MAX(created_at) FROM agent_activities a WHERE a.session_id = s.id),
                    (SELECT MAX(created_at) FROM agent_activities a WHERE a.session_id = s.id AND a.type = 'prompt'),
                    (SELECT MAX(created_at) FROM agent_activities a WHERE a.session_id = s.id AND a.user_id = s.app_user_id)
             FROM agent_sessions s WHERE s.dismissed_at IS NULL AND s.status IN ('pending', 'active', 'stopping')",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let ms = |t: &str| crate::time::parse_ts(t).unwrap_or(0);
    for (id, status, unresponsive, created, last_any, last_prompt, last_agent) in rows {
        let last = last_any.as_deref().filter(|l| l > &created.as_str()).unwrap_or(&created);
        if ctx.now_ms - ms(last) >= STALE_MS {
            tx.execute("UPDATE agent_sessions SET status = 'stale', unresponsive_at = NULL, updated_at = ?2 WHERE id = ?1", params![id, ctx.ts])?;
            record(tx, ctx, &AGENT_SESSIONS, &id, None)?;
            continue;
        }
        if unresponsive.is_some() || !matches!(status.as_str(), "pending" | "stopping") {
            continue;
        }
        let waiting = last_prompt.as_deref().filter(|p| p > &created.as_str()).unwrap_or(&created);
        let answered = last_agent.as_deref().is_some_and(|a| a >= waiting);
        if !answered && ctx.now_ms - ms(waiting) >= UNRESPONSIVE_MS {
            tx.execute("UPDATE agent_sessions SET unresponsive_at = ?2, updated_at = ?2 WHERE id = ?1", params![id, ctx.ts])?;
            record(tx, ctx, &AGENT_SESSIONS, &id, None)?;
        }
    }
    Ok(())
}

/// Whether any session is waiting on its agent or could go stale (the timing loop's cheap
/// check before it writes).
pub fn timing_due(c: &Connection) -> rusqlite::Result<bool> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM agent_sessions WHERE dismissed_at IS NULL AND status IN ('pending', 'active', 'stopping'))", [], |r| r.get(0))
}

/// Leases that ran out, closed sessions and old events on agents' shared tasks.
pub fn work_tick(store: &crate::Store) -> rusqlite::Result<()> {
    board::tick(store)
}

/// Before the first `work_tick` of a server that was down.
pub fn work_restarted(store: &crate::Store) -> rusqlite::Result<()> {
    board::restarted(store)
}

/// The timing loop: every two seconds while sessions are open, so "unresponsive" shows close to
/// the 10-second mark (the minute tick in `store.rs` also runs it).
pub fn spawn_timing(store: std::sync::Arc<crate::Store>) -> tokio::task::JoinHandle<()> {
    if let Err(e) = work_restarted(&store) {
        tracing::warn!("agent work could not restart its clock: {e}");
    }
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(2));
        loop {
            every.tick().await;
            let s = store.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if s.with_conn(timing_due).unwrap_or(false)
                    && let Err(e) = s.write_internal("", tick)
                {
                    tracing::warn!("agent session timing failed: {e}");
                }
                if let Err(e) = work_tick(&s) {
                    tracing::warn!("agent work timing failed: {e}");
                }
            })
            .await;
        }
    })
}

/// Dismiss the agent's open sessions on an issue (the delegate was removed).
fn dismiss_open(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, app_user: &str, issue_id: &str) -> rusqlite::Result<()> {
    let ids: Vec<String> = tx
        .prepare("SELECT id FROM agent_sessions WHERE app_user_id = ?1 AND issue_id = ?2 AND dismissed_at IS NULL AND source = 'delegation'")?
        .query_map(params![app_user, issue_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids {
        tx.execute("UPDATE agent_sessions SET dismissed_at = ?2, dismissed_by = ?3, updated_at = ?2 WHERE id = ?1", params![id, ctx.ts, ctx.actor_id])?;
        record(tx, ctx, &AGENT_SESSIONS, &id, None)?;
    }
    Ok(())
}

// ---- guidance -------------------------------------------------------------------------------

/// Keep a revision of a guidance save (`team`: None for the workspace).
pub fn record_revision(c: &Connection, team: Option<&str>, body: &str, author: &str, now_ms: i64) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO agent_guidance_revisions (id, team_id, body, author_id, created_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![uuid::Uuid::new_v4().to_string(), team, body, author, now_ms],
    )?;
    Ok(())
}

/// The team of the issue the built-in agent is asked about, when `user` can see it.
pub fn context_team(c: &Connection, user: &str, kind: Option<&str>, id: Option<&str>) -> Option<String> {
    if kind? != "issue" {
        return None;
    }
    let issue = crate::lookup::issue(c, id?).ok()?;
    let access = crate::access::Access::for_user(c, user).ok()?;
    let team = s(&issue, "team_id")?.to_string();
    access.sees_team(&team).then_some(team)
}

pub fn team_guidance(c: &Connection, team: &str) -> String {
    c.query_row("SELECT body FROM agent_team_guidance WHERE team_id = ?1", [team], |r| r.get(0)).optional().ok().flatten().unwrap_or_default()
}

/// The guidance an agent working in `team` gets, nearest last: the workspace's, then the
/// team's (which wins where they disagree). Each entry is `{body, origin}`.
pub fn guidance_for(c: &Connection, team: Option<&str>) -> Vec<Json> {
    let mut out = vec![];
    let ws = crate::agent::workspace_guidance(c);
    if !ws.trim().is_empty() {
        let org = crate::compat::db::organization_id(c).unwrap_or_default();
        out.push(json!({ "body": ws, "origin": { "__typename": "OrganizationOriginWebhookPayload", "type": "organization", "organizationId": org } }));
    }
    if let Some(t) = team {
        let body = team_guidance(c, t);
        if !body.trim().is_empty() {
            let (key, name): (String, String) = c.query_row("SELECT key, name FROM teams WHERE id = ?1", [t], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or_default();
            out.push(json!({ "body": body, "origin": { "__typename": "TeamOriginWebhookPayload", "type": "team", "team": { "id": t, "key": key, "displayName": name } } }));
        }
    }
    out
}

/// Validate and normalize a plan: `[{content, status}]` (or `{entries: […]}`), 1 to 100 steps.
pub fn normalize_plan(v: &Json, now: &str) -> Result<Option<Json>, String> {
    let entries = match v {
        Json::Null => return Ok(None),
        Json::Array(a) => a.clone(),
        Json::Object(o) => match o.get("entries").or_else(|| o.get("steps")) {
            Some(Json::Array(a)) => a.clone(),
            _ => return Err("plan must be a list of {content, status} entries".into()),
        },
        _ => return Err("plan must be a list of {content, status} entries".into()),
    };
    if entries.is_empty() || entries.len() > 100 {
        return Err("a plan has 1 to 100 entries".into());
    }
    let mut out = vec![];
    for e in entries {
        let Some(o) = e.as_object() else { return Err("each plan entry is {content, status}".into()) };
        if o.keys().any(|k| k != "content" && k != "status") {
            return Err("plan entries may contain only content and status".into());
        }
        let content = o.get("content").and_then(Json::as_str).map(str::trim).unwrap_or("");
        if content.is_empty() || content.chars().count() > 10_000 {
            return Err("each plan entry needs content (1 to 10,000 characters)".into());
        }
        let status = o.get("status").and_then(Json::as_str).unwrap_or("");
        if !PLAN_STATUSES.contains(&status) {
            return Err(format!("plan status must be one of {}", PLAN_STATUSES.join(", ")));
        }
        out.push(json!({ "content": content, "status": status }));
    }
    Ok(Some(json!({ "entries": out, "updatedAt": now })))
}
