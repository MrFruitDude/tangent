//! The outbound half of the monitoring connectors: follows the op log (like the support poster)
//! and tells each linked vendor record what happened to its issue, never on the request path.
//!
//! - A linked issue is completed: the record is resolved (INT-43 for Sentry).
//! - Canceled: ignored, muted, snoozed or archived, as the vendor calls it.
//! - A completed or canceled issue opened again: the record is reopened.
//! - Moved into a started status: acknowledged (Spike) or in progress (Datadog cases).
//! - A new comment: copied to the record, headed with `adapters::ECHO_MARK` so the vendor's own
//!   webhook doesn't bring it back.
//! - Sentry only: the assignee follows by email (a person with the same email in the Sentry
//!   organization, else unassigned), a Sentry link added in Tangent shows the issue in Sentry's
//!   Linked Issues, and removing it there removes it from Sentry. An issue in a private team
//!   writes nothing to Sentry.
//!
//! Changes made by the vendors themselves (the system Inbound and Sentry users) are never sent
//! back. What a vendor's API cannot take is left out (`Vendor::writes`), and an admin can turn
//! status or comment sync off per vendor (`Settings`).
//!
//! **Delivery is durable**, as in `support/poster.rs`: every planned call goes into
//! `monitoring_outbox` in the same transaction that moves the op-log cursor, then the outbox is
//! drained with retries and backoff; a vendor that is no longer connected drops its calls.

use super::{Action, Vendor, settings};
use crate::Store;
use crate::store::Op;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::sync::Arc;
use std::time::Duration;

const META_KEY: &str = "monitoring_seq";
pub const MAX_ATTEMPTS: i64 = 8;
pub const BACKOFF_MS: &[i64] = &[30_000, 120_000, 600_000, 1_800_000, 3_600_000, 6 * 3_600_000];
const TICK: Duration = Duration::from_secs(30);

/// One call to a vendor.
#[derive(Clone, Debug, PartialEq)]
pub struct Planned {
    pub vendor: Vendor,
    pub external_id: String,
    pub action: Action,
    pub payload: Json,
}

/// Fix where the follower starts (the end of the op log on first start) and seed what it has seen.
pub fn start(store: &Store) -> i64 {
    let now = store.now_ms();
    store.with_conn(|c| match crate::compat::db::meta_get(c, META_KEY).ok().flatten().and_then(|s| s.parse().ok()) {
        Some(s) => s,
        None => {
            let _ = c.execute("INSERT OR IGNORE INTO monitoring_seen (key, state_id, assignee_id, seen_at) SELECT id, state_id, assignee_id, ?1 FROM issues", [now]);
            let _ = c.execute("INSERT OR IGNORE INTO monitoring_seen (key, seen_at) SELECT 'comment:' || id, ?1 FROM comments", [now]);
            let _ = c.execute("INSERT OR IGNORE INTO monitoring_seen (key, seen_at) SELECT 'att:' || id, ?1 FROM attachments", [now]);
            let end: i64 = c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0)).unwrap_or(0);
            let _ = crate::compat::db::meta_set(c, META_KEY, &end.to_string());
            end
        }
    })
}

/// Queue what the op log calls for since the last run, then send what is due. Returns how many
/// vendor calls succeeded.
pub async fn dispatch_pending(store: &Arc<Store>, base: &str) -> usize {
    let mut last = start(store);
    loop {
        let Ok(batch) = store.ops_since(last, 500) else { break };
        let Some(end) = batch.last().map(|o| o.seq) else { break };
        let queued = store.with_conn(|c| -> rusqlite::Result<()> {
            let tx = c.unchecked_transaction()?;
            let now_ms = store.now_ms();
            let now = crate::time::format_ts(now_ms);
            for op in &batch {
                for p in plan(&tx, base, op, now_ms) {
                    tx.execute(
                        "INSERT INTO monitoring_outbox (vendor, external_id, action, payload, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![p.vendor.id(), p.external_id, p.action.id(), p.payload.to_string(), now],
                    )?;
                }
            }
            crate::compat::db::meta_set(&tx, META_KEY, &end.to_string())?;
            tx.commit()
        });
        if let Err(e) = queued {
            tracing::warn!("monitoring write-back: could not queue calls: {e}");
            break;
        }
        last = end;
    }
    drain(store).await
}

