//! The monitoring vendors' REST APIs, as the write-back and the connect check use them. Every
//! call goes through the outbound guard and a client pinned to the checked address that follows
//! no redirects (`outbound::guard`, `outbound::pinned_client`), with the shared retry
//! (`outbound::send`), which records the connection's health. A failure is reported by its HTTP
//! status only, never with what the vendor wrote back.
//!
//! - **Sentry** (docs.sentry.io/api, integration platform; Bearer installation token):
//!   `GET /api/0/organizations/{org}/` (connect), `PUT /api/0/organizations/{org}/issues/{id}/`
//!   with `{"status": "resolved"}` or `{"assignedTo": "user:<id>"|""}`,
//!   `GET /api/0/organizations/{org}/members/?query=email:<email>` (the assignee by email),
//!   `POST|DELETE /api/0/sentry-app-installations/{uuid}/external-issues/[{id}/]` (the issue shows
//!   in Sentry's Linked Issues), `POST /api/0/sentry-app-installations/{uuid}/authorizations/`
//!   (a public integration's token, from the install code or the refresh token).
//! - **Honeybadger** (docs.honeybadger.io/api; Basic `<token>:`): `GET /v2/projects` (connect),
//!   `PUT /v2/projects/{p}/faults/{f}` `{"fault": {"resolved"|"ignored": …}}`,
//!   `POST /v2/projects/{p}/faults/{f}/comments` `{"comment": {"body"}}`.
//! - **Spike** (docs.spike.sh/spike-api-docs; `x-api-key`, `x-team-id`): `GET /teams/get-all-teams`
//!   (connect), `POST /incidents/resolve` and `/incidents/acknowledge` `{"ids": [counterId]}`.
//! - **Flare** (flareapp.io/downloads/flare-api.yaml; Bearer token): `GET /api/projects`
//!   (connect), `POST /api/errors/{id}/resolve|open`, `POST /api/errors/{id}/snooze`
//!   `{"snooze_type": "snooze_forever"}`, `POST /api/errors/{id}/notes` `{"note"}`.
//! - **Rollbar** (docs.rollbar.com/reference; `X-Rollbar-Access-Token`): `GET /api/1/items/`
//!   (connect), `PATCH /api/1/item/{id}` `{"status": "resolved"|"active"|"muted"}`.
//! - **Datadog** (docs.datadoghq.com/api/latest/case-management; `DD-API-KEY`,
//!   `DD-APPLICATION-KEY`): `GET /api/v1/validate` (connect), `POST /api/v2/cases/{id}/status`
//!   `{"data": {"type": "case", "attributes": {"status": "OPEN"|"IN_PROGRESS"|"CLOSED"}}}`,
//!   `POST /api/v2/cases/{id}/archive`, `POST /api/v2/cases/{id}/comment`. Monitor alerts have no
//!   write-back (a monitor recovers on its own).
//! - **Highlight** (its open-source GraphQL schema; Bearer API key): `updateErrorGroupState`
//!   (RESOLVED, OPEN, IGNORED) and `createErrorComment`.

use super::{Action, Vendor};
use crate::Store;
use base64::Engine;
use reqwest::Method;
use serde_json::{Value as Json, json};
use std::time::Duration;

/// Ready-to-call credentials.
pub struct Client {
    pub vendor: Vendor,
    pub connection: Option<String>,
    pub base: String,
    pub creds: Json,
}

impl Client {
    pub fn new(vendor: Vendor, connection: Option<String>, creds: &Json) -> Client {
        let base = creds["api_url"].as_str().map(|u| u.trim_end_matches('/').to_string()).unwrap_or_else(|| vendor.default_base().to_string());
        Client { vendor, connection, base, creds: creds.clone() }
    }

    fn s(&self, k: &str) -> String {
        self.creds[k].as_str().unwrap_or_default().to_string()
    }

