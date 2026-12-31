//! Issue history, derived from the op log: every write to an issue appends the full row to
//! `ops`, so comparing consecutive snapshots gives who changed what, and when.
//!
//! - Status, assignee, delegate (an agent working on the issue), priority, project, cycle,
//!   parent and label changes are always listed in every
//!   team's activity.
//! - Sub-issues added to the issue (created under it, or moved under it) and removed from it are
//!   listed on the parent too, by whoever did it (`field: "sub_issues"`, the sub-issue's id in
//!   `to` when added and in `from` when removed). A sub-issue the viewer can't see, or one in the
//!   trash, is left out; so are the ones its creator added while creating it (ISS-03).
//! - Title, description and estimate changes are listed only when the issue's team has
//!   `verbose_history` on. The setting is applied when history is read, so turning it on also
//!   shows earlier changes of those kinds.
//! - Runs of changes to one field by one person within a few minutes merge into one entry
//!   (typing in the description saves often); a run that ends where it started disappears.
//!   Team moves, the trash and the archive (`trashed_at`, `archived_at`, listed always) are
//!   events: each change is its own entry.
//! - Changes the creator makes within `CREATION_GRACE_SECS` of creating an issue count as part
//!   of creating it (ISS-03): history starts from the issue as it stood then. Only property
//!   edits fold: a team move, the trash or a restore, archiving or unarchiving, and closing it
//!   (a completed or canceled status) are always their own entries, and end the window.
//! - Description versions (ISS-12) come from the same snapshots: every distinct description,
//!   one per burst of typing, newest first. Restoring one is an ordinary update.

use crate::api::{Actor, ApiError, AppState};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rusqlite::params;
use serde::Serialize;
use serde_json::{Value as Json_, json};

/// Fields every team's history shows.
pub const ALWAYS: &[&str] = &["state_id", "assignee_id", "delegate_id", "delegate_agent_id", "priority", "project_id", "cycle_id", "parent_id", "label_ids", "team_id", "trashed_at", "archived_at"];
/// Fields shown only with verbose history.
pub const VERBOSE: &[&str] = &["title", "description", "estimate"];
/// The parent's entry for a sub-issue added or removed.
pub const SUB_ISSUES: &str = "sub_issues";
/// Fields whose every change is its own entry: a run of them never merges.
const EVENTS: &[&str] = &["team_id", "trashed_at", "archived_at"];
/// Changes to one field by one person closer together than this merge into one entry.
const MERGE_WINDOW_SECS: i64 = 5 * 60;
/// Changes the creator makes this soon after creating an issue are part of creating it.
pub const CREATION_GRACE_SECS: i64 = 3 * 60;

/// One stored version of an issue: who wrote it, when, and the row after the write (`None`: deleted).
#[derive(Clone)]
pub struct Snapshot {
    pub actor_id: Option<String>,
    /// The actor's agent that wrote it (agent_identity.rs).
    pub agent_id: Option<String>,
    pub at: String,
    pub row: Option<Json_>,
}

