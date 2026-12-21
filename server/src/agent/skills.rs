//! Agent skills (AI-08, AI-09, AI-10): saved prompt workflows the agent runs on request.
//!
//! - **Personal skills** belong to one person (`team_id` empty) and only they see, run, change or
//!   delete them (Settings › Agent personalization › Skills).
//! - **Team skills** (`team_id` set) are shared with every member of that team, who can all run
//!   them. Who may create, change or delete them follows the team's "Agent skills management"
//!   setting, `teams.skill_management` (MEM-12, the same setting family as automations'
//!   `automation_management`): `members` (the default) lets every member who is not a guest manage
//!   them; `owners` keeps it to team owners. Workspace admins always may, and they
//!   see, run, change and delete every live team's skills, teams they aren't in included. The
//!   older `agent_skills_owner_only` moved to `skill_management` once on upgrade and is read-only.
//!   Team skill changes are audited.
//! - **Making one.** By hand (`POST /api/agent/skills`), or by asking the agent in a chat to save
//!   the conversation as a skill: it writes the steps and calls `save_skill`.
//! - **Running one.** Type `/command` at the start of a message (the rest of the message goes
//!   along), or the agent picks one itself: every chat's system prompt lists the person's skills
//!   and the agent fetches a skill's steps with `use_skill`.
//!
//! Skills are server rows read through `/api/agent/skills`, like chats (not sync entities).

use super::{St, body_json, refused};
use crate::Store;
use crate::auth::{error, internal};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, body::Bytes};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json_, json};

pub const MAX_NAME: usize = 80;
pub const MAX_DESCRIPTION: usize = 300;
pub const MAX_INSTRUCTIONS: usize = 8_000;
/// Skills listed in a system prompt.
const MAX_LISTED: usize = 50;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_skills (
            id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, team_id TEXT, name TEXT NOT NULL, command TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '', instructions TEXT NOT NULL, source_chat_id TEXT,
            created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL, updated_by TEXT);
         CREATE INDEX IF NOT EXISTS agent_skills_owner ON agent_skills (owner_id);
         CREATE INDEX IF NOT EXISTS agent_skills_team ON agent_skills (team_id);",
    )?;
    // One setting for who manages team skills: teams that kept them to owners with the older
    // `agent_skills_owner_only` keep that as `skill_management = 'owners'`, once.
    if crate::store::first_run_of(conn, "skill_management_from_owner_only")? {
        conn.execute("UPDATE teams SET skill_management = 'owners' WHERE COALESCE(agent_skills_owner_only, 0) = 1", [])?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    pub id: String,
    pub owner_id: String,
    pub team_id: Option<String>,
    pub name: String,
    pub command: String,
    pub description: String,
    pub instructions: String,
}

const COLUMNS: &str = "id, owner_id, team_id, name, command, description, instructions";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Skill> {
    Ok(Skill { id: r.get(0)?, owner_id: r.get(1)?, team_id: r.get(2)?, name: r.get(3)?, command: r.get(4)?, description: r.get(5)?, instructions: r.get(6)? })
}

/// The slash command for a skill name: lower case, words joined by hyphens ("Weekly triage
/// summary" → `weekly-triage-summary`).
pub fn command_of(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out: String = out.trim_end_matches('-').chars().take(40).collect();
    out.trim_end_matches('-').to_string()
}

/// Teams whose skills `user` sees: the live teams they belong to; for admins (who manage every
/// team's settings) every live team.
fn member_teams(c: &Connection, user: &str) -> rusqlite::Result<Vec<String>> {
    if crate::auth::role_of(c, user)?.as_deref().is_some_and(crate::access::is_admin_role) {
        return c.prepare("SELECT id FROM teams WHERE deleted_at IS NULL AND retired_at IS NULL ORDER BY name")?.query_map([], |r| r.get(0))?.collect();
    }
    c.prepare("SELECT tm.team_id FROM team_members tm JOIN teams t ON t.id = tm.team_id WHERE tm.user_id = ?1 AND t.deleted_at IS NULL AND t.retired_at IS NULL")?
        .query_map([user], |r| r.get(0))?
        .collect()
}

