//! The read side reporting and analytics apps rely on: an issue's change history
//! (`Issue.history`, Linear's `IssueHistory`) and a cycle's day-by-day progress
//! (`Cycle.scopeHistory` and its siblings, `Cycle.uncompletedIssuesUponClose`).
//!
//! Both come from the op log, where every write to an issue stores the whole row:
//!
//! - **History** is `history::entries` (the same list the apps' Activity feed shows), with
//!   every tracked field (status, assignee, delegate, priority, estimate, title, description,
//!   labels, project, cycle, parent, team, trash, archive), regardless of the team's verbose
//!   history setting. Entries one person made at the same moment form one `IssueHistory` node.
//!   Newest first, paginated like every connection (`first/after/last/before`).
//! - **Cycle progress** replays the issues that were ever in the cycle: for each day from the
//!   cycle's start (in the team's time zone) to today, or to its last day once it has ended,
//!   each issue's last version before the end of that day counts if it was in the cycle, not
//!   canceled, archived or trashed. Scope is estimate points when the team uses estimates (an
//!   unestimated issue counts 1 with "blank counts as one", else 0) and one per issue
//!   otherwise, as in the apps' cycle graph (`cycles::metrics`); the issue counts are always
//!   one per issue. A future cycle has empty arrays.

use super::model::{Kind, Obj, Out, related};
use super::{Env, invalid};
use crate::cycles::{Team, local_date, midnight};
use crate::history::{self, Snapshot};
use async_graphql::Result;
use rusqlite::params;
use serde_json::{Map, Value as Json, json};
use std::collections::{HashMap, HashSet};

fn str_of<'a>(row: &'a Json, k: &str) -> Option<&'a str> {
    row.get(k).and_then(Json::as_str)
}

// ---- Issue.history ------------------------------------------------------------------------

/// Every field an `IssueHistory` node can report.
const FIELDS: &[&str] =
    &["state_id", "assignee_id", "delegate_id", "priority", "estimate", "title", "description", "label_ids", "project_id", "cycle_id", "parent_id", "team_id", "trashed_at", "archived_at"];

/// `Issue.history`: the issue's changes as `IssueHistory` nodes, newest first.
pub fn issue_history(env: &Env, args: &Map<String, Json>, issue: &Json) -> Result<Out> {
    let id = str_of(issue, "id").unwrap_or_default();
    let viewer = env.caller.user_id.clone();
    let snapshots = env.db(|c| history::issue_snapshots(c, id, &viewer))?.map(|(_, s)| s).unwrap_or_default();
    let mut nodes = nodes_of(id, &snapshots);
    nodes.reverse();
    Ok(Out::One(paginate(nodes, args)?))
}

/// History entries grouped into nodes: one per (moment, person), oldest first.
fn nodes_of(issue: &str, snapshots: &[Snapshot]) -> Vec<Json> {
    let all = history::entries(snapshots, true);
    let mut out: Vec<Json> = vec![];
    for e in all.into_iter().filter(|e| e.kind == "changed") {
        let Some(field) = e.field.as_deref().filter(|f| FIELDS.contains(f)) else { continue };
        let same = out.last().is_some_and(|n| n["createdAt"] == json!(e.at) && n["actorId"] == json!(e.actor_id));
        if !same {
            out.push(json!({ "issueId": issue, "createdAt": e.at, "actorId": e.actor_id }));
        }
        let node = out.last_mut().expect("pushed above");
        let (from, to) = (e.from.unwrap_or(Json::Null), e.to.unwrap_or(Json::Null));
        match field {
            "state_id" => set(node, "State", from, to),
            "assignee_id" => set(node, "Assignee", from, to),
            "delegate_id" => set(node, "Delegate", from, to),
            "project_id" => set(node, "Project", from, to),
            "cycle_id" => set(node, "Cycle", from, to),
            "parent_id" => set(node, "Parent", from, to),
            "team_id" => set(node, "Team", from, to),
            "priority" => {
                node["fromPriority"] = from;
                node["toPriority"] = to;
            }
            "estimate" => {
                node["fromEstimate"] = from;
                node["toEstimate"] = to;
            }
            "title" => {
                node["fromTitle"] = from;
                node["toTitle"] = to;
            }
            "description" => node["updatedDescription"] = json!(true),
            "label_ids" => {
                let set_of = |v: &Json| v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>();
                let (a, b) = (set_of(&from), set_of(&to));
                node["addedLabelIds"] = json!(b.iter().filter(|x| !a.contains(x)).collect::<Vec<_>>());
                node["removedLabelIds"] = json!(a.iter().filter(|x| !b.contains(x)).collect::<Vec<_>>());
            }
            "trashed_at" => node["trashed"] = json!(to.is_string()),
            "archived_at" => {
                node["archived"] = json!(to.is_string());
                node["archivedAt"] = to;
            }
            _ => {}
        }
    }
    for (i, n) in out.iter_mut().enumerate() {
        n["id"] = json!(format!("{issue}:h{i}"));
    }
    out
}

