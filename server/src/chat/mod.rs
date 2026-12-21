//! Chat connectors: the shared layer every chat product (Slack now; Teams and Discord later)
//! builds on, and the Slack adapter on top of it. See docs/integrations/slack.md.
//!
//! - **Signed requests** (`verify_v0`): the HMAC check chat products put on their callbacks,
//!   against a secret from the server's configuration, with a five-minute replay window on the
//!   store clock.
//! - **Event and interaction router** (`actions.rs`): a product adapter turns its callbacks into
//!   `ChatEvent`s (a mention, a channel message, shared links, a message action, a submitted
//!   form, a search-as-you-type query) and `actions::handle` does the Tangent side: file an
//!   issue, link a message, sync a thread reply, unfurl links, answer the bot. It talks back
//!   through the `Platform` trait.
//! - **Outbound poster** (`notify.rs`): a background task that follows the op log, like webhook
//!   delivery, and posts what channels, synced threads and people asked for: close-out messages,
//!   synced comments, team/project/initiative channel activity, personal notifications.
//!
//! Chat state is server-only (never synced): installs, people linked to chat accounts, synced
//! threads, channel subscriptions and Asks channels. Bot tokens are connection credentials
//! (`connections.rs`), encrypted at rest. Issues, comments and links a connector writes are
//! ordinary sync writes: by the linked person when the chat account is linked to one, else by
//! the connector's system user (`slack::SLACK_USER_ID`) with the chat author's name in
//! `created_as`.

pub mod actions;
pub mod asks;
pub mod extras;
pub mod notify;
pub mod slack;
// Microsoft Teams (INT-23..27) and Discord (INT-73..76).
pub mod discord;
pub mod teams;

use crate::compat::CompatState;
use axum::Router;
use axum::routing::{delete, get, post};
use hmac::{Hmac, Mac};
use rusqlite::Connection;
use serde_json::Value as Json;
use sha2::Sha256;
use std::future::Future;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_installs (
           id TEXT PRIMARY KEY,
           provider TEXT NOT NULL,
           workspace_id TEXT NOT NULL,
           workspace_name TEXT,
           bot_user_id TEXT,
           app_id TEXT,
           scopes TEXT NOT NULL DEFAULT '',
           connection_id TEXT,
           installed_by TEXT REFERENCES users(id) ON DELETE SET NULL,
           unfurls INTEGER NOT NULL DEFAULT 1,
           created_at TEXT NOT NULL,
           updated_at TEXT NOT NULL,
           UNIQUE(provider, workspace_id)
         );
         -- A chat account linked to a Tangent person, and whether they get notifications as DMs.
         CREATE TABLE IF NOT EXISTS chat_users (
           provider TEXT NOT NULL,
           workspace_id TEXT NOT NULL,
           external_user_id TEXT NOT NULL,
           user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           confirmed INTEGER NOT NULL DEFAULT 0,
           dm INTEGER NOT NULL DEFAULT 0,
           created_at TEXT NOT NULL,
           PRIMARY KEY (provider, workspace_id, external_user_id)
         );
         -- A chat thread attached to an issue. `synced`: comments mirror both ways and the
         -- thread hears when the issue closes. `last_state`: the status type it last heard.
         CREATE TABLE IF NOT EXISTS chat_threads (
           id TEXT PRIMARY KEY,
           provider TEXT NOT NULL,
           workspace_id TEXT NOT NULL,
           issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
           channel TEXT NOT NULL,
           thread_ts TEXT NOT NULL,
           synced INTEGER NOT NULL DEFAULT 1,
           permalink TEXT,
           last_state TEXT,
           created_at TEXT NOT NULL,
           UNIQUE(provider, channel, thread_ts, issue_id)
         );
         -- Which chat message mirrors which comment (both directions), so nothing echoes.
         CREATE TABLE IF NOT EXISTS chat_messages (
           provider TEXT NOT NULL,
           channel TEXT NOT NULL,
           ts TEXT NOT NULL,
           comment_id TEXT NOT NULL,
           PRIMARY KEY (provider, channel, ts)
         );
         -- A channel that hears a team's, project's or initiative's activity.
         CREATE TABLE IF NOT EXISTS chat_subscriptions (
           id TEXT PRIMARY KEY,
           provider TEXT NOT NULL,
           workspace_id TEXT NOT NULL,
           target_kind TEXT NOT NULL,
           target_id TEXT NOT NULL,
           channel_id TEXT NOT NULL,
           channel_name TEXT,
           events TEXT NOT NULL DEFAULT '[]',
           created_by TEXT REFERENCES users(id) ON DELETE SET NULL,
           created_at TEXT NOT NULL,
           UNIQUE(provider, target_kind, target_id, channel_id)
         );
         -- Asks: top-level messages in this channel become triage issues in `team_id`.
         CREATE TABLE IF NOT EXISTS chat_asks (
           provider TEXT NOT NULL,
           workspace_id TEXT NOT NULL,
           channel_id TEXT NOT NULL,
           channel_name TEXT,
           team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
           created_by TEXT REFERENCES users(id) ON DELETE SET NULL,
           created_at TEXT NOT NULL,
           PRIMARY KEY (provider, channel_id)
         );
         CREATE TABLE IF NOT EXISTS chat_oauth_states (
           state TEXT PRIMARY KEY,
           provider TEXT NOT NULL,
           user_id TEXT NOT NULL,
           personal INTEGER NOT NULL,
           created_at_ms INTEGER NOT NULL
         );
         -- Delivered event ids: a product retries a callback it thinks failed.
         CREATE TABLE IF NOT EXISTS chat_seen_events (
           provider TEXT NOT NULL,
           event_id TEXT NOT NULL,
           created_at TEXT NOT NULL,
           PRIMARY KEY (provider, event_id)
         );
         -- Channel names, learned from callbacks, channel lists and lookups, so links to chat
         -- messages can name the channel rather than show its id.
         CREATE TABLE IF NOT EXISTS chat_channels (
           provider TEXT NOT NULL,
           workspace_id TEXT NOT NULL,
           channel_id TEXT NOT NULL,
           name TEXT NOT NULL,
           updated_at TEXT NOT NULL,
           PRIMARY KEY (provider, workspace_id, channel_id)
         );
         -- The last status the poster saw for a row, to tell a status change from another edit.
         CREATE TABLE IF NOT EXISTS chat_seen_states (
           entity TEXT NOT NULL,
           id TEXT NOT NULL,
           value TEXT,
           PRIMARY KEY (entity, id)
         );",
    )?;
    extras::migrate(conn)
}

