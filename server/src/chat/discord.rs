//! The Discord connector (INT-73 … INT-76).
//!
//! - **Enabling** it: an admin adds the bot to a Discord server (OAuth2 `bot` +
//!   `applications.commands`, with View Channels, Send Messages and Read Message History), and
//!   the server registers the `/tangent` command in that Discord server.
//! - **Account linking**: everyone links their own Discord account (`identify`); commands run as
//!   that person, with their access. Unlinked people are told how to link.
//! - **Interactions** (`POST /api/discord/interactions`): every request is checked against the
//!   application's Ed25519 public key (`X-Signature-Ed25519` over `X-Signature-Timestamp` +
//!   body). `/tangent issue` files an issue (title and team required; description, status,
//!   assignee and project optional, with autocomplete); `/tangent search` searches issues as you
//!   type and posts the chosen one to the channel; `/tangent wrap` posts the issues you started
//!   or completed in the last day.
//! - **Message links** (`POST /api/discord/link-message`): a Discord message URL attached to an
//!   issue as a link, named after its author and channel when the bot can read the message.
//!
//! Configuration (`DiscordConfig`): `TANGENT_DISCORD_APPLICATION_ID`,
//! `TANGENT_DISCORD_PUBLIC_KEY` (hex), `TANGENT_DISCORD_BOT_TOKEN`,
//! `TANGENT_DISCORD_CLIENT_SECRET`, and `TANGENT_DISCORD_API_URL` for tests and evidence.

use crate::Store;
use crate::compat::CompatState;
use crate::store::Mutation;
use crate::store::external_links::{ExternalLink, upsert};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::time::Duration;

pub const PROVIDER: &str = "discord";
/// `client_id` of every write that came from Discord (ops, `issues.source`).
pub const CLIENT_ID: &str = "discord";
/// Discord user ids are global: linked accounts live under this one workspace key.
pub const ACCOUNTS: &str = "discord";
/// View Channels (1 << 10), Send Messages (1 << 11), Read Message History (1 << 16).
pub const BOT_PERMISSIONS: u64 = (1 << 10) | (1 << 11) | (1 << 16);
const STATE_TTL_MS: i64 = 10 * 60 * 1000;
/// Replay window for signed interactions, in seconds.
const WINDOW_SECS: i64 = 300;
/// Discord's flag for a message only the person who asked sees.
const EPHEMERAL: u64 = 1 << 6;

#[derive(Clone, Debug)]
pub struct DiscordConfig {
    pub application_id: Option<String>,
    /// The application's Ed25519 public key, hex.
    pub public_key: Option<String>,
    pub bot_token: Option<String>,
    pub client_secret: Option<String>,
    /// The REST API, without a trailing slash.
    pub api_url: String,
    pub authorize_url: String,
}

impl Default for DiscordConfig {
    fn default() -> Self {
        DiscordConfig {
            application_id: None,
            public_key: None,
            bot_token: None,
            client_secret: None,
            api_url: "https://discord.com/api/v10".into(),
            authorize_url: "https://discord.com/oauth2/authorize".into(),
        }
    }
}

impl DiscordConfig {
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let mut c = DiscordConfig::default();
        c.application_id = var("TANGENT_DISCORD_APPLICATION_ID");
        c.public_key = var("TANGENT_DISCORD_PUBLIC_KEY");
        c.bot_token = var("TANGENT_DISCORD_BOT_TOKEN");
        c.client_secret = var("TANGENT_DISCORD_CLIENT_SECRET");
        if let Some(u) = var("TANGENT_DISCORD_API_URL") {
            c.api_url = u.trim_end_matches('/').to_string();
        }
        c
    }

    pub fn configured(&self) -> bool {
        self.application_id.is_some() && self.public_key.is_some() && self.bot_token.is_some() && self.client_secret.is_some()
    }
}

pub fn router(state: CompatState) -> Router {
    Router::new()
        .route("/api/discord/interactions", post(interactions))
        .route("/api/discord/oauth/callback", get(oauth_callback))
        .route("/api/discord", get(status))
        .route("/api/discord/install", post(start_install).delete(disable_guild))
        .route("/api/discord/connect", post(start_personal))
        .route("/api/discord/me", delete(unlink_me))
        .route("/api/discord/link-message", post(link_message))
        .with_state(state)
}

fn reply(status: StatusCode, body: Json) -> Response {
    (status, axum::Json(body)).into_response()
}

fn err(status: StatusCode, message: impl Into<String>) -> Response {
    reply(status, json!({ "error": { "message": message.into() } }))
}

async fn read_json(res: reqwest::Response) -> Json {
    res.bytes().await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Json::Null)
}

fn http() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(10)).build().unwrap_or_default()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

// ---- signatures -------------------------------------------------------------------------------------

/// Why an interaction was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum SignatureError {
    Missing,
    Stale,
    Mismatch,
}

/// Check Discord's Ed25519 signature (hex) over `timestamp` + body with the application's public
/// key (hex), and that the timestamp is within five minutes of `now_secs`.
pub fn verify(public_key_hex: &str, timestamp: Option<&str>, body: &[u8], signature_hex: Option<&str>, now_secs: i64) -> Result<(), SignatureError> {
    let (Some(ts), Some(sig)) = (timestamp, signature_hex) else { return Err(SignatureError::Missing) };
    let Ok(when) = ts.trim().parse::<i64>() else { return Err(SignatureError::Missing) };
    if (now_secs - when).abs() > WINDOW_SECS {
        return Err(SignatureError::Stale);
    }
    let (Some(key), Some(sig)) = (unhex(public_key_hex), unhex(sig)) else { return Err(SignatureError::Mismatch) };
    let mut msg = ts.trim().as_bytes().to_vec();
    msg.extend_from_slice(body);
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key).verify(&msg, &sig).map_err(|_| SignatureError::Mismatch)
}

