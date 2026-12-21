//! Tangent -> Jira: follows the op log (like the support and chat posters), never on the request
//! path.
//!
//! - An edit to a synced issue sends the fields that differ from the Jira values last seen
//!   (title, description, assignee, priority, labels, components, due date) and moves the Jira
//!   issue through a transition to the matching status (INT-32). An edit to a synced project does
//!   the same for its epic (INT-33).
//! - A new issue created directly in a team with a two-way mapping is created in Jira, as a Task
//!   (or the space's first standard issue type) (INT-31). Issues moved into the team are not.
//! - A new comment on a synced issue is posted to Jira with its author's own linked Atlassian
//!   credentials (INT-36); without a linked account it stays in Tangent.
//! - Ops written by the sync itself are never sent back (loop prevention). They carry client id
//!   `jira`, which only `Store::mutate_connector` can write: a request naming it is an ordinary
//!   write (`store::CONNECTOR_IDS`).
//! - Status, priority and labels don't map one to one, so they are pushed only when Tangent's
//!   value changed since the last sync (`known["tangent"]`, `tangent_snapshot`), never because
//!   the mapped value differs from Jira's raw one.
//! - A refusal is recorded on the link and shown on the item's banner (INT-37).

use super::client::{self, Jira};
use super::{CLIENT_ID, Link, Site, hash};
use crate::Store;
use crate::store::Op;
use reqwest::Method;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;

const META_KEY: &str = "jira_seq";

#[derive(Clone, Debug, PartialEq)]
pub enum Work {
    PushIssue(String),
    CreateIssue { issue: String, mapping: String },
    PushProject(String),
    PostComment { comment: String, issue: String },
}

/// Where the poster starts: the end of the op log on first start (everything existing counts as
/// seen, so it is never created in Jira).
pub fn start(store: &Store) -> i64 {
    store.with_conn(|c| match crate::compat::db::meta_get(c, META_KEY).ok().flatten().and_then(|s| s.parse().ok()) {
        Some(s) => s,
        None => {
            let _ = c.execute_batch(
                "INSERT OR IGNORE INTO jira_seen (id, team_id) SELECT id, team_id FROM issues;
                 INSERT OR IGNORE INTO jira_seen (id, team_id) SELECT 'comment:' || id, NULL FROM comments;",
            );
            let end: i64 = c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0)).unwrap_or(0);
            let _ = crate::compat::db::meta_set(c, META_KEY, &end.to_string());
            end
        }
    })
}

/// Send everything planned since the last run. Returns how many Jira writes succeeded.
pub async fn dispatch_pending(store: &Arc<Store>, base: &str) -> usize {
    let mut last = start(store);
    let mut sent = 0;
    loop {
        let Ok(batch) = store.ops_since(last, 500) else { break };
        let Some(end) = batch.last().map(|o| o.seq) else { break };
        let mut work: Vec<Work> = vec![];
        store.with_conn(|c| {
            for op in &batch {
                if let Some(w) = plan(c, op)
                    && !work.contains(&w)
                {
                    work.push(w);
                }
            }
        });
        last = end;
        let _ = store.with_conn(|c| crate::compat::db::meta_set(c, META_KEY, &last.to_string()));
        for w in work {
            if run(store, base, &w).await {
                sent += 1;
            }
        }
    }
    sent
}

