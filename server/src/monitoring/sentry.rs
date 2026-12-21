//! Sentry as a native integration (INT-41 to INT-45), built on Sentry's integration platform: a
//! Sentry integration (public or internal) whose UI components point at Tangent.
//!
//! - **Create issue** (INT-41): Sentry's issue-link component, `create` form, in the Linked
//!   Issues sidebar of a Sentry issue. Title (Sentry fills in the issue's title), description
//!   (the issue's description), team, assignee and priority. Only public teams are offered and
//!   accepted. The description gets the error's details from Sentry's API (culprit, level, events,
//!   users, first and last seen) and a link back. The new issue carries the Sentry issue as an
//!   external link.
//! - **Link issue** (INT-42): the `link` form, which searches Tangent issues by identifier or
//!   title (public teams only) and links the Sentry issue to the one picked. The link can be
//!   removed from the Tangent issue (the attachment's Remove); `writeback.rs` then removes it
//!   from Sentry too. A Sentry URL pasted on an issue in Tangent is linked the same way and shows
//!   in Sentry.
//! - **Automations** (INT-43, `writeback.rs`): completing the issue resolves every linked Sentry
//!   issue, and the assignee follows when a Sentry member has the same email.
//! - **Alert rules** (INT-44): the `alert-rule-action` component ("Create a Tangent issue")
//!   for issue/event alerts and metric alerts. Saving the rule checks its settings here; when
//!   the rule fires, Sentry's webhook (`event_alert` or `metric_alert`) files the issue, once per
//!   Sentry issue or metric incident.
//! - **Indicator** (INT-45): every Sentry link is an attachment with `source = "sentry"`; the
//!   apps' Sentry display property draws the icon from it.
//!
//! Requests from Sentry are signed with the integration's client secret: webhooks with
//! `Sentry-Hook-Signature`, UI component requests with `Sentry-App-Signature` (HMAC-SHA256 hex
//! of the body; of the empty string for the select options' GET requests,
//! getsentry/sentry `select_requester.py`).
//!
//! ```text
//! GET  /api/sentry/schema                   the UI component schema to paste into the integration
//! POST /api/sentry/webhook                  installation, event_alert, metric_alert, issue
//! POST /api/sentry/issue-link/{create|link} the sidebar's forms
//! GET  /api/sentry/options/{teams|members|issues}
//! POST /api/sentry/alert-rule-action        checks an alert rule's settings when it is saved
//! ```

use super::{Action, SENTRY_CLIENT_ID, SENTRY_USER_ID, Vendor, error};
use crate::Store;
use crate::adapters::{hex, hmac_bytes, same};
use crate::compat::CompatState;
use crate::store::Mutation;
use crate::store::external_links::{ExternalLink, upsert};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json as AxumJson, Router};
use reqwest::Method;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;

/// Tangent's priorities as the forms offer them.
const PRIORITIES: [(&str, &str); 5] = [("0", "No priority"), ("1", "Urgent"), ("2", "High"), ("3", "Medium"), ("4", "Low")];

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/sentry/schema", get(schema_route))
        .route("/api/sentry/webhook", post(webhook))
        .route("/api/sentry/issue-link/create", post(create))
        .route("/api/sentry/issue-link/link", post(link))
        .route("/api/sentry/options/{kind}", get(options))
        .route("/api/sentry/alert-rule-action", post(alert_rule_action))
}

/// The Sentry issue id in a Sentry issue URL (`https://acme.sentry.io/issues/123/`,
/// `https://sentry.io/organizations/acme/issues/123/`).
pub fn issue_id_from_url(url: &str) -> Option<String> {
    let host = crate::store::external_links::host_of(url)?;
    if !(host == "sentry.io" || host.ends_with(".sentry.io")) {
        return None;
    }
    let path = url.split_once("://")?.1.split_once('/')?.1;
    let mut parts = path.split(['/', '?', '#']);
    while let Some(p) = parts.next() {
        if p == "issues" {
            return parts.next().filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).map(str::to_string);
        }
    }
    None
}

/// The organization slug of a Sentry URL: `acme` in `https://acme.sentry.io/…` or
/// `https://sentry.io/organizations/acme/…`.
pub fn organization_from_url(url: &str) -> Option<String> {
    let host = crate::store::external_links::host_of(url)?;
    if let Some(sub) = host.strip_suffix(".sentry.io").filter(|s| !s.contains('.') && !s.is_empty()) {
        return Some(sub.to_string());
    }
    if host != "sentry.io" {
        return None;
    }
    let path = url.split_once("://")?.1.split_once('/')?.1;
    let mut parts = path.split(['/', '?', '#']);
    (parts.next()? == "organizations").then(|| parts.next()).flatten().filter(|o| !o.is_empty()).map(str::to_string)
}

