//! Salesforce case component (INT-60 to INT-66), built on the support-link model in `mod.rs`.
//!
//! A case linked to an issue is an external link like a Zendesk ticket (`source` = `salesforce`,
//! `external_id` = the case's record id), so the poster, customer requests and the link rows in
//! the apps work as they do for the other help desks. What is Salesforce's own:
//!
//! - **The case component** (`integrations/salesforce`, Tangent's own Lightning web component).
//!   On a case page it asks its Apex controller for a *context*: an HS256 JWT signed with the
//!   install's shared secret (`app_secret`, kept in a protected custom setting in Salesforce and
//!   in the Tangent connection), naming the case, the Salesforce user's name and email, and their
//!   permission set (`perm`). It frames the page this server hosts (`/support/salesforce/component`)
//!   and hands it the context with `postMessage`. Every call below carries it in
//!   `X-Tangent-Context`; nothing else is accepted.
//! - **Permission sets** (INT-62): Tangent Admin (`admin`: everything, and the component's
//!   settings), Tangent Create Issues (`create`: create issues, link and unlink issues and
//!   projects), Tangent Link Only (`link`: link existing issues, nothing else). The server
//!   enforces them; the component only hides what a set can't do.
//! - **Who acts**: a Salesforce user acts as a Tangent person only after signing in to Tangent
//!   from the component: an emailed code, exchanged once
//!   for a Salesforce sidebar token (`POST /api/support/salesforce/sidebar/session`, `sidebar.rs`)
//!   that the component sends as `Authorization: Bearer tsb_…`. The signed-in account's email must
//!   be the one the context names. Until then, everyone (a matching email included) acts as
//!   Tangent's Salesforce system user within the public teams only, and the issue says who filed
//!   it in Salesforce. A private team, its issues, labels, templates and projects never reach
//!   Salesforce otherwise.
//! - **Templates are required** to create an issue from a case (INT-60), and "Include case
//!   description" quotes the case description, which becomes the customer request.
//! - **Live status and priority** (INT-61): the component reads the linked issues from Tangent
//!   every time it shows them (and every 15 seconds while open), so they are always current.
//!   The case itself is read from Salesforce when the component opens (`?fresh=1`) or on an
//!   explicit refresh, and otherwise at most once per `CASE_KEEP_MS`: polls reuse the last read.
//! - **Case properties stay current**: each read of the case writes its status, priority,
//!   origin, type and reason onto every link to it, and Tangent's own reopen writes the new status
//!   at once, so view filters and rules follow the case.
//! - **Restricted search** (INT-63): when on, search finds only issues created from or ever
//!   linked to Salesforce (`salesforce_issues` remembers them after an unlink).
//! - **Case notes and reopening** (INT-64): the poster writes an internal case comment
//!   (`CaseComment`, `IsPublished: false`) and sets the case to the status the admin chose
//!   (`reopen_status`, from the case's live status picklist) when a linked issue completes or is
//!   canceled. An issue closed as a duplicate counts as canceled, and the case stays linked to it.
//! - **Account mapping** (INT-65): Account fields onto the customer's owner (an email), tier,
//!   status (text), revenue and size (numbers), checked against the Account's field types.
//! - **Case properties** (INT-66): status, priority, origin, type and reason are kept on the link
//!   (`metadata.case`) for view filters and triage rules (`viewfilter.rs`); linking a case to an
//!   issue still in triage runs the team's triage rules again (`store/rules.rs`).
//!
//! Salesforce REST (`{instance}/services/data/v61.0`), OAuth 2.0 client credentials
//! (`POST /services/oauth2/token`), with the connected app's client id and secret:
//! `GET sobjects/Case/{id}`, `GET sobjects/Contact/{id}`, `GET sobjects/Account/{id}`,
//! `GET query?q=SELECT … FROM CaseComment`, `POST sobjects/CaseComment`, `PATCH sobjects/Case/{id}`,
//! `GET sobjects/Case/describe` (statuses), `GET sobjects/Account/describe` (mappable fields).
//!
//! ```text
//! GET    /api/salesforce/cases/{id}                     the case, linked issues and projects, the form, what the user may do
//! GET    /api/salesforce/cases/{id}/search?q=           issues (and projects with `create`)
//! POST   /api/salesforce/cases/{id}/issues              create from a template            (create)
//! POST   /api/salesforce/cases/{id}/links               {issue}                            (link)
//! DELETE /api/salesforce/cases/{id}/links/{issue}                                          (create)
//! POST   /api/salesforce/cases/{id}/projects            {project}                          (create)
//! DELETE /api/salesforce/cases/{id}/projects/{project}                                     (create)
//! GET|PUT /api/salesforce/cases/{id}/config             the component's settings           (admin)
//! GET|PUT /api/salesforce/config                        the same, for Tangent's admins (Settings › Integrations)
//! GET    /support/salesforce/component                  the page the component frames
//! ```

use super::vendors::{Company, Conversation, Creds, Message, Person};
use super::{CreateBody, Provider, error, issue_summary};
use crate::Store;
use crate::compat::CompatState;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json as AxumJson, Router};
use base64::Engine;
use reqwest::Method;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// The REST API version the connector calls.
pub const API: &str = "/services/data/v61.0";
/// Who files from Salesforce when the user has no Tangent account.
pub const SALESFORCE_USER_ID: &str = "system-salesforce";
/// The case fields the component and the filters use.
const CASE_FIELDS: &str = "Id,CaseNumber,Subject,Description,Status,Priority,Origin,Type,Reason,AccountId,ContactId,SuppliedName,SuppliedEmail";
/// The status a case reopens to when the admin chose none.
pub const DEFAULT_REOPEN_STATUS: &str = "New";
/// How long a case read from Salesforce is reused by the component's polls (ms).
pub const CASE_KEEP_MS: i64 = 5 * 60_000;
/// How long a failed read is reused, so an outage isn't asked every poll (ms).
const CASE_ERROR_KEEP_MS: i64 = 60_000;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS salesforce_config (id INTEGER PRIMARY KEY CHECK (id = 1), config TEXT NOT NULL, updated_at TEXT);
         CREATE TABLE IF NOT EXISTS salesforce_issues (issue_id TEXT PRIMARY KEY, first_case TEXT, created_at TEXT NOT NULL);",
    )
}

// ---- settings ---------------------------------------------------------------------------------

/// Which Account field feeds each customer attribute (an Account field's API name, or none).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Mapping {
    pub owner: Option<String>,
    pub tier: Option<String>,
    pub status: Option<String>,
    pub revenue: Option<String>,
    pub size: Option<String>,
}

impl Mapping {
    /// (attribute, Account field), for the attributes that are mapped.
    pub fn pairs(&self) -> Vec<(&'static str, &str)> {
        [("owner", &self.owner), ("tier", &self.tier), ("status", &self.status), ("revenue", &self.revenue), ("size", &self.size)]
            .into_iter()
            .filter_map(|(k, v)| v.as_deref().filter(|f| !f.is_empty()).map(|f| (k, f)))
            .collect()
    }
}

/// The Salesforce-only settings. The shared ones (reopen and note switches, templates) are the
/// support settings in `mod.rs`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Search in the component finds only issues created from or linked to Salesforce.
    pub restrict_search: bool,
    /// The case status a case reopens to (one of the case's status picklist values).
    pub reopen_status: Option<String>,
    pub account_mapping: Mapping,
}