fn set(node: &mut Json, what: &str, from: Json, to: Json) {
    node[format!("from{what}Id")] = from;
    node[format!("to{what}Id")] = to;
}

/// A field of an `IssueHistory` node.
pub fn history_field(env: &Env, v: &Json, field: &str) -> Result<Option<Out>> {
    let id = |k: &str| v.get(k).and_then(Json::as_str);
    let labels = |k: &str| -> Result<Out> {
        let ids: Vec<String> = v[k].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect();
        let mut out = vec![];
        for i in ids {
            if let Some(r) = env.row(Kind::Label, &i)? {
                out.push(Kind::Label.wrap(r));
            }
        }
        Ok(Out::Many(out))
    };
    Ok(Some(match field {
        "updatedAt" => Out::Val(v["createdAt"].clone()),
        "issue" => related(env, Kind::Issue, id("issueId"))?,
        "actor" => related(env, Kind::User, id("actorId"))?,
        "fromState" => related(env, Kind::State, id("fromStateId"))?,
        "toState" => related(env, Kind::State, id("toStateId"))?,
        "fromAssignee" => related(env, Kind::User, id("fromAssigneeId"))?,
        "toAssignee" => related(env, Kind::User, id("toAssigneeId"))?,
        "fromDelegate" => related(env, Kind::User, id("fromDelegateId"))?,
        "toDelegate" => related(env, Kind::User, id("toDelegateId"))?,
        "fromProject" => related(env, Kind::Project, id("fromProjectId"))?,
        "toProject" => related(env, Kind::Project, id("toProjectId"))?,
        "fromCycle" => related(env, Kind::Cycle, id("fromCycleId"))?,
        "toCycle" => related(env, Kind::Cycle, id("toCycleId"))?,
        "fromParent" => related(env, Kind::Issue, id("fromParentId"))?,
        "toParent" => related(env, Kind::Issue, id("toParentId"))?,
        "fromTeam" => related(env, Kind::Team, id("fromTeamId"))?,
        "toTeam" => related(env, Kind::Team, id("toTeamId"))?,
        "addedLabels" => if v["addedLabelIds"].is_array() { labels("addedLabelIds")? } else { Out::Null },
        "removedLabels" => if v["removedLabelIds"].is_array() { labels("removedLabelIds")? } else { Out::Null },
        "descriptionUpdatedBy" => {
            if v["updatedDescription"] == json!(true) {
                match env.row(Kind::User, id("actorId").unwrap_or_default())? {
                    Some(u) => Out::Many(vec![Kind::User.wrap(u)]),
                    None => Out::Many(vec![]),
                }
            } else {
                Out::Null
            }
        }
        "actors" => match env.row(Kind::User, id("actorId").unwrap_or_default())? {
            Some(u) => Out::Many(vec![Kind::User.wrap(u)]),
            None => Out::Many(vec![]),
        },
        // Plain values recorded on the node; any other field is unset for this change.
        _ => match v.get(field) {
            Some(x) => Out::Val(x.clone()),
            None => Out::Null,
        },
    }))
}

// ---- auditEntries -------------------------------------------------------------------------

