//! The support poster: follows the op log (like the chat poster) and tells linked tickets what
//! happened to their issues, never on the request path (INT-50, INT-56, INT-59).
//!
//! - A linked issue completes or is canceled: an internal note, and a reopen when the vendor's
//!   settings say so (`reopen_on_completed`, `reopen_on_canceled`). A note without reopening
//!   when `note_on_closed` is on. Moving to the locked Duplicate status is told by the merge
//!   note instead (`follow_duplicate`).
//! - Salesforce: closing a linked issue as a duplicate counts as canceled (the case is not merged
//!   and stays linked), and reopening sets the status the admin chose (`salesforce.rs`).
//! - Any other status change: a note when `note_on_status` is on.
//! - A new comment (not one imported from a ticket): a note with the comment, reopening when
//!   `reopen_on_comment` is on; a note alone with `note_on_comment`.
//!
//! **Delivery is durable.** Every planned vendor call goes into `support_outbox` in the same
//! transaction that moves the op-log cursor past the ops that called for it, so a crash never
//! loses one and never plans one twice. The outbox is then drained: a call that succeeds is
//! removed; one that fails is kept with its attempt count and last error and tried again after a
//! backoff (`BACKOFF`), until `MAX_ATTEMPTS`, when it is dropped with a warning. A vendor that is
//! no longer connected drops its queued calls. Duplicate-merge notes (`follow_duplicate`) use
//! the same queue.
//!
//! Status changes are told apart with `support_seen_states` (the last status seen per issue, and
//! `comment:<id>` for comments already seen), seeded from the database the first time the poster
//! starts. Rows for issues and comments that no longer exist, and comment rows older than
//! `SEEN_COMMENT_TTL_MS`, are pruned (`prune`); a comment older than that is never "new".

use super::{Provider, settings};
use crate::Store;
use crate::store::Op;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value as Json;
use std::sync::Arc;
use std::time::Duration;

const META_KEY: &str = "support_seq";
const PRUNED_KEY: &str = "support_pruned_ms";
const PRUNE_EVERY_MS: i64 = 3_600_000;
/// Tries per queued call before it is dropped.
pub const MAX_ATTEMPTS: i64 = 8;
/// Wait before the next try, by attempts so far (the last applies from then on).
pub const BACKOFF_MS: &[i64] = &[30_000, 120_000, 600_000, 1_800_000, 3_600_000, 6 * 3_600_000];
/// How long a seen comment is remembered: older comments are never treated as new.
pub const SEEN_COMMENT_TTL_MS: i64 = 7 * crate::time::DAY_MS;
/// How often the poster wakes to retry queued calls when nothing else happens.
const TICK: Duration = Duration::from_secs(30);

/// One call to a vendor.
#[derive(Clone, Debug, PartialEq)]
pub struct Planned {
    pub provider: Provider,
    pub external_id: String,
    pub note: Option<String>,
    pub reopen: bool,
    /// Front: add this URL to the conversation's links.
    pub link_url: Option<String>,
}

/// Fix where the poster starts (the end of the op log on first start) and seed seen statuses.
pub fn start(store: &Store) -> i64 {
    let now = store.now_ms();
    store.with_conn(|c| match crate::compat::db::meta_get(c, META_KEY).ok().flatten().and_then(|s| s.parse().ok()) {
        Some(s) => s,
        None => {
            let _ = c.execute(
                "INSERT OR IGNORE INTO support_seen_states (issue_id, state_id, seen_at) SELECT id, state_id, ?1 FROM issues",
                [now],
            );
            let _ = c.execute("INSERT OR IGNORE INTO support_seen_states (issue_id, state_id, seen_at) SELECT 'comment:' || id, NULL, ?1 FROM comments", [now]);
            let end: i64 = c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0)).unwrap_or(0);
            let _ = crate::compat::db::meta_set(c, META_KEY, &end.to_string());
            end
        }
    })
}