/// Background work started by chat callbacks (Slack wants an answer within 3 seconds, so Web
/// API calls run after the answer). Tests wait for it with [`Tasks::settle`].
#[derive(Default)]
pub struct Tasks {
    running: std::sync::atomic::AtomicUsize,
    idle: tokio::sync::Notify,
}

impl std::fmt::Debug for Tasks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Tasks({})", self.running.load(std::sync::atomic::Ordering::SeqCst))
    }
}

impl Tasks {
    /// Run `work` in the background.
    pub fn spawn(self: &std::sync::Arc<Self>, work: impl Future<Output = ()> + Send + 'static) {
        use std::sync::atomic::Ordering;
        self.running.fetch_add(1, Ordering::SeqCst);
        let me = self.clone();
        tokio::spawn(async move {
            work.await;
            if me.running.fetch_sub(1, Ordering::SeqCst) == 1 {
                me.idle.notify_waiters();
            }
        });
    }

    /// Wait until no background work is running.
    pub async fn settle(&self) {
        loop {
            let idle = self.idle.notified();
            if self.running.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                return;
            }
            idle.await;
        }
    }
}

/// How long a delivered event id is remembered. Slack retries a callback within minutes; a
/// week is ample, and the table stays small.
pub const SEEN_EVENTS_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// The tick's part: forget delivered event ids older than `SEEN_EVENTS_TTL_MS`.
pub(crate) fn prune_seen_events(conn: &Connection, now_ms: i64) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM chat_seen_events WHERE created_at < ?1", [crate::time::format_ts(now_ms - SEEN_EVENTS_TTL_MS)])
}

/// Replay window for signed callbacks, in seconds.
pub const SIGNATURE_WINDOW_SECS: i64 = 300;

/// Why a signed request was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum SignatureError {
    Missing,
    Stale,
    Mismatch,
}

