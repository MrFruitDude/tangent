//! Asks in Slack: the Slack transport for the Asks core (`crate::asks`). One Slack app and one
//! connector serve both the issue bot (`actions.rs`) and Asks; this file is the Asks part.
//!
//! - **Where an Ask goes** (ASK-07, ASK-09): the reserved intake channel "All public Slack
//!   channels" (`slack-public`) holds the teams and templates for every public channel the bot
//!   is in; a per-channel configuration (an intake channel of kind `slack` whose `external_ref`
//!   is the Slack channel id, advanced level) overrides it, and is the only way to take Asks in
//!   a private Slack channel. Direct messages and the app home go to Private Asks.
//! - **Entry points** (ASK-14, ASK-15, ASK-16, ASK-06): a 🎫 reaction (per channel, on by
//!   default), a message that starts with 🎫 (bot posts included), every new message in a
//!   channel set to auto-create (public channels only, 📢/📣 opts out), the "Create Ask" message
//!   action, the `/ask` slash command, a direct message to the bot, the "New Ask" button in the
//!   app home, and mentioning the bot (the guided flow). Each files through `asks::file_ask`.
//! - **Guided flow** (ASK-06): picks a template from the message (ASK-13, deterministic keyword
//!   scoring, `best_template`) and asks in the thread for each required input still missing;
//!   the requester's replies fill them, then the Ask is filed.
//! - **Threads** (ASK-17, ASK-18, ASK-19): the Ask's thread is a synced chat thread (replies and
//!   files both ways), with a status message showing status and assignee, kept current, and
//!   quick actions (status, priority, assign to me). Requesters are pinged in the thread on the
//!   transitions the channel picked (left triage, completed, canceled).
//! - **Options** (ASK-04, ASK-05, ASK-23): whether Slack people without a Tangent account may
//!   change status and priority, which Slack audiences see the customer picker, and whether Ask
//!   links unfurl with actions (Asks in private teams never do).
//! - **Home** (ASK-20): the app home lists the requester's active and closed Asks with live
//!   status and assignee, opens the thread, closes their own Ask, and marks one urgent (🚨).
//! - **Customers** (CUST-16, ASK-05): a channel can be tied to one customer, the default
//!   customer of its Asks; a requester whose email domain belongs to a customer sets it too.
//! - **Workspaces** (ASK-21, ASK-22): Slack Connect participants file through 🎫, mentions and
//!   auto-create; several Slack workspaces (and Enterprise Grid org installs) need the advanced
//!   level beyond the first.

use super::actions::{self, Ctx, Origin};
use super::slack::{CLIENT_ID, SLACK_USER_ID, Slack};
use super::{Field, FieldKind, Form, Platform};
use crate::asks::{self as core, AskInput, Outcome, Requester};
use crate::store::Mutation;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;

/// The reserved intake channel for every public Slack channel the bot is in.
pub const PUBLIC_CHANNEL_ID: &str = "slack-public";
/// Transitions a requester can be pinged about.
pub const PINGS: &[&str] = &["left_triage", "completed", "canceled"];
/// Who sees the customer picker on Asks forms in Slack.
pub const CUSTOMER_VISIBILITY: &[&str] = &["tangent_users", "slack_members", "members_and_guests_template"];
/// Reactions that file an Ask, and prefixes that opt a message out of auto-create.
const TICKET: &[&str] = &["ticket", "admission_tickets"];
const TICKET_PREFIX: &[&str] = &[":ticket:", "🎫", ":admission_tickets:", "🎟"];
const OPT_OUT_PREFIX: &[&str] = &[":mega:", ":loudspeaker:", "📣", "📢"];
const URGENT_REACTION: &str = "rotating_light";

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS slack_asks_options (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         -- Slack channels the bot is in (from events and channel lists).
         CREATE TABLE IF NOT EXISTS slack_ask_channels (
           workspace_id TEXT NOT NULL,
           channel_id TEXT NOT NULL,
           name TEXT,
           is_private INTEGER NOT NULL DEFAULT 0,
           is_shared INTEGER NOT NULL DEFAULT 0,
           joined INTEGER NOT NULL DEFAULT 1,
           updated_at TEXT NOT NULL,
           PRIMARY KEY (workspace_id, channel_id)
         );
         -- Slack options of an intake channel (kind slack or private).
         CREATE TABLE IF NOT EXISTS slack_ask_channel_options (
           channel_id TEXT PRIMARY KEY REFERENCES intake_channels(id) ON DELETE CASCADE,
           workspace_id TEXT,
           emoji INTEGER NOT NULL DEFAULT 1,
           pings TEXT NOT NULL DEFAULT '[\"left_triage\",\"completed\",\"canceled\"]',
           customer_id TEXT,
           updated_at TEXT
         );
         -- An Ask filed from Slack: its thread, the bot's status message and what it last showed.
         CREATE TABLE IF NOT EXISTS slack_ask_threads (
           ask_id TEXT PRIMARY KEY,
           issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
           workspace_id TEXT NOT NULL,
           channel TEXT NOT NULL,
           thread_ts TEXT NOT NULL,
           message_ts TEXT NOT NULL,
           status_ts TEXT,
           requester TEXT,
           intake_channel_id TEXT,
           last_state TEXT,
           last_assignee TEXT,
           urgent INTEGER NOT NULL DEFAULT 0,
           created_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS slack_ask_threads_issue ON slack_ask_threads(issue_id);
         CREATE INDEX IF NOT EXISTS slack_ask_threads_requester ON slack_ask_threads(workspace_id, requester);
         -- The guided flow: an Ask waiting for required inputs, asked for in a thread.
         CREATE TABLE IF NOT EXISTS slack_ask_drafts (
           id TEXT PRIMARY KEY,
           workspace_id TEXT NOT NULL,
           channel TEXT NOT NULL,
           thread_ts TEXT NOT NULL,
           message_ts TEXT NOT NULL,
           user_id TEXT NOT NULL,
           intake_channel_id TEXT NOT NULL,
           template_id TEXT,
           title TEXT,
           description TEXT,
           fields TEXT NOT NULL DEFAULT '{}',
           pending TEXT NOT NULL DEFAULT '[]',
           customer_id TEXT,
           created_at TEXT NOT NULL,
           UNIQUE (workspace_id, channel, thread_ts)
         );",
    )?;
    let now = crate::store::now();
    conn.execute(
        "INSERT OR IGNORE INTO intake_channels (id, name, kind, teams, allow_no_template, auto_create, created_at, updated_at) VALUES (?1, 'All public Slack channels', 'slack', '[]', 1, 0, ?2, ?2)",
        params![PUBLIC_CHANNEL_ID, now],
    )?;
    // Wave 23 named the "Tangent users only" audience `linear_users`; it is `tangent_users` now.
    conn.execute("UPDATE slack_asks_options SET value = 'tangent_users' WHERE key = 'customer_visibility' AND value = 'linear_users'", [])?;
    Ok(())
}

// ---- options ------------------------------------------------------------------------------------

/// Workspace options for Asks in Slack.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// Join new and unarchived public channels when "All public Slack channels" files on 🎫.
    pub auto_join: bool,
    /// Mentioning the bot starts the guided Ask flow in Asks channels.
    pub agent: bool,
    /// Slack people without a Tangent account may change an Ask's status and priority.
    pub external_actions: bool,
    /// Who sees the customer picker (`CUSTOMER_VISIBILITY`).
    pub customer_visibility: String,
    /// Ask links unfurl with previews and actions (never for private teams).
    pub unfurls: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { auto_join: false, agent: true, external_actions: false, customer_visibility: "tangent_users".into(), unfurls: false }
    }
}

impl Options {
    fn to_json(&self) -> Json {
        json!({ "auto_join": self.auto_join, "agent": self.agent, "external_actions": self.external_actions, "customer_visibility": self.customer_visibility, "unfurls": self.unfurls })
    }
}

pub fn options(c: &Connection) -> Options {
    let mut o = Options::default();
    let rows: Vec<(String, String)> = c
        .prepare("SELECT key, value FROM slack_asks_options")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default();
    for (k, v) in rows {
        let b = v == "true";
        match k.as_str() {
            "auto_join" => o.auto_join = b,
            "agent" => o.agent = b,
            "external_actions" => o.external_actions = b,
            "customer_visibility" if CUSTOMER_VISIBILITY.contains(&v.as_str()) => o.customer_visibility = v,
            "unfurls" => o.unfurls = b,
            _ => {}
        }
    }
    o
}

/// One intake channel's Slack options.
#[derive(Clone, Debug)]
pub struct ChannelOptions {
    pub emoji: bool,
    pub pings: Vec<String>,
    pub customer_id: Option<String>,
    pub workspace_id: Option<String>,
}

pub fn channel_options(c: &Connection, intake: &str) -> ChannelOptions {
    c.query_row("SELECT emoji, pings, customer_id, workspace_id FROM slack_ask_channel_options WHERE channel_id = ?1", [intake], |r| {
        Ok(ChannelOptions { emoji: r.get(0)?, pings: serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default(), customer_id: r.get(2)?, workspace_id: r.get(3)? })
    })
    .optional()
    .ok()
    .flatten()
    .unwrap_or(ChannelOptions { emoji: true, pings: PINGS.iter().map(|s| s.to_string()).collect(), customer_id: None, workspace_id: None })
}

// ---- where an Ask goes ----------------------------------------------------------------------------

/// What kind of Slack conversation a message is in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Conversation {
    Public,
    Private,
    Direct,
    Group,
}

impl Conversation {
    fn from_event(channel_type: Option<&str>, channel: &str) -> Option<Conversation> {
        match channel_type {
            Some("channel") => Some(Conversation::Public),
            Some("group") => Some(Conversation::Private),
            Some("im") => Some(Conversation::Direct),
            Some("mpim") => Some(Conversation::Group),
            _ if channel.starts_with('D') => Some(Conversation::Direct),
            _ => None,
        }
    }
}

/// Remember a channel the bot is in.
fn remember(c: &Connection, workspace: &str, channel: &str, name: Option<&str>, private: Option<bool>, shared: Option<bool>, joined: bool) {
    let now = crate::store::now();
    let _ = c.execute(
        "INSERT INTO slack_ask_channels (workspace_id, channel_id, name, is_private, is_shared, joined, updated_at) VALUES (?1, ?2, ?3, COALESCE(?4, 0), COALESCE(?5, 0), ?6, ?7)
         ON CONFLICT(workspace_id, channel_id) DO UPDATE SET name = COALESCE(excluded.name, name), is_private = COALESCE(?4, is_private),
           is_shared = COALESCE(?5, is_shared), joined = excluded.joined, updated_at = excluded.updated_at",
        params![workspace, channel, name, private, shared, joined, now],
    );
}

/// Whether a channel is private, from what the bot learned (else asking Slack once).
async fn conversation(slack: &Slack, channel: &str, hint: Option<Conversation>) -> Conversation {
    if let Some(h) = hint {
        return h;
    }
    if channel.starts_with('D') {
        return Conversation::Direct;
    }
    let known: Option<bool> = slack.store.with_conn(|c| c.query_row("SELECT is_private FROM slack_ask_channels WHERE channel_id = ?1", [channel], |r| r.get(0)).optional().ok().flatten());
    if let Some(p) = known {
        return if p { Conversation::Private } else { Conversation::Public };
    }
    match slack.call_form("conversations.info", &[("channel", channel)]).await {
        Ok(out) => {
            let ch = &out["channel"];
            if ch["is_im"] == true {
                return Conversation::Direct;
            }
            if ch["is_mpim"] == true {
                return Conversation::Group;
            }
            let private = ch["is_private"] == true;
            slack.store.with_conn(|c| remember(c, &slack.install.workspace_id, channel, ch["name"].as_str(), Some(private), ch["is_ext_shared"].as_bool(), true));
            if private { Conversation::Private } else { Conversation::Public }
        }
        Err(_) => Conversation::Public,
    }
}

/// The intake channel for a Slack channel: its own configuration, else "All public Slack
/// channels" for a public channel, else Private Asks for a direct message.
pub fn resolve(c: &Connection, channel: &str, kind: Conversation) -> Option<core::Channel> {
    let id: Option<String> = match kind {
        Conversation::Direct => Some(core::PRIVATE_CHANNEL_ID.into()),
        Conversation::Group => None,
        _ => {
            let own: Option<String> = c
                .query_row("SELECT id FROM intake_channels WHERE kind = 'slack' AND external_ref = ?1 AND id != ?2 ORDER BY created_at LIMIT 1", params![channel, PUBLIC_CHANNEL_ID], |r| r.get(0))
                .optional()
                .ok()
                .flatten();
            own.or_else(|| (kind == Conversation::Public).then(|| PUBLIC_CHANNEL_ID.to_string()))
        }
    };
    core::channel(c, &id?).ok().flatten().filter(|ch| !ch.teams.is_empty())
}