/// Every skill `user` can run: their own, then their teams', each by name.
pub fn visible(c: &Connection, user: &str) -> rusqlite::Result<Vec<Skill>> {
    let mut out: Vec<Skill> = c
        .prepare(&format!("SELECT {COLUMNS} FROM agent_skills WHERE owner_id = ?1 AND team_id IS NULL ORDER BY lower(name)"))?
        .query_map([user], row)?
        .collect::<rusqlite::Result<_>>()?;
    for team in member_teams(c, user)? {
        out.extend(c.prepare(&format!("SELECT {COLUMNS} FROM agent_skills WHERE team_id = ?1 ORDER BY lower(name)"))?.query_map([&team], row)?.collect::<rusqlite::Result<Vec<_>>>()?);
    }
    Ok(out)
}

fn by_id(c: &Connection, id: &str) -> rusqlite::Result<Option<Skill>> {
    c.query_row(&format!("SELECT {COLUMNS} FROM agent_skills WHERE id = ?1"), [id], row).optional()
}

/// Whether `user` may create, change or delete `team`'s skills ("Agent skills management"):
/// admins always; otherwise a member of the live team who is not a guest, and a team owner when
/// the team keeps it to owners.
pub fn may_manage_team(c: &Connection, user: &str, team: &str) -> rusqlite::Result<bool> {
    let Some(role) = crate::auth::role_of(c, user)? else { return Ok(false) };
    if role == "guest" {
        return Ok(false);
    }
    let state: Option<(bool, bool)> = c
        .query_row("SELECT deleted_at IS NULL AND retired_at IS NULL, COALESCE(skill_management, 'members') = 'owners' FROM teams WHERE id = ?1", [team], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((live, owner_only)) = state else { return Ok(false) };
    if !live {
        return Ok(false);
    }
    if crate::access::is_admin_role(&role) {
        return Ok(true);
    }
    if !crate::access::is_team_member(c, team, user)? {
        return Ok(false);
    }
    if owner_only { crate::teams::is_team_owner(c, team, user) } else { Ok(true) }
}

/// Whether `user` may change or delete `skill`.
pub fn may_edit(c: &Connection, user: &str, skill: &Skill) -> rusqlite::Result<bool> {
    match &skill.team_id {
        None => Ok(skill.owner_id == user),
        Some(team) => may_manage_team(c, user, team),
    }
}

/// Whether `user` may run `skill`: their own, or a skill of a team they belong to (any live team
/// for admins, matching [`may_manage_team`]).
fn may_run(c: &Connection, user: &str, skill: &Skill) -> rusqlite::Result<bool> {
    match &skill.team_id {
        None => Ok(skill.owner_id == user),
        Some(team) => Ok(member_teams(c, user)?.contains(team)),
    }
}

/// A skill `user` can run, by id, `/command`, command or name (their own first).
pub fn find(c: &Connection, user: &str, reference: &str) -> rusqlite::Result<Option<Skill>> {
    let r = reference.trim().trim_start_matches('/').trim();
    if r.is_empty() {
        return Ok(None);
    }
    let lower = r.to_lowercase();
    let list = visible(c, user)?;
    Ok(list
        .iter()
        .find(|s| s.id == r)
        .or_else(|| list.iter().find(|s| s.command == lower))
        .or_else(|| list.iter().find(|s| s.name.to_lowercase() == lower))
        .or_else(|| list.iter().find(|s| s.command == command_of(r)))
        .cloned())
}

/// The skill a message invokes with a leading `/command`, and the rest of the message.
pub fn invoked(c: &Connection, user: &str, text: &str) -> Option<(Skill, String)> {
    let t = text.trim_start();
    let rest = t.strip_prefix('/')?;
    let end = rest.find(|ch: char| ch.is_whitespace()).unwrap_or(rest.len());
    let command = &rest[..end];
    if command.is_empty() {
        return None;
    }
    let skill = visible(c, user).ok()?.into_iter().find(|s| s.command == command.to_lowercase())?;
    Some((skill, rest[end..].trim().to_string()))
}

/// Repository commands are distinct from saved skills. A slash command
/// must be explicit, and permissions and snapshot readiness are checked again.
pub(super) fn repository_invoked(store: &Store, user: &str, chat: &str, text: &str) -> Option<(Skill, String)> {
    let rest = text.trim_start().strip_prefix('/')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let command = &rest[..end];
    if !command.contains('@') { return None; }
    let allowed = store.with_conn(|c| c.query_row(
        "SELECT limits IS NULL FROM agent_chats WHERE id=? AND user_id=?", [chat, user], |r| r.get::<_, bool>(0)
    )).unwrap_or(false);
    if !allowed { return None; }
    let skill = crate::ai::environments::repository_skills(store, user, Some(command)).into_iter().next()?;
    Some((skill, rest[end..].trim().to_string()))
}

/// The prompt a `/command` message becomes: the skill's steps, then whatever followed it.
pub fn expand(skill: &Skill, rest: &str) -> String {
    let mut s = format!(
        "Run my saved skill “{}” (/{}). Its steps:\n<skill>\n{}\n</skill>",
        skill.name,
        skill.command,
        super::neutralize(skill.instructions.trim())
    );
    if !rest.is_empty() {
        s.push_str(&format!("\n\nAlso: {rest}"));
    }
    s
}

/// The system prompt's skills section: what the agent may pick from itself (AI-10).
pub fn prompt_section(c: &Connection, user: &str) -> Option<String> {
    let list = visible(c, user).ok()?;
    if list.is_empty() {
        return None;
    }
    let mut s = String::from(
        "\n## Skills\nThe person has these saved skills (prompt workflows). When a request matches one, call use_skill with its command \
         to get its steps and follow them; say which skill you used. A message starting with /command runs that skill.\n",
    );
    for k in list.iter().take(MAX_LISTED) {
        let desc = if k.description.trim().is_empty() { String::new() } else { format!(": {}", super::neutralize(k.description.trim())) };
        s.push_str(&format!("- /{} ({}){desc}\n", k.command, super::neutralize(&k.name)));
    }
    Some(s)
}

pub fn json_of(c: &Connection, user: &str, k: &Skill) -> rusqlite::Result<Json_> {
    let team = match &k.team_id {
        Some(t) => c.query_row("SELECT id, key, name FROM teams WHERE id = ?1", [t], |r| Ok(json!({ "id": r.get::<_, String>(0)?, "key": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)? }))).optional()?,
        None => None,
    };
    let owner: Option<String> = c.query_row("SELECT name FROM users WHERE id = ?1", [&k.owner_id], |r| r.get(0)).optional()?;
    Ok(json!({
        "id": k.id, "name": k.name, "command": k.command, "description": k.description, "instructions": k.instructions,
        "scope": if k.team_id.is_some() { "team" } else { "personal" },
        "team": team, "owner_id": k.owner_id, "owner_name": owner,
        "can_edit": may_edit(c, user, k)?,
    }))
}