impl SignatureError {
    pub fn message(&self) -> &'static str {
        match self {
            SignatureError::Missing => "missing signature or timestamp",
            SignatureError::Stale => "the request timestamp is more than five minutes away from the server's clock",
            SignatureError::Mismatch => "signature does not match",
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `v0=` + hex HMAC-SHA256 of `v0:<timestamp>:<body>` (Slack's request signing).
pub fn sign_v0(secret: &str, timestamp: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(format!("v0:{timestamp}:").as_bytes());
    mac.update(body);
    format!("v0={}", hex(&mac.finalize().into_bytes()))
}

/// Check a `v0=` signature over the exact body bytes, in constant time, and that the timestamp
/// is within `SIGNATURE_WINDOW_SECS` of `now_secs`.
pub fn verify_v0(secret: &str, timestamp: Option<&str>, body: &[u8], signature: Option<&str>, now_secs: i64) -> Result<(), SignatureError> {
    let (Some(ts), Some(sig)) = (timestamp, signature) else { return Err(SignatureError::Missing) };
    let Ok(when) = ts.trim().parse::<i64>() else { return Err(SignatureError::Missing) };
    if (now_secs - when).abs() > SIGNATURE_WINDOW_SECS {
        return Err(SignatureError::Stale);
    }
    let Some(hexsig) = sig.trim().strip_prefix("v0=") else { return Err(SignatureError::Mismatch) };
    if hexsig.len() % 2 != 0 {
        return Err(SignatureError::Mismatch);
    }
    let expected: Option<Vec<u8>> = (0..hexsig.len()).step_by(2).map(|i| u8::from_str_radix(&hexsig[i..i + 2], 16).ok()).collect();
    let Some(expected) = expected else { return Err(SignatureError::Mismatch) };
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(format!("v0:{}:", ts.trim()).as_bytes());
    mac.update(body);
    mac.verify_slice(&expected).map_err(|_| SignatureError::Mismatch)
}

// ---- the router's vocabulary ---------------------------------------------------------------

/// A chat callback, in product-neutral terms.
#[derive(Clone, Debug)]
pub enum ChatEvent {
    /// The bot was mentioned. `text` has the mention removed.
    Mention { channel: String, ts: String, thread_ts: Option<String>, user: String, text: String },
    /// A person's message in a channel the bot is in (top level or a thread reply).
    Message { channel: String, ts: String, thread_ts: Option<String>, user: String, text: String },
    /// Messages carrying links to this server were posted.
    LinksShared { channel: String, ts: String, links: Vec<String> },
    /// The app was removed from the chat workspace, or its tokens revoked.
    Uninstalled,
    /// "Create issue" or "Link to issue" on a message.
    MessageAction { callback: String, trigger: String, channel: String, ts: String, thread_ts: Option<String>, user: String, text: String },
    /// A form was submitted. `values` by field id; `metadata` is what the form carried.
    FormSubmitted { callback: String, user: String, values: std::collections::HashMap<String, String>, metadata: Json },
    /// Search-as-you-type in a form field.
    Suggest { field: String, query: String, user: String },
    /// The product's slash command (`/tangent <text>`). `trigger` opens a form.
    Command { channel: String, user: String, text: String, trigger: String },
}

/// What the HTTP callback answers.
#[derive(Debug)]
pub enum Reply {
    Ok,
    /// Field errors on a submitted form: field id -> message.
    FieldErrors(Vec<(String, String)>),
    /// Options for a search field: (value, label).
    Options(Vec<(String, String)>),
}

/// A form a chat product shows (a Slack modal).
#[derive(Clone, Debug)]
pub struct Form {
    pub callback: String,
    pub title: String,
    pub submit: String,
    pub metadata: Json,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub id: String,
    pub label: String,
    pub kind: FieldKind,
    pub optional: bool,
}

#[derive(Clone, Debug)]
pub enum FieldKind {
    Text { initial: String, multiline: bool },
    /// `(value, label)` options and the initial value.
    Select { options: Vec<(String, String)>, initial: Option<String> },
    /// Search the server as you type (`ChatEvent::Suggest`).
    Search { placeholder: String },
    /// One checkbox: its label and whether it starts ticked.
    Checkbox { label: String, checked: bool },
}

/// A chat person, as the product describes them.
#[derive(Clone, Debug, Default)]
pub struct Person {
    pub name: String,
    pub email: Option<String>,
    pub avatar: Option<String>,
}

/// What `actions` needs from a chat product. One value per installed workspace.
pub trait Platform: Sync {
    fn provider(&self) -> &'static str;
    fn workspace(&self) -> &str;
    /// The product's link syntax.
    fn link(&self, url: &str, label: &str) -> String;
    /// Markdown (as Tangent stores it) to the product's format.
    fn from_markdown(&self, md: &str) -> String;
    /// The product's message format to Markdown.
    fn to_markdown(&self, text: &str) -> String;
    /// Post a message; returns its id (Slack: `ts`). `author` names who wrote it, when the
    /// message speaks for a person.
    fn post(&self, channel: &str, thread: Option<&str>, text: &str, author: Option<&Person>) -> impl Future<Output = anyhow::Result<String>> + Send;
    /// A message only `user` sees.
    fn post_private(&self, channel: &str, user: &str, text: &str) -> impl Future<Output = anyhow::Result<()>> + Send;
    /// Show a form; returns its id when the product gives one (for `update_form`).
    fn open_form(&self, trigger: &str, form: &Form) -> impl Future<Output = anyhow::Result<Option<String>>> + Send;
    /// Replace an open form's contents.
    fn update_form(&self, form_id: &str, form: &Form) -> impl Future<Output = anyhow::Result<()>> + Send;
    /// Code questions require positive proof that the channel is internal.
    fn internal_code_channel(&self, _channel: &str) -> impl Future<Output = bool> + Send { async { false } }
    /// A channel's name, without the `#`, when known or the product says.
    fn channel_name(&self, channel: &str) -> impl Future<Output = Option<String>> + Send;
    fn permalink(&self, channel: &str, ts: &str) -> impl Future<Output = Option<String>> + Send;
    fn unfurl(&self, channel: &str, ts: &str, previews: &[crate::link_preview::Preview]) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn person(&self, user: &str) -> impl Future<Output = Option<Person>> + Send;
    /// Read the original sender and quote for a customer request, when supported.
    fn feedback_message(&self, _channel: &str, _ts: &str) -> impl Future<Output = Option<(Person, String)>> + Send { async { None } }
    /// Whether rich previews are on for this workspace.
    fn unfurls_enabled(&self) -> bool;
}

/// Routes: Slack's callbacks and OAuth, the settings API, and link previews.
pub fn router(state: CompatState) -> Router {
    Router::new()
        .route("/api/slack/events", post(slack::events))
        .route("/api/slack/interactions", post(slack::interactions))
        .route("/api/slack/commands", post(slack::commands))
        .route("/api/slack/oauth/callback", get(slack::oauth_callback))
        .route("/api/slack", get(slack::status))
        .route("/api/slack/install", post(slack::start_install).delete(slack::uninstall))
        .route("/api/slack/connect", post(slack::start_personal))
        .route("/api/slack/settings", axum::routing::patch(slack::update_settings))
        .route("/api/slack/me", axum::routing::patch(slack::update_me).delete(slack::unlink_me))
        .route("/api/slack/channels", get(slack::channels))
        .route("/api/slack/subscriptions", get(slack::list_subscriptions).post(slack::save_subscription))
        .route("/api/slack/subscriptions/{id}", delete(slack::delete_subscription))
        .route("/api/slack/asks", post(slack::save_asks))
        .route("/api/slack/asks/{channel}", delete(slack::delete_asks))
        // Asks in Slack (asks.rs): options, per-channel configuration and channel options.
        .route("/api/slack/asks-config", get(asks::get_config).patch(asks::patch_config))
        .route("/api/slack/asks-channels", post(asks::add_channel))
        .route("/api/slack/asks-channels/refresh", post(asks::refresh_channels))
        .route("/api/slack/asks-channels/{id}", axum::routing::patch(asks::patch_channel))
        .route("/api/link-preview", get(slack::link_preview))
        // The same previews for Notion's Link Preview connection (INT-79).
        .merge(crate::notion::routes())
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v0_signatures_check_body_secret_and_time() {
        let body = b"token=x&payload=%7B%7D";
        let sig = sign_v0("s3cret", "1700000000", body);
        assert!(sig.starts_with("v0="));
        assert_eq!(verify_v0("s3cret", Some("1700000000"), body, Some(&sig), 1_700_000_100), Ok(()));
        assert_eq!(verify_v0("other", Some("1700000000"), body, Some(&sig), 1_700_000_100), Err(SignatureError::Mismatch));
        assert_eq!(verify_v0("s3cret", Some("1700000000"), b"tampered", Some(&sig), 1_700_000_100), Err(SignatureError::Mismatch));
        assert_eq!(verify_v0("s3cret", Some("1700000000"), body, Some(&sig), 1_700_000_301), Err(SignatureError::Stale));
        assert_eq!(verify_v0("s3cret", None, body, Some(&sig), 1_700_000_000), Err(SignatureError::Missing));
        assert_eq!(verify_v0("s3cret", Some("1700000000"), body, Some("v0=zz"), 1_700_000_000), Err(SignatureError::Mismatch));
    }
}
