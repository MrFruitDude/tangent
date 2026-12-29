//! Notifications outside the app: email (INBOX-19), phone push (INBOX-18) and server mail
//! people opt in to (INBOX-21). Each person's choices are in `notify_channels.rs`.
//!
//! A background task (`spawn`) runs `Dispatcher::run_once` every few seconds. It never runs on
//! the request path, and it only looks at notifications created after it first started, so
//! turning it on does not mail out an old inbox. What became of each notification on each
//! channel is kept in `notification_deliveries` (sent, or skipped with a reason), so nothing
//! goes out twice.
//!
//! - **Push**: right away, to every phone the person registered, when mobile is on for the
//!   event's group and now is within their reachable hours (if they set any). Outside those
//!   hours the alert stays in the inbox only. Read, snoozed or deleted alerts and alerts older
//!   than `PUSH_STALE_MS` (the server was down) are not pushed.
//! - **Email**: `each` mails every alert on its own as soon as the task sees it; `digest` (the
//!   default) waits by urgency (`delay_ms`) and then mails one summary of everything still
//!   unread. Either way an alert already read in the app is never mailed. Without a mail server
//!   (`TANGENT_SMTP_URL` or `TANGENT_DEV_MAIL_DIR`) alerts are marked skipped, not queued.
//! - **Server mail** (`POST /api/server-news`, admins): a changelog, an announcement or a policy
//!   update, mailed only to the people who opted in to that kind.
//!
//! Routes: `GET /api/notification-channels/status` (what this server can deliver),
//! `GET|POST /api/push/devices`, `DELETE /api/push/devices/{token}` (my phones),
//! `POST /api/push/devices/{token}/verify` (the device check), `POST /api/server-news`.
//!
//! **Who gets a phone's alerts.** A device token gets the alerts of one person: its latest
//! registration that is active and whose session is still signed in. Registering never changes
//! anyone else's row. A registration that would take a token from another person's live session
//! is pending until the phone proves it holds the token: the server sends it a silent push with
//! a one-time code, and the app echoes the code (`/verify`). Until then the alerts keep going to
//! the previous owner. Without APNs nothing can be checked, so such a registration is refused.
//! Signing out of the app removes its registration (`DELETE`), and a session that ends stops
//! its registrations delivering.

use crate::apns::{Device, Outcome, Push};
use crate::auth::{AuthConfig, Email, Mailer};
use crate::notify_channels::{NEWS, Prefs, category_of};
use crate::store::Store;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const SINCE_KEY: &str = "notify_delivery_since";
/// How long what became of a notification on each channel is kept. Delivery only looks at
/// notifications this recent, so a pruned row never makes an old alert go out again.
pub const DELIVERY_RETENTION_MS: i64 = 30 * 24 * 60 * MIN_MS;

/// Server tick: forget deliveries older than `DELIVERY_RETENTION_MS`, and template intake
/// addresses whose template is gone (`intake_addresses`).
pub(crate) fn prune(c: &Connection, now_ms: i64) -> rusqlite::Result<usize> {
    let cutoff = crate::time::format_ts(now_ms - DELIVERY_RETENTION_MS);
    c.execute("DELETE FROM notification_deliveries WHERE at < ?1", [cutoff])
}

/// Databases from before registrations were per person: `push_devices.token` was unique, so
/// the table is rebuilt with one row per (person, token) and the session columns. Tables from
/// before the device check get its columns.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let sql: String = conn.query_row("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'push_devices'", [], |r| r.get(0))?;
    if !sql.contains("UNIQUE (user_id, token)") {
        rebuild_per_person(conn)?;
    }
    let has_check: bool = conn.query_row("SELECT COUNT(*) > 0 FROM pragma_table_info('push_devices') WHERE name = 'verify_hash'", [], |r| r.get(0))?;
    if !has_check {
        conn.execute_batch("ALTER TABLE push_devices ADD COLUMN verify_hash TEXT; ALTER TABLE push_devices ADD COLUMN verify_sent_at TEXT;")?;
    }
    Ok(())
}

fn rebuild_per_person(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "BEGIN;
         CREATE TABLE push_devices_v2 (
           id TEXT PRIMARY KEY,
           user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           token TEXT NOT NULL,
           platform TEXT NOT NULL DEFAULT 'ios',
           environment TEXT NOT NULL DEFAULT 'production',
           topic TEXT,
           name TEXT,
           created_at TEXT NOT NULL,
           last_sent_at TEXT,
           session_hash TEXT,
           registered_at TEXT,
           UNIQUE (user_id, token)
         );
         INSERT INTO push_devices_v2 (id, user_id, token, platform, environment, topic, name, created_at, last_sent_at, registered_at)
           SELECT id, user_id, token, platform, environment, topic, name, created_at, last_sent_at, created_at FROM push_devices;
         DROP TABLE push_devices;
         ALTER TABLE push_devices_v2 RENAME TO push_devices;
         COMMIT;",
    )
}

/// A registration that delivers: checked (no device check waiting) and its session still signed in.
const ACTIVE: &str = "(d.verify_hash IS NULL AND (d.session_hash IS NULL OR EXISTS (SELECT 1 FROM tokens t WHERE t.token_hash = d.session_hash AND t.user_id = d.user_id)))";

/// Who gets `token`'s alerts now: the person of its latest active registration.
fn owner_of(c: &Connection, token: &str) -> rusqlite::Result<Option<String>> {
    c.query_row(
        &format!("SELECT d.user_id FROM push_devices d WHERE d.token = ?1 AND {ACTIVE} ORDER BY COALESCE(d.registered_at, d.created_at) DESC, d.rowid DESC LIMIT 1"),
        [token],
        |r| r.get(0),
    )
    .optional()
}