impl Snapshot {
    /// A person and their agent, or two of their agents, are different writers.
    fn same_writer(&self, actor: &Option<String>, agent: &Option<String>) -> bool {
        &self.actor_id == actor && &self.agent_id == agent
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    /// "created" or "changed".
    pub kind: &'static str,
    pub at: String,
    pub actor_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<Json_>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<Json_>,
}

/// History entries, oldest first, from an issue's snapshots in op order.
pub fn entries(snapshots: &[Snapshot], verbose: bool) -> Vec<Entry> {
    let fields: Vec<&str> = ALWAYS.iter().chain(if verbose { VERBOSE.iter() } else { [].iter() }).copied().collect();
    entries_for(&fold_creation(snapshots), &fields)
}

/// The creator's writes within the grace window after creating become part of the creation:
/// the first snapshot takes the row as it stood at the end of the window.
fn fold_creation(snapshots: &[Snapshot]) -> Vec<Snapshot> {
    let mut out: Vec<Snapshot> = snapshots.to_vec();
    let Some(first) = out.first().cloned() else { return out };
    if first.row.is_none() {
        return out;
    }
    let mut n = 1;
    while let Some(s) = out.get(n) {
        let within = seconds_between(&first.at, &s.at).is_some_and(|d| d < CREATION_GRACE_SECS);
        if !s.same_writer(&first.actor_id, &first.agent_id) || !within || s.row.is_none() {
            break;
        }
        if let (Some(prev), Some(row)) = (&out[n - 1].row, &s.row)
            && is_milestone(prev, row)
        {
            break;
        }
        n += 1;
    }
    if n > 1 {
        let row = out[n - 1].row.clone();
        out.drain(1..n);
        out[0].row = row;
    }
    out
}

/// A change that is history even right after creating: a team move, the trash or a restore,
/// archiving or unarchiving, and closing the issue (its status becomes completed or canceled).
fn is_milestone(prev: &Json_, row: &Json_) -> bool {
    let differs = |k: &str| prev.get(k).unwrap_or(&Json_::Null) != row.get(k).unwrap_or(&Json_::Null);
    let closed = |k: &str| prev.get(k).is_none_or(Json_::is_null) && row.get(k).is_some_and(Json_::is_string);
    differs("team_id") || differs("trashed_at") || differs("archived_at") || closed("completed_at") || closed("canceled_at")
}

/// One version of an issue's description.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Version {
    pub at: String,
    pub actor_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub description: String,
    /// The description the issue has now.
    pub current: bool,
}

/// Every distinct description an issue had, newest first. Quick successive edits by one person
/// (one burst of typing) are one version: the last text of the burst.
pub fn description_versions(snapshots: &[Snapshot]) -> Vec<Version> {
    let mut out: Vec<Version> = vec![];
    for s in snapshots {
        let Some(row) = &s.row else { break };
        let text = row.get("description").and_then(Json_::as_str).unwrap_or_default().to_string();
        let several = out.len() > 1;
        let Some(last) = out.last_mut() else {
            out.push(Version { at: s.at.clone(), actor_id: s.actor_id.clone(), agent_id: s.agent_id.clone(), description: text, current: false });
            continue;
        };
        if last.description == text {
            continue;
        }
        let burst = several && s.same_writer(&last.actor_id, &last.agent_id) && seconds_between(&last.at, &s.at).is_some_and(|d| d < MERGE_WINDOW_SECS);
        if burst {
            last.description = text;
            last.at = s.at.clone();
        } else {
            out.push(Version { at: s.at.clone(), actor_id: s.actor_id.clone(), agent_id: s.agent_id.clone(), description: text, current: false });
        }
    }
    out.reverse();
    if let Some(v) = out.first_mut() {
        v.current = true;
    }
    out
}

/// An issue's stored versions as `viewer` may read them, with its team's verbose-history
/// setting; `None` when the issue does not exist for them (`access.rs`).
pub fn issue_snapshots(conn: &rusqlite::Connection, id: &str, viewer: &str) -> rusqlite::Result<Option<(bool, Vec<Snapshot>)>> {
    Ok(viewer_snapshots(conn, id, viewer, true)?.map(|(verbose, s, _)| (verbose, s)))
}

/// An issue's stored versions as `viewer` reads them (`None`: the issue does not exist for them),
/// with its team's verbose-history setting and whether they reach it only through a share.
/// Every version is redacted like the issue itself (`Access::redact`): someone it is shared with
/// never learns its project, cycle or milestone from its history either (TEAM-17, MEM-15).
fn viewer_snapshots(conn: &rusqlite::Connection, id: &str, viewer: &str, skip_access_ops: bool) -> rusqlite::Result<Option<(bool, Vec<Snapshot>, bool)>> {
    let Some(row) = crate::store::read_row(conn, &crate::schema::ISSUES, id)? else { return Ok(None) };
    let access = crate::access::Access::for_user(conn, viewer)?;
    if !access.sees_row(conn, "issues", &row)? {
        return Ok(None);
    }
    let team = row["team_id"].as_str().unwrap_or_default();
    let shared_only = crate::issue_sharing::share_only(&access, team);
    let verbose: bool = conn.query_row("SELECT verbose_history FROM teams WHERE id = ?1", [team], |r| r.get::<_, i64>(0).map(|v| v != 0))?;
    // Per-person access ops (a move into a private team) are not versions of the issue.
    let mut stmt = conn.prepare_cached(
        "SELECT actor_id, created_at, data, agent_id FROM ops WHERE entity = 'issues' AND entity_id = ?1 \
         AND (audience IS NULL OR audience = ?2) AND (?3 = 0 OR client_id IS NOT 'access') ORDER BY seq",
    )?;
    let rows = stmt.query_map(params![id, viewer, skip_access_ops], |r| {
        let data: Option<String> = r.get(2)?;
        Ok(Snapshot { actor_id: r.get(0)?, agent_id: r.get(3)?, at: r.get(1)?, row: data.and_then(|d| serde_json::from_str(&d).ok()) })
    })?;
    let mut snapshots = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    // Someone it is shared with reads every version trimmed, even one from before it moved into
    // this team; anyone else reads each version as they would read the issue then.
    for s in &mut snapshots {
        if let Some(r) = s.row.take() {
            s.row = Some(if shared_only { crate::issue_sharing::trim_shared("issues", r) } else { access.redact("issues", r) });
        }
    }
    Ok(Some((verbose, snapshots, shared_only)))
}