// ---- people and places ------------------------------------------------------------------------------

fn installed(c: &Connection, guild: &str) -> bool {
    c.query_row("SELECT 1 FROM chat_installs WHERE provider = 'discord' AND workspace_id = ?1", [guild], |_| Ok(())).optional().ok().flatten().is_some()
}

/// The Tangent person a Discord account is linked to (by the person themselves).
fn linked(c: &Connection, discord_user: &str) -> Option<String> {
    c.query_row(
        "SELECT cu.user_id FROM chat_users cu JOIN users u ON u.id = cu.user_id WHERE cu.provider = 'discord' AND cu.workspace_id = ?1 AND cu.external_user_id = ?2 AND cu.confirmed = 1 AND u.active = 1 AND u.kind = 'person'",
        params![ACCOUNTS, discord_user],
        |r| r.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

fn access(c: &Connection, user: &str) -> Option<crate::access::Access> {
    crate::access::Access::for_user(c, user).ok()
}

fn visible_teams(c: &Connection, user: &str) -> Vec<(String, String, String)> {
    let Some(a) = access(c, user) else { return vec![] };
    c.prepare("SELECT id, key, name FROM teams WHERE archived_at IS NULL ORDER BY name")
        .or_else(|_| c.prepare("SELECT id, key, name FROM teams ORDER BY name"))
        .and_then(|mut s| s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).map(|it| it.filter_map(Result::ok).filter(|(id, _, _)| a.sees_team(id)).collect()))
        .unwrap_or_default()
}

fn team_by(c: &Connection, user: &str, value: &str) -> Option<(String, String, String)> {
    visible_teams(c, user).into_iter().find(|(id, key, name)| id == value || key.eq_ignore_ascii_case(value) || name.eq_ignore_ascii_case(value))
}

fn states(c: &Connection, team: &str) -> Vec<(String, String)> {
    c.prepare("SELECT id, name FROM workflow_states WHERE team_id = ?1 AND COALESCE(locked, 0) = 0 ORDER BY position")
        .and_then(|mut s| s.query_map([team], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default()
}

fn members(c: &Connection, team: &str) -> Vec<(String, String)> {
    c.prepare("SELECT u.id, u.name FROM users u JOIN team_members m ON m.user_id = u.id WHERE m.team_id = ?1 AND u.kind = 'person' AND u.active = 1 ORDER BY u.name")
        .and_then(|mut s| s.query_map([team], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default()
}

fn projects(c: &Connection, user: &str) -> Vec<(String, String)> {
    let Some(a) = access(c, user) else { return vec![] };
    let rows: Vec<(String, String)> = c
        .prepare("SELECT id, name FROM projects WHERE deleted_at IS NULL AND archived_at IS NULL ORDER BY name")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default();
    rows.into_iter().filter(|(id, _)| crate::targets::target_scope(c, &crate::targets::Target::Project(id.clone())).map(|s| a.sees(&s)).unwrap_or(false)).collect()
}

/// Whether anyone may hear about `issue` in a Discord channel: a channel carries only public
/// teams' issues (as `notify.rs` routes do). Anything else is shown to the asker alone.
fn public_issue(c: &Connection, issue: &Json) -> bool {
    let Some(id) = issue["id"].as_str() else { return false };
    let Ok(outsider) = crate::access::Access::outsider(c) else { return false };
    crate::targets::target_scope(c, &crate::targets::Target::Issue(id.into())).map(|s| outsider.sees(&s)).unwrap_or(false)
}

fn issue_url(base: &str, ident: &str) -> String {
    format!("{}/issue/{ident}", base.trim_end_matches('/'))
}

/// A choice list for autocomplete: at most 25, names up to 100 characters.
fn choices(items: impl IntoIterator<Item = (String, String)>, query: &str) -> Json {
    let q = query.trim().to_lowercase();
    let list: Vec<Json> = items
        .into_iter()
        .filter(|(_, name)| q.is_empty() || name.to_lowercase().contains(&q))
        .take(25)
        .map(|(value, name)| json!({ "name": name.chars().take(100).collect::<String>(), "value": value.chars().take(100).collect::<String>() }))
        .collect();
    json!({ "type": 8, "data": { "choices": list } })
}

fn message(content: &str, ephemeral: bool) -> Json {
    let mut data = json!({ "content": content, "allowed_mentions": { "parse": [] } });
    if ephemeral {
        data["flags"] = json!(EPHEMERAL);
    }
    json!({ "type": 4, "data": data })
}

/// A command's options by name (inside the subcommand), and the subcommand's name.
fn options(data: &Json) -> (String, Map<String, Json>, Option<String>) {
    let sub = &data["options"][0];
    let name = sub["name"].as_str().unwrap_or_default().to_string();
    let mut out = Map::new();
    let mut focused = None;
    for o in sub["options"].as_array().into_iter().flatten() {
        if let Some(n) = o["name"].as_str() {
            out.insert(n.to_string(), o["value"].clone());
            if o["focused"] == true {
                focused = Some(n.to_string());
            }
        }
    }
    (name, out, focused)
}

fn opt<'a>(o: &'a Map<String, Json>, k: &str) -> &'a str {
    o.get(k).and_then(Json::as_str).unwrap_or_default().trim()
}

/// What the bot tells someone whose Discord account isn't linked.
pub const LINK_FIRST: &str = "Link your Discord account to Tangent first: in Tangent, open Settings › Integrations › Discord and choose Connect account. Commands then run as you, with what you can see.";
pub const NOT_ENABLED: &str = "Tangent isn't enabled in this Discord server. A Tangent admin can enable it in Settings › Integrations › Discord.";

// ---- interactions -----------------------------------------------------------------------------------

/// `POST /api/discord/interactions`: pings, `/tangent` commands and their autocomplete.
pub async fn interactions(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(key) = st.config.discord.public_key.clone() else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "Discord is not configured: set TANGENT_DISCORD_PUBLIC_KEY");
    };
    let h = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    if verify(&key, h("x-signature-timestamp"), &body, h("x-signature-ed25519"), st.store.now_ms() / 1000).is_err() {
        return err(StatusCode::UNAUTHORIZED, "invalid request signature");
    }
    let Ok(i) = serde_json::from_slice::<Json>(&body) else { return err(StatusCode::BAD_REQUEST, "body is not JSON") };
    let kind = i["type"].as_u64().unwrap_or(0);
    if kind == 1 {
        return reply(StatusCode::OK, json!({ "type": 1 }));
    }
    let guild = i["guild_id"].as_str().unwrap_or_default().to_string();
    let discord_user = i["member"]["user"]["id"].as_str().or(i["user"]["id"].as_str()).unwrap_or_default().to_string();
    let (enabled, user) = st.store.with_conn(|c| (installed(c, &guild), linked(c, &discord_user)));
    let (sub, opts, focused) = options(&i["data"]);
    if kind == 4 {
        // Autocomplete: nothing for people Tangent doesn't know.
        let Some(user) = user.filter(|_| enabled) else { return reply(StatusCode::OK, json!({ "type": 8, "data": { "choices": [] } })) };
        let field = focused.unwrap_or_default();
        let typed = opt(&opts, &field).to_string();
        let out = st.store.with_conn(|c| autocomplete(c, &user, &sub, &field, &typed, &opts));
        return reply(StatusCode::OK, out);
    }
    if kind != 2 {
        return reply(StatusCode::OK, message("Tangent doesn't handle that yet.", true));
    }
    if !enabled {
        return reply(StatusCode::OK, message(NOT_ENABLED, true));
    }
    let Some(user) = user else { return reply(StatusCode::OK, message(LINK_FIRST, true)) };
    let base = st.config.public_url.clone();
    let out = match sub.as_str() {
        "issue" => create(&st.store, &base, &user, &opts),
        "search" => search(&st.store, &base, &user, opt(&opts, "query")),
        "wrap" => wrap(&st.store, &base, &user),
        _ => message("Try `/tangent issue`, `/tangent search` or `/tangent wrap`.", true),
    };
    reply(StatusCode::OK, out)
}

fn autocomplete(c: &Connection, user: &str, sub: &str, field: &str, typed: &str, opts: &Map<String, Json>) -> Json {
    let team = team_by(c, user, opt(opts, "team")).map(|t| t.0);
    match (sub, field) {
        ("issue", "team") => choices(visible_teams(c, user).into_iter().map(|(id, key, name)| (id, format!("{name} ({key})"))), typed),
        ("issue", "status") => choices(team.map(|t| states(c, &t)).unwrap_or_default(), typed),
        ("issue", "assignee") => choices(team.map(|t| members(c, &t)).unwrap_or_default(), typed),
        ("issue", "project") => choices(projects(c, user), typed),
        ("search", "query") => {
            let Some(a) = access(c, user) else { return choices(vec![], "") };
            let found = crate::search::find(c, &a, typed, "trashed_at IS NULL", &[], crate::search::Options { comments: true }).unwrap_or_default();
            choices(found.into_iter().map(|(row, _)| (row["id"].as_str().unwrap_or_default().to_string(), format!("{} {}", crate::lookup::identifier(c, &row), row["title"].as_str().unwrap_or_default()))), "")
        }
        _ => choices(vec![], ""),
    }
}

/// `/tangent issue`: file an issue as the linked person.
fn create(store: &Store, base: &str, user: &str, opts: &Map<String, Json>) -> Json {
    let title = opt(opts, "title").to_string();
    if title.is_empty() {
        return message("Give the issue a title.", true);
    }
    let Some((team, _, team_name)) = store.with_conn(|c| team_by(c, user, opt(opts, "team"))) else {
        return message("Pick a team you can file into.", true);
    };
    let mut data = Map::new();
    data.insert("team_id".into(), json!(team));
    data.insert("title".into(), json!(title));
    let description = opt(opts, "description");
    if !description.is_empty() {
        data.insert("description".into(), json!(description));
    }
    let status = opt(opts, "status");
    if !status.is_empty() {
        let Some((id, _)) = store.with_conn(|c| states(c, &team)).into_iter().find(|(id, name)| id == status || name.eq_ignore_ascii_case(status)) else {
            return message(&format!("{team_name} has no status called \"{status}\"."), true);
        };
        data.insert("state_id".into(), json!(id));
    }
    let assignee = opt(opts, "assignee");
    if !assignee.is_empty() {
        let Some((id, _)) = store.with_conn(|c| members(c, &team)).into_iter().find(|(id, name)| id == assignee || name.eq_ignore_ascii_case(assignee)) else {
            return message(&format!("Pick someone in {team_name}, or leave the assignee empty."), true);
        };
        data.insert("assignee_id".into(), json!(id));
    }
    let project = opt(opts, "project");
    if !project.is_empty() {
        let Some((id, _)) = store.with_conn(|c| projects(c, user)).into_iter().find(|(id, name)| id == project || name.eq_ignore_ascii_case(project)) else {
            return message("Pick a project you can see, or leave it empty.", true);
        };
        data.insert("project_id".into(), json!(id));
    }
    let id = uuid::Uuid::new_v4().to_string();
    if let Err(e) = store.mutate_connector(user, CLIENT_ID, &[Mutation { mutation_id: None, entity: "issues".into(), id: id.clone(), kind: "create".into(), data }]) {
        return message(&format!("Tangent couldn't create the issue: {}", e.message), true);
    }
    let row = store.with_conn(|c| crate::store::read_row(c, &crate::schema::ISSUES, &id).ok().flatten()).unwrap_or(Json::Null);
    let ident = store.with_conn(|c| crate::lookup::identifier(c, &row));
    let name: String = store.with_conn(|c| c.query_row("SELECT name FROM users WHERE id = ?1", [user], |r| r.get(0)).unwrap_or_default());
    let url = issue_url(base, &ident);
    // A private team's new issue is confirmed to its filer alone.
    let public = store.with_conn(|c| public_issue(c, &row));
    let mut out = message(&format!("{name} created [{ident} {}](<{url}>) in {team_name}.", title.replace(['[', ']'], "")), !public);
    if let Some(e) = issue_embed(store, base, user, &url) {
        out["data"]["embeds"] = json!([e]);
    }
    out
}

/// An issue as a Discord embed: title, first line, status, priority and assignee.
fn issue_embed(store: &Store, base: &str, user: &str, url: &str) -> Option<Json> {
    let p = store.with_conn(|c| crate::link_preview::preview(c, base, &crate::link_preview::Reader::User(user), url))?;
    let mut e = json!({ "title": p.title.chars().take(256).collect::<String>(), "url": p.url });
    if let Some(s) = &p.summary {
        e["description"] = json!(s.chars().take(300).collect::<String>());
    }
    let fields: Vec<Json> = p.fields.iter().map(|(k, v)| json!({ "name": k, "value": v, "inline": true })).collect();
    if !fields.is_empty() {
        e["fields"] = json!(fields);
    }
    if let Some(col) = p.color.as_deref().and_then(|c| u32::from_str_radix(c.trim_start_matches('#'), 16).ok()) {
        e["color"] = json!(col);
    }
    Some(e)
}

/// `/tangent search`: the chosen issue (or the best match for what was typed), posted for
/// everyone in the channel when it is a public team's, else shown to the asker alone.
fn search(store: &Store, base: &str, user: &str, query: &str) -> Json {
    if query.is_empty() {
        return message("Type a few words or an issue identifier to search.", true);
    }
    let found = store.with_conn(|c| -> Option<Json> {
        let a = access(c, user)?;
        // A picked suggestion is the issue's id; otherwise search for what was typed.
        if let Ok(row) = crate::lookup::issue(c, query)
            && let Some(id) = row["id"].as_str()
            && crate::access::user_sees_issue(c, user, id).unwrap_or(false)
            && row["trashed_at"].is_null()
        {
            return Some(row);
        }
        crate::search::find(c, &a, query, "trashed_at IS NULL", &[], crate::search::Options { comments: true }).ok()?.into_iter().next().map(|(row, _)| row)
    });
    let Some(issue) = found else { return message(&format!("No issues you can see match \"{query}\"."), true) };
    let ident = store.with_conn(|c| crate::lookup::identifier(c, &issue));
    let url = issue_url(base, &ident);
    // Posted for the channel only when it is a public team's; otherwise for the asker alone.
    let public = store.with_conn(|c| public_issue(c, &issue));
    let mut out = message("", !public);
    out["data"]["content"] = json!(format!("[{ident} {}](<{url}>)", issue["title"].as_str().unwrap_or_default().replace(['[', ']'], "")));
    if let Some(e) = issue_embed(store, base, user, &url) {
        out["data"]["embeds"] = json!([e]);
    }
    out
}

/// Issues `user` started (moved into a started status) or completed in the 24 hours before `now_ms`.
pub fn wrap_lists(c: &Connection, user: &str, now_ms: i64) -> (Vec<Json>, Vec<Json>) {
    let since = crate::time::format_ts(now_ms - 24 * 60 * 60 * 1000);
    let pick = |sql: &str| -> Vec<Json> {
        let ids: Vec<String> = c
            .prepare(sql)
            .and_then(|mut s| s.query_map(params![user, since], |r| r.get(0)).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        ids.into_iter().filter_map(|id| crate::store::read_row(c, &crate::schema::ISSUES, &id).ok().flatten()).collect()
    };
    let completed = pick(
        "SELECT i.id FROM issues i JOIN workflow_states s ON s.id = i.state_id
         WHERE i.assignee_id = ?1 AND s.type = 'completed' AND i.completed_at >= ?2 AND i.trashed_at IS NULL ORDER BY i.completed_at DESC",
    );
    let started = pick(
        "SELECT i.id FROM issues i JOIN workflow_states s ON s.id = i.state_id
         WHERE i.assignee_id = ?1 AND s.type = 'started' AND i.started_at >= ?2 AND i.trashed_at IS NULL ORDER BY i.started_at DESC",
    );
    (started, completed)
}

/// `/tangent wrap`: the daily wrap, posted for the channel (for the asker alone when it names a
/// private team's issue).
fn wrap(store: &Store, base: &str, user: &str) -> Json {
    // A wrap naming a private team's issue is shown to its owner alone.
    let (name, started, completed, lines, private) = store.with_conn(|c| {
        let name: String = c.query_row("SELECT name FROM users WHERE id = ?1", [user], |r| r.get(0)).unwrap_or_default();
        let (started, completed) = wrap_lists(c, user, store.now_ms());
        let line = |i: &Json| {
            let ident = crate::lookup::identifier(c, i);
            format!("• [{ident} {}](<{}>)", i["title"].as_str().unwrap_or_default().replace(['[', ']'], ""), issue_url(base, &ident))
        };
        let lines = (completed.iter().map(line).collect::<Vec<_>>(), started.iter().map(line).collect::<Vec<_>>());
        let private = completed.iter().chain(started.iter()).any(|i| !public_issue(c, i));
        (name, started.len(), completed.len(), lines, private)
    });
    if started + completed == 0 {
        return message(&format!("**{name}'s daily wrap**\nNo issues started or completed in the last day."), false);
    }
    let mut text = format!("**{name}'s daily wrap**");
    if !lines.0.is_empty() {
        text.push_str(&format!("\n**Completed ({})**\n{}", completed, lines.0.join("\n")));
    }
    if !lines.1.is_empty() {
        text.push_str(&format!("\n**Started ({})**\n{}", started, lines.1.join("\n")));
    }
    message(&text, private)
}

/// The `/tangent` command this server registers in each Discord server.
pub fn command_definition() -> Json {
    let s = |name: &str, description: &str, required: bool, autocomplete: bool| json!({ "type": 3, "name": name, "description": description, "required": required, "autocomplete": autocomplete });
    json!([{
        "name": "tangent",
        "description": "Work with Tangent issues",
        "type": 1,
        "options": [
            {
                "type": 1, "name": "issue", "description": "Create an issue",
                "options": [
                    s("title", "The issue's title", true, false),
                    s("team", "The team to file it in", true, true),
                    s("description", "More detail (Markdown)", false, false),
                    s("status", "Its status", false, true),
                    s("assignee", "Who works on it", false, true),
                    s("project", "The project it belongs to", false, true),
                ],
            },
            { "type": 1, "name": "search", "description": "Find an issue and post it here", "options": [s("query", "An identifier or words from the issue", true, true)] },
            { "type": 1, "name": "wrap", "description": "Post the issues you started or completed in the last day" },
        ],
    }])
}

// ---- enabling and linking ----------------------------------------------------------------------------

fn signed_in(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| err(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &user)).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match role.as_deref() {
        Some(r) if r != "guest" => Ok(user),
        _ => Err(err(StatusCode::FORBIDDEN, "guests cannot use the Discord integration")),
    }
}

fn manages(st: &CompatState, user: &str) -> bool {
    st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", user)).unwrap_or(false)
}

fn configured(st: &CompatState) -> Result<(), Response> {
    if st.config.discord.configured() {
        Ok(())
    } else {
        Err(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord is not configured on this server: set TANGENT_DISCORD_APPLICATION_ID, TANGENT_DISCORD_PUBLIC_KEY, TANGENT_DISCORD_BOT_TOKEN and TANGENT_DISCORD_CLIENT_SECRET",
        ))
    }
}