/// The phones that get `user`'s alerts: each device token they registered, when theirs is the
/// latest active registration of that token (`owner_of`). Someone else registering the token
/// never deletes or changes this person's row, and only becomes its owner once the phone
/// passed the device check.
fn devices_of(c: &Connection, user: &str) -> rusqlite::Result<Vec<Device>> {
    const LIVE: &str = ACTIVE;
    let sql = format!(
        "SELECT d.token, d.environment, d.topic FROM push_devices d WHERE d.user_id = ?1 AND {LIVE}
           AND NOT EXISTS (SELECT 1 FROM push_devices o WHERE o.token = d.token AND o.user_id != d.user_id AND {}
                           AND (COALESCE(o.registered_at, o.created_at), o.rowid) > (COALESCE(d.registered_at, d.created_at), d.rowid))
         ORDER BY d.created_at",
        LIVE.replace("d.", "o.")
    );
    c.prepare_cached(&sql)?.query_map([user], |r| Ok(Device { token: r.get(0)?, environment: r.get(1)?, topic: r.get(2)? }))?.collect()
}
const MIN_MS: i64 = 60_000;
/// A push this late is not worth sending: the server was down, the inbox has it.
pub const PUSH_STALE_MS: i64 = 15 * MIN_MS;

/// How soon a digest goes out after an alert arrives, by how urgent the alert is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Urgency {
    /// Assigned to you, a mention, a reminder, or an urgent issue: 5 minutes.
    High,
    /// Everything else: 30 minutes.
    Normal,
    /// About finished (completed or canceled) or backlog work, or view housekeeping: 3 hours.
    Low,
}

pub fn delay_ms(u: Urgency) -> i64 {
    match u {
        Urgency::High => 5 * MIN_MS,
        Urgency::Normal => 30 * MIN_MS,
        Urgency::Low => 180 * MIN_MS,
    }
}

/// One notification as the dispatcher needs it.
#[derive(Clone, Debug)]
struct Alert {
    id: String,
    user_id: String,
    actor: Option<String>,
    /// The actor's agent that did it (agent_identity.rs).
    agent: Option<String>,
    kind: String,
    issue_id: Option<String>,
    comment_id: Option<String>,
    project_id: Option<String>,
    document_id: Option<String>,
    data: Json,
    created_ms: i64,
    read: bool,
    snoozed: bool,
    deleted: bool,
}