pub fn spawn(store: Arc<Store>, base: String) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    start(&store);
    tokio::spawn(async move {
        loop {
            dispatch_pending(&store, &base).await;
            match rx.recv().await {
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    })
}

/// What one op calls for.
pub fn plan(c: &Connection, op: &Op) -> Option<Work> {
    if op.kind != "upsert" {
        return None;
    }
    let row = op.data.as_ref()?;
    let ours = op.client_id.as_deref() == Some(CLIENT_ID);
    match op.entity.as_str() {
        "issues" => {
            let team = row["team_id"].as_str().unwrap_or_default();
            let first = c.execute("INSERT OR IGNORE INTO jira_seen (id, team_id) VALUES (?1, ?2)", params![op.id, team]).map(|n| n == 1).unwrap_or(false);
            if ours {
                return None;
            }
            if super::link_by_tangent(c, "issue", &op.id).is_some() {
                return Some(Work::PushIssue(op.id.clone()));
            }
            // Created directly in a two-way team (not moved in, not created before the poster ran).
            let fresh = row["created_at"].as_str() == Some(op.created_at.as_str());
            if first && fresh && row["trashed_at"].is_null() {
                return super::two_way_mapping_for_team(c, team).map(|m| Work::CreateIssue { issue: op.id.clone(), mapping: m.id });
            }
            None
        }
        "projects" if !ours => super::link_by_tangent(c, "project", &op.id).map(|_| Work::PushProject(op.id.clone())),
        "comments" => {
            let first = c.execute("INSERT OR IGNORE INTO jira_seen (id, team_id) VALUES (?1, NULL)", [format!("comment:{}", op.id)]).map(|n| n == 1).unwrap_or(false);
            let issue = row["issue_id"].as_str()?;
            if ours || !first {
                return None;
            }
            let imported = c.query_row("SELECT 1 FROM jira_comments WHERE comment_id = ?1", [&op.id], |_| Ok(())).optional().ok().flatten().is_some();
            if imported || super::link_by_tangent(c, "issue", issue).is_none() {
                return None;
            }
            Some(Work::PostComment { comment: op.id.clone(), issue: issue.to_string() })
        }
        _ => None,
    }
}

async fn run(store: &Arc<Store>, base: &str, w: &Work) -> bool {
    let _ = base;
    let (kind, id, res) = match w {
        Work::PushIssue(id) => ("issue", id.clone(), push_issue(store, id).await),
        Work::CreateIssue { issue, mapping } => ("issue", issue.clone(), create_in_jira(store, issue, mapping).await),
        Work::PushProject(id) => ("project", id.clone(), push_project(store, id).await),
        Work::PostComment { comment, issue } => ("issue", issue.clone(), post_comment(store, comment, issue).await.map_err(|e| format!("A comment wasn't posted to Jira: {e}"))),
    };
    match res {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("jira sync {kind} {id}: {e}");
            super::set_link_state(store, kind, &id, Some(&e));
            false
        }
    }
}

fn site_and_jira(store: &Store, site_id: &str) -> Result<(Site, Jira), String> {
    let s = store.with_conn(|c| super::site(c, site_id)).map_err(|e| e.to_string())?.ok_or("the Jira site was disconnected")?;
    let j = super::jira_for(store, &s)?;
    Ok((s, j))
}

/// Tangent priority -> the Jira priority name.
pub fn priority_name(p: i64) -> Option<&'static str> {
    match p {
        1 => Some("Highest"),
        2 => Some("High"),
        3 => Some("Medium"),
        4 => Some("Low"),
        _ => None,
    }
}