fn redirect_uri(config: &crate::compat::Config) -> String {
    format!("{}/api/discord/oauth/callback", config.public_url)
}

fn new_state(store: &Store, user: &str, personal: bool) -> rusqlite::Result<String> {
    let state = uuid::Uuid::new_v4().simple().to_string();
    let now = store.now_ms();
    store.with_conn(|c| {
        c.execute("DELETE FROM chat_oauth_states WHERE created_at_ms < ?1", [now - STATE_TTL_MS])?;
        c.execute("INSERT INTO chat_oauth_states (state, provider, user_id, personal, created_at_ms) VALUES (?1, 'discord', ?2, ?3, ?4)", params![state, user, personal, now])
    })?;
    Ok(state)
}

pub fn authorize_url(config: &crate::compat::Config, state: &str, personal: bool) -> String {
    let d = &config.discord;
    let mut q: Vec<(&str, String)> = vec![("client_id", d.application_id.clone().unwrap_or_default()), ("response_type", "code".into())];
    if personal {
        q.push(("scope", "identify".into()));
    } else {
        q.push(("scope", "identify bot applications.commands".into()));
        q.push(("permissions", BOT_PERMISSIONS.to_string()));
    }
    q.push(("redirect_uri", redirect_uri(config)));
    q.push(("state", state.to_string()));
    format!("{}?{}", d.authorize_url, serde_urlencoded::to_string(&q).unwrap_or_default())
}

