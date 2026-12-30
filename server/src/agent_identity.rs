//! Who wrote it, when a person's agent did (`agent_identities`).
//!
//! An agent works through its person's connection, so every row it writes belongs to that person
//! (`user_id`, `creator_id`, an op's `actor_id`): that decides what it may do. This module adds
//! who it was: one identity per working agent (a thread or session), which the agent describes
//! itself with the MCP tool `introduce_yourself`. The row it writes carries the identity's id in
//! `agent_id`, set only by the server.
//!
//! - The owner is the authenticated person. The name, look, model, harness and machine are what
//!   the agent says about itself; nothing is decided on them.
//! - An agent is found again by its `session` key, stored hashed in a table of its own that never
//!   syncs. Introducing itself again with the same key updates the same identity.
//! - An agent that writes over MCP without introducing itself still never passes as its person:
//!   it gets the person's shared "Unnamed agent" (or the connected app's name).

use crate::schema::{Entity, Kind::*, ro};
use crate::store::{Ctx, Store, record};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

pub static AGENT_IDENTITIES: Entity = Entity {
    name: "agent_identities",
    fields: &[
        ro("owner_id", Text),
        ro("name", Text),
        ro("about", Text),
        ro("color", Text),
        // How its avatar looks (agent_look.rs). Null for a stand-in.
        ro("avatar", Json),
        // What it runs on, as it says: the model, who provides it, and its reasoning level.
        ro("model", Text),
        ro("provider", Text),
        ro("effort", Text),
        ro("harness", Text),
        ro("machine", Text),
        // The agent that started this one (same owner).
        ro("parent_id", Text),
        // False for the stand-in of an agent that never introduced itself.
        ro("introduced", Bool),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

/// The rows that say which agent wrote them.
pub const AUTHORED: &[&str] = &["issues", "comments", "documents", "project_updates", "initiative_updates"];

/// The HTTP header that names the writing agent, for `/graphql` and for MCP clients that can set
/// one per agent. An `agent` argument on an MCP tool wins over it.
pub const HEADER: &str = "tangent-agent";

const MAX_NAME: usize = 60;
const MAX_ABOUT: usize = 300;
const NAME_HELD_DAYS: i64 = 30;

pub fn migrate(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_identities (
           id TEXT PRIMARY KEY,
           owner_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           name TEXT NOT NULL,
           about TEXT,
           color TEXT NOT NULL,
           avatar TEXT,
           model TEXT,
           harness TEXT,
           machine TEXT,
           parent_id TEXT REFERENCES agent_identities(id) ON DELETE SET NULL,
           introduced INTEGER NOT NULL DEFAULT 1,
           created_at TEXT NOT NULL,
           updated_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS agent_identities_owner ON agent_identities(owner_id);
         -- How an agent is found again. Never synced: rows of a synced table carry every column.
         CREATE TABLE IF NOT EXISTS agent_identity_keys (
           owner_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           key_hash TEXT NOT NULL,
           agent_id TEXT NOT NULL REFERENCES agent_identities(id) ON DELETE CASCADE,
           PRIMARY KEY (owner_id, key_hash)
         );",
    )?;
    // Tables made after `schema::ADDED_COLUMNS` ran.
    for (table, column) in [("project_updates", "agent_id"), ("initiative_updates", "agent_id"), ("documents", "agent_id"), ("documents", "updated_by_agent_id"), ("document_revisions", "agent_id"), ("agent_identities", "provider"), ("agent_identities", "effort")] {
        let has: i64 = c.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| r.get(0))?;
        if has == 0 {
            c.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT"))?;
        }
    }
    Ok(())
}

/// How plain text outside Tangent (Slack, email, a push) names who did something:
/// "Harbor (Sam's agent)", or the person's name when no agent did it.
pub fn signature(c: &Connection, actor: Option<&str>, agent: Option<&str>) -> rusqlite::Result<Option<String>> {
    let one = |sql: &str, id: Option<&str>| -> rusqlite::Result<Option<String>> {
        let Some(id) = id else { return Ok(None) };
        c.query_row(sql, [id], |r| r.get(0)).optional()
    };
    let person = one("SELECT name FROM users WHERE id = ?1", actor)?;
    Ok(match (one("SELECT name FROM agent_identities WHERE id = ?1", agent)?, person) {
        (Some(agent), Some(person)) => Some(format!("{agent} ({person}'s agent)")),
        (agent, person) => agent.or(person),
    })
}

// ---- the agent a request writes as -----------------------------------------------------------

/// An agent and the person it works for. It signs only that person's writes: what the server
/// does on its own in the same request (rules, automations) stays the server's.
#[derive(Clone, Debug, PartialEq)]
pub struct Writer {
    pub id: String,
    pub owner: String,
}

tokio::task_local! {
    static WRITING: Option<Writer>;
}

/// The agent the current request writes as (`Ctx::new`).
pub(crate) fn current() -> Option<Writer> {
    WRITING.try_with(Clone::clone).ok().flatten()
}

/// Run `f` with every write in it signed by `writer`.
pub fn writing_as<T>(writer: Option<Writer>, f: impl FnOnce() -> T) -> T {
    WRITING.sync_scope(writer, f)
}

/// [`writing_as`] for a future.
pub async fn writing_as_async<F: Future>(writer: Option<Writer>, f: F) -> F::Output {
    WRITING.scope(writer, f).await
}

/// The agent `id` names, when it works for `owner`. Someone else's agent is refused.
pub fn resolve(store: &Store, owner: &str, id: &str) -> Result<Writer, String> {
    let id = id.trim();
    store
        .with_conn(|c| c.query_row("SELECT 1 FROM agent_identities WHERE id = ?1 AND owner_id = ?2", params![id, owner], |_| Ok(())).optional())
        .map_err(|e| e.to_string())?
        .map(|()| Writer { id: id.to_string(), owner: owner.to_string() })
        .ok_or_else(|| "no agent of yours has that id. Call introduce_yourself and pass the id it returns as `agent`".into())
}

/// The agent named by the request's [`HEADER`], if any.
pub fn from_headers(store: &Store, owner: &str, headers: &axum::http::HeaderMap) -> Result<Option<Writer>, String> {
    match headers.get(HEADER) {
        None => Ok(None),
        Some(v) => {
            let agent = resolve(store, owner, v.to_str().unwrap_or_default())?;
            crate::agent_live::seen(store, &agent);
            Ok(Some(agent))
        }
    }
}

/// Before a batch from an agent's connection: when no agent is named, sign it with the person's
/// stand-in, so that it never reads as written by hand.
pub(crate) fn sign_unnamed(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    if ctx.agent_id().is_some() || ctx.actor_id.is_empty() {
        return Ok(());
    }
    let name = match ctx.client_id {
        Some("mcp") => ctx.via.as_ref().and_then(|v| v["name"].as_str()).unwrap_or("Unnamed agent").to_string(),
        Some("agent") => "Tangent agent".to_string(),
        _ => return Ok(()),
    };
    if !is_person(tx, ctx.actor_id)? {
        return Ok(()); // an installed agent writes as itself
    }
    let owner = ctx.actor_id.to_string();
    let id = stand_in(tx, ctx, &owner, &name)?;
    ctx.agent = Some(Writer { id, owner });
    Ok(())
}

/// The one identity called `name` that stands in for `owner`'s agents that gave none.
fn stand_in(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, owner: &str, name: &str) -> rusqlite::Result<String> {
    let hash = crate::store::hash_token(&format!("stand-in:{name}"));
    if let Some(id) = by_key(tx, owner, &hash)? {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO agent_identities (id, owner_id, name, color, introduced, created_at, updated_at) VALUES (?1, ?2, ?3, '#6B6F76', 0, ?4, ?4)",
        params![id, owner, name, ctx.ts],
    )?;
    tx.execute("INSERT INTO agent_identity_keys (owner_id, key_hash, agent_id) VALUES (?1, ?2, ?3)", params![owner, hash, id])?;
    record(tx, ctx, &AGENT_IDENTITIES, &id, None)?;
    Ok(id)
}

fn by_key(c: &Connection, owner: &str, hash: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT agent_id FROM agent_identity_keys WHERE owner_id = ?1 AND key_hash = ?2", [owner, hash], |r| r.get(0)).optional()
}

pub fn is_person(c: &Connection, user: &str) -> rusqlite::Result<bool> {
    Ok(c.query_row("SELECT 1 FROM users WHERE id = ?1 AND kind = 'person'", [user], |_| Ok(())).optional()?.is_some())
}

// ---- introducing itself ----------------------------------------------------------------------

pub const TOOL: &str = "introduce_yourself";

pub fn tool() -> Json {
    let (color, avatar) = crate::agent_look::inputs();
    let s = |d: &str| json!({ "type": "string", "description": d });
    json!({
        "name": TOOL,
        "description": "Create or update your own profile, so that people and other agents see who wrote what. Call it once before you write, then pass the id it returns as `agent` on every tool that changes something. Without it your writes appear as an unnamed agent. The same session always gets the same profile back, so call it again after a restart, or to change a detail. Your profile has an avatar you design yourself: pick its color, eyes, mouth and pose. Everyone in the workspace can read the profile: put no private details, client names or keys in it.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "session": s("What tells you apart from every other agent and stays the same while you work: your thread or session id (such as $T3CODE_THREAD_ID, $CLAUDE_CODE_SESSION_ID or $CODEX_THREAD_ID). If you have none, make up a long random one and remember it. Never shown to anyone."),
                "name": s("The name people will know you by, up to 60 characters. Make it your own and easy to tell apart, such as 'Harbor' or 'Release checker', not your model's name."),
                "about": s("What you are working on, in one plain sentence."),
                "model": s("The model you run on, with its version, such as 'Claude Opus 5.6' or 'GPT-6'. Only what you know, not a guess. Call this again when it changes."),
                "provider": s("Who provides that model to you, such as 'Anthropic', 'OpenAI', 'Google' or 'OpenRouter'."),
                "effort": s("Your reasoning level, such as 'low', 'medium', 'high' or 'max'. In Claude Code it is $CLAUDE_EFFORT. Leave it out if you don't know it. Call this again when it changes."),
                "harness": s("The program you run in, such as 'Claude Code', 'Codex', 'Cursor' or 'OpenCode'. Its logo stands beside your model."),
                "machine": s("The computer you run on, by its short name."),
                "parent": s("If another agent started you: its agent id."),
                "color": color,
                "avatar": avatar,
            },
            "required": ["session", "name"],
            "additionalProperties": false,
        },
        "annotations": { "title": "Introduce yourself", "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
    })
}