    fn headers(&self) -> Vec<(&'static str, String)> {
        match self.vendor {
            Vendor::Sentry => vec![("Authorization", format!("Bearer {}", self.s("token")))],
            Vendor::Honeybadger => vec![("Authorization", format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:", self.s("api_token")))))],
            Vendor::Spike => {
                let mut h = vec![("x-api-key", self.s("api_key"))];
                if !self.s("team_id").is_empty() {
                    h.push(("x-team-id", self.s("team_id")));
                }
                h
            }
            Vendor::Flare => vec![("Authorization", format!("Bearer {}", self.s("api_token")))],
            Vendor::Rollbar => vec![("X-Rollbar-Access-Token", self.s("access_token"))],
            Vendor::Datadog => vec![("DD-API-KEY", self.s("api_key")), ("DD-APPLICATION-KEY", self.s("application_key"))],
            Vendor::Highlight => vec![("Authorization", format!("Bearer {}", self.s("api_key")))],
            Vendor::Nightwatch => vec![],
        }
    }
}

/// Why a call failed, from its status only.
pub fn reason(v: Vendor, e: &crate::outbound::OutboundError) -> String {
    let name = v.name();
    match e.status {
        Some(401 | 403) => format!("{name} refused the credentials (HTTP {}): connect again in Settings › Integrations", e.status.unwrap_or(401)),
        Some(404) => format!("{name} has no such {} (HTTP 404)", v.noun()),
        Some(429) => format!("{name} is limiting requests (HTTP 429): try again later"),
        Some(s) if (300..400).contains(&s) => format!("{name} answered with a redirect (HTTP {s}), which Tangent doesn't follow: check the address"),
        Some(s) => format!("{name} answered HTTP {s}"),
        None => format!("{name} could not be reached"),
    }
}

pub async fn call(store: &Store, client: &Client, method: Method, path: &str, body: Option<Json>) -> Result<Json, String> {
    let v = client.vendor;
    let url = format!("{}{path}", client.base);
    let (host, addr) = crate::outbound::guard(store, &url).await.map_err(|e| format!("{} can't be called at that address: {e}", v.name()))?;
    let http = crate::outbound::pinned_client(&host, addr, Duration::from_secs(20));
    let headers = client.headers();
    // A lost POST response can mean the note was saved. Retry through the outbox,
    // which checks the incident for the comment's stable marker before each attempt.
    let retry: &[Duration] = if v == Vendor::Spike && method == Method::POST && path.ends_with("/notes") { &[] } else { &[Duration::from_millis(200), Duration::from_secs(1)] };
    let res = crate::outbound::send(store, client.connection.as_deref(), retry, || {
        let mut b = http.request(method.clone(), &url).header("Accept", "application/json");
        for (k, val) in &headers {
            b = b.header(*k, val);
        }
        if let Some(j) = &body {
            b = b.header("Content-Type", "application/json").body(j.to_string());
        }
        b
    })
    .await
    .map_err(|e| reason(v, &e))?;
    let text = res.text().await.unwrap_or_default();
    if text.trim().is_empty() {
        return Ok(Json::Null);
    }
    serde_json::from_str(&text).map_err(|_| format!("{}'s answer was not the JSON Tangent expects", v.name()))
}

/// Check new credentials: the account name, and fields to store with them.
pub async fn verify(store: &Store, v: Vendor, creds: &Json) -> Result<(String, Json), String> {
    let client = Client::new(v, None, creds);
    match v {
        Vendor::Sentry => {
            let org = client.s("organization");
            // A public integration has no token until Sentry installs it (the install webhook).
            if client.s("token").is_empty() {
                return Ok((org, json!({})));
            }
            let o = call(store, &client, Method::GET, &format!("/api/0/organizations/{org}/"), None).await?;
            Ok((o["slug"].as_str().unwrap_or(&org).to_string(), json!({})))
        }
        Vendor::Honeybadger => {
            let p = call(store, &client, Method::GET, "/v2/projects", None).await?;
            let n = p["results"].as_array().map(Vec::len).unwrap_or(0);
            Ok((p["results"][0]["name"].as_str().map(|s| s.to_string()).unwrap_or_else(|| format!("{n} projects")), json!({})))
        }
        Vendor::Spike => {
            let t = call(store, &client, Method::GET, "/teams/get-all-teams", None).await?;
            let teams = t["teams"].as_array().ok_or("Spike did not return teams")?;
            let team = match creds["team_id"].as_str() {
                Some(id) => teams.iter().find(|t| t["_id"] == id).ok_or("Check your Spike team ID")?,
                None if teams.len() == 1 => &teams[0],
                None => return Err("Enter the Spike team ID for this connection".into()),
            };
            let id = team["_id"].as_str().filter(|s| !s.is_empty()).ok_or("Missing Spike team ID")?;
            let uid = team["uid"].as_str().filter(|s| !s.is_empty()).ok_or("Missing Spike team slug")?;
            Ok((team["name"].as_str().unwrap_or(uid).to_string(), json!({ "team_id": id, "team_uid": uid })))
        }
        Vendor::Flare => {
            let p = call(store, &client, Method::GET, "/api/projects", None).await?;
            Ok((p["data"][0]["team"]["name"].as_str().or(p["data"][0]["name"].as_str()).unwrap_or("Flare").to_string(), json!({})))
        }
        Vendor::Rollbar => {
            call(store, &client, Method::GET, "/api/1/items/", None).await?;
            Ok(("Rollbar project".into(), json!({})))
        }
        Vendor::Datadog => {
            let r = call(store, &client, Method::GET, "/api/v1/validate", None).await?;
            if r["valid"].as_bool() == Some(false) {
                return Err("Datadog says the API key is not valid".into());
            }
            Ok(("Datadog".into(), json!({})))
        }
        Vendor::Highlight => Ok((format!("Highlight project {}", client.s("project_id")).trim().to_string(), json!({}))),
        Vendor::Nightwatch => Err("Laravel Nightwatch needs no connection".into()),
    }
}

/// Tell a vendor record what happened to its issue. `payload` carries the comment text
/// (`body`), the assignee's email (`email`) or the link (`url`, `identifier`, `attachment_id`).
pub async fn act(store: &Store, client: &Client, external_id: &str, action: Action, payload: &Json) -> Result<Json, String> {
    let v = client.vendor;
    // Ids go into API paths with the workspace's token: only the vendor's own id form, and each
    // piece encoded as one path segment.
    if !super::valid_external_id(v, external_id) {
        return Err(format!("that is not a {} {} id; nothing was sent", v.name(), v.noun()));
    }
    let seg = super::segment;
    let text = payload["body"].as_str().unwrap_or_default();
    match (v, action) {
        (Vendor::Sentry, _) => super::sentry::act(store, client, external_id, action, payload).await,
        (Vendor::Honeybadger, _) => {
            let (p, f) = external_id.split_once('/').ok_or("a Honeybadger link names project/fault")?;
            let path = format!("/v2/projects/{}/faults/{}", seg(p), seg(f));
            match action {
                Action::Resolve => call(store, client, Method::PUT, &path, Some(json!({ "fault": { "resolved": true } }))).await,
                Action::Reopen => call(store, client, Method::PUT, &path, Some(json!({ "fault": { "resolved": false, "ignored": false } }))).await,
                Action::Cancel => call(store, client, Method::PUT, &path, Some(json!({ "fault": { "ignored": true } }))).await,
                Action::Comment => call(store, client, Method::POST, &format!("{path}/comments"), Some(json!({ "comment": { "body": text } }))).await,
                _ => Ok(Json::Null),
            }
        }
        (Vendor::Spike, _) => super::spike::send(store, client, external_id, action, text).await,
        (Vendor::Flare, _) => {
            let path = format!("/api/errors/{}", seg(external_id));
            match action {
                Action::Resolve => call(store, client, Method::POST, &format!("{path}/resolve"), None).await,
                Action::Reopen => call(store, client, Method::POST, &format!("{path}/open"), None).await,
                Action::Cancel => call(store, client, Method::POST, &format!("{path}/snooze"), Some(json!({ "snooze_type": "snooze_forever" }))).await,
                Action::Comment => call(store, client, Method::POST, &format!("{path}/notes"), Some(json!({ "note": text }))).await,
                _ => Ok(Json::Null),
            }
        }
        (Vendor::Rollbar, Action::Resolve | Action::Reopen | Action::Cancel) => {
            let status = match action {
                Action::Resolve => "resolved",
                Action::Cancel => "muted",
                _ => "active",
            };
            call(store, client, Method::PATCH, &format!("/api/1/item/{}", seg(external_id)), Some(json!({ "status": status }))).await
        }
        (Vendor::Datadog, _) => {
            // Only cases take write-back; a monitor alert recovers by itself.
            let Some(case) = external_id.strip_prefix("case:").map(seg) else { return Ok(Json::Null) };
            let status = |s: &str| json!({ "data": { "type": "case", "attributes": { "status": s } } });
            match action {
                Action::Resolve => call(store, client, Method::POST, &format!("/api/v2/cases/{case}/status"), Some(status("CLOSED"))).await,
                Action::Reopen => call(store, client, Method::POST, &format!("/api/v2/cases/{case}/status"), Some(status("OPEN"))).await,
                Action::Start => call(store, client, Method::POST, &format!("/api/v2/cases/{case}/status"), Some(status("IN_PROGRESS"))).await,
                Action::Cancel => call(store, client, Method::POST, &format!("/api/v2/cases/{case}/archive"), Some(json!({ "data": { "type": "case" } }))).await,
                Action::Comment => call(store, client, Method::POST, &format!("/api/v2/cases/{case}/comment"), Some(json!({ "data": { "type": "case", "attributes": { "comment": text } } }))).await,
                _ => Ok(Json::Null),
            }
        }
        (Vendor::Highlight, _) => {
            let (query, variables) = match action {
                Action::Resolve | Action::Reopen | Action::Cancel => {
                    let state = match action {
                        Action::Resolve => "RESOLVED",
                        Action::Cancel => "IGNORED",
                        _ => "OPEN",
                    };
                    ("mutation UpdateErrorGroupState($secure_id: String!, $state: ErrorState!) { updateErrorGroupState(secure_id: $secure_id, state: $state) { secure_id state } }", json!({ "secure_id": external_id, "state": state }))
                }
                Action::Comment => (
                    "mutation CreateErrorComment($project_id: ID!, $error_group_secure_id: String!, $text: String!, $text_for_email: String!, $error_url: String!) { createErrorComment(project_id: $project_id, error_group_secure_id: $error_group_secure_id, text: $text, text_for_email: $text_for_email, error_url: $error_url, tagged_admins: [], tagged_slack_users: []) { id } }",
                    json!({ "project_id": client.s("project_id"), "error_group_secure_id": external_id, "text": text, "text_for_email": text, "error_url": payload["record_url"] }),
                ),
                _ => return Ok(Json::Null),
            };
            let r = call(store, client, Method::POST, "/", Some(json!({ "query": query, "variables": variables }))).await?;
            if r["errors"].as_array().is_some_and(|e| !e.is_empty()) {
                return Err("Highlight refused the change".into());
            }
            Ok(r)
        }
        _ => Ok(Json::Null),
    }
}