/// What a skill is made of, checked: (name, command, description, instructions).
fn fields(b: &Map<String, Json_>, before: Option<&Skill>) -> Result<(String, String, String, String), String> {
    let text = |k: &str| b.get(k).and_then(Json_::as_str).map(str::trim).map(str::to_string);
    let name = text("name").or_else(|| before.map(|s| s.name.clone())).unwrap_or_default();
    if name.is_empty() {
        return Err("a skill needs a name".into());
    }
    if name.chars().count() > MAX_NAME {
        return Err(format!("a skill's name is limited to {MAX_NAME} characters"));
    }
    let command = command_of(&name);
    if command.is_empty() {
        return Err("a skill's name needs at least one letter or digit".into());
    }
    let description = text("description").or_else(|| before.map(|s| s.description.clone())).unwrap_or_default();
    if description.chars().count() > MAX_DESCRIPTION {
        return Err(format!("a skill's description is limited to {MAX_DESCRIPTION} characters"));
    }
    let instructions = text("instructions").or_else(|| before.map(|s| s.instructions.clone())).unwrap_or_default();
    if instructions.is_empty() {
        return Err("a skill needs instructions: the steps the agent follows".into());
    }
    if instructions.chars().count() > MAX_INSTRUCTIONS {
        return Err(format!("a skill's instructions are limited to {MAX_INSTRUCTIONS} characters"));
    }
    Ok((name, command, description, instructions))
}