pub fn config(c: &Connection) -> Config {
    c.query_row("SELECT config FROM salesforce_config WHERE id = 1", [], |r| r.get::<_, String>(0))
        .optional()
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_config(c: &Connection, cfg: &Config, now: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO salesforce_config (id, config, updated_at) VALUES (1, ?1, ?2) ON CONFLICT(id) DO UPDATE SET config = excluded.config, updated_at = excluded.updated_at",
        params![serde_json::to_string(cfg).unwrap_or_default(), now],
    )
    .map(|_| ())
}

/// Which Account field types each attribute takes (formula fields report their result type).
pub fn type_fits(attribute: &str, ty: &str) -> bool {
    match attribute {
        "owner" => matches!(ty, "string" | "email"),
        "tier" | "status" => matches!(ty, "string" | "picklist" | "email" | "textarea"),
        "revenue" | "size" => matches!(ty, "currency" | "double" | "int" | "long" | "percent"),
        _ => false,
    }
}

/// What an attribute is, for messages.
fn attribute_kind(attribute: &str) -> &'static str {
    match attribute {
        "owner" => "an email (text) field",
        "revenue" | "size" => "a number field",
        _ => "a text or picklist field",
    }
}

// ---- REST -------------------------------------------------------------------------------------

/// Access tokens per connection, with when they lapse (ms). Client-credentials tokens are
/// asked for again after 30 minutes, or at once when Salesforce answers 401.
static TOKENS: LazyLock<Mutex<HashMap<String, (String, i64)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
const TOKEN_KEEP_MS: i64 = 30 * 60_000;

/// application/x-www-form-urlencoded and query strings.
pub fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The client id and secret, kept as Creds.auth ("<id>\n<secret>").
fn client(creds: &Creds) -> (&str, &str) {
    creds.auth.split_once('\n').unwrap_or((&creds.auth, ""))
}

async fn token(store: &Store, creds: &Creds, fresh: bool) -> Result<String, String> {
    let key = creds.connection.clone().unwrap_or_else(|| creds.base.clone());
    let now = store.now_ms();
    if !fresh && let Some((t, until)) = TOKENS.lock().map_err(|_| "token cache")?.get(&key).cloned() && until > now {
        return Ok(t);
    }
    let url = format!("{}/services/oauth2/token", creds.base);
    let (host, addr) = crate::outbound::guard(store, &url).await.map_err(|e| format!("Salesforce can't be called at that address: {e}"))?;
    let http = crate::outbound::pinned_client(&host, addr, Duration::from_secs(20));
    let (id, secret) = client(creds);
    let form = format!("grant_type=client_credentials&client_id={}&client_secret={}", encode(id), encode(secret));
    let res = crate::outbound::send(store, creds.connection.as_deref(), &[Duration::from_millis(200)], || {
        http.post(&url).header("Content-Type", "application/x-www-form-urlencoded").header("Accept", "application/json").body(form.clone())
    })
    .await
    .map_err(|e| super::vendors::reason(Provider::Salesforce, &e))?;
    let body: Json = serde_json::from_str(&res.text().await.unwrap_or_default()).map_err(|_| "Salesforce's token answer was not JSON".to_string())?;
    let t = body["access_token"].as_str().filter(|t| !t.is_empty()).ok_or("Salesforce answered without an access token")?.to_string();
    if let Ok(mut m) = TOKENS.lock() {
        m.insert(key, (t.clone(), now + TOKEN_KEEP_MS));
    }
    Ok(t)
}

/// One REST call with the connection's token (asked for again once on a 401).
pub(super) async fn call(store: &Store, creds: &Creds, method: Method, path: &str, body: Option<Json>) -> Result<Json, String> {
    let url = format!("{}{API}{path}", creds.base);
    let (host, addr) = crate::outbound::guard(store, &url).await.map_err(|e| format!("Salesforce can't be called at that address: {e}"))?;
    let http = crate::outbound::pinned_client(&host, addr, Duration::from_secs(20));
    let mut fresh = false;
    loop {
        let t = token(store, creds, fresh).await?;
        let res = crate::outbound::send(store, creds.connection.as_deref(), &[Duration::from_millis(200), Duration::from_secs(1)], || {
            let mut b = http.request(method.clone(), &url).header("Authorization", format!("Bearer {t}")).header("Accept", "application/json");
            if let Some(j) = &body {
                b = b.header("Content-Type", "application/json").body(j.to_string());
            }
            b
        })
        .await;
        match res {
            Ok(r) => {
                let text = r.text().await.unwrap_or_default();
                if text.trim().is_empty() {
                    return Ok(Json::Null);
                }
                return serde_json::from_str(&text).map_err(|_| "Salesforce's answer was not the JSON Tangent expects".into());
            }
            Err(e) if e.status == Some(401) && !fresh => fresh = true,
            Err(e) => return Err(super::vendors::reason(Provider::Salesforce, &e)),
        }
    }
}