/// The UI component schema Sentry's integration form takes.
pub fn schema() -> Json {
    let team = json!({ "type": "select", "label": "Team", "name": "team", "uri": "/api/sentry/options/teams", "async": false });
    let assignee = json!({ "type": "select", "label": "Assignee", "name": "assignee", "uri": "/api/sentry/options/members", "async": false, "depends_on": ["team"] });
    let priority = json!({ "type": "select", "label": "Priority", "name": "priority", "options": PRIORITIES.iter().map(|(v, l)| json!([v, l])).collect::<Vec<_>>() });
    json!({
        "elements": [
            {
                "type": "issue-link",
                "create": {
                    "uri": "/api/sentry/issue-link/create",
                    "required_fields": [
                        { "type": "text", "label": "Title", "name": "title", "default": "issue.title" },
                        team,
                    ],
                    "optional_fields": [
                        { "type": "textarea", "label": "Description", "name": "description", "default": "issue.description" },
                        assignee, priority,
                    ],
                },
                "link": {
                    "uri": "/api/sentry/issue-link/link",
                    "required_fields": [
                        { "type": "select", "label": "Issue", "name": "issue", "uri": "/api/sentry/options/issues", "async": true },
                    ],
                },
            },
            {
                "type": "alert-rule-action",
                "title": "Create a Tangent issue",
                "settings": {
                    "type": "alert-rule-settings",
                    "uri": "/api/sentry/alert-rule-action",
                    "description": "Files an issue in the team you pick when this alert fires, once per Sentry issue.",
                    "required_fields": [team],
                    "optional_fields": [assignee, priority],
                },
            },
        ],
    })
}

/// What an admin enters in Sentry when registering the integration.
pub fn registration(base: &str) -> Json {
    json!({
        "webhook_url": format!("{base}/api/sentry/webhook"),
        "schema_url": format!("{base}/api/sentry/schema"),
        "permissions": { "Issue & Event": "Read & Write", "Organization": "Read", "Member": "Read" },
        "webhooks": ["issue"],
        "alert_rule_action": true,
    })
}

async fn schema_route() -> Response {
    AxumJson(schema()).into_response()
}

// ---- auth -------------------------------------------------------------------------------------

/// The connection's credentials, after checking the request's signature against its client
/// secret. `signed` is what Sentry signed: the body, or nothing for a GET.
fn verified(st: &CompatState, headers: &HeaderMap, header: &str, signed: &[u8]) -> Result<(String, Json), Response> {
    let (id, creds) = super::credentials(&st.store, Vendor::Sentry).map_err(|e| error(StatusCode::NOT_FOUND, e))?;
    let secret = creds["client_secret"].as_str().unwrap_or_default();
    let sent = headers.get(header).and_then(|v| v.to_str().ok()).map(str::trim).unwrap_or_default();
    if secret.is_empty() || sent.is_empty() || !same(&sent.to_ascii_lowercase(), &hex(&hmac_bytes(secret, signed))) {
        return Err(error(StatusCode::UNAUTHORIZED, format!("the {header} header does not match this integration's client secret")));
    }
    Ok((id, creds))
}

/// How long after an admin connects Sentry its `installation.created` is accepted (a day).
pub const INSTALL_WINDOW_MS: i64 = 24 * 3_600_000;

/// A public integration (a client id) shares its client secret with every Sentry organization
/// that installs it, so a signed request alone proves nothing about the organization.
fn public(creds: &Json) -> bool {
    creds["client_id"].as_str().is_some_and(|c| !c.is_empty())
}