/// Queue everything the op log calls for since the last run, then send what is due. Returns
/// how many vendor calls succeeded.
pub async fn dispatch_pending(store: &Arc<Store>, base: &str) -> usize {
    let mut last = start(store);
    loop {
        let Ok(batch) = store.ops_since(last, 500) else { break };
        let Some(end) = batch.last().map(|o| o.seq) else { break };
        // Plan, queue and move the cursor in one transaction: the calls are durable before the
        // cursor passes the ops that called for them.
        let queued = store.with_conn(|c| -> rusqlite::Result<()> {
            let tx = c.unchecked_transaction()?;
            let now_ms = store.now_ms();
            let planned: Vec<Planned> = batch.iter().flat_map(|op| plan(&tx, base, op, now_ms)).collect();
            let now = crate::store::now();
            for p in &planned {
                enqueue(&tx, p, &now)?;
            }
            crate::compat::db::meta_set(&tx, META_KEY, &end.to_string())?;
            tx.commit()
        });
        if let Err(e) = queued {
            tracing::warn!("support poster: could not queue notes: {e}");
            break;
        }
        last = end;
    }
    let sent = drain_outbox(store, base).await;
    // Pruning scans the seen states, so it runs at most once an hour.
    let now = store.now_ms();
    let _ = store.with_conn(|c| -> rusqlite::Result<()> {
        let last: i64 = crate::compat::db::meta_get(c, PRUNED_KEY)?.and_then(|s| s.parse().ok()).unwrap_or(0);
        if now - last >= PRUNE_EVERY_MS {
            prune(c, now)?;
            crate::compat::db::meta_set(c, PRUNED_KEY, &now.to_string())?;
        }
        Ok(())
    });
    sent
}

fn enqueue(c: &Connection, p: &Planned, now: &str) -> rusqlite::Result<()> {
    // A link is queued as `link:<url>`; merge notes queue `link:<issue id>` (`follow_duplicate`).
    let note = match &p.link_url {
        Some(u) => Some(format!("link:{u}")),
        None => p.note.clone(),
    };
    c.execute("INSERT INTO support_outbox (provider, external_id, note, reopen, created_at) VALUES (?1, ?2, ?3, ?4, ?5)", params![p.provider.id(), p.external_id, note, p.reopen, now])?;
    Ok(())
}

/// Start the poster in the background: it runs on every change and every `TICK` (for retries).
pub fn spawn(store: Arc<Store>, base: String) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    start(&store);
    tokio::spawn(async move {
        loop {
            dispatch_pending(&store, &base).await;
            tokio::select! {
                r = rx.recv() => match r {
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                },
                _ = tokio::time::sleep(TICK) => {}
            }
        }
    })
}

/// The wait before the next try after `attempts` failures.
pub fn backoff_ms(attempts: i64) -> i64 {
    let i = (attempts.max(1) - 1) as usize;
    BACKOFF_MS[i.min(BACKOFF_MS.len() - 1)]
}

/// Send the queued calls that are due.
async fn drain_outbox(store: &Arc<Store>, base: &str) -> usize {
    let now = store.now_ms();
    let rows: Vec<(i64, String, String, Option<String>, bool, i64)> = store.with_conn(|c| {
        c.prepare("SELECT id, provider, external_id, note, reopen, attempts FROM support_outbox WHERE next_at <= ?1 ORDER BY id LIMIT 200")
            .and_then(|mut s| s.query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, i64>(4)? != 0, r.get(5)?)))?.collect::<Result<Vec<_>, _>>())
            .unwrap_or_default()
    });
    let mut sent = 0;
    for (id, provider, ext, note, reopen, attempts) in rows {
        let drop = |why: &str| {
            let _ = store.with_conn(|c| c.execute("DELETE FROM support_outbox WHERE id = ?1", [id]));
            if !why.is_empty() {
                tracing::warn!("support poster: dropped a note for {provider} {ext}: {why}");
            }
        };
        let Some(p) = Provider::parse(&provider) else {
            drop("unknown vendor");
            continue;
        };
        // Disconnected: nothing goes out any more.
        let Ok(creds) = super::creds(store, p) else {
            drop("");
            continue;
        };
        let res = match note.as_deref().and_then(|n| n.strip_prefix("link:")) {
            Some(target) => {
                let url = if target.starts_with("http://") || target.starts_with("https://") {
                    Some(target.to_string())
                } else {
                    store.with_conn(|c| crate::store::read_row(c, &crate::schema::ISSUES, target).ok().flatten().map(|r| super::issue_summary(c, base, &r)["url"].as_str().unwrap_or_default().to_string()))
                };
                match url {
                    Some(u) => super::vendors::add_link(store, &creds, &ext, &u).await,
                    None => {
                        drop("the issue is gone");
                        continue;
                    }
                }
            }
            None => super::vendors::act(store, &creds, &ext, note.as_deref(), reopen).await,
        };
        match res {
            Ok(()) => {
                drop("");
                sent += 1;
            }
            Err(e) if attempts + 1 >= MAX_ATTEMPTS => drop(&format!("{e} (gave up after {MAX_ATTEMPTS} tries)")),
            Err(e) => {
                let tries = attempts + 1;
                tracing::warn!("{} {} {}: {e}; retrying (try {tries} of {MAX_ATTEMPTS})", p.name(), p.noun(), ext);
                let _ = store.with_conn(|c| {
                    c.execute("UPDATE support_outbox SET attempts = ?2, next_at = ?3, last_error = ?4 WHERE id = ?1", params![id, tries, now + backoff_ms(tries), e.to_string().chars().take(300).collect::<String>()])
                });
            }
        }
    }
    sent
}