/// `issue`'s history as `viewer` sees it.
pub fn entries_of(store: &crate::store::Store, issue: &str, viewer: &str) -> Result<Vec<Entry>, String> {
    store
        .with_conn(|c| -> rusqlite::Result<Option<Vec<Entry>>> {
            let Some((verbose, s, shared_only)) = viewer_snapshots(c, issue, viewer, true)? else { return Ok(None) };
            let list = with_sub_issues(c, issue, viewer, &s, entries(&s, verbose))?;
            Ok(Some(if shared_only { list } else { with_notes(c, issue, list)? }))
        })
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "no such issue".into())
}

/// Record a server note in an issue's history that no op carries (a skipped triage rule action:
/// kind `rule_skipped`, `field` the action, `data` `{rule_id, rule_name, reason}`).
pub(crate) fn note(conn: &rusqlite::Connection, issue: &str, kind: &str, field: Option<&str>, data: &Json_, at: &str) -> rusqlite::Result<()> {
    conn.execute("INSERT INTO issue_history_notes (issue_id, kind, field, data, created_at) VALUES (?1, ?2, ?3, ?4, ?5)", params![issue, kind, field, data.to_string(), at])?;
    Ok(())
}

/// `entries` with the issue's server notes merged in by time: each note is an entry of its own
/// kind (`rule_skipped`), by the Tangent system user, its data in `to`.
pub fn with_notes(conn: &rusqlite::Connection, issue: &str, mut entries: Vec<Entry>) -> rusqlite::Result<Vec<Entry>> {
    let mut stmt = conn.prepare_cached("SELECT kind, field, data, created_at FROM issue_history_notes WHERE issue_id = ?1 ORDER BY id")?;
    let notes = stmt
        .query_map([issue], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (kind, field, data, at) in notes {
        let kind: &'static str = match kind.as_str() {
            "rule_skipped" => "rule_skipped",
            _ => continue,
        };
        let pos = entries.iter().position(|e| e.at > at).unwrap_or(entries.len());
        entries.insert(pos, Entry { kind, at, actor_id: Some(crate::store::lifecycle::SYSTEM_USER.to_string()), agent_id: None, field, from: None, to: serde_json::from_str(&data).ok() });
    }
    Ok(entries)
}