/// `Query.auditEntries` (admins, as in Linear): the workspace audit log (`audit.rs`), newest
/// first, as Linear's `AuditEntry` (`type`, `actorId`, `ip`, `countryCode`, `metadata`). The
/// Airbyte source (`integrations/airbyte/`) syncs it as its `audit_entries` stream.
pub fn audit_entries(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    let role = env.db(|c| crate::auth::role_of(c, &env.caller.user_id))?;
    if !matches!(role.as_deref(), Some("owner" | "admin")) {
        return Err(super::forbidden("only workspace admins can read the audit log"));
    }
    let conn = env.db(|c| Ok(audit_page(c, args)))??;
    Ok(Out::One(match conn {
        Obj::Connection { nodes, cursors, page, total } => Obj::Connection {
            nodes: nodes.into_iter().map(|n| if let Obj::History(v) = n { Obj::Plain(v) } else { n }).collect(),
            cursors,
            page,
            total,
        },
        other => other,
    }))
}

const AUDIT_COLS: &str = "SELECT id, type, actor_id, ip, country, target_type, target_id, data, created_at FROM audit_events";

fn audit_node(r: &rusqlite::Row<'_>) -> rusqlite::Result<Json> {
    let mut meta: Json = serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or(json!({}));
    if let (Some(t), Some(id)) = (r.get::<_, Option<String>>(5)?, r.get::<_, Option<String>>(6)?) {
        meta["targetType"] = json!(t);
        meta["targetId"] = json!(id);
    }
    let at: String = r.get(8)?;
    Ok(json!({
        "id": r.get::<_, i64>(0)?.to_string(), "type": r.get::<_, String>(1)?, "actorId": r.get::<_, Option<String>>(2)?,
        "ip": r.get::<_, Option<String>>(3)?, "countryCode": r.get::<_, Option<String>>(4)?, "metadata": meta,
        "createdAt": at, "updatedAt": at, "archivedAt": null,
    }))
}

/// One page of the audit log, newest first, read with `LIMIT`/`OFFSET` instead of loading the
/// table: the same pages, cursors, page info and total as [`paginate`] over every entry.
fn audit_page(c: &rusqlite::Connection, args: &Map<String, Json>) -> Result<Obj> {
    let db = |e: rusqlite::Error| async_graphql::Error::new(format!("database error: {e}"));
    let num = |k: &str| args.get(k).and_then(Json::as_i64);
    let cursor = |k: &str| args.get(k).and_then(Json::as_str);
    let (first, last) = (num("first"), num("last"));
    if first.is_some() && last.is_some() {
        return Err(invalid("pass either `first` or `last`, not both"));
    }
    let size = first.or(last).unwrap_or(50);
    if !(0..=250).contains(&size) {
        return Err(invalid("`first` / `last` must be between 0 and 250"));
    }
    let size = size as usize;
    let count = |sql: &str, p: &[&dyn rusqlite::ToSql]| -> Result<usize> { c.query_row(sql, p, |r| r.get::<_, i64>(0)).map(|n| n as usize).map_err(db) };
    let total = count("SELECT COUNT(*) FROM audit_events", &[])?;
    // A cursor's place in the newest-first order: how many entries come before it.
    let position = |cur: &str| -> Result<usize> {
        let id = cur.parse::<i64>().ok().filter(|id| c.query_row("SELECT 1 FROM audit_events WHERE id = ?1", [id], |_| Ok(())).is_ok()).ok_or_else(|| invalid(format!("unknown cursor `{cur}`")))?;
        count("SELECT COUNT(*) FROM audit_events WHERE id > ?1", &[&id])
    };
    let start = match cursor("after") {
        Some(cur) => position(cur)? + 1,
        None => 0,
    };
    let end = match cursor("before") {
        Some(cur) => position(cur)?,
        None => total,
    };
    let (s, e) = if start >= end {
        (start.min(total), start.min(total))
    } else if last.is_some() {
        (end.saturating_sub(size).max(start), end)
    } else {
        (start, (start + size).min(end))
    };
    let nodes: Vec<Json> = c
        .prepare(&format!("{AUDIT_COLS} ORDER BY id DESC LIMIT ?1 OFFSET ?2"))
        .and_then(|mut q| q.query_map(params![(e - s) as i64, s as i64], audit_node)?.collect())
        .map_err(db)?;
    let cursors: Vec<String> = nodes.iter().map(|n| n["id"].as_str().unwrap_or_default().to_string()).collect();
    let page = json!({ "hasNextPage": e < total, "hasPreviousPage": s > 0, "startCursor": cursors.first(), "endCursor": cursors.last() });
    Ok(Obj::Connection { nodes: nodes.into_iter().map(Obj::History).collect(), cursors, page, total })
}