/// An installation uuid as Sentry writes it.
fn installation_like(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Sentry's UI component requests name the installation; it must be this workspace's.
fn same_installation(store: &Store, conn: &str, creds: &Json, installation: Option<&str>) -> Result<(), Response> {
    let inst = installation.filter(|i| !i.is_empty());
    match (creds["installation_id"].as_str(), inst) {
        (Some(known), Some(inst)) if known == inst => Ok(()),
        (Some(_), Some(_)) => Err(error(StatusCode::FORBIDDEN, "this Sentry installation is not the one connected to this workspace")),
        // A public integration is used by other organizations too: only the installation this
        // workspace's admin started (bound by `installation.created`) is accepted.
        (_, _) if public(creds) => Err(error(StatusCode::FORBIDDEN, "Sentry has not installed this integration for this workspace's organization")),
        (_, None) => Ok(()),
        (None, Some(inst)) => {
            // An internal integration belongs to one organization (its secret is its own) and
            // installs itself without telling us first: remember it.
            if !installation_like(inst) {
                return Err(error(StatusCode::BAD_REQUEST, "that is not a Sentry installation id"));
            }
            let mut c = creds.clone();
            c["installation_id"] = json!(inst);
            save_creds(store, conn, &c);
            Ok(())
        }
    }
}

/// `installation.created`: bound to the organization the admin connected, and to the install
/// they started by connecting (pending, within [`INSTALL_WINDOW_MS`]). Another organization's
/// install of a public integration, or a second install, is refused and changes nothing.
fn may_install(store: &Store, creds: &Json, uuid: &str, org: Option<&str>) -> Result<(), Response> {
    if !installation_like(uuid) {
        return Err(refuse(StatusCode::BAD_REQUEST, "data.installation.uuid is not a Sentry installation id"));
    }
    let connected = creds["organization"].as_str().unwrap_or_default();
    if org.is_none_or(|o| !o.eq_ignore_ascii_case(connected)) {
        return Err(refuse(StatusCode::FORBIDDEN, format!("this installation is for another Sentry organization; this workspace is connected to `{connected}`")));
    }
    match creds["installation_id"].as_str() {
        Some(known) if known == uuid => Ok(()),
        Some(_) => Err(refuse(StatusCode::CONFLICT, "this workspace already has a Sentry installation: disconnect Sentry in Tangent and connect it again before installing again")),
        None => {
            let pending = creds["pending_install_at"].as_i64().is_some_and(|t| store.now_ms() - t <= INSTALL_WINDOW_MS);
            if pending {
                Ok(())
            } else {
                Err(refuse(StatusCode::FORBIDDEN, "no Sentry install is waiting: connect Sentry in Tangent's Settings, then install the integration"))
            }
        }
    }
}

fn save_creds(store: &Store, conn: &str, creds: &Json) {
    let row = store.with_conn(|c| crate::connections::public_row(c, conn)).ok().flatten();
    let Some(row) = row else { return };
    let new = crate::connections::NewConnection {
        provider: Vendor::Sentry.id(),
        user_id: None,
        account: row["account"].as_str(),
        credentials: creds,
        created_by: row["created_by"].as_str().unwrap_or(SENTRY_USER_ID),
    };
    if let Err(e) = crate::connections::save(store, &new) {
        tracing::warn!("sentry: could not save the installation: {e}");
    }
}

fn system(store: &Store) -> Result<(), Response> {
    store.ensure_system_user(SENTRY_USER_ID, "Sentry", "#584774").map(|_| ()).map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// Sentry shows a failure's `message` to the person who used the form.
fn refuse(status: StatusCode, message: impl Into<String>) -> Response {
    (status, AxumJson(json!({ "message": message.into() }))).into_response()
}

// ---- options ----------------------------------------------------------------------------------

#[derive(serde::Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct OptionsQ {
    installation_id: String,
    query: String,
    dependent_data: String,
}

fn public_teams(c: &Connection) -> rusqlite::Result<Vec<(String, String, String)>> {
    c.prepare("SELECT id, key, name FROM teams WHERE COALESCE(private, 0) = 0 AND retired_at IS NULL AND deleted_at IS NULL ORDER BY name")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect()
}

fn public_team(c: &Connection, reference: &str) -> Option<String> {
    let id = crate::lookup::team(c, reference).ok()?["id"].as_str()?.to_string();
    public_teams(c).ok()?.into_iter().any(|(t, _, _)| t == id).then_some(id)
}

fn team_members(c: &Connection, team: &str) -> rusqlite::Result<Vec<(String, String)>> {
    c.prepare("SELECT u.id, u.name FROM users u JOIN team_members m ON m.user_id = u.id WHERE m.team_id = ?1 AND u.kind = 'person' AND u.active = 1 ORDER BY u.name")?
        .query_map([team], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

async fn options(State(st): State<CompatState>, Path(kind): Path<String>, headers: HeaderMap, Query(q): Query<OptionsQ>) -> Response {
    let (conn, creds) = match verified(&st, &headers, "sentry-app-signature", b"") {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = same_installation(&st.store, &conn, &creds, Some(&q.installation_id)) {
        return r;
    }
    let res = st.store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
        Ok(match kind.as_str() {
            // Public teams only.
            "teams" => public_teams(c)?.into_iter().enumerate().map(|(i, (id, key, name))| json!({ "value": id, "label": format!("{name} ({key})"), "default": i == 0 })).collect(),
            "members" => {
                let dep: Json = serde_json::from_str(&q.dependent_data).unwrap_or(Json::Null);
                let team = dep["team"].as_str().and_then(|t| public_team(c, t));
                let mut out = vec![json!({ "value": "", "label": "Unassigned", "default": true })];
                if let Some(t) = team {
                    out.extend(team_members(c, &t)?.into_iter().map(|(id, name)| json!({ "value": id, "label": name, "default": false })));
                }
                out
            }
            "issues" => {
                let text = q.query.trim();
                if text.is_empty() {
                    return Ok(vec![]);
                }
                let access = crate::access::Access::outsider(c)?;
                let found = crate::search::find(c, &access, text, "issues.archived_at IS NULL", &[], crate::search::Options { comments: false })?;
                found
                    .into_iter()
                    .filter(|(row, _)| row["team_id"].as_str().is_some_and(|t| access.sees_team(t)))
                    .take(20)
                    .map(|(row, _)| json!({ "value": row["id"], "label": format!("{} {}", crate::lookup::identifier(c, &row), row["title"].as_str().unwrap_or_default()), "default": false }))
                    .collect()
            }
            _ => vec![],
        })
    });
    match res {
        Ok(v) if ["teams", "members", "issues"].contains(&kind.as_str()) => AxumJson(Json::Array(v)).into_response(),
        Ok(_) => refuse(StatusCode::NOT_FOUND, "unknown option list"),
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

// ---- the issue-link forms ---------------------------------------------------------------------

/// Details of a Sentry issue from its API, when the integration has a token.
async fn sentry_issue(store: &Store, conn: &str, creds: &Json, id: &str) -> Option<Json> {
    let creds = fresh_token(store, conn, creds).await.ok()?;
    if creds["token"].as_str().is_none_or(str::is_empty) {
        return None;
    }
    let client = super::vendors::Client::new(Vendor::Sentry, Some(conn.to_string()), &creds);
    let org = creds["organization"].as_str().unwrap_or_default();
    super::vendors::call(store, &client, Method::GET, &format!("/api/0/organizations/{org}/issues/{id}/"), None).await.ok()
}

fn details(issue: Option<&Json>, web_url: &str, project: &str) -> String {
    let mut out = vec![];
    if let Some(i) = issue {
        let s = |k: &str| i[k].as_str().filter(|v| !v.is_empty()).map(str::to_string).or_else(|| i[k].as_i64().map(|n| n.to_string()));
        for (label, key) in [("Error", "title"), ("Culprit", "culprit"), ("Level", "level"), ("Events", "count"), ("Users", "userCount"), ("First seen", "firstSeen"), ("Last seen", "lastSeen")] {
            if let Some(v) = s(key) {
                out.push(format!("**{label}:** {v}"));
            }
        }
    }
    if !project.is_empty() {
        out.push(format!("**Project:** {project}"));
    }
    let short = issue.and_then(|i| i["shortId"].as_str()).unwrap_or("Sentry issue");
    out.push(format!("[{short}]({web_url})"));
    out.join("\n\n")
}

/// What Sentry shows for the linked issue: `project#identifier` (team key and number).
fn link_answer(c: &Connection, base: &str, issue_id: &str) -> Json {
    let row = crate::store::read_row(c, &crate::schema::ISSUES, issue_id).ok().flatten().unwrap_or(Json::Null);
    let ident = crate::lookup::identifier(c, &row);
    let (key, number) = ident.split_once('-').map(|(k, n)| (k.to_string(), n.to_string())).unwrap_or((ident.clone(), String::new()));
    json!({ "webUrl": format!("{}/issue/{ident}", base.trim_end_matches('/')), "project": key, "identifier": number })
}

fn put_link(store: &Store, issue_id: &str, sentry_id: &str, web_url: &str, title: &str, project: &str) -> Result<String, String> {
    let link = ExternalLink {
        issue_id: issue_id.into(),
        source: "sentry".into(),
        external_id: sentry_id.into(),
        url: web_url.into(),
        title: Some(title.chars().take(200).collect()),
        subtitle: (!project.is_empty()).then(|| project.to_string()),
        metadata: None,
    };
    if !super::valid_external_id(Vendor::Sentry, sentry_id) {
        return Err("Sentry's issue id is not numeric".into());
    }
    let (attachment, _) = upsert(store, SENTRY_USER_ID, Some(SENTRY_CLIENT_ID), &link).map_err(|e| e.message)?;
    super::remember_record(store, &attachment, &link, false);
    let _ = store.with_conn(|c| c.execute("INSERT OR IGNORE INTO sentry_links (attachment_id, issue_id, sentry_issue_id) VALUES (?1, ?2, ?3)", params![attachment, issue_id, sentry_id]));
    Ok(attachment)
}

fn field<'a>(b: &'a Json, k: &str) -> &'a str {
    b["fields"][k].as_str().map(str::trim).unwrap_or_default()
}

/// The issue fields from a form or alert rule: team (public only), assignee, priority.
fn issue_data(c: &Connection, team: &str, assignee: &str, priority: &str) -> Result<Map<String, Json>, String> {
    let team = public_team(c, team).ok_or("pick a public team: private teams can't be used with Sentry")?;
    let mut data = Map::new();
    data.insert("team_id".into(), json!(team));
    if !assignee.is_empty() {
        if !team_members(c, &team).map_err(|e| e.to_string())?.iter().any(|(id, _)| id == assignee) {
            return Err("the assignee is not an active member of that team".into());
        }
        data.insert("assignee_id".into(), json!(assignee));
    }
    if !priority.is_empty() {
        let p: i64 = priority.parse().map_err(|_| "priority is 0 (none) to 4 (low)")?;
        if !(0..=4).contains(&p) {
            return Err("priority is 0 (none) to 4 (low)".into());
        }
        data.insert("priority".into(), json!(p));
    }
    Ok(data)
}

async fn create(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let (conn, creds) = match verified(&st, &headers, "sentry-app-signature", &body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Ok(b) = serde_json::from_slice::<Json>(&body) else { return refuse(StatusCode::BAD_REQUEST, "send a JSON object") };
    if let Err(r) = same_installation(&st.store, &conn, &creds, b["installationId"].as_str()) {
        return r;
    }
    if let Err(r) = system(&st.store) {
        return r;
    }
    let sentry_id = b["issueId"].as_str().map(str::to_string).or_else(|| b["issueId"].as_i64().map(|n| n.to_string())).unwrap_or_default();
    let web_url = b["webUrl"].as_str().unwrap_or_default().to_string();
    if sentry_id.is_empty() || !crate::adapters::is_url(&web_url) {
        return refuse(StatusCode::BAD_REQUEST, "issueId and webUrl are required");
    }
    let title = field(&b, "title").to_string();
    if title.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "a title is required");
    }
    let project = b["project"]["slug"].as_str().unwrap_or_default().to_string();
    let mut data = match st.store.with_conn(|c| issue_data(c, field(&b, "team"), field(&b, "assignee"), field(&b, "priority"))) {
        Ok(d) => d,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, e),
    };
    let fetched = sentry_issue(&st.store, &conn, &creds, &sentry_id).await;
    let mut description = field(&b, "description").to_string();
    if !description.is_empty() {
        description.push_str("\n\n");
    }
    description.push_str(&details(fetched.as_ref(), &web_url, &project));
    if let Some(name) = b["actor"]["name"].as_str().filter(|n| !n.is_empty()) {
        description.push_str(&format!("\n\nFiled from Sentry by {name}."));
    }
    data.insert("title".into(), json!(title.chars().take(250).collect::<String>()));
    data.insert("description".into(), json!(description));
    let issue_id = uuid::Uuid::new_v4().to_string();
    let m = Mutation { mutation_id: None, entity: "issues".into(), id: issue_id.clone(), kind: "create".into(), data };
    if let Err(e) = st.store.mutate_connector(SENTRY_USER_ID, SENTRY_CLIENT_ID, &[m]) {
        return refuse(StatusCode::UNPROCESSABLE_ENTITY, e.message);
    }
    let sentry_title = fetched.as_ref().and_then(|i| i["title"].as_str()).unwrap_or(&title).to_string();
    if let Err(e) = put_link(&st.store, &issue_id, &sentry_id, &web_url, &sentry_title, &project) {
        return refuse(StatusCode::UNPROCESSABLE_ENTITY, e);
    }
    let base = st.config.public_url.clone();
    (StatusCode::CREATED, AxumJson(st.store.with_conn(|c| link_answer(c, &base, &issue_id)))).into_response()
}

