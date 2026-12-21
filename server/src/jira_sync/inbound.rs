//! Jira -> Tangent: the webhook (INT-28, INT-29, INT-38) and what each delivery changes.
//!
//! - Deliveries arrive at `/api/jira/webhook/{site}/{token}`. With a secret (always for a
//!   webhook Tangent installed; for a manual one once the admin saved it) the body must carry
//!   Jira's `X-Hub-Signature: sha256=<hex HMAC-SHA256 of the body>`. A manual webhook without a
//!   saved secret is refused.
//! - A delivery is only a trigger: Tangent reads the item back through REST (v3 on Cloud, so
//!   rich text arrives as ADF), which is also what the JQL filter on the webhook narrows.
//! - Issues in a mapped space are created the first time they arrive (new, or an older item's
//!   first update) and updated after that; epics become projects (INT-33). Only fields whose
//!   Jira value differs from the one last seen (`known`) are written, so Jira's echo of a change
//!   Tangent made writes nothing (loop prevention).
//! - Comments become comments on the synced issue (INT-36): written as the linked person, or for
//!   an unlinked Jira user as "<name> (Jira)". A comment Tangent posted is recognised by its id,
//!   or before the id is known by its text, and never copied back.

use super::client::{self, Jira};
use super::{CLIENT_ID, COMPONENT_PREFIX, Link, Mapping, Site, error, hash, mutation};
use crate::Store;
use crate::compat::CompatState;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};

fn signature_ok(secret: &str, body: &[u8], header: Option<&str>) -> bool {
    let Some(sig) = header.and_then(|h| h.trim().strip_prefix("sha256=")) else { return false };
    let Ok(raw) = (0..sig.len()).step_by(2).map(|i| u8::from_str_radix(sig.get(i..i + 2).unwrap_or("zz"), 16)).collect::<Result<Vec<u8>, _>>() else { return false };
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
    ring::hmac::verify(&key, body, &raw).is_ok()
}

/// `X-Hub-Signature` for a body, as Jira computes it (tests and the evidence mock use it).
pub fn sign(secret: &str, body: &[u8]) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
    format!("sha256={}", ring::hmac::sign(&key, body).as_ref().iter().map(|b| format!("{b:02x}")).collect::<String>())
}