fn urgency(c: &Connection, a: &Alert) -> Urgency {
    let cat = category_of(&a.kind);
    // An agent that waits for its person does nothing until they answer.
    if matches!(cat, "assignments" | "mentions" | "reminders") || a.kind == "agent_work" {
        return Urgency::High;
    }
    if let Some(issue) = &a.issue_id {
        let row: Option<(i64, String)> = c
            .query_row("SELECT i.priority, COALESCE(s.type, '') FROM issues i LEFT JOIN workflow_states s ON s.id = i.state_id WHERE i.id = ?1", [issue], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .ok()
            .flatten();
        if let Some((priority, state)) = row {
            if priority == 1 {
                return Urgency::High;
            }
            if matches!(state.as_str(), "completed" | "canceled" | "backlog") {
                return Urgency::Low;
            }
        }
    }
    if cat == "views" { Urgency::Low } else { Urgency::Normal }
}

/// Words for one alert: a heading (what it is about), a line (what happened) and a link.
pub struct Text {
    pub heading: String,
    pub line: String,
    pub url: String,
}

fn humanize(kind: &str) -> String {
    let s = kind.replace('_', " ");
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// "4 updates you follow: Integrations (off track), Sync engine (on track), Billing (at risk)
/// and 1 more".
fn summary_line(data: &Json) -> String {
    let items = data["items"].as_array().cloned().unwrap_or_default();
    let n = data["count"].as_u64().unwrap_or(items.len() as u64) as usize;
    let top: Vec<String> = items
        .iter()
        .take(3)
        .map(|i| {
            let health = i["health"].as_str().unwrap_or_default().replace('_', " ");
            let name = i["target_name"].as_str().unwrap_or_default();
            if health.is_empty() { name.to_string() } else { format!("{name} ({health})") }
        })
        .collect();
    let what = if n == 1 { "1 update you follow".to_string() } else { format!("{n} updates you follow") };
    if top.is_empty() {
        return what;
    }
    let rest = n.saturating_sub(top.len());
    let list = if rest > 0 {
        format!("{} and {rest} more", top.join(", "))
    } else if top.len() > 1 {
        format!("{} and {}", top[..top.len() - 1].join(", "), top[top.len() - 1])
    } else {
        top[0].clone()
    };
    format!("{what}: {list}")
}

/// The start of a longer text, in one line.
fn short(text: &str) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 140 { format!("{}…", one.chars().take(140).collect::<String>()) } else { one }
}

/// What an agent's work needs from its person (agent_apps/board/inbox.rs).
pub(crate) fn agent_sentence(who: &str, data: &Json, short: impl Fn(&str) -> String) -> String {
    match data["reason"].as_str() {
        Some("question") => format!("{who} asks: {}", short(data["text"].as_str().unwrap_or_default())),
        Some("review") => "The result of your agents is ready for review".into(),
        Some("agent_stalled") => format!("{who} has stopped. Offer its part again or go on without it"),
        _ => format!("{who} has not started. Its computer may be off"),
    }
}

fn describe(c: &Connection, public_url: &str, a: &Alert) -> Text {
    let name = |id: &Option<String>| -> String {
        id.as_ref().and_then(|id| c.query_row("SELECT name FROM users WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional().ok().flatten()).unwrap_or_else(|| "Tangent".into())
    };
    let who = match &a.agent {
        Some(_) => crate::agent_identity::signature(c, a.actor.as_deref(), a.agent.as_deref()).ok().flatten().unwrap_or_else(|| name(&a.actor)),
        None => name(&a.actor),
    };
    let mut heading = String::new();
    let mut url = format!("{public_url}/inbox");
    if let Some(issue) = &a.issue_id
        && let Ok(found) = crate::lookup::issue(c, issue)
    {
        let ident = crate::lookup::identifier(c, &found);
        heading = format!("{ident} {}", found["title"].as_str().unwrap_or_default());
        url = format!("{public_url}/issue/{ident}");
    } else if let Some(p) = &a.project_id {
        heading = c.query_row("SELECT name FROM projects WHERE id = ?1", [p], |r| r.get(0)).unwrap_or_default();
    } else if let Some(d) = &a.document_id {
        heading = c.query_row("SELECT title FROM documents WHERE id = ?1", [d], |r| r.get(0)).unwrap_or_default();
    }
    // A pull request in Reviews (reviews.rs): its repo, number and title, and its address on
    // this server, which opens it in the app (REV-21).
    if a.kind.starts_with("pr_")
        && let Some(repo) = a.data["repo"].as_str()
    {
        let n = a.data["number"].as_i64().unwrap_or_default();
        heading = format!("{repo}#{n} {}", a.data["title"].as_str().unwrap_or_default());
        url = format!("{public_url}/{repo}/pull/{n}");
    }
    let state_name = |id: &Json| id.as_str().and_then(|id| c.query_row("SELECT name FROM workflow_states WHERE id = ?1", [id], |r| r.get::<_, String>(0)).ok());
    let snippet = || -> String {
        let body: String = a.comment_id.as_ref().and_then(|id| c.query_row("SELECT body FROM comments WHERE id = ?1", [id], |r| r.get(0)).ok()).unwrap_or_default();
        short(&body)
    };
    let line = match a.kind.as_str() {
        "assigned" => format!("{who} assigned you"),
        "mention" | "update_mention" | "document_mention" | "discussion_mention" | "initiative_update_mention" => {
            let s = snippet();
            if s.is_empty() { format!("{who} mentioned you") } else { format!("{who} mentioned you: {s}") }
        }
        "comment" | "update_comment" | "document_comment" => format!("{who} commented: {}", snippet()),
        "status" => match state_name(&a.data["to_state_id"]) {
            Some(s) => format!("{who} moved it to {s}"),
            None => format!("{who} changed the status"),
        },
        "priority" => {
            let names = ["No priority", "Urgent", "High", "Medium", "Low"];
            let to = a.data["to"].as_i64().and_then(|p| names.get(p as usize)).unwrap_or(&"another priority");
            format!("{who} set the priority to {to}")
        }
        "reminder" | "update_reminder" | "initiative_update_reminder" => "Reminder".into(),
        // Reviews (reviews.rs): the GitHub login acted, not a Tangent user.
        "pr_review_requested" => format!("{} asked for your review", a.data["actor"].as_str().unwrap_or("Someone")),
        "pr_team_review_requested" => format!("{} asked {} for review", a.data["actor"].as_str().unwrap_or("Someone"), a.data["team"].as_str().unwrap_or("your team")),
        "pr_comment" => format!("{} commented: {}", a.data["actor"].as_str().unwrap_or("Someone"), a.data["body"].as_str().unwrap_or_default()),
        "pr_review" => {
            let verb = match a.data["review"].as_str() {
                Some("approved") => "approved",
                Some("changes_requested") => "requested changes",
                _ => "reviewed",
            };
            format!("{} {verb}", a.data["actor"].as_str().unwrap_or("Someone"))
        }
        "pr_checks" => format!("Checks failed: {}", a.data["failing"].as_array().map(|f| f.iter().filter_map(Json::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default()),
        // Agents' shared work (agent_apps/board/inbox.rs).
        "agent_work" => agent_sentence(&who, &a.data, short),
        "pr_queue" => if a.data["queue"] == "added" { "Added to the merge queue".into() } else { "Removed from the merge queue".into() },
        // An update summary (pulse.rs): how many updates, and the first few with their health.
        crate::pulse::DIGEST_KIND => {
            heading = if a.data["schedule"] == "daily" { "Daily update summary" } else { "Weekly update summary" }.into();
            summary_line(&a.data)
        }
        other => format!("{} · {who}", humanize(other)),
    };
    if heading.is_empty() {
        heading = humanize(&a.kind);
    }
    Text { heading, line, url }
}

fn alerts(c: &Connection, sql_where: &str, args: &[&dyn rusqlite::ToSql], limit: usize) -> rusqlite::Result<Vec<Alert>> {
    let sql = format!(
        "SELECT n.id, n.user_id, n.actor_id, n.kind, n.issue_id, n.comment_id, n.project_id, n.document_id, n.data, n.created_at, \
         n.read_at IS NOT NULL, n.snoozed_until IS NOT NULL, n.deleted_at IS NOT NULL, n.agent_id FROM notifications n WHERE {sql_where} ORDER BY n.created_at, n.rowid LIMIT {limit}"
    );
    let mut stmt = c.prepare(&sql)?;
    stmt.query_map(args, |r| {
        let created: String = r.get(9)?;
        Ok(Alert {
            id: r.get(0)?,
            user_id: r.get(1)?,
            actor: r.get(2)?,
            agent: r.get(13)?,
            kind: r.get(3)?,
            issue_id: r.get(4)?,
            comment_id: r.get(5)?,
            project_id: r.get(6)?,
            document_id: r.get(7)?,
            data: r.get::<_, Option<String>>(8)?.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or(Json::Null),
            created_ms: crate::time::parse_ts(&created).unwrap_or(0),
            read: r.get(10)?,
            snoozed: r.get(11)?,
            deleted: r.get(12)?,
        })
    })?
    .collect()
}

/// Whether `user` can still see what notification `id` is about, now: they may have left a
/// private team, lost a page share or been made a guest since it was made, or the issue may be
/// in the trash. Alerts that fail this go out on no channel.
pub fn still_visible(c: &Connection, user: &str, id: &str) -> bool {
    let Ok(Some(row)) = crate::store::read_row(c, &crate::schema::NOTIFICATIONS, id) else { return false };
    if let Some(issue) = row["issue_id"].as_str() {
        let trashed: bool = c.query_row("SELECT trashed_at IS NOT NULL FROM issues WHERE id = ?1", [issue], |r| r.get(0)).optional().ok().flatten().unwrap_or(true);
        if trashed {
            return false;
        }
    }
    crate::access::Access::for_user(c, user).and_then(|a| a.sees_row(c, "notifications", &row)).unwrap_or(false)
}

fn mark(c: &Connection, id: &str, channel: &str, state: &str, reason: Option<&str>, now: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO notification_deliveries (notification_id, channel, state, reason, at) VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(notification_id, channel) DO UPDATE SET state = excluded.state, reason = excluded.reason, at = excluded.at",
        params![id, channel, state, reason, now],
    )?;
    Ok(())
}

/// What one run did, for logs and tests.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Report {
    pub pushed: usize,
    pub emails: usize,
    pub skipped: usize,
}

pub struct Dispatcher {
    pub store: Arc<Store>,
    pub mailer: Arc<Mailer>,
    pub push: Arc<Push>,
    pub public_url: String,
}

impl Dispatcher {
    /// Where delivery starts: notifications created before the first run are never sent.
    fn since(&self) -> String {
        let now = crate::time::format_ts(self.store.now_ms());
        self.store.with_conn(|c| match crate::compat::db::meta_get(c, SINCE_KEY).ok().flatten() {
            Some(s) => s,
            None => {
                let _ = crate::compat::db::meta_set(c, SINCE_KEY, &now);
                now
            }
        })
    }

    pub async fn run_once(&self) -> Report {
        // Never older than the deliveries kept (`prune`).
        let since = self.since().max(crate::time::format_ts(self.store.now_ms() - DELIVERY_RETENTION_MS));
        let mut report = Report::default();
        self.push_pending(&since, &mut report).await;
        self.email_pending(&since, &mut report).await;
        report
    }

    async fn push_pending(&self, since: &str, report: &mut Report) {
        let now_ms = self.store.now_ms();
        let now = crate::time::format_ts(now_ms);
        // Decide in one pass under the lock, send outside it.
        type Planned = (Alert, Vec<Device>, Json);
        let planned: Vec<Planned> = self.store.with_conn(|c| {
            let pending = alerts(c, "n.created_at >= ?1 AND NOT EXISTS (SELECT 1 FROM notification_deliveries d WHERE d.notification_id = n.id AND d.channel = 'push')", &[&since], 500).unwrap_or_default();
            let mut out = vec![];
            for a in pending {
                let prefs = Prefs::load(c, &a.user_id).unwrap_or_else(|_| Prefs::from_json(Json::Null));
                let devices: Vec<Device> = devices_of(c, &a.user_id).unwrap_or_default();
                let skip = if a.deleted || a.read {
                    Some("read")
                } else if a.snoozed {
                    Some("snoozed")
                } else if !still_visible(c, &a.user_id, &a.id) {
                    Some("no longer visible to them")
                } else if !prefs.wants("mobile", &a.kind) {
                    Some("mobile is off for this group")
                } else if devices.is_empty() {
                    Some("no phone registered")
                } else if now_ms - a.created_ms > PUSH_STALE_MS {
                    Some("too old to push")
                } else if prefs.schedule().is_some_and(|s| !s.reachable(now_ms)) {
                    Some("outside reachable hours")
                } else if !self.push.is_configured() {
                    Some("push is not configured on this server")
                } else {
                    None
                };
                if let Some(why) = skip {
                    let _ = mark(c, &a.id, "push", "skipped", Some(why), &now);
                    report.skipped += 1;
                    continue;
                }
                let t = describe(c, &self.public_url, &a);
                let payload = json!({
                    "aps": { "alert": { "title": t.heading, "body": t.line }, "sound": "default", "thread-id": a.issue_id.clone().unwrap_or_else(|| "inbox".into()) },
                    "notification_id": a.id, "issue_id": a.issue_id, "url": t.url,
                });
                out.push((a, devices, payload));
            }
            out
        });
        for (a, devices, payload) in planned {
            let mut any = false;
            let mut failure: Option<String> = None;
            for d in &devices {
                match self.push.send(d, &payload, Some(&a.id), now_ms / 1000).await {
                    Outcome::Sent => {
                        any = true;
                        self.store.with_conn(|c| c.execute("UPDATE push_devices SET last_sent_at = ?1 WHERE token = ?2 AND user_id = ?3", params![now, d.token, a.user_id])).ok();
                    }
                    Outcome::Gone(why) => {
                        tracing::info!("forgetting a push device: {why}");
                        self.store.with_conn(|c| c.execute("DELETE FROM push_devices WHERE token = ?1", [&d.token])).ok();
                    }
                    Outcome::Failed(why) => {
                        tracing::warn!("push failed: {why}");
                        failure = Some(why);
                    }
                }
            }
            self.store.with_conn(|c| {
                if any {
                    report.pushed += 1;
                    mark(c, &a.id, "push", "sent", None, &now)
                } else {
                    report.skipped += 1;
                    mark(c, &a.id, "push", "skipped", Some(failure.as_deref().unwrap_or("every device is gone")), &now)
                }
            })
            .ok();
        }
    }

    async fn email_pending(&self, since: &str, report: &mut Report) {
        let now_ms = self.store.now_ms();
        let now = crate::time::format_ts(now_ms);
        if !self.mailer.is_configured() {
            // Without a mail server nothing can go out; mark the alerts so that setting one up
            // later does not mail out everything that piled up meanwhile.
            self.store.with_conn(|c| {
                let pending = alerts(c, "n.created_at >= ?1 AND NOT EXISTS (SELECT 1 FROM notification_deliveries d WHERE d.notification_id = n.id AND d.channel = 'email')", &[&since], 2000).unwrap_or_default();
                for a in pending {
                    let _ = mark(c, &a.id, "email", "skipped", Some("email is not configured on this server"), &now);
                }
            });
            return;
        }
        let outgoing: Vec<(Vec<String>, Email)> = self.store.with_conn(|c| {
            let pending = alerts(c, "n.created_at >= ?1 AND NOT EXISTS (SELECT 1 FROM notification_deliveries d WHERE d.notification_id = n.id AND d.channel = 'email')", &[&since], 2000).unwrap_or_default();
            let mut by_user: BTreeMap<String, Vec<Alert>> = BTreeMap::new();
            for a in pending {
                by_user.entry(a.user_id.clone()).or_default().push(a);
            }
            let workspace: String = c.query_row("SELECT name FROM workspace LIMIT 1", [], |r| r.get(0)).unwrap_or_else(|_| "Tangent".into());
            let mut out = vec![];
            for (user, list) in by_user {
                let person: Option<(String, Option<String>)> = c
                    .query_row("SELECT name, email FROM users WHERE id = ?1 AND kind = 'person' AND COALESCE(active, 1) = 1", [&user], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()
                    .ok()
                    .flatten();
                let prefs = Prefs::load(c, &user).unwrap_or_else(|_| Prefs::from_json(Json::Null));
                let mut ready: Vec<Alert> = vec![];
                for a in list {
                    let skip = match &person {
                        None => Some("not an active person"),
                        Some((_, None)) => Some("no email address"),
                        _ if !prefs.wants("email", &a.kind) => Some("email is off for this group"),
                        _ if a.deleted || a.read => Some("already read in the app"),
                        _ if a.snoozed => Some("snoozed"),
                        // Checked when the mail is built, so a digest drops what the person
                        // stopped seeing while it waited.
                        _ if !still_visible(c, &user, &a.id) => Some("no longer visible to them"),
                        _ => None,
                    };
                    match skip {
                        Some(why) => {
                            let _ = mark(c, &a.id, "email", "skipped", Some(why), &now);
                            report.skipped += 1;
                        }
                        None => ready.push(a),
                    }
                }
                let Some((name, Some(address))) = person else { continue };
                if ready.is_empty() {
                    continue;
                }
                let first = name.split_whitespace().next().unwrap_or(&name).to_string();
                if prefs.email_format() == "each" {
                    for a in ready {
                        let t = describe(c, &self.public_url, &a);
                        let body = format!(
                            "Hi {first},\n\n{}\n{}\n\n{}\n\n--\nYou get an email for each notification in {workspace}. Change this under Settings > Notifications > Email in the Tangent app.\n",
                            t.heading, t.line, t.url
                        );
                        out.push((vec![a.id.clone()], Email { to: address.clone(), subject: t.heading.clone(), body }));
                    }
                    continue;
                }
                // Digest: wait until the most urgent alert's delay has passed, then send them all.
                let due = ready.iter().map(|a| a.created_ms + delay_ms(urgency(c, a))).min().unwrap_or(i64::MAX);
                if due > now_ms {
                    continue;
                }
                let n = ready.len();
                let mut body = format!("Hi {first},\n\nYou have {n} unread notification{} in {workspace}.\n", if n == 1 { "" } else { "s" });
                for a in &ready {
                    let t = describe(c, &self.public_url, a);
                    body.push_str(&format!("\n{}\n  {}\n  {}\n", t.heading, t.line, t.url));
                }
                body.push_str(&format!(
                    "\nOpen your inbox: {}/inbox\n\n--\nNotifications you read in the app are left out of these emails. Change what you get under Settings > Notifications > Email in the Tangent app.\n",
                    self.public_url
                ));
                let subject = if n == 1 { describe(c, &self.public_url, &ready[0]).heading } else { format!("{n} unread notifications in {workspace}") };
                out.push((ready.iter().map(|a| a.id.clone()).collect(), Email { to: address, subject, body }));
            }
            out
        });
        for (ids, email) in outgoing {
            match self.mailer.send(&email).await {
                Ok(()) => {
                    report.emails += 1;
                    self.store
                        .with_conn(|c| -> rusqlite::Result<()> {
                            for id in &ids {
                                mark(c, id, "email", "sent", None, &now)?;
                            }
                            Ok(())
                        })
                        .ok();
                }
                Err(e) => tracing::warn!("notification email not sent (will retry): {e}"),
            }
        }
    }
}

/// Run delivery every five seconds in the background.
pub fn spawn(dispatcher: Dispatcher) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(5));
        loop {
            every.tick().await;
            let r = dispatcher.run_once().await;
            if r.pushed + r.emails > 0 {
                tracing::info!("notifications delivered: {} pushed, {} emails", r.pushed, r.emails);
            }
        }
    });
}