/// Whether another skill in the same place (one person's, or one team's) already has `command`.
fn taken(c: &Connection, owner: &str, team: Option<&str>, command: &str, except: Option<&str>) -> rusqlite::Result<bool> {
    let n: i64 = match team {
        Some(t) => c.query_row("SELECT COUNT(*) FROM agent_skills WHERE team_id = ?1 AND command = ?2 AND id != ?3", params![t, command, except.unwrap_or("")], |r| r.get(0))?,
        None => c.query_row("SELECT COUNT(*) FROM agent_skills WHERE owner_id = ?1 AND team_id IS NULL AND command = ?2 AND id != ?3", params![owner, command, except.unwrap_or("")], |r| r.get(0))?,
    };
    Ok(n > 0)
}

/// Why a write was refused: (HTTP status, message).
pub type Refusal = (StatusCode, String);

fn db(e: rusqlite::Error) -> Refusal {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// Create a skill for `user`: personal, or for `team` (by id) when they may manage its skills.
pub fn create(store: &Store, user: &str, b: &Map<String, Json_>, team: Option<&str>, source_chat: Option<&str>, origin: &crate::audit::Origin) -> Result<Json_, Refusal> {
    let (name, command, description, instructions) = fields(b, None).map_err(|m| (StatusCode::BAD_REQUEST, m))?;
    let now = store.now_ms();
    let id = uuid::Uuid::new_v4().to_string();
    store.with_conn(|c| -> Result<Json_, Refusal> {
        if let Some(t) = team
            && !may_manage_team(c, user, t).map_err(db)?
        {
            return Err((StatusCode::FORBIDDEN, "You can't manage this team's agent skills.".into()));
        }
        if taken(c, user, team, &command, None).map_err(db)? {
            return Err((StatusCode::CONFLICT, format!("a skill called /{command} already exists there")));
        }
        c.execute(
            "INSERT INTO agent_skills (id, owner_id, team_id, name, command, description, instructions, source_chat_id, created_ms, updated_ms, updated_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?2)",
            params![id, user, team, name, command, description, instructions, source_chat, now],
        )
        .map_err(db)?;
        if let Some(t) = team {
            crate::audit::log(c, origin, now, "team.agent_skill_created", Some(user), Some(("team", t)), json!({ "skill": id, "name": name })).map_err(db)?;
        }
        let k = by_id(c, &id).map_err(db)?.ok_or((StatusCode::NOT_FOUND, "no such skill".to_string()))?;
        json_of(c, user, &k).map_err(db)
    })
}

/// Change a skill, or move it: `team_id` set shares it with that team, `null` makes it the
/// mover's own again.
pub fn update(store: &Store, user: &str, id: &str, b: &Map<String, Json_>, origin: &crate::audit::Origin) -> Result<Json_, Refusal> {
    let now = store.now_ms();
    store.with_conn(|c| -> Result<Json_, Refusal> {
        let before = by_id(c, id).map_err(db)?.filter(|k| may_run(c, user, k).unwrap_or(false)).ok_or((StatusCode::NOT_FOUND, "no such skill".to_string()))?;
        if !may_edit(c, user, &before).map_err(db)? {
            return Err((StatusCode::FORBIDDEN, "You can't change this skill.".into()));
        }
        let (name, command, description, instructions) = fields(b, Some(&before)).map_err(|m| (StatusCode::BAD_REQUEST, m))?;
        let (team, owner) = match b.get("team_id") {
            None => (before.team_id.clone(), before.owner_id.clone()),
            Some(Json_::Null) => (None, user.to_string()),
            Some(Json_::String(t)) => {
                if !may_manage_team(c, user, t).map_err(db)? {
                    return Err((StatusCode::FORBIDDEN, "You can't manage this team's agent skills.".into()));
                }
                (Some(t.clone()), before.owner_id.clone())
            }
            Some(_) => return Err((StatusCode::BAD_REQUEST, "team_id must be a team id or null".into())),
        };
        if taken(c, &owner, team.as_deref(), &command, Some(id)).map_err(db)? {
            return Err((StatusCode::CONFLICT, format!("a skill called /{command} already exists there")));
        }
        c.execute(
            "UPDATE agent_skills SET owner_id = ?2, team_id = ?3, name = ?4, command = ?5, description = ?6, instructions = ?7, updated_ms = ?8, updated_by = ?9 WHERE id = ?1",
            params![id, owner, team, name, command, description, instructions, now, user],
        )
        .map_err(db)?;
        for t in [&before.team_id, &team].into_iter().flatten().collect::<std::collections::BTreeSet<_>>() {
            let kind = if before.team_id.as_ref() != Some(t) { "team.agent_skill_shared" } else if team.as_ref() != Some(t) { "team.agent_skill_unshared" } else { "team.agent_skill_changed" };
            crate::audit::log(c, origin, now, kind, Some(user), Some(("team", t)), json!({ "skill": id, "name": name })).map_err(db)?;
        }
        let k = by_id(c, id).map_err(db)?.ok_or((StatusCode::NOT_FOUND, "no such skill".to_string()))?;
        json_of(c, user, &k).map_err(db)
    })
}

pub fn delete(store: &Store, user: &str, id: &str, origin: &crate::audit::Origin) -> Result<(), Refusal> {
    let now = store.now_ms();
    store.with_conn(|c| -> Result<(), Refusal> {
        let k = by_id(c, id).map_err(db)?.filter(|k| may_run(c, user, k).unwrap_or(false)).ok_or((StatusCode::NOT_FOUND, "no such skill".to_string()))?;
        if !may_edit(c, user, &k).map_err(db)? {
            return Err((StatusCode::FORBIDDEN, "You can't delete this skill.".into()));
        }
        c.execute("DELETE FROM agent_skills WHERE id = ?1", [id]).map_err(db)?;
        if let Some(t) = &k.team_id {
            crate::audit::log(c, origin, now, "team.agent_skill_deleted", Some(user), Some(("team", t)), json!({ "skill": id, "name": k.name })).map_err(db)?;
        }
        Ok(())
    })
}

// ---- agent tools ----------------------------------------------------------------------------------

/// `use_skill` and `save_skill` for the agent's catalog.
pub fn tool_specs() -> Vec<Json_> {
    let s = |d: &str| json!({ "type": "string", "description": d });
    vec![
        json!({ "name": "use_skill", "description": "Get the steps of one of the person's saved skills, to follow them.", "inputSchema": { "type": "object", "properties": { "skill": s("The skill's command (without /) or name.") }, "required": ["skill"] } }),
        json!({ "name": "save_skill", "description": "Save a reusable skill (a prompt workflow) for the person, e.g. when they ask to save this chat as a skill. Write the instructions as steps another chat can follow without this conversation. Personal unless a team is given.", "inputSchema": { "type": "object", "properties": {
            "name": s("Short name; its slash command is made from it."), "description": s("One line: when to use it."), "instructions": s("The steps, in Markdown."), "team": s("Team key or name to share it with (optional).")
        }, "required": ["name", "instructions"] } }),
    ]
}

pub fn use_skill(store: &Store, user: &str, args: &Map<String, Json_>) -> Result<Json_, String> {
    let r = args.get("skill").and_then(Json_::as_str).ok_or("skill is required")?;
    store.with_conn(|c| match find(c, user, r).map_err(|e| e.to_string())? {
        Some(k) => Ok(json!({ "name": k.name, "command": k.command, "instructions": k.instructions })),
        None => Err(format!("no skill matches {r}")),
    })
}

pub fn save_skill(store: &Store, user: &str, chat: Option<&str>, args: &Map<String, Json_>) -> Result<Json_, String> {
    let team = match args.get("team").and_then(Json_::as_str).map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => Some(store.with_conn(|c| -> Result<String, String> {
            let row = crate::lookup::team(c, t)?;
            let id = row["id"].as_str().unwrap_or_default().to_string();
            if !crate::access::is_team_member(c, &id, user).map_err(|e| e.to_string())? && !crate::access::is_admin_role(&crate::auth::role_of(c, user).ok().flatten().unwrap_or_default()) {
                return Err("no team matches that".into());
            }
            Ok(id)
        })?),
        None => None,
    };
    create(store, user, args, team.as_deref(), chat, &crate::audit::Origin::default()).map(|v| json!({ "name": v["name"], "command": v["command"], "scope": v["scope"], "team": v["team"] })).map_err(|(_, m)| m)
}

