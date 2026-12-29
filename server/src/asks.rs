//! Asks (ASK area): requests from people who may have no Tangent account, filed as issues in a
//! team's triage. This is the channel-agnostic core; Slack, email and the web portal call
//! [`file_ask`] (or the HTTP intake below) with what their channel knows about the requester.
//!
//! - **Settings** (`asks_settings`, one synced row with id `asks`): admins turn Asks on (off by
//!   default) and pick the feature level, the self-hosted stand-in for plan tiers. `basic` has
//!   intake from channels, private Asks, templates and form fields; `advanced` also allows the
//!   switches `web_forms` (portal channels) and `slack_advanced` (auto-creating an Ask from every
//!   message in a Slack channel). Going back to basic turns both switches off.
//! - **Who manages the configuration** is the workspace permission `manage_asks` (members.rs):
//!   admins only by default, and admins may open it to every member.
//! - **Intake channels** (`intake_channels`): a Slack channel, an email address, a portal page or
//!   an HTTP client, each with the teams it files into (`teams`: `[{team_id, template_ids}]`),
//!   the team templates enabled per team (workspace templates do not qualify), one default
//!   template for Asks created automatically, a default team, and whether Asks without a
//!   template are allowed. The "Private Asks" channel (id `private-asks`, kind `private`) exists
//!   once in every workspace: requests sent in direct messages or the bot's home. Its teams must
//!   be private teams, so the issue stays with that team.
//! - **Asks** (`asks`): one per request: the issue it became, the channel, the requester (name,
//!   email, an external id such as a Slack user id, and the matching account), and whether it is
//!   private. Only the server writes them. An Ask is seen by whoever sees its issue, guests never
//!   (the owning team's members, and people the issue is shared with who are not guests), and by
//!   its requester's account. A private Ask is seen by the owning team's members and the
//!   requester's account only.
//! - **Verified requesters**: the requester's account is matched only when the channel vouches
//!   for who the requester is, like a Slack user's verified email: a token minted
//!   with `vouches_for_requesters` (for a transport that authenticates each requester itself: a
//!   Slack app reading Slack's verified user email, a portal behind sign-in, an email gateway
//!   that checks the sender), or an in-process caller that sets [`Requester::verified`]. The
//!   account must be an active person who is not a guest. Only such a token lists a requester's
//!   Asks (`/requests`), and only those filed through its own channel.
//! - **Intake**: `POST /api/asks/<channel token>`. Tokens are named, several per channel, listed
//!   and revoked by whoever manages Asks and sees every team the channel files into (anyone else
//!   gets 404, as for a channel that doesn't exist); each mint and revoke is audited. The issue
//!   starts in the team's triage when triage is on, else in the team's default status. Required form inputs must be answered; an Ask created automatically
//!   (`auto`) uses the channel's default template, and when a required value is missing no Ask
//!   is made at all. Files for upload inputs go through the channel first
//!   (`POST /api/asks/<token>/files`); an answer naming any other file is refused.
//!   The requester sees their own Asks with `GET /api/asks/<token>/requests?email=…` (through a
//!   vouching token) or `GET /api/asks/mine` (signed in).
//!
//! HTTP routes (all JSON; documented in `docs/integrations/asks.md`):
//! - `POST /api/asks/<token>`: file an Ask. `POST /api/asks/<token>/files`: upload a file for an
//!   upload input. `GET /api/asks/<token>/requests?email=|external_id=`: a verified requester's
//!   Asks in this channel (vouching tokens only).
//! - `GET /api/asks/mine`: the signed-in person's Asks.
//! - `POST /api/asks/channels/<id>/tokens` `{name, vouches_for_requesters}`: mint (shown once).
//!   `POST /api/asks/channels/<id>/token` mints too (older clients; it no longer revokes others).
//!   `GET /api/asks/channels/<id>/tokens`: list. `DELETE /api/asks/channels/<id>/tokens/<token id>`:
//!   revoke.

use crate::access::Scope;
use crate::compat::CompatState;
use crate::inbound::INBOUND_USER_ID;
use crate::schema::{Entity, Kind::*, req, w};
use crate::store::{Ctx, Mutation, MutationError, Store, fail, hash_token, read_row};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;

pub static ASKS_SETTINGS: Entity = Entity {
    name: "asks_settings",
    fields: &[w("enabled", Bool), w("level", Text), w("web_forms", Bool), w("slack_advanced", Bool), crate::schema::ro("updated_at", Text)],
};

pub static INTAKE_CHANNELS: Entity = Entity {
    name: "intake_channels",
    fields: &[
        req("name", Text),
        w("kind", Text),
        w("external_ref", Text),
        w("teams", Json),
        w("default_template_id", Text),
        w("default_team_id", Text),
        w("allow_no_template", Bool),
        w("auto_create", Bool),
        crate::schema::ro("creator_id", Text),
        crate::schema::ro("created_at", Text),
        crate::schema::ro("updated_at", Text),
    ],
};

/// Written by the server only (`before_create` refuses everyone else), so the fields are
/// "writable" for the server's own create.
pub static ASKS: Entity = Entity {
    name: "asks",
    fields: &[
        w("team_id", Text),
        w("issue_id", Text),
        w("channel_id", Text),
        w("source", Text),
        w("requester_name", Text),
        w("requester_email", Text),
        w("requester_external_id", Text),
        w("requester_user_id", Text),
        w("private", Bool),
        w("template_id", Text),
        w("external_id", Text),
        w("created_at", Text),
    ],
};

pub const SETTINGS_ID: &str = "asks";
pub const PRIVATE_CHANNEL_ID: &str = "private-asks";
pub const LEVELS: &[&str] = &["basic", "advanced"];
pub const CHANNEL_KINDS: &[&str] = &["slack", "private", "email", "portal", "api"];
pub const ENTITY_NAMES: &[&str] = &["asks_settings", "intake_channels", "asks"];