// ---- routes -------------------------------------------------------------------------------

#[derive(Clone)]
pub struct RouteState {
    pub store: Arc<Store>,
    pub auth: Arc<AuthConfig>,
    pub push: Arc<Push>,
}

fn reply(status: StatusCode, body: Json) -> Response {
    (status, axum::Json(body)).into_response()
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    reply(status, json!({ "error": { "message": message.into() } }))
}

fn me(st: &RouteState, headers: &HeaderMap) -> Result<String, Response> {
    crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))
}

pub fn router(st: RouteState) -> Router {
    Router::new()
        .route("/api/notification-channels/status", get(status))
        .route("/api/push/devices", get(list_devices).post(add_device))
        .route("/api/push/devices/{token}", delete(remove_device))
        .route("/api/push/devices/{token}/verify", post(verify_device))
        .route("/api/server-news", post(server_news))
        .with_state(st)
}

async fn status(State(st): State<RouteState>, headers: HeaderMap) -> Response {
    let user = match me(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let (devices, email): (i64, Option<String>) = st.store.with_conn(|c| {
        (
            c.query_row("SELECT COUNT(*) FROM push_devices WHERE user_id = ?1", [&user], |r| r.get(0)).unwrap_or(0),
            c.query_row("SELECT email FROM users WHERE id = ?1", [&user], |r| r.get(0)).ok().flatten(),
        )
    });
    reply(
        StatusCode::OK,
        json!({
            "email": st.auth.mailer.kind(), "email_address": email,
            "push": st.push.kind(), "push_devices": devices,
            "categories": crate::notify_channels::CATEGORIES.iter().map(|(c, kinds)| json!({"id": c, "kinds": kinds})).collect::<Vec<_>>(),
            "news": NEWS.iter().map(|(k, d)| json!({"kind": k, "default": d})).collect::<Vec<_>>(),
        }),
    )
}

async fn list_devices(State(st): State<RouteState>, headers: HeaderMap) -> Response {
    let user = match me(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let rows = st.store.with_conn(|c| {
        crate::compat::db::plain_rows(
            c,
            "SELECT token, platform, environment, topic, name, created_at, last_sent_at, CASE WHEN verify_hash IS NULL THEN 'active' ELSE 'pending_verification' END AS status \
             FROM push_devices WHERE user_id = ?1 ORDER BY created_at",
            &[&user],
        )
    });
    match rows {
        Ok(devices) => reply(StatusCode::OK, json!({ "devices": devices })),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn add_device(State(st): State<RouteState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match me(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json::Object(input)) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object with `token`") };
    let token = input.get("token").and_then(Json::as_str).unwrap_or("").trim().to_ascii_lowercase();
    if !(32..=200).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return error(StatusCode::BAD_REQUEST, "token must be the device token in hex");
    }
    let environment = match input.get("environment").and_then(Json::as_str) {
        None | Some("production") => "production",
        Some("sandbox") => "sandbox",
        Some(_) => return error(StatusCode::BAD_REQUEST, "environment must be production or sandbox"),
    };
    let text = |k: &str| input.get(k).and_then(Json::as_str).map(|s| s.trim().chars().take(120).collect::<String>()).filter(|s| !s.is_empty());
    let (topic, name) = (text("topic"), text("name"));
    let now_ms = st.store.now_ms();
    let now = crate::time::format_ts(now_ms);
    // The session making the request: the registration lasts as long as it does.
    let session = session_of(&headers);
    // Whose alerts the token gets now. Someone else's live session: this registration waits
    // for the device check, and the owner keeps getting the alerts meanwhile.
    let owner = match st.store.with_conn(|c| owner_of(c, &token)) {
        Ok(o) => o,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if owner.as_deref().is_none_or(|o| o == user) {
        // The caller's own row for this token, never anyone else's.
        let saved = st.store.with_conn(|c| {
            c.execute(
                "INSERT INTO push_devices (id, user_id, token, platform, environment, topic, name, created_at, session_hash, registered_at) VALUES (?1, ?2, ?3, 'ios', ?4, ?5, ?6, ?7, ?8, ?7) \
                 ON CONFLICT(user_id, token) DO UPDATE SET environment = excluded.environment, topic = excluded.topic, name = excluded.name, \
                   session_hash = excluded.session_hash, registered_at = excluded.registered_at, verify_hash = NULL, verify_sent_at = NULL",
                params![uuid::Uuid::new_v4().to_string(), user, token, environment, topic, name, now, session],
            )
        });
        return match saved {
            Ok(_) => reply(StatusCode::CREATED, json!({ "token": token, "environment": environment, "status": "active" })),
            Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
    }
    if !st.push.is_configured() {
        return error(
            StatusCode::CONFLICT,
            "this phone still gets another account's alerts on this server, and the server can't check that the phone is yours because push (APNs) isn't set up; sign out of the other account in the app first",
        );
    }
    let code = verification_code();
    let saved = st.store.with_conn(|c| {
        c.execute(
            "INSERT INTO push_devices (id, user_id, token, platform, environment, topic, name, created_at, session_hash, registered_at, verify_hash, verify_sent_at) \
               VALUES (?1, ?2, ?3, 'ios', ?4, ?5, ?6, ?7, ?8, ?7, ?9, ?7) \
             ON CONFLICT(user_id, token) DO UPDATE SET environment = excluded.environment, topic = excluded.topic, name = excluded.name, \
               session_hash = excluded.session_hash, verify_hash = excluded.verify_hash, verify_sent_at = excluded.verify_sent_at",
            params![uuid::Uuid::new_v4().to_string(), user, token, environment, topic, name, now, session, crate::store::hash_token(&code)],
        )
    });
    if let Err(e) = saved {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let device = Device { token: token.clone(), environment: environment.to_string(), topic };
    let payload = json!({ "aps": { "content-available": 1 }, "tangent_device_check": code });
    match st.push.send_background(&device, &payload, now_ms / 1000).await {
        Outcome::Sent => reply(StatusCode::ACCEPTED, json!({ "token": token, "environment": environment, "status": "pending_verification" })),
        Outcome::Gone(why) => {
            st.store.with_conn(|c| c.execute("DELETE FROM push_devices WHERE token = ?1 AND user_id = ?2 AND verify_hash IS NOT NULL", params![token, user])).ok();
            error(StatusCode::BAD_REQUEST, format!("Apple doesn't know this device token ({why})"))
        }
        Outcome::Failed(why) => error(StatusCode::BAD_GATEWAY, format!("the device check could not be sent: {why}")),
    }
}

/// How long the code of a device check is good for.
pub const VERIFY_TTL_MS: i64 = 10 * MIN_MS;

/// 128 random bits, hex.
fn verification_code() -> String {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 16];
    ring::rand::SystemRandom::new().fill(&mut bytes).expect("system randomness");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The hash of the bearer token making the request (its `tokens` row).
fn session_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().strip_prefix("Bearer ").or_else(|| v.trim().strip_prefix("bearer ")))
        .map(|t| crate::store::hash_token(t.trim()))
}

/// `{code}`: the app echoes the code from the device check's silent push. The caller's own
/// pending registration of this token becomes active, and the phone gets their alerts.
async fn verify_device(State(st): State<RouteState>, headers: HeaderMap, Path(token): Path<String>, body: Bytes) -> Response {
    let user = match me(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let token = token.to_ascii_lowercase();
    let code = serde_json::from_slice::<Json>(&body).ok().and_then(|b| b["code"].as_str().map(|s| s.trim().to_ascii_lowercase())).unwrap_or_default();
    if code.is_empty() {
        return error(StatusCode::BAD_REQUEST, "send {\"code\": …} from the device check");
    }
    let now_ms = st.store.now_ms();
    let now = crate::time::format_ts(now_ms);
    let row: Option<(Option<String>, Option<String>)> = st
        .store
        .with_conn(|c| c.query_row("SELECT verify_hash, verify_sent_at FROM push_devices WHERE user_id = ?1 AND token = ?2", params![user, token], |r| Ok((r.get(0)?, r.get(1)?))).optional())
        .ok()
        .flatten();
    let Some((hash, sent_at)) = row else { return error(StatusCode::NOT_FOUND, "no registration of yours for this device") };
    let Some(hash) = hash else { return reply(StatusCode::OK, json!({ "token": token, "status": "active" })) };
    if sent_at.and_then(|s| crate::time::parse_ts(&s)).is_none_or(|at| now_ms - at > VERIFY_TTL_MS) {
        return error(StatusCode::GONE, "the device check expired; register the phone again");
    }
    if crate::store::hash_token(&code) != hash {
        return error(StatusCode::FORBIDDEN, "that isn't this device's check code");
    }
    let session = session_of(&headers);
    // The phone proved it holds the token: it is the caller's now, and the registrations other
    // people left on it (signed in there before, never signed out) are forgotten.
    let done = st.store.with_conn(|c| -> rusqlite::Result<usize> {
        let tx = c.unchecked_transaction()?;
        let n = tx.execute(
            "UPDATE push_devices SET verify_hash = NULL, verify_sent_at = NULL, registered_at = ?1, session_hash = ?2 WHERE user_id = ?3 AND token = ?4 AND verify_hash = ?5",
            params![now, session, user, token, hash],
        )?;
        if n == 1 {
            tx.execute("DELETE FROM push_devices WHERE token = ?1 AND user_id != ?2", params![token, user])?;
        }
        tx.commit()?;
        Ok(n)
    });
    match done {
        Ok(1) => reply(StatusCode::OK, json!({ "token": token, "status": "active" })),
        Ok(_) => error(StatusCode::CONFLICT, "the registration changed meanwhile; register the phone again"),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// The caller's own registration of this token, and nobody else's (the app calls this before it
/// signs out or switches accounts).
async fn remove_device(State(st): State<RouteState>, headers: HeaderMap, Path(token): Path<String>) -> Response {
    let user = match me(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match st.store.with_conn(|c| c.execute("DELETE FROM push_devices WHERE token = ?1 AND user_id = ?2", params![token.to_ascii_lowercase(), user])) {
        Ok(0) => error(StatusCode::NOT_FOUND, "no such device of yours"),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `{kind, subject, body, dry_run?}`: mail everyone who opted in to `kind` (admins only).
async fn server_news(State(st): State<RouteState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match me(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &user)).ok().flatten();
    if !matches!(role.as_deref(), Some("owner" | "admin")) {
        return error(StatusCode::FORBIDDEN, "only admins can send server mail");
    }
    let Ok(Json::Object(input)) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object with kind, subject and body") };
    let kind = input.get("kind").and_then(Json::as_str).unwrap_or("");
    if !NEWS.iter().any(|(k, _)| *k == kind) {
        return error(StatusCode::BAD_REQUEST, format!("kind must be one of {}", NEWS.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ")));
    }
    let field = |k: &str| input.get(k).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let (Some(subject), Some(text)) = (field("subject"), field("body")) else { return error(StatusCode::BAD_REQUEST, "subject and body are required") };
    let dry_run = input.get("dry_run").and_then(Json::as_bool).unwrap_or(false);
    let (to, skipped) = st.store.with_conn(|c| -> (Vec<(String, String)>, usize) {
        let people: Vec<(String, String, String)> = c
            .prepare("SELECT id, name, email FROM users WHERE kind = 'person' AND COALESCE(active, 1) = 1 AND email IS NOT NULL AND email != '' ORDER BY email")
            .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
            .unwrap_or_default();
        let mut to = vec![];
        let mut skipped = 0;
        for (id, name, email) in people {
            if Prefs::load(c, &id).map(|p| p.wants_news(kind)).unwrap_or(false) {
                to.push((name, email));
            } else {
                skipped += 1;
            }
        }
        (to, skipped)
    });
    if !dry_run && !st.auth.mailer.is_configured() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "email is not configured on this server");
    }
    let label = match kind {
        "changelog" => "What's new",
        "announcements" => "Announcements",
        _ => "Policy updates",
    };
    let mut sent = vec![];
    let mut failed = vec![];
    if !dry_run {
        for (name, address) in &to {
            let first = name.split_whitespace().next().unwrap_or(name);
            let email = Email {
                to: address.clone(),
                subject: subject.clone(),
                body: format!(
                    "Hi {first},\n\n{text}\n\n--\nYou get \"{label}\" email from {} because you opted in. Turn it off under Settings > Notifications in the Tangent app.\n",
                    st.auth.server_name
                ),
            };
            match st.auth.mailer.send(&email).await {
                Ok(()) => sent.push(address.clone()),
                Err(e) => failed.push(json!({ "to": address, "error": e })),
            }
        }
    }
    let mut out = Map::new();
    out.insert("kind".into(), json!(kind));
    out.insert("recipients".into(), json!(to.iter().map(|(_, e)| e).collect::<Vec<_>>()));
    out.insert("opted_out".into(), json!(skipped));
    out.insert("sent".into(), json!(sent.len()));
    out.insert("failed".into(), Json::Array(failed));
    out.insert("dry_run".into(), json!(dry_run));
    reply(StatusCode::OK, Json::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agents_question_is_urgent_and_quoted_everywhere() {
        let store = crate::Store::open_memory().unwrap();
        let mia = store.create_user("Mia", None, "#000").unwrap();
        let coder = store.create_user("Coder", None, "#111").unwrap();
        let (team, _) = crate::seed::create_team(&store, &mia, "TNG", "Tangent", "#000").unwrap();
        let issue: crate::store::Mutation = serde_json::from_value(serde_json::json!({"entity":"issues","id":"i1","kind":"create","data":{"team_id":team,"title":"Checkout"}})).unwrap();
        store.mutate(&mia, None, &[issue]).unwrap();
        let data = serde_json::json!({"reason":"question","text":format!("Which\nregion? {}", "x".repeat(200))});
        store
            .write_internal(&coder, |tx, ctx| crate::inbox::notify_about(tx, ctx, &mia, "agent_work", &[crate::targets::Target::Issue("i1".into())], None, data.clone(), None))
            .unwrap();
        store.with_conn(|c| {
            let a = alerts(c, "n.kind = ?1", &[&"agent_work"], 10).unwrap().remove(0);
            let text = describe(c, "http://t", &a);
            assert!(text.line.starts_with("Coder asks: Which region? x") && text.line.ends_with('…'), "{}", text.line);
            assert_eq!((text.heading.as_str(), urgency(c, &a)), ("TNG-1 Checkout", Urgency::High));
            let row = crate::store::read_row(c, &crate::schema::NOTIFICATIONS, &a.id).unwrap().unwrap();
            let slack = crate::chat::notify::describe_notification(c, "http://t", &row).unwrap();
            assert!(slack.contains("TNG-1") && slack.contains("Coder asks: Which"), "{slack}");
        });
    }

    #[test]
    fn old_device_tables_become_one_row_per_person_and_token() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE users (id TEXT PRIMARY KEY);
             INSERT INTO users VALUES ('u1'), ('u2');
             CREATE TABLE push_devices (id TEXT PRIMARY KEY, user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE, token TEXT NOT NULL UNIQUE,
               platform TEXT NOT NULL DEFAULT 'ios', environment TEXT NOT NULL DEFAULT 'production', topic TEXT, name TEXT, created_at TEXT NOT NULL, last_sent_at TEXT);
             INSERT INTO push_devices (id, user_id, token, created_at) VALUES ('d1', 'u1', 'aa', '2026-01-01T00:00:00Z');",
        )
        .unwrap();
        migrate(&c).unwrap();
        migrate(&c).unwrap();
        c.execute("INSERT INTO push_devices (id, user_id, token, created_at) VALUES ('d2', 'u2', 'aa', '2026-01-02T00:00:00Z')", []).unwrap();
        let rows: i64 = c.query_row("SELECT COUNT(*) FROM push_devices WHERE token = 'aa'", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 2);
        let reg: String = c.query_row("SELECT registered_at FROM push_devices WHERE id = 'd1'", [], |r| r.get(0)).unwrap();
        assert_eq!(reg, "2026-01-01T00:00:00Z");
        assert!(c.execute("INSERT INTO push_devices (id, user_id, token, created_at) VALUES ('d3', 'u1', 'aa', 'x')", []).is_err());
    }
}