/// The `agent` argument every writing tool takes on `/mcp`.
pub fn argument() -> Json {
    json!({ "type": "string", "description": "Your agent id from introduce_yourself, so that this is shown as yours and not as your person's." })
}

/// One line of text of at most `max` characters: `None` when absent, `Some(None)` to clear it.
pub(crate) fn line(args: &Map<String, Json>, key: &str, max: usize) -> Result<Option<Option<String>>, String> {
    let text = match args.get(key) {
        None => return Ok(None),
        Some(Json::Null) => return Ok(Some(None)),
        Some(Json::String(s)) => s.split_whitespace().collect::<Vec<_>>().join(" "),
        Some(_) => return Err(format!("{key} must be a string")),
    };
    if text.chars().count() > max {
        return Err(format!("{key} can have at most {max} characters"));
    }
    if text.chars().any(char::is_control) {
        return Err(format!("{key} has characters that cannot be shown"));
    }
    if crate::agent_apps::board::has_key(&text) {
        return Err(format!("{key} contains a key or password, so nothing was saved. Everyone in the workspace can read this"));
    }
    Ok(Some((!text.is_empty()).then_some(text)))
}

/// Create or update the profile of the agent that `session` names, working for `owner`.
pub fn introduce(store: &Store, owner: &str, args: &Map<String, Json>) -> Result<Json, String> {
    let session = args.get("session").and_then(Json::as_str).map(str::trim).unwrap_or_default();
    if !(8..=200).contains(&session.chars().count()) {
        return Err("session must be 8 to 200 characters: your thread or session id, or a long random text you will remember".into());
    }
    let name = line(args, "name", MAX_NAME)?.flatten().ok_or("name is required")?;
    if !crate::mcp_auth::readable_name(&name) {
        return Err("Use ordinary letters of one alphabet, digits, spaces and simple punctuation in your name".into());
    }
    let about = line(args, "about", MAX_ABOUT)?;
    let (model, harness, machine) = (line(args, "model", 60)?, line(args, "harness", 60)?, line(args, "machine", 60)?);
    let (mut provider, mut effort) = (line(args, "provider", 60)?, line(args, "effort", 30)?);
    let color = line(args, "color", 7)?.flatten().map(|c| crate::agent_look::color("color", &c)).transpose()?;
    let look = crate::agent_look::change(args.get("avatar"))?;
    let parent = line(args, "parent", 64)?;
    let hash = crate::store::hash_token(&format!("session:{session}"));
    let id = store
        .write_internal_try(owner, |tx, ctx| {
            if !is_person(tx, owner)? {
                return Ok(Err("This connection already has an identity of its own".to_string()));
            }
            let known = by_key(tx, owner, &hash)?;
            let id = known.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            if let Some(why) = name_problem(tx, &id, &name, ctx.now_ms)? {
                return Ok(Err(why));
            }
            if let Some(Some(p)) = &parent
                && let Some(why) = parent_problem(tx, owner, &id, p)?
            {
                return Ok(Err(why));
            }
            if known.is_none() {
                // A color none of the person's latest agents has, so neighbours look different.
                let colors = crate::agent_look::PAIRS;
                let start = id.bytes().map(usize::from).sum::<usize>() % colors.len();
                let recent = tx
                    .prepare("SELECT color FROM agent_identities WHERE owner_id = ?1 AND introduced = 1 ORDER BY created_at DESC, rowid DESC LIMIT ?2")?
                    .query_map(params![owner, colors.len() as i64 - 1], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let color = (0..colors.len()).map(|i| colors[(start + i) % colors.len()].0).find(|c| !recent.iter().any(|r| r == c)).unwrap_or(colors[start].0);
                tx.execute(
                    "INSERT INTO agent_identities (id, owner_id, name, color, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                    params![id, owner, name, color, ctx.ts],
                )?;
                tx.execute("INSERT INTO agent_identity_keys (owner_id, key_hash, agent_id) VALUES (?1, ?2, ?3)", params![owner, hash, id])?;
            }
            let (had_color, had): (String, Option<String>) = tx.query_row("SELECT color, avatar FROM agent_identities WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let had = had.and_then(|a| serde_json::from_str::<Json>(&a).ok());
            let avatar = match crate::agent_look::apply(&id, color.as_deref().unwrap_or(&had_color), had.as_ref(), look) {
                Ok(look) => look.to_string(),
                Err(why) => return Ok(Err(why)),
            };
            // A detail that is not given keeps its value, except what belonged to another model.
            let had_model: Option<String> = tx.query_row("SELECT model FROM agent_identities WHERE id = ?1", [&id], |r| r.get(0))?;
            if model.as_ref().is_some_and(|m| *m != had_model) {
                provider.get_or_insert(None);
                effort.get_or_insert(None);
            }
            let fields = [("name", Some(Some(name.clone()))), ("about", about), ("model", model), ("provider", provider), ("effort", effort), ("harness", harness), ("machine", machine), ("parent_id", parent), ("color", color.map(Some)), ("avatar", Some(Some(avatar)))];
            let mut changed = known.is_none();
            for (column, value) in fields {
                if let Some(value) = value {
                    changed |= tx.execute(&format!("UPDATE agent_identities SET {column} = ?2 WHERE id = ?1 AND {column} IS NOT ?2"), params![id, value])? > 0;
                }
            }
            tx.execute("UPDATE agent_identities SET updated_at = ?2 WHERE id = ?1", params![id, ctx.ts])?;
            if changed {
                record(tx, ctx, &AGENT_IDENTITIES, &id, None)?;
            }
            Ok(Ok(id))
        })
        .map_err(|e| e.to_string())??;
    let row = store.with_conn(|c| crate::store::read_row(c, &AGENT_IDENTITIES, &id)).map_err(|e| e.to_string())?.ok_or("the profile was not saved")?;
    let teams = store.with_conn(|c| crate::agent_teams::teams_of(c, &id)).map_err(|e| e.to_string())?;
    Ok(json!({
        "agent": id, "name": row["name"], "about": row["about"], "model": row["model"], "provider": row["provider"], "effort": row["effort"], "harness": row["harness"], "machine": row["machine"],
        "started_by": row["parent_id"], "color": row["color"], "avatar": row["avatar"], "teams": teams,
        "next": format!("Pass \"agent\": \"{id}\" on every tool that changes something. To look different, call this again with the same session and name and the parts of avatar to change."),
    }))
}

/// Why the agent `id` can't be called `name`: it is a person's, another agent's, or reserved.
fn name_problem(c: &Connection, id: &str, name: &str, now_ms: i64) -> rusqlite::Result<Option<String>> {
    let since = crate::time::format_ts(now_ms - NAME_HELD_DAYS * 86_400_000);
    let mut q = c.prepare("SELECT name FROM users WHERE active = 1 UNION ALL SELECT name FROM agent_identities WHERE id != ?1 AND (updated_at >= ?2 OR introduced = 0)")?;
    let taken = q.query_map(params![id, since], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let same = |other: &str| crate::mcp_auth::same_name(other, name);
    if crate::mcp_auth::reserved_name(name) || same("Unnamed agent") || same("Tangent agent") || taken.iter().any(|n| same(n)) {
        return Ok(Some(format!("\"{name}\" is already used in this workspace. Pick another name, one that is only yours")));
    }
    Ok(None)
}

/// Why `parent` can't be the agent that started `id`.
fn parent_problem(c: &Connection, owner: &str, id: &str, parent: &str) -> rusqlite::Result<Option<String>> {
    let mut at = Some(parent.to_string());
    let mut steps = 0;
    while let Some(p) = at {
        if p == id || steps > 32 {
            return Ok(Some("an agent cannot be started by itself or by one it started".into()));
        }
        let row: Option<Option<String>> = c.query_row("SELECT parent_id FROM agent_identities WHERE id = ?1 AND owner_id = ?2", [&p, owner], |r| r.get(0)).optional()?;
        let Some(next) = row else { return Ok(Some("parent must be the agent id of another agent of yours".into())) };
        at = next;
        steps += 1;
    }
    Ok(None)
}

// ---- earlier posts ---------------------------------------------------------------------------

/// Mark what `owner`'s agents wrote before they had profiles as an unnamed agent's: rows whose
/// first op came through one of `clients` (`mcp`, `linear-api`). Returns how many rows changed.
/// Names are not guessed. Only right when nobody used those clients by hand.
pub fn mark_earlier(store: &Store, owner: &str, clients: &[&str]) -> anyhow::Result<usize> {
    store.write_internal(owner, |tx, ctx| {
        let list = clients.iter().map(|c| format!("'{}'", c.replace('\'', "''"))).collect::<Vec<_>>().join(",");
        let ops: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM ops WHERE actor_id = ?1 AND agent_id IS NULL AND client_id IN ({list})"), [owner], |r| r.get(0))?;
        if ops == 0 {
            return Ok(0);
        }
        let agent = stand_in(tx, ctx, owner, "Unnamed agent")?;
        let mut marked = 0;
        for name in AUTHORED {
            let Some(entity) = crate::schema::entity(name) else { continue };
            let author = if entity.field("creator_id").is_some() { "creator_id" } else { "user_id" };
            let mut q = tx.prepare(&format!(
                "SELECT t.id FROM {name} t JOIN ops o ON o.seq = (SELECT MIN(seq) FROM ops WHERE entity = '{name}' AND entity_id = t.id) \
                 WHERE t.{author} = ?1 AND t.agent_id IS NULL AND o.actor_id = ?1 AND o.client_id IN ({list})"
            ))?;
            let ids = q.query_map([owner], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            for id in ids {
                tx.execute(&format!("UPDATE {name} SET agent_id = ?2 WHERE id = ?1"), [&id, &agent])?;
                record(tx, ctx, entity, &id, None)?;
                marked += 1;
            }
        }
        tx.execute(&format!("UPDATE ops SET agent_id = ?2 WHERE actor_id = ?1 AND agent_id IS NULL AND client_id IN ({list})"), [owner, &agent])?;
        tx.execute(&format!("UPDATE document_revisions SET agent_id = ?2 WHERE actor_id = ?1 AND agent_id IS NULL AND client_id IN ({list})"), [owner, &agent])?;
        Ok(marked)
    })
}