/// `entries` with the sub-issues added to and removed from `parent` merged in by time (see the
/// module notes). `parent_snapshots` are the parent's own versions, for its creation.
pub fn with_sub_issues(conn: &rusqlite::Connection, parent: &str, viewer: &str, parent_snapshots: &[Snapshot], mut entries: Vec<Entry>) -> rusqlite::Result<Vec<Entry>> {
    let access = crate::access::Access::for_user(conn, viewer)?;
    // Every issue that ever had this parent. Ops store compact JSON, so the text test finds
    // them without parsing every version; each match is confirmed below.
    let needle = format!("\"parent_id\":{}", Json_::String(parent.to_string()));
    let children: Vec<String> = conn
        .prepare_cached("SELECT DISTINCT entity_id FROM ops WHERE entity = 'issues' AND entity_id != ?1 AND instr(data, ?2) > 0")?
        .query_map(params![parent, needle], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let created = parent_snapshots.first().filter(|s| s.row.is_some());
    let mut found: Vec<Entry> = vec![];
    for child in children {
        let Some(row) = crate::store::read_row(conn, &crate::schema::ISSUES, &child)? else { continue };
        if row["trashed_at"].is_string() || !access.sees_row(conn, "issues", &row)? {
            continue;
        }
        let mut stmt = conn.prepare_cached(
            "SELECT actor_id, created_at, data, agent_id FROM ops WHERE entity = 'issues' AND entity_id = ?1 \
             AND (audience IS NULL OR audience = ?2) AND client_id IS NOT 'access' ORDER BY seq",
        )?;
        let versions = stmt
            .query_map(params![child, viewer], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut under = false;
        for (actor, at, data, agent) in versions {
            let Some(data) = data.and_then(|d| serde_json::from_str::<Json_>(&d).ok()) else { break };
            let now = data["parent_id"].as_str() == Some(parent);
            if now != under {
                // Added by the parent's creator while creating it: part of creating it.
                let while_creating = now && created.is_some_and(|c| c.same_writer(&actor, &agent) && seconds_between(&c.at, &at).is_some_and(|d| d < CREATION_GRACE_SECS));
                if !while_creating {
                    let id = Some(json!(child));
                    let (from, to) = if now { (None, id) } else { (id, None) };
                    found.push(Entry { kind: "changed", at, actor_id: actor, agent_id: agent, field: Some(SUB_ISSUES.into()), from, to });
                }
                under = now;
            }
        }
    }
    found.sort_by(|a, b| a.at.cmp(&b.at));
    for e in found {
        let pos = entries.iter().position(|x| x.at > e.at).unwrap_or(entries.len());
        entries.insert(pos, e);
    }
    Ok(entries)
}

/// `issue`'s description versions as `viewer` sees them, newest first.
pub fn description_versions_of(store: &crate::store::Store, issue: &str, viewer: &str) -> Result<Vec<Version>, String> {
    match store.with_conn(|c| issue_snapshots(c, issue, viewer)).map_err(|e| e.to_string())? {
        Some((_, s)) => Ok(description_versions(&s)),
        None => Err("no such issue".into()),
    }
}

/// `GET /api/issues/{id}/description-versions` → `{ "versions": [...] }`, newest first.
pub async fn issue_description_versions(State(store): State<AppState>, Actor(viewer): Actor, Path(id): Path<String>) -> Result<Json<Json_>, ApiError> {
    match description_versions_of(&store, &id, &viewer) {
        Ok(v) => Ok(Json(json!({ "versions": v }))),
        Err(e) if e == "no such issue" => Err(ApiError(StatusCode::NOT_FOUND, json!({ "message": e }))),
        Err(e) => Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR, json!({ "message": e }))),
    }
}

/// History entries for any row's snapshots (a project's, in `project_updates.rs`), listing
/// changes to `fields` only, with the same merging rules as issues.
pub fn entries_for(snapshots: &[Snapshot], fields: &[&str]) -> Vec<Entry> {
    let mut out: Vec<Entry> = vec![];
    let mut prev: Option<&Json_> = None;
    for s in snapshots {
        let Some(row) = &s.row else { break }; // deleted: history ends
        match prev {
            None => out.push(Entry { kind: "created", at: s.at.clone(), actor_id: s.actor_id.clone(), agent_id: s.agent_id.clone(), field: None, from: None, to: None }),
            Some(before) => {
                for f in fields {
                    let (a, b) = (before.get(*f).cloned().unwrap_or(Json_::Null), row.get(*f).cloned().unwrap_or(Json_::Null));
                    if a == b {
                        continue;
                    }
                    // Merge into this person's last change of the same field if it was recent,
                    // and nothing else was recorded for that field in between.
                    // Moves, the trash and the archive are events, never merged away.
                    let last = if EVENTS.contains(f) { None } else { out.iter().rposition(|e| e.field.as_deref() == Some(*f)) };
                    if let Some(i) = last
                        && s.same_writer(&out[i].actor_id, &out[i].agent_id)
                        && seconds_between(&out[i].at, &s.at).is_some_and(|d| d < MERGE_WINDOW_SECS)
                    {
                        out[i].to = Some(b.clone());
                        out[i].at = s.at.clone();
                        if out[i].from.as_ref() == Some(&b) {
                            out.remove(i);
                        }
                        continue;
                    }
                    out.push(Entry {
                        kind: "changed",
                        at: s.at.clone(),
                        actor_id: s.actor_id.clone(),
                        agent_id: s.agent_id.clone(),
                        field: Some(f.to_string()),
                        from: Some(a),
                        to: Some(b),
                    });
                }
            }
        }
        prev = Some(row);
    }
    out.sort_by(|a, b| a.at.cmp(&b.at));
    out
}

