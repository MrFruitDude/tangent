//! Email Asks (ASK-24 to ASK-29, ASK-36) and the outgoing mail that Asks threads share with the
//! portal (ASK-35).
//!
//! - **Intake address** (`ask_email_channels`): an intake channel of kind `email`
//!   (asks.rs) gets a generated address `<alias>@<TANGENT_INBOUND_EMAIL_DOMAIN>` and files into
//!   one team, with an optional standard template (form templates are refused).
//!   Mail reaches it through the provider webhooks (email_intake.rs) or the SMTP listener
//!   (smtp_intake.rs): `email_intake::file` hands every email to [`receive`] first. The subject
//!   (without `Re:`/`Fwd:`) becomes the title and the body the description; the Ask is filed
//!   through `asks::file_ask` like every channel, so it lands in the team's triage.
//!   People with `manage_asks` add and delete addresses; members who see the team change its
//!   team, template, reply syncing and customer requests.
//! - **Forwarding** (ASK-25): a company mailbox forwards to the generated address. The settings
//!   answer carries guidance per provider, and Gmail's forwarding confirmation mail is kept (not
//!   filed) so its code can be read back in settings.
//! - **Reply sender** (ASK-26): replies come from the company address once its domain passes the
//!   DNS checks (ownership TXT, SPF, DKIM, DMARC with relaxed alignment; `verify_domain`, against
//!   `identity::dns::Resolver`); otherwise from the server's default sender
//!   (`TANGENT_ASKS_FROM`, else `TANGENT_MAIL_FROM`), with Reply-To pointing back at intake.
//! - **Synced thread** (ASK-27): each Ask filed by email gets a thread on its issue: a root comment
//!   with the requester's message (`ask_threads`). A reply email (matched by `In-Reply-To` /
//!   `References` against `ask_messages`, or the `+<ask>` tag) from the requester becomes a reply
//!   in that thread with the quoted history trimmed ([`trim_quoted`]); a reply someone posts in
//!   that thread is emailed to the requester ([`run_once`] follows the op log).
//! - **Auto-replies** (ASK-28): per address, on create, completion and cancelation, each on or
//!   off with editable text (`{requester_name}`, `{identifier}`, `{issue_title}`, `{team}`).
//! - **Customers** (ASK-29): with customer requests on (and customer tracking on in the
//!   workspace), the sender's domain records the request on the customer with that domain.
//! - **Reopen** (ASK-36): a reply to a completed or canceled request moves the issue back to the
//!   team's triage (or its default status when triage is off).
//!
//! Outgoing mail is queued in `ask_messages` and sent by [`run_once`] through [`AskMailer`]
//! (SMTP from `TANGENT_SMTP_URL`, `.eml` files in `TANGENT_DEV_MAIL_DIR`, or a capture for tests).
//! Errors kept on a message never contain its body.

use crate::asks;
use crate::audit::{self, Origin};
use crate::auth::AuthConfig;
use crate::compat::Config;
use crate::email_intake::Email;
use crate::inbound::INBOUND_USER_ID;
use crate::store::{Mutation, Store};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::sync::{Arc, Mutex};

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS ask_email_channels (
  channel_id TEXT PRIMARY KEY REFERENCES intake_channels(id) ON DELETE CASCADE,
  alias TEXT NOT NULL UNIQUE,
  sync_replies INTEGER NOT NULL DEFAULT 1,
  customer_requests INTEGER NOT NULL DEFAULT 0,
  reply_created INTEGER NOT NULL DEFAULT 1,
  reply_completed INTEGER NOT NULL DEFAULT 1,
  reply_canceled INTEGER NOT NULL DEFAULT 1,
  created_text TEXT,
  completed_text TEXT,
  canceled_text TEXT,
  sender_address TEXT,
  forwarding_address TEXT,
  forwarding_confirmation TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ask_sender_domains (
  domain TEXT PRIMARY KEY,
  token TEXT NOT NULL,
  records TEXT NOT NULL DEFAULT '[]',
  verified INTEGER NOT NULL DEFAULT 0,
  checked_at TEXT,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ask_threads (
  ask_id TEXT PRIMARY KEY,
  issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
  channel_id TEXT NOT NULL,
  root_comment_id TEXT NOT NULL,
  subject TEXT NOT NULL,
  completed_at TEXT,
  canceled_at TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ask_threads_issue ON ask_threads(issue_id);
CREATE INDEX IF NOT EXISTS ask_threads_root ON ask_threads(root_comment_id);
CREATE TABLE IF NOT EXISTS ask_messages (
  id TEXT PRIMARY KEY,
  ask_id TEXT NOT NULL,
  direction TEXT NOT NULL,
  kind TEXT NOT NULL,
  message_id TEXT NOT NULL,
  comment_id TEXT,
  from_addr TEXT,
  reply_to TEXT,
  to_addr TEXT,
  subject TEXT,
  body TEXT,
  in_reply_to TEXT,
  refs TEXT,
  state TEXT NOT NULL,
  error TEXT,
  attempts INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  sent_at TEXT
);
CREATE INDEX IF NOT EXISTS ask_messages_ask ON ask_messages(ask_id, created_at);
CREATE INDEX IF NOT EXISTS ask_messages_mid ON ask_messages(message_id);
CREATE TABLE IF NOT EXISTS ask_mail_cursor (id INTEGER PRIMARY KEY CHECK (id = 1), seq INTEGER NOT NULL);
"#;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)?;
    // Follow the op log from where it ends now: what exists already is not news.
    conn.execute("INSERT OR IGNORE INTO ask_mail_cursor (id, seq) SELECT 1, COALESCE(MAX(seq), 0) FROM ops", [])?;
    Ok(())
}

/// Shared by the email and portal routes.
#[derive(Clone)]
pub struct AskState {
    pub store: Arc<Store>,
    pub compat: Arc<Config>,
    pub auth: Arc<AuthConfig>,
}

// ---- outgoing mail ----------------------------------------------------------------------------

/// One email to a requester.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub from: String,
    pub reply_to: Option<String>,
    pub to: String,
    pub subject: String,
    pub body: String,
    /// Without angle brackets.
    pub message_id: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// An automatic message (`Auto-Submitted: auto-replied`).
    pub auto: bool,
}

pub enum AskMailer {
    Smtp(lettre::AsyncSmtpTransport<lettre::Tokio1Executor>),
    Dir(lettre::AsyncFileTransport<lettre::Tokio1Executor>),
    /// Tests: messages are kept in memory.
    Capture(Arc<Mutex<Vec<Outgoing>>>),
    None,
}

impl AskMailer {
    /// `TANGENT_SMTP_URL`, else `TANGENT_DEV_MAIL_DIR`, else not configured.
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().filter(|s| !s.trim().is_empty());
        if let Some(url) = var("TANGENT_SMTP_URL") {
            return match lettre::AsyncSmtpTransport::<lettre::Tokio1Executor>::from_url(&url) {
                Ok(t) => AskMailer::Smtp(t.build()),
                Err(_) => {
                    tracing::error!("Asks email is not configured: TANGENT_SMTP_URL is not a valid SMTP URL");
                    AskMailer::None
                }
            };
        }
        if let Some(dir) = var("TANGENT_DEV_MAIL_DIR") {
            let _ = std::fs::create_dir_all(&dir);
            return AskMailer::Dir(lettre::AsyncFileTransport::<lettre::Tokio1Executor>::new(dir));
        }
        AskMailer::None
    }

    pub fn capture() -> (Self, Arc<Mutex<Vec<Outgoing>>>) {
        let sent = Arc::new(Mutex::new(vec![]));
        (AskMailer::Capture(sent.clone()), sent)
    }

    pub fn kind(&self) -> &'static str {
        match self {
            AskMailer::Smtp(_) => "smtp",
            AskMailer::Dir(_) => "dev_mail_dir",
            AskMailer::Capture(_) => "test",
            AskMailer::None => "not_configured",
        }
    }

    fn message(m: &Outgoing) -> Result<lettre::Message, String> {
        use lettre::message::header::{ContentTransferEncoding, ContentType, HeaderName, HeaderValue};
        use lettre::message::{Body, Mailbox};
        let from: Mailbox = m.from.parse().map_err(|_| "the sender is not a valid address".to_string())?;
        let to: Mailbox = m.to.parse().map_err(|_| "the requester's address is not deliverable".to_string())?;
        let mut b = lettre::Message::builder().from(from).to(to).subject(m.subject.clone()).message_id(Some(format!("<{}>", m.message_id)));
        if let Some(r) = m.reply_to.as_deref().and_then(|r| r.parse::<Mailbox>().ok()) {
            b = b.reply_to(r);
        }
        if let Some(irt) = &m.in_reply_to {
            b = b.in_reply_to(format!("<{irt}>"));
        }
        if !m.references.is_empty() {
            b = b.references(m.references.iter().map(|r| format!("<{r}>")).collect::<Vec<_>>().join(" "));
        }
        if m.auto {
            b = b.raw_header(HeaderValue::new(HeaderName::new_from_ascii_str("Auto-Submitted"), "auto-replied".into()));
        }
        let body = Body::new_with_encoding(m.body.clone(), ContentTransferEncoding::SevenBit).unwrap_or_else(|_| Body::new(m.body.clone()));
        b.header(ContentType::TEXT_PLAIN).body(body).map_err(|_| "could not build the email".to_string())
    }

    /// Send one message. The error never contains the body.
    pub async fn send(&self, m: &Outgoing) -> Result<(), String> {
        use lettre::AsyncTransport;
        match self {
            AskMailer::Smtp(t) => {
                let msg = Self::message(m)?;
                t.send(msg).await.map(|_| ()).map_err(|e| if e.is_permanent() { "the mail server refused the message".into() } else { "the mail server could not be reached".into() })
            }
            AskMailer::Dir(t) => {
                let msg = Self::message(m)?;
                t.send(msg).await.map(|_| ()).map_err(|_| "could not write the email file".to_string())
            }
            AskMailer::Capture(sent) => {
                Self::message(m)?;
                sent.lock().unwrap_or_else(|e| e.into_inner()).push(m.clone());
                Ok(())
            }
            AskMailer::None => Err("email is not configured on this server".into()),
        }
    }
}

