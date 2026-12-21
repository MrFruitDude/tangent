//! The Slack adapter: OAuth install and re-authorize, signed Events API and interactivity
//! callbacks, the Web API client (`Platform`), and the settings API the apps use.
//!
//! Configuration (`SlackConfig`, from the environment): `TANGENT_SLACK_CLIENT_ID`,
//! `TANGENT_SLACK_CLIENT_SECRET`, `TANGENT_SLACK_SIGNING_SECRET`, and `TANGENT_SLACK_API_URL`
//! (default `https://slack.com/api`; tests point it at a local mock). Without the signing secret
//! the callbacks refuse every request; without the client id and secret nobody can install.

use super::{ChatEvent, Field, FieldKind, Form, Person, Platform, Reply, actions};
use crate::Store;
use crate::compat::CompatState;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

pub const PROVIDER: &str = "slack";
/// The system user Slack's writes are attributed to when the Slack person is not linked.
pub const SLACK_USER_ID: &str = "system-slack";
/// `client_id` of every write that came from Slack (ops, `issues.source`).
pub const CLIENT_ID: &str = "slack";
/// Bot scopes an install asks for. An install missing any of them is offered "Reauthorize".
pub const BOT_SCOPES: &[&str] = &[
    "app_mentions:read",
    "channels:history",
    "channels:read",
    "chat:write",
    "chat:write.customize",
    "chat:write.public",
    "commands",
    "groups:history",
    "groups:read",
    "im:write",
    "links:read",
    "links:write",
    "users:read",
    "users:read.email",
    // Asks in Slack (asks.rs): 🎫 reactions and the urgent 🚨, direct messages, joining new
    // channels, files both ways, and the message history a reaction points at.
    "reactions:read",
    "reactions:write",
    "im:history",
    "channels:join",
    "files:read",
    "files:write",
    // Project channels (extras.rs, INT-17): make and rename channels, invite, bookmark.
    "channels:manage",
    "bookmarks:write",
];
/// What linking your own Slack account asks for.
pub const USER_SCOPES: &[&str] = &["users:read"];
/// How long an OAuth `state` stays valid.
const STATE_TTL_MS: i64 = 10 * 60 * 1000;

#[derive(Clone, Debug)]
pub struct SlackConfig {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub signing_secret: Option<String>,
    /// Web API base, without a trailing slash.
    pub api_url: String,
    pub authorize_url: String,
    /// Retry delays for outbound calls made in the background.
    pub retries: Vec<Duration>,
    /// Work callbacks hand off so they can answer Slack at once (`super::Tasks`).
    pub tasks: Arc<super::Tasks>,
}

impl Default for SlackConfig {
    fn default() -> Self {
        SlackConfig {
            client_id: None,
            client_secret: None,
            signing_secret: None,
            api_url: "https://slack.com/api".into(),
            authorize_url: "https://slack.com/oauth/v2/authorize".into(),
            retries: vec![Duration::from_secs(1), Duration::from_secs(5)],
            tasks: Default::default(),
        }
    }
}

impl SlackConfig {
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let mut c = SlackConfig::default();
        c.client_id = var("TANGENT_SLACK_CLIENT_ID");
        c.client_secret = var("TANGENT_SLACK_CLIENT_SECRET");
        c.signing_secret = var("TANGENT_SLACK_SIGNING_SECRET");
        if let Some(u) = var("TANGENT_SLACK_API_URL") {
            c.api_url = u.trim_end_matches('/').to_string();
        }
        c
    }

    pub fn can_install(&self) -> bool {
        self.client_id.is_some() && self.client_secret.is_some()
    }
}

// ---- installs ----------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Install {
    pub id: String,
    pub workspace_id: String,
    pub workspace_name: Option<String>,
    pub bot_user_id: Option<String>,
    pub connection_id: Option<String>,
    pub scopes: Vec<String>,
    pub unfurls: bool,
    pub installed_by: Option<String>,
    pub created_at: String,
}

impl Install {
    pub fn missing_scopes(&self) -> Vec<&'static str> {
        BOT_SCOPES.iter().copied().filter(|s| !self.scopes.iter().any(|h| h == s)).collect()
    }
}

fn install_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Install> {
    let scopes: String = r.get(5)?;
    Ok(Install {
        id: r.get(0)?,
        workspace_id: r.get(1)?,
        workspace_name: r.get(2)?,
        bot_user_id: r.get(3)?,
        connection_id: r.get(4)?,
        scopes: scopes.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect(),
        unfurls: r.get(6)?,
        installed_by: r.get(7)?,
        created_at: r.get(8)?,
    })
}

const INSTALL_COLS: &str = "id, workspace_id, workspace_name, bot_user_id, connection_id, scopes, unfurls, installed_by, created_at";

pub fn install_for(c: &Connection, workspace_id: &str) -> Option<Install> {
    c.query_row(&format!("SELECT {INSTALL_COLS} FROM chat_installs WHERE provider = 'slack' AND workspace_id = ?1"), [workspace_id], install_row).optional().ok().flatten()
}

pub fn installs(c: &Connection) -> Vec<Install> {
    let Ok(mut stmt) = c.prepare(&format!("SELECT {INSTALL_COLS} FROM chat_installs WHERE provider = 'slack' ORDER BY created_at")) else { return vec![] };
    stmt.query_map([], install_row).map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
}

// ---- the Web API client -------------------------------------------------------------------------

/// One installed Slack workspace, ready to call the Web API.
pub struct Slack {
    pub store: Arc<Store>,
    pub config: Arc<crate::compat::Config>,
    pub install: Install,
    token: String,
    http: reqwest::Client,
    /// Retry delays: none on the request path (Slack wants an answer in 3 s), some in the background.
    delays: Vec<Duration>,
}

impl Slack {
    pub fn for_workspace(store: &Arc<Store>, config: &Arc<crate::compat::Config>, workspace_id: &str, background: bool) -> Option<Slack> {
        let install = store.with_conn(|c| install_for(c, workspace_id))?;
        let creds = crate::connections::credentials(store, install.connection_id.as_deref()?).ok().flatten()?;
        let token = creds["bot_token"].as_str()?.to_string();
        let http = reqwest::Client::builder().timeout(Duration::from_secs(10)).build().unwrap_or_default();
        let delays = if background { config.slack.retries.clone() } else { vec![] };
        Some(Slack { store: store.clone(), config: config.clone(), install, token, http, delays })
    }

    /// The same client, for work that runs after the callback answered.
    pub fn clone_for_task(&self) -> Slack {
        Slack { store: self.store.clone(), config: self.config.clone(), install: self.install.clone(), token: self.token.clone(), http: self.http.clone(), delays: self.delays.clone() }
    }

    fn url(&self, method: &str) -> String {
        format!("{}/{method}", self.config.slack.api_url)
    }

    /// A JSON-bodied Web API call. Slack answers 200 with `ok: false` on errors.
    pub async fn call(&self, method: &str, body: Json) -> anyhow::Result<Json> {
        let url = self.url(method);
        let res = crate::outbound::send(&self.store, self.install.connection_id.as_deref(), &self.delays, || {
            self.http.post(&url).bearer_auth(&self.token).header("content-type", "application/json; charset=utf-8").body(body.to_string())
        })
        .await
        .map_err(|e| anyhow::anyhow!("{method}: {e}"))?;
        let out: Json = res.bytes().await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Json::Null);
        anyhow::ensure!(out["ok"] == true, "{method}: {}", out["error"].as_str().unwrap_or("not ok"));
        Ok(out)
    }

    /// A form-encoded call (Slack's read methods take no JSON body).
    pub async fn call_form(&self, method: &str, form: &[(&str, &str)]) -> anyhow::Result<Json> {
        let url = self.url(method);
        let body = serde_urlencoded::to_string(form).unwrap_or_default();
        let res = crate::outbound::send(&self.store, self.install.connection_id.as_deref(), &self.delays, || {
            self.http.post(&url).bearer_auth(&self.token).header("content-type", "application/x-www-form-urlencoded").body(body.clone())
        })
        .await
        .map_err(|e| anyhow::anyhow!("{method}: {e}"))?;
        let out: Json = res.bytes().await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Json::Null);
        anyhow::ensure!(out["ok"] == true, "{method}: {}", out["error"].as_str().unwrap_or("not ok"));
        Ok(out)
    }

    /// Download a file Slack hosts (`url_private`), with the bot token. Only Slack's own file
    /// hosts (or the configured API host, for tests) are fetched.
    pub async fn fetch(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        let host = crate::store::external_links::host_of(url).unwrap_or_default();
        let api_host = crate::store::external_links::host_of(&self.config.slack.api_url).unwrap_or_default();
        anyhow::ensure!(host == "files.slack.com" || host.ends_with(".slack.com") || host == api_host, "not a Slack file address");
        let res = crate::outbound::send(&self.store, self.install.connection_id.as_deref(), &self.delays, || self.http.get(url).bearer_auth(&self.token)).await.map_err(|e| anyhow::anyhow!("file download: {e}"))?;
        Ok(res.bytes().await?.to_vec())
    }

    /// Send a file's bytes to the address `files.getUploadURLExternal` gave.
    pub async fn put_bytes(&self, url: &str, bytes: Vec<u8>) -> anyhow::Result<()> {
        crate::outbound::send(&self.store, self.install.connection_id.as_deref(), &self.delays, || self.http.post(url).body(bytes.clone())).await.map_err(|e| anyhow::anyhow!("file upload: {e}"))?;
        Ok(())
    }
}