pub fn is_asks_entity(name: &str) -> bool {
    ENTITY_NAMES.contains(&name)
}

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS asks_settings (
  id TEXT PRIMARY KEY,
  enabled INTEGER NOT NULL DEFAULT 0,
  level TEXT NOT NULL DEFAULT 'basic',
  web_forms INTEGER NOT NULL DEFAULT 0,
  slack_advanced INTEGER NOT NULL DEFAULT 0,
  updated_at TEXT
);
CREATE TABLE IF NOT EXISTS intake_channels (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  kind TEXT NOT NULL DEFAULT 'api',
  external_ref TEXT,
  teams TEXT NOT NULL DEFAULT '[]',
  default_template_id TEXT,
  default_team_id TEXT,
  allow_no_template INTEGER NOT NULL DEFAULT 1,
  auto_create INTEGER NOT NULL DEFAULT 0,
  creator_id TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS asks (
  id TEXT PRIMARY KEY,
  team_id TEXT NOT NULL,
  issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
  channel_id TEXT,
  source TEXT NOT NULL,
  requester_name TEXT,
  requester_email TEXT,
  requester_external_id TEXT,
  requester_user_id TEXT,
  private INTEGER NOT NULL DEFAULT 0,
  template_id TEXT,
  external_id TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS asks_issue ON asks(issue_id);
CREATE INDEX IF NOT EXISTS asks_requester ON asks(requester_email, requester_external_id);
CREATE TABLE IF NOT EXISTS ask_channel_tokens (
  id TEXT PRIMARY KEY,
  channel_id TEXT NOT NULL REFERENCES intake_channels(id) ON DELETE CASCADE,
  token_hash TEXT NOT NULL UNIQUE,
  created_by TEXT,
  created_at TEXT NOT NULL,
  last_used_at TEXT
);
CREATE TABLE IF NOT EXISTS ask_channel_files (
  file_id TEXT PRIMARY KEY,
  channel_id TEXT NOT NULL REFERENCES intake_channels(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL
);
"#;

/// Tables, the settings row (off, basic) and the one Private Asks channel.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)?;
    // Email addresses, threads and the portal (ask_email.rs, ask_portal.rs).
    crate::ask_email::migrate(conn)?;
    crate::ask_portal::migrate(conn)?;
    // Slack (chat/asks.rs): its tables and the "All public Slack channels" channel, made below.
    // Named tokens, and whether a token vouches for the requesters it sends (added later).
    for (col, ddl) in [("name", "ALTER TABLE ask_channel_tokens ADD COLUMN name TEXT NOT NULL DEFAULT 'Intake token'"), ("vouches", "ALTER TABLE ask_channel_tokens ADD COLUMN vouches INTEGER NOT NULL DEFAULT 0")] {
        let has: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('ask_channel_tokens') WHERE name = ?1", [col], |r| r.get(0))?;
        if has == 0 {
            conn.execute_batch(ddl)?;
        }
    }
    conn.execute("INSERT OR IGNORE INTO asks_settings (id, enabled, level, web_forms, slack_advanced) VALUES (?1, 0, 'basic', 0, 0)", [SETTINGS_ID])?;
    let now = crate::store::now();
    conn.execute(
        "INSERT OR IGNORE INTO intake_channels (id, name, kind, teams, allow_no_template, auto_create, created_at, updated_at) VALUES (?1, 'Private Asks', 'private', '[]', 1, 0, ?2, ?2)",
        params![PRIVATE_CHANNEL_ID, now],
    )?;
    crate::chat::asks::migrate(conn)?;
    Ok(())
}

// ---- settings and channels --------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub enabled: bool,
    pub level: String,
    pub web_forms: bool,
    pub slack_advanced: bool,
}

impl Settings {
    pub fn advanced(&self) -> bool {
        self.level == "advanced"
    }
    /// Portal pages and their forms (an advanced feature).
    pub fn allows_web_forms(&self) -> bool {
        self.advanced() && self.web_forms
    }
    /// Auto-creating Asks from every message in a Slack channel (an advanced feature).
    pub fn allows_slack_advanced(&self) -> bool {
        self.advanced() && self.slack_advanced
    }
}

pub fn settings(conn: &Connection) -> rusqlite::Result<Settings> {
    let row = read_row(conn, &ASKS_SETTINGS, SETTINGS_ID)?.unwrap_or(Json::Null);
    Ok(Settings {
        enabled: row["enabled"].as_bool().unwrap_or(false),
        level: row["level"].as_str().unwrap_or("basic").to_string(),
        web_forms: row["web_forms"].as_bool().unwrap_or(false),
        slack_advanced: row["slack_advanced"].as_bool().unwrap_or(false),
    })
}

/// One team an intake channel files into, and the team templates enabled for it there.
#[derive(Clone, Debug)]
pub struct ChannelTeam {
    pub team_id: String,
    pub template_ids: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub teams: Vec<ChannelTeam>,
    pub default_template_id: Option<String>,
    pub default_team_id: Option<String>,
    pub allow_no_template: bool,
    pub auto_create: bool,
}

impl Channel {
    pub fn is_private(&self) -> bool {
        self.kind == "private"
    }
    fn team(&self, id: &str) -> Option<&ChannelTeam> {
        self.teams.iter().find(|t| t.team_id == id)
    }
}

fn parse_teams(v: &Json) -> Vec<ChannelTeam> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            Some(ChannelTeam {
                team_id: t.get("team_id")?.as_str()?.to_string(),
                template_ids: t.get("template_ids").and_then(Json::as_array).into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect(),
            })
        })
        .collect()
}

pub fn channel(conn: &Connection, id: &str) -> rusqlite::Result<Option<Channel>> {
    Ok(read_row(conn, &INTAKE_CHANNELS, id)?.map(|r| Channel {
        id: id.to_string(),
        name: r["name"].as_str().unwrap_or_default().to_string(),
        kind: r["kind"].as_str().unwrap_or("api").to_string(),
        teams: parse_teams(&r["teams"]),
        default_template_id: r["default_template_id"].as_str().map(str::to_string),
        default_team_id: r["default_team_id"].as_str().map(str::to_string),
        allow_no_template: r["allow_no_template"].as_bool().unwrap_or(true),
        auto_create: r["auto_create"].as_bool().unwrap_or(false),
    }))
}

/// The scope of an Ask: whoever sees its issue except guests, or for a private Ask the owning
/// team's members; plus the requester's account either way.
pub(crate) fn row_scope(r: &mut crate::access::Resolver<'_>, row: &Json) -> rusqlite::Result<Scope> {
    let private = row.get("private").and_then(Json::as_bool).unwrap_or(false);
    let base = match (row.get("team_id").and_then(Json::as_str), row.get("issue_id").and_then(Json::as_str)) {
        (Some(t), _) if private => Scope::Members(vec![t.to_string()]),
        (_, Some(issue)) => r.of_issue_members(Some(issue))?,
        (Some(t), None) => Scope::Members(vec![t.to_string()]),
        (None, None) => Scope::NonGuest,
    };
    let Some(requester) = row.get("requester_user_id").and_then(Json::as_str).map(str::to_string) else { return Ok(base) };
    Ok(match base {
        Scope::Users { base, mut users } => {
            if !users.contains(&requester) {
                users.push(requester);
            }
            Scope::Users { base, users }
        }
        base => Scope::Users { base: Some(Box::new(base)), users: vec![requester] },
    })
}

// ---- writes through Store::mutate -------------------------------------------------------------

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

fn is_admin(conn: &Connection, user: &str) -> rusqlite::Result<bool> {
    Ok(user.is_empty() || crate::auth::role_of(conn, user)?.as_deref().is_some_and(crate::access::is_admin_role))
}

/// The server or one of its integration actors (never a person or an app acting for one).
fn is_server_actor(conn: &Connection, user: &str) -> rusqlite::Result<bool> {
    if user.is_empty() {
        return Ok(true);
    }
    let kind: Option<String> = conn.query_row("SELECT kind FROM users WHERE id = ?1", [user], |r| r.get(0)).optional()?;
    Ok(kind.as_deref() == Some("system"))
}

/// Whether `user` may manage channels, teams and templates of Asks (`manage_asks`).
pub fn may_manage(conn: &Connection, user: &str) -> rusqlite::Result<bool> {
    if user.is_empty() {
        return Ok(true);
    }
    crate::members::allowed(conn, "manage_asks", user)
}

