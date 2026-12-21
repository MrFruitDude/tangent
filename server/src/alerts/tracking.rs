//! Which alerts an issue stands for, and whether each is still open.
//!
//! An issue can stand for several alerts: the one that filed it, and any attached to it later
//! (`attach_to`). Each is a row in `inbound_sources` whose `alert_state` is `open` or `closed`;
//! `NULL` marks a row that is not an alert at all (a form response, an email, a vendor message
//! id kept only to drop retries). A resolved or dismissed alert closes its issue only when no
//! other alert on that issue is still open.
//!
//! Archived issues are never touched by alert intake: a later delivery for an alert whose issue
//! was archived does not reopen, update or comment on it.

use crate::inbound::{Delivery, Lifecycle};
use rusqlite::{Connection, OptionalExtension, params};

/// Source names of alert adapters whose rows existed before `alert_state` did (wave 2).
const ALERT_SOURCES: &[&str] = &[
    "posthog-exception",
    "incidentio-follow-up",
    "rootly-action-item",
    "betterstack-incident",
    "betterstack-error",
    "groundcover",
    "allquiet",
    "aikido",
    "orca",
];

/// The state a delivery leaves its own alert in: `open` while it fires, `closed` once resolved
/// or dismissed, `None` when the delivery is not an alert.
pub fn state_of(d: &Delivery) -> Option<&'static str> {
    match d.lifecycle {
        Lifecycle::Resolve | Lifecycle::Cancel => Some("closed"),
        Lifecycle::Firing => Some("open"),
        Lifecycle::File if d.tracked => Some("open"),
        Lifecycle::File => None,
    }
}

/// Record the state of the alert `(source, external)` in `team_id`.
pub fn mark(c: &Connection, team_id: &str, source: &str, external: &str, state: Option<&str>) -> rusqlite::Result<()> {
    if let Some(state) = state {
        c.execute("UPDATE inbound_sources SET alert_state = ?4 WHERE team_id = ?1 AND source = ?2 AND external_id = ?3", params![team_id, source, external, state])?;
    }
    Ok(())
}

/// How many other alerts on `issue_id` are still open.
pub fn others_open(c: &Connection, issue_id: &str, source: &str, external: &str) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT COUNT(*) FROM inbound_sources WHERE issue_id = ?1 AND alert_state = 'open' AND NOT (source = ?2 AND external_id = ?3)",
        params![issue_id, source, external],
        |r| r.get(0),
    )
}

/// Whether the issue is archived (alert intake leaves archived issues alone).
pub fn archived(c: &Connection, issue_id: &str) -> bool {
    c.query_row("SELECT archived_at IS NOT NULL FROM issues WHERE id = ?1", [issue_id], |r| r.get::<_, bool>(0)).optional().ok().flatten().unwrap_or(false)
}

/// Point an alert at a new issue (its old one was archived) and mark it open.
pub fn repoint(c: &Connection, team_id: &str, source: &str, external: &str, issue_id: &str, state: Option<&str>) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE inbound_sources SET issue_id = ?4, alert_state = ?5, created_at = ?6 WHERE team_id = ?1 AND source = ?2 AND external_id = ?3",
        params![team_id, source, external, issue_id, state, crate::store::now()],
    )?;
    Ok(())
}

/// Databases from before `alert_state`: the rows of the alert adapters are alerts, open while
/// their issue is open. Generic-body rows (`json`) and attached rows stay unknown (`NULL`), so
/// they never hold an issue open. Runs once per row: only rows still `NULL` are looked at.
pub fn backfill(c: &Connection) -> rusqlite::Result<usize> {
    let list = ALERT_SOURCES.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(", ");
    c.execute(
        &format!(
            "UPDATE inbound_sources SET alert_state = CASE WHEN (SELECT s.type FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.id = inbound_sources.issue_id) IN ('completed', 'canceled') THEN 'closed' ELSE 'open' END \
             WHERE alert_state IS NULL AND source IN ({list})"
        ),
        [],
    )
}