/// `POST /api/discord/install`: the Discord page that adds the bot to a server.
pub async fn start_install(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !manages(&st, &user) {
        return err(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace");
    }
    if let Err(r) = configured(&st) {
        return r;
    }
    match new_state(&st.store, &user, false) {
        Ok(state) => reply(StatusCode::OK, json!({ "url": authorize_url(&st.config, &state, false) })),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /api/discord/connect`: the Discord page that links my account.
pub async fn start_personal(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = configured(&st) {
        return r;
    }
    match new_state(&st.store, &user, true) {
        Ok(state) => reply(StatusCode::OK, json!({ "url": authorize_url(&st.config, &state, true) })),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn page(title: &str, text: &str) -> Response {
    let e = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    Html(format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'><title>{t}</title>\
         <body style='font:15px -apple-system,system-ui,sans-serif;max-width:32rem;margin:15vh auto;padding:0 1rem;color:#222'>\
         <h1 style='font-size:20px'>{t}</h1><p>{x}</p><p style='color:#888'>You can close this window and go back to Tangent.</p></body>",
        t = e(title),
        x = e(text)
    ))
    .into_response()
}

#[derive(serde::Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    guild_id: Option<String>,
}

async fn api_get(store: &Store, url: &str, auth: &str) -> anyhow::Result<Json> {
    let res = crate::outbound::send(store, None, &[], || http().get(url).header("authorization", auth)).await.map_err(|e| anyhow::anyhow!("Discord: {e}"))?;
    Ok(read_json(res).await)
}

/// `GET /api/discord/oauth/callback`: back from adding the bot, or from linking a person.
pub async fn oauth_callback(State(st): State<CompatState>, Query(q): Query<Callback>) -> Response {
    const FAIL: &str = "Discord was not connected";
    let now = st.store.now_ms();
    let Some(state) = q.state.as_deref() else { return page(FAIL, "The link is missing its state. Start again from Tangent's settings.") };
    let row: Option<(String, bool, i64)> = st
        .store
        .with_conn(|c| c.query_row("SELECT user_id, personal, created_at_ms FROM chat_oauth_states WHERE state = ?1 AND provider = 'discord'", [state], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional())
        .ok()
        .flatten();
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM chat_oauth_states WHERE state = ?1", [state]));
    let Some((user, personal, _)) = row.filter(|r| now - r.2 <= STATE_TTL_MS) else {
        return page(FAIL, "This link has expired or was already used. Start again from Tangent's settings.");
    };
    if let Some(e) = q.error {
        return page(FAIL, &format!("Discord said: {e}."));
    }
    let Some(code) = q.code else { return page(FAIL, "Discord sent no code.") };
    match complete(&st, &user, personal, &code, q.guild_id.as_deref()).await {
        Ok(t) => page(if personal { "Discord account connected" } else { "Discord connected" }, &t),
        Err(e) => page(FAIL, &e.to_string()),
    }
}

async fn complete(st: &CompatState, user: &str, personal: bool, code: &str, guild_hint: Option<&str>) -> anyhow::Result<String> {
    let d = &st.config.discord;
    let redirect = redirect_uri(&st.config);
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect.as_str()),
        ("client_id", d.application_id.as_deref().unwrap_or_default()),
        ("client_secret", d.client_secret.as_deref().unwrap_or_default()),
    ];
    let url = format!("{}/oauth2/token", d.api_url);
    let body = serde_urlencoded::to_string(form).unwrap_or_default();
    let res = crate::outbound::send(&st.store, None, &[], || http().post(&url).header("content-type", "application/x-www-form-urlencoded").body(body.clone())).await.map_err(|e| anyhow::anyhow!("Discord: {e}"))?;
    let out: Json = read_json(res).await;
    let access = out["access_token"].as_str().ok_or_else(|| anyhow::anyhow!("Discord returned no access token"))?.to_string();
    let me = api_get(&st.store, &format!("{}/users/@me", d.api_url), &format!("Bearer {access}")).await?;
    let discord_id = me["id"].as_str().ok_or_else(|| anyhow::anyhow!("Discord named no account"))?.to_string();
    let username = me["global_name"].as_str().or(me["username"].as_str()).unwrap_or("Your Discord account").to_string();
    let now = crate::time::format_ts(st.store.now_ms());
    let link = || {
        st.store.with_conn(|c| -> rusqlite::Result<()> {
            // One Discord account per person, and one person per Discord account.
            c.execute("DELETE FROM chat_users WHERE provider = 'discord' AND (user_id = ?1 OR external_user_id = ?2)", params![user, discord_id])?;
            c.execute(
                "INSERT INTO chat_users (provider, workspace_id, external_user_id, user_id, confirmed, dm, created_at) VALUES ('discord', ?1, ?2, ?3, 1, 0, ?4)",
                params![ACCOUNTS, discord_id, user, now],
            )?;
            c.execute(
                "INSERT INTO chat_channels (provider, workspace_id, channel_id, name, updated_at) VALUES ('discord', 'users', ?1, ?2, ?3)
                 ON CONFLICT(provider, workspace_id, channel_id) DO UPDATE SET name = excluded.name, updated_at = excluded.updated_at",
                params![discord_id, username, now],
            )?;
            Ok(())
        })
    };
    if personal {
        link()?;
        return Ok(format!("{username} is linked to Tangent. /tangent commands now run as you."));
    }
    anyhow::ensure!(manages(st, user), "Your role cannot manage integrations in this workspace.");
    let guild = out["guild"]["id"].as_str().or(guild_hint).ok_or_else(|| anyhow::anyhow!("Discord named no server"))?.to_string();
    let guild_name = out["guild"]["name"].as_str().map(str::to_string);
    // Register `/tangent` in this server.
    let token = d.bot_token.clone().unwrap_or_default();
    let cmd_url = format!("{}/applications/{}/guilds/{guild}/commands", d.api_url, d.application_id.as_deref().unwrap_or_default());
    let cmds = command_definition();
    crate::outbound::send(&st.store, None, &[], || http().put(&cmd_url).header("authorization", format!("Bot {token}")).header("content-type", "application/json").body(serde_json::to_vec(&cmds).unwrap_or_default())).await.map_err(|e| anyhow::anyhow!("Couldn't register /tangent: {e}"))?;
    st.store.with_conn(|c| {
        c.execute(
            "INSERT INTO chat_installs (id, provider, workspace_id, workspace_name, installed_by, unfurls, created_at, updated_at) VALUES (?1, 'discord', ?2, ?3, ?4, 0, ?5, ?5)
             ON CONFLICT(provider, workspace_id) DO UPDATE SET workspace_name = excluded.workspace_name, updated_at = excluded.updated_at",
            params![uuid::Uuid::new_v4().to_string(), guild, guild_name, user, now],
        )
    })?;
    link()?;
    Ok(format!("Tangent is enabled in {}. Everyone links their own Discord account in Settings › Integrations › Discord.", guild_name.as_deref().unwrap_or("your Discord server")))
}

#[derive(serde::Deserialize, Default)]
pub struct GuildQuery {
    guild_id: Option<String>,
}

/// `DELETE /api/discord/install?guild_id=`: turn Tangent off in a Discord server.
pub async fn disable_guild(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<GuildQuery>) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !manages(&st, &user) {
        return err(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace");
    }
    // Name the server: never "every server" by leaving it out (wave 30 fix).
    let Some(g) = q.guild_id.filter(|g| !g.is_empty()) else { return err(StatusCode::BAD_REQUEST, "name the Discord server to disable (guild_id)") };
    let n = st.store.with_conn(|c| c.execute("DELETE FROM chat_installs WHERE provider = 'discord' AND workspace_id = ?1", [&g]));
    match n {
        Ok(0) => err(StatusCode::NOT_FOUND, "Discord isn't enabled there"),
        Ok(_) => reply(StatusCode::OK, json!({ "ok": true })),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `DELETE /api/discord/me`: unlink my Discord account.
pub async fn unlink_me(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM chat_users WHERE provider = 'discord' AND user_id = ?1", [&user]));
    reply(StatusCode::OK, json!({ "ok": true }))
}

/// `GET /api/discord`: what Settings › Integrations › Discord shows.
pub async fn status(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let base = st.config.public_url.clone();
    let out = st.store.with_conn(|c| {
        let guilds: Vec<Json> = c
            .prepare("SELECT ci.workspace_id, ci.workspace_name, ci.installed_by, u.name, ci.created_at FROM chat_installs ci LEFT JOIN users u ON u.id = ci.installed_by WHERE ci.provider = 'discord' ORDER BY ci.created_at")
            .and_then(|mut s| {
                s.query_map([], |r| {
                    Ok(json!({ "guild_id": r.get::<_, String>(0)?, "name": r.get::<_, Option<String>>(1)?, "enabled_by": r.get::<_, Option<String>>(2)?, "enabled_by_name": r.get::<_, Option<String>>(3)?, "enabled_at": r.get::<_, String>(4)? }))
                })
                .map(|it| it.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();
        let me: Option<(String, Option<String>)> = c
            .query_row(
                "SELECT cu.external_user_id, ch.name FROM chat_users cu LEFT JOIN chat_channels ch ON ch.provider = 'discord' AND ch.workspace_id = 'users' AND ch.channel_id = cu.external_user_id
                 WHERE cu.provider = 'discord' AND cu.user_id = ?1 AND cu.confirmed = 1",
                [&user],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        json!({
            "configured": st.config.discord.configured(),
            "can_manage": crate::members::allowed(c, "manage_integrations", &user).unwrap_or(false),
            "guilds": guilds,
            "me": match me { Some((id, name)) => json!({ "linked": true, "discord_user_id": id, "username": name }), None => json!({ "linked": false }) },
            "interactions_url": format!("{base}/api/discord/interactions"),
            "redirect_uri": format!("{base}/api/discord/oauth/callback"),
        })
    });
    reply(StatusCode::OK, out)
}

// ---- message links (INT-76) ----------------------------------------------------------------------------

/// `(guild or "@me", channel, message)` from a Discord message URL.
pub fn parse_message_url(url: &str) -> Option<(String, String, String)> {
    let host = crate::store::external_links::host_of(url)?;
    if !matches!(host.as_str(), "discord.com" | "discordapp.com" | "ptb.discord.com" | "canary.discord.com" | "ptb.discordapp.com" | "canary.discordapp.com") {
        return None;
    }
    let path = url.split_once("://")?.1.split_once('/')?.1.split(['?', '#']).next()?;
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    match parts.as_slice() {
        ["channels", guild, channel, msg] if (guild.chars().all(|c| c.is_ascii_digit()) || *guild == "@me") && channel.chars().all(|c| c.is_ascii_digit()) && msg.chars().all(|c| c.is_ascii_digit()) && !msg.is_empty() => {
            Some((guild.to_string(), channel.to_string(), msg.to_string()))
        }
        _ => None,
    }
}

const VIEW_CHANNEL: u64 = 1 << 10;
const READ_MESSAGE_HISTORY: u64 = 1 << 16;
const ADMINISTRATOR: u64 = 1 << 3;

fn perm_bits(v: &Json) -> u64 {
    v.as_str().and_then(|s| s.parse().ok()).or(v.as_u64()).unwrap_or(0)
}

/// A member's permissions in a channel, the way Discord computes them: the server's @everyone
/// role and the member's roles, then the channel's overwrites for @everyone, the member's roles
/// and the member. The server's owner and administrators have every permission.
pub fn channel_permissions(guild: &str, owner: Option<&str>, roles: &[Json], member: &str, member_roles: &[String], overwrites: &[Json]) -> u64 {
    if owner == Some(member) {
        return u64::MAX;
    }
    let role_perm = |id: &str| roles.iter().find(|r| r["id"].as_str() == Some(id)).map(|r| perm_bits(&r["permissions"])).unwrap_or(0);
    let mut base = role_perm(guild);
    for r in member_roles {
        base |= role_perm(r);
    }
    if base & ADMINISTRATOR != 0 {
        return u64::MAX;
    }
    let ow = |id: &str| overwrites.iter().find(|o| o["id"].as_str() == Some(id)).map(|o| (perm_bits(&o["allow"]), perm_bits(&o["deny"])));
    if let Some((allow, deny)) = ow(guild) {
        base = (base & !deny) | allow;
    }
    let (mut allow, mut deny) = (0, 0);
    for r in member_roles {
        if let Some((a, d)) = ow(r) {
            allow |= a;
            deny |= d;
        }
    }
    base = (base & !deny) | allow;
    if let Some((a, d)) = ow(member) {
        base = (base & !d) | a;
    }
    base
}

/// The Discord account `user` linked to Tangent themselves, if any.
fn my_discord(c: &Connection, user: &str) -> Option<String> {
    c.query_row("SELECT external_user_id FROM chat_users WHERE provider = 'discord' AND workspace_id = ?1 AND user_id = ?2 AND confirmed = 1", params![ACCOUNTS, user], |r| r.get(0)).optional().ok().flatten()
}

/// What the bot can read about a message for `user`: (author, channel name, first line). The bot
/// reads it only when `user` linked their Discord account and that account may view the channel
/// and read its history, checked through Discord's API (server owner, roles and the channel's
/// overwrites). Anyone else gets the link without the message's content.
async fn describe(st: &CompatState, user: &str, guild: &str, channel: &str, msg: &str) -> (Option<String>, Option<String>, Option<String>) {
    let d = &st.config.discord;
    let Some(token) = d.bot_token.clone() else { return (None, None, None) };
    let (enabled, account) = st.store.with_conn(|c| (installed(c, guild), my_discord(c, user)));
    let Some(account) = account.filter(|_| enabled) else { return (None, None, None) };
    let auth = format!("Bot {token}");
    let Ok(ch) = api_get(&st.store, &format!("{}/channels/{channel}", d.api_url), &auth).await else { return (None, None, None) };
    if ch["guild_id"].as_str() != Some(guild) {
        return (None, None, None);
    }
    let (Ok(g), Ok(roles), Ok(member)) = (
        api_get(&st.store, &format!("{}/guilds/{guild}", d.api_url), &auth).await,
        api_get(&st.store, &format!("{}/guilds/{guild}/roles", d.api_url), &auth).await,
        api_get(&st.store, &format!("{}/guilds/{guild}/members/{account}", d.api_url), &auth).await,
    ) else {
        return (None, None, None);
    };
    if member["user"]["id"].as_str() != Some(account.as_str()) {
        return (None, None, None); // not in that server
    }
    let member_roles: Vec<String> = member["roles"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect();
    let empty = vec![];
    let perms = channel_permissions(guild, g["owner_id"].as_str(), roles.as_array().unwrap_or(&empty), &account, &member_roles, ch["permission_overwrites"].as_array().unwrap_or(&empty));
    if perms & VIEW_CHANNEL == 0 || perms & READ_MESSAGE_HISTORY == 0 {
        return (None, None, None);
    }
    let m = api_get(&st.store, &format!("{}/channels/{channel}/messages/{msg}", d.api_url), &auth).await.ok();
    let ch = Some(ch);
    let author = m.as_ref().and_then(|m| m["author"]["global_name"].as_str().or(m["author"]["username"].as_str()).map(str::to_string));
    let snippet = m.as_ref().and_then(|m| m["content"].as_str()).map(|t| {
        let line = t.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
        let mut s: String = line.chars().take(80).collect();
        if line.chars().count() > 80 {
            s.push('…');
        }
        s
    });
    (author, ch.and_then(|c| c["name"].as_str().map(str::to_string)), snippet.filter(|s| !s.is_empty()))
}

/// `POST /api/discord/link-message` `{issue_id, url}`: attach a Discord message to an issue.
pub async fn link_message(State(st): State<CompatState>, headers: HeaderMap, axum::Json(body): axum::Json<Json>) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let issue = body["issue_id"].as_str().unwrap_or_default().to_string();
    let url = body["url"].as_str().unwrap_or_default().trim().to_string();
    let Some((guild, channel, msg)) = parse_message_url(&url) else {
        return err(StatusCode::BAD_REQUEST, "That isn't a Discord message link (https://discord.com/channels/<server>/<channel>/<message>). In Discord, use Copy Message Link.");
    };
    let found = st.store.with_conn(|c| crate::lookup::issue(c, &issue).ok());
    let Some(row) = found.filter(|r| st.store.with_conn(|c| crate::access::user_sees_issue(c, &user, r["id"].as_str().unwrap_or_default()).unwrap_or(false))) else {
        return err(StatusCode::NOT_FOUND, "no such issue");
    };
    let (author, channel_name, snippet) = describe(&st, &user, &guild, &channel, &msg).await;
    let mut subtitle = channel_name.as_ref().map(|n| format!("#{n}")).unwrap_or_else(|| "Discord message".into());
    if let Some(s) = &snippet {
        subtitle = format!("{subtitle} · {s}");
    }
    let link = ExternalLink {
        issue_id: row["id"].as_str().unwrap_or_default().to_string(),
        source: PROVIDER.into(),
        external_id: format!("{channel}/{msg}"),
        url: url.clone(),
        title: Some(match &author {
            Some(a) => format!("Discord message from {a}"),
            None => "Discord message".into(),
        }),
        subtitle: Some(subtitle),
        metadata: Some(json!({ "guild": guild, "channel": channel, "message": msg, "channel_name": channel_name, "author": author })),
    };
    match upsert(&st.store, &user, None, &link) {
        Ok((id, created)) => reply(if created { StatusCode::CREATED } else { StatusCode::OK }, json!({ "id": id, "created": created, "title": link.title, "subtitle": link.subtitle })),
        Err(e) => err(StatusCode::FORBIDDEN, e.message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_urls_are_parsed() {
        assert_eq!(parse_message_url("https://discord.com/channels/111/222/333"), Some(("111".into(), "222".into(), "333".into())));
        assert_eq!(parse_message_url("https://ptb.discord.com/channels/@me/222/333?x=1"), Some(("@me".into(), "222".into(), "333".into())));
        assert_eq!(parse_message_url("https://discord.com/channels/111/222"), None);
        assert_eq!(parse_message_url("https://discord.com.evil.io/channels/1/2/3"), None);
        assert_eq!(parse_message_url("https://discord.gg/abc"), None);
    }

    #[test]
    fn ed25519_signatures_are_checked() {
        let seed = [7u8; 32];
        let kp = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        use ring::signature::KeyPair;
        let pk: String = kp.public_key().as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let body = br#"{"type":1}"#;
        let ts = "1700000000";
        let mut msg = ts.as_bytes().to_vec();
        msg.extend_from_slice(body);
        let sig: String = kp.sign(&msg).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(verify(&pk, Some(ts), body, Some(&sig), 1_700_000_010), Ok(()));
        assert_eq!(verify(&pk, Some(ts), b"{\"type\":2}", Some(&sig), 1_700_000_010), Err(SignatureError::Mismatch));
        assert_eq!(verify(&pk, Some(ts), body, Some(&sig), 1_700_001_000), Err(SignatureError::Stale));
        assert_eq!(verify(&pk, None, body, Some(&sig), 1_700_000_010), Err(SignatureError::Missing));
    }
}