/// Asks work in the first Slack workspace installed; more workspaces (or an Enterprise Grid
/// org install next to another) need the advanced level (ASK-22).
pub fn workspace_allowed(c: &Connection, workspace: &str) -> bool {
    let all = super::slack::installs(c);
    if all.first().is_some_and(|i| i.workspace_id == workspace) {
        return true;
    }
    core::settings(c).map(|s| s.advanced()).unwrap_or(false) && all.iter().any(|i| i.workspace_id == workspace)
}

fn asks_on(c: &Connection) -> bool {
    core::settings(c).map(|s| s.enabled).unwrap_or(false)
}

// ---- requesters ------------------------------------------------------------------------------------

/// The Slack person behind a request.
#[derive(Clone, Debug, Default)]
pub struct Asker {
    pub id: String,
    pub name: String,
    pub email: Option<String>,
    /// A Slack guest (single- or multi-channel).
    pub guest: bool,
    /// A Slack Connect participant from another organization.
    pub external: bool,
    pub bot: bool,
}

/// Who `user` is, from Slack (users.info), or from the event's own profile when Slack can't
/// say (Slack Connect participants), or a bot's profile.
async fn asker(slack: &Slack, user: &str, event: &Json) -> Asker {
    let ours = &slack.install.workspace_id;
    if user.is_empty() || event["bot_id"].is_string() && event["user"].is_null() {
        let name = event["bot_profile"]["name"].as_str().or(event["username"].as_str()).unwrap_or("A bot").to_string();
        return Asker { id: event["bot_id"].as_str().unwrap_or(user).to_string(), name, bot: true, ..Default::default() };
    }
    let team_hint = event["user_team"].as_str().or(event["user"]["team_id"].as_str()).map(str::to_string);
    if let Ok(out) = slack.call_form("users.info", &[("user", user)]).await {
        let u = &out["user"];
        let p = &u["profile"];
        let name = p["display_name"].as_str().filter(|s| !s.is_empty()).or(p["real_name"].as_str()).or(u["name"].as_str()).unwrap_or("Someone").to_string();
        let team = u["team_id"].as_str().map(str::to_string).or(team_hint);
        let grid = u["enterprise_user"]["enterprise_id"].as_str();
        let external = team.as_deref().is_some_and(|t| t != ours) && grid != Some(ours.as_str()) || u["is_stranger"] == true;
        return Asker {
            id: user.into(),
            name,
            email: p["email"].as_str().map(str::to_string),
            guest: u["is_restricted"] == true || u["is_ultra_restricted"] == true,
            external,
            bot: u["is_bot"] == true,
        };
    }
    let p = &event["user_profile"];
    let name = p["display_name"].as_str().filter(|s| !s.is_empty()).or(p["real_name"].as_str()).or(p["name"].as_str()).unwrap_or("Someone").to_string();
    let external = team_hint.as_deref().or(p["team"].as_str()).is_some_and(|t| t != ours);
    Asker { id: user.into(), name, external, ..Default::default() }
}

/// The Tangent person a Slack account is linked to (confirmed or matched by email before).
fn linked(c: &Connection, workspace: &str, user: &str) -> Option<String> {
    c.query_row(
        "SELECT cu.user_id FROM chat_users cu JOIN users u ON u.id = cu.user_id WHERE cu.provider = 'slack' AND cu.workspace_id = ?1 AND cu.external_user_id = ?2 AND u.active = 1",
        params![workspace, user],
        |r| r.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

// ---- template matching (ASK-13) ---------------------------------------------------------------------

const STOP: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "have", "has", "are", "was", "were", "you", "your", "our", "can", "cant", "not", "but", "all", "any", "please",
    "need", "help", "into", "out", "get", "got", "its", "it's", "just", "when", "what", "how", "why", "who", "there", "them", "they", "then", "than", "too", "very", "will",
    "would", "could", "should", "about", "again", "also", "some", "more", "one", "new", "request", "template",
];

fn tokens(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let mut out: Vec<String> = vec![];
    for w in lower.split(|ch: char| !ch.is_alphanumeric()) {
        if w.chars().count() < 3 || STOP.contains(&w) {
            continue;
        }
        // A light stem, so "laptops" finds "laptop" and "crashed" finds "crash".
        let stem = w.strip_suffix("ing").or_else(|| w.strip_suffix("ed")).or_else(|| w.strip_suffix("es")).or_else(|| w.strip_suffix('s')).filter(|s| s.chars().count() >= 3).unwrap_or(w);
        let s = stem.to_string();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// How well a template matches a message: each word of the template the message uses counts
/// once, with its heaviest weight (name 3, title and description 2, form labels, options and
/// body 1). Deterministic: no model is involved.
pub fn template_score(template: &Json, message: &str) -> u32 {
    let said = tokens(message);
    let mut weights: HashMap<String, u32> = HashMap::new();
    let mut add = |text: &str, w: u32| {
        for t in tokens(text) {
            let e = weights.entry(t).or_insert(0);
            *e = (*e).max(w);
        }
    };
    add(template["name"].as_str().unwrap_or_default(), 3);
    add(template["title"].as_str().unwrap_or_default(), 2);
    add(template["description"].as_str().unwrap_or_default(), 2);
    add(template["body"].as_str().unwrap_or_default(), 1);
    for f in template["form"].as_array().into_iter().flatten() {
        add(f["label"].as_str().unwrap_or_default(), 1);
        add(f["description"].as_str().unwrap_or_default(), 1);
        for o in f["options"].as_array().into_iter().flatten() {
            add(o.as_str().unwrap_or_default(), 1);
        }
    }
    said.iter().filter_map(|t| weights.get(t)).sum()
}

/// The best template for a message among `templates` (in channel order): the highest score,
/// the first on a tie, none when nothing matches.
pub fn best_template<'a>(templates: &'a [Json], message: &str) -> Option<&'a Json> {
    let mut best: Option<(&Json, u32)> = None;
    for t in templates {
        let s = template_score(t, message);
        if s > 0 && best.is_none_or(|(_, b)| s > b) {
            best = Some((t, s));
        }
    }
    best.map(|(t, _)| t)
}

/// The template an automatic Ask (🎫, auto-create) uses when the channel has no default: the
/// best match for the message, when it needs nothing the message can't give (ASK-13).
fn auto_template(c: &Connection, ch: &core::Channel, text: &str) -> Option<String> {
    if ch.default_template_id.is_some() {
        return None; // `file_ask` uses the default
    }
    let templates = enabled_templates(c, ch);
    let t = best_template(&templates, text)?;
    missing_inputs(t, &Map::new()).is_empty().then(|| t["id"].as_str().map(str::to_string)).flatten()
}

/// The templates enabled in an intake channel, in order.
fn enabled_templates(c: &Connection, ch: &core::Channel) -> Vec<Json> {
    ch.teams.iter().flat_map(|t| t.template_ids.iter()).filter_map(|id| crate::store::read_row(c, &crate::schema::TEMPLATES, id).ok().flatten()).collect()
}

// ---- text helpers ---------------------------------------------------------------------------------

fn starts_with_any(text: &str, prefixes: &[&str]) -> Option<usize> {
    let t = text.trim_start();
    let lead = text.len() - t.len();
    prefixes.iter().find(|p| t.starts_with(**p)).map(|p| lead + p.len())
}

/// A title from a message: its first non-empty line as plain text, at most 80 characters.
fn title_from(text: &str) -> String {
    let plain = actions::plain_text(text);
    let line = plain.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("Untitled request");
    let mut t: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        t.push('…');
    }
    t
}

fn issue_url(base: &str, ident: &str) -> String {
    format!("{}/issue/{ident}", base.trim_end_matches('/'))
}

fn slack_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

// ---- filing ------------------------------------------------------------------------------------------

/// One request on its way to `asks::file_ask`.
#[derive(Clone, Debug, Default)]
pub struct Filing {
    pub intake: String,
    pub channel: String,
    /// The thread the Ask lives in (the message's own thread, or the message itself).
    pub thread_ts: String,
    /// The message the Ask was made from.
    pub message_ts: String,
    pub asker: Asker,
    pub text: String,
    pub title: Option<String>,
    pub template: Option<String>,
    pub fields: Map<String, Json>,
    pub auto: bool,
    pub trigger: Option<String>,
    pub customer: Option<String>,
}

/// What happened to a request, for the person told about it.
#[derive(Debug)]
pub enum Filed {
    New { ask_id: String, identifier: String },
    Duplicate,
    Skipped(String),
    Refused(String),
}