fn seconds_between(a: &str, b: &str) -> Option<i64> {
    Some((crate::time::parse_ts(b)? - crate::time::parse_ts(a)?).abs() / 1000)
}

/// `GET /api/issues/{id}/history` → `{ "verbose": bool, "entries": [...] }`. Someone who reaches
/// the issue only through a share gets its versions redacted (`viewer_snapshots`) and no server
/// notes, which name the team's triage rules.
pub async fn issue_history(State(store): State<AppState>, Actor(viewer): Actor, Path(id): Path<String>) -> Result<Json<Json_>, ApiError> {
    let fail = |e: rusqlite::Error| ApiError(StatusCode::INTERNAL_SERVER_ERROR, json!({ "message": e.to_string() }));
    // An issue in a team hidden from the viewer (`access.rs`) does not exist for them.
    let Some((verbose, snapshots, shared_only)) = store.with_conn(|c| viewer_snapshots(c, &id, &viewer, false)).map_err(fail)? else {
        return Err(ApiError(StatusCode::NOT_FOUND, json!({ "message": "no such issue" })));
    };
    let list = store.with_conn(|c| with_sub_issues(c, &id, &viewer, &snapshots, entries(&snapshots, verbose))).map_err(fail)?;
    let list = if shared_only { list } else { store.with_conn(|c| with_notes(c, &id, list)).map_err(fail)? };
    Ok(Json(json!({ "verbose": verbose, "entries": list })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(actor: &str, at: &str, row: Json_) -> Snapshot {
        Snapshot { actor_id: Some(actor.into()), agent_id: None, at: at.into(), row: Some(row) }
    }

    fn base() -> Json_ {
        json!({ "title": "Fix sync", "state_id": "todo", "priority": 0, "label_ids": [], "updated_at": "x" })
    }

    fn with(mut row: Json_, k: &str, v: Json_) -> Json_ {
        row[k] = v;
        row
    }

    #[test]
    fn created_then_status_change_and_noise_ignored() {
        let s = vec![
            snap("u1", "2026-01-01T10:00:00.000Z", base()),
            snap("u2", "2026-01-01T11:00:00.000Z", with(with(base(), "state_id", json!("doing")), "updated_at", json!("y"))),
        ];
        let e = entries(&s, false);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].kind, "created");
        assert_eq!(e[1].field.as_deref(), Some("state_id"));
        assert_eq!((e[1].from.clone(), e[1].to.clone()), (Some(json!("todo")), Some(json!("doing"))));
        assert_eq!(e[1].actor_id.as_deref(), Some("u2"));
    }

    #[test]
    fn verbose_fields_only_when_on() {
        let s = vec![
            snap("u1", "2026-01-01T10:00:00.000Z", base()),
            snap("u1", "2026-01-01T11:00:00.000Z", with(base(), "title", json!("Fix sync on wake"))),
        ];
        assert_eq!(entries(&s, false).len(), 1);
        let v = entries(&s, true);
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].field.as_deref(), Some("title"));
    }

    #[test]
    fn label_changes_are_always_listed() {
        let s = vec![
            snap("u1", "2026-01-01T10:00:00.000Z", base()),
            snap("app", "2026-01-01T11:00:00.000Z", with(base(), "label_ids", json!(["needs-fix"]))),
        ];
        let e = entries(&s, false);
        assert_eq!(e.len(), 2, "{e:?}");
        assert_eq!((e[1].field.as_deref(), e[1].actor_id.as_deref()), (Some("label_ids"), Some("app")));
    }

    #[test]
    fn quick_edits_by_one_person_merge_and_round_trips_vanish() {
        let s = vec![
            snap("u1", "2026-01-01T10:00:00.000Z", base()),
            snap("u1", "2026-01-01T11:00:00.000Z", with(base(), "title", json!("Fix"))),
            snap("u1", "2026-01-01T11:01:00.000Z", with(base(), "title", json!("Fix sync now"))),
            snap("u1", "2026-01-01T11:20:00.000Z", with(base(), "priority", json!(2))),
            snap("u1", "2026-01-01T11:21:00.000Z", base()),
        ];
        let e = entries(&s, true);
        // created, one merged title change; the priority change was undone within the window.
        assert_eq!(e.len(), 3, "{e:?}");
        assert_eq!((e[1].from.clone(), e[1].to.clone()), (Some(json!("Fix sync")), Some(json!("Fix sync now"))));
        assert_eq!(e[2].field.as_deref(), Some("title"));
        assert_eq!((e[2].from.clone(), e[2].to.clone()), (Some(json!("Fix sync now")), Some(json!("Fix sync"))));
    }

    #[test]
    fn the_creators_changes_in_the_grace_window_are_part_of_creating() {
        let s = vec![
            snap("u1", "2026-01-01T10:00:00.000Z", base()),
            snap("u1", "2026-01-01T10:01:00.000Z", with(base(), "priority", json!(2))),
            snap("u1", "2026-01-01T10:02:30.000Z", with(with(base(), "priority", json!(2)), "state_id", json!("doing"))),
            // Someone else in the window, and the creator after it, are history again.
            snap("u2", "2026-01-01T10:02:40.000Z", with(with(base(), "priority", json!(3)), "state_id", json!("doing"))),
            snap("u1", "2026-01-01T10:20:00.000Z", with(with(base(), "priority", json!(3)), "state_id", json!("done"))),
        ];
        let e = entries(&s, false);
        let fields: Vec<_> = e.iter().map(|e| e.field.clone()).collect();
        assert_eq!(fields, vec![None, Some("priority".into()), Some("state_id".into())], "{e:?}");
        assert_eq!(e[1].from, Some(json!(2)), "measured from the issue as created");
        assert_eq!(e[2].from, Some(json!("doing")));
    }

    #[test]
    fn description_versions_merge_bursts_newest_first() {
        let d = |t: &str| with(base(), "description", json!(t));
        let s = vec![
            snap("u1", "2026-01-01T10:00:00.000Z", d("one")),
            snap("u1", "2026-01-01T11:00:00.000Z", d("two")),
            snap("u1", "2026-01-01T11:00:05.000Z", d("two!")),
            snap("u1", "2026-01-01T11:30:00.000Z", with(d("two!"), "priority", json!(1))),
            snap("u2", "2026-01-01T11:31:00.000Z", d("three")),
        ];
        let v = description_versions(&s);
        let texts: Vec<_> = v.iter().map(|v| v.description.as_str()).collect();
        assert_eq!(texts, vec!["three", "two!", "one"]);
        assert!(v[0].current && !v[1].current);
        assert_eq!(v[1].at, "2026-01-01T11:00:05.000Z");
    }

    #[test]
    fn other_people_and_late_edits_stay_separate_and_delete_ends() {
        let s = vec![
            snap("u1", "2026-01-01T10:00:00.000Z", base()),
            snap("u1", "2026-01-01T11:00:00.000Z", with(base(), "state_id", json!("doing"))),
            snap("u2", "2026-01-01T11:01:00.000Z", with(base(), "state_id", json!("done"))),
            snap("u2", "2026-01-01T12:00:00.000Z", with(base(), "state_id", json!("todo"))),
            Snapshot { actor_id: Some("u2".into()), agent_id: None, at: "2026-01-01T13:00:00.000Z".into(), row: None },
            snap("u2", "2026-01-01T14:00:00.000Z", with(base(), "state_id", json!("x"))),
        ];
        let e = entries(&s, false);
        assert_eq!(e.iter().filter(|e| e.kind == "changed").count(), 3, "{e:?}");
    }
}