/// Forget seen states nothing can change any more: issues and comments that are gone, and
/// comments seen longer ago than `SEEN_COMMENT_TTL_MS`.
pub fn prune(c: &Connection, now_ms: i64) -> rusqlite::Result<usize> {
    let gone = c.execute(
        "DELETE FROM support_seen_states WHERE (issue_id NOT LIKE 'comment:%' AND issue_id NOT IN (SELECT id FROM issues)) \
         OR (issue_id LIKE 'comment:%' AND (substr(issue_id, 9) NOT IN (SELECT id FROM comments) OR COALESCE(seen_at, 0) < ?1))",
        [now_ms - SEEN_COMMENT_TTL_MS],
    )?;
    Ok(gone)
}

// ---- planning ---------------------------------------------------------------------------------

fn s<'a>(row: &'a Json, k: &str) -> &'a str {
    row.get(k).and_then(Json::as_str).unwrap_or_default()
}

/// The support links of an issue: (provider, external id).
fn links(c: &Connection, issue: &str) -> Vec<(Provider, String)> {
    let Ok(mut stmt) = c.prepare_cached("SELECT source, external_id FROM attachments WHERE issue_id = ?1 AND source IN ('zendesk', 'intercom', 'front', 'salesforce') AND external_id IS NOT NULL ORDER BY created_at") else { return vec![] };
    stmt.query_map([issue], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map(|it| it.filter_map(Result::ok).filter_map(|(p, e)| Some((Provider::parse(&p)?, e))).collect())
        .unwrap_or_default()
}

fn swap_seen(c: &Connection, issue: &str, state: Option<&str>, now_ms: i64) -> Option<Option<String>> {
    let prev: Option<Option<String>> = c.query_row("SELECT state_id FROM support_seen_states WHERE issue_id = ?1", [issue], |r| r.get(0)).optional().ok().flatten();
    let _ = c.execute(
        "INSERT INTO support_seen_states (issue_id, state_id, seen_at) VALUES (?1, ?2, ?3) ON CONFLICT(issue_id) DO UPDATE SET state_id = excluded.state_id, seen_at = excluded.seen_at",
        params![issue, state, now_ms],
    );
    prev
}

fn snippet(body: &str) -> String {
    let flat: String = body.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    let mut out: String = flat.chars().take(500).collect();
    if flat.chars().count() > 500 {
        out.push('…');
    }
    out
}

enum Event {
    Completed(String),
    Canceled(String),
    /// Closed as a duplicate (the locked Duplicate status). The help desks hear of it through the
    /// merge note (`follow_duplicate`); a Salesforce case stays linked and counts it as canceled.
    Duplicate(String),
    Status(String),
    Comment { author: String, body: String },
}

/// What one op calls for.
pub fn plan(c: &Connection, base: &str, op: &Op, now_ms: i64) -> Vec<Planned> {
    let Some(row) = op.data.as_ref() else { return vec![] };
    let (issue_id, event) = match (op.entity.as_str(), op.kind.as_str()) {
        ("issues", "upsert") => {
            let state = row.get("state_id").and_then(Json::as_str);
            let prev = swap_seen(c, &op.id, state, now_ms);
            let Some(Some(prev)) = prev else { return vec![] };
            let Some(state) = state.filter(|s| *s != prev) else { return vec![] };
            let Some((name, ty, locked)) = c
                .query_row("SELECT name, type, COALESCE(locked, 0) FROM workflow_states WHERE id = ?1", [state], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?)))
                .optional()
                .ok()
                .flatten()
            else {
                return vec![];
            };
            let event = match ty.as_str() {
                "canceled" if locked => Event::Duplicate(name),
                _ if locked => return vec![],
                "completed" => Event::Completed(name),
                "canceled" => Event::Canceled(name),
                _ => Event::Status(name),
            };
            (op.id.clone(), event)
        }
        ("comments", "upsert") => {
            let issue = s(row, "issue_id");
            // Only a new comment counts, not an edit (first time the poster sees it). A comment
            // older than the seen-state horizon is an edit of one whose row was pruned.
            let created = row.get("created_at").and_then(Json::as_str).and_then(crate::time::parse_ts);
            if created.is_some_and(|t| t < now_ms - SEEN_COMMENT_TTL_MS) {
                return vec![];
            }
            let first = c
                .execute("INSERT OR IGNORE INTO support_seen_states (issue_id, state_id, seen_at) VALUES (?1, NULL, ?2)", params![format!("comment:{}", op.id), now_ms])
                .map(|n| n == 1)
                .unwrap_or(false);
            if issue.is_empty() || !first {
                return vec![];
            }
            let imported: bool = c.query_row("SELECT 1 FROM support_comment_imports WHERE comment_id = ?1", [&op.id], |_| Ok(true)).optional().ok().flatten().unwrap_or(false);
            if imported {
                return vec![];
            }
            let author = row
                .get("created_as")
                .and_then(|v| v["name"].as_str().map(str::to_string))
                .or_else(|| op.actor_id.as_deref().and_then(|a| c.query_row("SELECT name FROM users WHERE id = ?1", [a], |r| r.get(0)).optional().ok().flatten()))
                .unwrap_or_else(|| "Someone".into());
            (issue.to_string(), Event::Comment { author, body: s(row, "body").to_string() })
        }
        _ => return vec![],
    };
    let links = links(c, &issue_id);
    if links.is_empty() {
        return vec![];
    }
    let Some(issue) = crate::store::read_row(c, &crate::schema::ISSUES, &issue_id).ok().flatten() else { return vec![] };
    let summary = super::issue_summary(c, base, &issue);
    let (ident, title, url) = (summary["identifier"].as_str().unwrap_or_default(), s(&issue, "title"), summary["url"].as_str().unwrap_or_default());
    let mut out = vec![];
    for (p, ext) in links {
        let st = settings(c, p);
        let (reopen, note_flag, text) = match &event {
            Event::Completed(n) => (st.reopen_on_completed, st.note_on_closed || st.note_on_status, format!("Tangent issue {ident} \u{201C}{title}\u{201D} was completed ({n}). {url}")),
            Event::Canceled(n) => (st.reopen_on_canceled, st.note_on_closed || st.note_on_status, format!("Tangent issue {ident} \u{201C}{title}\u{201D} was canceled ({n}). {url}")),
            Event::Duplicate(n) if p == Provider::Salesforce => (st.reopen_on_canceled, st.note_on_closed || st.note_on_status, format!("Tangent issue {ident} \u{201C}{title}\u{201D} was closed as a duplicate ({n}). {url}")),
            Event::Duplicate(_) => continue,
            Event::Status(n) => (false, st.note_on_status, format!("Tangent issue {ident} \u{201C}{title}\u{201D} moved to {n}. {url}")),
            Event::Comment { author, body } => (st.reopen_on_comment, st.note_on_comment, format!("New comment on Tangent issue {ident} from {author}:\n\n{}\n\n{url}", snippet(body))),
        };
        // Reopening always comes with a note saying why.
        if reopen || note_flag {
            out.push(Planned { provider: p, external_id: ext, note: Some(text), reopen, link_url: None });
        }
    }
    out
}