fn st(v: &Json) -> Option<String> {
    match v {
        Json::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Json::Number(n) => Some(n.to_string()),
        Json::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// A Salesforce record id: 15 or 18 letters and digits.
pub fn is_record_id(id: &str) -> bool {
    (id.len() == 15 || id.len() == 18) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Check the connected app: a token, then the case object's description.
pub async fn verify(store: &Store, creds: &Creds) -> Result<(String, Json), String> {
    call(store, creds, Method::GET, "/sobjects/Case/describe", None).await?;
    let host = creds.account.trim_start_matches("https://").trim_start_matches("http://").to_string();
    Ok((host, json!({})))
}

/// A case with its contact, account (the mapped fields) and case comments.
pub async fn fetch(store: &Store, creds: &Creds, id: &str) -> Result<Conversation, String> {
    if !is_record_id(id) {
        return Err("that is not a Salesforce case id".into());
    }
    let case = call(store, creds, Method::GET, &format!("/sobjects/Case/{id}?fields={CASE_FIELDS}"), None).await?;
    let mut requester = Person { name: st(&case["SuppliedName"]), email: st(&case["SuppliedEmail"]) };
    if let Some(cid) = st(&case["ContactId"]).filter(|c| is_record_id(c))
        && let Ok(ct) = call(store, creds, Method::GET, &format!("/sobjects/Contact/{cid}?fields=Name,Email"), None).await
    {
        requester = Person { name: st(&ct["Name"]).or(requester.name), email: st(&ct["Email"]).or(requester.email) };
    }
    let mut company = Company::default();
    let mut account_values = None;
    if let Some(aid) = st(&case["AccountId"]).filter(|a| is_record_id(a))
        && let Ok(acc) = call(store, creds, Method::GET, &format!("/sobjects/Account/{aid}"), None).await
    {
        company = Company { id: Some(aid), name: st(&acc["Name"]), domain: st(&acc["Website"]).and_then(|w| crate::customers::normalize_domain(&w)) };
        let mapping = store.with_conn(config).account_mapping;
        let mut vals = Map::new();
        for (attr, field) in mapping.pairs() {
            vals.insert(attr.into(), acc.get(field).cloned().unwrap_or(Json::Null));
        }
        account_values = Some(Json::Object(vals));
    }
    let soql = format!("SELECT Id, CommentBody, IsPublished, CreatedBy.Name FROM CaseComment WHERE ParentId = '{id}' ORDER BY CreatedDate");
    let comments = call(store, creds, Method::GET, &format!("/query?q={}", encode(&soql)), None).await.unwrap_or(Json::Null);
    let mut messages = vec![];
    if let Some(d) = st(&case["Description"]) {
        messages.push(Message { id: "description".into(), author: requester.name.clone().unwrap_or_else(|| "Customer".into()), body: d, internal: false, from_customer: true, attachments: vec![] });
    }
    for c in comments["records"].as_array().into_iter().flatten() {
        let Some(body) = st(&c["CommentBody"]) else { continue };
        messages.push(Message {
            id: st(&c["Id"]).unwrap_or_default(),
            author: st(&c["CreatedBy"]["Name"]).unwrap_or_else(|| "Someone".into()),
            body,
            internal: c["IsPublished"] != json!(true),
            from_customer: false,
            attachments: vec![],
        });
    }
    let number = st(&case["CaseNumber"]);
    let props = json!({
        "number": number, "status": st(&case["Status"]), "priority": st(&case["Priority"]), "origin": st(&case["Origin"]),
        "type": st(&case["Type"]), "reason": st(&case["Reason"]), "account": company.name,
    });
    let mut attributes = vec![];
    if let Some(n) = &number {
        attributes.push(("Case".to_string(), n.clone()));
    }
    for (label, key) in [("Priority", "priority"), ("Origin", "origin"), ("Type", "type"), ("Reason", "reason")] {
        if let Some(v) = props[key].as_str() {
            attributes.push((label.to_string(), v.to_string()));
        }
    }
    Ok(Conversation {
        id: id.to_string(),
        url: format!("{}/lightning/r/Case/{id}/view", creds.account.trim_end_matches('/')),
        subject: st(&case["Subject"]).unwrap_or_else(|| format!("Case {}", number.clone().unwrap_or_else(|| id.to_string()))),
        status: st(&case["Status"]),
        requester,
        company,
        messages,
        case: Some(props),
        account: account_values,
        attributes,
    })
}

/// An internal case comment and/or the case set back to the chosen status.
pub async fn act(store: &Store, creds: &Creds, id: &str, note: Option<&str>, reopen: bool) -> Result<(), String> {
    if !is_record_id(id) {
        return Err("that is not a Salesforce case id".into());
    }
    if let Some(n) = note {
        call(store, creds, Method::POST, "/sobjects/CaseComment", Some(json!({"ParentId": id, "CommentBody": n, "IsPublished": false}))).await?;
    }
    if reopen {
        let status = store.with_conn(config).reopen_status.filter(|s| !s.is_empty()).unwrap_or_else(|| DEFAULT_REOPEN_STATUS.into());
        call(store, creds, Method::PATCH, &format!("/sobjects/Case/{id}"), Some(json!({ "Status": status }))).await?;
        // The links (and the filters on them) say so at once, without reading the case back.
        set_case_status(store, creds, id, &status);
    }
    Ok(())
}

// ---- the case as last read (API load, stale properties) -----------------------------------------

/// The last read of each case, by connection and case: (when, the case or why it failed).
static CASES: LazyLock<Mutex<HashMap<String, (i64, Result<Conversation, String>)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn case_key(creds: &Creds, id: &str) -> String {
    format!("{}|{id}", creds.connection.clone().unwrap_or_else(|| creds.base.clone()))
}

/// The case, read from Salesforce when `fresh`, when there is no read yet, or when the last one
/// is older than `CASE_KEEP_MS`; otherwise the last read. Each real read refreshes the case's
/// links and the mapped customer attributes.
pub async fn case_for(store: &Store, creds: &Creds, id: &str, fresh: bool) -> Result<Conversation, String> {
    let key = case_key(creds, id);
    let now = store.now_ms();
    if !fresh && let Some((at, got)) = CASES.lock().map_err(|_| "case cache")?.get(&key).cloned() {
        let keep = if got.is_ok() { CASE_KEEP_MS } else { CASE_ERROR_KEEP_MS };
        if now - at < keep {
            return got;
        }
    }
    let got = super::vendors::fetch(store, creds, id).await;
    if let Ok(mut m) = CASES.lock() {
        m.retain(|_, (at, _)| now - *at < CASE_KEEP_MS);
        m.insert(key, (now, got.clone()));
    }
    if let Ok(conv) = &got {
        refresh_links(store, conv);
        if let Err(e) = apply_account(store, conv) {
            tracing::warn!("salesforce: account mapping: {e}");
        }
    }
    got
}

/// Write the case's current properties onto every link to it (status, priority, origin, type,
/// reason, subject, requester), so view filters and triage rules see the case as it is.
pub fn refresh_links(store: &Store, conv: &Conversation) {
    let res = store.mutate_computed("", Some(Provider::Salesforce.id()), |c| {
        let rows: Vec<(String, String, Option<String>, Option<String>, Option<String>)> = c
            .prepare("SELECT id, issue_id, metadata, title, subtitle FROM attachments WHERE source = 'salesforce' AND external_id = ?1")?
            .query_map([&conv.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<Result<_, _>>()?;
        let mut out = vec![];
        for (id, issue, md, title, subtitle) in rows {
            let link = super::link_for(Provider::Salesforce, conv, &issue);
            let mut data = Map::new();
            let old: Json = md.as_deref().and_then(|m| serde_json::from_str(m).ok()).unwrap_or(Json::Null);
            if let Some(new) = link.metadata.filter(|n| *n != old) {
                data.insert("metadata".into(), new);
            }
            if link.title.is_some() && link.title != title {
                data.insert("title".into(), json!(link.title));
            }
            if link.subtitle.is_some() && link.subtitle != subtitle {
                data.insert("subtitle".into(), json!(link.subtitle));
            }
            if !data.is_empty() {
                out.push(super::mutation("attachments", &id, "update", Json::Object(data)));
            }
        }
        Ok(out)
    });
    if let Err(e) = res {
        tracing::warn!("salesforce: refreshing case {}: {}", conv.id, e.message);
    }
}

/// After Tangent set a case's status itself (the reopen PATCH): the links, and the last read.
fn set_case_status(store: &Store, creds: &Creds, id: &str, status: &str) {
    if let Ok(mut m) = CASES.lock()
        && let Some((_, Ok(conv))) = m.get_mut(&case_key(creds, id))
    {
        conv.status = Some(status.to_string());
        if let Some(case) = conv.case.as_mut() {
            case["status"] = json!(status);
        }
    }
    let res = store.mutate_computed("", Some(Provider::Salesforce.id()), |c| {
        let rows: Vec<(String, Option<String>)> =
            c.prepare("SELECT id, metadata FROM attachments WHERE source = 'salesforce' AND external_id = ?1")?.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        let mut out = vec![];
        for (att, md) in rows {
            let mut md: Json = md.as_deref().and_then(|m| serde_json::from_str(m).ok()).unwrap_or_else(|| json!({}));
            if !md.is_object() || md["case"]["status"] == json!(status) {
                continue;
            }
            if !md["case"].is_object() {
                md["case"] = json!({});
            }
            md["case"]["status"] = json!(status);
            if let Some(attrs) = md["attributes"].as_array_mut() {
                match attrs.iter_mut().find(|a| a["name"] == "Status") {
                    Some(a) => a["value"] = json!(status),
                    None => attrs.push(json!({"name": "Status", "value": status})),
                }
            }
            out.push(super::mutation("attachments", &att, "update", json!({ "metadata": md })));
        }
        Ok(out)
    });
    if let Err(e) = res {
        tracing::warn!("salesforce: case {id} status: {}", e.message);
    }
}

/// The case status picklist (active values, in order), read live so new custom statuses show up.
pub async fn case_statuses(store: &Store, creds: &Creds) -> Result<Vec<String>, String> {
    let d = call(store, creds, Method::GET, "/sobjects/Case/describe", None).await?;
    let status = d["fields"].as_array().into_iter().flatten().find(|f| f["name"] == "Status").cloned().unwrap_or_default();
    Ok(status["picklistValues"].as_array().into_iter().flatten().filter(|v| v["active"] != json!(false)).filter_map(|v| st(&v["value"])).collect())
}

/// The Account's fields: (API name, label, type).
pub async fn account_fields(store: &Store, creds: &Creds) -> Result<Vec<(String, String, String)>, String> {
    let d = call(store, creds, Method::GET, "/sobjects/Account/describe", None).await?;
    Ok(d["fields"].as_array().into_iter().flatten().filter_map(|f| Some((st(&f["name"])?, st(&f["label"]).unwrap_or_default(), st(&f["type"]).unwrap_or_default()))).collect())
}

// ---- customer attributes (INT-65) ---------------------------------------------------------------

/// Copy the mapped Account values onto the customers this case's requests belong to. Owner is an
/// email matched to a Tangent person; tier and status match by name (made when missing);
/// revenue and size are whole numbers. The sync is the workspace's own (an admin set the
/// mapping): tiers and statuses are made by the server, and the customers are changed by
/// Tangent's Salesforce system user, which history shows. Returns how many customers changed.
pub fn apply_account(store: &Store, conv: &Conversation) -> Result<usize, String> {
    // An explicit workspace source (including None) supersedes the old
    // per-case mapping. Preserve it for workspaces that haven't opted in.
    if store.with_conn(crate::customers::settings).map_err(|e| e.to_string())?.attribute_sync.get("source").is_some() {
        return Ok(0);
    }
    let Some(vals) = conv.account.as_ref().and_then(Json::as_object).filter(|v| !v.is_empty()) else { return Ok(0) };
    let customers: Vec<String> = store
        .with_conn(|c| {
            c.prepare("SELECT DISTINCT customer_id FROM customer_requests WHERE source_url = ?1 AND customer_id IS NOT NULL")
                .and_then(|mut s| s.query_map([&conv.url], |r| r.get(0))?.collect::<Result<Vec<String>, _>>())
        })
        .map_err(|e| e.to_string())?;
    let mut changed = 0;
    for customer in customers {
        let row = store.with_conn(|c| crate::store::read_row(c, &crate::customers::CUSTOMERS, &customer)).map_err(|e| e.to_string())?;
        let Some(row) = row else { continue };
        let mut pre = vec![];
        let mut data = Map::new();
        for (attr, v) in vals {
            match attr.as_str() {
                "owner" => {
                    let email = st(v).filter(|e| e.contains('@'));
                    let user: Option<String> = email.and_then(|e| {
                        store
                            .with_conn(|c| c.query_row("SELECT id FROM users WHERE lower(email) = lower(?1) AND active = 1 AND kind = 'person'", [&e], |r| r.get(0)).optional())
                            .ok()
                            .flatten()
                    });
                    if let Some(u) = user {
                        data.insert("owner_id".into(), json!(u));
                    }
                }
                "tier" | "status" => {
                    let Some(name) = st(v) else { continue };
                    let table = if attr == "tier" { "customer_tiers" } else { "customer_statuses" };
                    let found: Option<String> = store
                        .with_conn(|c| c.query_row(&format!("SELECT id FROM {table} WHERE lower(name) = lower(?1) LIMIT 1"), [&name], |r| r.get(0)).optional())
                        .map_err(|e| e.to_string())?;
                    let id = match found {
                        Some(id) => id,
                        None => {
                            let id = uuid::Uuid::new_v4().to_string();
                            pre.push(super::mutation(table, &id, "create", json!({ "name": name })));
                            id
                        }
                    };
                    data.insert(format!("{attr}_id"), json!(id));
                }
                "revenue" | "size" => {
                    if let Some(n) = v.as_f64().or_else(|| st(v).and_then(|s| s.parse::<f64>().ok())) {
                        data.insert(attr.clone(), json!(n.round() as i64));
                    }
                }
                _ => {}
            }
        }
        data.retain(|k, v| row.get(k) != Some(v));
        if data.is_empty() {
            continue;
        }
        if !pre.is_empty() {
            store.mutate("", Some(Provider::Salesforce.id()), &pre).map_err(|e| e.message)?;
        }
        let actor = store.ensure_system_user(SALESFORCE_USER_ID, "Salesforce", "#0D9DDA").map_err(|e| e.to_string())?;
        store.mutate_connector(&actor, Provider::Salesforce.id(), &[super::mutation("customers", &customer, "update", Json::Object(data))]).map_err(|e| e.message)?;
        changed += 1;
    }
    Ok(changed)
}

// ---- who calls ----------------------------------------------------------------------------------

/// A Salesforce permission set, as the component's Apex controller signs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Perm {
    /// Tangent Link Only: link existing issues.
    Link,
    /// Tangent Create Issues: create issues, link and unlink issues and projects.
    Create,
    /// Tangent Admin: everything, and the component's settings.
    Admin,
}

impl Perm {
    pub fn parse(s: &str) -> Option<Perm> {
        match s {
            "admin" => Some(Perm::Admin),
            "create" => Some(Perm::Create),
            "link" => Some(Perm::Link),
            _ => None,
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Perm::Admin => "admin",
            Perm::Create => "create",
            Perm::Link => "link",
        }
    }
    pub fn set_name(self) -> &'static str {
        match self {
            Perm::Admin => "Tangent Admin",
            Perm::Create => "Tangent Create Issues",
            Perm::Link => "Tangent Link Only",
        }
    }
    fn can(self) -> Json {
        json!({
            "create_issue": self >= Perm::Create, "link_issue": true, "link_project": self >= Perm::Create,
            "unlink": self >= Perm::Create, "configure": self == Perm::Admin,
        })
    }
}

/// The Salesforce user behind a call.
#[derive(Debug, Clone)]
pub struct Caller {
    /// Their Tangent account, matched by email (None: public teams only).
    pub viewer: Option<String>,
    /// Who writes: the account, else the Salesforce system user.
    pub actor: String,
    pub perm: Perm,
    pub name: Option<String>,
    pub email: Option<String>,
}

/// A context as the component's Apex controller signs it (`TangentCaseController.cls` does the
/// same): HS256 over `{iss: "salesforce", ticket, email, name, perm, iat, exp}`.
pub fn sign_context(secret: &str, case: &str, email: &str, name: &str, perm: &str, now_s: i64, ttl: i64) -> String {
    let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    let header = b64(br#"{"alg":"HS256","typ":"JWT"}"#);
    let claims = json!({ "iss": "salesforce", "ticket": case, "email": email, "name": name, "perm": perm, "iat": now_s, "exp": now_s + ttl });
    let signing = format!("{header}.{}", b64(claims.to_string().as_bytes()));
    let sig = b64(&crate::adapters::hmac_bytes(secret, signing.as_bytes()));
    format!("{signing}.{sig}")
}

fn caller(st: &CompatState, headers: &HeaderMap, case: &str) -> Result<Caller, Response> {
    let Some(secret) = super::sidebar::context_secret(&st.store, Provider::Salesforce) else {
        return Err(error(StatusCode::FORBIDDEN, "Salesforce isn't set up: an admin connects it, with the component's shared secret, in Settings › Integrations › Salesforce"));
    };
    let sent = headers.get("x-tangent-context").and_then(|v| v.to_str().ok()).unwrap_or_default().trim();
    if sent.is_empty() {
        return Err(error(StatusCode::UNAUTHORIZED, "open this from the Tangent component on a Salesforce case: the call carries no signed context"));
    }
    let ctx = super::sidebar::verify_context(&secret, Provider::Salesforce, sent, st.store.now_ms() / 1000).map_err(|m| error(StatusCode::FORBIDDEN, m))?;
    if ctx.ticket != case {
        return Err(error(StatusCode::FORBIDDEN, "the signed context is for another case"));
    }
    // The signature is checked: the claims can be read.
    let claims: Json = sent
        .split('.')
        .nth(1)
        .and_then(|p| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(p.trim_end_matches('=')).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let Some(perm) = claims["perm"].as_str().and_then(Perm::parse) else {
        return Err(error(StatusCode::FORBIDDEN, "your Salesforce user has no Tangent permission set: ask a Salesforce admin for Tangent Admin, Tangent Create Issues or Tangent Link Only"));
    };
    let email = ctx.email.clone();
    // The Tangent account: only a sign-in made from the component (a Salesforce sidebar token),
    // never an email match alone. The signed-in account must be the Salesforce user's own.
    let now = st.store.now_ms();
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim)
        .unwrap_or_default();
    let signed_in = st.store.with_conn(|c| super::sidebar::token_user(c, token, Provider::Salesforce, now)).ok().flatten();
    let viewer = match signed_in {
        Some(u) => {
            let mine: Option<String> = st.store.user(&u).and_then(|r| r["email"].as_str().map(str::to_string));
            let same = matches!((&mine, &email), (Some(m), Some(e)) if m.eq_ignore_ascii_case(e));
            if !same {
                return Err(error(
                    StatusCode::FORBIDDEN,
                    "you are signed in to Tangent as someone other than this Salesforce user: sign out in the Tangent component and sign in with your own email",
                ));
            }
            Some(u)
        }
        None => None,
    };
    let actor = match &viewer {
        Some(v) => v.clone(),
        None => st.store.ensure_system_user(SALESFORCE_USER_ID, "Salesforce", "#0D9DDA").unwrap_or_else(|_| SALESFORCE_USER_ID.to_string()),
    };
    Ok(Caller { viewer, actor, perm, name: claims["name"].as_str().map(str::to_string).filter(|n| !n.is_empty()), email })
}

fn need(c: &Caller, at_least: Perm, what: &str) -> Result<(), Response> {
    if c.perm >= at_least {
        Ok(())
    } else {
        Err(error(StatusCode::FORBIDDEN, format!("{} can't {what}: that needs {} or above", c.perm.set_name(), at_least.set_name())))
    }
}

// ---- routes -------------------------------------------------------------------------------------

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/salesforce/cases/{id}", get(case_view))
        .route("/api/salesforce/cases/{id}/search", get(search))
        .route("/api/salesforce/cases/{id}/issues", post(create))
        .route("/api/salesforce/cases/{id}/links", post(link))
        .route("/api/salesforce/cases/{id}/links/{issue}", delete(unlink))
        .route("/api/salesforce/cases/{id}/projects", post(link_project))
        .route("/api/salesforce/cases/{id}/projects/{project}", delete(unlink_project))
        .route("/api/salesforce/cases/{id}/config", get(component_config).put(put_component_config))
        .route("/api/salesforce/config", get(admin_config).put(put_admin_config))
        .route("/support/salesforce/component", get(page))
}

/// Remember an issue as created from or linked to Salesforce (restricted search).
fn remember(store: &Store, issue: &str, case: &str) {
    let now = crate::store::now();
    let _ = store.with_conn(|c| c.execute("INSERT OR IGNORE INTO salesforce_issues (issue_id, first_case, created_at) VALUES (?1, ?2, ?3)", params![issue, case, now]));
}

/// The issues linked to a case that `viewer` may see, with status (name, type, color),
/// priority and assignee.
fn linked(c: &Connection, base: &str, viewer: Option<&str>, case: &str) -> rusqlite::Result<Vec<Json>> {
    let access = super::access_of(c, viewer)?;
    let ids: Vec<String> = c
        .prepare("SELECT issue_id FROM attachments WHERE source = 'salesforce' AND external_id = ?1 ORDER BY created_at")?
        .query_map([case], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut out = vec![];
    for id in ids {
        let Some(row) = crate::store::read_row(c, &crate::schema::ISSUES, &id)? else { continue };
        if row["trashed_at"].is_string() || !access.sees_row(c, "issues", &row)? {
            continue;
        }
        let mut s = issue_summary(c, base, &row);
        let color: Option<String> = c.query_row("SELECT color FROM workflow_states WHERE id = ?1", [row["state_id"].as_str().unwrap_or_default()], |r| r.get(0)).optional()?.flatten();
        if let Some(state) = s.get_mut("state").and_then(Json::as_object_mut) {
            state.insert("color".into(), json!(color));
        }
        s["priority_label"] = json!(priority_label(row["priority"].as_i64().unwrap_or(0)));
        s["team"] = json!(c.query_row("SELECT key FROM teams WHERE id = ?1", [row["team_id"].as_str().unwrap_or_default()], |r| r.get::<_, String>(0)).optional()?);
        out.push(s);
    }
    Ok(out)
}

pub fn priority_label(p: i64) -> &'static str {
    match p {
        1 => "Urgent",
        2 => "High",
        3 => "Medium",
        4 => "Low",
        _ => "No priority",
    }
}

fn project_summary(c: &Connection, base: &str, row: &Json) -> Json {
    let status: Option<String> = row["status_id"].as_str().and_then(|s| c.query_row("SELECT name FROM project_statuses WHERE id = ?1", [s], |r| r.get(0)).optional().ok().flatten());
    json!({
        "id": row["id"], "name": row["name"], "status": status.or_else(|| row["status"].as_str().map(str::to_string)),
        "url": format!("{}/project/{}", base.trim_end_matches('/'), row["id"].as_str().unwrap_or_default()),
    })
}

/// The projects a case is linked to (a project link to the case's address) that `viewer` sees.
fn linked_projects(c: &Connection, base: &str, viewer: Option<&str>, url: &str) -> rusqlite::Result<Vec<Json>> {
    let access = super::access_of(c, viewer)?;
    let ids: Vec<String> = c.prepare("SELECT project_id FROM project_links WHERE url = ?1 AND project_id IS NOT NULL ORDER BY created_at")?.query_map([url], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let mut out = vec![];
    for id in ids {
        let Some(row) = crate::store::read_row(c, &crate::schema::PROJECTS, &id)? else { continue };
        if access.sees_row(c, "projects", &row)? {
            out.push(project_summary(c, base, &row));
        }
    }
    Ok(out)
}

fn case_json(conv: &Conversation) -> Json {
    let props = conv.case.clone().unwrap_or_default();
    json!({
        "id": conv.id, "url": conv.url, "subject": conv.subject, "number": props["number"], "status": props["status"],
        "priority": props["priority"], "origin": props["origin"], "type": props["type"], "reason": props["reason"],
        "requester": {"name": conv.requester.name, "email": conv.requester.email},
        "account": conv.company.name,
        "description": conv.messages.iter().find(|m| m.id == "description").map(|m| m.body.clone()),
    })
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ViewQ {
    /// The component opened, or the user asked to refresh: read the case from Salesforce now.
    fresh: Option<String>,
}

/// `GET /api/salesforce/cases/{id}[?fresh=1]`: linked issues and projects from Tangent (always
/// current), and the case as last read from Salesforce (read again on `fresh`, or once the last
/// read is older than `CASE_KEEP_MS`). The component's 15-second poll sends no `fresh`.
async fn case_view(State(st): State<CompatState>, Path(id): Path<String>, headers: HeaderMap, Query(q): Query<ViewQ>) -> Response {
    let who = match caller(&st, &headers, &id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let fresh = q.fresh.as_deref().is_some_and(|f| f == "1" || f == "true");
    let conv = match super::creds(&st.store, Provider::Salesforce) {
        Ok(c) => case_for(&st.store, &c, &id, fresh).await,
        Err(e) => Err(e),
    };
    let read_at = super::creds(&st.store, Provider::Salesforce)
        .ok()
        .and_then(|c| CASES.lock().ok().and_then(|m| m.get(&case_key(&c, &id)).map(|(at, _)| crate::time::format_ts(*at))));
    let base = st.config.public_url.clone();
    let url = conv.as_ref().map(|c| c.url.clone()).unwrap_or_default();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        let cfg = config(c);
        Ok(json!({
            "case": conv.as_ref().ok().map(case_json), "case_error": conv.as_ref().err(),
            "linked": linked(c, &base, who.viewer.as_deref(), &id)?,
            "projects": linked_projects(c, &base, who.viewer.as_deref(), &url)?,
            "form": super::form_choices_for(c, who.viewer.as_deref(), Provider::Salesforce)?,
            "permission": who.perm.id(), "permission_set": who.perm.set_name(), "can": who.perm.can(),
            "restrict_search": cfg.restrict_search,
            "user": {"name": who.name, "email": who.email, "tangent": who.viewer.is_some(), "signed_in": who.viewer.is_some()},
            "case_read_at": read_at,
        }))
    });
    match out {
        Ok(v) => AxumJson(v).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct SearchQ {
    #[serde(default)]
    q: String,
}

async fn search(State(st): State<CompatState>, Path(id): Path<String>, headers: HeaderMap, Query(q): Query<SearchQ>) -> Response {
    let who = match caller(&st, &headers, &id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let base = st.config.public_url.clone();
    let text = q.q.trim().to_string();
    let res = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        if text.is_empty() {
            return Ok(json!({"issues": [], "projects": [], "restricted": config(c).restrict_search}));
        }
        let access = super::access_of(c, who.viewer.as_deref())?;
        let restricted = config(c).restrict_search;
        let clause = if restricted { "issues.archived_at IS NULL AND issues.id IN (SELECT issue_id FROM salesforce_issues)" } else { "issues.archived_at IS NULL" };
        let found = crate::search::find(c, &access, &text, clause, &[], crate::search::Options { comments: false })?;
        let issues: Vec<Json> = found.into_iter().filter(|(row, _)| !row["trashed_at"].is_string()).take(20).map(|(row, _)| issue_summary(c, &base, &row)).collect();
        let mut projects = vec![];
        if who.perm >= Perm::Create {
            let like = format!("%{}%", text.replace(['%', '_'], ""));
            let rows: Vec<String> = c.prepare("SELECT id FROM projects WHERE name LIKE ?1 AND archived_at IS NULL AND deleted_at IS NULL ORDER BY name LIMIT 40")?.query_map([&like], |r| r.get(0))?.collect::<Result<_, _>>()?;
            for pid in rows {
                if let Some(row) = crate::store::read_row(c, &crate::schema::PROJECTS, &pid)?
                    && access.sees_row(c, "projects", &row)?
                {
                    projects.push(project_summary(c, &base, &row));
                }
                if projects.len() >= 10 {
                    break;
                }
            }
        }
        Ok(json!({ "issues": issues, "projects": projects, "restricted": restricted }))
    });
    match res {
        Ok(v) => AxumJson(v).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CreateIssue {
    template_id: Option<String>,
    title: Option<String>,
    description: Option<String>,
    include_case_description: bool,
    team_id: Option<String>,
    priority: Option<i64>,
    assignee_id: Option<String>,
    label_ids: Option<Vec<String>>,
}

async fn create(State(st): State<CompatState>, Path(id): Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let who = match caller(&st, &headers, &id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(r) = need(&who, Perm::Create, "create issues") {
        return r;
    }
    let Ok(b) = serde_json::from_slice::<CreateIssue>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let Some(template) = b.template_id.clone().filter(|t| !t.is_empty()) else { return error(StatusCode::BAD_REQUEST, "pick a template: issues created from Salesforce start from one") };
    if b.title.as_deref().is_none_or(|t| t.trim().is_empty()) {
        return error(StatusCode::BAD_REQUEST, "a title is required");
    }
    // The team: the form's, else the template's.
    let team = b.team_id.clone().filter(|t| !t.is_empty()).or_else(|| {
        st.store.with_conn(|c| c.query_row("SELECT team_id FROM templates WHERE id = ?1", [&template], |r| r.get::<_, Option<String>>(0)).optional()).ok().flatten().flatten()
    });
    let mut description = b.description.clone().unwrap_or_default();
    if who.viewer.is_none() {
        // Someone without a Tangent account: the issue says who filed it in Salesforce.
        let who_line = match (&who.name, &who.email) {
            (Some(n), Some(e)) => format!("{n} ({e})"),
            (None, Some(e)) => e.clone(),
            (Some(n), None) => n.clone(),
            _ => "a Salesforce user".into(),
        };
        if !description.trim().is_empty() {
            description.push_str("\n\n");
        }
        description.push_str(&format!("Filed in Salesforce by {who_line}."));
    }
    let cb = CreateBody {
        team_id: team,
        title: b.title.clone(),
        description: Some(description),
        priority: b.priority,
        assignee_id: b.assignee_id.clone(),
        label_ids: b.label_ids.clone(),
        state_id: None,
        template_id: Some(template),
        include_message: b.include_case_description,
        customer_request: None,
    };
    match super::file_issue(&st, &who.actor, who.viewer.as_deref(), Provider::Salesforce, &id, &cb).await {
        Ok(v) => {
            if let Some(issue) = v["issue"]["id"].as_str() {
                remember(&st.store, issue, &id);
            }
            let mut v = v;
            v["customer_attributes_error"] = json!(sync_account(&st, &id).await);
            (StatusCode::CREATED, AxumJson(v)).into_response()
        }
        Err((s, m)) => error(s, m),
    }
}

/// Bring the customer attributes and the case's links up to date with a fresh read of the case;
/// the mapping's error, if any.
async fn sync_account(st: &CompatState, case: &str) -> Option<String> {
    let creds = super::creds(&st.store, Provider::Salesforce).ok()?;
    let conv = case_for(&st.store, &creds, case, true).await.ok()?;
    apply_account(&st.store, &conv).err()
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LinkBody {
    issue: String,
    project: String,
}

async fn link(State(st): State<CompatState>, Path(id): Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let who = match caller(&st, &headers, &id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Ok(b) = serde_json::from_slice::<LinkBody>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    // Restricted search applies to what may be linked too: an issue search can't find.
    let restricted = st.store.with_conn(config).restrict_search;
    if restricted {
        let ok = st.store.with_conn(|c| -> Result<bool, String> {
            let row = crate::lookup::issue(c, &b.issue)?;
            c.query_row("SELECT 1 FROM salesforce_issues WHERE issue_id = ?1", [row["id"].as_str().unwrap_or_default()], |_| Ok(true)).optional().map(|o| o.is_some()).map_err(|e| e.to_string())
        });
        if !matches!(ok, Ok(true)) {
            return error(StatusCode::NOT_FOUND, format!("no issue matches '{}'", b.issue));
        }
    }
    match super::link_existing(&st, &who.actor, who.viewer.as_deref(), Provider::Salesforce, &id, &b.issue, "none", &[]).await {
        Ok(v) => {
            if let Some(issue) = v["issue"]["id"].as_str() {
                remember(&st.store, issue, &id);
            }
            let mut v = v;
            v["customer_attributes_error"] = json!(sync_account(&st, &id).await);
            AxumJson(v).into_response()
        }
        Err((s, m)) => error(s, m),
    }
}

async fn unlink(State(st): State<CompatState>, Path((id, issue)): Path<(String, String)>, headers: HeaderMap) -> Response {
    let who = match caller(&st, &headers, &id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(r) = need(&who, Perm::Create, "remove links") {
        return r;
    }
    let found: Result<Option<String>, String> = st.store.with_conn(|c| {
        let row = crate::lookup::issue(c, &issue)?;
        let access = super::access_of(c, who.viewer.as_deref()).map_err(|e| e.to_string())?;
        if !access.sees_row(c, "issues", &row).map_err(|e| e.to_string())? {
            return Err(format!("no issue matches '{issue}'"));
        }
        c.query_row("SELECT id FROM attachments WHERE issue_id = ?1 AND source = 'salesforce' AND external_id = ?2", params![row["id"].as_str(), id], |r| r.get(0)).optional().map_err(|e| e.to_string())
    });
    match found {
        Ok(Some(att)) => match st.store.mutate_connector(&who.actor, Provider::Salesforce.id(), &[super::mutation("attachments", &att, "delete", json!({}))]) {
            Ok(_) => StatusCode::NO_CONTENT.into_response(),
            Err(e) => error(StatusCode::UNPROCESSABLE_ENTITY, e.message),
        },
        Ok(None) => error(StatusCode::NOT_FOUND, "that issue doesn't link this case"),
        Err(e) => error(StatusCode::NOT_FOUND, e),
    }
}

async fn link_project(State(st): State<CompatState>, Path(id): Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let who = match caller(&st, &headers, &id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(r) = need(&who, Perm::Create, "link projects") {
        return r;
    }
    let Ok(b) = serde_json::from_slice::<LinkBody>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let project = st.store.with_conn(|c| -> Result<Json, String> {
        let row = crate::lookup::project(c, &b.project)?;
        let access = super::access_of(c, who.viewer.as_deref()).map_err(|e| e.to_string())?;
        if access.sees_row(c, "projects", &row).map_err(|e| e.to_string())? { Ok(row) } else { Err(format!("no project matches '{}'", b.project)) }
    });
    let project = match project {
        Ok(p) => p,
        Err(e) => return error(StatusCode::NOT_FOUND, e),
    };
    let pid = project["id"].as_str().unwrap_or_default().to_string();
    let creds = match super::creds(&st.store, Provider::Salesforce) {
        Ok(c) => c,
        Err(e) => return error(StatusCode::CONFLICT, e),
    };
    let conv = match case_for(&st.store, &creds, &id, true).await {
        Ok(c) => c,
        Err(e) => return error(StatusCode::BAD_GATEWAY, e),
    };
    let held: bool = st.store.with_conn(|c| c.query_row("SELECT 1 FROM project_links WHERE project_id = ?1 AND url = ?2", params![pid, conv.url], |_| Ok(true)).optional()).ok().flatten().unwrap_or(false);
    let number = conv.case.as_ref().and_then(|c| c["number"].as_str().map(str::to_string)).unwrap_or_else(|| conv.id.clone());
    let mut muts = vec![];
    if !held {
        let label = format!("Salesforce case {number}: {}", conv.subject).chars().take(250).collect::<String>();
        muts.push(super::mutation("project_links", &uuid::Uuid::new_v4().to_string(), "create", json!({ "project_id": pid, "label": label, "url": conv.url })));
    }
    // A customer request on the project, once per case.
    let has_request: bool = st.store.with_conn(|c| c.query_row("SELECT 1 FROM customer_requests WHERE project_id = ?1 AND source_url = ?2", params![pid, conv.url], |_| Ok(true)).optional()).ok().flatten().unwrap_or(false);
    let mut request_error = None;
    if !has_request {
        match super::customer_for(&st.store, &who.actor, Provider::Salesforce, &conv) {
            Ok(Some(customer)) => {
                let text = conv.first_customer_message().map(|m| m.body.trim().chars().take(4000).collect()).unwrap_or_else(|| conv.subject.clone());
                let mut data = json!({ "customer_id": customer, "project_id": pid, "body": text, "source_url": conv.url });
                if let Some(n) = &conv.requester.name {
                    data["requester_name"] = json!(n);
                }
                if let Some(e) = &conv.requester.email {
                    data["requester_email"] = json!(e);
                }
                muts.push(super::mutation("customer_requests", &uuid::Uuid::new_v4().to_string(), "create", data));
            }
            Ok(None) => {}
            Err(e) => request_error = Some(e),
        }
    }
    if !muts.is_empty()
        && let Err(e) = st.store.mutate_connector(&who.actor, Provider::Salesforce.id(), &muts)
    {
        return error(StatusCode::UNPROCESSABLE_ENTITY, e.message);
    }
    if let Err(e) = apply_account(&st.store, &conv) {
        tracing::warn!("salesforce: account mapping: {e}");
    }
    let base = st.config.public_url.clone();
    let summary = st.store.with_conn(|c| project_summary(c, &base, &project));
    AxumJson(json!({ "project": summary, "created": !held, "customer_request_error": request_error })).into_response()
}

async fn unlink_project(State(st): State<CompatState>, Path((id, project)): Path<(String, String)>, headers: HeaderMap) -> Response {
    let who = match caller(&st, &headers, &id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(r) = need(&who, Perm::Create, "remove links") {
        return r;
    }
    let links: Result<Vec<String>, String> = st.store.with_conn(|c| {
        let row = crate::lookup::project(c, &project)?;
        let access = super::access_of(c, who.viewer.as_deref()).map_err(|e| e.to_string())?;
        if !access.sees_row(c, "projects", &row).map_err(|e| e.to_string())? {
            return Err(format!("no project matches '{project}'"));
        }
        let suffix = format!("/lightning/r/Case/{id}/view");
        c.prepare("SELECT id FROM project_links WHERE project_id = ?1 AND url LIKE '%' || ?2")
            .and_then(|mut s| s.query_map(params![row["id"].as_str(), suffix], |r| r.get(0))?.collect::<Result<Vec<String>, _>>())
            .map_err(|e| e.to_string())
    });
    match links {
        Ok(l) if l.is_empty() => error(StatusCode::NOT_FOUND, "that project doesn't link this case"),
        Ok(l) => {
            let muts: Vec<_> = l.iter().map(|id| super::mutation("project_links", id, "delete", json!({}))).collect();
            match st.store.mutate_connector(&who.actor, Provider::Salesforce.id(), &muts) {
                Ok(_) => StatusCode::NO_CONTENT.into_response(),
                Err(e) => error(StatusCode::UNPROCESSABLE_ENTITY, e.message),
            }
        }
        Err(e) => error(StatusCode::NOT_FOUND, e),
    }
}

// ---- settings routes --------------------------------------------------------------------------

/// The settings, with the case statuses and Account fields read live from Salesforce.
async fn config_answer(st: &CompatState) -> Json {
    let (cfg, shared) = st.store.with_conn(|c| (config(c), super::settings(c, Provider::Salesforce)));
    let (statuses, fields, live_error) = match super::creds(&st.store, Provider::Salesforce) {
        Ok(creds) => {
            let s = case_statuses(&st.store, &creds).await;
            let f = account_fields(&st.store, &creds).await;
            let err = s.as_ref().err().or(f.as_ref().err()).cloned();
            (s.unwrap_or_default(), f.unwrap_or_default(), err)
        }
        Err(e) => (vec![], vec![], Some(e)),
    };
    let fields: Vec<Json> = fields
        .iter()
        .map(|(n, l, t)| {
            let fits: Vec<&str> = ["owner", "tier", "status", "revenue", "size"].into_iter().filter(|a| type_fits(a, t)).collect();
            json!({"name": n, "label": l, "type": t, "fits": fits})
        })
        .collect();
    json!({
        "restrict_search": cfg.restrict_search,
        "reopen_status": cfg.reopen_status.clone().unwrap_or_else(|| DEFAULT_REOPEN_STATUS.into()),
        "account_mapping": cfg.account_mapping,
        "reopen_on_completed": shared.reopen_on_completed, "reopen_on_canceled": shared.reopen_on_canceled, "note_on_closed": shared.note_on_closed,
        "case_statuses": statuses, "account_fields": fields, "live_error": live_error,
    })
}

/// Apply a partial change: `restrict_search`, `reopen_status` (one of the live statuses),
/// `account_mapping` (each field must exist on the Account with a fitting type), and the shared
/// switches `reopen_on_completed`, `reopen_on_canceled`, `note_on_closed`.
async fn change(st: &CompatState, patch: &Json) -> Result<Json, String> {
    let Some(obj) = patch.as_object() else { return Err("send a JSON object".into()) };
    let mut cfg = st.store.with_conn(config);
    let mut shared = Map::new();
    for (k, v) in obj {
        match k.as_str() {
            "restrict_search" => cfg.restrict_search = v.as_bool().ok_or("`restrict_search` is true or false")?,
            "reopen_status" => {
                let s = v.as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("`reopen_status` is a case status")?.to_string();
                if let Ok(creds) = super::creds(&st.store, Provider::Salesforce)
                    && let Ok(list) = case_statuses(&st.store, &creds).await
                    && !list.iter().any(|x| x == &s)
                {
                    return Err(format!("“{s}” isn't a case status in Salesforce"));
                }
                cfg.reopen_status = Some(s);
            }
            "account_mapping" => {
                let m: Mapping = serde_json::from_value(v.clone()).map_err(|e| format!("`account_mapping`: {e}"))?;
                if !m.pairs().is_empty() {
                    let creds = super::creds(&st.store, Provider::Salesforce)?;
                    let fields = account_fields(&st.store, &creds).await?;
                    for (attr, field) in m.pairs() {
                        let Some((_, _, ty)) = fields.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(field)) else { return Err(format!("the Account has no field `{field}`")) };
                        if !type_fits(attr, ty) {
                            return Err(format!("{attr} takes {}; `{field}` is a {ty} field", attribute_kind(attr)));
                        }
                    }
                }
                cfg.account_mapping = m;
            }
            "reopen_on_completed" | "reopen_on_canceled" | "note_on_closed" => {
                shared.insert(k.clone(), json!(v.as_bool().ok_or(format!("`{k}` is true or false"))?));
            }
            _ => return Err(format!("unknown setting `{k}`")),
        }
    }
    let now = crate::store::now();
    st.store.with_conn(|c| -> Result<(), String> {
        if !shared.is_empty() {
            super::change_settings(c, Provider::Salesforce, &Json::Object(shared.clone()), &now)?;
        }
        save_config(c, &cfg, &now).map_err(|e| e.to_string())
    })?;
    Ok(config_answer(st).await)
}

async fn component_config(State(st): State<CompatState>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    let who = match caller(&st, &headers, &id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(r) = need(&who, Perm::Admin, "change the component's settings") {
        return r;
    }
    AxumJson(config_answer(&st).await).into_response()
}

async fn put_component_config(State(st): State<CompatState>, Path(id): Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let who = match caller(&st, &headers, &id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if let Err(r) = need(&who, Perm::Admin, "change the component's settings") {
        return r;
    }
    let Ok(patch) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let origin = crate::audit::Origin::from_headers(&headers);
    match change(&st, &patch).await {
        Ok(v) => {
            let now = st.store.now_ms();
            let keys: Vec<&String> = patch.as_object().map(|o| o.keys().collect()).unwrap_or_default();
            let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, "integration.support_settings_changed", Some(&who.actor), None, json!({ "provider": "salesforce", "fields": keys, "via": "salesforce_component", "email": who.email })));
            AxumJson(v).into_response()
        }
        Err(e) => error(StatusCode::BAD_REQUEST, e),
    }
}

async fn admin_config(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = super::admin(&st, &headers) {
        return r;
    }
    AxumJson(config_answer(&st).await).into_response()
}

async fn put_admin_config(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match super::admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(patch) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let origin = crate::audit::Origin::from_headers(&headers);
    match change(&st, &patch).await {
        Ok(v) => {
            let now = st.store.now_ms();
            let keys: Vec<&String> = patch.as_object().map(|o| o.keys().collect()).unwrap_or_default();
            let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, "integration.support_settings_changed", Some(&user), None, json!({ "provider": "salesforce", "fields": keys })));
            AxumJson(v).into_response()
        }
        Err(e) => error(StatusCode::BAD_REQUEST, e),
    }
}

const PAGE: &str = include_str!("salesforce.html");

/// The page the case component frames. Only Salesforce's own sites may frame it, and it takes
/// `postMessage` input only from them.
async fn page(State(st): State<CompatState>) -> Response {
    let origins = super::sidebar::frame_origins(&st.config, Provider::Salesforce);
    let html = PAGE.replace("{{ORIGINS}}", &serde_json::to_string(&origins).unwrap_or_else(|_| "[]".into()).replace('<', "\\u003c"));
    let csp = format!(
        "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src * data:; frame-ancestors {}",
        origins.iter().map(|o| o.replace([';', ',', ' '], "")).collect::<Vec<_>>().join(" ")
    );
    ([("content-security-policy", csp.as_str()), ("referrer-policy", "no-referrer")], Html(html)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_types_follow_the_attribute() {
        assert!(type_fits("owner", "email") && type_fits("owner", "string") && !type_fits("owner", "currency"));
        assert!(type_fits("tier", "picklist") && !type_fits("tier", "double"));
        assert!(type_fits("revenue", "currency") && type_fits("size", "int") && !type_fits("size", "string"));
        let m = Mapping { owner: Some("Owner_Email__c".into()), tier: None, status: Some(String::new()), revenue: Some("AnnualRevenue".into()), size: None };
        assert_eq!(m.pairs(), vec![("owner", "Owner_Email__c"), ("revenue", "AnnualRevenue")]);
    }

    #[test]
    fn record_ids_and_permission_order() {
        assert!(is_record_id("500Hs00001XyZabIAF") && is_record_id("500Hs00001XyZab") && !is_record_id("500'; DROP") && !is_record_id("4512"));
        assert!(Perm::Admin > Perm::Create && Perm::Create > Perm::Link);
        assert_eq!(Perm::Link.can()["create_issue"], json!(false));
        assert_eq!(encode("a b&c=d"), "a%20b%26c%3Dd");
    }
}