/// The Jira values Tangent's issue stands for (keys as in `inbound::jira_values`). `assignee` is
/// absent when the Tangent assignee has no linked Atlassian account (left as it is in Jira).
fn desired_issue(c: &Connection, site: &Site, j: &Jira, row: &Json, known: &Json) -> Json {
    let ids: Vec<String> = row["label_ids"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect();
    // A Tangent label that is Jira's under another case or spacing keeps Jira's spelling.
    let jira_spelling = |name: &str| known["labels"].as_array().into_iter().flatten().filter_map(Json::as_str).find(|k| k.eq_ignore_ascii_case(name) || k.replace('_', " ").eq_ignore_ascii_case(&name.replace('_', " "))).map(str::to_string);
    let mut labels: Vec<String> = super::inbound::jira_labels_of(c, &ids).into_iter().map(|n| jira_spelling(&n).unwrap_or(n)).collect();
    labels.dedup();
    // Jira labels with no Tangent label of that name stay in Jira.
    for l in known["labels"].as_array().into_iter().flatten().filter_map(Json::as_str) {
        let exists: bool = c.query_row("SELECT 1 FROM labels WHERE lower(name) = lower(?1) OR lower(name) = lower(?2)", params![l, l.replace('_', " ")], |_| Ok(true)).optional().ok().flatten().unwrap_or(false);
        if !exists && !labels.iter().any(|x| x == l) {
            labels.push(l.to_string());
        }
    }
    labels.sort();
    let mut components: Vec<String> = ids
        .iter()
        .filter_map(|id| c.query_row("SELECT component FROM jira_component_labels WHERE label_id = ?1 AND site_id = ?2", params![id, site.id], |r| r.get::<_, String>(0)).optional().ok().flatten())
        .collect();
    components.sort();
    let state: Option<String> = row["state_id"].as_str().and_then(|s| c.query_row("SELECT name FROM workflow_states WHERE id = ?1", [s], |r| r.get(0)).optional().ok().flatten());
    let mut v = json!({
        "summary": row["title"],
        // What Jira will echo back for this text, so a round trip doesn't read as a change.
        "description": j.markdown(&j.rich(row["description"].as_str().unwrap_or_default())),
        "priority": priority_name(row["priority"].as_i64().unwrap_or(0)).or(known["priority"].as_str()),
        "status": state,
        "labels": labels,
        "components": components,
        "duedate": row["due_date"],
    });
    // The project an issue belongs to is its epic in Jira (kept both ways). A Jira parent that is
    // not a synced epic (a sub-task's parent) is left alone.
    let epic = row["project_id"].as_str().and_then(|p| super::link_by_tangent(c, "project", p)).map(|l| l.jira_id);
    match epic {
        Some(e) => v["parent"] = json!(e),
        None if known["parent"].as_str().and_then(|p| super::link_by_jira(c, &site.id, p)).is_some_and(|l| l.kind == "project") => v["parent"] = Json::Null,
        None => {}
    }
    match row["assignee_id"].as_str() {
        // Unassigned here because Jira's assignee has no linked account: leave Jira's as it is.
        None if known["assignee"].as_str().is_some_and(|a| super::user_for_account(c, &site.id, a).is_none()) => {}
        None => v["assignee"] = Json::Null,
        Some(u) => {
            if let Some(a) = super::account_for_user(c, &site.id, u) {
                v["assignee"] = json!(a);
            }
        }
    }
    v
}

fn person_field(j: &Jira, account: &Json) -> Json {
    match (account.as_str(), j.kind) {
        (None, _) => Json::Null,
        (Some(a), client::Kind::Cloud) => json!({ "accountId": a }),
        (Some(a), client::Kind::Server) => json!({ "name": a }),
    }
}

/// The Jira `fields` for the keys that differ.
fn fields_for(j: &Jira, desired: &Json, known: &Json, markdown: &str) -> Map<String, Json> {
    let mut f = Map::new();
    let changed = |k: &str| desired.get(k).is_some_and(|v| *v != known[k]);
    if changed("summary") {
        f.insert("summary".into(), desired["summary"].clone());
    }
    if changed("description") {
        f.insert("description".into(), if markdown.trim().is_empty() { Json::Null } else { j.rich(markdown) });
    }
    if changed("assignee") {
        f.insert("assignee".into(), person_field(j, &desired["assignee"]));
    }
    if changed("priority")
        && let Some(p) = desired["priority"].as_str()
    {
        f.insert("priority".into(), json!({ "name": p }));
    }
    if changed("labels") {
        f.insert("labels".into(), desired["labels"].clone());
    }
    if changed("components") {
        f.insert("components".into(), json!(desired["components"].as_array().into_iter().flatten().map(|c| json!({"name": c})).collect::<Vec<_>>()));
    }
    if changed("duedate") {
        f.insert("duedate".into(), desired["duedate"].clone());
    }
    if changed("parent") {
        f.insert("parent".into(), desired["parent"].as_str().map(|p| json!({ "id": p })).unwrap_or(Json::Null));
    }
    f
}

/// Move the Jira item to `status` (a Tangent status name, else its type's category). Returns the
/// Jira status it reached, or `None` when no transition leads there (left as it is).
async fn transition(store: &Store, j: &Jira, jira_id: &str, status: &str, category: &str) -> Result<Option<String>, String> {
    let t = client::get(store, j, &j.api(&format!("/issue/{jira_id}/transitions"))).await?;
    let list: Vec<&Json> = t["transitions"].as_array().into_iter().flatten().collect();
    let pick = list
        .iter()
        .find(|x| x["to"]["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(status)))
        .or_else(|| list.iter().find(|x| x["to"]["statusCategory"]["key"].as_str() == Some(category)));
    let Some(p) = pick else { return Ok(None) };
    client::call(store, j, Method::POST, &j.api(&format!("/issue/{jira_id}/transitions")), Some(json!({ "transition": { "id": p["id"] } }))).await?;
    Ok(p["to"]["name"].as_str().map(str::to_string))
}

fn category_for(state_type: &str) -> &'static str {
    match state_type {
        "completed" | "canceled" => "done",
        "started" => "indeterminate",
        _ => "new",
    }
}

pub async fn push_issue(store: &Store, issue_id: &str) -> Result<(), String> {
    let Some(link) = store.with_conn(|c| Ok::<_, rusqlite::Error>(super::link_by_tangent(c, "issue", issue_id))).ok().flatten() else { return Ok(()) };
    let (site, j) = site_and_jira(store, &link.site_id)?;
    let Some(row) = store.with_conn(|c| crate::store::read_row(c, &crate::schema::ISSUES, issue_id)).ok().flatten() else { return Ok(()) };
    let (desired, now) = store.with_conn(|c| (desired_issue(c, &site, &j, &row, &link.known), super::tangent_snapshot(c, &row)));
    let md = row["description"].as_str().unwrap_or_default().to_string();
    let mut fields = fields_for(&j, &desired, &link.known, &md);
    // What Tangent last matched Jira with; links made before it was kept have none.
    let last = link.known.get("tangent").filter(|t| t.is_object());
    let unchanged = |k: &str| last.is_some_and(|t| t[k] == now[k]);
    if unchanged("priority") {
        fields.remove("priority");
    }
    if unchanged("label_ids") {
        fields.remove("labels");
    }
    let mut known = link.known.clone();
    if !fields.is_empty() {
        client::call(store, &j, Method::PUT, &j.api(&format!("/issue/{}", link.jira_id)), Some(json!({ "fields": fields }))).await?;
        for k in fields.keys() {
            if let Some(v) = desired.get(k) {
                known[k.as_str()] = v.clone();
            }
        }
    }
    if !unchanged("state_id") {
        status_step(store, &j, &link, &row, &desired, &mut known).await?;
    }
    known["tangent"] = now;
    super::set_known(store, "issue", issue_id, &known);
    super::set_link_state(store, "issue", issue_id, None);
    Ok(())
}

async fn status_step(store: &Store, j: &Jira, link: &Link, row: &Json, desired: &Json, known: &mut Json) -> Result<(), String> {
    let Some(status) = desired["status"].as_str() else { return Ok(()) };
    if known["status"].as_str().is_some_and(|k| k.eq_ignore_ascii_case(status)) {
        return Ok(());
    }
    let ty: String = store
        .with_conn(|c| c.query_row("SELECT type FROM workflow_states WHERE id = ?1", [row["state_id"].as_str().unwrap_or_default()], |r| r.get(0)).optional())
        .ok()
        .flatten()
        .unwrap_or_default();
    if let Some(reached) = transition(store, j, &link.jira_id, status, category_for(&ty)).await? {
        known["status"] = json!(reached);
    }
    Ok(())
}

/// The space's issue type for issues made in Tangent: Task, else its first standard type.
fn issue_type(c: &Connection, site: &str, space: &str) -> Json {
    let meta = super::metadata(c, site);
    let types: Vec<Json> = meta["spaces"].as_array().into_iter().flatten().find(|s| s["key"].as_str() == Some(space)).and_then(|s| s["issue_types"].as_array().cloned()).unwrap_or_default();
    let standard: Vec<&Json> = types.iter().filter(|t| !t["subtask"].as_bool().unwrap_or(false) && !t["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("epic"))).collect();
    match standard.iter().find(|t| t["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("task"))).or(standard.first()) {
        Some(t) if t["id"].is_string() => json!({ "id": t["id"] }),
        _ => json!({ "name": "Task" }),
    }
}

pub async fn create_in_jira(store: &Store, issue_id: &str, mapping_id: &str) -> Result<(), String> {
    let found = store.with_conn(|c| {
        c.query_row("SELECT site_id, space_key FROM jira_mappings WHERE id = ?1", [mapping_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional()
    });
    let Ok(Some((site_id, space))) = found else { return Ok(()) };
    let (site, j) = site_and_jira(store, &site_id)?;
    let Some(row) = store.with_conn(|c| crate::store::read_row(c, &crate::schema::ISSUES, issue_id)).ok().flatten() else { return Ok(()) };
    let (desired, kind, reporter) = store.with_conn(|c| {
        let reporter = row["creator_id"].as_str().and_then(|u| super::account_for_user(c, &site.id, u));
        (desired_issue(c, &site, &j, &row, &json!({})), issue_type(c, &site.id, &space), reporter)
    });
    let md = row["description"].as_str().unwrap_or_default().to_string();
    let mut fields = fields_for(&j, &desired, &json!({}), &md);
    fields.insert("project".into(), json!({ "key": space }));
    fields.insert("issuetype".into(), kind);
    if fields.get("assignee").is_some_and(Json::is_null) {
        fields.remove("assignee");
    }
    if fields.get("description").is_some_and(Json::is_null) {
        fields.remove("description");
    }
    if let Some(r) = reporter {
        fields.insert("reporter".into(), person_field(&j, &json!(r)));
    }
    let created = match client::call(store, &j, Method::POST, &j.api("/issue"), Some(json!({ "fields": fields }))).await {
        Ok(v) => v,
        Err(e) => {
            // No link yet: record the failure on one so the banner can say so.
            let now = crate::time::format_ts(store.now_ms());
            let _ = store.with_conn(|c| c.execute("INSERT OR IGNORE INTO jira_links (kind, tangent_id, site_id, jira_id, jira_key, mapping_id, state, error, error_at, known) VALUES ('issue', ?1, ?2, ?3, '', ?4, 'error', ?5, ?6, '{}')", params![issue_id, site.id, format!("pending:{issue_id}"), mapping_id, format!("Jira didn't create the issue: {e}"), now]));
            return Err(format!("Jira didn't create the issue: {e}"));
        }
    };
    let jira_id = created["id"].as_str().map(str::to_string).or_else(|| created["id"].as_i64().map(|n| n.to_string())).ok_or("Jira answered without an issue id")?;
    let key = created["key"].as_str().unwrap_or_default().to_string();
    let mut known = desired.clone();
    known["status"] = Json::Null;
    known["tangent"] = store.with_conn(|c| super::tangent_snapshot(c, &row));
    if !known.get("assignee").is_some_and(|a| a.is_string()) {
        known["assignee"] = Json::Null;
    }
    let now = crate::time::format_ts(store.now_ms());
    store
        .with_conn(|c| {
            c.execute("DELETE FROM jira_links WHERE kind = 'issue' AND tangent_id = ?1", [issue_id])?;
            c.execute("INSERT INTO jira_links (kind, tangent_id, site_id, jira_id, jira_key, mapping_id, synced_at, known) VALUES ('issue', ?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![issue_id, site.id, jira_id, key, mapping_id, now, known.to_string()])
        })
        .map_err(|e| e.to_string())?;
    let actor = row["creator_id"].as_str().map(str::to_string).or_else(|| site.created_by.clone()).unwrap_or_default();
    let link = crate::store::external_links::ExternalLink {
        issue_id: issue_id.to_string(),
        source: super::SOURCE.into(),
        external_id: key.clone(),
        url: super::browse_url(&site.base, &key),
        title: row["title"].as_str().map(|t| t.chars().take(250).collect()),
        subtitle: None,
        metadata: Some(json!({ "attributes": [{"name": "Site", "value": site.host}] })),
    };
    let _ = crate::store::external_links::upsert(store, &actor, Some(CLIENT_ID), &link);
    // Bring the Jira status in line with Tangent's.
    let link = store.with_conn(|c| Ok::<_, rusqlite::Error>(super::link_by_tangent(c, "issue", issue_id))).ok().flatten().ok_or("link lost")?;
    let mut known = link.known.clone();
    status_step(store, &j, &link, &row, &desired, &mut known).await?;
    super::set_known(store, "issue", issue_id, &known);
    super::set_link_state(store, "issue", issue_id, None);
    Ok(())
}

fn epic_status_name(status: &str) -> &'static str {
    match status {
        "completed" | "canceled" => "Done",
        "started" | "paused" => "In Progress",
        _ => "To Do",
    }
}

fn project_category(status: &str) -> &'static str {
    match status {
        "completed" | "canceled" => "done",
        "started" | "paused" => "indeterminate",
        _ => "new",
    }
}

pub async fn push_project(store: &Store, project_id: &str) -> Result<(), String> {
    let Some(link) = store.with_conn(|c| Ok::<_, rusqlite::Error>(super::link_by_tangent(c, "project", project_id))).ok().flatten() else { return Ok(()) };
    let (site, j) = site_and_jira(store, &link.site_id)?;
    let Some(row) = store.with_conn(|c| crate::store::read_row(c, &crate::schema::PROJECTS, project_id)).ok().flatten() else { return Ok(()) };
    let desired = store.with_conn(|c| {
        let mut labels: Vec<String> = row["label_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Json::as_str)
            .filter_map(|id| c.query_row("SELECT name FROM project_labels WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional().ok().flatten())
            .map(|n| n.replace(' ', "_"))
            .collect();
        labels.sort();
        let mut v = json!({
            "summary": row["name"],
            "description": j.markdown(&j.rich(row["description"].as_str().unwrap_or_default())),
            "priority": priority_name(row["priority"].as_i64().unwrap_or(0)).or(link.known["priority"].as_str()),
            "labels": labels,
        });
        match row["lead_id"].as_str() {
            None if link.known["assignee"].as_str().is_some_and(|a| super::user_for_account(c, &site.id, a).is_none()) => {}
            None => v["assignee"] = Json::Null,
            Some(u) => {
                if let Some(a) = super::account_for_user(c, &site.id, u) {
                    v["assignee"] = json!(a);
                }
            }
        }
        v
    });
    let md = row["description"].as_str().unwrap_or_default().to_string();
    let mut fields = fields_for(&j, &desired, &link.known, &md);
    let now = store.with_conn(|c| super::tangent_snapshot(c, &row));
    let last = link.known.get("tangent").filter(|t| t.is_object());
    if last.is_some_and(|t| t["priority"] == now["priority"]) {
        fields.remove("priority");
    }
    let mut known = link.known.clone();
    if !fields.is_empty() {
        client::call(store, &j, Method::PUT, &j.api(&format!("/issue/{}", link.jira_id)), Some(json!({ "fields": fields }))).await?;
        for k in fields.keys() {
            if let Some(v) = desired.get(k) {
                known[k.as_str()] = v.clone();
            }
        }
    }
    known["tangent"] = now;
    let status = row["status"].as_str().unwrap_or("planned");
    let cat = project_category(status);
    let known_cat: Option<String> = known["status_category"].as_str().map(str::to_string);
    if known_cat.as_deref() != Some(cat) {
        let name = epic_status_name(status);
        if let Some(reached) = transition(store, &j, &link.jira_id, name, cat).await? {
            known["status"] = json!(reached);
            known["status_category"] = json!(cat);
        }
    }
    super::set_known(store, "project", project_id, &known);
    super::set_link_state(store, "project", project_id, None);
    Ok(())
}

pub async fn post_comment(store: &Store, comment_id: &str, issue_id: &str) -> Result<(), String> {
    let Some(link) = store.with_conn(|c| Ok::<_, rusqlite::Error>(super::link_by_tangent(c, "issue", issue_id))).ok().flatten() else { return Ok(()) };
    let Some(row) = store.with_conn(|c| crate::store::read_row(c, &crate::schema::COMMENTS, comment_id)).ok().flatten() else { return Ok(()) };
    let site = store.with_conn(|c| super::site(c, &link.site_id)).map_err(|e| e.to_string())?.ok_or("the Jira site was disconnected")?;
    let author = row["user_id"].as_str().unwrap_or_default().to_string();
    // Replies post as their author; without a linked Atlassian account they stay in Tangent.
    let Some(j) = super::personal_jira(store, &site, &author) else { return Ok(()) };
    let body = row["body"].as_str().unwrap_or_default().to_string();
    let h = hash(&j.markdown(&j.rich(&body)));
    store
        .with_conn(|c| c.execute("INSERT OR IGNORE INTO jira_comments (comment_id, site_id, jira_issue_id, jira_comment_id, body_hash) VALUES (?1, ?2, ?3, NULL, ?4)", params![comment_id, site.id, link.jira_id, h]))
        .map_err(|e| e.to_string())?;
    match client::call(store, &j, Method::POST, &j.api(&format!("/issue/{}/comment", link.jira_id)), Some(json!({ "body": j.rich(&body) }))).await {
        Ok(v) => {
            let cid = v["id"].as_str().map(str::to_string).or_else(|| v["id"].as_i64().map(|n| n.to_string()));
            let _ = store.with_conn(|c| c.execute("UPDATE jira_comments SET jira_comment_id = COALESCE(jira_comment_id, ?2) WHERE comment_id = ?1", params![comment_id, cid]));
            super::set_link_state(store, "issue", issue_id, None);
            Ok(())
        }
        Err(e) => {
            let _ = store.with_conn(|c| c.execute("DELETE FROM jira_comments WHERE comment_id = ?1 AND jira_comment_id IS NULL", [comment_id]));
            Err(e)
        }
    }
}