async fn link(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let (conn, creds) = match verified(&st, &headers, "sentry-app-signature", &body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Ok(b) = serde_json::from_slice::<Json>(&body) else { return refuse(StatusCode::BAD_REQUEST, "send a JSON object") };
    if let Err(r) = same_installation(&st.store, &conn, &creds, b["installationId"].as_str()) {
        return r;
    }
    if let Err(r) = system(&st.store) {
        return r;
    }
    let sentry_id = b["issueId"].as_str().map(str::to_string).or_else(|| b["issueId"].as_i64().map(|n| n.to_string())).unwrap_or_default();
    let web_url = b["webUrl"].as_str().unwrap_or_default().to_string();
    if sentry_id.is_empty() || !crate::adapters::is_url(&web_url) {
        return refuse(StatusCode::BAD_REQUEST, "issueId and webUrl are required");
    }
    // Only issues of public teams can be linked; anything else reads as not found.
    let issue = st.store.with_conn(|c| {
        let row = crate::lookup::issue(c, field(&b, "issue")).ok()?;
        let team = row["team_id"].as_str()?;
        public_team(c, team)?;
        row["id"].as_str().map(str::to_string)
    });
    let Some(issue_id) = issue else { return refuse(StatusCode::NOT_FOUND, "no such issue in a public team") };
    let project = b["project"]["slug"].as_str().unwrap_or_default().to_string();
    let fetched = sentry_issue(&st.store, &conn, &creds, &sentry_id).await;
    let title = fetched.as_ref().and_then(|i| i["title"].as_str()).map(str::to_string).unwrap_or_else(|| format!("Sentry issue {sentry_id}"));
    if let Err(e) = put_link(&st.store, &issue_id, &sentry_id, &web_url, &title, &project) {
        return refuse(StatusCode::UNPROCESSABLE_ENTITY, e);
    }
    let base = st.config.public_url.clone();
    AxumJson(st.store.with_conn(|c| link_answer(c, &base, &issue_id))).into_response()
}

// ---- alert rules ------------------------------------------------------------------------------

/// `[{name, value}]` (alert settings) as a map.
fn settings_map(v: &Json) -> HashMap<String, String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| Some((f["name"].as_str()?.to_string(), f["value"].as_str().map(str::to_string).or_else(|| f["value"].as_i64().map(|n| n.to_string())).unwrap_or_default())))
        .collect()
}