/// File a request and set up its Slack thread: the synced thread, the link on the issue, the
/// customer it belongs to, and the status message with quick actions.
pub async fn file(slack: &Slack, cx: &Ctx, f: Filing) -> Filed {
    let a = &f.asker;
    let input = AskInput {
        title: f.title.clone().or_else(|| Some(title_from(&f.text))),
        description: Some(f.text.clone()),
        requester: Requester {
            name: Some(a.name.clone()),
            email: a.email.clone().map(|e| e.to_lowercase()),
            external_id: Some(a.id.clone()),
            // Slack checks a member's email; guests, Connect participants and bots are not vouched for.
            verified: a.email.is_some() && !a.external && !a.bot && !a.guest,
        },
        team: None,
        template: f.template.clone(),
        fields: f.fields.clone(),
        auto: f.auto,
        trigger: f.trigger.clone(),
        external_id: Some(format!("slack:{}:{}", f.channel, f.message_ts)),
    };
    let outcome = match core::file_ask(&cx.store, &cx.public_url, &f.intake, &input) {
        Ok(o) => o,
        Err(r) => return Filed::Refused(r.message),
    };
    let body = match outcome {
        Outcome::Duplicate(_) => return Filed::Duplicate,
        Outcome::Skipped(b) => {
            let missing = b["missing"].as_array().map(|m| m.iter().filter_map(Json::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            let why = b["skipped"].as_str().unwrap_or("skipped").to_string();
            return Filed::Skipped(if missing.is_empty() { why } else { format!("{why}: {missing}") });
        }
        Outcome::Filed(b) => b,
    };
    let issue_id = body["issue_id"].as_str().unwrap_or_default().to_string();
    let ask_id = body["ask_id"].as_str().unwrap_or_default().to_string();
    let identifier = body["identifier"].as_str().unwrap_or_default().to_string();
    let workspace = slack.install.workspace_id.clone();
    // The thread syncs both ways, and the issue links back to the message.
    let permalink = slack.permalink(&f.channel, &f.message_ts).await.unwrap_or_else(|| format!("https://slack.com/archives/{}/p{}", f.channel, f.message_ts.replace('.', "")));
    let channel_name = slack.channel_name(&f.channel).await;
    let origin = Origin { channel: &f.channel, thread_ts: &f.thread_ts, ts: &f.message_ts, permalink, author: Some(a.name.clone()), channel_name };
    if let Err(e) = cx.store.ensure_system_user(SLACK_USER_ID, "Slack", "#4A154B").map_err(anyhow::Error::from).and_then(|_| actions::attach_origin(&cx.store, "slack", &workspace, SLACK_USER_ID, &issue_id, &origin, true)) {
        tracing::warn!("couldn't sync the Ask's thread: {e}");
    }
    // Customer feedback belongs to the thread starter, even when another
    // user filed the Ask. A private Ask needs an explicit selection.
    let private = body["private"] == true;
    // Only a top-level automatic filing has a known author. For a message
    // action or a reply, a failed history lookup must never credit the filer.
    let starter = (f.auto && f.message_ts == f.thread_ts).then(|| super::Person { name: a.name.clone(), email: a.email.clone(), avatar: None });
    let feedback = actions::Feedback::Ask { starter: starter.as_ref(), text: &f.text, private };
    actions::record_feedback(slack, cx, &origin, &issue_id, f.customer.as_deref(), feedback).await;
    let state: Option<String> = cx.store.with_conn(|c| c.query_row("SELECT state_id FROM issues WHERE id = ?1", [&issue_id], |r| r.get(0)).optional().ok().flatten().flatten());
    let now = crate::store::now();
    let _ = cx.store.with_conn(|c| {
        c.execute(
            "INSERT OR IGNORE INTO slack_ask_threads (ask_id, issue_id, workspace_id, channel, thread_ts, message_ts, requester, intake_channel_id, last_state, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![ask_id, issue_id, workspace, f.channel, f.thread_ts, f.message_ts, a.id, f.intake, state, now],
        )
    });
    // The status message, in the thread.
    if let Some((text, blocks)) = cx.store.with_conn(|c| status_message(c, &cx.public_url, &ask_id, true)) {
        match slack.call("chat.postMessage", json!({ "channel": f.channel, "thread_ts": f.thread_ts, "text": text, "blocks": blocks, "unfurl_links": false })).await {
            Ok(out) => {
                let ts = out["ts"].as_str().unwrap_or_default().to_string();
                let _ = cx.store.with_conn(|c| c.execute("UPDATE slack_ask_threads SET status_ts = ?2 WHERE ask_id = ?1", params![ask_id, ts]));
            }
            Err(e) => tracing::warn!("couldn't post the Ask's status message: {e}"),
        }
    }
    Filed::New { ask_id, identifier }
}

/// What to tell the person after `file`: a thread reply for a new Ask is the status message
/// itself; a refusal or skip goes to them privately.
async fn tell(slack: &Slack, channel: &str, user: &str, filed: &Filed, quiet_skip: bool) {
    let text = match filed {
        Filed::Refused(m) => format!("Tangent couldn't create the Ask: {m}"),
        Filed::Skipped(m) if !quiet_skip => format!("No Ask was created: {m}."),
        _ => return,
    };
    if channel.starts_with('D') {
        let _ = slack.post(channel, None, &text, None).await;
    } else if let Err(e) = slack.post_private(channel, user, &text).await {
        tracing::debug!("couldn't tell {user}: {e}");
    }
}

// ---- the status message (ASK-18, ASK-19) -------------------------------------------------------------

struct AskView {
    issue: Json,
    ident: String,
    state_name: String,
    state_type: String,
    assignee: Option<String>,
    team: String,
    requester: Option<String>,
}

fn ask_view(c: &Connection, ask_id: &str) -> Option<AskView> {
    let (issue_id, requester): (String, Option<String>) = c.query_row("SELECT issue_id, requester FROM slack_ask_threads WHERE ask_id = ?1", [ask_id], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok()??;
    let issue = crate::store::read_row(c, &crate::schema::ISSUES, &issue_id).ok()??;
    let ident = crate::lookup::identifier(c, &issue);
    let (state_name, state_type): (String, String) =
        issue["state_id"].as_str().and_then(|s| c.query_row("SELECT name, type FROM workflow_states WHERE id = ?1", [s], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten()).unwrap_or_default();
    let assignee = issue["assignee_id"].as_str().and_then(|a| c.query_row("SELECT name FROM users WHERE id = ?1", [a], |r| r.get(0)).optional().ok().flatten());
    let team = issue["team_id"].as_str().unwrap_or_default().to_string();
    Some(AskView { issue, ident, state_name, state_type, assignee, team, requester })
}

const PRIORITIES: [(&str, &str); 5] = [("0", "No priority"), ("1", "Urgent"), ("2", "High"), ("3", "Medium"), ("4", "Low")];

fn option(value: &str, label: &str) -> Json {
    json!({ "text": { "type": "plain_text", "text": label.chars().take(75).collect::<String>() }, "value": value })
}

/// The quick actions on an Ask: status, priority and "Assign to me" (`block_id` carries the Ask).
fn quick_actions(c: &Connection, ask_id: &str, v: &AskView) -> Json {
    let states: Vec<(String, String)> = c
        .prepare("SELECT id, name FROM workflow_states WHERE team_id = ?1 ORDER BY position")
        .and_then(|mut s| s.query_map([&v.team], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default();
    let state_opts: Vec<Json> = states.iter().take(100).map(|(id, n)| option(id, n)).collect();
    let mut status = json!({ "type": "static_select", "action_id": "ask_status", "placeholder": { "type": "plain_text", "text": "Status" }, "options": state_opts });
    if let Some(cur) = v.issue["state_id"].as_str().and_then(|s| states.iter().find(|(id, _)| id == s)) {
        status["initial_option"] = option(&cur.0, &cur.1);
    }
    let p = v.issue["priority"].as_i64().unwrap_or(0).to_string();
    let mut priority = json!({ "type": "static_select", "action_id": "ask_priority", "placeholder": { "type": "plain_text", "text": "Priority" }, "options": PRIORITIES.iter().map(|(v, l)| option(v, l)).collect::<Vec<_>>() });
    if let Some((pv, pl)) = PRIORITIES.iter().find(|(v, _)| *v == p) {
        priority["initial_option"] = option(pv, pl);
    }
    json!({ "type": "actions", "block_id": format!("ask:{ask_id}"), "elements": [status, priority, { "type": "button", "action_id": "ask_assign", "text": { "type": "plain_text", "text": "Assign to me" }, "value": ask_id }] })
}

/// The bot's message on an Ask's thread: the issue, its status and assignee, and quick actions.
pub fn status_message(c: &Connection, base: &str, ask_id: &str, first: bool) -> Option<(String, Json)> {
    let v = ask_view(c, ask_id)?;
    let url = issue_url(base, &v.ident);
    let title = v.issue["title"].as_str().unwrap_or_default();
    let assignee = v.assignee.clone().unwrap_or_else(|| "Unassigned".into());
    let lead = match (&v.requester, first) {
        (Some(r), true) if !r.starts_with('B') => format!("Thanks <@{r}>, your request is <{url}|{} {}>. Replies in this thread reach the team.", v.ident, slack_escape(title)),
        _ => format!("<{url}|{} {}>", v.ident, slack_escape(title)),
    };
    let text = format!("{lead}\nStatus: {} · Assignee: {assignee}", v.state_name);
    let blocks = json!([
        { "type": "section", "text": { "type": "mrkdwn", "text": format!("{lead}\n*Status:* {} · *Assignee:* {}", slack_escape(&v.state_name), slack_escape(&assignee)) } },
        quick_actions(c, ask_id, &v),
    ]);
    Some((text, blocks))
}

/// Refresh the status message of an Ask.
async fn refresh_status(slack: &Slack, cx: &Ctx, ask_id: &str) {
    let found: Option<(String, Option<String>)> = cx.store.with_conn(|c| c.query_row("SELECT channel, status_ts FROM slack_ask_threads WHERE ask_id = ?1", [ask_id], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten());
    let Some((channel, Some(ts))) = found else { return };
    if let Some((text, blocks)) = cx.store.with_conn(|c| status_message(c, &cx.public_url, ask_id, true)) {
        if let Err(e) = slack.call("chat.update", json!({ "channel": channel, "ts": ts, "text": text, "blocks": blocks })).await {
            tracing::warn!("couldn't update the Ask's status message: {e}");
        }
    }
}

// ---- events ---------------------------------------------------------------------------------------

/// What the Events API handler hands over (`slack.rs`): the event and the install it arrived for.
#[derive(Clone, Debug)]
pub enum AskEvent {
    Reaction { user: String, reaction: String, channel: String, ts: String, item_user: Option<String> },
    Message { event: Json },
    Mention { event: Json, text: String },
    BotJoined { channel: String, channel_type: Option<String> },
    ChannelCreated { channel: String, name: Option<String> },
    HomeOpened { user: String },
}

/// Whether an Events API event is the Asks transport's to handle. Database reads only.
pub fn claims(c: &Connection, workspace: &str, bot: &str, kind: &str, e: &Json) -> Option<AskEvent> {
    let s = |k: &str| e[k].as_str().unwrap_or_default().to_string();
    match kind {
        "reaction_added" if TICKET.contains(&e["reaction"].as_str().unwrap_or_default()) && e["item"]["type"] == "message" => Some(AskEvent::Reaction {
            user: s("user"),
            reaction: s("reaction"),
            channel: e["item"]["channel"].as_str().unwrap_or_default().into(),
            ts: e["item"]["ts"].as_str().unwrap_or_default().into(),
            item_user: e["item_user"].as_str().map(str::to_string),
        }),
        "member_joined_channel" if !bot.is_empty() && e["user"].as_str() == Some(bot) => Some(AskEvent::BotJoined { channel: s("channel"), channel_type: e["channel_type"].as_str().map(str::to_string) }),
        "channel_created" => Some(AskEvent::ChannelCreated { channel: e["channel"]["id"].as_str().unwrap_or_default().into(), name: e["channel"]["name"].as_str().map(str::to_string) }),
        "channel_unarchive" => Some(AskEvent::ChannelCreated { channel: s("channel"), name: None }),
        "app_home_opened" if e["tab"].as_str().unwrap_or("home") == "home" => Some(AskEvent::HomeOpened { user: s("user") }),
        "message" => {
            let channel = s("channel");
            let ts = s("ts");
            let thread = e["thread_ts"].as_str().filter(|t| *t != ts);
            let user = s("user");
            let from_us = !bot.is_empty() && user == bot || e["bot_id"].is_string() && e["bot_profile"]["user_id"].as_str() == Some(bot) && !bot.is_empty();
            if from_us || !matches!(e["subtype"].as_str(), None | Some("thread_broadcast" | "file_share" | "bot_message")) {
                return None;
            }
            let text = s("text");
            if !bot.is_empty() && text.contains(&format!("<@{bot}>")) {
                return None; // the mention handles it
            }
            // A reply to the guided flow, by the person it is waiting on.
            if let Some(root) = thread {
                let waiting: bool = c
                    .query_row("SELECT COUNT(*) FROM slack_ask_drafts WHERE workspace_id = ?1 AND channel = ?2 AND thread_ts = ?3 AND user_id = ?4", params![workspace, channel, root, user], |r| r.get::<_, i64>(0))
                    .map(|n| n > 0)
                    .unwrap_or(false);
                if waiting {
                    return Some(AskEvent::Message { event: e.clone() });
                }
                // Files shared in an Ask's synced thread become a comment with the files.
                let ask_thread: bool = c
                    .query_row("SELECT COUNT(*) FROM slack_ask_threads WHERE workspace_id = ?1 AND channel = ?2 AND thread_ts = ?3", params![workspace, channel, root], |r| r.get::<_, i64>(0))
                    .map(|n| n > 0)
                    .unwrap_or(false);
                if ask_thread && e["files"].as_array().is_some_and(|f| !f.is_empty()) {
                    return Some(AskEvent::Message { event: e.clone() });
                }
                return None;
            }
            if !asks_on(c) {
                return None;
            }
            let bot_post = e["bot_id"].is_string() || e["subtype"] == "bot_message";
            let kind = Conversation::from_event(e["channel_type"].as_str(), &channel);
            if kind == Some(Conversation::Direct) {
                return (!bot_post).then(|| AskEvent::Message { event: e.clone() });
            }
            // A legacy Asks channel (chat_asks) keeps its own behaviour.
            let legacy: i64 = c.query_row("SELECT COUNT(*) FROM chat_asks WHERE provider = 'slack' AND channel_id = ?1", [&channel], |r| r.get(0)).unwrap_or(0);
            if legacy > 0 {
                return None;
            }
            if starts_with_any(&text, TICKET_PREFIX).is_some() {
                return Some(AskEvent::Message { event: e.clone() });
            }
            // Every new message in a channel set to auto-create (checked again when filing).
            let auto: i64 = c
                .query_row("SELECT COUNT(*) FROM intake_channels WHERE kind = 'slack' AND external_ref = ?1 AND auto_create = 1 AND id != ?2", params![channel, PUBLIC_CHANNEL_ID], |r| r.get(0))
                .unwrap_or(0);
            (auto > 0 && !bot_post).then(|| AskEvent::Message { event: e.clone() })
        }
        _ => None,
    }
}

/// Whether a mention is the guided Ask flow's: the verb `ask`, or any mention that isn't one of
/// the issue bot's verbs in an Asks channel with the agent on.
pub fn claims_mention(c: &Connection, channel: &str, channel_type: Option<&str>, text: &str) -> bool {
    let verb = text.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    if !asks_on(c) {
        return false;
    }
    if verb == "ask" {
        return true;
    }
    if matches!(verb.as_str(), "" | "help" | "file" | "create" | "new" | "link") || !options(c).agent {
        return false;
    }
    let kind = Conversation::from_event(channel_type, channel).unwrap_or(Conversation::Public);
    let private_known: Option<bool> = c.query_row("SELECT is_private FROM slack_ask_channels WHERE channel_id = ?1", [channel], |r| r.get(0)).optional().ok().flatten();
    let kind = match (kind, private_known) {
        (Conversation::Public, Some(true)) => Conversation::Private,
        (k, _) => k,
    };
    resolve(c, channel, kind).is_some()
}

/// Handle an Asks event (in the background, after Slack got its answer).
pub async fn handle(slack: &Slack, cx: &Ctx, event: AskEvent) {
    let workspace = slack.install.workspace_id.clone();
    let allowed = cx.store.with_conn(|c| workspace_allowed(c, &workspace));
    match event {
        AskEvent::BotJoined { channel, channel_type } => {
            // Learn the channel from Slack (name, private, shared); else from the event.
            let kind = match slack.call_form("conversations.info", &[("channel", &channel)]).await {
                Ok(out) => {
                    let ch = &out["channel"];
                    let private = ch["is_private"] == true;
                    cx.store.with_conn(|c| remember(c, &workspace, &channel, ch["name"].as_str(), Some(private), Some(ch["is_ext_shared"] == true || ch["is_shared"] == true), true));
                    if private { Conversation::Private } else { Conversation::Public }
                }
                Err(_) => {
                    let private = channel_type.as_deref() == Some("G") || channel.starts_with('G');
                    cx.store.with_conn(|c| remember(c, &workspace, &channel, None, Some(private), None, true));
                    if private { Conversation::Private } else { Conversation::Public }
                }
            };
            if !allowed || !cx.store.with_conn(asks_on) {
                return;
            }
            if cx.store.with_conn(|c| resolve(c, &channel, kind)).is_some() {
                let _ = slack.post(&channel, None, "Hi! I file requests from this channel as Asks. React to a message with :ticket:, start a message with :ticket:, use More actions › Create Ask, or type `/ask`.", None).await;
            }
        }
        AskEvent::ChannelCreated { channel, name } => {
            let (opts, public_emoji, connected) = cx.store.with_conn(|c| (options(c), channel_options(c, PUBLIC_CHANNEL_ID).emoji, resolve(c, &channel, Conversation::Public).is_some()));
            if !(opts.auto_join && public_emoji && connected && allowed && cx.store.with_conn(asks_on)) {
                return;
            }
            match slack.call_form("conversations.join", &[("channel", &channel)]).await {
                Ok(_) => cx.store.with_conn(|c| remember(c, &workspace, &channel, name.as_deref(), Some(false), None, true)),
                Err(e) => tracing::warn!("couldn't join {channel}: {e}"),
            }
        }
        AskEvent::HomeOpened { user } => publish_home(slack, cx, &user).await,
        _ if !allowed => {}
        AskEvent::Reaction { user, channel, ts, item_user, .. } => {
            if let Err(e) = on_reaction(slack, cx, &user, &channel, &ts, item_user.as_deref()).await {
                tracing::warn!("ticket reaction failed: {e}");
            }
        }
        AskEvent::Message { event } => {
            if let Err(e) = on_message(slack, cx, &event).await {
                tracing::warn!("Asks message failed: {e}");
                let _ = slack.post_private(event["channel"].as_str().unwrap_or_default(), event["user"].as_str().unwrap_or_default(), &format!("Tangent couldn't do that: {e}")).await;
            }
        }
        AskEvent::Mention { event, text } => {
            if let Err(e) = on_mention(slack, cx, &event, &text).await {
                tracing::warn!("Asks mention failed: {e}");
            }
        }
    }
}

/// Read one message (top level or in a thread).
pub(super) async fn fetch_message(slack: &Slack, channel: &str, ts: &str) -> Option<Json> {
    if let Ok(out) = slack.call_form("conversations.history", &[("channel", channel), ("latest", ts), ("oldest", ts), ("inclusive", "true"), ("limit", "1")]).await
        && let Some(m) = out["messages"].as_array().and_then(|m| m.iter().find(|m| m["ts"].as_str() == Some(ts)))
    {
        return Some(m.clone());
    }
    let out = slack.call_form("conversations.replies", &[("channel", channel), ("ts", ts), ("inclusive", "true"), ("limit", "1")]).await.ok()?;
    out["messages"].as_array().and_then(|m| m.iter().find(|m| m["ts"].as_str() == Some(ts))).cloned()
}

async fn on_reaction(slack: &Slack, cx: &Ctx, reactor: &str, channel: &str, ts: &str, item_user: Option<&str>) -> anyhow::Result<()> {
    if !cx.store.with_conn(asks_on) {
        return Ok(());
    }
    let kind = conversation(slack, channel, None).await;
    let Some(intake) = cx.store.with_conn(|c| resolve(c, channel, kind)) else { return Ok(()) };
    if !cx.store.with_conn(|c| channel_options(c, &intake.id)).emoji {
        return Ok(());
    }
    let message = fetch_message(slack, channel, ts).await.unwrap_or_else(|| json!({ "ts": ts, "user": item_user, "text": "" }));
    let author = message["user"].as_str().or(item_user).unwrap_or(reactor).to_string();
    let asker = asker(slack, &author, &message).await;
    let text = slack.to_markdown(message["text"].as_str().unwrap_or_default());
    let thread = message["thread_ts"].as_str().unwrap_or(ts).to_string();
    let template = cx.store.with_conn(|c| auto_template(c, &intake, &text));
    let filed = file(slack, cx, Filing { intake: intake.id.clone(), channel: channel.into(), thread_ts: thread, message_ts: ts.into(), asker, text, template, auto: true, ..Default::default() }).await;
    tell(slack, channel, reactor, &filed, false).await;
    Ok(())
}

async fn on_message(slack: &Slack, cx: &Ctx, e: &Json) -> anyhow::Result<()> {
    let workspace = slack.install.workspace_id.clone();
    let channel = e["channel"].as_str().unwrap_or_default().to_string();
    let ts = e["ts"].as_str().unwrap_or_default().to_string();
    let user = e["user"].as_str().unwrap_or_default().to_string();
    let raw = e["text"].as_str().unwrap_or_default().to_string();
    if let Some(root) = e["thread_ts"].as_str().filter(|t| *t != ts) {
        let draft: Option<String> = cx.store.with_conn(|c| {
            c.query_row("SELECT id FROM slack_ask_drafts WHERE workspace_id = ?1 AND channel = ?2 AND thread_ts = ?3 AND user_id = ?4", params![workspace, channel, root, user], |r| r.get(0)).optional().ok().flatten()
        });
        if let Some(d) = draft {
            return answer_draft(slack, cx, &d, e).await;
        }
        return share_files(slack, cx, e, root).await;
    }
    let kind = conversation(slack, &channel, Conversation::from_event(e["channel_type"].as_str(), &channel)).await;
    let Some(intake) = cx.store.with_conn(|c| resolve(c, &channel, kind)) else {
        if kind == Conversation::Direct {
            slack.post(&channel, Some(&ts), "Private Asks aren't set up yet: an admin connects a private team to Private Asks in Tangent's settings.", None).await?;
        }
        return Ok(());
    };
    let asker = asker(slack, &user, e).await;
    if let Some(cut) = starts_with_any(&raw, TICKET_PREFIX) {
        // 🎫 at the start of a message (bot posts too): the emoji path, with its switch.
        if !cx.store.with_conn(|c| channel_options(c, &intake.id)).emoji {
            return Ok(());
        }
        let text = slack.to_markdown(raw[cut..].trim());
        let template = cx.store.with_conn(|c| auto_template(c, &intake, &text));
        let filed = file(slack, cx, Filing { intake: intake.id, channel: channel.clone(), thread_ts: ts.clone(), message_ts: ts, asker, text, template, auto: true, ..Default::default() }).await;
        tell(slack, &channel, &user, &filed, false).await;
        return Ok(());
    }
    if kind == Conversation::Direct {
        // A direct message: a Private Ask, through the guided flow.
        let text = slack.to_markdown(&raw);
        return start_flow(slack, cx, FlowStart { intake, channel: channel.clone(), thread_ts: ts.clone(), message_ts: ts, asker, text, template: None, title: None, customer: None, fields: Map::new() }).await;
    }
    // Every new message in an auto-create channel: public channels only, 📢/📣 opts out.
    if kind != Conversation::Public || starts_with_any(&raw, OPT_OUT_PREFIX).is_some() || !intake.auto_create {
        return Ok(());
    }
    let text = slack.to_markdown(&raw);
    let template = cx.store.with_conn(|c| auto_template(c, &intake, &text));
    let filed = file(slack, cx, Filing { intake: intake.id, channel: channel.clone(), thread_ts: ts.clone(), message_ts: ts, asker, text, template, auto: true, trigger: Some("message".into()), ..Default::default() }).await;
    tell(slack, &channel, &user, &filed, true).await;
    Ok(())
}

async fn on_mention(slack: &Slack, cx: &Ctx, e: &Json, text: &str) -> anyhow::Result<()> {
    let channel = e["channel"].as_str().unwrap_or_default().to_string();
    let ts = e["ts"].as_str().unwrap_or_default().to_string();
    let user = e["user"].as_str().unwrap_or_default().to_string();
    let root = e["thread_ts"].as_str().unwrap_or(&ts).to_string();
    let kind = conversation(slack, &channel, Conversation::from_event(e["channel_type"].as_str(), &channel)).await;
    let Some(intake) = cx.store.with_conn(|c| resolve(c, &channel, kind)) else {
        slack.post(&channel, Some(&root), "This channel isn't set up for Asks yet. An admin can connect teams to it in Tangent's settings.", None).await?;
        return Ok(());
    };
    let body = text.trim();
    let body = body.strip_prefix("ask").or_else(|| body.strip_prefix("Ask")).map(str::trim).unwrap_or(body).to_string();
    // The thread is context: a mention in a thread is about the thread's first message.
    let mut context = slack.to_markdown(&body);
    let mut message_ts = ts.clone();
    if root != ts
        && let Some(first) = fetch_message(slack, &channel, &root).await
    {
        let first_text = slack.to_markdown(first["text"].as_str().unwrap_or_default());
        context = if context.is_empty() { first_text } else { format!("{first_text}\n\n{context}") };
        message_ts = root.clone();
    }
    if context.trim().is_empty() {
        slack.post(&channel, Some(&root), "Tell me what you need, such as `@Tangent my laptop won't start`.", None).await?;
        return Ok(());
    }
    let asker = asker(slack, &user, e).await;
    start_flow(slack, cx, FlowStart { intake, channel, thread_ts: root, message_ts, asker, text: context, template: None, title: None, customer: None, fields: Map::new() }).await
}

// ---- files both ways (ASK-17) ------------------------------------------------------------------------

/// Files shared in an Ask's thread: downloaded into Tangent and added to the issue as a comment.
async fn share_files(slack: &Slack, cx: &Ctx, e: &Json, root: &str) -> anyhow::Result<()> {
    let channel = e["channel"].as_str().unwrap_or_default();
    let ts = e["ts"].as_str().unwrap_or_default();
    let issue: Option<String> = cx.store.with_conn(|c| {
        c.query_row("SELECT issue_id FROM slack_ask_threads WHERE workspace_id = ?1 AND channel = ?2 AND thread_ts = ?3", params![slack.install.workspace_id, channel, root], |r| r.get(0)).optional().ok().flatten()
    });
    let Some(issue) = issue else { return Ok(()) };
    let comment = uuid::Uuid::new_v4().to_string();
    let fresh = cx.store.with_conn(|c| c.execute("INSERT OR IGNORE INTO chat_messages (provider, channel, ts, comment_id) VALUES ('slack', ?1, ?2, ?3)", params![channel, ts, comment]))?;
    if fresh == 0 {
        return Ok(());
    }
    let mut parts: Vec<String> = vec![];
    let text = slack.to_markdown(e["text"].as_str().unwrap_or_default());
    if !text.trim().is_empty() {
        parts.push(text);
    }
    for f in e["files"].as_array().into_iter().flatten() {
        let name = f["name"].as_str().or(f["title"].as_str()).unwrap_or("file").to_string();
        let mime = f["mimetype"].as_str().unwrap_or("application/octet-stream").to_string();
        let url = f["url_private_download"].as_str().or(f["url_private"].as_str()).unwrap_or_default().to_string();
        let saved = match slack.fetch(&url).await {
            Ok(bytes) => crate::files::save(&cx.store, &bytes, &mime, &name, Some(SLACK_USER_ID)).ok(),
            Err(e) => {
                tracing::warn!("couldn't download a Slack file: {e}");
                None
            }
        };
        let image = mime.starts_with("image/");
        parts.push(match saved {
            Some(row) => format!("{}[{}]({})", if image { "!" } else { "" }, name.replace(['[', ']'], ""), row["url"].as_str().unwrap_or_default()),
            None => format!("[{}]({})", name.replace(['[', ']'], ""), f["permalink"].as_str().unwrap_or(&url)),
        });
    }
    let who_user = e["user"].as_str().unwrap_or_default();
    let actor = cx.store.with_conn(|c| linked(c, &slack.install.workspace_id, who_user));
    cx.store.ensure_system_user(SLACK_USER_ID, "Slack", "#4A154B")?;
    let m = Mutation { mutation_id: None, entity: "comments".into(), id: comment.clone(), kind: "create".into(), data: json!({ "issue_id": issue, "body": parts.join("\n\n") }).as_object().cloned().unwrap_or_default() };
    if let Err(err) = cx.store.mutate_connector(actor.as_deref().unwrap_or(SLACK_USER_ID), CLIENT_ID, &[m]) {
        let _ = cx.store.with_conn(|c| c.execute("DELETE FROM chat_messages WHERE provider = 'slack' AND channel = ?1 AND ts = ?2", params![channel, ts]));
        anyhow::bail!(err.message);
    }
    if actor.is_none() {
        let a = asker(slack, who_user, e).await;
        actions::set_created_as(&cx.store, &crate::schema::COMMENTS, &comment, &json!({ "name": a.name }))?;
    }
    Ok(())
}

/// Files in a Tangent comment (`/api/files/<id>` links) for an Ask's thread.
fn comment_files(body: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = body;
    while let Some(i) = rest.find("/api/files/") {
        let tail = &rest[i + "/api/files/".len()..];
        let id: String = tail.chars().take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '-').collect();
        if !id.is_empty() && !out.contains(&id) {
            out.push(id.clone());
        }
        rest = &tail[id.len()..];
    }
    out
}

/// Upload a Tangent file into a Slack thread (Slack's external upload: get a URL, send the
/// bytes, complete it in the thread).
async fn upload_file(slack: &Slack, store: &crate::Store, file_id: &str, channel: &str, thread: &str) -> anyhow::Result<()> {
    let row: Option<(String, String, i64)> = store.with_conn(|c| c.query_row("SELECT sha256, filename, size FROM files WHERE id = ?1", [file_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional())?;
    let Some((sha, name, size)) = row else { anyhow::bail!("no such file") };
    let bytes = crate::files::read_blob(store, &sha).ok_or_else(|| anyhow::anyhow!("the file's bytes are missing"))?;
    let size_s = size.to_string();
    let got = slack.call_form("files.getUploadURLExternal", &[("filename", &name), ("length", &size_s)]).await?;
    let (Some(url), Some(id)) = (got["upload_url"].as_str(), got["file_id"].as_str()) else { anyhow::bail!("Slack gave no upload address") };
    slack.put_bytes(url, bytes).await?;
    slack.call("files.completeUploadExternal", json!({ "files": [{ "id": id, "title": name }], "channel_id": channel, "thread_ts": thread })).await?;
    Ok(())
}

// ---- the guided flow (ASK-06) --------------------------------------------------------------------------

pub struct FlowStart {
    pub intake: core::Channel,
    pub channel: String,
    pub thread_ts: String,
    pub message_ts: String,
    pub asker: Asker,
    pub text: String,
    pub template: Option<String>,
    pub title: Option<String>,
    pub customer: Option<String>,
    pub fields: Map<String, Json>,
}

/// The inputs a requester answers in chat (not instructions).
fn askable(template: &Json) -> Vec<Json> {
    template["form"].as_array().into_iter().flatten().filter(|f| f["type"].as_str() != Some("instructions")).cloned().collect()
}

/// Required inputs without an answer yet, by id.
fn missing_inputs(template: &Json, fields: &Map<String, Json>) -> Vec<String> {
    askable(template)
        .iter()
        .filter(|f| f["required"] == true)
        .filter(|f| {
            let id = f["id"].as_str().unwrap_or_default();
            match fields.get(id) {
                None | Some(Json::Null) => true,
                Some(Json::String(s)) => s.trim().is_empty(),
                Some(Json::Array(a)) => a.is_empty(),
                _ => false,
            }
        })
        .filter_map(|f| f["id"].as_str().map(str::to_string))
        .collect()
}

/// The question for one input.
fn question(template: &Json, input_id: &str, first: bool) -> String {
    let f = askable(template).into_iter().find(|f| f["id"].as_str() == Some(input_id)).unwrap_or(Json::Null);
    let label = f["label"].as_str().unwrap_or(input_id);
    let hint = match f["type"].as_str().unwrap_or_default() {
        "dropdown" => format!(" Reply with one of: {}.", f["options"].as_array().into_iter().flatten().filter_map(Json::as_str).collect::<Vec<_>>().join(", ")),
        "checkboxes" => format!(" Reply with one or more of, separated by commas: {}.", f["options"].as_array().into_iter().flatten().filter_map(Json::as_str).collect::<Vec<_>>().join(", ")),
        "date" => " Reply with a date like 2026-12-31.".into(),
        "upload" => " Reply with the file attached, or a link to it.".into(),
        _ => String::new(),
    };
    let name = template["name"].as_str().unwrap_or("this request");
    let lead = if first { format!("To file this as *{name}*, I need a few more details. ") } else { String::new() };
    format!("{lead}What's the *{label}*?{hint} (Reply `cancel` to stop.)")
}

/// Read an answer for one input; `Err` says what was wrong.
fn parse_answer(input: &Json, text: &str, file_links: &[String]) -> Result<Json, String> {
    let t = text.trim();
    let options: Vec<&str> = input["options"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
    let pick = |s: &str| -> Option<String> {
        let s = s.trim();
        if let Ok(n) = s.parse::<usize>()
            && n >= 1
            && n <= options.len()
        {
            return Some(options[n - 1].to_string());
        }
        options.iter().find(|o| o.eq_ignore_ascii_case(s)).map(|o| o.to_string())
    };
    match input["type"].as_str().unwrap_or_default() {
        "dropdown" => pick(t).map(Json::String).ok_or_else(|| format!("Pick one of: {}.", options.join(", "))),
        "checkboxes" => {
            let picked: Option<Vec<String>> = t.split(',').filter(|s| !s.trim().is_empty()).map(pick).collect();
            match picked {
                Some(p) if !p.is_empty() => Ok(json!(p)),
                _ => Err(format!("Pick from: {}.", options.join(", "))),
            }
        }
        "date" if crate::time::is_date(t) => Ok(json!(t)),
        "date" => Err("Send the date like 2026-12-31.".into()),
        "upload" if !file_links.is_empty() => Ok(json!(file_links)),
        "upload" if t.starts_with("http://") || t.starts_with("https://") => Ok(json!([t.trim_matches(|c| c == '<' || c == '>')])),
        "upload" => Err("Attach the file to your reply, or send a link to it.".into()),
        _ if t.is_empty() => Err("Send a short answer.".into()),
        _ => Ok(json!(t)),
    }
}

/// Pick a template, then file at once or ask for what's missing in the thread.
pub async fn start_flow(slack: &Slack, cx: &Ctx, s: FlowStart) -> anyhow::Result<()> {
    let templates = cx.store.with_conn(|c| enabled_templates(c, &s.intake));
    // The best match from the conversation (the default template is for automatic Asks only).
    let template: Option<Json> = match &s.template {
        Some(id) => templates.iter().find(|t| t["id"].as_str() == Some(id.as_str())).cloned(),
        None => best_template(&templates, &s.text).cloned().or_else(|| if s.intake.allow_no_template { None } else { templates.first().cloned() }),
    };
    let missing = template.as_ref().map(|t| missing_inputs(t, &s.fields)).unwrap_or_default();
    if missing.is_empty() {
        let filed = file(
            slack,
            cx,
            Filing {
                intake: s.intake.id.clone(),
                channel: s.channel.clone(),
                thread_ts: s.thread_ts,
                message_ts: s.message_ts,
                asker: s.asker.clone(),
                text: s.text,
                title: s.title,
                template: template.as_ref().and_then(|t| t["id"].as_str().map(str::to_string)),
                fields: s.fields,
                customer: s.customer,
                ..Default::default()
            },
        )
        .await;
        tell(slack, &s.channel, &s.asker.id, &filed, false).await;
        return Ok(());
    }
    let t = template.expect("missing inputs come from a template");
    let id = uuid::Uuid::new_v4().to_string();
    let now = crate::store::now();
    cx.store.with_conn(|c| {
        c.execute(
            "INSERT INTO slack_ask_drafts (id, workspace_id, channel, thread_ts, message_ts, user_id, intake_channel_id, template_id, title, description, fields, pending, customer_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(workspace_id, channel, thread_ts) DO UPDATE SET template_id = excluded.template_id, fields = excluded.fields, pending = excluded.pending, user_id = excluded.user_id",
            params![
                id,
                slack.install.workspace_id,
                s.channel,
                s.thread_ts,
                s.message_ts,
                s.asker.id,
                s.intake.id,
                t["id"].as_str(),
                s.title,
                s.text,
                Json::Object(s.fields.clone()).to_string(),
                json!(missing).to_string(),
                s.customer,
                now
            ],
        )
    })?;
    slack.post(&s.channel, Some(&s.thread_ts), &question(&t, &missing[0], true), None).await?;
    Ok(())
}

async fn answer_draft(slack: &Slack, cx: &Ctx, draft: &str, e: &Json) -> anyhow::Result<()> {
    type Row = (String, String, String, String, String, Option<String>, Option<String>, Option<String>, String, String, Option<String>);
    let row: Option<Row> = cx.store.with_conn(|c| {
        c.query_row(
            "SELECT channel, thread_ts, message_ts, user_id, intake_channel_id, template_id, title, description, fields, pending, customer_id FROM slack_ask_drafts WHERE id = ?1",
            [draft],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?)),
        )
        .optional()
    })?;
    let Some((channel, thread, message_ts, user, intake_id, template_id, title, description, fields, pending, customer)) = row else { return Ok(()) };
    let text = slack.to_markdown(e["text"].as_str().unwrap_or_default());
    if text.trim().eq_ignore_ascii_case("cancel") {
        cx.store.with_conn(|c| c.execute("DELETE FROM slack_ask_drafts WHERE id = ?1", [draft]))?;
        slack.post(&channel, Some(&thread), "Okay, no Ask was created.", None).await?;
        return Ok(());
    }
    let template = template_id.as_deref().and_then(|t| cx.store.with_conn(|c| crate::store::read_row(c, &crate::schema::TEMPLATES, t).ok().flatten()));
    let Some(template) = template else {
        cx.store.with_conn(|c| c.execute("DELETE FROM slack_ask_drafts WHERE id = ?1", [draft]))?;
        return Ok(());
    };
    let mut fields: Map<String, Json> = serde_json::from_str(&fields).unwrap_or_default();
    let pending: Vec<String> = serde_json::from_str(&pending).unwrap_or_default();
    let Some(current) = pending.first().cloned() else { return Ok(()) };
    let input = askable(&template).into_iter().find(|f| f["id"].as_str() == Some(current.as_str())).unwrap_or(Json::Null);
    let links: Vec<String> = e["files"].as_array().into_iter().flatten().filter_map(|f| f["permalink"].as_str().or(f["url_private"].as_str()).map(str::to_string)).collect();
    match parse_answer(&input, &text, &links) {
        Err(why) => {
            slack.post(&channel, Some(&thread), &format!("{why} {}", question(&template, &current, false)), None).await?;
            return Ok(());
        }
        Ok(v) => {
            fields.insert(current.clone(), v);
        }
    }
    let still = missing_inputs(&template, &fields);
    if let Some(next) = still.first() {
        cx.store.with_conn(|c| c.execute("UPDATE slack_ask_drafts SET fields = ?2, pending = ?3 WHERE id = ?1", params![draft, Json::Object(fields.clone()).to_string(), json!(still).to_string()]))?;
        slack.post(&channel, Some(&thread), &question(&template, next, false), None).await?;
        return Ok(());
    }
    cx.store.with_conn(|c| c.execute("DELETE FROM slack_ask_drafts WHERE id = ?1", [draft]))?;
    let Some(intake) = cx.store.with_conn(|c| core::channel(c, &intake_id).ok().flatten()) else { return Ok(()) };
    let asker = asker(slack, &user, &json!({})).await;
    let filed = file(
        slack,
        cx,
        Filing {
            intake: intake.id,
            channel: channel.clone(),
            thread_ts: thread,
            message_ts,
            asker,
            text: description.unwrap_or_default(),
            title,
            template: template_id,
            fields,
            customer,
            ..Default::default()
        },
    )
    .await;
    tell(slack, &channel, &user, &filed, false).await;
    Ok(())
}

// ---- forms: message action, slash command, home (ASK-16, ASK-05) --------------------------------------

/// Whether the customer picker shows for this person (ASK-05). Slack Connect participants never
/// see it.
pub fn customer_picker_visible(visibility: &str, linked: bool, a: &Asker, template_has_customer: bool) -> bool {
    if a.external || a.bot {
        return false;
    }
    match visibility {
        "slack_members" => linked || !a.guest,
        "members_and_guests_template" => linked || !a.guest || template_has_customer,
        _ => linked,
    }
}

pub(super) fn customers_list(c: &Connection) -> Vec<(String, String)> {
    if !crate::customers::settings(c).map(|s| s.enabled).unwrap_or(false) {
        return vec![];
    }
    c.prepare("SELECT id, name FROM customers ORDER BY name LIMIT 99")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default()
}

fn field(id: &str, label: &str, kind: FieldKind, optional: bool) -> Field {
    super::slack::field(id, label, kind, optional)
}

/// The "Create Ask" form for an intake channel.
fn ask_form(c: &Connection, intake: &core::Channel, text: &str, metadata: Json, linked: bool, a: &Asker) -> Form {
    let templates = enabled_templates(c, intake);
    let best = best_template(&templates, text).and_then(|t| t["id"].as_str().map(str::to_string));
    let mut choices: Vec<(String, String)> = vec![];
    if intake.allow_no_template {
        choices.push(("none".into(), "No template".into()));
    }
    choices.extend(templates.iter().filter_map(|t| Some((t["id"].as_str()?.to_string(), t["name"].as_str().unwrap_or("Template").to_string()))));
    let initial = best.or_else(|| choices.first().map(|o| o.0.clone()));
    let mut fields = vec![];
    if !choices.is_empty() {
        fields.push(field("template", "Template", FieldKind::Select { options: choices, initial }, false));
    }
    fields.push(field("title", "Title", FieldKind::Text { initial: if text.is_empty() { String::new() } else { title_from(text) }, multiline: false }, false));
    fields.push(field("details", "Details", FieldKind::Text { initial: text.to_string(), multiline: true }, true));
    let opts = options(c);
    let has_customer_input = templates.iter().any(|t| t["form"].as_array().into_iter().flatten().any(|f| f["maps_to"] == "customer"));
    let customers = customers_list(c);
    if !customers.is_empty() && customer_picker_visible(&opts.customer_visibility, linked, a, has_customer_input) {
        let mut list = vec![("none".to_string(), "No customer".to_string())];
        let initial = if crate::customers::settings(c).is_ok_and(|s| s.automatic("slack_asks")) {
            let default = channel_options(c, &intake.id).customer_id;
            let label = customers.iter().find(|(id, _)| Some(id) == default.as_ref())
                .map(|(_, name)| format!("Automatic · {name}")).unwrap_or_else(|| "Automatic".into());
            list.insert(0, ("auto".to_string(), label));
            "auto".to_string()
        } else {
            "none".to_string()
        };
        list.extend(customers.into_iter().take(100 - list.len()));
        fields.push(field("customer", "Customer", FieldKind::Select { options: list, initial: Some(initial) }, true));
    }
    Form { callback: "create_ask".into(), title: "Create Ask".into(), submit: "Create".into(), metadata, fields }
}

/// The message action "Create Ask" and `/ask`: open the form.
pub async fn open_form(slack: &Slack, cx: &Ctx, trigger: &str, channel: &str, ts: &str, thread_ts: Option<&str>, user: &str, text: &str, from_command: bool) -> anyhow::Result<()> {
    let workspace = slack.install.workspace_id.clone();
    let (on, allowed) = cx.store.with_conn(|c| (asks_on(c), workspace_allowed(c, &workspace)));
    if !on || !allowed {
        return slack.post_private(channel, user, "Asks aren't available in this Slack workspace.").await;
    }
    let kind = conversation(slack, channel, None).await;
    let Some(intake) = cx.store.with_conn(|c| resolve(c, channel, kind)) else {
        return slack.post_private(channel, user, "This channel isn't set up for Asks yet. An admin can connect teams to it in Tangent's settings.").await;
    };
    let a = asker(slack, user, &json!({})).await;
    if a.external {
        // People from another organization in a shared channel file with 🎫 or a mention.
        return slack.post_private(channel, user, "People outside this Slack workspace can file an Ask by reacting with :ticket: or mentioning the bot.").await;
    }
    let is_linked = cx.store.with_conn(|c| linked(c, &workspace, user)).is_some();
    let body = slack.to_markdown(text);
    let metadata = json!({ "channel": channel, "ts": ts, "thread_ts": thread_ts.unwrap_or(ts), "intake": intake.id, "command": from_command });
    let form = cx.store.with_conn(|c| ask_form(c, &intake, &body, metadata, is_linked, &a));
    slack.open_form(trigger, &form).await.map(|_| ())
}

/// Field errors on the submitted Ask form (the immediate answer).
pub fn check_form(values: &HashMap<String, String>) -> Vec<(String, String)> {
    if values.get("title").map(|s| s.trim()).unwrap_or_default().is_empty() {
        return vec![("title".into(), "Give the Ask a title".into())];
    }
    vec![]
}

/// The Ask form was submitted: file it (through the guided flow when required inputs remain).
pub async fn submitted(slack: &Slack, cx: &Ctx, user: &str, values: &HashMap<String, String>, meta: &Json) -> anyhow::Result<()> {
    let mut channel = meta["channel"].as_str().unwrap_or_default().to_string();
    let intake_id = meta["intake"].as_str().unwrap_or_default();
    let Some(intake) = cx.store.with_conn(|c| core::channel(c, intake_id).ok().flatten()) else { return Ok(()) };
    let title = values.get("title").map(|s| s.trim().to_string()).unwrap_or_default();
    let details = values.get("details").cloned().unwrap_or_default();
    let a = asker(slack, user, &json!({})).await;
    let (mut ts, mut thread) = (meta["ts"].as_str().unwrap_or_default().to_string(), meta["thread_ts"].as_str().unwrap_or_default().to_string());
    if ts.is_empty() {
        // From `/ask` or the home: no message yet. Start one, and its thread is the Ask's.
        if channel.is_empty() || intake.is_private() && !channel.starts_with('D') {
            let out = slack.call_form("conversations.open", &[("users", user)]).await?;
            channel = out["channel"]["id"].as_str().unwrap_or_default().to_string();
        }
        let lead = if intake.is_private() { format!("Your private Ask: *{}*", slack_escape(&title)) } else { format!("<@{user}> asked: *{}*", slack_escape(&title)) };
        ts = slack.post(&channel, None, &lead, None).await?;
        thread = ts.clone();
    }
    let template = values.get("template").filter(|v| v.as_str() != "none" && !v.is_empty()).cloned();
    let customer = values.get("customer").filter(|v| v.as_str() != "auto" && !v.is_empty()).cloned();
    let text = if details.trim().is_empty() { title.clone() } else { details };
    start_flow(slack, cx, FlowStart { intake, channel, thread_ts: thread, message_ts: ts, asker: a, text, template, title: Some(title), customer, fields: Map::new() }).await
}

// ---- quick actions and the home (ASK-19, ASK-04, ASK-20) ----------------------------------------------

/// A button or menu on an Ask (status message, unfurl or home). Returns what to tell the person
/// privately when it was refused.
pub fn quick_action(c_store: &crate::Store, workspace: &str, user: &str, action: &str, ask_id: &str, value: &str) -> Result<(), String> {
    let (issue, requester, team, state_type): (String, Option<String>, String, Option<String>) = c_store
        .with_conn(|c| {
            c.query_row(
                "SELECT t.issue_id, t.requester, i.team_id, (SELECT type FROM workflow_states WHERE id = i.state_id) FROM slack_ask_threads t JOIN issues i ON i.id = t.issue_id WHERE t.ask_id = ?1",
                [ask_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
        })
        .map_err(|e| e.to_string())?
        .ok_or("That Ask no longer exists.")?;
    let person = c_store.with_conn(|c| linked(c, workspace, user));
    let opts = c_store.with_conn(options);
    let is_requester = requester.as_deref() == Some(user);
    let mut data = Map::new();
    let actor: String = match action {
        "ask_assign" => {
            let Some(p) = person.clone() else { return Err("Link your Slack account to Tangent (Settings › Integrations › Slack) to assign Asks to yourself.".into()) };
            data.insert("assignee_id".into(), json!(p));
            p
        }
        "ask_status" | "ask_priority" | "ask_close" => {
            if action == "ask_close" {
                // A requester closes their own Ask: canceled, in the team's first canceled status.
                // Nobody else can, linked or not (the team changes status with the status menu).
                if !is_requester {
                    return Err("Only the requester can close this Ask.".into());
                }
                if matches!(state_type.as_deref(), Some("completed" | "canceled")) {
                    return Ok(());
                }
                let canceled: Option<String> = c_store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'canceled' ORDER BY position LIMIT 1", [&team], |r| r.get(0)).optional()).map_err(|e| e.to_string())?;
                data.insert("state_id".into(), json!(canceled.ok_or("This team has no canceled status.")?));
            } else if action == "ask_status" {
                let ok: i64 = c_store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM workflow_states WHERE id = ?1 AND team_id = ?2", params![value, team], |r| r.get(0))).map_err(|e| e.to_string())?;
                if ok == 0 {
                    return Err("Pick one of this team's statuses.".into());
                }
                data.insert("state_id".into(), json!(value));
            } else {
                let p: i64 = value.parse().map_err(|_| "Pick a priority.".to_string())?;
                if !(0..=4).contains(&p) {
                    return Err("Pick a priority.".into());
                }
                data.insert("priority".into(), json!(p));
            }
            match (&person, action) {
                (Some(p), _) => p.clone(),
                (None, "ask_close") => SLACK_USER_ID.into(),
                (None, _) if opts.external_actions => SLACK_USER_ID.into(),
                (None, _) => return Err("Only people with a Tangent account can change this Ask's status or priority here.".into()),
            }
        }
        _ => return Ok(()),
    };
    if actor != SLACK_USER_ID && !c_store.with_conn(|c| crate::access::user_sees_issue(c, &actor, &issue).unwrap_or(false)) {
        return Err("You can't see this Ask in Tangent.".into());
    }
    c_store.ensure_system_user(SLACK_USER_ID, "Slack", "#4A154B").map_err(|e| e.to_string())?;
    c_store.mutate_connector(&actor, CLIENT_ID, &[Mutation { mutation_id: None, entity: "issues".into(), id: issue, kind: "update".into(), data }]).map_err(|e| e.message)?;
    Ok(())
}

/// A block action Slack sent: which Ask and what was picked.
pub fn parse_block_action(payload: &Json) -> Option<(String, String, String)> {
    let a = payload["actions"].as_array()?.first()?;
    let action = a["action_id"].as_str()?.to_string();
    let block = a["block_id"].as_str().unwrap_or_default();
    let ask = block.strip_prefix("ask:").map(str::to_string).or_else(|| a["value"].as_str().map(str::to_string))?;
    let value = a["selected_option"]["value"].as_str().or(a["value"].as_str()).unwrap_or_default().to_string();
    Some((action, ask, value))
}

/// After a block action (in the background): refresh the status message, the home, and do the
/// Slack side of "Mark urgent".
pub async fn after_action(slack: &Slack, cx: &Ctx, user: &str, action: &str, ask_id: &str, refused: Option<String>, from_home: bool, channel: Option<&str>) {
    if let Some(why) = refused {
        match channel.filter(|c| !c.is_empty()) {
            Some(ch) => {
                let _ = slack.post_private(ch, user, &why).await;
            }
            None => {
                let _ = slack.post(user, None, &why, None).await;
            }
        }
        return;
    }
    if action == "ask_urgent" {
        let row: Option<(String, String, String, Option<String>, bool)> = cx.store.with_conn(|c| {
            c.query_row("SELECT channel, message_ts, thread_ts, requester, urgent FROM slack_ask_threads WHERE ask_id = ?1", [ask_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).optional().ok().flatten()
        });
        if let Some((ch, msg, thread, requester, urgent)) = row {
            if requester.as_deref() != Some(user) {
                let _ = slack.post(user, None, "Only the requester can mark this Ask urgent.", None).await;
                return;
            }
            if !urgent {
                let _ = cx.store.with_conn(|c| c.execute("UPDATE slack_ask_threads SET urgent = 1 WHERE ask_id = ?1", [ask_id]));
                if let Err(e) = slack.call("reactions.add", json!({ "channel": ch, "timestamp": msg, "name": URGENT_REACTION })).await {
                    tracing::warn!("couldn't add the urgent reaction: {e}");
                }
                let _ = slack.post(&ch, Some(&thread), &format!(":{URGENT_REACTION}: <@{user}> marked this Ask as urgent."), None).await;
            }
        }
    }
    refresh_status(slack, cx, ask_id).await;
    if from_home {
        publish_home(slack, cx, user).await;
    }
}

/// The app home: the requester's active and closed Asks, with live status and assignee, a link
/// to each thread, Close and Mark urgent, and New Ask.
pub fn home_view(c: &Connection, base: &str, workspace: &str, user: &str) -> Json {
    let rows: Vec<(String, String, String, String, bool)> = c
        .prepare("SELECT ask_id, channel, message_ts, issue_id, urgent FROM slack_ask_threads WHERE workspace_id = ?1 AND requester = ?2 ORDER BY created_at DESC LIMIT 40")
        .and_then(|mut s| s.query_map(params![workspace, user], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default();
    let mut active: Vec<Json> = vec![];
    let mut closed: Vec<Json> = vec![];
    for (ask, channel, msg, _issue, urgent) in rows {
        let Some(v) = ask_view(c, &ask) else { continue };
        let title = v.issue["title"].as_str().unwrap_or_default();
        let assignee = v.assignee.clone().unwrap_or_else(|| "Unassigned".into());
        let thread = format!("https://slack.com/archives/{channel}/p{}", msg.replace('.', ""));
        let is_closed = matches!(v.state_type.as_str(), "completed" | "canceled");
        let line = format!(
            "*{}* {}{}\nStatus: *{}* · Assignee: {}",
            v.ident,
            slack_escape(title),
            if urgent { format!(" :{URGENT_REACTION}:") } else { String::new() },
            slack_escape(&v.state_name),
            slack_escape(&assignee)
        );
        let mut elements = vec![json!({ "type": "button", "action_id": "ask_open_thread", "text": { "type": "plain_text", "text": "Open thread" }, "url": thread, "value": ask })];
        if !is_closed {
            elements.push(json!({ "type": "button", "action_id": "ask_close", "text": { "type": "plain_text", "text": "Close" }, "value": ask }));
            if !urgent {
                elements.push(json!({ "type": "button", "action_id": "ask_urgent", "style": "danger", "text": { "type": "plain_text", "text": "Mark urgent" }, "value": ask }));
            }
        }
        let blocks = vec![json!({ "type": "section", "text": { "type": "mrkdwn", "text": line } }), json!({ "type": "actions", "block_id": format!("ask:{ask}"), "elements": elements })];
        if is_closed { closed.extend(blocks) } else { active.extend(blocks) }
    }
    let _ = base;
    let mut blocks = vec![
        json!({ "type": "header", "text": { "type": "plain_text", "text": "Your Asks" } }),
        json!({ "type": "actions", "elements": [{ "type": "button", "action_id": "ask_new", "style": "primary", "text": { "type": "plain_text", "text": "New Ask" }, "value": "new" }] }),
        json!({ "type": "section", "text": { "type": "mrkdwn", "text": "*Active*" } }),
    ];
    if active.is_empty() {
        blocks.push(json!({ "type": "context", "elements": [{ "type": "mrkdwn", "text": "No open Asks." }] }));
    }
    blocks.extend(active);
    blocks.push(json!({ "type": "divider" }));
    blocks.push(json!({ "type": "section", "text": { "type": "mrkdwn", "text": "*Closed*" } }));
    if closed.is_empty() {
        blocks.push(json!({ "type": "context", "elements": [{ "type": "mrkdwn", "text": "Nothing closed yet." }] }));
    }
    blocks.extend(closed);
    json!({ "type": "home", "blocks": blocks })
}

pub async fn publish_home(slack: &Slack, cx: &Ctx, user: &str) {
    let view = cx.store.with_conn(|c| home_view(c, &cx.public_url, &slack.install.workspace_id, user));
    if let Err(e) = slack.call("views.publish", json!({ "user_id": user, "view": view })).await {
        tracing::warn!("couldn't publish the Asks home: {e}");
    }
}

/// "New Ask" in the home: the form for Private Asks.
pub async fn open_home_form(slack: &Slack, cx: &Ctx, trigger: &str, user: &str) -> anyhow::Result<()> {
    let Some(intake) = cx.store.with_conn(|c| resolve(c, "", Conversation::Direct)) else {
        let _ = slack.post(user, None, "Private Asks aren't set up yet: an admin connects a private team to Private Asks in Tangent's settings.", None).await;
        return Ok(());
    };
    let a = asker(slack, user, &json!({})).await;
    let is_linked = cx.store.with_conn(|c| linked(c, &slack.install.workspace_id, user)).is_some();
    let form = cx.store.with_conn(|c| ask_form(c, &intake, "", json!({ "channel": "", "ts": "", "thread_ts": "", "intake": intake.id, "command": true }), is_linked, &a));
    slack.open_form(trigger, &form).await.map(|_| ())
}

// ---- the poster: status changes, pings, files (ASK-17, ASK-18) -----------------------------------------

/// One thing to send to Slack for an Ask.
#[derive(Clone, Debug, PartialEq)]
pub enum AskPost {
    /// Refresh the status message.
    Refresh { workspace: String, ask_id: String },
    /// A thread message (a ping).
    Ping { workspace: String, channel: String, thread: String, text: String },
    /// Upload a Tangent file into the thread, if the comment's author may fetch it.
    Upload { workspace: String, channel: String, thread: String, file_id: String, author: String, comment: String },
}

/// Whether a synced thread belongs to an Ask (its close-out is the Ask's ping instead).
pub fn owns_thread(c: &Connection, channel: &str, thread_ts: &str) -> bool {
    c.query_row("SELECT COUNT(*) FROM slack_ask_threads WHERE channel = ?1 AND thread_ts = ?2", params![channel, thread_ts], |r| r.get::<_, i64>(0)).map(|n| n > 0).unwrap_or(false)
}

/// What an op means for Slack Asks.
pub fn plan(c: &Connection, base: &str, op: &crate::store::Op) -> Vec<AskPost> {
    let mut out = vec![];
    let Some(row) = op.data.as_ref() else { return out };
    match op.entity.as_str() {
        "issues" => {
            let threads: Vec<(String, String, String, String, Option<String>, Option<String>, Option<String>, Option<String>)> = c
                .prepare("SELECT ask_id, workspace_id, channel, thread_ts, requester, intake_channel_id, last_state, last_assignee FROM slack_ask_threads WHERE issue_id = ?1")
                .and_then(|mut s| s.query_map([&op.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))).map(|it| it.filter_map(Result::ok).collect()))
                .unwrap_or_default();
            let state = row["state_id"].as_str().map(str::to_string);
            let assignee = row["assignee_id"].as_str().map(str::to_string);
            for (ask, workspace, channel, thread, requester, intake, last_state, last_assignee) in threads {
                if state == last_state && assignee == last_assignee {
                    continue;
                }
                let _ = c.execute("UPDATE slack_ask_threads SET last_state = ?2, last_assignee = ?3 WHERE ask_id = ?1", params![ask, state, assignee]);
                out.push(AskPost::Refresh { workspace: workspace.clone(), ask_id: ask.clone() });
                if state == last_state {
                    continue;
                }
                let ty = |s: &Option<String>| -> Option<(String, String)> { s.as_deref().and_then(|s| c.query_row("SELECT name, type FROM workflow_states WHERE id = ?1", [s], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten()) };
                let (Some((new_name, new_type)), prev) = (ty(&state), ty(&last_state)) else { continue };
                let transition = match new_type.as_str() {
                    "completed" => Some("completed"),
                    "canceled" => Some("canceled"),
                    _ if prev.as_ref().is_some_and(|(_, t)| t == "triage") && new_type != "triage" => Some("left_triage"),
                    _ => None,
                };
                let Some(transition) = transition else { continue };
                let pings = channel_options(c, intake.as_deref().unwrap_or_default()).pings;
                if !pings.iter().any(|p| p == transition) {
                    continue;
                }
                let ident = crate::lookup::identifier(c, row);
                let link = format!("<{}|{ident}>", issue_url(base, &ident));
                let who = requester.as_deref().filter(|r| !r.starts_with('B')).map(|r| format!("<@{r}> ")).unwrap_or_default();
                let text = match transition {
                    "completed" => format!("{who}{link} is done ({new_name})."),
                    "canceled" => format!("{who}{link} was canceled ({new_name})."),
                    _ => format!("{who}The team picked up {link}: it moved out of triage to {new_name}."),
                };
                out.push(AskPost::Ping { workspace, channel, thread, text });
            }
        }
        "comments" if op.client_id.as_deref() != Some(CLIENT_ID) && row.get("created_at").and_then(Json::as_str) == Some(op.created_at.as_str()) => {
            let files = comment_files(row["body"].as_str().unwrap_or_default());
            if files.is_empty() {
                return out;
            }
            let Some(author) = row["user_id"].as_str().filter(|a| !a.is_empty()) else { return out };
            let issue = row["issue_id"].as_str().unwrap_or_default();
            // A private team's files never go to a channel shared with another organization (or
            // one Tangent knows nothing about).
            let private_team: bool = c
                .query_row("SELECT t.private FROM issues i JOIN teams t ON t.id = i.team_id WHERE i.id = ?1", [issue], |r| r.get::<_, bool>(0))
                .optional()
                .ok()
                .flatten()
                .unwrap_or(true);
            let threads: Vec<(String, String, String)> = c
                .prepare("SELECT workspace_id, channel, thread_ts FROM slack_ask_threads WHERE issue_id = ?1")
                .and_then(|mut s| s.query_map([issue], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.filter_map(Result::ok).collect()))
                .unwrap_or_default();
            for (workspace, channel, thread) in threads {
                if private_team {
                    let shared: bool = c
                        .query_row("SELECT is_shared FROM slack_ask_channels WHERE workspace_id = ?1 AND channel_id = ?2", params![workspace, channel], |r| r.get(0))
                        .optional()
                        .ok()
                        .flatten()
                        .unwrap_or(!channel.starts_with('D'));
                    if shared {
                        continue;
                    }
                }
                for f in &files {
                    out.push(AskPost::Upload { workspace: workspace.clone(), channel: channel.clone(), thread: thread.clone(), file_id: f.clone(), author: author.to_string(), comment: op.id.clone() });
                }
            }
        }
        _ => {}
    }
    out
}

pub async fn send(store: &std::sync::Arc<crate::Store>, config: &std::sync::Arc<crate::compat::Config>, posts: Vec<AskPost>) {
    let cx = Ctx { store: store.clone(), public_url: config.public_url.clone() };
    for p in posts {
        let workspace = match &p {
            AskPost::Refresh { workspace, .. } | AskPost::Ping { workspace, .. } | AskPost::Upload { workspace, .. } => workspace.clone(),
        };
        let Some(slack) = Slack::for_workspace(store, config, &workspace, true) else { continue };
        match p {
            AskPost::Refresh { ask_id, .. } => refresh_status(&slack, &cx, &ask_id).await,
            AskPost::Ping { channel, thread, text, .. } => {
                if let Err(e) = slack.post(&channel, Some(&thread), &text, None).await {
                    tracing::warn!("couldn't ping the requester: {e}");
                }
            }
            AskPost::Upload { channel, thread, file_id, author, comment, .. } => {
                // Only files the comment's author could fetch before this comment linked them: a
                // link to someone else's file doesn't carry it into Slack.
                if !crate::compat::uploads::may_fetch_besides(store, &author, &file_id, Some(("comments", &comment))) {
                    tracing::info!("not uploading a file the comment's author can't fetch");
                    continue;
                }
                if let Err(e) = upload_file(&slack, store, &file_id, &channel, &thread).await {
                    tracing::warn!("couldn't upload a file to the Ask's thread: {e}");
                }
            }
        }
    }
}

// ---- unfurls (ASK-23) ------------------------------------------------------------------------------

/// The Ask behind an issue link, when there is one and it was filed from Slack.
pub fn ask_for_issue_url(c: &Connection, base: &str, url: &str) -> Option<(String, String)> {
    let (kind, r) = crate::link_preview::parse(base, url)?;
    if kind != "issue" {
        return None;
    }
    let issue = crate::lookup::issue(c, &r).ok()?;
    let id = issue["id"].as_str()?.to_string();
    let ask: Option<String> = c.query_row("SELECT ask_id FROM slack_ask_threads WHERE issue_id = ?1 ORDER BY created_at LIMIT 1", [&id], |r| r.get(0)).optional().ok().flatten();
    let core_ask: Option<String> = c.query_row("SELECT id FROM asks WHERE issue_id = ?1 LIMIT 1", [&id], |r| r.get(0)).optional().ok().flatten();
    core_ask.map(|a| (id, ask.unwrap_or(a)))
}

/// Whether a link may unfurl: Ask links follow the Asks switch, others the workspace switch.
pub fn may_unfurl(c: &Connection, base: &str, url: &str, general: bool) -> bool {
    match ask_for_issue_url(c, base, url) {
        Some(_) => options(c).unfurls,
        None => general,
    }
}

/// The unfurl for a link: an Ask's carries its quick actions.
pub fn unfurl_value(c: &Connection, base: &str, p: &crate::link_preview::Preview) -> Json {
    let mut v = super::slack::unfurl_attachment(p);
    if let Some((_, ask)) = ask_for_issue_url(c, base, &p.url)
        && let Some(view) = ask_view(c, &ask)
        && let Some(blocks) = v["blocks"].as_array_mut()
    {
        blocks.push(quick_actions(c, &ask, &view));
    }
    v
}

// ---- settings API ----------------------------------------------------------------------------------

use crate::compat::CompatState;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

fn reply(status: StatusCode, body: Json) -> Response {
    (status, axum::Json(body)).into_response()
}

fn err(status: StatusCode, message: impl Into<String>) -> Response {
    reply(status, json!({ "error": { "message": message.into() } }))
}

fn signed_in(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| err(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &user)).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match role.as_deref() {
        Some(r) if r != "guest" => Ok(user),
        _ => Err(err(StatusCode::FORBIDDEN, "guests cannot configure Asks")),
    }
}

fn manager(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = signed_in(st, headers)?;
    if !st.store.with_conn(|c| core::may_manage(c, &user)).unwrap_or(false) {
        return Err(err(StatusCode::FORBIDDEN, "only admins can manage Asks in this workspace"));
    }
    Ok(user)
}

fn config_json(c: &Connection) -> Json {
    let installs = super::slack::installs(c);
    let workspaces: Vec<Json> = installs.iter().map(|i| json!({ "workspace_id": i.workspace_id, "name": i.workspace_name, "asks_allowed": workspace_allowed(c, &i.workspace_id) })).collect();
    let channels: Vec<Json> = c
        .prepare(
            "SELECT s.workspace_id, s.channel_id, s.name, s.is_private, s.is_shared,
                    (SELECT id FROM intake_channels ch WHERE ch.kind = 'slack' AND ch.external_ref = s.channel_id AND ch.id != 'slack-public' LIMIT 1)
             FROM slack_ask_channels s WHERE s.joined = 1 ORDER BY s.name",
        )
        .and_then(|mut s| {
            s.query_map([], |r| {
                Ok(json!({ "workspace_id": r.get::<_, String>(0)?, "channel_id": r.get::<_, String>(1)?, "name": r.get::<_, Option<String>>(2)?, "is_private": r.get::<_, bool>(3)?, "is_shared": r.get::<_, bool>(4)?, "intake_channel_id": r.get::<_, Option<String>>(5)? }))
            })
            .map(|it| it.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    let ids: Vec<String> = c
        .prepare("SELECT id FROM intake_channels WHERE kind IN ('slack', 'private') ORDER BY created_at")
        .and_then(|mut s| s.query_map([], |r| r.get(0)).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default();
    let mut per = Map::new();
    for id in ids {
        let o = channel_options(c, &id);
        let ext: Option<String> = c.query_row("SELECT external_ref FROM intake_channels WHERE id = ?1", [&id], |r| r.get(0)).optional().ok().flatten().flatten();
        let private = ext.as_deref().and_then(|e| c.query_row("SELECT is_private FROM slack_ask_channels WHERE channel_id = ?1", [e], |r| r.get::<_, bool>(0)).optional().ok().flatten()).unwrap_or(false);
        per.insert(id, json!({ "emoji": o.emoji, "pings": o.pings, "customer_id": o.customer_id, "workspace_id": o.workspace_id, "slack_channel_id": ext, "is_private": private }));
    }
    json!({ "options": options(c).to_json(), "workspaces": workspaces, "channels": channels, "channel_options": per, "public_channel_id": PUBLIC_CHANNEL_ID })
}

/// `GET /api/slack/asks-config`: options, connected workspaces, the channels the bot is in and
/// each Slack intake channel's options. Any member may read it.
pub async fn get_config(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = signed_in(&st, &headers) {
        return r;
    }
    reply(StatusCode::OK, st.store.with_conn(config_json))
}

/// `PATCH /api/slack/asks-config` `{auto_join, agent, external_actions, customer_visibility, unfurls}`.
pub async fn patch_config(State(st): State<CompatState>, headers: HeaderMap, axum::Json(body): axum::Json<Json>) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(o) = body.as_object() else { return err(StatusCode::BAD_REQUEST, "send an object of options") };
    let mut set: Vec<(String, String)> = vec![];
    for (k, v) in o {
        match (k.as_str(), v) {
            ("auto_join" | "agent" | "external_actions" | "unfurls", Json::Bool(b)) => set.push((k.clone(), b.to_string())),
            ("customer_visibility", Json::String(s)) if CUSTOMER_VISIBILITY.contains(&s.as_str()) => set.push((k.clone(), s.clone())),
            ("customer_visibility", _) => return err(StatusCode::BAD_REQUEST, format!("customer_visibility must be one of {}", CUSTOMER_VISIBILITY.join(", "))),
            _ => return err(StatusCode::BAD_REQUEST, format!("'{k}' is not an Asks option for Slack")),
        }
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let done = st.store.with_conn(|c| -> rusqlite::Result<()> {
        for (k, v) in &set {
            c.execute("INSERT INTO slack_asks_options (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![k, v])?;
        }
        crate::audit::log(c, &origin, now, "asks.slack_options_changed", Some(&user), None, body.clone())
    });
    if let Err(e) = done {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    reply(StatusCode::OK, st.store.with_conn(config_json))
}

/// `POST /api/slack/asks-channels` `{workspace_id, channel_id}`: a configuration of its own for
/// one Slack channel (advanced level), private channels included.
pub async fn add_channel(State(st): State<CompatState>, headers: HeaderMap, axum::Json(body): axum::Json<Json>) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let channel = body["channel_id"].as_str().unwrap_or_default().trim().to_string();
    if channel.is_empty() {
        return err(StatusCode::BAD_REQUEST, "send the Slack channel_id");
    }
    let advanced = st.store.with_conn(|c| core::settings(c).map(|s| s.advanced()).unwrap_or(false));
    if !advanced {
        return err(StatusCode::FORBIDDEN, "a configuration for a single Slack channel is an advanced Asks feature");
    }
    let installs = st.store.with_conn(super::slack::installs);
    let workspace = body["workspace_id"].as_str().map(str::to_string).or_else(|| installs.first().map(|i| i.workspace_id.clone()));
    let Some(workspace) = workspace.filter(|w| installs.iter().any(|i| &i.workspace_id == w)) else { return err(StatusCode::NOT_FOUND, "that Slack workspace isn't connected") };
    let known: Option<(Option<String>, bool)> = st.store.with_conn(|c| c.query_row("SELECT name, is_private FROM slack_ask_channels WHERE workspace_id = ?1 AND channel_id = ?2 AND joined = 1", params![workspace, channel], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten());
    let Some((name, _private)) = known else { return err(StatusCode::CONFLICT, "invite the Tangent app to that channel first (/invite @Tangent), then try again") };
    let existing: Option<String> = st.store.with_conn(|c| c.query_row("SELECT id FROM intake_channels WHERE kind = 'slack' AND external_ref = ?1 AND id != ?2", params![channel, PUBLIC_CHANNEL_ID], |r| r.get(0)).optional().ok().flatten());
    if let Some(id) = existing {
        return reply(StatusCode::OK, json!({ "id": id, "existing": true }));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let label = format!("#{}", name.unwrap_or_else(|| channel.clone()));
    let data = json!({ "name": label, "kind": "slack", "external_ref": channel, "teams": [] }).as_object().cloned().unwrap_or_default();
    let origin = crate::audit::Origin::from_headers(&headers);
    if let Err(e) = st.store.mutate_from(&user, None, &[Mutation { mutation_id: None, entity: "intake_channels".into(), id: id.clone(), kind: "create".into(), data }], origin.clone()) {
        return err(StatusCode::BAD_REQUEST, e.message);
    }
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute("INSERT OR IGNORE INTO slack_ask_channel_options (channel_id, workspace_id, updated_at) VALUES (?1, ?2, ?3)", params![id, workspace, crate::store::now()])?;
        crate::audit::log(c, &origin, now, "asks.slack_channel_configured", Some(&user), Some(("intake_channel", &id)), json!({ "workspace_id": workspace, "channel_id": channel }))
    });
    reply(StatusCode::CREATED, json!({ "id": id }))
}

/// `PATCH /api/slack/asks-channels/<intake id>` `{emoji, pings, customer_id}`.
pub async fn patch_channel(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>, axum::Json(body): axum::Json<Json>) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let kind: Option<String> = st.store.with_conn(|c| c.query_row("SELECT kind FROM intake_channels WHERE id = ?1", [&id], |r| r.get(0)).optional().ok().flatten());
    if !matches!(kind.as_deref(), Some("slack" | "private")) {
        return err(StatusCode::NOT_FOUND, "no Slack Asks channel with that id");
    }
    let Some(o) = body.as_object() else { return err(StatusCode::BAD_REQUEST, "send an object") };
    let mut cur = st.store.with_conn(|c| channel_options(c, &id));
    for (k, v) in o {
        match (k.as_str(), v) {
            ("emoji", Json::Bool(b)) => cur.emoji = *b,
            ("pings", Json::Array(a)) => {
                let list: Option<Vec<String>> = a.iter().map(|x| x.as_str().filter(|s| PINGS.contains(s)).map(str::to_string)).collect();
                let Some(list) = list else { return err(StatusCode::BAD_REQUEST, format!("pings are any of {}", PINGS.join(", "))) };
                cur.pings = PINGS.iter().filter(|p| list.iter().any(|l| l == *p)).map(|s| s.to_string()).collect();
            }
            ("customer_id", Json::Null) => cur.customer_id = None,
            ("customer_id", Json::String(c_id)) => {
                if id == PUBLIC_CHANNEL_ID || id == core::PRIVATE_CHANNEL_ID {
                    return err(StatusCode::BAD_REQUEST, "only a single Slack channel can be tied to a customer");
                }
                let ok: i64 = st.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM customers WHERE id = ?1", [c_id], |r| r.get(0)).unwrap_or(0));
                if ok == 0 {
                    return err(StatusCode::BAD_REQUEST, "customer does not exist");
                }
                cur.customer_id = Some(c_id.clone());
            }
            _ => return err(StatusCode::BAD_REQUEST, format!("'{k}' is not a channel option; use emoji, pings, customer_id")),
        }
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let done = st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute(
            "INSERT INTO slack_ask_channel_options (channel_id, workspace_id, emoji, pings, customer_id, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(channel_id) DO UPDATE SET emoji = excluded.emoji, pings = excluded.pings, customer_id = excluded.customer_id, updated_at = excluded.updated_at",
            params![id, cur.workspace_id, cur.emoji, json!(cur.pings).to_string(), cur.customer_id, crate::store::now()],
        )?;
        crate::audit::log(c, &origin, now, "asks.slack_channel_options_changed", Some(&user), Some(("intake_channel", &id)), body.clone())
    });
    if let Err(e) = done {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    reply(StatusCode::OK, st.store.with_conn(config_json))
}

/// `POST /api/slack/asks-channels/refresh`: learn the channels the bot is in from Slack.
pub async fn refresh_channels(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = manager(&st, &headers) {
        return r;
    }
    for i in st.store.with_conn(super::slack::installs) {
        let Some(slack) = Slack::for_workspace(&st.store, &st.config, &i.workspace_id, false) else { continue };
        if let Ok(out) = slack.call_form("conversations.list", &[("types", "public_channel,private_channel"), ("exclude_archived", "true"), ("limit", "500")]).await {
            st.store.with_conn(|c| {
                for ch in out["channels"].as_array().into_iter().flatten() {
                    if ch["is_member"] == false {
                        continue;
                    }
                    if let Some(id) = ch["id"].as_str() {
                        remember(c, &i.workspace_id, id, ch["name"].as_str(), Some(ch["is_private"] == true), Some(ch["is_ext_shared"] == true || ch["is_shared"] == true), true);
                    }
                }
            });
        }
    }
    reply(StatusCode::OK, st.store.with_conn(config_json))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_customer_visibility_value_is_migrated() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE intake_channels (id TEXT PRIMARY KEY, name TEXT, kind TEXT, teams TEXT, allow_no_template INTEGER, auto_create INTEGER, created_at TEXT, updated_at TEXT);").unwrap();
        migrate(&c).unwrap();
        c.execute("INSERT INTO slack_asks_options (key, value) VALUES ('customer_visibility', 'linear_users')", []).unwrap();
        migrate(&c).unwrap();
        assert_eq!(options(&c).customer_visibility, "tangent_users");
        assert!(!CUSTOMER_VISIBILITY.iter().any(|v| v.contains("linear")));
    }

    #[test]
    fn templates_match_by_keywords() {
        let laptop = json!({ "id": "a", "name": "Hardware request", "description": "Laptops, monitors and phones", "form": [{ "label": "Device", "options": ["Laptop", "Phone"] }] });
        let access = json!({ "id": "b", "name": "Access request", "title": "Access to a system", "form": [{ "label": "System" }] });
        let list = vec![laptop, access];
        assert_eq!(best_template(&list, "My laptop screen cracked").unwrap()["id"], "a");
        assert_eq!(best_template(&list, "I need access to the billing system").unwrap()["id"], "b");
        assert!(best_template(&list, "Lunch on Friday?").is_none());
        // Deterministic: same input, same answer; a tie goes to the first.
        let twins = vec![json!({ "id": "x", "name": "Printer" }), json!({ "id": "y", "name": "Printer" })];
        assert_eq!(best_template(&twins, "printer jammed").unwrap()["id"], "x");
    }

    #[test]
    fn answers_are_checked_against_the_input() {
        let dd = json!({ "type": "dropdown", "options": ["Laptop", "Phone"] });
        assert_eq!(parse_answer(&dd, "phone", &[]).unwrap(), json!("Phone"));
        assert_eq!(parse_answer(&dd, "2", &[]).unwrap(), json!("Phone"));
        assert!(parse_answer(&dd, "tablet", &[]).is_err());
        let date = json!({ "type": "date" });
        assert!(parse_answer(&date, "next week", &[]).is_err());
        assert_eq!(parse_answer(&date, "2026-12-31", &[]).unwrap(), json!("2026-12-31"));
        assert_eq!(comment_files("See ![a](/api/files/abc-1) and [b](http://x/api/files/def2)."), vec!["abc-1", "def2"]);
    }

    #[test]
    fn customer_picker_audiences() {
        let member = Asker { id: "U1".into(), ..Default::default() };
        let guest = Asker { guest: true, ..member.clone() };
        let ext = Asker { external: true, ..member.clone() };
        assert!(!customer_picker_visible("tangent_users", false, &member, true));
        assert!(customer_picker_visible("tangent_users", true, &member, false));
        assert!(customer_picker_visible("slack_members", false, &member, false));
        assert!(!customer_picker_visible("slack_members", false, &guest, true));
        assert!(customer_picker_visible("members_and_guests_template", false, &guest, true));
        assert!(!customer_picker_visible("members_and_guests_template", false, &guest, false));
        assert!(!customer_picker_visible("slack_members", true, &ext, true));
    }
}