/// Start the follower in the background: it runs on every change and every `TICK` (retries).
pub fn spawn(store: Arc<Store>, base: String) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    start(&store);
    tokio::spawn(async move {
        let polling = super::spike::poll(&store, &base);
        tokio::pin!(polling);
        loop {
            dispatch_pending(&store, &base).await;
            tokio::select! {
                _ = &mut polling => return,
                r = rx.recv() => match r {
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                },
                _ = tokio::time::sleep(TICK) => {}
            }
        }
    })
}

pub fn backoff_ms(attempts: i64) -> i64 {
    let i = (attempts.max(1) - 1) as usize;
    BACKOFF_MS[i.min(BACKOFF_MS.len() - 1)]
}

async fn drain(store: &Arc<Store>) -> usize {
    let now = store.now_ms();
    let rows: Vec<(i64, String, String, String, String, i64)> = store.with_conn(|c| {
        c.prepare("SELECT id, vendor, external_id, action, payload, attempts FROM monitoring_outbox WHERE next_at <= ?1 ORDER BY id LIMIT 200")
            .and_then(|mut s| s.query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.collect::<Result<Vec<_>, _>>())
            .unwrap_or_default()
    });
    let mut sent = 0;
    for (id, vendor, ext, action, payload, attempts) in rows {
        let drop = |why: &str| {
            let _ = store.with_conn(|c| c.execute("DELETE FROM monitoring_outbox WHERE id = ?1", [id]));
            if !why.is_empty() {
                tracing::warn!("monitoring write-back: dropped {action} for {vendor} {ext}: {why}");
            }
        };
        let (Some(v), Some(a)) = (Vendor::parse(&vendor), Action::parse(&action)) else {
            drop("unknown vendor or action");
            continue;
        };
        if !super::valid_external_id(v, &ext) {
            drop("not one of the vendor's record ids");
            continue;
        }
        let Ok((conn, creds)) = super::credentials(store, v) else {
            drop("");
            continue;
        };
        let client = super::vendors::Client::new(v, Some(conn), &creds);
        let payload: Json = serde_json::from_str(&payload).unwrap_or(Json::Null);
        if v == Vendor::Spike && !store.with_conn(|c| {
            let s = settings(c, v);
            let enabled = if a == Action::Comment { s.sync_comments } else { s.sync_status };
            enabled && c.query_row(
                "SELECT EXISTS(SELECT 1 FROM spike_imports s JOIN issues i ON i.id=s.issue_id AND i.team_id=s.team_id
                 JOIN monitoring_records m ON m.issue_id=i.id AND m.vendor='spike' AND m.external_id=s.counter_id
                 JOIN attachments a ON a.id=m.attachment_id AND a.issue_id=i.id
                 WHERE s.connection_id=?1 AND s.counter_id=?2 AND s.issue_id=?3 AND i.archived_at IS NULL)",
                params![client.connection,ext,payload["issue_id"].as_str()], |r| r.get::<_,bool>(0)
            ).unwrap_or(false)
        }) {
            drop("");
            continue;
        }
        match super::vendors::act(store, &client, &ext, a, &payload).await {
            Ok(_) => {
                drop("");
                sent += 1;
            }
            Err(e) if attempts + 1 >= MAX_ATTEMPTS => drop(&format!("{e} (gave up after {MAX_ATTEMPTS} tries)")),
            Err(e) => {
                let tries = attempts + 1;
                tracing::warn!("{} {} {ext}: {e}; retrying (try {tries} of {MAX_ATTEMPTS})", v.name(), v.noun());
                let _ = store.with_conn(|c| c.execute("UPDATE monitoring_outbox SET attempts = ?2, next_at = ?3, last_error = ?4 WHERE id = ?1", params![id, tries, now + backoff_ms(tries), e.chars().take(300).collect::<String>()]));
            }
        }
    }
    sent
}