pub(crate) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let ts = json!(ctx.ts);
    match entity.name {
        "asks_settings" => fail(m, "the Asks settings row is made by the server; update it instead"),
        "asks" => {
            if !is_server_actor(tx, ctx.actor_id).map_err(db(m))? {
                return fail(m, "Asks are filed through an intake channel, not written directly");
            }
            data.insert("created_at".into(), ts);
            Ok(())
        }
        "intake_channels" => {
            if !may_manage(tx, ctx.actor_id).map_err(db(m))? {
                return fail(m, "only admins can manage Asks channels in this workspace");
            }
            match data.get("kind") {
                None | Some(Json::Null) => {
                    data.insert("kind".into(), json!("api"));
                }
                Some(Json::String(k)) if k == "private" => return fail(m, "the workspace has one Private Asks channel; configure that one"),
                Some(Json::String(k)) if CHANNEL_KINDS.contains(&k.as_str()) => {}
                _ => return fail(m, format!("channel kind must be one of {}", CHANNEL_KINDS.join(", "))),
            }
            for (k, v) in [("teams", json!([])), ("allow_no_template", json!(true)), ("auto_create", json!(false))] {
                if data.get(k).is_none_or(Json::is_null) {
                    data.insert(k.into(), v);
                }
            }
            check_channel(tx, ctx, m, data, None)?;
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(crate) fn before_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match entity.name {
        "asks" => fail(m, "an Ask is a record of a request and cannot change"),
        "asks_settings" => {
            if !is_admin(tx, ctx.actor_id).map_err(db(m))? {
                return fail(m, "only admins change the Asks settings");
            }
            for k in ["enabled", "web_forms", "slack_advanced"] {
                if data.get(k).is_some_and(Json::is_null) {
                    return fail(m, format!("field '{k}' cannot be cleared"));
                }
            }
            let level = match data.get("level") {
                None => before["level"].as_str().unwrap_or("basic").to_string(),
                Some(Json::String(l)) if LEVELS.contains(&l.as_str()) => l.clone(),
                Some(_) => return fail(m, "level must be basic or advanced"),
            };
            if level == "basic" {
                for k in ["web_forms", "slack_advanced"] {
                    if data.get(k).and_then(Json::as_bool) == Some(true) {
                        return fail(m, "web forms and the advanced Slack options need the advanced level");
                    }
                    // Back to basic: the advanced switches go off.
                    if before[k].as_bool() == Some(true) {
                        data.insert(k.into(), json!(false));
                    }
                }
            }
            if !data.is_empty() {
                data.insert("updated_at".into(), json!(ctx.ts));
            }
            Ok(())
        }
        "intake_channels" => {
            if !may_manage(tx, ctx.actor_id).map_err(db(m))? {
                // Members who see an email address's team change its team and template
                // (ask_email.rs routes the other settings). Nothing else.
                const MEMBER_KEYS: &[&str] = &["teams", "default_team_id", "default_template_id", "allow_no_template"];
                let email = before["kind"].as_str() == Some("email");
                let current = before["default_team_id"].as_str().map(str::to_string);
                let sees = match &current {
                    Some(t) => crate::access::Access::for_user(tx, ctx.actor_id).map_err(db(m))?.sees_team(t),
                    None => false,
                };
                let guest = crate::auth::role_of(tx, ctx.actor_id).map_err(db(m))?.is_none_or(|r| r == "guest");
                if !email || !sees || guest || data.keys().any(|k| !MEMBER_KEYS.contains(&k.as_str())) {
                    return fail(m, "only admins can manage Asks channels in this workspace");
                }
            }
            if let Some(k) = data.get("kind")
                && Some(k) != before.get("kind")
            {
                return fail(m, "a channel's kind is set when it is made");
            }
            for k in ["teams", "allow_no_template", "auto_create"] {
                if data.get(k).is_some_and(Json::is_null) {
                    return fail(m, format!("field '{k}' cannot be cleared"));
                }
            }
            check_channel(tx, ctx, m, data, Some(before))?;
            if !data.is_empty() {
                data.insert("updated_at".into(), json!(ctx.ts));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(crate) fn before_delete(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> Result<(), MutationError> {
    match entity.name {
        "asks_settings" => fail(m, "the Asks settings row cannot be deleted"),
        "intake_channels" if before["id"].as_str() == Some(PRIVATE_CHANNEL_ID) => fail(m, "the Private Asks channel cannot be deleted; remove its teams instead"),
        "intake_channels" if before["id"].as_str() == Some(crate::chat::asks::PUBLIC_CHANNEL_ID) => fail(m, "the All public Slack channels channel cannot be deleted; remove its teams instead"),
        "intake_channels" if !may_manage(tx, ctx.actor_id).map_err(db(m))? => fail(m, "only admins can manage Asks channels in this workspace"),
        "asks" if !is_server_actor(tx, ctx.actor_id).map_err(db(m))? => fail(m, "an Ask goes away with its issue"),
        _ => Ok(()),
    }
}

/// The value after this write: the one sent, else the stored one.
fn merged<'a>(data: &'a Map<String, Json>, before: Option<&'a Json>, key: &str) -> Option<&'a Json> {
    match data.get(key) {
        Some(v) => Some(v),
        None => before.and_then(|b| b.get(key)),
    }
}

/// A channel's teams, templates, defaults and advanced options.
fn check_channel(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    if let Some(n) = data.get("name") {
        let ok = n.as_str().is_some_and(|n| !n.trim().is_empty() && n.chars().count() <= 80);
        if !ok {
            return fail(m, "a channel needs a name of at most 80 characters");
        }
    }
    let kind = merged(data, before, "kind").and_then(Json::as_str).unwrap_or("api").to_string();
    let s = settings(tx).map_err(db(m))?;
    if kind == "portal" && before.is_none() && !s.allows_web_forms() {
        return fail(m, "web forms are an advanced Asks feature; an admin can turn them on in Asks settings");
    }
    if data.get("auto_create").and_then(Json::as_bool) == Some(true) {
        if kind != "slack" {
            return fail(m, "auto-creating an Ask from every message works in Slack channels only");
        }
        if m.id == crate::chat::asks::PUBLIC_CHANNEL_ID {
            return fail(m, "auto-creating an Ask from every message needs a configuration for a single Slack channel");
        }
        if !s.allows_slack_advanced() {
            return fail(m, "auto-creating Asks from every message is an advanced Asks feature; an admin can turn it on in Asks settings");
        }
        // Asks never files every message of a private channel (only 🎫, the menu and mentions).
        if let Some(ext) = merged(data, before, "external_ref").and_then(Json::as_str) {
            let private: bool = tx.query_row("SELECT COUNT(*) > 0 FROM slack_ask_channels WHERE channel_id = ?1 AND is_private = 1", [ext], |r| r.get(0)).map_err(db(m))?;
            if private {
                return fail(m, "auto-creating an Ask from every message works in public Slack channels only; in a private channel, file with 🎫 or a mention");
            }
        }
    }
    let raw_teams = merged(data, before, "teams").cloned().unwrap_or(json!([]));
    let Some(sent) = raw_teams.as_array() else { return fail(m, "teams must be a list of {team_id, template_ids}") };
    let access = if ctx.actor_id.is_empty() { crate::access::Access::server() } else { crate::access::Access::for_user(tx, ctx.actor_id).map_err(db(m))? };
    let teams_changed = data.contains_key("teams");
    // The writer read the channel without the teams they can't see (`Access::redact`): those
    // entries stay as they were.
    let mut list: Vec<Json> = sent.clone();
    let mut kept_hidden: Vec<String> = vec![];
    if teams_changed && let Some(b) = before {
        for entry in b["teams"].as_array().into_iter().flatten() {
            let Some(team) = entry["team_id"].as_str() else { continue };
            if !access.sees_team(team) && !sent.iter().any(|e| e["team_id"].as_str() == Some(team)) {
                kept_hidden.push(team.to_string());
                list.push(entry.clone());
            }
        }
    }
    let mut seen: Vec<String> = vec![];
    let mut templates: Vec<String> = vec![];
    for entry in &list {
        let Some(obj) = entry.as_object() else { return fail(m, "each team entry must be an object") };
        if let Some(k) = obj.keys().find(|k| !["team_id", "template_ids"].contains(&k.as_str())) {
            return fail(m, format!("team entry: '{k}' is not supported; use team_id, template_ids"));
        }
        let Some(team) = obj.get("team_id").and_then(Json::as_str) else { return fail(m, "each team entry needs a team_id") };
        if seen.iter().any(|t| t == team) {
            return fail(m, "a team is connected to a channel only once");
        }
        seen.push(team.to_string());
        let row: Option<(String, bool, Option<String>)> =
            tx.query_row("SELECT key, private, deleted_at FROM teams WHERE id = ?1", [team], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().map_err(db(m))?;
        let Some((key, private, deleted)) = row else { return fail(m, "team does not exist") };
        // A team without triage takes Asks into its default status (`file_ask`).
        if teams_changed && !kept_hidden.iter().any(|t| t == team) {
            if deleted.is_some() || !access.sees_team(team) {
                return fail(m, "team does not exist");
            }
            if kind == "private" && !private {
                return fail(m, format!("private Asks stay between the requester and the team, so they file into private teams only; {key} is public"));
            }
        }
        let ids = match obj.get("template_ids") {
            None | Some(Json::Null) => vec![],
            Some(Json::Array(a)) if a.iter().all(Json::is_string) => a.iter().filter_map(Json::as_str).map(str::to_string).collect::<Vec<_>>(),
            Some(_) => return fail(m, "template_ids must be a list of template ids"),
        };
        for id in ids {
            let owner: Option<Option<String>> = tx.query_row("SELECT team_id FROM templates WHERE id = ?1", [&id], |r| r.get(0)).optional().map_err(db(m))?;
            match owner {
                None => return fail(m, "template does not exist"),
                Some(None) => return fail(m, "only team templates can be used with Asks; workspace templates are not available here"),
                Some(Some(t)) if t != team => return fail(m, format!("a template enabled for {key} must be one of {key}'s templates")),
                _ => {}
            }
            templates.push(id);
        }
    }
    // Normalise: every entry carries its list.
    if teams_changed {
        let clean: Vec<Json> = list
            .iter()
            .map(|e| json!({ "team_id": e["team_id"], "template_ids": e.get("template_ids").filter(|v| !v.is_null()).cloned().unwrap_or(json!([])) }))
            .collect();
        data.insert("teams".into(), Json::Array(clean));
    }
    match merged(data, before, "default_template_id") {
        None | Some(Json::Null) => {}
        Some(Json::String(t)) if templates.contains(t) => {}
        Some(Json::String(_)) if teams_changed && !data.contains_key("default_template_id") => {
            // Its template was turned off: the channel has no default any more.
            data.insert("default_template_id".into(), Json::Null);
        }
        Some(_) => return fail(m, "the default template must be one of the templates enabled in this channel"),
    }
    match merged(data, before, "default_team_id") {
        None | Some(Json::Null) => {}
        Some(Json::String(t)) if seen.contains(t) => {}
        Some(Json::String(_)) if teams_changed && !data.contains_key("default_team_id") => {
            data.insert("default_team_id".into(), Json::Null);
        }
        Some(_) => return fail(m, "the default team must be one of the channel's teams"),
    }
    Ok(())
}

// ---- intake -----------------------------------------------------------------------------------

/// Who sent a request. Not a Tangent account: an account is matched by email when there is one.
#[derive(Clone, Debug, Default)]
pub struct Requester {
    pub name: Option<String>,
    pub email: Option<String>,
    pub external_id: Option<String>,
    /// The channel authenticated this requester itself (Slack's verified user email, a portal
    /// sign-in): only then is the Ask attached to the account with that email. A request body
    /// never sets this; the HTTP intake takes it from the token (`vouches_for_requesters`).
    pub verified: bool,
}

/// One request as a channel hands it over.
#[derive(Clone, Debug, Default)]
pub struct AskInput {
    pub title: Option<String>,
    pub description: Option<String>,
    pub requester: Requester,
    /// Team key or id; else the template's team, the channel's default team, or its one team.
    pub team: Option<String>,
    /// Template id or name, among those enabled for the team in this channel.
    pub template: Option<String>,
    /// Form answers by input id: text, or a list (checkboxes, uploads).
    pub fields: Map<String, Json>,
    /// Created automatically (an emoji, a bot rule): the channel's default template applies,
    /// and the Ask is skipped when a required value is missing.
    pub auto: bool,
    /// `message`: auto-created from an ordinary message in a Slack channel (advanced).
    pub trigger: Option<String>,
    /// The channel's id for this request (a message id), so a redelivery files nothing new.
    pub external_id: Option<String>,
}

/// What became of a request.
#[derive(Debug)]
pub enum Outcome {
    Filed(Json),
    Duplicate(Json),
    /// Not filed, on purpose (an automatic Ask whose required values are missing).
    Skipped(Json),
}

/// Why a request was refused: status, message, and the required inputs left empty.
#[derive(Debug)]
pub struct Refusal {
    pub status: StatusCode,
    pub message: String,
    pub missing: Vec<String>,
}

fn refuse<T>(status: StatusCode, message: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal { status, message: message.into(), missing: vec![] })
}

fn trimmed(v: Option<&Json>) -> Option<String> {
    v.and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Read the HTTP body of an Ask.
pub fn parse_input(body: &[u8]) -> Result<AskInput, String> {
    let v: Json = serde_json::from_slice(body).map_err(|e| format!("the body is not JSON: {e}"))?;
    let Some(o) = v.as_object() else { return Err("the body must be a JSON object".into()) };
    let r = o.get("requester").cloned().unwrap_or(Json::Null);
    if !r.is_null() && !r.is_object() {
        return Err("requester must be an object {name, email, external_id}".into());
    }
    let fields = match o.get("fields") {
        None | Some(Json::Null) => Map::new(),
        Some(Json::Object(f)) => f.clone(),
        Some(_) => return Err("fields must be an object of answers by input id".into()),
    };
    for k in ["title", "description", "team", "template", "trigger"] {
        if o.get(k).is_some_and(|v| !v.is_null() && !v.is_string()) {
            return Err(format!("{k} must be text"));
        }
    }
    let external_id = match o.get("external_id") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) if !s.trim().is_empty() && s.len() <= 200 => Some(s.trim().to_string()),
        Some(Json::Number(n)) => Some(n.to_string()),
        Some(_) => return Err("external_id must be a non-empty string of at most 200 characters".into()),
    };
    Ok(AskInput {
        title: trimmed(o.get("title")),
        description: o.get("description").and_then(Json::as_str).map(str::to_string),
        requester: Requester { name: trimmed(r.get("name")), email: trimmed(r.get("email")).map(|e| e.to_lowercase()), external_id: trimmed(r.get("external_id")), verified: false },
        team: trimmed(o.get("team")),
        template: trimmed(o.get("template")),
        fields,
        auto: o.get("auto").and_then(Json::as_bool).unwrap_or(false),
        trigger: trimmed(o.get("trigger")),
        external_id,
    })
}

/// The issue source a channel's Asks carry (templates.rs).
fn issue_source(kind: &str) -> &'static str {
    match kind {
        "slack" | "private" => "slack",
        "email" => "email",
        "portal" => "form",
        _ => "inbound",
    }
}

/// An issue made from a request: the fields, attachments and sub-issues.
struct Composed {
    data: Map<String, Json>,
    files: Vec<String>,
    links: Vec<String>,
    subs: Vec<Map<String, Json>>,
    /// The answer of an input mapped to `customer`: a customer's name or domain.
    customer: Option<String>,
    /// The template's agent, left out because it can no longer be delegated the issue.
    skipped_agent: Option<String>,
}

fn answers(v: Option<&Json>) -> Vec<String> {
    match v {
        Some(Json::String(s)) => vec![s.trim().to_string()],
        Some(Json::Array(a)) => a.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string()).or_else(|| x.as_i64().map(|n| n.to_string()))).collect(),
        Some(Json::Number(n)) => vec![n.to_string()],
        Some(Json::Bool(true)) => vec!["Yes".into()],
        _ => vec![],
    }
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect()
}

/// Fill a template (or none) with the request: the same rules as the composer's form
/// (`composeForm` in TangentKit). Returns the required inputs left empty as an error.
fn compose(c: &Connection, channel_id: &str, team_id: &str, template: Option<&Json>, input: &AskInput) -> Result<Result<Composed, Vec<String>>, String> {
    let mut data = Map::new();
    data.insert("team_id".into(), json!(team_id));
    let mut subs = vec![];
    let (mut files, mut links) = (vec![], vec![]);
    let message = input.description.clone().filter(|d| !d.trim().is_empty());
    let Some(t) = template else {
        let Some(title) = input.title.clone() else { return Err("title is required".into()) };
        data.insert("title".into(), json!(title.chars().take(500).collect::<String>()));
        data.insert("description".into(), json!(message.unwrap_or_default()));
        return Ok(Ok(Composed { data, files, links, subs, customer: None, skipped_agent: None }));
    };
    let template_id = t["id"].as_str().unwrap_or_default();
    let applied = crate::intake_addresses::apply_template(c, INBOUND_USER_ID, template_id, &mut data).map_err(|e| e.to_string())?;
    subs = applied.subs;
    let skipped_agent = applied.skipped_agent;
    // Every Ask starts in triage, whatever status the template presets.
    data.remove("state_id");
    let mut title = input.title.clone();
    let mut mapped_description: Option<String> = None;
    let mut customer: Option<String> = None;
    let mut sections: Vec<String> = vec![];
    let mut missing: Vec<String> = vec![];
    let form: Vec<Json> = if t["kind"] == "form" { t["form"].as_array().cloned().unwrap_or_default() } else { vec![] };
    for f in &form {
        let ty = f["type"].as_str().unwrap_or_default();
        if ty == "instructions" {
            continue;
        }
        let id = f["id"].as_str().unwrap_or_default();
        let label = f["label"].as_str().unwrap_or(id).to_string();
        let got = answers(input.fields.get(id));
        if got.is_empty() {
            if f["required"].as_bool() == Some(true) {
                missing.push(label);
            }
            continue;
        }
        if ty == "upload" {
            for v in &got {
                if v.starts_with("https://") || v.starts_with("http://") {
                    links.push(v.clone());
                } else {
                    // Only files this channel uploaded: any other id (someone's private upload)
                    // reads like one that doesn't exist.
                    let ok: i64 = c
                        .query_row("SELECT COUNT(*) FROM ask_channel_files a JOIN files f ON f.id = a.file_id WHERE a.file_id = ?1 AND a.channel_id = ?2", params![v, channel_id], |r| r.get(0))
                        .map_err(|e| e.to_string())?;
                    if ok == 0 {
                        return Err(format!("{label}: file '{v}' was not uploaded through this channel (send it to /api/asks/<token>/files first)"));
                    }
                    files.push(v.clone());
                }
            }
            continue;
        }
        let one = got[0].clone();
        match f["maps_to"].as_str() {
            Some("title") => title = Some(one),
            Some("description") => mapped_description = Some(one),
            Some("customer") => customer = Some(one),
            Some("priority") => {
                if let Some(p) = crate::store::templates::priority_of(&one) {
                    data.insert("priority".into(), json!(p));
                }
            }
            Some("label_ids") => {
                let mut ids: Vec<Json> = data.get("label_ids").and_then(Json::as_array).cloned().unwrap_or_default();
                for name in &got {
                    let id: Option<String> = c
                        .query_row(
                            "SELECT id FROM labels WHERE lower(name) = lower(?1) AND is_group = 0 AND (team_id IS NULL OR team_id = ?2) ORDER BY team_id IS NULL LIMIT 1",
                            params![name, team_id],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?;
                    if let Some(id) = id.map(Json::String)
                        && !ids.contains(&id)
                    {
                        ids.push(id);
                    }
                }
                data.insert("label_ids".into(), Json::Array(ids));
            }
            Some("due_date") if crate::time::is_date(&one) => {
                data.insert("due_date".into(), json!(one));
            }
            Some("estimate") => {
                if let Ok(n) = one.parse::<i64>() {
                    data.insert("estimate".into(), json!(n));
                }
            }
            Some(_) => {}
            None => {
                let value = if ty == "checkboxes" { got.iter().map(|a| format!("- {a}")).collect::<Vec<_>>().join("\n") } else { one };
                sections.push(format!("**{label}**\n{value}"));
            }
        }
    }
    if !missing.is_empty() {
        return Ok(Err(missing));
    }
    let title = title.or_else(|| t["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)).unwrap_or_else(|| t["name"].as_str().unwrap_or("Ask").to_string());
    data.insert("title".into(), json!(title.chars().take(500).collect::<String>()));
    // The requester's own words replace the template's description; a form adds its answers.
    let lead = mapped_description.or(message).or_else(|| if form.is_empty() { t["body"].as_str().map(str::to_string).filter(|b| !b.is_empty()) } else { None });
    let description = lead.into_iter().chain(sections).collect::<Vec<_>>().join("\n\n");
    data.insert("description".into(), json!(description));
    Ok(Ok(Composed { data, files, links, subs, customer, skipped_agent }))
}

/// Find a template enabled for `team` in the channel by id or name.
fn enabled_template(c: &Connection, ch: &Channel, team: Option<&str>, wanted: &str) -> rusqlite::Result<Option<Json>> {
    for t in &ch.teams {
        if team.is_some_and(|x| x != t.team_id) {
            continue;
        }
        for id in &t.template_ids {
            if let Some(row) = read_row(c, &crate::schema::TEMPLATES, id)?
                && (id == wanted || row["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(wanted)))
            {
                return Ok(Some(row));
            }
        }
    }
    Ok(None)
}

fn team_id_of(c: &Connection, ch: &Channel, wanted: &str) -> rusqlite::Result<Option<String>> {
    let id: Option<String> = c.query_row("SELECT id FROM teams WHERE id = ?1 OR lower(key) = lower(?1)", [wanted], |r| r.get(0)).optional()?;
    Ok(id.filter(|i| ch.team(i).is_some()))
}

/// File one request that came in through `channel_id`.
pub fn file_ask(store: &Store, public_url: &str, channel_id: &str, input: &AskInput) -> Result<Outcome, Refusal> {
    let internal = |e: rusqlite::Error| Refusal { status: StatusCode::INTERNAL_SERVER_ERROR, message: e.to_string(), missing: vec![] };
    let s = store.with_conn(settings).map_err(internal)?;
    if !s.enabled {
        return refuse(StatusCode::FORBIDDEN, "Asks are turned off in this workspace; an admin can turn them on in settings");
    }
    let Some(ch) = store.with_conn(|c| channel(c, channel_id)).map_err(internal)? else { return refuse(StatusCode::NOT_FOUND, "unknown intake channel") };
    if ch.kind == "portal" && !s.allows_web_forms() {
        return refuse(StatusCode::FORBIDDEN, "web forms are an advanced Asks feature and are turned off");
    }
    if input.trigger.as_deref() == Some("message") && !(ch.auto_create && s.allows_slack_advanced()) {
        return Ok(Outcome::Skipped(json!({ "skipped": "this channel does not auto-create Asks from every message" })));
    }
    let r = &input.requester;
    if r.email.is_none() && r.external_id.is_none() {
        return refuse(StatusCode::BAD_REQUEST, "requester needs an email or an external_id");
    }
    if r.email.as_deref().is_some_and(|e| !e.contains('@') || e.len() > 254) {
        return refuse(StatusCode::BAD_REQUEST, "requester email is not an email address");
    }
    // A redelivery of the same request files nothing new.
    if let Some(ext) = &input.external_id {
        let seen: Option<(String, String)> = store
            .with_conn(|c| c.query_row("SELECT id, issue_id FROM asks WHERE channel_id = ?1 AND external_id = ?2", params![ch.id, ext], |r| Ok((r.get(0)?, r.get(1)?))).optional())
            .map_err(internal)?;
        if let Some((ask, issue)) = seen {
            let mut body = store.with_conn(|c| answer(c, public_url, &issue));
            body["ask_id"] = json!(ask);
            body["duplicate"] = json!(true);
            return Ok(Outcome::Duplicate(body));
        }
    }
    // Team and template.
    let explicit_team = match &input.team {
        Some(t) => match store.with_conn(|c| team_id_of(c, &ch, t)).map_err(internal)? {
            Some(id) => Some(id),
            None => return refuse(StatusCode::BAD_REQUEST, format!("team '{t}' is not connected to this channel")),
        },
        None => None,
    };
    let mut template: Option<Json> = None;
    let mut from_default = false;
    if let Some(wanted) = &input.template {
        match store.with_conn(|c| enabled_template(c, &ch, explicit_team.as_deref(), wanted)).map_err(internal)? {
            Some(t) => template = Some(t),
            None => return refuse(StatusCode::BAD_REQUEST, format!("template '{wanted}' is not enabled in this channel")),
        }
    } else if input.auto
        && let Some(d) = &ch.default_template_id
        && let Some(t) = store.with_conn(|c| enabled_template(c, &ch, explicit_team.as_deref(), d)).map_err(internal)?
    {
        template = Some(t);
        from_default = true;
    }
    let team = explicit_team
        .or_else(|| template.as_ref().and_then(|t| t["team_id"].as_str().map(str::to_string)))
        .or_else(|| ch.default_team_id.clone().filter(|d| ch.team(d).is_some()))
        .or_else(|| if ch.teams.len() == 1 { Some(ch.teams[0].team_id.clone()) } else { None });
    let Some(team) = team else {
        if ch.teams.is_empty() {
            return refuse(StatusCode::CONFLICT, "this channel is not connected to a team yet");
        }
        return refuse(StatusCode::BAD_REQUEST, "this channel files into several teams; name one with `team`");
    };
    if template.is_none() && !ch.allow_no_template {
        if input.auto {
            return Ok(Outcome::Skipped(json!({ "skipped": "this channel needs a template and has no default template" })));
        }
        return refuse(StatusCode::BAD_REQUEST, "this channel needs a template; pick one with `template`");
    }
    if ch.is_private() && !store.with_conn(|c| crate::access::team_is_private(c, &team)).map_err(internal)? {
        return refuse(StatusCode::CONFLICT, "private Asks file into private teams only, and this team is public now");
    }
    let composed = match store.with_conn(|c| compose(c, &ch.id, &team, template.as_ref(), input)) {
        Err(msg) => return refuse(StatusCode::BAD_REQUEST, msg),
        Ok(Err(missing)) => {
            if from_default {
                // A default template with required fields never auto-creates an Ask
                // whose required values are missing.
                return Ok(Outcome::Skipped(json!({ "skipped": "the default template has required inputs without answers", "missing": missing })));
            }
            return Err(Refusal { status: StatusCode::BAD_REQUEST, message: format!("answer the required inputs: {}", missing.join(", ")), missing });
        }
        Ok(Ok(c)) => c,
    };
    // The requester's account: only when the channel vouches for who they are, and never a
    // guest.
    let requester_user: Option<String> = match &r.email {
        Some(e) if r.verified => store.with_conn(|c| verified_account(c, e)).map_err(internal)?,
        _ => None,
    };
    let source = issue_source(&ch.kind);
    let mut data = composed.data;
    data.insert("source".into(), json!(source));
    // Triage when the team has it on, else the team's default status.
    if let Some(state) = store.with_conn(|c| intake_state(c, &team)).map_err(internal)? {
        data.insert("state_id".into(), json!(state));
    }
    store.ensure_system_user(INBOUND_USER_ID, "Inbound", "#8A8F98").map_err(|e| Refusal { status: StatusCode::INTERNAL_SERVER_ERROR, message: e.to_string(), missing: vec![] })?;
    let issue_id = uuid::Uuid::new_v4().to_string();
    let ask_id = uuid::Uuid::new_v4().to_string();
    let mk = |entity: &str, id: String, data: Map<String, Json>| Mutation { mutation_id: None, entity: entity.into(), id, kind: "create".into(), data };
    let mut batch = vec![mk("issues", issue_id.clone(), data)];
    let ask = json!({
        "team_id": team, "issue_id": issue_id, "channel_id": ch.id, "source": ch.kind,
        "requester_name": r.name, "requester_email": r.email, "requester_external_id": r.external_id,
        "requester_user_id": requester_user, "private": ch.is_private(),
        "template_id": template.as_ref().map(|t| t["id"].clone()), "external_id": input.external_id,
    });
    batch.push(mk("asks", ask_id.clone(), ask.as_object().cloned().unwrap_or_default().into_iter().filter(|(_, v)| !v.is_null()).collect()));
    for f in &composed.files {
        batch.push(mk("attachments", uuid::Uuid::new_v4().to_string(), json!({ "issue_id": issue_id, "kind": "file", "file_id": f }).as_object().cloned().unwrap_or_default()));
    }
    for u in &composed.links {
        batch.push(mk("attachments", uuid::Uuid::new_v4().to_string(), json!({ "issue_id": issue_id, "kind": "link", "title": u, "url": u }).as_object().cloned().unwrap_or_default()));
    }
    for mut sub in composed.subs {
        sub.insert("parent_id".into(), json!(issue_id));
        sub.insert("source".into(), json!(source));
        sub.remove("state_id");
        batch.push(mk("issues", uuid::Uuid::new_v4().to_string(), sub));
    }
    // A customer field: the request is recorded on that customer when customer tracking is on.
    let mut ignored = json!({});
    if let Some(name) = &composed.customer {
        let found = store.with_conn(|c| customer_named(c, name)).map_err(internal)?;
        match found {
            Some(customer) => {
                let body = batch[0].data.get("description").cloned().unwrap_or(json!(""));
                let req = json!({ "customer_id": customer, "issue_id": issue_id, "body": body, "requester_name": r.name, "requester_email": r.email });
                batch.push(mk("customer_requests", uuid::Uuid::new_v4().to_string(), req.as_object().cloned().unwrap_or_default().into_iter().filter(|(_, v)| !v.is_null()).collect()));
            }
            None => ignored["customer"] = json!(name),
        }
    }
    if let Some(note) = &composed.skipped_agent {
        ignored["agent"] = json!(note);
    }
    // A trusted portal or intake token can identify the requester. Email
    // and Slack keep their own channel rules and private Asks never infer a customer.
    store.mutate_computed(INBOUND_USER_ID, Some("asks"), |c| {
        if matches!(ch.kind.as_str(), "portal" | "api") && r.verified && composed.customer.is_none()
            && let Some(email) = r.email.as_deref()
        {
            let config = crate::customers::settings(c)?;
            if config.automatic("asks")
                && let Some(customer) = crate::customers::plan_domain(c, &config, email, &mut batch)?
            {
                let body = batch[0].data.get("description").and_then(Json::as_str).filter(|s| !s.is_empty())
                    .or_else(|| batch[0].data.get("title").and_then(Json::as_str)).unwrap_or_default();
                let request = crate::customers::issue_request(&customer, &issue_id, body, r.name.as_deref(), Some(email), None);
                batch.push(request);
            }
        }
        Ok(batch)
    }).map_err(|e| Refusal { status: StatusCode::BAD_REQUEST, message: e.message, missing: vec![] })?;
    let mut body = store.with_conn(|c| answer(c, public_url, &issue_id));
    body["ignored"] = ignored;
    body["ask_id"] = json!(ask_id);
    body["private"] = json!(ch.is_private());
    body["template_id"] = template.as_ref().map(|t| t["id"].clone()).unwrap_or(Json::Null);
    body["requester_user_id"] = json!(requester_user);
    Ok(Outcome::Filed(body))
}

/// The account a verified requester email belongs to: an active person who is not a guest.
fn verified_account(c: &Connection, email: &str) -> rusqlite::Result<Option<String>> {
    let id: Option<String> = c.query_row("SELECT id FROM users WHERE kind = 'person' AND active = 1 AND lower(email) = lower(?1)", [email], |r| r.get(0)).optional()?;
    let Some(id) = id else { return Ok(None) };
    Ok(crate::auth::role_of(c, &id)?.is_some_and(|r| r != "guest").then_some(id))
}

/// The status a new Ask starts in: the team's triage while triage is on, else its default status.
pub(crate) fn intake_state(c: &Connection, team: &str) -> rusqlite::Result<Option<String>> {
    let triage: bool = c.query_row("SELECT triage_enabled FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional()?.unwrap_or(false);
    if triage && let Some(s) = crate::store::triage::triage_state(c, team)? {
        return Ok(Some(s));
    }
    crate::store::workflow::default_state(c, team)
}

/// The customer a form answer names (its name or one of its domains), while customer tracking
/// is on (customers.rs).
fn customer_named(c: &Connection, answer: &str) -> rusqlite::Result<Option<String>> {
    if !crate::customers::settings(c)?.enabled {
        return Ok(None);
    }
    let a = answer.trim().to_lowercase();
    c.query_row(
        "SELECT id FROM customers WHERE lower(name) = ?1 OR EXISTS (SELECT 1 FROM json_each(customers.domains) d WHERE lower(d.value) = ?1) ORDER BY created_at LIMIT 1",
        [&a],
        |r| r.get(0),
    )
    .optional()
}

fn answer(c: &Connection, public_url: &str, issue_id: &str) -> Json {
    let issue = crate::lookup::issue(c, issue_id).ok();
    let identifier = issue.as_ref().map(|i| crate::lookup::identifier(c, i)).unwrap_or_default();
    let state: Option<(String, String)> = issue
        .as_ref()
        .and_then(|i| i["state_id"].as_str())
        .and_then(|s| c.query_row("SELECT name, type FROM workflow_states WHERE id = ?1", [s], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten());
    json!({
        "issue_id": issue_id,
        "identifier": identifier,
        "url": format!("{public_url}/issue/{identifier}"),
        "status": state.as_ref().map(|s| s.0.clone()),
        "status_type": state.as_ref().map(|s| s.1.clone()),
    })
}

/// What a requester sees of one of their Asks: the issue's title, status and assignee.
fn requester_view(c: &Connection, public_url: &str, ask: &Json) -> Json {
    let issue_id = ask["issue_id"].as_str().unwrap_or_default();
    let mut v = answer(c, public_url, issue_id);
    let issue = crate::lookup::issue(c, issue_id).ok();
    v["title"] = issue.as_ref().map(|i| i["title"].clone()).unwrap_or(Json::Null);
    let assignee: Option<String> = issue
        .as_ref()
        .and_then(|i| i["assignee_id"].as_str())
        .and_then(|a| c.query_row("SELECT name FROM users WHERE id = ?1", [a], |r| r.get(0)).optional().ok().flatten());
    v["assignee"] = json!(assignee);
    v["ask_id"] = ask["id"].clone();
    v["private"] = ask["private"].clone();
    v["created_at"] = ask["created_at"].clone();
    v
}

// ---- HTTP -------------------------------------------------------------------------------------

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, axum::Json(json!({ "error": { "message": message.into() } }))).into_response()
}

/// A live intake token: its channel, its id, and whether it vouches for its requesters.
struct TokenUse {
    channel: String,
    vouches: bool,
}

fn channel_by_token(store: &Store, token: &str) -> Option<TokenUse> {
    let hash = hash_token(token);
    store.with_conn(|c| {
        let found: Option<TokenUse> = c
            .query_row("SELECT channel_id, vouches FROM ask_channel_tokens WHERE token_hash = ?1", [&hash], |r| Ok(TokenUse { channel: r.get(0)?, vouches: r.get(1)? }))
            .optional()
            .ok()
            .flatten();
        if found.is_some() {
            let _ = c.execute("UPDATE ask_channel_tokens SET last_used_at = ?1 WHERE token_hash = ?2", params![crate::store::now(), hash]);
        }
        found
    })
}

pub fn router(state: CompatState) -> Router {
    Router::new()
        .route("/api/asks/mine", get(mine))
        .route("/api/asks/channels/{id}/token", post(mint_token))
        .route("/api/asks/channels/{id}/tokens", post(mint_token).get(list_tokens))
        .route("/api/asks/channels/{id}/tokens/{token_id}", axum::routing::delete(revoke_token))
        .route("/api/asks/{token}", post(intake))
        .route("/api/asks/{token}/files", post(upload))
        .route("/api/asks/{token}/requests", get(requests))
        .with_state(state)
}

async fn intake(State(st): State<CompatState>, Path(token): Path<String>, body: Bytes) -> Response {
    let store = st.store.clone();
    let public_url = st.config.public_url.clone();
    let run = move || {
        let Some(tok) = channel_by_token(&store, &token) else { return error(StatusCode::NOT_FOUND, "unknown intake token") };
        let mut input = match parse_input(&body) {
            Ok(i) => i,
            Err(msg) => return error(StatusCode::BAD_REQUEST, msg),
        };
        // Who the requester is counts only when the token vouches for it, never the body.
        input.requester.verified = tok.vouches;
        match file_ask(&store, &public_url, &tok.channel, &input) {
            Ok(Outcome::Filed(b)) => (StatusCode::CREATED, axum::Json(b)).into_response(),
            Ok(Outcome::Duplicate(b)) | Ok(Outcome::Skipped(b)) => (StatusCode::OK, axum::Json(b)).into_response(),
            Err(r) => (r.status, axum::Json(json!({ "error": { "message": r.message, "missing": r.missing } }))).into_response(),
        }
    };
    tokio::task::spawn_blocking(run).await.unwrap_or_else(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// `POST /api/asks/<token>/files`: a file for an upload input, sent as the body (its type in
/// `Content-Type`, its name in `X-Filename`). Answers 201 `{id, filename, size, content_type}`;
/// the id is then accepted as an upload answer of an Ask filed through this channel only.
async fn upload(State(st): State<CompatState>, Path(token): Path<String>, headers: HeaderMap, body: Bytes) -> Response {
    let store = st.store.clone();
    let run = move || {
        let Some(tok) = channel_by_token(&store, &token) else { return error(StatusCode::NOT_FOUND, "unknown intake token") };
        match store.with_conn(settings) {
            Ok(s) if s.enabled => {}
            Ok(_) => return error(StatusCode::FORBIDDEN, "Asks are turned off in this workspace; an admin can turn them on in settings"),
            Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
        let content_type = headers.get(axum::http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(|s| s.split(';').next().unwrap_or(s).trim().to_string()).unwrap_or_default();
        let filename = headers.get("x-filename").and_then(|v| v.to_str().ok()).unwrap_or("file").to_string();
        if let Err(e) = store.ensure_system_user(INBOUND_USER_ID, "Inbound", "#8A8F98") {
            return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
        let saved = match crate::files::save(&store, &body, &content_type, &filename, Some(INBOUND_USER_ID)) {
            Ok(v) => v,
            Err((status, message)) => return error(status, message),
        };
        let id = saved["id"].as_str().unwrap_or_default().to_string();
        let done = store.with_conn(|c| c.execute("INSERT INTO ask_channel_files (file_id, channel_id, created_at) VALUES (?1, ?2, ?3)", params![id, tok.channel, crate::store::now()]));
        match done {
            Ok(_) => (
                StatusCode::CREATED,
                axum::Json(json!({ "id": id, "filename": saved["filename"], "size": saved["size"], "content_type": saved["content_type"] })),
            )
                .into_response(),
            Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
    };
    tokio::task::spawn_blocking(run).await.unwrap_or_else(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// `GET /api/asks/<token>/requests?email=…|external_id=…`: one requester's Asks filed through this
/// channel, private ones included. Only a token that vouches for its requesters may ask (the
/// channel has authenticated who is asking, as Slack does for its users); any other token gets
/// 403, so holding a token is not enough to read someone's Asks by guessing their email.
async fn requests(State(st): State<CompatState>, Path(token): Path<String>, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(tok) = channel_by_token(&st.store, &token) else { return error(StatusCode::NOT_FOUND, "unknown intake token") };
    if !tok.vouches {
        return error(StatusCode::FORBIDDEN, "this token does not vouch for its requesters, so it cannot list their Asks; mint one with vouches_for_requesters");
    }
    let channel = tok.channel;
    let email = q.get("email").map(|e| e.trim().to_lowercase()).filter(|e| !e.is_empty());
    let ext = q.get("external_id").map(|e| e.trim().to_string()).filter(|e| !e.is_empty());
    if email.is_none() && ext.is_none() {
        return error(StatusCode::BAD_REQUEST, "name the requester with ?email= or ?external_id=");
    }
    let public_url = st.config.public_url.clone();
    let rows = st.store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
        let ids: Vec<String> = c
            .prepare("SELECT id FROM asks WHERE channel_id = ?1 AND ((?2 IS NOT NULL AND requester_email = ?2) OR (?3 IS NOT NULL AND requester_external_id = ?3)) ORDER BY created_at DESC")?
            .query_map(params![channel, email, ext], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut out = vec![];
        for id in ids {
            if let Some(a) = read_row(c, &ASKS, &id)? {
                out.push(requester_view(c, &public_url, &a));
            }
        }
        Ok(out)
    });
    match rows {
        Ok(r) => (StatusCode::OK, axum::Json(json!({ "asks": r }))).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `GET /api/asks/mine`: the signed-in person's own Asks, wherever they filed them.
async fn mine(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let public_url = st.config.public_url.clone();
    let rows = st.store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
        let ids: Vec<String> = c.prepare("SELECT id FROM asks WHERE requester_user_id = ?1 ORDER BY created_at DESC")?.query_map([&user], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let mut out = vec![];
        for id in ids {
            if let Some(a) = read_row(c, &ASKS, &id)? {
                out.push(requester_view(c, &public_url, &a));
            }
        }
        Ok(out)
    });
    match rows {
        Ok(r) => (StatusCode::OK, axum::Json(json!({ "asks": r }))).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// The signed-in person who manages this channel's tokens: they hold `manage_asks` (else 403)
/// and see every team the channel files into (else 404, as for a channel that doesn't exist,
/// ASK-08: a private team's Asks stay with people who see it).
fn token_manager(st: &CompatState, headers: &HeaderMap, id: &str) -> Result<String, Response> {
    let user = crate::auth::signed_in(&st.store, headers)?;
    let internal = |e: rusqlite::Error| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    if !st.store.with_conn(|c| may_manage(c, &user)).map_err(internal)? {
        return Err(error(StatusCode::FORBIDDEN, "only admins can manage Asks channels in this workspace"));
    }
    let sees_all = st
        .store
        .with_conn(|c| -> rusqlite::Result<Option<bool>> {
            let Some(ch) = channel(c, id)? else { return Ok(None) };
            let access = crate::access::Access::for_user(c, &user)?;
            Ok(Some(ch.teams.iter().all(|t| access.sees_team(&t.team_id))))
        })
        .map_err(internal)?;
    match sees_all {
        Some(true) => Ok(user),
        _ => Err(error(StatusCode::NOT_FOUND, "unknown intake channel")),
    }
}

fn token_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Json> {
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "name": r.get::<_, String>(1)?,
        "vouches_for_requesters": r.get::<_, bool>(2)?,
        "created_by": r.get::<_, Option<String>>(3)?,
        "created_at": r.get::<_, String>(4)?,
        "last_used_at": r.get::<_, Option<String>>(5)?,
    }))
}

/// `POST /api/asks/channels/<id>/tokens` (and `/token`): a new named intake token for the
/// channel, shown once. Body (optional): `{name, vouches_for_requesters}`. Other tokens of the
/// channel keep working. Audited as `asks.token_created`.
async fn mint_token(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let user = match token_manager(&st, &headers, &id) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let opts: Json = if body.is_empty() { json!({}) } else { serde_json::from_slice(&body).unwrap_or(Json::Null) };
    if !opts.is_object() {
        return error(StatusCode::BAD_REQUEST, "send {name, vouches_for_requesters} or nothing");
    }
    let name = match opts.get("name") {
        None | Some(Json::Null) => "Intake token".to_string(),
        Some(Json::String(n)) if !n.trim().is_empty() && n.trim().chars().count() <= 80 => n.trim().to_string(),
        Some(_) => return error(StatusCode::BAD_REQUEST, "a token's name is text of at most 80 characters"),
    };
    let vouches = match opts.get("vouches_for_requesters") {
        None | Some(Json::Null) => false,
        Some(Json::Bool(b)) => *b,
        Some(_) => return error(StatusCode::BAD_REQUEST, "vouches_for_requesters must be true or false"),
    };
    let token = format!("tangent_ask_{}", uuid::Uuid::new_v4().simple());
    let token_id = uuid::Uuid::new_v4().to_string();
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let done = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        c.execute(
            "INSERT INTO ask_channel_tokens (id, channel_id, token_hash, name, vouches, created_by, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![token_id, id, hash_token(&token), name, vouches, user, crate::store::now()],
        )?;
        crate::audit::log(c, &origin, now, "asks.token_created", Some(&user), Some(("ask_channel_token", &token_id)), json!({ "channel_id": id, "name": name, "vouches_for_requesters": vouches }))?;
        c.query_row("SELECT id, name, vouches, created_by, created_at, last_used_at FROM ask_channel_tokens WHERE id = ?1", [&token_id], token_json)
    });
    match done {
        Ok(mut row) => {
            row["token"] = json!(token);
            row["url"] = json!(format!("{}/api/asks/{token}", st.config.public_url));
            row["channel_id"] = json!(id);
            (StatusCode::CREATED, axum::Json(row)).into_response()
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `GET /api/asks/channels/<id>/tokens`: the channel's tokens, newest first, without secrets.
async fn list_tokens(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if let Err(r) = token_manager(&st, &headers, &id) {
        return r;
    }
    let rows = st.store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
        c.prepare("SELECT id, name, vouches, created_by, created_at, last_used_at FROM ask_channel_tokens WHERE channel_id = ?1 ORDER BY created_at DESC, rowid DESC")?
            .query_map([&id], token_json)?
            .collect()
    });
    match rows {
        Ok(r) => (StatusCode::OK, axum::Json(json!({ "tokens": r }))).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `DELETE /api/asks/channels/<id>/tokens/<token id>`: the token stops working at once (204).
/// Audited as `asks.token_revoked`.
async fn revoke_token(State(st): State<CompatState>, headers: HeaderMap, Path((id, token_id)): Path<(String, String)>) -> Response {
    let user = match token_manager(&st, &headers, &id) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let done = st.store.with_conn(|c| -> rusqlite::Result<usize> {
        let name: Option<String> = c.query_row("SELECT name FROM ask_channel_tokens WHERE id = ?1 AND channel_id = ?2", params![token_id, id], |r| r.get(0)).optional()?;
        let Some(name) = name else { return Ok(0) };
        let n = c.execute("DELETE FROM ask_channel_tokens WHERE id = ?1", [&token_id])?;
        crate::audit::log(c, &origin, now, "asks.token_revoked", Some(&user), Some(("ask_channel_token", &token_id)), json!({ "channel_id": id, "name": name }))?;
        Ok(n)
    });
    match done {
        Ok(0) => error(StatusCode::NOT_FOUND, "unknown token"),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