// ---- HTTP -----------------------------------------------------------------------------------------

pub(super) fn routes() -> Router<St> {
    Router::new().route("/api/agent/skills", get(list).post(post)).route("/api/agent/skills/{id}", put(put_one).delete(delete_one))
}

fn reply(r: Result<Json_, Refusal>, created: bool) -> Response {
    match r {
        Ok(v) => (if created { StatusCode::CREATED } else { StatusCode::OK }, Json(v)).into_response(),
        Err((StatusCode::FORBIDDEN, m)) => refused("forbidden", &m),
        Err((StatusCode::INTERNAL_SERVER_ERROR, m)) => internal(m),
        Err((s, m)) => error(s, m),
    }
}

/// `GET /api/agent/skills`: the skills the caller can run, and the teams they may share to.
async fn list(State(st): State<St>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let repositories = crate::ai::environments::repository_skills(&st.store, &user, None);
    let r = st.store.with_conn(|c| -> rusqlite::Result<Json_> {
        let mut skills = visible(c, &user)?.iter().map(|k| json_of(c, &user, k)).collect::<rusqlite::Result<Vec<_>>>()?;
        skills.extend(repositories.iter().map(|k| json!({
            "id":k.id, "name":k.name, "command":k.command, "description":k.description, "scope":"repository",
            "instructions":"", "owner_id":"", "can_edit":false
        })));
        let mut teams = vec![];
        for t in member_teams(c, &user)? {
            teams.push(json!({ "id": t, "can_manage": may_manage_team(c, &user, &t)? }));
        }
        Ok(json!({ "skills": skills, "teams": teams }))
    });
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e),
    }
}