/// The default sender address: `TANGENT_ASKS_FROM`, else `TANGENT_MAIL_FROM`, else the built-in one.
pub fn default_sender() -> String {
    let raw = std::env::var("TANGENT_ASKS_FROM").ok().filter(|s| !s.trim().is_empty()).or_else(|| std::env::var("TANGENT_MAIL_FROM").ok().filter(|s| !s.trim().is_empty())).unwrap_or_else(|| crate::auth::mail::DEFAULT_FROM.into());
    match crate::mime::addresses(&raw).into_iter().next() {
        Some((_, a)) => a,
        None => raw.trim().trim_matches(['<', '>']).to_string(),
    }
}

fn domain_of(addr: &str) -> String {
    addr.rsplit_once('@').map(|(_, d)| d.to_ascii_lowercase()).unwrap_or_default()
}

fn mailbox(name: &str, addr: &str) -> String {
    let clean: String = name.chars().filter(|c| !matches!(c, '"' | '<' | '>' | '\\' | '\r' | '\n')).collect();
    if clean.trim().is_empty() { addr.to_string() } else { format!("\"{}\" <{addr}>", clean.trim()) }
}

/// Who a thread's mail comes from: `(From, Reply-To)`. The company address when its domain is
/// verified, else the default sender with Reply-To pointing back at intake.
pub fn sender_for(c: &Connection, cfg: &Config, channel_id: &str) -> rusqlite::Result<(String, Option<String>)> {
    let name: String = c.query_row("SELECT name FROM intake_channels WHERE id = ?1", [channel_id], |r| r.get(0)).optional()?.unwrap_or_else(|| "Requests".into());
    let email: Option<(String, Option<String>, Option<String>)> =
        c.query_row("SELECT alias, sender_address, forwarding_address FROM ask_email_channels WHERE channel_id = ?1", [channel_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let (intake, custom, forwarding) = match email {
        Some((alias, sender, fwd)) => (crate::inbound::email_address(cfg, &alias), sender, fwd),
        None => {
            // A portal page: the portal's sender address and intake alias.
            let p = crate::ask_portal::settings(c)?;
            let custom = p.sender_address.clone();
            (crate::inbound::email_address(cfg, &p.alias), custom, None)
        }
    };
    let display = if c.query_row("SELECT kind FROM intake_channels WHERE id = ?1", [channel_id], |r| r.get::<_, String>(0)).optional()?.as_deref() == Some("portal") {
        workspace_name(c)
    } else {
        name
    };
    if let Some(addr) = custom.filter(|a| a.contains('@'))
        && domain_verified(c, &domain_of(&addr))?
    {
        return Ok((mailbox(&display, &addr), Some(addr)));
    }
    let reply_to = forwarding.filter(|f| f.contains('@')).or(intake);
    Ok((mailbox(&display, &default_sender()), reply_to))
}

fn workspace_name(c: &Connection) -> String {
    c.query_row("SELECT name FROM workspace LIMIT 1", [], |r| r.get(0)).unwrap_or_else(|_| "Tangent".into())
}

pub fn domain_verified(c: &Connection, domain: &str) -> rusqlite::Result<bool> {
    Ok(c.query_row("SELECT verified FROM ask_sender_domains WHERE domain = ?1", [domain], |r| r.get::<_, bool>(0)).optional()?.unwrap_or(false))
}

/// Queue one message to an Ask's requester in its thread. Returns the message row id, or
/// `None` when the Ask has no thread or no requester email.
pub fn queue(c: &Connection, cfg: &Config, ask_id: &str, kind: &str, subject: Option<String>, body: String, comment_id: Option<&str>, now: &str) -> rusqlite::Result<Option<String>> {
    let ask: Option<(Option<String>, String)> = c.query_row("SELECT requester_email, channel_id FROM asks WHERE id = ?1", [ask_id], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default()))).optional()?;
    let Some((Some(to), channel)) = ask else { return Ok(None) };
    let Some(thread_subject) = c.query_row("SELECT subject FROM ask_threads WHERE ask_id = ?1", [ask_id], |r| r.get::<_, String>(0)).optional()? else { return Ok(None) };
    let (from, reply_to) = sender_for(c, cfg, &channel)?;
    let ids: Vec<String> = c.prepare("SELECT message_id FROM ask_messages WHERE ask_id = ?1 ORDER BY created_at, rowid")?.query_map([ask_id], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let references: Vec<String> = ids.iter().rev().take(20).rev().cloned().collect();
    let from_addr = crate::mime::addresses(&from).into_iter().next().map(|(_, a)| a).unwrap_or_default();
    let domain = Some(domain_of(&from_addr)).filter(|d| !d.is_empty()).unwrap_or_else(|| "tangent.invalid".into());
    let message_id = format!("ask-{}-{}@{domain}", &ask_id[..ask_id.len().min(8)], uuid::Uuid::new_v4().simple());
    let subject = subject.unwrap_or_else(|| if thread_subject.to_ascii_lowercase().starts_with("re:") { thread_subject.clone() } else { format!("Re: {thread_subject}") });
    let id = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO ask_messages (id, ask_id, direction, kind, message_id, comment_id, from_addr, reply_to, to_addr, subject, body, in_reply_to, refs, state, created_at) \
         VALUES (?1, ?2, 'out', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'queued', ?13)",
        params![id, ask_id, kind, message_id, comment_id, from, reply_to, to, subject, body, ids.last(), serde_json::to_string(&references).unwrap_or_default(), now],
    )?;
    Ok(Some(id))
}