async fn alert_rule_action(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let (conn, creds) = match verified(&st, &headers, "sentry-app-signature", &body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Ok(b) = serde_json::from_slice::<Json>(&body) else { return refuse(StatusCode::BAD_REQUEST, "send a JSON object") };
    if let Err(r) = same_installation(&st.store, &conn, &creds, b["installationId"].as_str()) {
        return r;
    }
    let s = settings_map(&b["fields"]);
    let get = |k: &str| s.get(k).map(String::as_str).unwrap_or_default();
    match st.store.with_conn(|c| issue_data(c, get("team"), get("assignee"), get("priority"))) {
        Ok(_) => AxumJson(json!({ "ok": true })).into_response(),
        Err(e) => refuse(StatusCode::BAD_REQUEST, e),
    }
}

/// File the issue an alert rule asks for, unless the Sentry issue (or metric incident) already
/// has one: then it is left as it is.
fn file_from_alert(st: &CompatState, external: &str, web_url: &str, title: &str, description: String, s: &HashMap<String, String>, project: &str) -> Result<(StatusCode, Json), Response> {
    system(&st.store)?;
    let existing: Option<String> = st.store.with_conn(|c| {
        c.query_row(
            "SELECT r.issue_id FROM monitoring_records r JOIN attachments a ON a.id = r.attachment_id JOIN issues i ON i.id = r.issue_id WHERE r.vendor = 'sentry' AND r.external_id = ?1 AND i.archived_at IS NULL LIMIT 1",
            [external],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
    });
    let base = st.config.public_url.clone();
    if let Some(id) = existing {
        let mut answer = st.store.with_conn(|c| link_answer(c, &base, &id));
        answer["skipped"] = json!("this Sentry issue already has a Tangent issue");
        return Ok((StatusCode::OK, answer));
    }
    let get = |k: &str| s.get(k).map(String::as_str).unwrap_or_default();
    let mut data = st.store.with_conn(|c| issue_data(c, get("team"), get("assignee"), get("priority"))).map_err(|e| refuse(StatusCode::BAD_REQUEST, e))?;
    data.insert("title".into(), json!(title.chars().take(250).collect::<String>()));
    data.insert("description".into(), json!(description));
    let issue_id = uuid::Uuid::new_v4().to_string();
    let m = Mutation { mutation_id: None, entity: "issues".into(), id: issue_id.clone(), kind: "create".into(), data };
    st.store.mutate_connector(SENTRY_USER_ID, SENTRY_CLIENT_ID, &[m]).map_err(|e| refuse(StatusCode::UNPROCESSABLE_ENTITY, e.message))?;
    if crate::adapters::is_url(web_url) {
        put_link(&st.store, &issue_id, external, web_url, title, project).map_err(|e| refuse(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    }
    Ok((StatusCode::CREATED, st.store.with_conn(|c| link_answer(c, &base, &issue_id))))
}

async fn webhook(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let (conn, creds) = match verified(&st, &headers, "sentry-hook-signature", &body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Ok(b) = serde_json::from_slice::<Json>(&body) else { return refuse(StatusCode::BAD_REQUEST, "send a JSON object") };
    let resource = headers.get("sentry-hook-resource").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let action = b["action"].as_str().unwrap_or_default().to_string();
    let installation = b["installation"]["uuid"].as_str().map(str::to_string);
    if resource != "installation"
        && let Err(r) = same_installation(&st.store, &conn, &creds, installation.as_deref())
    {
        return r;
    }
    match (resource.as_str(), action.as_str()) {
        ("installation", "created") => {
            let inst = b["data"]["installation"].clone();
            let Some(uuid) = inst["uuid"].as_str() else { return refuse(StatusCode::BAD_REQUEST, "data.installation.uuid is missing") };
            if let Err(r) = may_install(&st.store, &creds, uuid, inst["organization"]["slug"].as_str()) {
                return r;
            }
            let mut c = creds.clone();
            c["installation_id"] = json!(uuid);
            if let Some(o) = c.as_object_mut() {
                o.remove("pending_install_at");
            }
            // A public integration trades the install's code for a token.
            if let (Some(code), Some(client_id)) = (inst["code"].as_str(), creds["client_id"].as_str()) {
                let client = super::vendors::Client::new(Vendor::Sentry, Some(conn.clone()), &creds);
                let grant = json!({ "grant_type": "authorization_code", "code": code, "client_id": client_id, "client_secret": creds["client_secret"] });
                match super::vendors::call(&st.store, &client, Method::POST, &format!("/api/0/sentry-app-installations/{}/authorizations/", super::segment(uuid)), Some(grant)).await {
                    Ok(t) => {
                        c["token"] = t["token"].clone();
                        c["refresh_token"] = t["refreshToken"].clone();
                        c["expires_at"] = t["expiresAt"].clone();
                    }
                    Err(e) => return refuse(StatusCode::BAD_GATEWAY, e),
                }
            }
            save_creds(&st.store, &conn, &c);
            let now = st.store.now_ms();
            let _ = st.store.with_conn(|c| crate::audit::log(c, &crate::audit::Origin::default(), now, "integration.sentry_installed", None, None, json!({ "installation": uuid, "organization": inst["organization"]["slug"] })));
            AxumJson(json!({ "ok": true })).into_response()
        }
        ("installation", "deleted") => {
            // Only this workspace's own installation can be forgotten.
            let uuid = b["data"]["installation"]["uuid"].as_str().or(installation.as_deref());
            if uuid.is_none() || creds["installation_id"].as_str() != uuid {
                return refuse(StatusCode::FORBIDDEN, "this Sentry installation is not the one connected to this workspace");
            }
            let mut c = creds.clone();
            if let Some(o) = c.as_object_mut() {
                for k in ["installation_id", "token", "refresh_token", "expires_at"] {
                    o.remove(k);
                }
            }
            save_creds(&st.store, &conn, &c);
            let now = st.store.now_ms();
            let _ = st.store.with_conn(|c| crate::audit::log(c, &crate::audit::Origin::default(), now, "integration.sentry_uninstalled", None, None, json!({ "installation": installation })));
            AxumJson(json!({ "ok": true })).into_response()
        }
        ("event_alert", "triggered") => {
            let d = &b["data"];
            let ev = &d["event"];
            let s = settings_map(&d["issue_alert"]["settings"]);
            let sentry_id = ev["issue_id"].as_str().map(str::to_string).or_else(|| ev["issue_id"].as_i64().map(|n| n.to_string())).unwrap_or_default();
            if sentry_id.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "data.event.issue_id is missing");
            }
            let web_url = ev["web_url"].as_str().map(|u| match u.split_once("/events/") { Some((issue, _)) => format!("{issue}/"), None => u.to_string() }).unwrap_or_default();
            let title = ev["title"].as_str().unwrap_or("Sentry alert").to_string();
            let mut lines = vec![];
            for (label, v) in [("Error", ev["title"].as_str()), ("Culprit", ev["culprit"].as_str()), ("Level", ev["level"].as_str()), ("Environment", ev["environment"].as_str()), ("Platform", ev["platform"].as_str()), ("Alert", d["triggered_rule"].as_str())] {
                if let Some(v) = v.filter(|v| !v.is_empty()) {
                    lines.push(format!("**{label}:** {v}"));
                }
            }
            if let Some(m) = ev["message"].as_str().filter(|m| !m.is_empty() && Some(*m) != ev["title"].as_str()) {
                lines.push(m.to_string());
            }
            lines.push(format!("[Sentry issue]({web_url}) · [Event]({})", ev["web_url"].as_str().unwrap_or(&web_url)));
            lines.push("Filed by a Sentry alert rule.".into());
            let project = ev["project"].as_str().map(str::to_string).or_else(|| ev["project"].as_i64().map(|n| n.to_string())).unwrap_or_default();
            match file_from_alert(&st, &sentry_id, &web_url, &title, lines.join("\n\n"), &s, &project) {
                Ok((code, body)) => (code, AxumJson(body)).into_response(),
                Err(r) => r,
            }
        }
        ("metric_alert", "critical" | "warning") => {
            let d = &b["data"];
            let m = &d["metric_alert"];
            let incident = m["id"].as_str().map(str::to_string).or_else(|| m["id"].as_i64().map(|n| n.to_string())).unwrap_or_default();
            // The settings of this installation's action on the trigger that fired.
            let s = m["alert_rule"]["triggers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|t| t["label"].as_str() == Some(action.as_str()))
                .flat_map(|t| t["actions"].as_array().cloned().unwrap_or_default())
                .find(|a| installation.is_none() || a["sentry_app_installation_uuid"].as_str() == installation.as_deref())
                .map(|a| settings_map(&a["settings"]))
                .unwrap_or_default();
            let title = d["description_title"].as_str().or(m["alert_rule"]["name"].as_str()).unwrap_or("Sentry metric alert").to_string();
            let web_url = d["web_url"].as_str().unwrap_or_default().to_string();
            let description = [d["description_text"].as_str().map(str::to_string), Some(format!("**Severity:** {action}")), Some(format!("[Metric alert]({web_url})")), Some("Filed by a Sentry metric alert.".into())]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("\n\n");
            match file_from_alert(&st, &format!("metric:{incident}"), &web_url, &title, description, &s, "") {
                Ok((code, body)) => (code, AxumJson(body)).into_response(),
                Err(r) => r,
            }
        }
        _ => AxumJson(json!({ "skipped": format!("Sentry {resource} {action} needs nothing here") })).into_response(),
    }
}

// ---- write-back -------------------------------------------------------------------------------

/// A public integration's token expires: refresh it before it is used.
async fn fresh_token(store: &Store, conn: &str, creds: &Json) -> Result<Json, String> {
    let expired = creds["expires_at"].as_str().and_then(crate::time::parse_ts).is_some_and(|t| t <= store.now_ms() + 60_000);
    let (Some(refresh), Some(client_id), Some(inst)) = (creds["refresh_token"].as_str(), creds["client_id"].as_str(), creds["installation_id"].as_str()) else { return Ok(creds.clone()) };
    if !expired {
        return Ok(creds.clone());
    }
    let client = super::vendors::Client::new(Vendor::Sentry, Some(conn.to_string()), creds);
    let grant = json!({ "grant_type": "refresh_token", "refresh_token": refresh, "client_id": client_id, "client_secret": creds["client_secret"] });
    let t = super::vendors::call(store, &client, Method::POST, &format!("/api/0/sentry-app-installations/{}/authorizations/", super::segment(inst)), Some(grant)).await?;
    let mut c = creds.clone();
    c["token"] = t["token"].clone();
    c["refresh_token"] = t["refreshToken"].clone();
    c["expires_at"] = t["expiresAt"].clone();
    save_creds(store, conn, &c);
    Ok(c)
}

/// One write-back call to Sentry.
pub async fn act(store: &Store, client: &super::vendors::Client, sentry_id: &str, action: Action, payload: &Json) -> Result<Json, String> {
    let conn = client.connection.clone().unwrap_or_default();
    let creds = fresh_token(store, &conn, &client.creds).await?;
    if creds["token"].as_str().is_none_or(str::is_empty) {
        return Err("Sentry has not installed the integration yet (no token)".into());
    }
    let client = super::vendors::Client::new(Vendor::Sentry, client.connection.clone(), &creds);
    let org_slug = creds["organization"].as_str().unwrap_or_default().to_string();
    let org = super::segment(&org_slug);
    let inst = super::segment(creds["installation_id"].as_str().unwrap_or_default());
    // Metric incidents (`metric:<id>`) are not Sentry issues: nothing to resolve or assign.
    if sentry_id.is_empty() || !sentry_id.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(Json::Null);
    }
    // A pasted URL acts only in the connected organization: the same number in another
    // organization is another issue.
    if payload["pasted"].as_bool() == Some(true) && payload["record_url"].as_str().and_then(organization_from_url).is_none_or(|o| !o.eq_ignore_ascii_case(&org_slug)) {
        return Ok(json!({ "skipped": "the pasted Sentry URL is not in the connected organization" }));
    }
    let issue_path = format!("/api/0/organizations/{org}/issues/{sentry_id}/");
    match action {
        Action::Resolve => super::vendors::call(store, &client, Method::PUT, &issue_path, Some(json!({ "status": "resolved" }))).await,
        Action::Assign => {
            let assigned = match payload["email"].as_str().filter(|e| !e.is_empty()) {
                None => String::new(),
                Some(email) => {
                    let q = format!("/api/0/organizations/{org}/members/?query=email:{}", urlencoding_min(email));
                    let members = super::vendors::call(store, &client, Method::GET, &q, None).await?;
                    let found = members.as_array().into_iter().flatten().find(|m| m["email"].as_str().is_some_and(|e| e.eq_ignore_ascii_case(email)) || m["user"]["email"].as_str().is_some_and(|e| e.eq_ignore_ascii_case(email)));
                    match found.and_then(|m| m["user"]["id"].as_str().map(str::to_string).or_else(|| m["user"]["id"].as_i64().map(|n| n.to_string()))) {
                        Some(id) => format!("user:{id}"),
                        // Assignees follow only when the emails match.
                        None => return Ok(json!({ "skipped": "no Sentry member with that email" })),
                    }
                }
            };
            super::vendors::call(store, &client, Method::PUT, &issue_path, Some(json!({ "assignedTo": assigned }))).await
        }
        Action::Link => {
            let ident = payload["identifier"].as_str().unwrap_or_default();
            let (key, number) = ident.split_once('-').unwrap_or((ident, ""));
            let body = json!({ "issueId": sentry_id.parse::<i64>().unwrap_or(0), "webUrl": payload["url"], "project": key, "identifier": number });
            let r = super::vendors::call(store, &client, Method::POST, &format!("/api/0/sentry-app-installations/{inst}/external-issues/"), Some(body)).await?;
            if let (Some(att), Some(ext)) = (payload["attachment_id"].as_str(), r["id"].as_str().map(str::to_string).or_else(|| r["id"].as_i64().map(|n| n.to_string()))) {
                let _ = store.with_conn(|c| c.execute("UPDATE sentry_links SET external_issue_id = ?2 WHERE attachment_id = ?1", params![att, ext]));
            }
            Ok(r)
        }
        Action::Unlink => {
            let external = match payload["external_issue_id"].as_str() {
                Some(e) => e.to_string(),
                None => {
                    // Made from Sentry's own form: find it among the issue's external issues.
                    let list = super::vendors::call(store, &client, Method::GET, &format!("/api/0/organizations/{org}/issues/{sentry_id}/external-issues/"), None).await?;
                    let ident = payload["identifier"].as_str().unwrap_or_default();
                    let suffix = format!("/issue/{ident}");
                    let Some(found) = list.as_array().into_iter().flatten().find(|e| e["webUrl"].as_str().is_some_and(|u| !ident.is_empty() && u.ends_with(&suffix))) else {
                        return Ok(json!({ "skipped": "Sentry lists no such linked issue" }));
                    };
                    found["id"].as_str().map(str::to_string).or_else(|| found["id"].as_i64().map(|n| n.to_string())).unwrap_or_default()
                }
            };
            if external.is_empty() || !external.bytes().all(|b| b.is_ascii_digit()) {
                return Ok(json!({ "skipped": "Sentry's linked issue id is not numeric" }));
            }
            super::vendors::call(store, &client, Method::DELETE, &format!("/api/0/sentry-app-installations/{inst}/external-issues/{external}/"), None).await
        }
        _ => Ok(Json::Null),
    }
}

/// Percent-encode a query value (emails: `+`, `@` and anything not unreserved).
fn urlencoding_min(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}
