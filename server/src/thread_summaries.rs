//! Resolved thread summaries (ISS-30): a team setting (`teams.resolved_thread_summaries`) that
//! has the workspace's AI connection write a short recap when a comment thread on one of the
//! team's issues is resolved.
//!
//! - Resolving a thread in such a team marks its first comment `thread_summary =
//!   {"status": "pending"}` in the same write (`comments::before_resolve`), so every app shows
//!   "Summarizing…" at once. Reopening the thread, or a reply that reopens it, clears it.
//! - The worker ([`spawn`]; tests call [`tick`]) picks pending threads up after every write and
//!   every minute, sends the thread to the model as the person who resolved it (feature
//!   `thread_summary`, metered and spend-limited like any call), and writes
//!   `{"status": "ready", "text", "model", "at"}`, or `{"status": "failed", "error"}`, as a
//!   synced change. A thread reopened (or resolved again) while the model was answering keeps
//!   whatever its newer state is: the result is dropped.
//! - Only issue threads get one; the setting is off by default.

use crate::Store;
use crate::schema;
use crate::store::record;
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde_json::{Value as Json, json};
use std::sync::Arc;

/// Longest thread text sent to the model (characters).
const MAX_THREAD: usize = 24_000;

static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static KICK: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Guests don't switch the team's summaries (a model call on every resolved thread). Owner-only
/// team settings are enforced with the team's other settings (`teams.rs`).
pub(crate) fn before_write(
    tx: &Transaction<'_>,
    ctx: &crate::store::Ctx<'_>,
    m: &crate::store::Mutation,
    entity: &schema::Entity,
    data: &serde_json::Map<String, Json>,
) -> Result<(), crate::store::MutationError> {
    if entity.name != "teams" || !data.contains_key("resolved_thread_summaries") || ctx.actor_id.is_empty() {
        return Ok(());
    }
    let role = crate::auth::role_of(tx, ctx.actor_id).map_err(|e| crate::store::MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") })?;
    if role.as_deref() == Some("guest") {
        return crate::store::fail(m, "guests can't change resolved thread summaries");
    }
    Ok(())
}

/// What a newly resolved thread's `thread_summary` is: pending when its issue's team writes
/// summaries, else nothing.
pub(crate) fn on_resolve(tx: &Transaction<'_>, before: &Json) -> rusqlite::Result<Json> {
    let Some(issue) = before.get("issue_id").and_then(Json::as_str) else { return Ok(Json::Null) };
    let on: Option<bool> = tx
        .query_row(
            "SELECT t.resolved_thread_summaries FROM issues i JOIN teams t ON t.id = i.team_id WHERE i.id = ?1",
            [issue],
            |r| r.get(0),
        )
        .optional()?;
    Ok(if on.unwrap_or(false) { json!({ "status": "pending" }) } else { Json::Null })
}

/// The thread as the model reads it: who said what, oldest first, the answer marked.
fn thread_text(c: &Connection, root: &str, answer: Option<&str>) -> rusqlite::Result<String> {
    let mut stmt = c.prepare(
        "SELECT c.id, COALESCE(u.name, 'Someone'), c.body FROM comments c LEFT JOIN users u ON u.id = c.user_id
         WHERE c.id = ?1 OR c.parent_id = ?1 ORDER BY (c.id != ?1), c.created_at, c.rowid",
    )?;
    let rows: Vec<(String, String, String)> = stmt.query_map([root], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut out = String::new();
    for (id, who, body) in rows {
        let mark = if Some(id.as_str()) == answer { " (marked as the answer)" } else { "" };
        out.push_str(&format!("{}{mark}:\n{}\n\n", crate::agent::neutralize(&who), crate::agent::neutralize(body.trim())));
    }
    if out.chars().count() > MAX_THREAD {
        out = out.chars().take(MAX_THREAD).collect::<String>() + "\n…";
    }
    Ok(out)
}

const SYSTEM: &str = "You write the recap shown under a resolved comment thread in Tangent, an issue tracker. \
In one to three short sentences of plain text, say what the thread settled: the decision or answer, \
who agreed to what, and any follow-up that was promised. Use only what the thread says. \
No greeting, no heading, no Markdown, no lists.";

struct Pending {
    id: String,
    issue: String,
    team: Option<String>,
    resolved_at: String,
    resolved_by: String,
    answer: Option<String>,
}

/// The pending summaries' own index, so the worker's lookup after every write reads only the
/// threads waiting for one (not every comment).
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("CREATE INDEX IF NOT EXISTS comments_summary_pending ON comments(resolved_at) WHERE json_extract(thread_summary, '$.status') = 'pending';")
}

/// The threads waiting for a summary (the worker reads it after every write).
pub(crate) const PENDING_SQL: &str = "SELECT c.id, c.issue_id, i.team_id, c.resolved_at, COALESCE(c.resolved_by, ''), c.resolving_comment_id
         FROM comments c JOIN issues i ON i.id = c.issue_id
         WHERE c.resolved_at IS NOT NULL AND c.thread_summary IS NOT NULL AND json_extract(c.thread_summary, '$.status') = 'pending'
         ORDER BY c.resolved_at LIMIT 20";

fn pending(c: &Connection) -> rusqlite::Result<Vec<Pending>> {
    c.prepare(PENDING_SQL)?
    .query_map([], |r| Ok(Pending { id: r.get(0)?, issue: r.get(1)?, team: r.get(2)?, resolved_at: r.get(3)?, resolved_by: r.get(4)?, answer: r.get(5)? }))?
    .collect()
}

/// Write the outcome, unless the thread changed meanwhile.
fn finish(store: &Store, p: &Pending, value: Json) {
    let _ = store.write_internal(&p.resolved_by, |tx, ctx| -> rusqlite::Result<()> {
        let n = tx.execute(
            "UPDATE comments SET thread_summary = ?2 WHERE id = ?1 AND resolved_at = ?3 AND json_extract(thread_summary, '$.status') = 'pending'",
            rusqlite::params![p.id, value.to_string(), p.resolved_at],
        )?;
        if n > 0 {
            record(tx, ctx, &schema::COMMENTS, &p.id, None)?;
        }
        Ok(())
    });
}

/// Summarize every pending thread once.
pub async fn tick(store: &Store) {
    let _guard = RUNNING.lock().await;
    let Ok(list) = store.with_conn(pending) else { return };
    for p in list {
        let text = match store.with_conn(|c| thread_text(c, &p.id, p.answer.as_deref())) {
            Ok(t) => t,
            Err(e) => {
                finish(store, &p, json!({ "status": "failed", "error": e.to_string() }));
                continue;
            }
        };
        let run = crate::ai::gateway::Run {
            user_id: p.resolved_by.clone(),
            team_id: p.team.clone(),
            issue_id: Some(p.issue.clone()),
            feature: "thread_summary".into(),
            system: Some(SYSTEM.into()),
            prompt: format!("The resolved thread:\n\n{text}"),
            ..Default::default()
        };
        let value = match crate::ai::gateway::start(store, run).await {
            Ok(o) if !o.text.trim().is_empty() => {
                json!({ "status": "ready", "text": o.text.trim(), "model": o.model, "at": crate::time::format_ts(store.now_ms()) })
            }
            Ok(_) => json!({ "status": "failed", "error": "The model gave no summary." }),
            Err(crate::ai::gateway::RunError::Blocked { blocked, .. }) => json!({ "status": "failed", "error": blocked.message_for(Some(&p.resolved_by)) }),
            Err(crate::ai::gateway::RunError::Unavailable(m)) => json!({ "status": "failed", "error": m }),
            Err(crate::ai::gateway::RunError::Provider { message, .. }) => json!({ "status": "failed", "error": message }),
            Err(e) => json!({ "status": "failed", "error": format!("{e:?}") }),
        };
        finish(store, &p, value);
    }
}

/// Ask the worker to look now.
pub fn kick() {
    KICK.notify_one();
}

/// Background work: after every write, and every minute.
pub fn spawn(store: Arc<Store>) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    tokio::spawn(async move {
        loop {
            tick(&store).await;
            tokio::select! {
                r = rx.recv() => {
                    if matches!(r, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        return;
                    }
                }
                _ = KICK.notified() => {}
                _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    /// The worker's lookup after every write must not scan every comment: it uses the partial
    /// index of pending summaries.
    #[test]
    fn pending_summaries_are_found_through_an_index_not_a_scan() {
        let store = crate::Store::open_memory().unwrap();
        let plan: Vec<String> = store
            .with_conn(|c| c.prepare(&format!("EXPLAIN QUERY PLAN {}", super::PENDING_SQL))?.query_map([], |r| r.get::<_, String>(3))?.collect::<rusqlite::Result<Vec<_>>>())
            .unwrap();
        let plan = plan.join(" | ");
        assert!(plan.contains("comments_summary_pending"), "{plan}");
        assert!(!plan.contains("SCAN c"), "{plan}");
    }
}