/// Send what is queued. Returns how many went out.
pub async fn deliver(store: &Store, mailer: &AskMailer) -> usize {
    let queued: Vec<(String, Outgoing)> = store.with_conn(|c| {
        c.prepare("SELECT id, from_addr, reply_to, to_addr, subject, body, message_id, in_reply_to, refs, kind FROM ask_messages WHERE direction = 'out' AND state = 'queued' AND attempts < 3 ORDER BY created_at, rowid LIMIT 200")
            .and_then(|mut s| {
                s.query_map([], |r| {
                    let refs: Vec<String> = serde_json::from_str(&r.get::<_, Option<String>>(8)?.unwrap_or_default()).unwrap_or_default();
                    let kind: String = r.get(9)?;
                    Ok((
                        r.get(0)?,
                        Outgoing {
                            from: r.get(1)?,
                            reply_to: r.get(2)?,
                            to: r.get(3)?,
                            subject: r.get(4)?,
                            body: r.get(5)?,
                            message_id: r.get(6)?,
                            in_reply_to: r.get(7)?,
                            references: refs,
                            auto: kind.starts_with("auto_") || kind == "confirmation",
                        },
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()
            })
            .unwrap_or_default()
    });
    let mut n = 0;
    for (id, m) in queued {
        let result = mailer.send(&m).await;
        let now = crate::time::format_ts(store.now_ms());
        store.with_conn(|c| match &result {
            Ok(()) => c.execute("UPDATE ask_messages SET state = 'sent', sent_at = ?1, error = NULL, attempts = attempts + 1 WHERE id = ?2", params![now, id]),
            // Without a mail server nothing can go out: say so once and stop trying.
            Err(e) if matches!(mailer, AskMailer::None) => c.execute("UPDATE ask_messages SET state = 'unsent', error = ?1, attempts = attempts + 1 WHERE id = ?2", params![e, id]),
            Err(e) => c.execute("UPDATE ask_messages SET error = ?1, attempts = attempts + 1, state = CASE WHEN attempts + 1 >= 3 THEN 'failed' ELSE 'queued' END WHERE id = ?2", params![e, id]),
        })
        .ok();
        if result.is_ok() {
            n += 1;
        }
    }
    n
}

/// Follow the op log: replies posted in a synced thread and completed or canceled requests
/// queue mail. Then send what is queued.
pub async fn run_once(store: &Store, cfg: &Config, mailer: &AskMailer) -> usize {
    loop {
        let last: i64 = store.with_conn(|c| c.query_row("SELECT seq FROM ask_mail_cursor WHERE id = 1", [], |r| r.get(0)).unwrap_or(0));
        let Ok(batch) = store.ops_since(last, 500) else { break };
        let Some(end) = batch.last().map(|o| o.seq) else { break };
        store.with_conn(|c| {
            let now = crate::time::format_ts(store.now_ms());
            for op in &batch {
                if let Err(e) = plan(c, cfg, op, &now) {
                    tracing::warn!("Asks mail planning failed: {e}");
                }
            }
            let _ = c.execute("UPDATE ask_mail_cursor SET seq = ?1 WHERE id = 1", [end]);
        });
    }
    deliver(store, mailer).await
}

/// Run every few seconds and on every write.
pub fn spawn(store: Arc<Store>, cfg: Arc<Config>, mailer: AskMailer) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    tokio::spawn(async move {
        loop {
            run_once(&store, &cfg, &mailer).await;
            tokio::select! {
                r = rx.recv() => {
                    if matches!(r, Err(tokio::sync::broadcast::error::RecvError::Closed)) { return; }
                }
                _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {}
            }
        }
    })
}

fn person_name(c: &Connection, id: &str) -> String {
    c.query_row("SELECT name FROM users WHERE id = ?1", [id], |r| r.get(0)).unwrap_or_else(|_| "Someone".into())
}

/// Whether an address syncs its thread both ways. Portal pages have no switch: always on.
fn sync_replies(c: &Connection, channel_id: &str) -> rusqlite::Result<bool> {
    Ok(c.query_row("SELECT sync_replies FROM ask_email_channels WHERE channel_id = ?1", [channel_id], |r| r.get(0)).optional()?.unwrap_or(true))
}

fn plan(c: &Connection, cfg: &Config, op: &crate::store::Op, now: &str) -> rusqlite::Result<()> {
    match (op.entity.as_str(), op.kind.as_str()) {
        ("comments", "upsert") => {
            let actor = op.actor_id.clone().unwrap_or_default();
            let row: Option<(Option<String>, String)> = c.query_row("SELECT parent_id, body FROM comments WHERE id = ?1", [&op.id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            let Some((Some(parent), body)) = row else { return Ok(()) };
            let Some((ask, channel)) = c.query_row("SELECT ask_id, channel_id FROM ask_threads WHERE root_comment_id = ?1", [&parent], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional()? else { return Ok(()) };
            // "Sync replies" off stops both directions: nothing posted in the thread is emailed.
            if !sync_replies(c, &channel)? {
                return Ok(());
            }
            // Replies that came in by email, and the server's own, are not sent back.
            let kind: Option<String> = c.query_row("SELECT kind FROM users WHERE id = ?1", [&actor], |r| r.get(0)).optional()?;
            if actor.is_empty() || kind.as_deref() != Some("person") {
                return Ok(());
            }
            let seen: i64 = c.query_row("SELECT COUNT(*) FROM ask_messages WHERE comment_id = ?1", [&op.id], |r| r.get(0))?;
            if seen > 0 {
                return Ok(());
            }
            let identifier = identifier_of_ask(c, &ask)?;
            let text = format!("{}\n\n--\n{} · {identifier}\nReply to this email to answer.\n", body.trim(), person_name(c, &actor));
            queue(c, cfg, &ask, "comment", None, text, Some(&op.id), now)?;
        }
        ("issues", "upsert") => {
            let threads: Vec<(String, String, Option<String>, Option<String>)> = c
                .prepare("SELECT ask_id, channel_id, completed_at, canceled_at FROM ask_threads WHERE issue_id = ?1")?
                .query_map([&op.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<Result<_, _>>()?;
            if threads.is_empty() {
                return Ok(());
            }
            let (completed, canceled): (Option<String>, Option<String>) = c.query_row("SELECT completed_at, canceled_at FROM issues WHERE id = ?1", [&op.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            for (ask, channel, seen_completed, seen_canceled) in threads {
                let cfg_row = auto_replies(c, &channel)?;
                if let Some(at) = &completed
                    && seen_completed.as_deref() != Some(at)
                {
                    c.execute("UPDATE ask_threads SET completed_at = ?1 WHERE ask_id = ?2", params![at, ask])?;
                    if let Some(r) = cfg_row.as_ref().filter(|r| r.completed.0) {
                        let text = fill(c, &ask, &r.completed.1)?;
                        queue(c, cfg, &ask, "auto_completed", None, text, None, now)?;
                    }
                }
                if let Some(at) = &canceled
                    && seen_canceled.as_deref() != Some(at)
                {
                    c.execute("UPDATE ask_threads SET canceled_at = ?1 WHERE ask_id = ?2", params![at, ask])?;
                    if let Some(r) = cfg_row.as_ref().filter(|r| r.canceled.0) {
                        let text = fill(c, &ask, &r.canceled.1)?;
                        queue(c, cfg, &ask, "auto_canceled", None, text, None, now)?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

// ---- auto-replies -----------------------------------------------------------------------------

pub const DEFAULT_CREATED: &str = "Hi {requester_name},\n\nThanks for writing in. Your request is filed as {identifier}: {issue_title}. The {team} team will follow up here.\n\nReply to this email to add anything.\n";
pub const DEFAULT_COMPLETED: &str = "Hi {requester_name},\n\n{identifier} ({issue_title}) is done.\n\nIf something is still not right, reply to this email and the request opens again.\n";
pub const DEFAULT_CANCELED: &str = "Hi {requester_name},\n\n{identifier} ({issue_title}) was closed without changes.\n\nReply to this email if you would like the team to look again.\n";

pub struct AutoReplies {
    pub created: (bool, String),
    pub completed: (bool, String),
    pub canceled: (bool, String),
}

/// An email address's auto-replies (`None` for channels without them, such as portal pages).
pub fn auto_replies(c: &Connection, channel_id: &str) -> rusqlite::Result<Option<AutoReplies>> {
    c.query_row(
        "SELECT reply_created, created_text, reply_completed, completed_text, reply_canceled, canceled_text FROM ask_email_channels WHERE channel_id = ?1",
        [channel_id],
        |r| {
            let t = |i: usize, d: &str| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| d.to_string())) };
            Ok(AutoReplies { created: (r.get(0)?, t(1, DEFAULT_CREATED)?), completed: (r.get(2)?, t(3, DEFAULT_COMPLETED)?), canceled: (r.get(4)?, t(5, DEFAULT_CANCELED)?) })
        },
    )
    .optional()
}

fn identifier_of_ask(c: &Connection, ask: &str) -> rusqlite::Result<String> {
    let issue: String = c.query_row("SELECT issue_id FROM asks WHERE id = ?1", [ask], |r| r.get(0))?;
    Ok(crate::lookup::issue(c, &issue).map(|i| crate::lookup::identifier(c, &i)).unwrap_or_default())
}

/// Fill the placeholders of an auto-reply or reply format.
pub fn fill(c: &Connection, ask: &str, text: &str) -> rusqlite::Result<String> {
    let (issue, name, email): (String, Option<String>, Option<String>) = c.query_row("SELECT issue_id, requester_name, requester_email FROM asks WHERE id = ?1", [ask], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let row = crate::lookup::issue(c, &issue).ok();
    let identifier = row.as_ref().map(|i| crate::lookup::identifier(c, i)).unwrap_or_default();
    let title = row.as_ref().and_then(|i| i["title"].as_str().map(str::to_string)).unwrap_or_default();
    let team: String = row.as_ref().and_then(|i| i["team_id"].as_str()).and_then(|t| c.query_row("SELECT name FROM teams WHERE id = ?1", [t], |r| r.get(0)).optional().ok().flatten()).unwrap_or_default();
    let who = name.or_else(|| email.map(|e| e.split('@').next().unwrap_or_default().to_string())).unwrap_or_else(|| "there".into());
    Ok(text.replace("{requester_name}", &who).replace("{identifier}", &identifier).replace("{issue_title}", &title).replace("{team}", &team))
}

// ---- inbound ----------------------------------------------------------------------------------

/// Cut the quoted history off a reply: everything from the first attribution line ("On … wrote:",
/// "-----Original Message-----", an Outlook "From:/Sent:" header block, a German or French
/// attribution), and trailing `>` lines.
pub fn trim_quoted(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let lines: Vec<&str> = text.lines().collect();
    let lower: Vec<String> = lines.iter().map(|l| l.trim().to_lowercase()).collect();
    let mut cut = lines.len();
    for i in 0..lines.len() {
        let l = &lower[i];
        let next = lower.get(i + 1).map(String::as_str).unwrap_or("");
        let wrote = |s: &str| s.ends_with(':') && [" wrote", "schrieb", "a écrit", "escribió"].iter().any(|w| s.contains(w));
        let attribution = ((l.starts_with("on ") || l.starts_with("am ") || l.starts_with("le ") || l.starts_with("el ")) && (wrote(l) || wrote(next)))
            || l.starts_with("-----original message-----")
            || l.starts_with("-------- original message")
            || (l.starts_with("from:") && lower.iter().skip(i + 1).take(4).any(|n| n.starts_with("sent:") || n.starts_with("date:")))
            || (l.chars().all(|c| c == '_') && l.len() >= 20 && next.starts_with("from:"));
        if attribution {
            cut = i;
            break;
        }
    }
    let mut kept: Vec<&str> = lines[..cut].to_vec();
    while kept.last().is_some_and(|l| l.trim().is_empty() || l.trim_start().starts_with('>')) {
        kept.pop();
    }
    kept.join("\n").trim().to_string()
}

/// The Ask address (or the portal's) an email was sent to, and the `+tag` after its alias.
fn ask_address(c: &Connection, cfg: &Config, recipients: &[String]) -> rusqlite::Result<Option<(Option<String>, String, Option<String>)>> {
    let portal_alias = crate::ask_portal::settings(c)?.alias;
    for r in recipients {
        let r = r.trim().trim_matches(['<', '>']).to_ascii_lowercase();
        let Some((local, domain)) = r.rsplit_once('@') else { continue };
        if let Some(d) = cfg.inbound_email_domain.as_deref()
            && domain != d
        {
            continue;
        }
        let (alias, tag) = match local.split_once('+') {
            Some((a, t)) => (a, Some(t.to_string())),
            None => (local, None),
        };
        if let Some(ch) = c.query_row("SELECT channel_id FROM ask_email_channels WHERE alias = ?1", [alias], |r| r.get::<_, String>(0)).optional()? {
            return Ok(Some((Some(ch), r.clone(), tag)));
        }
        if alias == portal_alias {
            return Ok(Some((None, r.clone(), tag)));
        }
    }
    Ok(None)
}

fn strip_id(m: &str) -> String {
    m.trim().trim_matches(['<', '>']).to_string()
}

/// Whether the SMTP listener should take mail for `recipient` (an Ask or portal address).
pub fn accepts(store: &Store, cfg: &Config, recipient: &str) -> bool {
    store.with_conn(|c| ask_address(c, cfg, &[recipient.to_string()])).ok().flatten().is_some()
}

type Answer = Result<(StatusCode, Json), (StatusCode, String)>;

/// An email for an Ask address: a new Ask, a reply in a synced thread, or Gmail's forwarding
/// confirmation. `None` when the email is not for an Ask address (team and template addresses
/// file as before).
pub fn receive(store: &Store, cfg: &Config, email: &Email) -> Option<Answer> {
    let found = store.with_conn(|c| ask_address(c, cfg, &email.recipients)).ok().flatten()?;
    Some(receive_at(store, cfg, email, found))
}

fn receive_at(store: &Store, cfg: &Config, email: &Email, (channel, address, tag): (Option<String>, String, Option<String>)) -> Answer {
    let internal = |e: rusqlite::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    let from = email.from.clone();
    let gmail_confirmation = channel.is_some() && from.as_ref().is_some_and(|(_, a)| a.eq_ignore_ascii_case("forwarding-noreply@google.com"));
    // Out-of-office and other automatic mail never becomes a request or a thread reply, and
    // never reopens one: answering it could loop with the sender's own auto-responder.
    if email.automatic && !gmail_confirmation {
        return Ok((StatusCode::OK, json!({ "skipped": "an automatic reply (Auto-Submitted, Precedence or X-Autoreply); not filed", "address": address })));
    }
    // A reply in a synced thread: by Message-ID first, then by the `+<ask>` tag. Either way the
    // thread must belong to the address the reply was sent to.
    let mut thread: Option<String> = None;
    let same_channel = |c: &Connection, ask: &str| -> rusqlite::Result<bool> {
        let thread_channel: Option<String> = c.query_row("SELECT channel_id FROM ask_threads WHERE ask_id = ?1", [ask], |r| r.get(0)).optional()?;
        let Some(tc) = thread_channel else { return Ok(false) };
        Ok(match &channel {
            Some(ch) => &tc == ch,
            // The portal's address takes replies to portal requests only.
            None => c.query_row("SELECT kind FROM intake_channels WHERE id = ?1", [&tc], |r| r.get::<_, String>(0)).optional()?.as_deref() == Some("portal"),
        })
    };
    for r in &email.references {
        let id = strip_id(r);
        let found = store
            .with_conn(|c| -> rusqlite::Result<Option<String>> {
                let asks: Vec<String> = c.prepare("SELECT DISTINCT ask_id FROM ask_messages WHERE message_id = ?1")?.query_map([&id], |r| r.get(0))?.collect::<Result<_, _>>()?;
                for ask in asks {
                    if same_channel(c, &ask)? {
                        return Ok(Some(ask));
                    }
                }
                Ok(None)
            })
            .map_err(internal)?;
        if found.is_some() {
            thread = found;
            break;
        }
    }
    // The tag is an Ask id (or its first 8+ characters): only the characters an id has, matched
    // as a literal prefix, so `%` or `_` never match other threads.
    if thread.is_none()
        && let Some(t) = tag.as_deref().filter(|t| t.len() >= 8 && t.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
    {
        thread = store
            .with_conn(|c| -> rusqlite::Result<Option<String>> {
                let asks: Vec<String> = c.prepare("SELECT ask_id FROM ask_threads WHERE substr(lower(ask_id), 1, length(?1)) = ?1 LIMIT 2")?.query_map([t], |r| r.get(0))?.collect::<Result<_, _>>()?;
                // An ambiguous prefix matches nothing.
                match asks.as_slice() {
                    [one] if same_channel(c, one)? => Ok(Some(one.clone())),
                    _ => Ok(None),
                }
            })
            .map_err(internal)?;
    }
    if let Some(ask) = thread {
        return reply(store, cfg, email, &ask, &address);
    }
    let Some(channel) = channel else {
        return Ok((StatusCode::OK, json!({ "skipped": "the portal address takes replies to portal requests only", "address": address })));
    };
    // Gmail asks the new forwarding target to confirm: keep the code for settings, file nothing.
    if gmail_confirmation {
        let code = forwarding_code(&email.subject, &email.text);
        let note = json!({ "provider": "gmail", "code": code, "subject": email.subject, "received_at": crate::time::format_ts(store.now_ms()) });
        store.with_conn(|c| c.execute("UPDATE ask_email_channels SET forwarding_confirmation = ?1 WHERE channel_id = ?2", params![note.to_string(), channel])).map_err(internal)?;
        return Ok((StatusCode::OK, json!({ "skipped": "a forwarding confirmation; its code is shown in Asks settings", "forwarding_confirmation": note })));
    }
    let Some((name, sender)) = from else { return Err((StatusCode::BAD_REQUEST, "the email has no sender".into())) };
    if sender.eq_ignore_ascii_case(&default_sender()) {
        return Ok((StatusCode::OK, json!({ "skipped": "mail from this server's own sender is never filed" })));
    }
    let message_id = email.message_id.as_deref().map(strip_id).filter(|m| !m.is_empty());
    let mut title = clean_subject(&crate::mime::decode_words(&email.subject));
    if title.is_empty() {
        title = format!("Email from {}", name.clone().unwrap_or_else(|| sender.clone()));
    }
    let mut body = email.text.trim().to_string();
    if let Some((cut, _)) = body.char_indices().nth(crate::intake_addresses::MAX_BODY_CHARS) {
        body.truncate(cut);
        body.push_str("\n\n_The email was longer; the rest was cut._");
    }
    let input = asks::AskInput {
        title: Some(title.clone()),
        description: Some(body.clone()),
        requester: asks::Requester { name: name.clone(), email: Some(sender.to_lowercase()), external_id: None, verified: false },
        auto: true,
        external_id: message_id.clone(),
        ..Default::default()
    };
    let outcome = asks::file_ask(store, &cfg.public_url, &channel, &input).map_err(|r| (r.status, r.message))?;
    let mut answer = match outcome {
        asks::Outcome::Filed(b) => b,
        asks::Outcome::Duplicate(b) | asks::Outcome::Skipped(b) => return Ok((StatusCode::OK, b)),
    };
    let ask_id = answer["ask_id"].as_str().unwrap_or_default().to_string();
    let issue_id = answer["issue_id"].as_str().unwrap_or_default().to_string();
    // Attachments go on the issue.
    let mut batch = vec![];
    for a in email.attachments.iter().filter(|a| !a.inline) {
        if let Ok(f) = crate::files::save(store, &a.data, &a.content_type, &a.filename, None) {
            batch.push(Mutation { mutation_id: None, entity: "attachments".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data: json!({ "issue_id": issue_id, "kind": "file", "file_id": f["id"] }).as_object().cloned().unwrap_or_default() });
        }
    }
    if !batch.is_empty() {
        let _ = store.mutate(INBOUND_USER_ID, Some("asks"), &batch);
    }
    let display = name.clone().unwrap_or_else(|| sender.clone());
    let thread = open_thread(store, &ask_id, &issue_id, &channel, &title, &body, &display, &sender).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let now = crate::time::format_ts(store.now_ms());
    let linked = store
        .with_conn(|c| -> rusqlite::Result<Option<String>> {
            c.execute(
                "INSERT INTO ask_messages (id, ask_id, direction, kind, message_id, from_addr, to_addr, subject, state, created_at) VALUES (?1, ?2, 'in', 'request', ?3, ?4, ?5, ?6, 'received', ?7)",
                params![uuid::Uuid::new_v4().to_string(), ask_id, message_id.clone().unwrap_or_else(|| format!("no-id-{ask_id}")), sender, address, email.subject, now],
            )?;
            let replies = auto_replies(c, &channel)?;
            if let Some(r) = replies.filter(|r| r.created.0) {
                let text = fill(c, &ask_id, &r.created.1)?;
                queue(c, cfg, &ask_id, "auto_created", None, text, None, &now)?;
            }
            Ok(None)
        })
        .map_err(internal)?;
    let _ = linked;
    let customer = link_customer(store, &channel, &issue_id, &body, name.as_deref(), &sender).map_err(internal)?;
    answer["thread_comment_id"] = json!(thread);
    answer["customer_id"] = json!(customer);
    answer["address"] = json!(address);
    Ok((StatusCode::CREATED, answer))
}

fn clean_subject(s: &str) -> String {
    let mut s = s.trim().to_string();
    loop {
        let lower = s.to_ascii_lowercase();
        match ["re:", "fwd:", "fw:", "aw:", "wg:", "tr:"].iter().find(|p| lower.starts_with(**p)) {
            Some(p) => s = s[p.len()..].trim().to_string(),
            None => return s,
        }
    }
}

/// Gmail's forwarding confirmation code: "Confirmation code: 123456789" or "(#123456789)".
pub fn forwarding_code(subject: &str, text: &str) -> Option<String> {
    let re = regex::Regex::new(r"(?i)confirmation code:\s*([0-9]{6,12})").ok()?;
    if let Some(m) = re.captures(text).and_then(|c| c.get(1)) {
        return Some(m.as_str().to_string());
    }
    let re = regex::Regex::new(r"\(#([0-9]{6,12})\)").ok()?;
    re.captures(subject).and_then(|c| c.get(1)).map(|m| m.as_str().to_string())
}

/// The synced thread of a new Ask: a root comment with the requester's message, written by the
/// Inbound user for the requester. Returns the root comment id.
pub fn open_thread(store: &Store, ask_id: &str, issue_id: &str, channel_id: &str, subject: &str, text: &str, display: &str, email: &str) -> Result<String, String> {
    let root = uuid::Uuid::new_v4().to_string();
    let body = if text.trim().is_empty() { format!("{display} started this request by email.") } else { text.trim().to_string() };
    let m = Mutation { mutation_id: None, entity: "comments".into(), id: root.clone(), kind: "create".into(), data: json!({ "issue_id": issue_id, "body": body }).as_object().cloned().unwrap_or_default() };
    store.mutate(INBOUND_USER_ID, Some("asks"), &[m]).map_err(|e| e.message)?;
    label_outside(store, &root, display, email)?;
    let now = crate::time::format_ts(store.now_ms());
    store
        .with_conn(|c| c.execute("INSERT OR IGNORE INTO ask_threads (ask_id, issue_id, channel_id, root_comment_id, subject, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![ask_id, issue_id, channel_id, root, subject, now]))
        .map_err(|e| e.to_string())?;
    Ok(root)
}

/// Mark a comment as written for an outside person (`created_as`), the way apps post for people.
fn label_outside(store: &Store, comment: &str, name: &str, email: &str) -> Result<(), String> {
    let v = json!({ "name": name, "email": email });
    store
        .write_internal(INBOUND_USER_ID, |tx, ctx| {
            tx.execute("UPDATE comments SET created_as = ?1 WHERE id = ?2", params![v.to_string(), comment])?;
            crate::store::record(tx, ctx, &crate::schema::COMMENTS, comment, None)?;
            Ok(())
        })
        .map_err(|e| e.to_string())
}

/// A reply email in an Ask's thread: a reply comment with the quoted history trimmed, and the
/// request reopened when it was closed.
fn reply(store: &Store, cfg: &Config, email: &Email, ask: &str, address: &str) -> Answer {
    let internal = |e: rusqlite::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    let row: Option<(String, String, String, Option<String>, Option<String>, String)> = store
        .with_conn(|c| {
            c.query_row(
                "SELECT t.issue_id, t.root_comment_id, t.channel_id, a.requester_email, a.requester_name, a.team_id FROM ask_threads t JOIN asks a ON a.id = t.ask_id WHERE t.ask_id = ?1",
                [ask],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()
        })
        .map_err(internal)?;
    let Some((issue, root, channel, requester, requester_name, team)) = row else { return Ok((StatusCode::OK, json!({ "skipped": "that request no longer exists" }))) };
    if !store.with_conn(|c| sync_replies(c, &channel)).map_err(internal)? {
        return Ok((StatusCode::OK, json!({ "skipped": "reply syncing is off for this address" })));
    }
    let sender = email.from.as_ref().map(|(_, a)| a.to_lowercase()).unwrap_or_default();
    if requester.as_deref().map(str::to_lowercase).as_deref() != Some(sender.as_str()) {
        return Ok((StatusCode::OK, json!({ "skipped": "only the requester's replies are added to the thread" })));
    }
    let message_id = email.message_id.as_deref().map(strip_id).filter(|m| !m.is_empty());
    if let Some(mid) = &message_id
        && store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ask_messages WHERE message_id = ?1 AND direction = 'in'", [mid], |r| r.get::<_, i64>(0))).map_err(internal)? > 0
    {
        return Ok((StatusCode::OK, json!({ "duplicate": true })));
    }
    let text = trim_quoted(&email.text);
    if text.is_empty() {
        return Ok((StatusCode::OK, json!({ "skipped": "the reply has no new text" })));
    }
    let comment = uuid::Uuid::new_v4().to_string();
    let m = Mutation { mutation_id: None, entity: "comments".into(), id: comment.clone(), kind: "create".into(), data: json!({ "issue_id": issue, "body": text, "parent_id": root }).as_object().cloned().unwrap_or_default() };
    store.ensure_system_user(INBOUND_USER_ID, "Inbound", "#8A8F98").map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    store.mutate(INBOUND_USER_ID, Some("asks"), &[m]).map_err(|e| (StatusCode::BAD_REQUEST, e.message))?;
    label_outside(store, &comment, requester_name.as_deref().unwrap_or(&sender), &sender).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let now = crate::time::format_ts(store.now_ms());
    store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO ask_messages (id, ask_id, direction, kind, message_id, comment_id, from_addr, to_addr, subject, state, created_at) VALUES (?1, ?2, 'in', 'reply', ?3, ?4, ?5, ?6, ?7, 'received', ?8)",
                params![uuid::Uuid::new_v4().to_string(), ask, message_id.unwrap_or_else(|| format!("no-id-{comment}")), comment, sender, address, email.subject, now],
            )
        })
        .map_err(internal)?;
    // A closed request opens again (ASK-36).
    let closed: Option<String> = store
        .with_conn(|c| c.query_row("SELECT s.type FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.id = ?1", [&issue], |r| r.get::<_, String>(0)).optional())
        .map_err(internal)?
        .filter(|t| t == "completed" || t == "canceled");
    let mut reopened = false;
    if closed.is_some()
        && let Some(state) = store.with_conn(|c| asks::intake_state(c, &team)).map_err(internal)?
    {
        let m = Mutation { mutation_id: None, entity: "issues".into(), id: issue.clone(), kind: "update".into(), data: json!({ "state_id": state }).as_object().cloned().unwrap_or_default() };
        store.mutate(INBOUND_USER_ID, Some("asks"), &[m]).map_err(|e| (StatusCode::BAD_REQUEST, e.message))?;
        reopened = true;
    }
    let _ = cfg;
    Ok((StatusCode::CREATED, json!({ "ask_id": ask, "comment_id": comment, "reopened": reopened, "address": address })))
}

/// Record the request on the customer whose domain is the sender's (ASK-29).
fn link_customer(store: &Store, channel: &str, issue: &str, body: &str, name: Option<&str>, sender: &str) -> rusqlite::Result<Option<String>> {
    let on: bool = store.with_conn(|c| c.query_row("SELECT customer_requests FROM ask_email_channels WHERE channel_id = ?1", [channel], |r| r.get(0)).optional())?.unwrap_or(false);
    if !on {
        return Ok(None);
    }
    let mut linked = None;
    let result = store.mutate_computed(INBOUND_USER_ID, Some("asks"), |c| {
        let config = crate::customers::settings(c)?;
        if !config.automatic("email") || c.query_row("SELECT EXISTS(SELECT 1 FROM customer_requests WHERE issue_id = ?1)", [issue], |r| r.get::<_, bool>(0))? {
            return Ok(vec![]);
        }
        let mut batch = vec![];
        linked = crate::customers::plan_domain(c, &config, sender, &mut batch)?;
        if let Some(id) = &linked {
            batch.push(crate::customers::issue_request(id, issue, body, name, Some(sender), None));
        }
        Ok(batch)
    });
    if let Err(e) = result {
        tracing::warn!("the customer request was not recorded: {}", e.message);
        return Ok(None);
    }
    Ok(linked)
}

// ---- sender domains (DNS) ---------------------------------------------------------------------

/// The TXT name that proves a domain is the workspace's.
pub fn ownership_name(domain: &str) -> String {
    format!("_tangent-asks.{domain}")
}

fn dkim_selector() -> String {
    std::env::var("TANGENT_ASKS_DKIM_SELECTOR").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "tangent".into())
}

/// The records a domain needs before mail is sent from it, each with what was found.
pub async fn check_records(resolver: &dyn crate::identity::dns::Resolver, domain: &str, token: &str) -> (bool, Json) {
    let spf_include = std::env::var("TANGENT_ASKS_SPF_INCLUDE").ok().filter(|s| !s.trim().is_empty());
    let dkim_value = std::env::var("TANGENT_ASKS_DKIM_RECORD").ok().filter(|s| !s.trim().is_empty());
    let selector = dkim_selector();
    let ownership = format!("tangent-asks-verification={token}");
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = vec![];
    let mut all = true;
    let mut push = |kind: &str, purpose: &str, name: String, value: String, status: &str, found: Vec<String>, note: Option<String>| {
        if status != "verified" {
            all = false;
        }
        out.push(json!({ "kind": kind, "type": "TXT", "purpose": purpose, "name": name, "value": value, "status": status, "found": found, "note": note }));
    };
    // Ownership.
    let name = ownership_name(domain);
    let found = resolver.txt(&name).await.unwrap_or_default();
    let ok = found.iter().any(|v| v.trim() == ownership);
    push("ownership", "Proves the domain is yours", name, ownership.clone(), if ok { "verified" } else { "missing" }, found, None);
    // SPF.
    let found = resolver.txt(domain).await.unwrap_or_default();
    let spf: Vec<String> = found.into_iter().filter(|v| v.trim().to_ascii_lowercase().starts_with("v=spf1")).collect();
    let (value, status) = match &spf_include {
        Some(inc) => (format!("v=spf1 include:{inc} ~all"), if spf.iter().any(|v| v.to_ascii_lowercase().contains(&format!("include:{}", inc.to_ascii_lowercase()))) { "verified" } else if spf.is_empty() { "missing" } else { "wrong" }),
        None => ("v=spf1 include:<your outbound relay> ~all".to_string(), if spf.is_empty() { "missing" } else { "verified" }),
    };
    push("spf", "Lets the outbound relay send for the domain", domain.to_string(), value, status, spf, None);
    // DKIM.
    let name = format!("{selector}._domainkey.{domain}");
    let found = resolver.txt(&name).await.unwrap_or_default();
    let dkim: Vec<String> = found.into_iter().filter(|v| v.to_ascii_lowercase().contains("v=dkim1")).collect();
    let (value, status) = match &dkim_value {
        Some(want) => (want.clone(), if dkim.iter().any(|v| norm(v) == norm(want)) { "verified" } else if dkim.is_empty() { "missing" } else { "wrong" }),
        None => (
            "v=DKIM1; k=rsa; p=<your outbound relay's public key>".to_string(),
            if dkim.iter().any(|v| v.split(';').any(|p| p.trim().strip_prefix("p=").is_some_and(|k| !k.trim().is_empty()))) { "verified" } else if dkim.is_empty() { "missing" } else { "wrong" },
        ),
    };
    push("dkim", "Signs the mail so receivers trust it", name, value, status, dkim, None);
    // DMARC, with relaxed alignment.
    let name = format!("_dmarc.{domain}");
    let found = resolver.txt(&name).await.unwrap_or_default();
    let dmarc: Vec<String> = found.into_iter().filter(|v| v.trim().to_ascii_lowercase().starts_with("v=dmarc1")).collect();
    let strict = dmarc.iter().any(|v| {
        v.to_ascii_lowercase().split(';').map(|p| p.split_whitespace().collect::<String>()).any(|p| p == "aspf=s" || p == "adkim=s")
    });
    let (status, note) = if dmarc.is_empty() {
        ("missing", None)
    } else if strict {
        ("strict", Some("Alignment must be relaxed (aspf=r, adkim=r); strict alignment makes receivers reject replies sent for you.".to_string()))
    } else {
        ("verified", None)
    };
    push("dmarc", "Tells receivers what to do with unaligned mail; alignment must be relaxed", name, "v=DMARC1; p=none; aspf=r; adkim=r".into(), status, dmarc, note);
    (all, Json::Array(out))
}

fn new_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..20].to_string()
}

/// The sender domain's row, made on first use.
pub fn ensure_domain(c: &Connection, domain: &str, now: &str) -> rusqlite::Result<()> {
    c.execute("INSERT OR IGNORE INTO ask_sender_domains (domain, token, created_at) VALUES (?1, ?2, ?3)", params![domain, new_token(), now])?;
    Ok(())
}

pub fn domain_json(c: &Connection, domain: &str) -> rusqlite::Result<Json> {
    let row: Option<(String, String, bool, Option<String>)> =
        c.query_row("SELECT token, records, verified, checked_at FROM ask_sender_domains WHERE domain = ?1", [domain], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional()?;
    let Some((token, records, verified, checked_at)) = row else { return Ok(Json::Null) };
    let mut records: Json = serde_json::from_str(&records).unwrap_or(json!([]));
    if records.as_array().is_none_or(Vec::is_empty) {
        // Not checked yet: what to add, each still missing.
        let selector = dkim_selector();
        records = json!([
            { "kind": "ownership", "type": "TXT", "name": ownership_name(domain), "value": format!("tangent-asks-verification={token}"), "status": "unchecked" },
            { "kind": "spf", "type": "TXT", "name": domain, "value": std::env::var("TANGENT_ASKS_SPF_INCLUDE").ok().filter(|s| !s.is_empty()).map(|i| format!("v=spf1 include:{i} ~all")).unwrap_or_else(|| "v=spf1 include:<your outbound relay> ~all".into()), "status": "unchecked" },
            { "kind": "dkim", "type": "TXT", "name": format!("{selector}._domainkey.{domain}"), "value": std::env::var("TANGENT_ASKS_DKIM_RECORD").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "v=DKIM1; k=rsa; p=<your outbound relay's public key>".into()), "status": "unchecked" },
            { "kind": "dmarc", "type": "TXT", "name": format!("_dmarc.{domain}"), "value": "v=DMARC1; p=none; aspf=r; adkim=r", "status": "unchecked" },
        ]);
    }
    Ok(json!({ "domain": domain, "verified": verified, "checked_at": checked_at, "records": records }))
}

pub fn resolver(st: &AskState) -> Result<Arc<dyn crate::identity::dns::Resolver>, String> {
    match &st.auth.dns {
        Some(d) => Ok(d.clone()),
        None => crate::identity::dns::Udp::from_env().map(|u| Arc::new(u) as Arc<dyn crate::identity::dns::Resolver>),
    }
}

/// Check a sender domain's records now and store the result.
pub async fn verify_domain(st: &AskState, domain: &str) -> Result<Json, String> {
    let now = crate::time::format_ts(st.store.now_ms());
    let token: String = st
        .store
        .with_conn(|c| -> rusqlite::Result<String> {
            ensure_domain(c, domain, &now)?;
            c.query_row("SELECT token FROM ask_sender_domains WHERE domain = ?1", [domain], |r| r.get(0))
        })
        .map_err(|e| e.to_string())?;
    let r = resolver(st)?;
    let (ok, records) = check_records(r.as_ref(), domain, &token).await;
    st.store
        .with_conn(|c| -> rusqlite::Result<Json> {
            c.execute("UPDATE ask_sender_domains SET records = ?1, verified = ?2, checked_at = ?3 WHERE domain = ?4", params![records.to_string(), ok, now, domain])?;
            domain_json(c, domain)
        })
        .map_err(|e| e.to_string())
}

// ---- settings routes --------------------------------------------------------------------------

pub fn router(state: AskState) -> Router {
    Router::new()
        .route("/api/asks/email", get(list).post(create))
        .route("/api/asks/email/{id}", put(update).delete(remove))
        .route("/api/asks/sender-domains/{domain}/verify", post(verify))
        .with_state(state)
}

pub(crate) fn err(status: StatusCode, message: impl Into<String>) -> Response {
    (status, axum::Json(json!({ "error": { "message": message.into() } }))).into_response()
}

pub(crate) fn ok(v: Json) -> Response {
    (StatusCode::OK, axum::Json(v)).into_response()
}

/// A signed-in person who is not a guest.
pub(crate) fn member(st: &AskState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| err(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    match st.store.with_conn(|c| crate::auth::role_of(c, &user)) {
        Ok(Some(r)) if r != "guest" => Ok(user),
        Ok(_) => Err(err(StatusCode::FORBIDDEN, "guests cannot see Asks settings")),
        Err(e) => Err(err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

pub(crate) fn manager(st: &AskState, headers: &HeaderMap) -> Result<String, Response> {
    let user = member(st, headers)?;
    match st.store.with_conn(|c| asks::may_manage(c, &user)) {
        Ok(true) => Ok(user),
        Ok(false) => Err(err(StatusCode::FORBIDDEN, "only people who manage Asks can do this")),
        Err(e) => Err(err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

/// How to point a company mailbox at an intake address (ASK-25).
pub fn guidance() -> Json {
    json!([
        { "provider": "google_workspace", "name": "Google Workspace", "steps": [
            "An admin opens the Admin console › Apps › Google Workspace › Gmail › Routing.",
            "Add a routing rule for the support mailbox that also delivers each message to the intake address.",
            "Use a mailbox or a routing rule, not a Google Group: groups rewrite headers and break reply threading."
        ]},
        { "provider": "microsoft_365", "name": "Microsoft 365", "steps": [
            "In the Microsoft 365 admin center, open the shared mailbox (Teams & groups) or the user (Active users).",
            "Turn on forwarding of all email, enter the intake address, and save.",
            "In Microsoft Defender, set the outbound anti-spam policy to allow automatic forwarding first; otherwise Microsoft rejects it (550 5.7.520)."
        ]},
        { "provider": "gmail", "name": "Gmail (personal account)", "steps": [
            "Use a Gmail account set aside for requests. In Gmail settings › Forwarding and POP/IMAP, add the intake address.",
            "Gmail mails a confirmation code to the intake address. It appears on this page; enter it in Gmail to finish."
        ]},
        { "provider": "other", "name": "Other providers", "steps": [
            "Set the mailbox to forward or redirect every message to the intake address, keeping the original sender.",
            "If mail bounces with \"address not found\", check that the forwarding target matches the intake address exactly."
        ]}
    ])
}

fn channel_json(c: &Connection, cfg: &Config, channel_id: &str) -> rusqlite::Result<Json> {
    let Some(ch) = asks::channel(c, channel_id)? else { return Ok(Json::Null) };
    let row: Option<Json> = c
        .query_row(
            "SELECT alias, sync_replies, customer_requests, reply_created, created_text, reply_completed, completed_text, reply_canceled, canceled_text, sender_address, forwarding_address, forwarding_confirmation, created_at FROM ask_email_channels WHERE channel_id = ?1",
            [channel_id],
            |r| {
                let auto = |on: usize, text: usize, d: &str| -> rusqlite::Result<Json> {
                    let t: Option<String> = r.get(text)?;
                    Ok(json!({ "enabled": r.get::<_, bool>(on)?, "text": t.clone().unwrap_or_else(|| d.to_string()), "custom": t.is_some(), "default_text": d }))
                };
                let alias: String = r.get(0)?;
                Ok(json!({
                    "alias": alias,
                    "address": crate::inbound::email_address(cfg, &alias),
                    "sync_replies": r.get::<_, bool>(1)?,
                    "customer_requests": r.get::<_, bool>(2)?,
                    "auto_replies": { "created": auto(3, 4, DEFAULT_CREATED)?, "completed": auto(5, 6, DEFAULT_COMPLETED)?, "canceled": auto(7, 8, DEFAULT_CANCELED)? },
                    "sender_address": r.get::<_, Option<String>>(9)?,
                    "forwarding_address": r.get::<_, Option<String>>(10)?,
                    "forwarding_confirmation": r.get::<_, Option<String>>(11)?.and_then(|s| serde_json::from_str::<Json>(&s).ok()),
                    "created_at": r.get::<_, String>(12)?,
                }))
            },
        )
        .optional()?;
    let Some(mut v) = row else { return Ok(Json::Null) };
    v["channel_id"] = json!(channel_id);
    v["name"] = json!(ch.name);
    v["team_id"] = json!(ch.default_team_id.clone().or_else(|| ch.teams.first().map(|t| t.team_id.clone())));
    v["template_id"] = json!(ch.default_template_id);
    let sender = v["sender_address"].as_str().map(str::to_string);
    let domain = sender.as_deref().map(domain_of).filter(|d| !d.is_empty());
    let verified = match &domain {
        Some(d) => domain_verified(c, d)?,
        None => false,
    };
    v["sender_domain"] = match &domain {
        Some(d) => domain_json(c, d)?,
        None => Json::Null,
    };
    let (from, reply_to) = sender_for(c, cfg, channel_id)?;
    v["replies_from"] = json!(from);
    v["replies_reply_to"] = json!(reply_to);
    v["uses_company_sender"] = json!(verified);
    Ok(v)
}

async fn list(State(st): State<AskState>, headers: HeaderMap) -> Response {
    let user = match member(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let cfg = st.compat.clone();
    let r = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        let access = crate::access::Access::for_user(c, &user)?;
        let ids: Vec<String> = c.prepare("SELECT e.channel_id FROM ask_email_channels e JOIN intake_channels ch ON ch.id = e.channel_id ORDER BY ch.created_at")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let mut out = vec![];
        for id in ids {
            let v = channel_json(c, &cfg, &id)?;
            if v["team_id"].as_str().is_none_or(|t| access.sees_team(t)) {
                out.push(v);
            }
        }
        Ok(json!({
            "channels": out,
            "inbound_domain": cfg.inbound_email_domain,
            "intake_ready": cfg.inbound_email_domain.is_some() && cfg.inbound_email_secret.is_some(),
            "default_sender": default_sender(),
            "guidance": guidance(),
            "can_manage": asks::may_manage(c, &user)?,
        }))
    });
    match r {
        Ok(v) => ok(v),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// A fresh alias from the channel's name: `it-help-k3x9q2`.
fn new_alias(c: &Connection, name: &str) -> rusqlite::Result<String> {
    let mut base: String = name.to_lowercase().chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' }).collect();
    while base.contains("--") {
        base = base.replace("--", "-");
    }
    let base = base.trim_matches('-').chars().take(30).collect::<String>();
    let base = if base.len() < 2 { "asks".to_string() } else { base };
    loop {
        let alias = format!("{base}-{}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
        let taken: i64 = c.query_row(
            "SELECT (SELECT COUNT(*) FROM ask_email_channels WHERE alias = ?1) + (SELECT COUNT(*) FROM inbound_token_settings WHERE email_alias = ?1) + (SELECT COUNT(*) FROM ask_portal WHERE alias = ?1)",
            [&alias],
            |r| r.get(0),
        )?;
        if taken == 0 {
            return Ok(alias);
        }
    }
}

/// A standard template of `team`, or an explanation.
fn standard_template(c: &Connection, team: &str, id: &str) -> Result<(), String> {
    let row: Option<(Option<String>, Option<String>)> = c.query_row("SELECT team_id, kind FROM templates WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(|e| e.to_string())?;
    match row {
        None => Err("template does not exist".into()),
        Some((Some(t), _)) if t != team => Err("the template must be one of the team's templates".into()),
        Some((None, _)) => Err("only team templates can be used with Asks".into()),
        Some((_, Some(k))) if k == "form" => Err("email intake uses standard templates; form templates are not supported".into()),
        _ => Ok(()),
    }
}

fn channel_write(team: &str, template: Option<&str>) -> Map<String, Json> {
    json!({
        "teams": [{ "team_id": team, "template_ids": template.map(|t| vec![t]).unwrap_or_default() }],
        "default_team_id": team,
        "default_template_id": template,
        "allow_no_template": true,
    })
    .as_object()
    .cloned()
    .unwrap_or_default()
}

/// `POST /api/asks/email` `{name, team_id, template_id?}`: a new intake address (manage_asks).
async fn create(State(st): State<AskState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json::Object(input)) = serde_json::from_slice::<Json>(&body) else { return err(StatusCode::BAD_REQUEST, "send a JSON object with `name` and `team_id`") };
    let name = input.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Email requests").to_string();
    let Some(team) = input.get("team_id").and_then(Json::as_str).map(str::to_string) else { return err(StatusCode::BAD_REQUEST, "team_id is required") };
    let template = input.get("template_id").and_then(Json::as_str).map(str::to_string);
    if let Some(t) = &template
        && let Err(e) = st.store.with_conn(|c| standard_template(c, &team, t))
    {
        return err(StatusCode::BAD_REQUEST, e);
    }
    let id = uuid::Uuid::new_v4().to_string();
    let mut data = channel_write(&team, template.as_deref());
    data.insert("name".into(), json!(name));
    data.insert("kind".into(), json!("email"));
    let m = Mutation { mutation_id: None, entity: "intake_channels".into(), id: id.clone(), kind: "create".into(), data };
    if let Err(e) = st.store.mutate_from(&user, None, &[m], Origin::from_headers(&headers)) {
        return err(StatusCode::BAD_REQUEST, e.message);
    }
    let now = crate::time::format_ts(st.store.now_ms());
    let origin = Origin::from_headers(&headers);
    let r = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        let alias = new_alias(c, &name)?;
        c.execute("INSERT INTO ask_email_channels (channel_id, alias, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)", params![id, alias, now])?;
        audit::log(c, &origin, st.store.now_ms(), "asks.email_address_created", Some(&user), Some(("intake_channel", &id)), json!({ "alias": alias, "team_id": team }))?;
        channel_json(c, &st.compat, &id)
    });
    match r {
        Ok(v) => (StatusCode::CREATED, axum::Json(v)).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `PUT /api/asks/email/<channel id>`: members who see the team change `team_id`,
/// `template_id`, `sync_replies` and `customer_requests`; people who manage Asks also
/// `auto_replies` (`{created|completed|canceled: {enabled, text}}`; empty text restores the
/// default), `sender_address` and `forwarding_address`.
async fn update(State(st): State<AskState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let user = match member(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json::Object(input)) = serde_json::from_slice::<Json>(&body) else { return err(StatusCode::BAD_REQUEST, "send a JSON object") };
    let (access, manage, ch) = match st.store.with_conn(|c| -> rusqlite::Result<_> { Ok((crate::access::Access::for_user(c, &user)?, asks::may_manage(c, &user)?, asks::channel(c, &id)?)) }) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let exists: bool = st.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ask_email_channels WHERE channel_id = ?1", [&id], |r| r.get::<_, i64>(0))).unwrap_or(0) > 0;
    let Some(ch) = ch.filter(|_| exists) else { return err(StatusCode::NOT_FOUND, "no such intake address") };
    let current_team = ch.default_team_id.clone().or_else(|| ch.teams.first().map(|t| t.team_id.clone()));
    if current_team.as_deref().is_some_and(|t| !access.sees_team(t)) {
        return err(StatusCode::NOT_FOUND, "no such intake address");
    }
    for k in input.keys() {
        let allowed = ["team_id", "template_id", "sync_replies", "customer_requests"].contains(&k.as_str()) || (manage && ["auto_replies", "sender_address", "forwarding_address", "name"].contains(&k.as_str()));
        if !allowed {
            if ["auto_replies", "sender_address", "forwarding_address", "name"].contains(&k.as_str()) {
                return err(StatusCode::FORBIDDEN, format!("only people who manage Asks change `{k}`"));
            }
            return err(StatusCode::BAD_REQUEST, format!("`{k}` is not a setting of an intake address"));
        }
    }
    // Team and template, written through the channel like any channel edit.
    if input.contains_key("team_id") || input.contains_key("template_id") || input.contains_key("name") {
        let team = match input.get("team_id") {
            Some(Json::String(t)) => t.clone(),
            Some(_) => return err(StatusCode::BAD_REQUEST, "team_id must be a team id"),
            None => current_team.clone().unwrap_or_default(),
        };
        if !access.sees_team(&team) {
            return err(StatusCode::BAD_REQUEST, "team does not exist");
        }
        let template = match input.get("template_id") {
            Some(Json::String(t)) => Some(t.clone()),
            Some(Json::Null) => None,
            Some(_) => return err(StatusCode::BAD_REQUEST, "template_id must be a template id or null"),
            None if Some(&team) == current_team.as_ref() => ch.default_template_id.clone(),
            None => None,
        };
        if let Some(t) = &template
            && let Err(e) = st.store.with_conn(|c| standard_template(c, &team, t))
        {
            return err(StatusCode::BAD_REQUEST, e);
        }
        let mut data = channel_write(&team, template.as_deref());
        if let Some(n) = input.get("name") {
            data.insert("name".into(), n.clone());
        }
        let m = Mutation { mutation_id: None, entity: "intake_channels".into(), id: id.clone(), kind: "update".into(), data };
        // Written as the person: the op log names them and the store checks what a member may
        // change (`asks::before_update`: team and template of an address whose team they see).
        if let Err(e) = st.store.mutate_from(&user, None, &[m], Origin::from_headers(&headers)) {
            return err(StatusCode::BAD_REQUEST, e.message);
        }
    }
    let now = crate::time::format_ts(st.store.now_ms());
    let r = st.store.with_conn(|c| -> Result<Json, String> {
        let e = |e: rusqlite::Error| e.to_string();
        for k in ["sync_replies", "customer_requests"] {
            if let Some(v) = input.get(k) {
                let b = v.as_bool().ok_or(format!("{k} must be true or false"))?;
                c.execute(&format!("UPDATE ask_email_channels SET {k} = ?1, updated_at = ?2 WHERE channel_id = ?3"), params![b, now, id]).map_err(e)?;
            }
        }
        if let Some(a) = input.get("auto_replies") {
            let a = a.as_object().ok_or("auto_replies must be an object")?;
            for (k, v) in a {
                let (on_col, text_col) = match k.as_str() {
                    "created" => ("reply_created", "created_text"),
                    "completed" => ("reply_completed", "completed_text"),
                    "canceled" => ("reply_canceled", "canceled_text"),
                    _ => return Err(format!("auto_replies: '{k}' is not created, completed or canceled")),
                };
                if let Some(on) = v.get("enabled") {
                    let on = on.as_bool().ok_or("enabled must be true or false")?;
                    c.execute(&format!("UPDATE ask_email_channels SET {on_col} = ?1 WHERE channel_id = ?2"), params![on, id]).map_err(e)?;
                }
                if let Some(t) = v.get("text") {
                    let t = t.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                    if t.as_ref().is_some_and(|t| t.chars().count() > 5000) {
                        return Err("an auto-reply is at most 5000 characters".into());
                    }
                    c.execute(&format!("UPDATE ask_email_channels SET {text_col} = ?1 WHERE channel_id = ?2"), params![t, id]).map_err(e)?;
                }
            }
        }
        for k in ["sender_address", "forwarding_address"] {
            if let Some(v) = input.get(k) {
                let addr = match v {
                    Json::Null => None,
                    Json::String(s) if s.trim().is_empty() => None,
                    Json::String(s) => Some(crate::auth::normalize_email(s).ok_or(format!("{k} is not an email address"))?),
                    _ => return Err(format!("{k} must be an email address")),
                };
                if let Some(a) = &addr {
                    if cfg_domain(&st.compat).is_some_and(|d| domain_of(a) == d) {
                        return Err(format!("{k} must be a company address, not one on the intake domain"));
                    }
                    if k == "sender_address" {
                        ensure_domain(c, &domain_of(a), &now).map_err(e)?;
                    }
                }
                c.execute(&format!("UPDATE ask_email_channels SET {k} = ?1, updated_at = ?2 WHERE channel_id = ?3"), params![addr, now, id]).map_err(e)?;
            }
        }
        channel_json(c, &st.compat, &id).map_err(e)
    });
    match r {
        Ok(v) => ok(v),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

/// `DELETE /api/asks/email/<channel id>`: remove an intake address (manage_asks). Mail to it is
/// no longer taken; Asks already filed keep their issues and threads.
async fn remove(State(st): State<AskState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let alias: Option<String> = st.store.with_conn(|c| c.query_row("SELECT alias FROM ask_email_channels WHERE channel_id = ?1", [&id], |r| r.get(0)).optional()).unwrap_or(None);
    let Some(alias) = alias else { return err(StatusCode::NOT_FOUND, "no such intake address") };
    let origin = Origin::from_headers(&headers);
    if let Err(e) = st.store.mutate_from(&user, None, &[Mutation { mutation_id: None, entity: "intake_channels".into(), id: id.clone(), kind: "delete".into(), data: Map::new() }], origin.clone()) {
        return err(StatusCode::BAD_REQUEST, e.message);
    }
    let r = st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute("DELETE FROM ask_email_channels WHERE channel_id = ?1", [&id])?;
        audit::log(c, &origin, st.store.now_ms(), "asks.email_address_deleted", Some(&user), Some(("intake_channel", &id)), json!({ "alias": alias }))?;
        Ok(())
    });
    match r {
        Ok(()) => ok(json!({ "deleted": id })),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn cfg_domain(cfg: &Config) -> Option<String> {
    cfg.inbound_email_domain.clone()
}

/// `POST /api/asks/sender-domains/<domain>/verify`: check the DNS records now (manage_asks).
async fn verify(State(st): State<AskState>, headers: HeaderMap, Path(domain): Path<String>) -> Response {
    let user = match manager(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(domain) = crate::identity::normalize_domain(&domain) else { return err(StatusCode::BAD_REQUEST, "that is not a domain") };
    let known: bool = st
        .store
        .with_conn(|c| c.query_row("SELECT COUNT(*) FROM ask_sender_domains WHERE domain = ?1", [&domain], |r| r.get::<_, i64>(0)))
        .unwrap_or(0)
        > 0;
    if !known {
        return err(StatusCode::NOT_FOUND, "set a sender address on this domain first");
    }
    match verify_domain(&st, &domain).await {
        Ok(v) => {
            if v["verified"] == json!(true) {
                let origin = Origin::from_headers(&headers);
                let _ = st.store.with_conn(|c| audit::log(c, &origin, st.store.now_ms(), "asks.sender_domain_verified", Some(&user), Some(("domain", &domain)), json!({})));
            }
            ok(v)
        }
        Err(e) => err(StatusCode::BAD_GATEWAY, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_history_is_trimmed() {
        let gmail = "Thanks, that worked.\n\nOn Mon, 7 Dec 2026 at 10:00, IT help <help@acme.test> wrote:\n> Try restarting.\n> --\n";
        assert_eq!(trim_quoted(gmail), "Thanks, that worked.");
        let wrapped = "Still broken.\n\nOn Mon, 7 Dec 2026 at 10:00, IT help\n<help@acme.test> wrote:\n> Try restarting.";
        assert_eq!(trim_quoted(wrapped), "Still broken.");
        let outlook = "See attached.\r\n\r\n________________________________\r\nFrom: IT help <help@acme.test>\r\nSent: Monday\r\nSubject: Re: VPN\r\n\r\nTry restarting.";
        assert_eq!(trim_quoted(outlook), "See attached.");
        let original = "Ok\n-----Original Message-----\nFrom: x\n";
        assert_eq!(trim_quoted(original), "Ok");
        let german = "Danke!\n\nAm 07.12.2026 um 10:00 schrieb IT help <help@acme.test>:\n> Hallo";
        assert_eq!(trim_quoted(german), "Danke!");
        assert_eq!(trim_quoted("> only quoted"), "");
    }

    #[test]
    fn gmail_codes_are_read() {
        assert_eq!(forwarding_code("(#123456789) Gmail Forwarding Confirmation", "").as_deref(), Some("123456789"));
        assert_eq!(forwarding_code("x", "Confirmation code: 987654321\n").as_deref(), Some("987654321"));
    }
}