/// The install a callback belongs to: its workspace, else the Enterprise Grid organization that
/// installed the app for every workspace in it (ASK-22).
pub fn install_key(store: &Store, team: &str, enterprise: Option<&str>) -> String {
    if store.with_conn(|c| install_for(c, team)).is_some() {
        return team.to_string();
    }
    match enterprise.filter(|e| !e.is_empty()) {
        Some(e) if store.with_conn(|c| install_for(c, e)).is_some() => e.to_string(),
        _ => team.to_string(),
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Markdown links and bold to Slack mrkdwn; everything else escaped.
pub fn mrkdwn(md: &str) -> String {
    let mut out = String::new();
    let mut rest = md;
    while let Some(open) = rest.find('[') {
        let Some(mid) = rest[open..].find("](").map(|m| open + m) else { break };
        let Some(close) = rest[mid + 2..].find(')').map(|c| mid + 2 + c) else { break };
        let label = &rest[open + 1..mid];
        let url = &rest[mid + 2..close];
        out.push_str(&escape(&rest[..open]).replace("**", "*"));
        if url.starts_with(crate::inbox::MENTION_PREFIX) {
            out.push_str(&escape(label));
        } else if url.starts_with("http://") || url.starts_with("https://") {
            out.push_str(&format!("<{}|{}>", url.replace('|', "%7C").replace('>', "%3E"), escape(label).replace('|', "¦")));
        } else {
            out.push_str(&escape(&rest[open..=close]));
        }
        rest = &rest[close + 1..];
    }
    out.push_str(&escape(rest).replace("**", "*"));
    out
}

/// Slack mrkdwn to Markdown: `<url|label>` links, `<url>`, user and channel mentions, entities.
pub fn markdown(text: &str, names: &HashMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>').map(|c| open + c) else { break };
        out.push_str(&unescape(&rest[..open]));
        let inner = &rest[open + 1..close];
        let (target, label) = inner.split_once('|').map_or((inner, None), |(t, l)| (t, Some(l)));
        if let Some(user) = target.strip_prefix('@') {
            out.push('@');
            out.push_str(names.get(user).map(String::as_str).or(label).unwrap_or(user));
        } else if let Some(ch) = target.strip_prefix('#') {
            out.push('#');
            out.push_str(label.unwrap_or(ch));
        } else if target.starts_with('!') {
            out.push('@');
            out.push_str(label.unwrap_or(target.trim_start_matches('!')));
        } else {
            match label {
                Some(l) => out.push_str(&format!("[{}]({target})", unescape(l))),
                None => out.push_str(target),
            }
        }
        rest = &rest[close + 1..];
    }
    out.push_str(&unescape(rest));
    out
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn plain(text: &str) -> Json {
    json!({ "type": "plain_text", "text": text, "emoji": true })
}

/// A form as a Block Kit modal. Each field is one input block whose block id and action id
/// are the field id.
pub fn modal(form: &Form) -> Json {
    let blocks: Vec<Json> = form
        .fields
        .iter()
        .map(|f| {
            let element = match &f.kind {
                FieldKind::Text { initial, multiline } => {
                    let mut e = json!({ "type": "plain_text_input", "action_id": f.id, "multiline": multiline });
                    if !initial.is_empty() {
                        e["initial_value"] = json!(initial);
                    }
                    e
                }
                FieldKind::Select { options, initial } => {
                    let opt = |(v, l): &(String, String)| json!({ "text": plain(l), "value": v });
                    let mut e = json!({ "type": "static_select", "action_id": f.id, "options": options.iter().take(100).map(opt).collect::<Vec<_>>() });
                    if let Some(i) = initial.as_ref().and_then(|i| options.iter().find(|(v, _)| v == i)) {
                        e["initial_option"] = opt(i);
                    }
                    e
                }
                FieldKind::Search { placeholder } => json!({ "type": "external_select", "action_id": f.id, "min_query_length": 1, "placeholder": plain(placeholder) }),
                FieldKind::Checkbox { label, checked } => {
                    let o = json!({ "text": plain(label), "value": "yes" });
                    let mut e = json!({ "type": "checkboxes", "action_id": f.id, "options": [o.clone()] });
                    if *checked {
                        e["initial_options"] = json!([o]);
                    }
                    e
                }
            };
            let mut block = json!({ "type": "input", "block_id": f.id, "label": plain(&f.label), "optional": f.optional, "element": element });
            // Picking the team refreshes the Create issue form: its templates follow the team (INT-08).
            if form.callback == "create_issue" && f.id == "team" {
                block["dispatch_action"] = json!(true);
            }
            block
        })
        .collect();
    json!({
        "type": "modal", "callback_id": form.callback, "title": plain(&form.title), "submit": plain(&form.submit),
        "close": plain("Cancel"), "private_metadata": form.metadata.to_string(), "blocks": blocks,
    })
}

/// A preview as a Slack attachment for `chat.unfurl`.
pub fn unfurl_attachment(p: &crate::link_preview::Preview) -> Json {
    let mut blocks = vec![json!({ "type": "section", "text": { "type": "mrkdwn", "text": format!("*<{}|{}>*{}", p.url, escape(&p.title), p.summary.as_ref().map(|s| format!("\n{}", escape(s))).unwrap_or_default()) } })];
    if !p.fields.is_empty() {
        let line = p.fields.iter().map(|(k, v)| format!("{k}: *{}*", escape(v))).collect::<Vec<_>>().join("   ");
        blocks.push(json!({ "type": "context", "elements": [{ "type": "mrkdwn", "text": line }] }));
    }
    json!({ "blocks": blocks })
}

impl Platform for Slack {
    fn provider(&self) -> &'static str {
        PROVIDER
    }

    fn workspace(&self) -> &str {
        &self.install.workspace_id
    }

    fn link(&self, url: &str, label: &str) -> String {
        format!("<{url}|{}>", escape(label))
    }

    fn from_markdown(&self, md: &str) -> String {
        mrkdwn(md)
    }

    fn to_markdown(&self, text: &str) -> String {
        // `<@U…>` mentions of linked people read as their Tangent names.
        let names: HashMap<String, String> = self
            .store
            .with_conn(|c| -> rusqlite::Result<Vec<(String, String)>> {
                c.prepare("SELECT cu.external_user_id, u.name FROM chat_users cu JOIN users u ON u.id = cu.user_id WHERE cu.provider = 'slack' AND cu.workspace_id = ?1")?
                    .query_map([&self.install.workspace_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect()
            })
            .unwrap_or_default()
            .into_iter()
            .collect();
        markdown(text, &names)
    }

    async fn post(&self, channel: &str, thread: Option<&str>, text: &str, author: Option<&Person>) -> anyhow::Result<String> {
        let mut body = json!({ "channel": channel, "text": text, "unfurl_links": false, "unfurl_media": false });
        if let Some(t) = thread {
            body["thread_ts"] = json!(t);
        }
        if let Some(a) = author {
            body["username"] = json!(a.name);
            if let Some(icon) = &a.avatar {
                body["icon_url"] = json!(icon);
            }
        }
        let out = self.call("chat.postMessage", body).await?;
        Ok(out["ts"].as_str().unwrap_or_default().to_string())
    }

    async fn post_private(&self, channel: &str, user: &str, text: &str) -> anyhow::Result<()> {
        self.call("chat.postEphemeral", json!({ "channel": channel, "user": user, "text": text })).await.map(|_| ())
    }

    async fn open_form(&self, trigger: &str, form: &Form) -> anyhow::Result<Option<String>> {
        let out = self.call("views.open", json!({ "trigger_id": trigger, "view": modal(form) })).await?;
        Ok(out["view"]["id"].as_str().map(str::to_string))
    }

    async fn update_form(&self, form_id: &str, form: &Form) -> anyhow::Result<()> {
        self.call("views.update", json!({ "view_id": form_id, "view": modal(form) })).await.map(|_| ())
    }

    async fn internal_code_channel(&self, channel: &str) -> bool {
        let Ok(out) = self.call_form("conversations.info", &[("channel", channel)]).await else { return false };
        let ch = &out["channel"];
        ch["is_ext_shared"] != true && ch["is_shared"] != true && (ch["is_im"] == true || ch["is_ext_shared"] == false || ch["is_shared"] == false)
    }

    async fn channel_name(&self, channel: &str) -> Option<String> {
        if channel.is_empty() {
            return None;
        }
        if let Some(n) = known_channel(&self.store, &self.install.workspace_id, channel) {
            return Some(n);
        }
        // Not seen yet: ask Slack once (DMs and private channels the bot isn't in have no name).
        let out = self.call_form("conversations.info", &[("channel", channel)]).await.ok()?;
        let name = out["channel"]["name"].as_str().filter(|n| !n.is_empty())?.to_string();
        remember_channel(&self.store, &self.install.workspace_id, channel, &name);
        Some(name)
    }

    async fn permalink(&self, channel: &str, ts: &str) -> Option<String> {
        let out = self.call_form("chat.getPermalink", &[("channel", channel), ("message_ts", ts)]).await.ok()?;
        out["permalink"].as_str().map(str::to_string)
    }

    async fn unfurl(&self, channel: &str, ts: &str, previews: &[crate::link_preview::Preview]) -> anyhow::Result<()> {
        let mut unfurls = Map::new();
        for p in previews {
            // An Ask's preview carries its quick actions (asks.rs).
            // Other issues carry Assignee, Comment, Subscribe and Sync thread (extras.rs, INT-19).
            unfurls.insert(p.url.clone(), self.store.with_conn(|c| super::extras::with_issue_actions(c, &self.config.public_url, p, super::asks::unfurl_value(c, &self.config.public_url, p))));
        }
        self.call("chat.unfurl", json!({ "channel": channel, "ts": ts, "unfurls": unfurls })).await.map(|_| ())
    }

    async fn feedback_message(&self, channel: &str, ts: &str) -> Option<(Person, String)> {
        let message = super::asks::fetch_message(self, channel, ts).await?;
        if message["bot_id"].is_string() { return None; }
        let author = self.person(message["user"].as_str()?).await?;
        Some((author, self.to_markdown(message["text"].as_str()?)))
    }

    async fn person(&self, user: &str) -> Option<Person> {
        // A bot (a Workflow Builder workflow, INT-05) is named by `bots.info`.
        if user.starts_with('B') {
            let out = self.call_form("bots.info", &[("bot", user)]).await.ok()?;
            let name = out["bot"]["name"].as_str().filter(|n| !n.is_empty())?.to_string();
            return Some(Person { name, email: None, avatar: out["bot"]["icons"]["image_72"].as_str().map(str::to_string) });
        }
        let out = self.call_form("users.info", &[("user", user)]).await.ok()?;
        let u = &out["user"];
        let profile = &u["profile"];
        let name = profile["display_name"].as_str().filter(|s| !s.is_empty()).or(profile["real_name"].as_str()).or(u["name"].as_str())?.to_string();
        Some(Person { name, email: profile["email"].as_str().map(str::to_string), avatar: profile["image_72"].as_str().map(str::to_string) })
    }

    fn unfurls_enabled(&self) -> bool {
        self.install.unfurls
    }
}

// ---- channel names ---------------------------------------------------------------------------------

/// Remember a channel's name (from a callback, a channel list or a lookup).
pub fn remember_channel(store: &Store, workspace: &str, channel: &str, name: &str) {
    let name = name.trim().trim_start_matches('#');
    if channel.is_empty() || name.is_empty() {
        return;
    }
    let now = crate::time::format_ts(store.now_ms());
    let _ = store.with_conn(|c| {
        c.execute(
            "INSERT INTO chat_channels (provider, workspace_id, channel_id, name, updated_at) VALUES ('slack', ?1, ?2, ?3, ?4)
             ON CONFLICT(provider, workspace_id, channel_id) DO UPDATE SET name = excluded.name, updated_at = excluded.updated_at",
            params![workspace, channel, name, now],
        )
    });
}

/// A channel's remembered name: from the cache, else from a route or Asks channel that named it.
pub fn known_channel(store: &Store, workspace: &str, channel: &str) -> Option<String> {
    store
        .with_conn(|c| {
            c.query_row(
                "SELECT name FROM chat_channels WHERE provider = 'slack' AND workspace_id = ?1 AND channel_id = ?2
                 UNION ALL SELECT channel_name FROM chat_asks WHERE provider = 'slack' AND channel_id = ?2 AND channel_name IS NOT NULL
                 UNION ALL SELECT channel_name FROM chat_subscriptions WHERE provider = 'slack' AND channel_id = ?2 AND channel_name IS NOT NULL
                 LIMIT 1",
                params![workspace, channel],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten()
}

// ---- callbacks -----------------------------------------------------------------------------------

fn reply(status: StatusCode, body: Json) -> Response {
    (status, axum::Json(body)).into_response()
}

fn err(status: StatusCode, message: impl Into<String>) -> Response {
    reply(status, json!({ "error": { "message": message.into() } }))
}

/// Verify Slack's signature on the raw body, or the response that refuses it.
fn check_signature(st: &CompatState, headers: &HeaderMap, body: &[u8]) -> Result<(), Response> {
    let Some(secret) = st.config.slack.signing_secret.as_deref() else {
        return Err(err(StatusCode::SERVICE_UNAVAILABLE, "Slack is not configured: set TANGENT_SLACK_SIGNING_SECRET"));
    };
    let h = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    super::verify_v0(secret, h("x-slack-request-timestamp"), body, h("x-slack-signature"), st.store.now_ms() / 1000)
        .map_err(|e| err(StatusCode::UNAUTHORIZED, e.message()))
}

/// Remember an event id; false when it was already handled (Slack retried it).
fn first_delivery(store: &Store, event_id: &str) -> bool {
    if event_id.is_empty() {
        return true;
    }
    let now = crate::time::format_ts(store.now_ms());
    store.with_conn(|c| c.execute("INSERT OR IGNORE INTO chat_seen_events (provider, event_id, created_at) VALUES ('slack', ?1, ?2)", params![event_id, now])).map(|n| n == 1).unwrap_or(true)
}

fn ctx(st: &CompatState) -> actions::Ctx {
    actions::Ctx { store: st.store.clone(), public_url: st.config.public_url.clone() }
}

/// The app was removed: forget the install and mark its connection disconnected.
pub fn forget_install(store: &Store, workspace_id: &str) {
    let _ = store.with_conn(|c| -> rusqlite::Result<()> {
        if let Some(i) = install_for(c, workspace_id) {
            if let Some(conn) = i.connection_id {
                c.execute("UPDATE integration_connections SET status = 'disconnected', updated_at = ?2 WHERE id = ?1", params![conn, crate::store::now()])?;
            }
            c.execute("DELETE FROM chat_installs WHERE id = ?1", [&i.id])?;
        }
        Ok(())
    });
}

/// `POST /api/slack/events`: the Events API.
pub async fn events(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = check_signature(&st, &headers, &body) {
        return r;
    }
    let Ok(payload) = serde_json::from_slice::<Json>(&body) else { return err(StatusCode::BAD_REQUEST, "body is not JSON") };
    if payload["type"] == "url_verification" {
        return reply(StatusCode::OK, json!({ "challenge": payload["challenge"] }));
    }
    if payload["type"] != "event_callback" {
        return reply(StatusCode::OK, json!({ "ok": true, "ignored": payload["type"] }));
    }
    let enterprise = payload["enterprise_id"].as_str().or(payload["authorizations"][0]["enterprise_id"].as_str()).map(str::to_string);
    let workspace = install_key(&st.store, payload["team_id"].as_str().unwrap_or_default(), enterprise.as_deref());
    if !first_delivery(&st.store, payload["event_id"].as_str().unwrap_or_default()) {
        return reply(StatusCode::OK, json!({ "ok": true, "duplicate": true }));
    }
    let e = &payload["event"];
    let kind = e["type"].as_str().unwrap_or_default();
    if matches!(kind, "app_uninstalled" | "tokens_revoked") {
        forget_install(&st.store, &workspace);
        return reply(StatusCode::OK, json!({ "ok": true, "event": kind }));
    }
    let Some(slack) = Slack::for_workspace(&st.store, &st.config, &workspace, false) else {
        return reply(StatusCode::OK, json!({ "ok": true, "ignored": "workspace not installed" }));
    };
    // Slack triggers of automations (automations/slack.rs): recorded only, never answered here.
    crate::automations::slack::on_event(&slack, &payload);
    let s = |k: &str| e[k].as_str().unwrap_or_default().to_string();
    let thread = e["thread_ts"].as_str().map(str::to_string);
    let bot = slack.install.bot_user_id.clone().unwrap_or_default();
    // Asks in Slack (asks.rs) first: 🎫, auto-create, DMs, the guided flow, the home.
    let ask_event = st.store.with_conn(|c| {
        if kind == "app_mention" {
            let text = s("text").replace(&format!("<@{bot}>"), "").trim().to_string();
            let from_bot = e["bot_id"].is_string();
            (!from_bot && super::asks::claims_mention(c, &s("channel"), e["channel_type"].as_str(), &text)).then(|| super::asks::AskEvent::Mention { event: e.clone(), text })
        } else {
            super::asks::claims(c, &workspace, &bot, kind, e)
        }
    });
    if let Some(ae) = ask_event {
        let cx = ctx(&st);
        st.config.slack.tasks.spawn(async move {
            super::asks::handle(&slack, &cx, ae).await;
        });
        return reply(StatusCode::OK, json!({ "ok": true }));
    }
    let from_bot = e["bot_id"].is_string() || (!bot.is_empty() && e["user"].as_str() == Some(bot.as_str()));
    // Slack's Workflow Builder mentions the bot as a bot of its own; it is heard only when an
    // admin allows it (extras.rs, INT-05). Tangent's own messages never are.
    let from_workflow = kind == "app_mention"
        && from_bot
        && e["user"].as_str() != Some(bot.as_str())
        && e["bot_profile"]["app_id"].as_str() != slack_app_id(&st.store, &workspace).as_deref()
        && st.store.with_conn(|c| super::extras::settings(c).workflow_mentions);
    let event = match kind {
        "app_mention" if !from_bot || from_workflow => {
            let text = s("text").replace(&format!("<@{bot}>"), "").trim().to_string();
            // A workflow speaks as its bot: its name comes from `bots.info` (`person`).
            let user = if from_workflow { e["bot_id"].as_str() } else { e["user"].as_str() }.unwrap_or_default().to_string();
            Some(ChatEvent::Mention { channel: s("channel"), ts: s("ts"), thread_ts: thread, user, text })
        }
        "message" if !from_bot && matches!(e["subtype"].as_str(), None | Some("thread_broadcast" | "file_share")) => {
            // A mention arrives as `app_mention` too; that one handles it.
            if !bot.is_empty() && s("text").contains(&format!("<@{bot}>")) {
                None
            } else {
                Some(ChatEvent::Message { channel: s("channel"), ts: s("ts"), thread_ts: thread, user: s("user"), text: s("text") })
            }
        }
        "link_shared" => {
            let links = e["links"].as_array().into_iter().flatten().filter_map(|l| l["url"].as_str().map(str::to_string)).collect();
            Some(ChatEvent::LinksShared { channel: s("channel"), ts: s("message_ts"), links })
        }
        _ => None,
    };
    let Some(event) = event else { return reply(StatusCode::OK, json!({ "ok": true, "ignored": kind })) };
    // Answer now; the work (and its Web API calls) runs after, so Slack never waits past its
    // 3 seconds and retries. Failures are told to the person in the channel (`actions::handle`).
    let cx = ctx(&st);
    st.config.slack.tasks.spawn(async move {
        actions::handle(&slack, &cx, event).await;
    });
    reply(StatusCode::OK, json!({ "ok": true }))
}

/// The Slack app id Tangent was installed as in `workspace`.
fn slack_app_id(store: &Store, workspace: &str) -> Option<String> {
    store.with_conn(|c| c.query_row("SELECT app_id FROM chat_installs WHERE provider = 'slack' AND workspace_id = ?1", [workspace], |r| r.get(0)).optional().ok().flatten().flatten())
}

pub(crate) fn values_of(view: &Json) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (block, actions) in view["state"]["values"].as_object().into_iter().flatten() {
        for (_, v) in actions.as_object().into_iter().flatten() {
            let value = if let Some(s) = v["value"].as_str() {
                Some(s.to_string())
            } else if let Some(o) = v["selected_option"]["value"].as_str() {
                Some(o.to_string())
            } else {
                v["selected_options"].as_array().map(|a| if a.is_empty() { String::new() } else { "yes".to_string() })
            };
            if let Some(v) = value {
                out.insert(block.clone(), v);
            }
        }
    }
    out
}

/// `POST /api/slack/interactions`: message actions, modal submissions and search options.
pub async fn interactions(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = check_signature(&st, &headers, &body) {
        return r;
    }
    let form: HashMap<String, String> = serde_urlencoded::from_bytes(&body).unwrap_or_default();
    let Some(payload) = form.get("payload").and_then(|p| serde_json::from_str::<Json>(p).ok()) else {
        return err(StatusCode::BAD_REQUEST, "expected a form with a JSON `payload`");
    };
    let team = payload["team"]["id"].as_str().or(payload["user"]["team_id"].as_str()).unwrap_or_default().to_string();
    let workspace = install_key(&st.store, &team, payload["enterprise"]["id"].as_str().or(payload["user"]["enterprise_id"].as_str()));
    let Some(slack) = Slack::for_workspace(&st.store, &st.config, &workspace, false) else {
        return err(StatusCode::NOT_FOUND, "this Slack workspace is not connected to Tangent");
    };
    if let Some(r) = ask_interaction(&st, &slack, &payload) {
        return r;
    }
    if let Some(r) = extras_interaction(&st, &slack, &payload) {
        return r;
    }
    let user = payload["user"]["id"].as_str().unwrap_or_default().to_string();
    // (Slack names DMs and group DMs "directmessage" and "privategroup": not channel names.)
    if let (Some(id), Some(name)) = (payload["channel"]["id"].as_str(), payload["channel"]["name"].as_str().filter(|n| !matches!(*n, "directmessage" | "privategroup"))) {
        remember_channel(&st.store, &workspace, id, name);
    }
    let event = match payload["type"].as_str().unwrap_or_default() {
        "message_action" => {
            let m = &payload["message"];
            ChatEvent::MessageAction {
                callback: payload["callback_id"].as_str().unwrap_or_default().into(),
                trigger: payload["trigger_id"].as_str().unwrap_or_default().into(),
                channel: payload["channel"]["id"].as_str().unwrap_or_default().into(),
                ts: m["ts"].as_str().unwrap_or_default().into(),
                thread_ts: m["thread_ts"].as_str().map(str::to_string),
                user,
                text: m["text"].as_str().unwrap_or_default().into(),
            }
        }
        "view_submission" => {
            let view = &payload["view"];
            ChatEvent::FormSubmitted {
                callback: view["callback_id"].as_str().unwrap_or_default().into(),
                user,
                values: values_of(view),
                metadata: view["private_metadata"].as_str().and_then(|m| serde_json::from_str(m).ok()).unwrap_or(Json::Null),
            }
        }
        "block_suggestion" => ChatEvent::Suggest { field: payload["action_id"].as_str().unwrap_or_default().into(), query: payload["value"].as_str().unwrap_or_default().into(), user },
        other => return reply(StatusCode::OK, json!({ "ok": true, "ignored": other })),
    };
    let cx = ctx(&st);
    // What Slack needs in the answer (field errors, search options) is worked out from the
    // database only; every Web API call runs after the answer (`actions::answer`).
    let (now, later) = actions::answer(&slack, &cx, event);
    if let Some(event) = later {
        st.config.slack.tasks.spawn(async move {
            actions::handle(&slack, &cx, event).await;
        });
    }
    match now {
        Reply::FieldErrors(errors) => {
            let map: Map<String, Json> = errors.into_iter().map(|(k, v)| (k, json!(v))).collect();
            reply(StatusCode::OK, json!({ "response_action": "errors", "errors": map }))
        }
        Reply::Options(options) => reply(StatusCode::OK, json!({ "options": options.into_iter().map(|(v, l)| json!({ "text": plain(&l), "value": v })).collect::<Vec<_>>() })),
        Reply::Ok => StatusCode::OK.into_response(),
    }
}

/// Asks interactions (asks.rs): the "Create Ask" message action and form, quick actions on an
/// Ask (status, priority, assign to me), and the home's buttons. `None` when it isn't one.
fn ask_interaction(st: &CompatState, slack: &Slack, payload: &Json) -> Option<Response> {
    let user = payload["user"]["id"].as_str().unwrap_or_default().to_string();
    let cx = ctx(st);
    match payload["type"].as_str().unwrap_or_default() {
        "message_action" | "shortcut" if payload["callback_id"] == "create_ask" => {
            let m = &payload["message"];
            let (trigger, channel, ts) = (payload["trigger_id"].as_str().unwrap_or_default().to_string(), payload["channel"]["id"].as_str().unwrap_or_default().to_string(), m["ts"].as_str().unwrap_or_default().to_string());
            let thread = m["thread_ts"].as_str().map(str::to_string);
            let text = m["text"].as_str().unwrap_or_default().to_string();
            let slack = slack.clone_for_task();
            st.config.slack.tasks.spawn(async move {
                if let Err(e) = super::asks::open_form(&slack, &cx, &trigger, &channel, &ts, thread.as_deref(), &user, &text, false).await {
                    let _ = slack.post_private(&channel, &user, &format!("Tangent couldn't do that: {e}")).await;
                }
            });
            Some(StatusCode::OK.into_response())
        }
        "view_submission" if payload["view"]["callback_id"] == "create_ask" => {
            let view = &payload["view"];
            let values = values_of(view);
            let errors = super::asks::check_form(&values);
            if !errors.is_empty() {
                let map: Map<String, Json> = errors.into_iter().map(|(k, v)| (k, json!(v))).collect();
                return Some(reply(StatusCode::OK, json!({ "response_action": "errors", "errors": map })));
            }
            let meta: Json = view["private_metadata"].as_str().and_then(|m| serde_json::from_str(m).ok()).unwrap_or(Json::Null);
            let slack = slack.clone_for_task();
            st.config.slack.tasks.spawn(async move {
                if let Err(e) = super::asks::submitted(&slack, &cx, &user, &values, &meta).await {
                    let ch = meta["channel"].as_str().unwrap_or_default();
                    let target = if ch.is_empty() { user.as_str() } else { ch };
                    let _ = slack.post_private(target, &user, &format!("Tangent couldn't create the Ask: {e}")).await;
                }
            });
            Some(StatusCode::OK.into_response())
        }
        "block_actions" => {
            let first = payload["actions"][0]["action_id"].as_str().unwrap_or_default().to_string();
            if first == "ask_new" {
                let trigger = payload["trigger_id"].as_str().unwrap_or_default().to_string();
                let slack = slack.clone_for_task();
                st.config.slack.tasks.spawn(async move {
                    let _ = super::asks::open_home_form(&slack, &cx, &trigger, &user).await;
                });
                return Some(StatusCode::OK.into_response());
            }
            if first == "ask_open_thread" {
                return Some(StatusCode::OK.into_response());
            }
            let (action, ask, value) = super::asks::parse_block_action(payload)?;
            if !action.starts_with("ask_") {
                return None;
            }
            // The write happens now (the database alone); Slack calls follow.
            let refused = if action == "ask_urgent" { None } else { super::asks::quick_action(&st.store, &slack.install.workspace_id, &user, &action, &ask, &value).err() };
            let from_home = payload["view"]["type"] == "home";
            let channel = payload["channel"]["id"].as_str().map(str::to_string);
            let slack = slack.clone_for_task();
            st.config.slack.tasks.spawn(async move {
                super::asks::after_action(&slack, &cx, &user, &action, &ask, refused, from_home, channel.as_deref()).await;
            });
            Some(StatusCode::OK.into_response())
        }
        _ => None,
    }
}

/// Interactions of extras.rs: actions under an issue's preview and their Comment form (INT-19),
/// and picking the team in the Create issue form, which refreshes its templates (INT-08).
fn extras_interaction(st: &CompatState, slack: &Slack, payload: &Json) -> Option<Response> {
    let user = payload["user"]["id"].as_str().unwrap_or_default().to_string();
    let cx = ctx(st);
    match payload["type"].as_str().unwrap_or_default() {
        "block_actions" if payload["view"]["callback_id"] == "create_issue" && payload["actions"][0]["action_id"] == "team" => {
            let view = payload["view"].clone();
            let slack = slack.clone_for_task();
            st.config.slack.tasks.spawn(async move {
                let values = values_of(&view);
                let meta: Json = view["private_metadata"].as_str().and_then(|m| serde_json::from_str(m).ok()).unwrap_or(Json::Null);
                let form = actions::refreshed_create_form(&slack, &cx, &user, &values, &meta);
                if let Some(id) = view["id"].as_str()
                    && let Err(e) = slack.update_form(id, &form).await
                {
                    tracing::debug!("couldn't refresh the Create issue form: {e}");
                }
            });
            Some(StatusCode::OK.into_response())
        }
        "block_actions" => {
            let (action, issue, value) = super::extras::parse_issue_action(payload)?;
            let channel = payload["container"]["channel_id"].as_str().or(payload["channel"]["id"].as_str()).unwrap_or_default().to_string();
            let trigger = payload["trigger_id"].as_str().unwrap_or_default().to_string();
            let payload = payload.clone();
            let slack = slack.clone_for_task();
            st.config.slack.tasks.spawn(async move {
                if action == "unfurl_assign" {
                    match super::extras::assign_form(&slack, &cx, &user, &issue, &channel).await {
                        Ok(form) => {
                            if let Err(e) = slack.open_form(&trigger, &form).await {
                                let _ = slack.post_private(&channel, &user, &format!("Tangent couldn't do that: {e}")).await;
                            }
                        }
                        Err(said) => {
                            if !channel.is_empty() {
                                let _ = slack.post_private(&channel, &user, &said).await;
                            }
                        }
                    }
                    return;
                }
                if action == "unfurl_comment" {
                    let ident = cx.store.with_conn(|c| crate::store::read_row(c, &crate::schema::ISSUES, &issue).ok().flatten().map(|i| crate::lookup::identifier(c, &i)));
                    let Some(ident) = ident else { return };
                    if let Err(e) = slack.open_form(&trigger, &super::extras::comment_form(&issue, &ident, &channel)).await {
                        let _ = slack.post_private(&channel, &user, &format!("Tangent couldn't do that: {e}")).await;
                    }
                    return;
                }
                let said = super::extras::issue_action(&slack, &cx, &user, &action, &issue, &value, &payload).await;
                if !said.is_empty() && !channel.is_empty() {
                    let _ = slack.post_private(&channel, &user, &said).await;
                }
            });
            Some(StatusCode::OK.into_response())
        }
        "view_submission" if payload["view"]["callback_id"] == "unfurl_assign" => {
            let view = payload["view"].clone();
            let values = values_of(&view);
            let slack = slack.clone_for_task();
            let payload = payload.clone();
            st.config.slack.tasks.spawn(async move {
                let meta: Json = view["private_metadata"].as_str().and_then(|m| serde_json::from_str(m).ok()).unwrap_or(Json::Null);
                let issue = meta["issue"].as_str().unwrap_or_default().to_string();
                let picked = values.get("assignee").cloned().unwrap_or_else(|| "none".into());
                let said = super::extras::issue_action(&slack, &cx, &user, "unfurl_assign", &issue, &picked, &payload).await;
                if let Some(ch) = meta["channel"].as_str().filter(|c| !c.is_empty())
                    && !said.is_empty()
                {
                    let _ = slack.post_private(ch, &user, &said).await;
                }
            });
            Some(StatusCode::OK.into_response())
        }
        "view_submission" if payload["view"]["callback_id"] == "unfurl_comment" => {
            let view = payload["view"].clone();
            let values = values_of(&view);
            if values.get("body").is_none_or(|b| b.trim().is_empty()) {
                return Some(reply(StatusCode::OK, json!({ "response_action": "errors", "errors": { "body": "Write a comment" } })));
            }
            let slack = slack.clone_for_task();
            st.config.slack.tasks.spawn(async move {
                let meta: Json = view["private_metadata"].as_str().and_then(|m| serde_json::from_str(m).ok()).unwrap_or(Json::Null);
                let said = super::extras::comment_submitted(&slack, &cx, &user, &values, &meta).await;
                if let Some(ch) = meta["channel"].as_str().filter(|c| !c.is_empty())
                    && !said.is_empty()
                {
                    let _ = slack.post_private(ch, &user, &said).await;
                }
            });
            Some(StatusCode::OK.into_response())
        }
        _ => None,
    }
}

/// `POST /api/slack/commands`: the `/tangent` slash command. Answered at
/// once with nothing; forms and replies (only the person who typed it sees them) follow.
pub async fn commands(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = check_signature(&st, &headers, &body) {
        return r;
    }
    let form: HashMap<String, String> = serde_urlencoded::from_bytes(&body).unwrap_or_default();
    let f = |k: &str| form.get(k).cloned().unwrap_or_default();
    let workspace = install_key(&st.store, &f("team_id"), form.get("enterprise_id").map(String::as_str));
    let Some(slack) = Slack::for_workspace(&st.store, &st.config, &workspace, false) else {
        return reply(StatusCode::OK, json!({ "response_type": "ephemeral", "text": "This Slack workspace is not connected to Tangent." }));
    };
    if let Some(name) = form.get("channel_name").filter(|n| !matches!(n.as_str(), "directmessage" | "privategroup")) {
        remember_channel(&st.store, slack.workspace(), &f("channel_id"), name);
    }
    let cx = ctx(&st);
    if f("command") == "/ask" {
        // `/ask`: the Create Ask form, confirmed in the channel's thread.
        let (channel, user, text, trigger) = (f("channel_id"), f("user_id"), f("text"), f("trigger_id"));
        st.config.slack.tasks.spawn(async move {
            if let Err(e) = super::asks::open_form(&slack, &cx, &trigger, &channel, "", None, &user, &text, true).await {
                let _ = slack.post_private(&channel, &user, &format!("Tangent couldn't do that: {e}")).await;
            }
        });
        return StatusCode::OK.into_response();
    }
    let event = ChatEvent::Command { channel: f("channel_id"), user: f("user_id"), text: f("text"), trigger: f("trigger_id") };
    st.config.slack.tasks.spawn(async move {
        actions::handle(&slack, &cx, event).await;
    });
    StatusCode::OK.into_response()
}

// ---- OAuth -------------------------------------------------------------------------------------

fn redirect_uri(config: &crate::compat::Config) -> String {
    format!("{}/api/slack/oauth/callback", config.public_url)
}

fn new_state(store: &Store, user: &str, personal: bool) -> rusqlite::Result<String> {
    let state = uuid::Uuid::new_v4().simple().to_string();
    let now = store.now_ms();
    store.with_conn(|c| {
        c.execute("DELETE FROM chat_oauth_states WHERE created_at_ms < ?1", [now - STATE_TTL_MS])?;
        c.execute("INSERT INTO chat_oauth_states (state, provider, user_id, personal, created_at_ms) VALUES (?1, 'slack', ?2, ?3, ?4)", params![state, user, personal, now])
    })?;
    Ok(state)
}

/// The Slack page that asks to install the app (or link a person). `team` opens it on that
/// Slack workspace (re-authorizing it, or linking a person there).
pub fn authorize_url(config: &crate::compat::Config, state: &str, personal: bool, team: Option<&str>) -> String {
    let s = &config.slack;
    let mut q: Vec<(&str, String)> = vec![("client_id", s.client_id.clone().unwrap_or_default())];
    if personal {
        q.push(("user_scope", USER_SCOPES.join(",")));
    } else {
        q.push(("scope", BOT_SCOPES.join(",")));
    }
    q.push(("redirect_uri", redirect_uri(config)));
    if let Some(t) = team {
        q.push(("team", t.to_string()));
    }
    q.push(("state", state.to_string()));
    format!("{}?{}", s.authorize_url, serde_urlencoded::to_string(&q).unwrap_or_default())
}

fn page(title: &str, text: &str) -> Response {
    Html(format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'><title>{t}</title>\
         <body style='font:15px -apple-system,system-ui,sans-serif;max-width:32rem;margin:15vh auto;padding:0 1rem;color:#222'>\
         <h1 style='font-size:20px'>{t}</h1><p>{x}</p><p style='color:#888'>You can close this window and go back to Tangent.</p></body>",
        t = escape(title),
        x = escape(text)
    ))
    .into_response()
}

#[derive(serde::Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// `GET /api/slack/oauth/callback`: Slack sends the browser back here after the install (or a
/// person's link); trade the code for tokens.
pub async fn oauth_callback(State(st): State<CompatState>, Query(q): Query<Callback>) -> Response {
    let now = st.store.now_ms();
    let Some(state) = q.state.as_deref() else { return page("Slack was not connected", "The link is missing its state. Start again from Tangent's settings.") };
    let row: Option<(String, bool, i64)> = st
        .store
        .with_conn(|c| c.query_row("SELECT user_id, personal, created_at_ms FROM chat_oauth_states WHERE state = ?1 AND provider = 'slack'", [state], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional())
        .ok()
        .flatten();
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM chat_oauth_states WHERE state = ?1", [state]));
    let Some((user, personal, created)) = row.filter(|r| now - r.2 <= STATE_TTL_MS) else {
        return page("Slack was not connected", "This link has expired or was already used. Start again from Tangent's settings.");
    };
    let _ = created;
    if let Some(e) = q.error {
        return page("Slack was not connected", &format!("Slack said: {e}."));
    }
    let Some(code) = q.code else { return page("Slack was not connected", "Slack sent no code.") };
    let s = &st.config.slack;
    let form = [
        ("code", code.as_str()),
        ("client_id", s.client_id.as_deref().unwrap_or_default()),
        ("client_secret", s.client_secret.as_deref().unwrap_or_default()),
        ("redirect_uri", &redirect_uri(&st.config)),
    ];
    let body = serde_urlencoded::to_string(form).unwrap_or_default();
    let url = format!("{}/oauth.v2.access", s.api_url);
    let http = reqwest::Client::builder().timeout(Duration::from_secs(10)).build().unwrap_or_default();
    let out: Json = match http.post(&url).header("content-type", "application/x-www-form-urlencoded").body(body).send().await {
        Ok(r) => r.bytes().await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Json::Null),
        Err(e) => return page("Slack was not connected", &format!("Couldn't reach Slack: {e}")),
    };
    if out["ok"] != true {
        return page("Slack was not connected", &format!("Slack said: {}.", out["error"].as_str().unwrap_or("not ok")));
    }
    match complete_oauth(&st.store, &user, personal, &out) {
        Ok(text) => page("Slack connected", &text),
        Err(e) => page("Slack was not connected", &e.to_string()),
    }
}

/// Store what `oauth.v2.access` returned: an install (bot token, scopes) or a person's link.
pub fn complete_oauth(store: &Store, user: &str, personal: bool, out: &Json) -> anyhow::Result<String> {
    // An Enterprise Grid organization-wide install names the organization, not a workspace.
    let org = out["is_enterprise_install"] == true;
    let team = if org { out["enterprise"]["id"].as_str() } else { out["team"]["id"].as_str() }.ok_or_else(|| anyhow::anyhow!("Slack named no workspace"))?.to_string();
    let team_name = if org { out["enterprise"]["name"].as_str() } else { out["team"]["name"].as_str() }.map(str::to_string);
    let authed = out["authed_user"]["id"].as_str().map(str::to_string);
    let now = crate::time::format_ts(store.now_ms());
    let link_person = |external: &str| {
        store.with_conn(|c| {
            // One Slack account per person per workspace.
            c.execute("DELETE FROM chat_users WHERE provider = 'slack' AND workspace_id = ?1 AND user_id = ?2 AND external_user_id != ?3", params![team, user, external])?;
            c.execute(
                "INSERT INTO chat_users (provider, workspace_id, external_user_id, user_id, confirmed, dm, created_at) VALUES ('slack', ?1, ?2, ?3, 1, 0, ?4)
                 ON CONFLICT(provider, workspace_id, external_user_id) DO UPDATE SET user_id = excluded.user_id, confirmed = 1",
                params![team, external, user, now],
            )
        })
    };
    if personal {
        let external = authed.ok_or_else(|| anyhow::anyhow!("Slack named no account"))?;
        anyhow::ensure!(store.with_conn(|c| install_for(c, &team)).is_some(), "Tangent isn't installed in that Slack workspace yet");
        link_person(&external)?;
        return Ok(format!("Your Slack account in {} is linked to Tangent.", team_name.as_deref().unwrap_or("Slack")));
    }
    let token = out["access_token"].as_str().ok_or_else(|| anyhow::anyhow!("Slack returned no bot token"))?;
    let connection = crate::connections::save(
        store,
        &crate::connections::NewConnection { provider: PROVIDER, user_id: None, account: Some(&team), credentials: &json!({ "bot_token": token }), created_by: user },
    )?;
    let scopes = out["scope"].as_str().unwrap_or_default().to_string();
    store.with_conn(|c| {
        c.execute(
            "INSERT INTO chat_installs (id, provider, workspace_id, workspace_name, bot_user_id, app_id, scopes, connection_id, installed_by, unfurls, created_at, updated_at)
             VALUES (?1, 'slack', ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9, ?9)
             ON CONFLICT(provider, workspace_id) DO UPDATE SET workspace_name = excluded.workspace_name, bot_user_id = excluded.bot_user_id,
               app_id = excluded.app_id, scopes = excluded.scopes, connection_id = excluded.connection_id, updated_at = excluded.updated_at",
            params![uuid::Uuid::new_v4().to_string(), team, team_name, out["bot_user_id"].as_str(), out["app_id"].as_str(), scopes, connection, user, now],
        )
    })?;
    if let Some(a) = authed {
        link_person(&a)?;
    }
    Ok(format!("Tangent is installed in {}.", team_name.as_deref().unwrap_or("your Slack workspace")))
}

// ---- settings API ------------------------------------------------------------------------------

fn signed_in(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| err(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &user)).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match role.as_deref() {
        Some(r) if r != "guest" => Ok(user),
        _ => Err(err(StatusCode::FORBIDDEN, "guests cannot use the Slack integration")),
    }
}

fn manages(st: &CompatState, user: &str) -> bool {
    st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", user)).unwrap_or(false)
}

fn admin(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = signed_in(st, headers)?;
    if !manages(st, &user) {
        return Err(err(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace"));
    }
    Ok(user)
}

/// The installed workspace a settings call acts on: the one it names (`workspace_id`), else
/// the first installed (older apps name none).
fn current_install(store: &Store, named: Option<&str>) -> Option<Install> {
    let all = store.with_conn(installs);
    match named.map(str::trim).filter(|w| !w.is_empty()) {
        Some(w) => all.into_iter().find(|i| i.workspace_id == w),
        None => all.into_iter().next(),
    }
}

/// `current_install`, or the response that says it isn't there.
fn named_install(store: &Store, named: Option<&str>, status: StatusCode) -> Result<Install, Response> {
    current_install(store, named).ok_or_else(|| match named.filter(|w| !w.trim().is_empty()) {
        Some(w) => err(StatusCode::NOT_FOUND, format!("Slack workspace {w} isn't connected")),
        None => err(status, "Slack isn't connected"),
    })
}

/// `?workspace_id=` on GET and DELETE calls.
#[derive(serde::Deserialize, Default)]
pub struct WorkspaceQuery {
    workspace_id: Option<String>,
}

/// A JSON body that may be empty (older apps send none).
fn lenient(body: &[u8]) -> Json {
    serde_json::from_slice(body).unwrap_or(Json::Null)
}

/// My link in one workspace, as settings show it.
fn me_in(c: &Connection, workspace: &str, user: &str) -> Json {
    c.query_row(
        "SELECT external_user_id, dm, confirmed FROM chat_users WHERE provider = 'slack' AND workspace_id = ?1 AND user_id = ?2 ORDER BY confirmed DESC LIMIT 1",
        params![workspace, user],
        |r| Ok(json!({ "linked": true, "external_user_id": r.get::<_, String>(0)?, "dm": r.get::<_, bool>(1)?, "confirmed": r.get::<_, bool>(2)? })),
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or_else(|| json!({ "linked": false, "dm": false }))
}

fn subscription_json(c: &Connection, r: &rusqlite::Row<'_>) -> rusqlite::Result<Json> {
    let kind: String = r.get(2)?;
    let target: String = r.get(3)?;
    let name: Option<String> = match kind.as_str() {
        "team" => c.query_row("SELECT name FROM teams WHERE id = ?1", [&target], |r| r.get(0)).optional()?,
        "project" => c.query_row("SELECT name FROM projects WHERE id = ?1", [&target], |r| r.get(0)).optional()?,
        "view" => c.query_row("SELECT name FROM views WHERE id = ?1", [&target], |r| r.get(0)).optional()?,
        _ => c.query_row("SELECT name FROM initiatives WHERE id = ?1", [&target], |r| r.get(0)).optional()?,
    };
    Ok(json!({
        "id": r.get::<_, String>(0)?, "workspace_id": r.get::<_, String>(1)?, "target_kind": kind, "target_id": target, "target_name": name,
        "channel_id": r.get::<_, String>(4)?, "channel_name": r.get::<_, Option<String>>(5)?,
        "events": serde_json::from_str::<Json>(&r.get::<_, String>(6)?).unwrap_or(json!([])), "created_at": r.get::<_, String>(7)?,
    }))
}

fn visible_target(c: &Connection, user: &str, kind: &str, id: &str) -> bool {
    use crate::targets::Target;
    let t = match kind {
        "team" => return crate::access::Access::for_user(c, user).map(|a| a.sees_team(id)).unwrap_or(false) && c.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1", [id], |r| r.get::<_, i64>(0)).unwrap_or(0) > 0,
        "project" => Target::Project(id.into()),
        "initiative" => Target::Initiative(id.into()),
        // A saved view (INT-16): one its maker sees.
        "view" => return crate::store::read_row(c, &crate::schema::VIEWS, id).ok().flatten().is_some_and(|v| super::extras::sees_view(c, user, &v)),
        _ => return false,
    };
    let exists = match kind {
        "project" => c.query_row("SELECT COUNT(*) FROM projects WHERE id = ?1", [id], |r| r.get::<_, i64>(0)).unwrap_or(0) > 0,
        _ => c.query_row("SELECT COUNT(*) FROM initiatives WHERE id = ?1", [id], |r| r.get::<_, i64>(0)).unwrap_or(0) > 0,
    };
    exists && crate::targets::user_sees(c, user, &t).unwrap_or(false)
}

fn subscriptions_for(c: &Connection, user: &str, kind: Option<&str>, target: Option<&str>) -> Vec<Json> {
    let Ok(mut stmt) = c.prepare(
        "SELECT id, workspace_id, target_kind, target_id, channel_id, channel_name, events, created_at FROM chat_subscriptions
         WHERE provider = 'slack' AND (?1 IS NULL OR target_kind = ?1) AND (?2 IS NULL OR target_id = ?2) ORDER BY created_at",
    ) else {
        return vec![];
    };
    let rows: Vec<Json> = stmt.query_map(params![kind, target], |r| subscription_json(c, r)).map(|it| it.filter_map(Result::ok).collect()).unwrap_or_default();
    rows.into_iter().filter(|s| visible_target(c, user, s["target_kind"].as_str().unwrap_or_default(), s["target_id"].as_str().unwrap_or_default())).collect()
}

/// `GET /api/slack`: what Settings › Integrations › Slack shows.
pub async fn status(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let can_manage = manages(&st, &user);
    let base = &st.config.public_url;
    let all = st.store.with_conn(installs);
    let body = st.store.with_conn(|c| {
        let install_json = |i: &Install| {
            let health = i.connection_id.as_deref().and_then(|id| crate::connections::public_row(c, id).ok().flatten()).unwrap_or(Json::Null);
            let installer: Option<String> = i.installed_by.as_deref().and_then(|u| c.query_row("SELECT name FROM users WHERE id = ?1", [u], |r| r.get(0)).optional().ok().flatten());
            json!({
                "workspace_id": i.workspace_id, "workspace_name": i.workspace_name, "bot_user_id": i.bot_user_id, "scopes": i.scopes,
                "missing_scopes": i.missing_scopes(), "needs_reauthorize": !i.missing_scopes().is_empty(), "unfurls": i.unfurls,
                "installed_by": installer, "installed_at": i.created_at, "status": health["status"],
                "last_error": if can_manage { health["last_error"].clone() } else { Json::Null },
                "me": me_in(c, &i.workspace_id, &user),
            })
        };
        // Every install, each with my own link there; `install` and `me` (the first install's)
        // stay for apps that know only one.
        let list: Vec<Json> = all.iter().map(install_json).collect();
        let me = list.first().map(|i| i["me"].clone());
        // Asks channels of teams the caller can see only: a private team's name stays hidden.
        let access = crate::access::Access::for_user(c, &user).ok();
        let asks: Vec<Json> = c
            .prepare("SELECT a.channel_id, a.channel_name, a.team_id, t.key, t.name, a.workspace_id FROM chat_asks a JOIN teams t ON t.id = a.team_id WHERE a.provider = 'slack' ORDER BY a.created_at")
            .and_then(|mut s| {
                s.query_map([], |r| {
                    Ok(json!({
                        "channel_id": r.get::<_, String>(0)?, "channel_name": r.get::<_, Option<String>>(1)?, "team_id": r.get::<_, String>(2)?,
                        "team_key": r.get::<_, String>(3)?, "team_name": r.get::<_, String>(4)?, "workspace_id": r.get::<_, String>(5)?,
                    }))
                })
                .map(|it| it.filter_map(Result::ok).filter(|a| access.as_ref().is_some_and(|x| x.sees_team(a["team_id"].as_str().unwrap_or_default()))).collect())
            })
            .unwrap_or_default();
        json!({
            "configured": { "install": st.config.slack.can_install(), "signing": st.config.slack.signing_secret.is_some() },
            "can_manage": can_manage,
            "urls": { "events": format!("{base}/api/slack/events"), "interactions": format!("{base}/api/slack/interactions"), "commands": format!("{base}/api/slack/commands"), "redirect": redirect_uri(&st.config) },
            "bot_scopes": BOT_SCOPES,
            "install": list.first().cloned().unwrap_or(Json::Null),
            "installs": list,
            "me": me.unwrap_or_else(|| json!({ "linked": false, "dm": false })),
            "subscriptions": subscriptions_for(c, &user, None, None),
            "asks": asks,
            // Agent guidance, Workflow Builder, issue-ID links, project channels, templates and
            // the MCP address for Slack's assistant (extras.rs).
            "settings": super::extras::settings_json(c, base),
        })
    });
    reply(StatusCode::OK, body)
}

/// `POST /api/slack/install` `{workspace_id?}`: the Slack page an admin opens to install the
/// app in a workspace, or to re-authorize the named one (Slack opens on that workspace).
pub async fn start_install(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !st.config.slack.can_install() {
        return err(StatusCode::SERVICE_UNAVAILABLE, "Slack is not configured on this server: set TANGENT_SLACK_CLIENT_ID and TANGENT_SLACK_CLIENT_SECRET");
    }
    let body = lenient(&body);
    let named = body["workspace_id"].as_str().map(str::trim).filter(|w| !w.is_empty());
    let reauthorize = match named {
        Some(_) => match named_install(&st.store, named, StatusCode::NOT_FOUND) {
            Ok(_) => true,
            Err(r) => return r,
        },
        None => current_install(&st.store, None).is_some(),
    };
    match new_state(&st.store, &user, false) {
        Ok(state) => reply(StatusCode::OK, json!({ "url": authorize_url(&st.config, &state, false, named), "reauthorize": reauthorize })),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /api/slack/connect` `{workspace_id?}`: the Slack page a person opens to link their own
/// account in an installed workspace (the first, when none is named).
pub async fn start_personal(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = lenient(&body);
    let install = match named_install(&st.store, body["workspace_id"].as_str(), StatusCode::CONFLICT) {
        Ok(i) if st.config.slack.can_install() => i,
        Ok(_) => return err(StatusCode::CONFLICT, "Slack isn't connected to this workspace yet"),
        Err(r) => return r,
    };
    match new_state(&st.store, &user, true) {
        Ok(state) => reply(StatusCode::OK, json!({ "url": authorize_url(&st.config, &state, true, Some(&install.workspace_id)) })),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `DELETE /api/slack/install?workspace_id=`: disconnect one Slack workspace (the first, when
/// none is named).
pub async fn uninstall(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<WorkspaceQuery>) -> Response {
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    let i = match named_install(&st.store, q.workspace_id.as_deref(), StatusCode::NOT_FOUND) {
        Ok(i) => i,
        Err(r) => return r,
    };
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM chat_installs WHERE id = ?1", [&i.id]));
    if let Some(conn) = i.connection_id {
        let _ = crate::connections::delete(&st.store, &conn);
    }
    StatusCode::NO_CONTENT.into_response()
}

/// `PATCH /api/slack/settings` `{unfurls, workspace_id?}`.
pub async fn update_settings(State(st): State<CompatState>, headers: HeaderMap, axum::Json(body): axum::Json<Json>) -> Response {
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    let i = match named_install(&st.store, body["workspace_id"].as_str(), StatusCode::NOT_FOUND) {
        Ok(i) => i,
        Err(r) => return r,
    };
    // Everything is checked before anything changes (wave 30 fix).
    if let Err(e) = st.store.with_conn(|c| super::extras::check_settings(c, &body)) {
        return err(StatusCode::BAD_REQUEST, e);
    }
    if let Err(e) = super::extras::save_settings(&st.store, &body) {
        return err(StatusCode::BAD_REQUEST, e);
    }
    if let Some(on) = body["unfurls"].as_bool() {
        let _ = st.store.with_conn(|c| c.execute("UPDATE chat_installs SET unfurls = ?2, updated_at = ?3 WHERE id = ?1", params![i.id, on, crate::store::now()]));
    }
    status(State(st), headers).await
}

/// `PATCH /api/slack/me` `{dm, workspace_id?}`: personal notifications as direct messages from
/// one Slack workspace (the first, when none is named).
pub async fn update_me(State(st): State<CompatState>, headers: HeaderMap, axum::Json(body): axum::Json<Json>) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(dm) = body["dm"].as_bool() else { return err(StatusCode::BAD_REQUEST, "send {\"dm\": true|false}") };
    let i = match named_install(&st.store, body["workspace_id"].as_str(), StatusCode::CONFLICT) {
        Ok(i) => i,
        Err(r) => return r,
    };
    let n = st
        .store
        .with_conn(|c| c.execute("UPDATE chat_users SET dm = ?2 WHERE provider = 'slack' AND user_id = ?1 AND workspace_id = ?3", params![user, dm, i.workspace_id]))
        .unwrap_or(0);
    if n == 0 {
        return err(StatusCode::CONFLICT, "link your Slack account first");
    }
    status(State(st), headers).await
}

/// `DELETE /api/slack/me?workspace_id=`: unlink your Slack account in one workspace (the first,
/// when none is named; every link when nothing is installed).
pub async fn unlink_me(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<WorkspaceQuery>) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let workspace = match (q.workspace_id.as_deref(), current_install(&st.store, None)) {
        (None, None) => None,
        (named, _) => match named_install(&st.store, named, StatusCode::NOT_FOUND) {
            Ok(i) => Some(i.workspace_id),
            Err(r) => return r,
        },
    };
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM chat_users WHERE provider = 'slack' AND user_id = ?1 AND (?2 IS NULL OR workspace_id = ?2)", params![user, workspace]));
    StatusCode::NO_CONTENT.into_response()
}

/// `GET /api/slack/channels?workspace_id=`: one workspace's public channels, for pickers.
pub async fn channels(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<WorkspaceQuery>) -> Response {
    if let Err(r) = signed_in(&st, &headers) {
        return r;
    }
    let i = match named_install(&st.store, q.workspace_id.as_deref(), StatusCode::NOT_FOUND) {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(slack) = Slack::for_workspace(&st.store, &st.config, &i.workspace_id, false) else { return err(StatusCode::CONFLICT, "Slack's token is missing; reinstall") };
    match slack.call_form("conversations.list", &[("types", "public_channel"), ("exclude_archived", "true"), ("limit", "500")]).await {
        Ok(out) => {
            let list: Vec<Json> = out["channels"].as_array().into_iter().flatten().map(|c| json!({ "id": c["id"], "name": c["name"] })).collect();
            for c in &list {
                if let (Some(id), Some(name)) = (c["id"].as_str(), c["name"].as_str()) {
                    remember_channel(&st.store, &i.workspace_id, id, name);
                }
            }
            reply(StatusCode::OK, json!({ "channels": list }))
        }
        Err(e) => err(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

#[derive(serde::Deserialize)]
pub struct SubQuery {
    target_kind: Option<String>,
    target_id: Option<String>,
    workspace_id: Option<String>,
}

pub async fn list_subscriptions(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<SubQuery>) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let mut rows = st.store.with_conn(|c| subscriptions_for(c, &user, q.target_kind.as_deref(), q.target_id.as_deref()));
    if let Some(w) = q.workspace_id.as_deref().filter(|w| !w.is_empty()) {
        rows.retain(|r| r["workspace_id"] == w);
    }
    reply(StatusCode::OK, json!({ "subscriptions": rows }))
}

/// Events a channel can hear, per target kind.
pub fn events_for(kind: &str) -> &'static [&'static str] {
    match kind {
        "team" => &["issue_created", "issue_status", "issue_comment", "project_update"],
        "project" => &["issue_created", "issue_status", "issue_comment", "project_update", "project_status"],
        "initiative" => &["initiative_update", "initiative_status", "project_added"],
        "view" => super::extras::VIEW_EVENTS,
        _ => &[],
    }
}

fn can_route(c: &Connection, user: &str, kind: &str, target: &str) -> bool {
    match kind {
        // A team's channel: whoever manages integrations, or an owner of the team.
        "team" => {
            crate::members::allowed(c, "manage_integrations", user).unwrap_or(false)
                || c.query_row("SELECT COUNT(*) FROM team_members WHERE team_id = ?1 AND user_id = ?2 AND role = 'owner'", params![target, user], |r| r.get::<_, i64>(0)).unwrap_or(0) > 0
        }
        // A project's or initiative's bell: anyone who sees it.
        _ => visible_target(c, user, kind, target),
    }
}

/// `POST /api/slack/subscriptions` `{target_kind, target_id, channel_id, channel_name, events}`:
/// route a team's, project's or initiative's activity to a channel (an existing route for the
/// same channel is replaced). An empty `events` list removes it.
pub async fn save_subscription(State(st): State<CompatState>, headers: HeaderMap, axum::Json(body): axum::Json<Json>) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let install = match named_install(&st.store, body["workspace_id"].as_str(), StatusCode::CONFLICT) {
        Ok(i) => i,
        Err(r) => return r,
    };
    let kind = body["target_kind"].as_str().unwrap_or_default();
    let target = body["target_id"].as_str().unwrap_or_default();
    let channel = body["channel_id"].as_str().map(str::trim).unwrap_or_default();
    if !["team", "project", "initiative", "view"].contains(&kind) || target.is_empty() || channel.is_empty() {
        return err(StatusCode::BAD_REQUEST, "send target_kind (team, project, initiative or view), target_id and channel_id");
    }
    // A view's events follow its kind: issue views and project views (INBOX-27) differ.
    let allowed_events = if kind == "view" { st.store.with_conn(|c| super::extras::view_events(c, target)) } else { events_for(kind) };
    let events: Vec<String> = match body["events"].as_array() {
        Some(list) => list.iter().filter_map(Json::as_str).map(str::to_string).collect(),
        None => allowed_events.iter().map(|s| s.to_string()).collect(),
    };
    if let Some(bad) = events.iter().find(|e| !allowed_events.contains(&e.as_str())) {
        return err(StatusCode::BAD_REQUEST, format!("`{bad}` is not an event for a {kind}; use {}", allowed_events.join(", ")));
    }
    if !st.store.with_conn(|c| can_route(c, &user, kind, target)) {
        return err(StatusCode::FORBIDDEN, format!("you can't route this {kind}'s notifications"));
    }
    let now = crate::time::format_ts(st.store.now_ms());
    let res = st.store.with_conn(|c| -> rusqlite::Result<()> {
        if events.is_empty() {
            // A view route's members go with it.
            for table in ["chat_view_members", "chat_view_projects"] {
                c.execute(
                    &format!("DELETE FROM {table} WHERE subscription_id IN (SELECT id FROM chat_subscriptions WHERE provider = 'slack' AND target_kind = ?1 AND target_id = ?2 AND channel_id = ?3)"),
                    params![kind, target, channel],
                )?;
            }
            c.execute("DELETE FROM chat_subscriptions WHERE provider = 'slack' AND target_kind = ?1 AND target_id = ?2 AND channel_id = ?3", params![kind, target, channel])?;
            return Ok(());
        }
        c.execute(
            "INSERT INTO chat_subscriptions (id, provider, workspace_id, target_kind, target_id, channel_id, channel_name, events, created_by, created_at)
             VALUES (?1, 'slack', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(provider, target_kind, target_id, channel_id) DO UPDATE SET events = excluded.events, workspace_id = excluded.workspace_id,
               channel_name = COALESCE(excluded.channel_name, channel_name)",
            params![uuid::Uuid::new_v4().to_string(), install.workspace_id, kind, target, channel, body["channel_name"].as_str().map(|n| n.trim_start_matches('#')), json!(events).to_string(), user, now],
        )?;
        Ok(())
    });
    if let Err(e) = res {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    // A view route starts from the issues (or projects) in the view now: only later arrivals are news.
    if kind == "view" && !events.is_empty() {
        let now = st.store.now_ms();
        let _ = st.store.with_conn(|c| -> rusqlite::Result<()> {
            let id: String = c.query_row("SELECT id FROM chat_subscriptions WHERE provider = 'slack' AND target_kind = 'view' AND target_id = ?1 AND channel_id = ?2", params![target, channel], |r| r.get(0))?;
            let seeded: bool = c.query_row("SELECT (SELECT COUNT(*) FROM chat_view_members WHERE subscription_id = ?1) + (SELECT COUNT(*) FROM chat_view_projects WHERE subscription_id = ?1) > 0", [&id], |r| r.get(0))?;
            if seeded { Ok(()) } else { super::extras::seed_view_members(c, &id, now) }
        });
    }
    let rows = st.store.with_conn(|c| subscriptions_for(c, &user, Some(kind), Some(target)));
    reply(StatusCode::OK, json!({ "subscriptions": rows }))
}

pub async fn delete_subscription(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match signed_in(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let row: Option<(String, String)> = st.store.with_conn(|c| c.query_row("SELECT target_kind, target_id FROM chat_subscriptions WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?))).optional()).ok().flatten();
    let Some((kind, target)) = row else { return err(StatusCode::NOT_FOUND, "no such route") };
    if !st.store.with_conn(|c| can_route(c, &user, &kind, &target)) {
        return err(StatusCode::FORBIDDEN, format!("you can't route this {kind}'s notifications"));
    }
    let _ = st.store.with_conn(|c| {
        c.execute("DELETE FROM chat_view_members WHERE subscription_id = ?1", [&id])?;
        c.execute("DELETE FROM chat_view_projects WHERE subscription_id = ?1", [&id])?;
        c.execute("DELETE FROM chat_subscriptions WHERE id = ?1", [&id])
    });
    StatusCode::NO_CONTENT.into_response()
}

/// `POST /api/slack/asks` `{channel_id, channel_name, team_id}`: requests posted in the channel
/// become triage issues in the team.
pub async fn save_asks(State(st): State<CompatState>, headers: HeaderMap, axum::Json(body): axum::Json<Json>) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let install = match named_install(&st.store, body["workspace_id"].as_str(), StatusCode::CONFLICT) {
        Ok(i) => i,
        Err(r) => return r,
    };
    let channel = body["channel_id"].as_str().map(str::trim).unwrap_or_default();
    let team = body["team_id"].as_str().unwrap_or_default();
    let team_id: Option<String> = st.store.with_conn(|c| crate::lookup::team(c, team).ok().and_then(|t| t["id"].as_str().map(str::to_string)));
    let (false, Some(team_id)) = (channel.is_empty(), team_id) else { return err(StatusCode::BAD_REQUEST, "send channel_id and a team_id (or team key)") };
    let now = crate::time::format_ts(st.store.now_ms());
    let res = st.store.with_conn(|c| {
        c.execute(
            "INSERT INTO chat_asks (provider, workspace_id, channel_id, channel_name, team_id, created_by, created_at) VALUES ('slack', ?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(provider, channel_id) DO UPDATE SET team_id = excluded.team_id, workspace_id = excluded.workspace_id,
               channel_name = COALESCE(excluded.channel_name, channel_name)",
            params![install.workspace_id, channel, body["channel_name"].as_str().map(|n| n.trim_start_matches('#')), team_id, user, now],
        )
    });
    match res {
        Ok(_) => status(State(st), headers).await,
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn delete_asks(State(st): State<CompatState>, headers: HeaderMap, Path(channel): Path<String>) -> Response {
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    let _ = st.store.with_conn(|c| c.execute("DELETE FROM chat_asks WHERE provider = 'slack' AND channel_id = ?1", [&channel]));
    StatusCode::NO_CONTENT.into_response()
}

#[derive(serde::Deserialize)]
pub struct PreviewQuery {
    url: String,
}

/// `GET /api/link-preview?url=`: the card for a Tangent address, as the caller may see it.
pub async fn link_preview(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<PreviewQuery>) -> Response {
    let Some(user) = crate::api::bearer_user(&st.store, &headers) else { return err(StatusCode::UNAUTHORIZED, "send a Tangent token") };
    match st.store.with_conn(|c| crate::link_preview::preview(c, &st.config.public_url, &crate::link_preview::Reader::User(&user), &q.url)) {
        Some(p) => reply(StatusCode::OK, p.to_json()),
        None => err(StatusCode::NOT_FOUND, "no preview for that address"),
    }
}

/// A form field, for `actions`.
pub(crate) fn field(id: &str, label: &str, kind: FieldKind, optional: bool) -> Field {
    Field { id: id.into(), label: label.into(), kind, optional }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mrkdwn_round_trip() {
        assert_eq!(mrkdwn("See [TNG-1 Fix <it>](https://t.io/issue/TNG-1) & **now**"), "See <https://t.io/issue/TNG-1|TNG-1 Fix &lt;it&gt;> &amp; *now*");
        assert_eq!(mrkdwn("Hi [@Maya](tangent://user/u1)"), "Hi @Maya");
        let names: HashMap<String, String> = [("U1".to_string(), "Maya Chen".to_string())].into();
        assert_eq!(markdown("<@U1> see <https://x.io|the doc> &amp; <https://y.io> in <#C1|general>", &names), "@Maya Chen see [the doc](https://x.io) & https://y.io in #general");
    }
}