/// A Relay connection over in-memory nodes (`IssueHistory`), keyed by their `id`.
fn paginate(nodes: Vec<Json>, args: &Map<String, Json>) -> Result<Obj> {
    let num = |k: &str| args.get(k).and_then(Json::as_i64);
    let cursor = |k: &str| args.get(k).and_then(Json::as_str);
    let (first, last) = (num("first"), num("last"));
    if first.is_some() && last.is_some() {
        return Err(invalid("pass either `first` or `last`, not both"));
    }
    let size = first.or(last).unwrap_or(50);
    if !(0..=250).contains(&size) {
        return Err(invalid("`first` / `last` must be between 0 and 250"));
    }
    let size = size as usize;
    let ids: Vec<String> = nodes.iter().map(|n| n["id"].as_str().unwrap_or_default().to_string()).collect();
    let position = |c: &str| ids.iter().position(|i| i == c).ok_or_else(|| invalid(format!("unknown cursor `{c}`")));
    let start = match cursor("after") {
        Some(c) => position(c)? + 1,
        None => 0,
    };
    let end = match cursor("before") {
        Some(c) => position(c)?,
        None => ids.len(),
    };
    let (s, e) = if start >= end {
        (start.min(ids.len()), start.min(ids.len()))
    } else if last.is_some() {
        (end.saturating_sub(size).max(start), end)
    } else {
        (start, (start + size).min(end))
    };
    let total = nodes.len();
    let cursors = ids[s..e].to_vec();
    let page = json!({ "hasNextPage": e < ids.len(), "hasPreviousPage": s > 0, "startCursor": cursors.first(), "endCursor": cursors.last() });
    let nodes = nodes.into_iter().skip(s).take(e - s).map(|n| Obj::History(n)).collect();
    Ok(Obj::Connection { nodes, cursors, page, total })
}

// ---- Cycle progress -----------------------------------------------------------------------

/// A cycle's progress after each day.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Progress {
    pub scope: Vec<f64>,
    pub completed_scope: Vec<f64>,
    pub in_progress_scope: Vec<f64>,
    pub issue_count: Vec<f64>,
    pub completed_issue_count: Vec<f64>,
}

/// The ops of every issue that was ever in cycle `?1`. The inner lookup uses the
/// `ops_issue_cycle` expression index (`store.rs`), not a scan of the op log.
pub const CYCLE_VERSIONS_SQL: &str = "SELECT entity_id, created_at, data FROM ops WHERE entity = 'issues' AND audience IS NULL AND entity_id IN \
     (SELECT DISTINCT entity_id FROM ops WHERE entity = 'issues' AND audience IS NULL AND json_extract(data, '$.cycle_id') = ?1 \
      UNION SELECT id FROM issues WHERE cycle_id = ?1) ORDER BY seq";

/// Every version of each issue that was ever in `cycle`, oldest first: `(issue, at ms, row)`.
fn cycle_versions(c: &rusqlite::Connection, cycle: &str) -> rusqlite::Result<HashMap<String, Vec<(i64, Option<Json>)>>> {
    let mut stmt = c.prepare(CYCLE_VERSIONS_SQL)?;
    let rows = stmt.query_map(params![cycle], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))?;
    let mut out: HashMap<String, Vec<(i64, Option<Json>)>> = HashMap::new();
    for row in rows {
        let (id, at, data) = row?;
        let at = crate::time::parse_ts(&at).unwrap_or(0);
        out.entry(id).or_default().push((at, data.and_then(|d| serde_json::from_str(&d).ok())));
    }
    Ok(out)
}