// ---- planning ---------------------------------------------------------------------------------

/// A vendor record on an issue that the write-back may act on.
struct Record {
    vendor: Vendor,
    external_id: String,
    url: String,
    /// A Sentry URL someone pasted (INT-42): its id comes from the URL only, and Sentry is told
    /// only when the URL is in the connected organization (`sentry::act`).
    pasted: bool,
}

/// The vendor records on an issue, from `monitoring_records`: only links a connector wrote (the
/// inbound adapters, Sentry's forms and alerts) or a pasted Sentry URL, never the client-writable
/// `attachments.source` and `external_id`. Ids that are not the vendor's form are left out.
fn records(c: &Connection, issue: &str) -> Vec<Record> {
    let Ok(mut stmt) = c.prepare_cached(
        "SELECT r.vendor, r.external_id, COALESCE(r.url, ''), r.pasted FROM monitoring_records r JOIN attachments a ON a.id = r.attachment_id AND a.issue_id = r.issue_id \
         WHERE r.issue_id = ?1 ORDER BY a.created_at",
    ) else {
        return vec![];
    };
    stmt.query_map([issue], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, bool>(3)?)))
        .map(|it| {
            it.filter_map(Result::ok)
                .filter_map(|(s, ext, url, pasted)| {
                    let v = Vendor::parse(&s)?;
                    super::valid_external_id(v, &ext).then_some(Record { vendor: v, external_id: ext, url, pasted })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn vendor_made(op: &Op) -> bool {
    matches!(op.actor_id.as_deref(), Some(crate::inbound::INBOUND_USER_ID | super::SENTRY_USER_ID))
}

fn team_private(c: &Connection, issue: &str) -> bool {
    c.query_row("SELECT COALESCE(t.private, 0) FROM issues i JOIN teams t ON t.id = i.team_id WHERE i.id = ?1", [issue], |r| r.get::<_, bool>(0)).unwrap_or(false)
}

fn state_type(c: &Connection, state: Option<&str>) -> Option<String> {
    state.and_then(|s| c.query_row("SELECT type FROM workflow_states WHERE id = ?1", [s], |r| r.get(0)).optional().ok().flatten())
}

fn email_of(c: &Connection, user: Option<&str>) -> Option<String> {
    user.and_then(|u| c.query_row("SELECT email FROM users WHERE id = ?1", [u], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten())
}

/// What one op calls for.
pub fn plan(c: &Connection, base: &str, op: &Op, now_ms: i64) -> Vec<Planned> {
    match (op.entity.as_str(), op.kind.as_str()) {
        ("issues", "upsert") => plan_issue(c, base, op, now_ms),
        ("comments", "upsert") => plan_comment(c, base, op, now_ms),
        ("attachments", "upsert") => plan_link(c, base, op, now_ms),
        ("attachments", "delete") => {
            let _ = c.execute("DELETE FROM monitoring_records WHERE attachment_id = ?1", [&op.id]);
            plan_unlink(c, op)
        }
        _ => vec![],
    }
}

fn plan_issue(c: &Connection, base: &str, op: &Op, now_ms: i64) -> Vec<Planned> {
    let Some(row) = op.data.as_ref() else { return vec![] };
    let state = row.get("state_id").and_then(Json::as_str);
    let assignee = row.get("assignee_id").and_then(Json::as_str);
    let prev: Option<(Option<String>, Option<String>)> = c.query_row("SELECT state_id, assignee_id FROM monitoring_seen WHERE key = ?1", [&op.id], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten();
    let _ = c.execute(
        "INSERT INTO monitoring_seen (key, state_id, assignee_id, seen_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(key) DO UPDATE SET state_id = excluded.state_id, assignee_id = excluded.assignee_id, seen_at = excluded.seen_at",
        params![op.id, state, assignee, now_ms],
    );
    let Some((prev_state, prev_assignee)) = prev else { return vec![] };
    if vendor_made(op) {
        return vec![];
    }
    let records = records(c, &op.id);
    if records.is_empty() {
        return vec![];
    }
    let mut actions = vec![];
    if state != prev_state.as_deref() {
        let was = state_type(c, prev_state.as_deref()).unwrap_or_default();
        let now = state_type(c, state).unwrap_or_default();
        let was_closed = matches!(was.as_str(), "completed" | "canceled");
        match now.as_str() {
            "completed" if was != "completed" => actions.push(Action::Resolve),
            "canceled" if was != "canceled" => actions.push(Action::Cancel),
            _ if was_closed && !matches!(now.as_str(), "completed" | "canceled") => {
                actions.push(Action::Reopen);
                if now == "started" {
                    actions.push(Action::Start);
                }
            }
            "started" if was != "started" => actions.push(Action::Start),
            _ => {}
        }
    }
    let assignee_changed = assignee != prev_assignee.as_deref();
    let private = team_private(c, &op.id);
    let mut out = vec![];
    for Record { vendor: v, external_id: ext, url, pasted } in records {
        if v == Vendor::Sentry && private {
            continue;
        }
        let s = settings(c, v);
        for a in &actions {
            if v.writes().contains(a) && (v == Vendor::Sentry || s.sync_status) {
                // Datadog monitor alerts take no write-back; Sentry only
                // resolves, never reopens.
                if v == Vendor::Datadog && !ext.starts_with("case:") {
                    continue;
                }
                if v == Vendor::Spike && actions.contains(&Action::Reopen) {
                    // A resolved incident stays resolved on a local reversal.
                    continue;
                }
                out.push(Planned { vendor: v, external_id: ext.clone(), action: *a, payload: json!({ "record_url": url, "pasted": pasted, "issue_id": op.id }) });
            }
        }
        if assignee_changed && v.writes().contains(&Action::Assign) {
            out.push(Planned { vendor: v, external_id: ext.clone(), action: Action::Assign, payload: json!({ "email": email_of(c, assignee), "record_url": url, "pasted": pasted }) });
        }
    }
    let _ = base;
    out
}

fn plan_comment(c: &Connection, base: &str, op: &Op, now_ms: i64) -> Vec<Planned> {
    let Some(row) = op.data.as_ref() else { return vec![] };
    let first = c.execute("INSERT OR IGNORE INTO monitoring_seen (key, seen_at) VALUES (?1, ?2)", params![format!("comment:{}", op.id), now_ms]).map(|n| n == 1).unwrap_or(false);
    if !first || vendor_made(op) {
        return vec![];
    }
    let issue = row.get("issue_id").and_then(Json::as_str).unwrap_or_default();
    let body = row.get("body").and_then(Json::as_str).unwrap_or_default().trim();
    if issue.is_empty() || body.is_empty() {
        return vec![];
    }
    let records = records(c, issue);
    if records.is_empty() {
        return vec![];
    }
    let Some(issue_row) = crate::store::read_row(c, &crate::schema::ISSUES, issue).ok().flatten() else { return vec![] };
    let ident = crate::lookup::identifier(c, &issue_row);
    let author = row
        .get("created_as")
        .and_then(|v| v["name"].as_str().map(str::to_string))
        .or_else(|| op.actor_id.as_deref().and_then(|a| c.query_row("SELECT name FROM users WHERE id = ?1", [a], |r| r.get(0)).optional().ok().flatten()))
        .unwrap_or_else(|| "Someone".into());
    let text = format!("{} issue {ident}, comment by {author}:\n\n{body}\n\n{}/issue/{ident}", super::adapters::ECHO_MARK, base.trim_end_matches('/'));
    records
        .into_iter()
        .filter(|r| r.vendor.writes().contains(&Action::Comment) && settings(c, r.vendor).sync_comments && (r.vendor != Vendor::Datadog || r.external_id.starts_with("case:")))
        .map(|r| {
            let body = if r.vendor == Vendor::Spike { format!("{text}#comment-{}", super::segment(&op.id)) } else { text.clone() };
            Planned { vendor: r.vendor, external_id: r.external_id, action: Action::Comment, payload: json!({ "body": body, "record_url": r.url, "issue_id": issue }) }
        })
        .collect()
}

/// A Sentry link added in Tangent (a pasted Sentry URL) shows in Sentry. Links Sentry made
/// itself (its Create and Link forms) are known there already. The Sentry issue id comes from
/// the URL alone (`sentry::issue_id_from_url`: a sentry.io host and a numeric id), never from a
/// client-written `external_id`, and the link becomes a record the write-back follows.
fn plan_link(c: &Connection, base: &str, op: &Op, now_ms: i64) -> Vec<Planned> {
    let Some(row) = op.data.as_ref() else { return vec![] };
    let first = c.execute("INSERT OR IGNORE INTO monitoring_seen (key, seen_at) VALUES (?1, ?2)", params![format!("att:{}", op.id), now_ms]).map(|n| n == 1).unwrap_or(false);
    if !first || row.get("source").and_then(Json::as_str) != Some("sentry") || op.client_id.as_deref() == Some(super::SENTRY_CLIENT_ID) || vendor_made(op) {
        return vec![];
    }
    let issue = row.get("issue_id").and_then(Json::as_str).unwrap_or_default();
    let url = row.get("url").and_then(Json::as_str).unwrap_or_default();
    let Some(sentry_id) = super::sentry::issue_id_from_url(url) else { return vec![] };
    if issue.is_empty() || team_private(c, issue) {
        return vec![];
    }
    let Some(issue_row) = crate::store::read_row(c, &crate::schema::ISSUES, issue).ok().flatten() else { return vec![] };
    let ident = crate::lookup::identifier(c, &issue_row);
    let _ = c.execute("INSERT OR REPLACE INTO sentry_links (attachment_id, issue_id, sentry_issue_id) VALUES (?1, ?2, ?3)", params![op.id, issue, sentry_id]);
    let _ = c.execute(
        "INSERT OR REPLACE INTO monitoring_records (attachment_id, vendor, issue_id, external_id, url, pasted) VALUES (?1, 'sentry', ?2, ?3, ?4, 1)",
        params![op.id, issue, sentry_id, url],
    );
    vec![Planned {
        vendor: Vendor::Sentry,
        external_id: sentry_id,
        action: Action::Link,
        payload: json!({ "url": format!("{}/issue/{ident}", base.trim_end_matches('/')), "identifier": ident, "title": issue_row["title"], "attachment_id": op.id, "record_url": url, "pasted": true }),
    }]
}

/// Removing a Sentry link in Tangent removes the issue from Sentry's Linked Issues.
fn plan_unlink(c: &Connection, op: &Op) -> Vec<Planned> {
    let known: Option<(String, String, Option<String>)> = c
        .query_row("SELECT issue_id, sentry_issue_id, external_issue_id FROM sentry_links WHERE attachment_id = ?1", [&op.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .ok()
        .flatten();
    let Some((issue, sentry_id, external)) = known else { return vec![] };
    let _ = c.execute("DELETE FROM sentry_links WHERE attachment_id = ?1", [&op.id]);
    // Like every other write-back, a team that turned private tells Sentry nothing.
    if team_private(c, &issue) {
        return vec![];
    }
    let ident = crate::store::read_row(c, &crate::schema::ISSUES, &issue).ok().flatten().map(|r| crate::lookup::identifier(c, &r)).unwrap_or_default();
    vec![Planned { vendor: Vendor::Sentry, external_id: sentry_id, action: Action::Unlink, payload: json!({ "external_issue_id": external, "identifier": ident }) }]
}