pub async fn webhook(State(st): State<CompatState>, Path((site_id, token)): Path<(String, String)>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let Some(site) = st.store.with_conn(|c| super::site(c, &site_id)).ok().flatten() else { return error(StatusCode::NOT_FOUND, "no such Jira site") };
    let (a, b) = (site.webhook_token.as_bytes(), token.as_bytes());
    if a.len() != b.len() || a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) != 0 {
        return error(StatusCode::NOT_FOUND, "no such Jira site");
    }
    let Some(secret) = site.webhook_secret.clone() else {
        return error(StatusCode::FORBIDDEN, "this manual webhook has no secret yet: an admin saves it in Settings › Integrations › Jira");
    };
    if !signature_ok(&secret, &body, headers.get("x-hub-signature").and_then(|v| v.to_str().ok())) {
        return error(StatusCode::UNAUTHORIZED, "the X-Hub-Signature does not match the webhook secret");
    }
    let Ok(event) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send Jira's JSON payload") };
    let result = handle(&st.store, &site, &event).await;
    match result {
        Ok(what) => (StatusCode::OK, axum::Json(json!({ "ok": true, "result": what }))).into_response(),
        // Jira retries a failed delivery; answer 200 with the reason so a refused item does not
        // loop, and show it on the item's banner where there is one.
        Err(e) => (StatusCode::OK, axum::Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

/// Apply one delivery. Returns what happened, for logs and tests.
pub async fn handle(store: &Store, site: &Site, event: &Json) -> Result<String, String> {
    let kind = event["webhookEvent"].as_str().unwrap_or_default();
    let issue_id = event["issue"]["id"].as_str().map(str::to_string).or_else(|| event["issue"]["id"].as_i64().map(|n| n.to_string()));
    let actor_account = client::person_id(site.kind, &event["user"]);
    match kind {
        "jira:issue_created" | "jira:issue_updated" => {
            let id = issue_id.ok_or("the delivery has no issue")?;
            sync_item(store, site, &id, actor_account.as_deref()).await
        }
        "comment_created" | "comment_updated" => {
            let id = issue_id.ok_or("the delivery has no issue")?;
            let cid = event["comment"]["id"].as_str().map(str::to_string).or_else(|| event["comment"]["id"].as_i64().map(|n| n.to_string())).ok_or("the delivery has no comment")?;
            sync_comment(store, site, &id, &cid).await
        }
        _ => Ok(format!("ignored {kind}")),
    }
}

// ---- values ---------------------------------------------------------------------------------------

/// Jira's values for the synced fields, as compared with `known`.
pub fn jira_values(j: &Jira, f: &Json) -> Json {
    let person = |v: &Json| client::person_id(j.kind, v);
    let mut labels: Vec<String> = f["labels"].as_array().into_iter().flatten().filter_map(|l| l.as_str().map(str::to_string)).collect();
    labels.sort();
    let mut components: Vec<String> = f["components"].as_array().into_iter().flatten().filter_map(|c| c["name"].as_str().map(str::to_string)).collect();
    components.sort();
    json!({
        "summary": f["summary"].as_str().unwrap_or_default(),
        "description": j.markdown(&f["description"]),
        "assignee": person(&f["assignee"]),
        "reporter": person(&f["reporter"]),
        "priority": f["priority"]["name"].as_str(),
        "status": f["status"]["name"].as_str(),
        "labels": labels,
        "components": components,
        "duedate": f["duedate"].as_str(),
        "parent": f["parent"]["id"].as_str(),
    })
}

pub fn is_epic(f: &Json) -> bool {
    f["issuetype"]["hierarchyLevel"].as_i64() == Some(1) || f["issuetype"]["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("epic"))
}

/// Jira priority name -> Tangent priority (0 none, 1 urgent … 4 low).
pub fn priority_from(name: Option<&str>) -> i64 {
    match name.unwrap_or_default().to_ascii_lowercase().as_str() {
        "highest" | "blocker" | "critical" | "urgent" => 1,
        "high" | "major" => 2,
        "medium" | "normal" => 3,
        "low" | "lowest" | "minor" | "trivial" => 4,
        _ => 0,
    }
}

/// The team status a Jira status maps to: same name first, then the status category (done with
/// a "won't do" style resolution is canceled). `None` keeps the current status.
pub fn state_for(c: &Connection, team: &str, status: Option<&str>, category: Option<&str>, resolution: Option<&str>) -> Option<String> {
    let states: Vec<(String, String, String)> = c
        .prepare("SELECT id, name, type FROM workflow_states WHERE team_id = ?1 AND COALESCE(locked, 0) = 0 ORDER BY position")
        .and_then(|mut q| q.query_map([team], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
        .unwrap_or_default();
    if let Some(s) = status
        && let Some((id, _, _)) = states.iter().find(|(_, n, _)| n.eq_ignore_ascii_case(s))
    {
        return Some(id.clone());
    }
    let res = resolution.unwrap_or_default().to_ascii_lowercase();
    let want: &[&str] = match category? {
        "done" if res.contains("won") || res.contains("cancel") || res.contains("duplicate") => &["canceled"],
        "done" => &["completed"],
        "indeterminate" => &["started"],
        "new" => &["unstarted", "backlog"],
        _ => return None,
    };
    want.iter().find_map(|t| states.iter().find(|(_, _, ty)| ty == t)).map(|(id, _, _)| id.clone())
}

/// A label by name for the team (the team's own first, then a workspace label); only labels that
/// already exist (Jira -> Tangent never makes labels).
fn label_by_name(c: &Connection, team: &str, name: &str) -> Option<String> {
    let spaced = name.replace('_', " ");
    c.query_row(
        "SELECT id FROM labels WHERE (team_id = ?1 OR team_id IS NULL) AND archived_at IS NULL AND COALESCE(is_group, 0) = 0 AND (lower(name) = lower(?2) OR lower(name) = lower(?3)) ORDER BY team_id IS NULL LIMIT 1",
        params![team, name, spaced],
        |r| r.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

/// The component label for the team, made on first sight (INT-34).
fn component_label(store: &Store, actor: &str, site: &str, team: &str, component: &str) -> Result<String, String> {
    let name = format!("{COMPONENT_PREFIX}{component}");
    let found: Option<String> = store
        .with_conn(|c| c.query_row("SELECT l.id FROM labels l JOIN jira_component_labels j ON j.label_id = l.id WHERE j.site_id = ?1 AND j.component = ?2 AND l.team_id = ?3", params![site, component, team], |r| r.get(0)).optional())
        .map_err(|e| e.to_string())?;
    if let Some(id) = found {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    store.with_conn(|c| c.execute("INSERT INTO jira_component_labels (label_id, site_id, component) VALUES (?1, ?2, ?3)", params![id, site, component])).map_err(|e| e.to_string())?;
    if let Err(e) = store.mutate_connector(actor, CLIENT_ID, &[mutation("labels", &id, "create", json!({"name": name, "team_id": team, "color": "#6B6F76", "description": "A Jira component. Removing it from an issue clears the component in Jira."}))]) {
        let _ = store.with_conn(|c| c.execute("DELETE FROM jira_component_labels WHERE label_id = ?1", [&id]));
        return Err(e.message);
    }
    Ok(id)
}

/// Label ids for Jira labels and components on a team.
fn label_ids(store: &Store, actor: &str, site: &str, team: &str, v: &Json) -> Result<Vec<String>, String> {
    let mut out = vec![];
    for l in v["labels"].as_array().into_iter().flatten().filter_map(Json::as_str) {
        if let Some(id) = store.with_conn(|c| Ok::<_, rusqlite::Error>(label_by_name(c, team, l))).ok().flatten() {
            out.push(id);
        }
    }
    for comp in v["components"].as_array().into_iter().flatten().filter_map(Json::as_str) {
        out.push(component_label(store, actor, site, team, comp)?);
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn person(c: &Connection, site: &str, account: &Json) -> Option<String> {
    account.as_str().and_then(|a| super::user_for_account(c, site, a))
}

// ---- issues and epics -------------------------------------------------------------------------------

/// Read an issue back from Jira and bring it into Tangent.
pub async fn sync_item(store: &Store, site: &Site, jira_id: &str, actor_account: Option<&str>) -> Result<String, String> {
    let j = super::jira_for(store, site)?;
    let issue = match client::get(store, &j, &j.api(&format!("/issue/{jira_id}"))).await {
        Ok(v) => v,
        Err(e) => {
            // Shown on the item's banner when it is linked.
            if let Some(l) = store.with_conn(|c| Ok::<_, rusqlite::Error>(super::link_by_jira(c, &site.id, jira_id))).ok().flatten() {
                super::set_link_state(store, &l.kind, &l.tangent_id, Some(&e));
            }
            return Err(e);
        }
    };
    let f = &issue["fields"];
    let key = issue["key"].as_str().unwrap_or_default().to_string();
    let space = f["project"]["key"].as_str().map(str::to_string).or_else(|| key.split('-').next().map(str::to_string)).unwrap_or_default();
    let Some(mapping) = store.with_conn(|c| Ok::<_, rusqlite::Error>(super::mapping_for_space(c, &site.id, &space))).ok().flatten() else {
        return Ok(format!("{key}: space {space} is not mapped"));
    };
    let values = jira_values(&j, f);
    let actor = store
        .with_conn(|c| Ok::<_, rusqlite::Error>(actor_account.and_then(|a| super::user_for_account(c, &site.id, a))))
        .ok()
        .flatten()
        .or_else(|| site.created_by.clone())
        .unwrap_or_default();
    if is_epic(f) {
        return sync_epic(store, site, &mapping, &issue, &values, &actor).await;
    }
    let existing = store.with_conn(|c| Ok::<_, rusqlite::Error>(super::link_by_jira(c, &site.id, jira_id))).ok().flatten();
    match existing {
        Some(link) => update_issue(store, site, &mapping, &link, f, &values, &actor),
        None if mapping.sync_issues => create_issue(store, site, &mapping, &j, &issue, &values),
        None => Ok(format!("{key}: issue sync is off for {space}")),
    }
}

fn link_attachment(store: &Store, actor: &str, site: &Site, issue_id: &str, key: &str, summary: &str, status: Option<&str>) {
    let link = crate::store::external_links::ExternalLink {
        issue_id: issue_id.to_string(),
        source: super::SOURCE.into(),
        external_id: key.to_string(),
        url: super::browse_url(&site.base, key),
        title: Some(summary.chars().take(250).collect()),
        // The apps show the source and key beside it ("Jira #ENG-1 · In Progress").
        subtitle: status.map(str::to_string),
        metadata: Some(json!({ "attributes": [{"name": "Site", "value": site.host}], "status": status })),
    };
    let _ = crate::store::external_links::upsert(store, actor, Some(CLIENT_ID), &link);
}

fn create_issue(store: &Store, site: &Site, mapping: &Mapping, j: &Jira, issue: &Json, v: &Json) -> Result<String, String> {
    let f = &issue["fields"];
    let key = issue["key"].as_str().unwrap_or_default().to_string();
    let jira_id = issue["id"].as_str().unwrap_or_default().to_string();
    let team = mapping.team_id.clone();
    // The reporter's linked person creates it; otherwise the person who configured the site.
    let creator = store.with_conn(|c| Ok::<_, rusqlite::Error>(person(c, &site.id, &v["reporter"]))).ok().flatten().or_else(|| site.created_by.clone()).unwrap_or_default();
    let labels = label_ids(store, &creator, &site.id, &team, v)?;
    let (assignee, state, project) = store.with_conn(|c| {
        let state = state_for(c, &team, v["status"].as_str(), f["status"]["statusCategory"]["key"].as_str(), f["resolution"]["name"].as_str()).or_else(|| {
            // When the status can't be worked out, the issue goes to Triage if the team has it.
            c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'triage' LIMIT 1", [&team], |r| r.get(0)).optional().ok().flatten()
        });
        let project = v["parent"].as_str().and_then(|p| super::link_by_jira(c, &site.id, p)).filter(|l| l.kind == "project").map(|l| l.tangent_id);
        Ok::<_, rusqlite::Error>((person(c, &site.id, &v["assignee"]), state, project))
    }).map_err(|e: rusqlite::Error| e.to_string())?;
    let id = uuid::Uuid::new_v4().to_string();
    let mut data = json!({
        "team_id": team, "title": v["summary"], "description": v["description"], "priority": priority_from(v["priority"].as_str()),
        "assignee_id": assignee, "label_ids": labels, "due_date": v["duedate"], "project_id": project,
    });
    if let Some(s) = state {
        data["state_id"] = json!(s);
    }
    // Claim the link first so a second delivery of the same item doesn't create it twice.
    let now = crate::time::format_ts(store.now_ms());
    let claimed = store
        .with_conn(|c| c.execute("INSERT OR IGNORE INTO jira_links (kind, tangent_id, site_id, jira_id, jira_key, mapping_id, synced_at, known) VALUES ('issue', ?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![id, site.id, jira_id, key, mapping.id, now, v.to_string()]))
        .map_err(|e| e.to_string())?;
    if claimed == 0 {
        return Ok(format!("{key}: already linked"));
    }
    if let Err(e) = store.mutate_connector(&creator, CLIENT_ID, &[mutation("issues", &id, "create", data)]) {
        let _ = store.with_conn(|c| c.execute("DELETE FROM jira_links WHERE kind = 'issue' AND tangent_id = ?1", [&id]));
        return Err(format!("{key}: {}", e.message));
    }
    let _ = store.with_conn(|c| c.execute("INSERT OR IGNORE INTO jira_seen (id, team_id) VALUES (?1, ?2)", params![id, team]));
    super::set_known(store, "issue", &id, &super::known_with_snapshot(store, "issue", &id, v));
    link_attachment(store, &creator, site, &id, &key, v["summary"].as_str().unwrap_or_default(), v["status"].as_str());
    let _ = j;
    Ok(format!("{key}: created {id}"))
}

/// Jira field -> the Tangent fields it drives.
fn update_issue(store: &Store, site: &Site, mapping: &Mapping, link: &Link, f: &Json, v: &Json, actor: &str) -> Result<String, String> {
    let changed = |k: &str| v[k] != link.known[k];
    let Some(row) = store.with_conn(|c| crate::store::read_row(c, &crate::schema::ISSUES, &link.tangent_id)).ok().flatten() else {
        return Ok(format!("{}: the issue is gone", link.jira_key));
    };
    let team = row["team_id"].as_str().unwrap_or(&mapping.team_id).to_string();
    let mut data = Map::new();
    if changed("summary") {
        data.insert("title".into(), v["summary"].clone());
    }
    if changed("description") {
        data.insert("description".into(), v["description"].clone());
    }
    if changed("priority") {
        data.insert("priority".into(), json!(priority_from(v["priority"].as_str())));
    }
    if changed("duedate") {
        data.insert("due_date".into(), v["duedate"].clone());
    }
    let (assignee, state, project) = store
        .with_conn(|c| {
            Ok::<_, rusqlite::Error>((
                person(c, &site.id, &v["assignee"]),
                state_for(c, &team, v["status"].as_str(), f["status"]["statusCategory"]["key"].as_str(), f["resolution"]["name"].as_str()),
                v["parent"].as_str().and_then(|p| super::link_by_jira(c, &site.id, p)).filter(|l| l.kind == "project").map(|l| l.tangent_id),
            ))
        })
        .map_err(|e| e.to_string())?;
    if changed("assignee") {
        data.insert("assignee_id".into(), json!(assignee));
    }
    if changed("status")
        && let Some(s) = state
    {
        data.insert("state_id".into(), json!(s));
    }
    if changed("parent") {
        data.insert("project_id".into(), json!(project));
    }
    if changed("labels") || changed("components") {
        // Jira's labels and components replace the issue's labels; Jira labels with no Tangent
        // label of that name are left out.
        let ids = label_ids(store, actor, &site.id, &team, v)?;
        data.insert("label_ids".into(), json!(ids));
    }
    // Only what differs from Tangent's current values.
    data.retain(|k, val| {
        let cur = &row[k.as_str()];
        if k == "label_ids" {
            let mut a: Vec<&str> = cur.as_array().into_iter().flatten().filter_map(Json::as_str).collect();
            a.sort();
            let b: Vec<&str> = val.as_array().into_iter().flatten().filter_map(Json::as_str).collect();
            return a != b;
        }
        cur != val
    });
    if data.is_empty() {
        super::set_known(store, "issue", &link.tangent_id, &super::known_with_snapshot(store, "issue", &link.tangent_id, v));
        super::set_link_state(store, "issue", &link.tangent_id, None);
        return Ok(format!("{}: nothing changed", link.jira_key));
    }
    let fields: Vec<String> = data.keys().cloned().collect();
    let result = store.mutate_connector(actor, CLIENT_ID, &[mutation("issues", &link.tangent_id, "update", Json::Object(data))]);
    // Jira's values, and Tangent's as they are after this write (both sides agree now).
    super::set_known(store, "issue", &link.tangent_id, &super::known_with_snapshot(store, "issue", &link.tangent_id, v));
    match result {
        Ok(_) => {
            super::set_link_state(store, "issue", &link.tangent_id, None);
            link_attachment(store, actor, site, &link.tangent_id, &link.jira_key, v["summary"].as_str().unwrap_or_default(), v["status"].as_str());
            Ok(format!("{}: updated {}", link.jira_key, fields.join(",")))
        }
        Err(e) => {
            super::set_link_state(store, "issue", &link.tangent_id, Some(&e.message));
            Err(e.message)
        }
    }
}

/// The Jira label names Tangent labels become (non-component labels, spaces as underscores).
pub fn jira_labels_of(c: &Connection, ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = ids
        .iter()
        .filter(|id| !super::is_component_label(c, id))
        .filter_map(|id| c.query_row("SELECT name FROM labels WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional().ok().flatten())
        .map(|n| n.trim().replace(' ', "_"))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Project status type for a Jira epic's status.
fn project_status(f: &Json) -> &'static str {
    let res = f["resolution"]["name"].as_str().unwrap_or_default().to_ascii_lowercase();
    match f["status"]["statusCategory"]["key"].as_str() {
        Some("done") if res.contains("won") || res.contains("cancel") => "canceled",
        Some("done") => "completed",
        Some("indeterminate") => "started",
        _ => "planned",
    }
}

fn project_labels(c: &Connection, names: &Json) -> Vec<String> {
    names
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .filter_map(|n| c.query_row("SELECT id FROM project_labels WHERE (lower(name) = lower(?1) OR lower(name) = lower(?2)) AND COALESCE(is_group, 0) = 0 LIMIT 1", params![n, n.replace('_', " ")], |r| r.get(0)).optional().ok().flatten())
        .collect()
}

async fn sync_epic(store: &Store, site: &Site, mapping: &Mapping, issue: &Json, v: &Json, actor: &str) -> Result<String, String> {
    let f = &issue["fields"];
    let key = issue["key"].as_str().unwrap_or_default().to_string();
    let jira_id = issue["id"].as_str().unwrap_or_default().to_string();
    let existing = store.with_conn(|c| Ok::<_, rusqlite::Error>(super::link_by_jira(c, &site.id, &jira_id))).ok().flatten();
    let (lead, labels) = store.with_conn(|c| Ok::<_, rusqlite::Error>((person(c, &site.id, &v["assignee"]), project_labels(c, &v["labels"])))).map_err(|e| e.to_string())?;
    let status = project_status(f);
    match existing {
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            let creator = store.with_conn(|c| Ok::<_, rusqlite::Error>(person(c, &site.id, &v["reporter"]))).ok().flatten().or_else(|| site.created_by.clone()).unwrap_or_default();
            let now = crate::time::format_ts(store.now_ms());
            let known = json!({ "summary": v["summary"], "description": v["description"], "assignee": v["assignee"], "priority": v["priority"], "status": v["status"], "status_category": f["status"]["statusCategory"]["key"], "labels": v["labels"] });
            let claimed = store
                .with_conn(|c| c.execute("INSERT OR IGNORE INTO jira_links (kind, tangent_id, site_id, jira_id, jira_key, mapping_id, synced_at, known) VALUES ('project', ?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![id, site.id, jira_id, key, mapping.id, now, known.to_string()]))
                .map_err(|e| e.to_string())?;
            if claimed == 0 {
                return Ok(format!("{key}: already linked"));
            }
            let data = json!({
                "name": v["summary"], "description": v["description"], "status": status, "priority": priority_from(v["priority"].as_str()),
                "lead_id": lead, "label_ids": labels, "team_ids": [mapping.team_id],
            });
            if let Err(e) = store.mutate_connector(&creator, CLIENT_ID, &[mutation("projects", &id, "create", data)]) {
                let _ = store.with_conn(|c| c.execute("DELETE FROM jira_links WHERE kind = 'project' AND tangent_id = ?1", [&id]));
                return Err(format!("{key}: {}", e.message));
            }
            super::set_known(store, "project", &id, &super::known_with_snapshot(store, "project", &id, &known));
            let _ = store.mutate_connector(&creator, CLIENT_ID, &[mutation("project_links", &uuid::Uuid::new_v4().to_string(), "create", json!({"project_id": id, "label": format!("Jira epic {key}"), "url": super::browse_url(&site.base, &key)}))]);
            Ok(format!("{key}: created project {id}"))
        }
        Some(link) => {
            let changed = |k: &str| v[k] != link.known[k];
            let Some(row) = store.with_conn(|c| crate::store::read_row(c, &crate::schema::PROJECTS, &link.tangent_id)).ok().flatten() else {
                return Ok(format!("{key}: the project is gone"));
            };
            let mut data = Map::new();
            if changed("summary") {
                data.insert("name".into(), v["summary"].clone());
            }
            if changed("description") {
                data.insert("description".into(), v["description"].clone());
            }
            if changed("priority") {
                data.insert("priority".into(), json!(priority_from(v["priority"].as_str())));
            }
            if changed("assignee") {
                data.insert("lead_id".into(), json!(lead));
            }
            if changed("status") {
                data.insert("status".into(), json!(status));
            }
            if changed("labels") {
                data.insert("label_ids".into(), json!(labels));
            }
            data.retain(|k, val| row[k.as_str()] != *val);
            let known = json!({ "summary": v["summary"], "description": v["description"], "assignee": v["assignee"], "priority": v["priority"], "status": v["status"], "status_category": f["status"]["statusCategory"]["key"], "labels": v["labels"] });
            if data.is_empty() {
                super::set_known(store, "project", &link.tangent_id, &super::known_with_snapshot(store, "project", &link.tangent_id, &known));
                super::set_link_state(store, "project", &link.tangent_id, None);
                return Ok(format!("{key}: nothing changed"));
            }
            let fields: Vec<String> = data.keys().cloned().collect();
            let result = store.mutate_connector(actor, CLIENT_ID, &[mutation("projects", &link.tangent_id, "update", Json::Object(data))]);
            super::set_known(store, "project", &link.tangent_id, &super::known_with_snapshot(store, "project", &link.tangent_id, &known));
            match result {
                Ok(_) => {
                    super::set_link_state(store, "project", &link.tangent_id, None);
                    Ok(format!("{key}: updated project {}", fields.join(",")))
                }
                Err(e) => {
                    super::set_link_state(store, "project", &link.tangent_id, Some(&e.message));
                    Err(e.message)
                }
            }
        }
    }
}

// ---- comments ---------------------------------------------------------------------------------------

async fn sync_comment(store: &Store, site: &Site, jira_issue: &str, jira_comment: &str) -> Result<String, String> {
    let Some(link) = store.with_conn(|c| Ok::<_, rusqlite::Error>(super::link_by_jira(c, &site.id, jira_issue))).ok().flatten().filter(|l| l.kind == "issue") else {
        return Ok("the issue is not synced".into());
    };
    let j = super::jira_for(store, site)?;
    let cm = client::get(store, &j, &j.api(&format!("/issue/{jira_issue}/comment/{jira_comment}"))).await?;
    let body = j.markdown(&cm["body"]);
    let author = &cm["author"];
    let account = client::person_id(site.kind, author).unwrap_or_default();
    let name = author["displayName"].as_str().unwrap_or("Someone").to_string();
    let h = hash(&body);
    // Ours already, or ours in flight (posted, id not back yet): link it, never copy it back.
    let known: Option<(String, Option<String>)> = store
        .with_conn(|c| {
            c.query_row("SELECT comment_id, body_hash FROM jira_comments WHERE site_id = ?1 AND jira_comment_id = ?2", params![site.id, jira_comment], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .and_then(|found| match found {
                    Some(x) => Ok(Some(x)),
                    None => {
                        let pending: Option<String> = c
                            .query_row("SELECT comment_id FROM jira_comments WHERE site_id = ?1 AND jira_issue_id = ?2 AND jira_comment_id IS NULL AND body_hash = ?3 LIMIT 1", params![site.id, jira_issue, h], |r| r.get(0))
                            .optional()?;
                        if let Some(p) = &pending {
                            c.execute("UPDATE jira_comments SET jira_comment_id = ?2 WHERE comment_id = ?1", params![p, jira_comment])?;
                        }
                        Ok(pending.map(|p| (p, Some(h.clone()))))
                    }
                })
        })
        .map_err(|e| e.to_string())?;
    if let Some((comment_id, old_hash)) = known {
        if old_hash.as_deref() == Some(h.as_str()) {
            return Ok(format!("comment {jira_comment}: already synced"));
        }
        // Edited in Jira: written as the comment's own author (the linked person, or for an
        // unlinked Jira user the account it was imported as), through the connector context. The
        // hash moves only once the edit is in, so a refused edit is tried again on redelivery.
        let author: Option<String> = store.with_conn(|c| c.query_row("SELECT user_id FROM comments WHERE id = ?1", [&comment_id], |r| r.get(0)).optional()).map_err(|e| e.to_string())?;
        let Some(actor) = author else { return Err(format!("comment {jira_comment}: the synced comment is gone in Tangent")) };
        return match store.mutate_connector(&actor, CLIENT_ID, &[mutation("comments", &comment_id, "update", json!({ "body": body }))]) {
            Ok(_) => {
                let _ = store.with_conn(|c| c.execute("UPDATE jira_comments SET body_hash = ?2 WHERE comment_id = ?1", params![comment_id, h]));
                Ok(format!("comment {jira_comment}: updated"))
            }
            Err(e) => {
                super::set_link_state(store, "issue", &link.tangent_id, Some(&format!("A comment edited in Jira wasn't applied: {}", e.message)));
                Err(e.message)
            }
        };
    }
    let linked = store.with_conn(|c| Ok::<_, rusqlite::Error>(super::user_for_account(c, &site.id, &account))).ok().flatten();
    let actor = linked.clone().or_else(|| site.created_by.clone()).unwrap_or_default();
    let id = uuid::Uuid::new_v4().to_string();
    store
        .with_conn(|c| c.execute("INSERT INTO jira_comments (comment_id, site_id, jira_issue_id, jira_comment_id, body_hash) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, site.id, jira_issue, jira_comment, h]))
        .map_err(|e| e.to_string())?;
    if let Err(e) = store.mutate_connector(&actor, CLIENT_ID, &[mutation("comments", &id, "create", json!({ "issue_id": link.tangent_id, "body": body }))]) {
        let _ = store.with_conn(|c| c.execute("DELETE FROM jira_comments WHERE comment_id = ?1", [&id]));
        return Err(e.message);
    }
    if linked.is_none() {
        let _ = store.write_internal(&actor, |tx, ctx| {
            tx.execute("UPDATE comments SET created_as = ?1 WHERE id = ?2", params![json!({"name": format!("{name} (Jira)"), "icon_url": null}).to_string(), id])?;
            crate::store::record(tx, ctx, &crate::schema::COMMENTS, &id, None)
        });
    }
    Ok(format!("comment {jira_comment}: created {id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_match_jira() {
        let s = sign("topsecret", b"{\"a\":1}");
        assert!(signature_ok("topsecret", b"{\"a\":1}", Some(&s)));
        assert!(!signature_ok("other", b"{\"a\":1}", Some(&s)));
        assert!(!signature_ok("topsecret", b"{\"a\":2}", Some(&s)));
        assert!(!signature_ok("topsecret", b"{}", None));
    }

    #[test]
    fn priorities_map_by_name() {
        assert_eq!(priority_from(Some("Highest")), 1);
        assert_eq!(priority_from(Some("High")), 2);
        assert_eq!(priority_from(Some("Medium")), 3);
        assert_eq!(priority_from(Some("Lowest")), 4);
        assert_eq!(priority_from(None), 0);
    }
}