/// The cycle's progress after each of its days so far (see the module notes).
pub fn cycle_progress(env: &Env, cycle: &Json) -> Result<Progress> {
    let id = str_of(cycle, "id").unwrap_or_default();
    let team = str_of(cycle, "team_id").unwrap_or_default();
    let ms = |k: &str| str_of(cycle, k).and_then(crate::time::parse_ts).unwrap_or(0);
    let (start, end) = (ms("starts_at"), ms("ends_at"));
    let now = env.store.now_ms();
    if start > now || end <= start {
        return Ok(Progress::default());
    }
    let (versions, team_row, types) = env.db(|c| {
        let types: HashMap<String, String> = {
            let mut s = c.prepare("SELECT id, type FROM workflow_states")?;
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        Ok((cycle_versions(c, id)?, Team::load(c, team)?, types))
    })?;
    // Only issues the caller can see count.
    let visible: HashSet<String> = {
        let rows = env.db(|c| {
            let mut out = vec![];
            for issue in versions.keys() {
                if let Some(r) = crate::store::read_row(c, &crate::schema::ISSUES, issue)? {
                    out.push(r);
                }
            }
            Ok(out)
        })?;
        env.visible_in(Kind::Issue, rows, true)?.into_iter().filter_map(|r| r["id"].as_str().map(str::to_string)).collect()
    };
    let (points, blank, tz) = match team_row {
        Some(t) => (t.estimates, t.blank_as_one, t.tz),
        None => (false, false, jiff::tz::TimeZone::UTC),
    };
    let first = local_date(start, &tz);
    let last_ms = if end <= now { end - 1 } else { now };
    let last = local_date(last_ms, &tz);
    let mut out = Progress::default();
    let mut day = first;
    while day <= last {
        let next = day.checked_add(jiff::Span::new().days(1)).unwrap_or(day);
        let cutoff = (midnight(next, &tz) - 1).min(end - 1).min(now);
        let (mut scope, mut done, mut started, mut count, mut done_count) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (issue, vs) in &versions {
            if !visible.contains(issue) {
                continue;
            }
            let Some((_, Some(row))) = vs.iter().rev().find(|(at, _)| *at <= cutoff) else { continue };
            if str_of(row, "cycle_id") != Some(id) || row["archived_at"].is_string() || row["trashed_at"].is_string() {
                continue;
            }
            let ty = str_of(row, "state_id").and_then(|s| types.get(s)).map(String::as_str).unwrap_or("");
            if ty == "canceled" {
                continue;
            }
            let w = if points { row["estimate"].as_f64().unwrap_or(if blank { 1.0 } else { 0.0 }) } else { 1.0 };
            scope += w;
            count += 1.0;
            match ty {
                "completed" => {
                    done += w;
                    done_count += 1.0;
                }
                "started" => started += w,
                _ => {}
            }
        }
        out.scope.push(scope);
        out.completed_scope.push(done);
        out.in_progress_scope.push(started);
        out.issue_count.push(count);
        out.completed_issue_count.push(done_count);
        if next == day {
            break;
        }
        day = next;
    }
    Ok(out)
}

/// A cycle's history fields.
pub fn cycle_field(env: &Env, args: &Map<String, Json>, cycle: &Json, field: &str) -> Result<Option<Out>> {
    let id = str_of(cycle, "id").unwrap_or_default();
    let series = |f: fn(Progress) -> Vec<f64>| -> Result<Out> { Ok(Out::Val(json!(f(env.cache.cycle_progress(id, || cycle_progress(env, cycle))?)))) };
    Ok(Some(match field {
        "scopeHistory" => series(|p| p.scope)?,
        "completedScopeHistory" => series(|p| p.completed_scope)?,
        "inProgressScopeHistory" => series(|p| p.in_progress_scope)?,
        "issueCountHistory" => series(|p| p.issue_count)?,
        "completedIssueCountHistory" => series(|p| p.completed_issue_count)?,
        "uncompletedIssuesUponClose" => {
            let ids = uncompleted_upon_close(env, cycle)?;
            Out::One(super::query::list(env, Kind::Issue, args, super::query::Scope::Ids(ids))?)
        }
        _ => return Ok(None),
    }))
}

/// The issues that were in a closed cycle, unfinished (not completed or canceled), when it
/// closed; empty while it is open.
fn uncompleted_upon_close(env: &Env, cycle: &Json) -> Result<Vec<String>> {
    let Some(closed) = str_of(cycle, "completed_at").and_then(crate::time::parse_ts) else { return Ok(vec![]) };
    let id = str_of(cycle, "id").unwrap_or_default();
    let end = str_of(cycle, "ends_at").and_then(crate::time::parse_ts).unwrap_or(closed);
    // Just before the close moved unfinished work on (it happens at the end or when closed early).
    let cutoff = closed.min(end) - 1;
    let (versions, types) = env.db(|c| {
        let types: HashMap<String, String> = {
            let mut s = c.prepare("SELECT id, type FROM workflow_states")?;
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        Ok((cycle_versions(c, id)?, types))
    })?;
    let mut out = vec![];
    for (issue, vs) in versions {
        let Some((_, Some(row))) = vs.iter().rev().find(|(at, _)| *at <= cutoff) else { continue };
        let ty = str_of(row, "state_id").and_then(|s| types.get(s)).map(String::as_str).unwrap_or("");
        if str_of(row, "cycle_id") == Some(id) && !matches!(ty, "completed" | "canceled") && !row["archived_at"].is_string() && !row["trashed_at"].is_string() {
            out.push(issue);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod audit_page_tests {
    use super::*;

    fn ids(o: &Obj) -> (Vec<String>, Json, usize) {
        match o {
            Obj::Connection { cursors, page, total, .. } => (cursors.clone(), page.clone(), *total),
            _ => panic!("not a connection"),
        }
    }

    /// The SQL pages equal the old in-memory pagination over the whole table, for every way of
    /// paging, including cursors at either end and unknown ones.
    #[test]
    fn sql_pages_match_paging_over_every_entry() {
        let store = crate::Store::open_memory().unwrap();
        store.with_conn(|c| {
            for i in 0..23 {
                crate::audit::log(c, &Default::default(), 1_000 + i, "workspace.export", None, Some(("issue", &format!("i{i}"))), json!({"n": i})).unwrap();
            }
        });
        let all: Vec<Json> = store.with_conn(|c| c.prepare(&format!("{AUDIT_COLS} ORDER BY id DESC")).unwrap().query_map([], audit_node).unwrap().collect::<rusqlite::Result<_>>().unwrap());
        let some_ids: Vec<String> = all.iter().map(|n| n["id"].as_str().unwrap().to_string()).collect();
        let (newest, oldest, mid, near) = (some_ids[0].clone(), some_ids[22].clone(), some_ids[11].clone(), some_ids[3].clone());
        let cases: Vec<Json> = vec![
            json!({}),
            json!({"first": 5}),
            json!({"first": 0}),
            json!({"first": 250}),
            json!({"last": 4}),
            json!({"first": 5, "after": mid}),
            json!({"first": 5, "after": oldest}),
            json!({"first": 5, "after": newest}),
            json!({"last": 5, "before": mid}),
            json!({"last": 5, "before": newest}),
            json!({"last": 30, "before": oldest}),
            json!({"first": 3, "after": near, "before": mid}),
            json!({"last": 3, "after": near, "before": mid}),
            json!({"first": 3, "after": mid, "before": near}),
            json!({"after": "nope"}),
            json!({"before": "999999"}),
            json!({"first": 1, "last": 1}),
            json!({"first": 251}),
        ];
        for args in cases {
            let args = args.as_object().unwrap().clone();
            let old = paginate(all.clone(), &args);
            let new = store.with_conn(|c| audit_page(c, &args));
            match (old, new) {
                (Ok(o), Ok(n)) => {
                    assert_eq!(ids(&o), ids(&n), "{args:?}");
                    let nodes = |x: &Obj| match x {
                        Obj::Connection { nodes, .. } => nodes.iter().map(|n| if let Obj::History(v) = n { v.clone() } else { Json::Null }).collect::<Vec<_>>(),
                        _ => vec![],
                    };
                    assert_eq!(nodes(&o), nodes(&n), "{args:?}");
                }
                (Err(o), Err(n)) => assert_eq!(o.message, n.message, "{args:?}"),
                (o, n) => panic!("{args:?}: {:?} vs {:?}", o.map(|x| ids(&x)), n.map(|x| ids(&x))),
            }
        }
    }
}