/// `POST /api/agent/skills {name, description?, instructions, team_id?, source_chat_id?}`.
async fn post(State(st): State<St>, headers: HeaderMap, bytes: Bytes) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b = match body_json(&bytes) {
        Ok(Json_::Object(b)) => b,
        Ok(_) => return error(StatusCode::BAD_REQUEST, "send a JSON object"),
        Err(r) => return r,
    };
    let team = b.get("team_id").and_then(Json_::as_str).map(str::to_string);
    let chat = b.get("source_chat_id").and_then(Json_::as_str).map(str::to_string);
    let origin = crate::audit::Origin::from_headers(&headers);
    reply(create(&st.store, &user, &b, team.as_deref(), chat.as_deref(), &origin), true)
}

async fn put_one(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b = match body_json(&bytes) {
        Ok(Json_::Object(b)) => b,
        Ok(_) => return error(StatusCode::BAD_REQUEST, "send a JSON object"),
        Err(r) => return r,
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    reply(update(&st.store, &user, &id, &b, &origin), false)
}

async fn delete_one(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    match delete(&st.store, &user, &id, &origin) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => reply(Err(e), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_come_from_names() {
        assert_eq!(command_of("Weekly triage summary"), "weekly-triage-summary");
        assert_eq!(command_of("  Release notes (draft)! "), "release-notes-draft");
        assert_eq!(command_of("***"), "");
    }
}
