//! The Jira REST client the sync uses. Every call goes through the outbound guard and a client
//! pinned to the checked address that follows no redirects (`outbound::guard`,
//! `outbound::pinned_client`), with the shared retry (`outbound::send`). A failure is reported by
//! its HTTP status only, never with what Jira wrote back.
//!
//! Jira Cloud uses REST v3 (rich text in the Atlassian Document Format) with Basic
//! `email:api_token`, or Bearer for a service account's scoped token. A scoped service-account
//! token only works through Atlassian's API gateway, `https://api.atlassian.com/ex/jira/{cloudId}`
//! (the site's cloud id is read from `<site>/_edge/tenant_info`); browse links stay on the site.
//! Jira Server and Data Center use REST v2 (wiki markup) with a Bearer personal access token.
//!
//! - `GET  /rest/api/{v}/myself`: who the credentials are (connect, account linking).
//! - `GET  /rest/api/{v}/project/search`, `/project/{key}/statuses`, `/priority`, `/field`:
//!   spaces and field metadata (INT-40).
//! - `GET  /rest/api/{v}/issue/{id}`, `POST /issue`, `PUT /issue/{id}`,
//!   `GET|POST /issue/{id}/transitions`: issues and epics both ways (INT-32, INT-33).
//! - `GET  /rest/api/{v}/issue/{id}/comment/{cid}`, `POST /issue/{id}/comment`: synced threads
//!   (INT-36), posted with the linked person's own credentials.
//! - `POST /rest/webhooks/1.0/webhook`, `PUT /rest/webhooks/1.0/webhook/{id}`: the webhook and its
//!   JQL filter (INT-28, INT-38).

use crate::Store;
use base64::Engine;
use reqwest::Method;
use serde_json::{Value as Json, json};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Cloud,
    Server,
}

impl Kind {
    pub fn id(self) -> &'static str {
        match self {
            Kind::Cloud => "cloud",
            Kind::Server => "server",
        }
    }
    pub fn parse(s: &str) -> Kind {
        if s == "server" { Kind::Server } else { Kind::Cloud }
    }
    pub fn api(self) -> &'static str {
        match self {
            Kind::Cloud => "/rest/api/3",
            Kind::Server => "/rest/api/2",
        }
    }
}

/// Credentials ready to call with.
#[derive(Clone, Debug)]
pub struct Jira {
    pub kind: Kind,
    /// `https://acme.atlassian.net` (no trailing slash): the site, for browse links.
    pub base: String,
    /// Where REST calls go: the site, or Atlassian's gateway for a service account
    /// (`https://api.atlassian.com/ex/jira/{cloudId}`).
    pub api_base: String,
    pub auth: String,
    /// The connection whose health calls record (`integration_connections.id`).
    pub connection: Option<String>,
}

/// Normalise what an admin typed as the host: `acme.atlassian.net`, a full URL, or a Server
/// address with a context path. An `http://` address is kept as typed (a test double, or a
/// Server on the local network allowed by the operator).
pub fn base_url(host: &str) -> Result<String, String> {
    let h = host.trim().trim_end_matches('/');
    if h.is_empty() {
        return Err("enter the Jira host, such as acme.atlassian.net".into());
    }
    let url = if h.starts_with("https://") || h.starts_with("http://") { h.to_string() } else { format!("https://{h}") };
    let parsed = reqwest::Url::parse(&url).map_err(|_| "that is not a Jira host".to_string())?;
    if parsed.host_str().is_none_or(str::is_empty) || parsed.query().is_some() {
        return Err("that is not a Jira host".into());
    }
    Ok(url)
}

impl Jira {
    /// Cloud with `email` + `token` (Basic), a service account's `token` (Bearer), or Server with
    /// a personal access `token` (Bearer).
    pub fn new(kind: Kind, base: &str, email: Option<&str>, token: &str, service_account: bool, connection: Option<String>) -> Result<Jira, String> {
        let token = token.trim();
        if token.is_empty() {
            return Err("enter the API token".into());
        }
        let auth = match (kind, email.map(str::trim).filter(|e| !e.is_empty()), service_account) {
            (Kind::Cloud, Some(e), false) => format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{e}:{token}"))),
            (Kind::Cloud, None, false) => return Err("enter the email of the Atlassian account the token belongs to".into()),
            _ => format!("Bearer {token}"),
        };
        let base = base.trim_end_matches('/').to_string();
        Ok(Jira { kind, api_base: base.clone(), base, auth, connection })
    }

    /// Whether these are an account's Basic credentials (email and API token).
    pub fn is_basic(&self) -> bool {
        self.auth.starts_with("Basic ")
    }

    pub fn api(&self, path: &str) -> String {
        format!("{}{path}", self.kind.api())
    }

    /// Rich text as this site writes it: ADF on Cloud, wiki markup on Server.
    pub fn rich(&self, markdown: &str) -> Json {
        match self.kind {
            Kind::Cloud => super::adf::markdown_to_adf(markdown),
            Kind::Server => json!(super::adf::markdown_to_wiki(markdown)),
        }
    }

    /// Rich text as Markdown, from either format.
    pub fn markdown(&self, v: &Json) -> String {
        match v {
            Json::Null => String::new(),
            Json::String(s) => crate::imports::jira::wiki_to_markdown(s),
            _ => super::adf::adf_to_markdown(v),
        }
    }
}

/// What a failure says: the status, nothing Jira wrote.
pub fn reason(e: &crate::outbound::OutboundError) -> String {
    match e.status {
        Some(401) => "Jira refused the credentials (HTTP 401): connect again in Settings › Integrations › Jira".into(),
        Some(403) => "Jira refused permission (HTTP 403): check that the connected account can browse, create and edit issues in this space".into(),
        Some(404) => "Jira has no such item, or the account can't see it (HTTP 404)".into(),
        Some(400) => "Jira refused the change (HTTP 400): a required field or a workflow rule may be missing".into(),
        Some(429) => "Jira is limiting requests (HTTP 429): Tangent will try again".into(),
        Some(s) if (300..400).contains(&s) => format!("Jira answered with a redirect (HTTP {s}), which Tangent doesn't follow: check the host"),
        Some(s) => format!("Jira answered HTTP {s}"),
        None => "Jira could not be reached".into(),
    }
}

/// Basic credentials (an account's email and API token) never go over plain `http://`, except to
/// a loopback or private address the operator allowed (`TANGENT_ALLOW_PRIVATE_OUTBOUND=1`, a test
/// double or a server on the local network).
pub fn check_transport(store: &Store, j: &Jira) -> Result<(), String> {
    if !j.is_basic() || !j.api_base.to_ascii_lowercase().starts_with("http://") {
        return Ok(());
    }
    let host = reqwest::Url::parse(&j.api_base).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    let host = host.trim_matches(['[', ']']);
    let private = host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| !crate::outbound::public_ip(ip));
    if private && store.allow_private_outbound() {
        Ok(())
    } else {
        Err("use an https:// address: Tangent doesn't send an account's API token over plain http".into())
    }
}

/// One call. `Ok(Json::Null)` for an empty answer (204).
pub async fn call(store: &Store, j: &Jira, method: Method, path: &str, body: Option<Json>) -> Result<Json, String> {
    check_transport(store, j)?;
    let url = format!("{}{path}", j.api_base);
    let (host, addr) = crate::outbound::guard(store, &url).await.map_err(|e| format!("Jira can't be called at that address: {e}"))?;
    let http = crate::outbound::pinned_client(&host, addr, Duration::from_secs(20));
    let res = crate::outbound::send(store, j.connection.as_deref(), &[Duration::from_millis(200), Duration::from_secs(1)], || {
        let mut b = http.request(method.clone(), &url).header("Authorization", &j.auth).header("Accept", "application/json");
        if let Some(v) = &body {
            b = b.header("Content-Type", "application/json").body(v.to_string());
        }
        b
    })
    .await
    .map_err(|e| reason(&e))?;
    let text = res.text().await.unwrap_or_default();
    if text.trim().is_empty() {
        return Ok(Json::Null);
    }
    serde_json::from_str(&text).map_err(|_| "Jira's answer was not the JSON Tangent expects".to_string())
}

pub async fn get(store: &Store, j: &Jira, path: &str) -> Result<Json, String> {
    call(store, j, Method::GET, path, None).await
}

/// The id Jira uses for a person in fields it reads and writes: the `accountId` on Cloud; the
/// username (`name`) on Server and Data Center, whose `{"name": …}` writes take it. A Server
/// `key` (`JIRAUSER10100` on 8.x) differs from the username, so it is only a last resort.
pub fn person_id(kind: Kind, v: &Json) -> Option<String> {
    let found = match kind {
        Kind::Cloud => v["accountId"].as_str(),
        Kind::Server => v["name"].as_str().or(v["key"].as_str()),
    };
    found.filter(|s| !s.is_empty()).map(str::to_string)
}

/// `myself`: (account id, display name), the id as [`person_id`] reads it.
pub async fn myself(store: &Store, j: &Jira) -> Result<(String, String), String> {
    let me = get(store, j, &j.api("/myself")).await?;
    let id = person_id(j.kind, &me).ok_or("Jira answered without an account")?;
    let id = id.as_str();
    let name = me["displayName"].as_str().unwrap_or(id);
    Ok((id.to_string(), name.to_string()))
}

/// A Cloud site's id, which Atlassian's gateway addresses it by: `GET <site>/_edge/tenant_info`
/// (public, no credentials).
pub async fn cloud_id(store: &Store, base: &str) -> Result<String, String> {
    let url = format!("{}/_edge/tenant_info", base.trim_end_matches('/'));
    let (host, addr) = crate::outbound::guard(store, &url).await.map_err(|e| format!("Jira can't be called at that address: {e}"))?;
    let http = crate::outbound::pinned_client(&host, addr, Duration::from_secs(20));
    let res = crate::outbound::send(store, None, &[Duration::from_millis(200)], || http.get(&url).header("Accept", "application/json")).await.map_err(|e| reason(&e))?;
    let v: Json = serde_json::from_str(&res.text().await.unwrap_or_default()).map_err(|_| "the site's tenant info was not the JSON Tangent expects".to_string())?;
    v["cloudId"].as_str().filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).map(str::to_string).ok_or_else(|| "the site has no cloud id: is it a Jira Cloud site?".into())
}

/// Spaces and field metadata (INT-40): every space the account can browse with its issue types
/// and their statuses, the priorities, and the fields.
pub async fn metadata(store: &Store, j: &Jira) -> Result<Json, String> {
    let mut spaces = vec![];
    let mut start = 0;
    loop {
        let page = get(store, j, &j.api(&format!("/project/search?startAt={start}&maxResults=50"))).await?;
        let values = page["values"].as_array().cloned().unwrap_or_default();
        let n = values.len();
        for p in values {
            let key = p["key"].as_str().unwrap_or_default().to_string();
            if key.is_empty() {
                continue;
            }
            let statuses = get(store, j, &j.api(&format!("/project/{key}/statuses"))).await.unwrap_or(Json::Null);
            let types: Vec<Json> = statuses
                .as_array()
                .into_iter()
                .flatten()
                .map(|t| {
                    json!({
                        "id": t["id"], "name": t["name"], "subtask": t["subtask"].as_bool().unwrap_or(false),
                        "statuses": t["statuses"].as_array().into_iter().flatten().map(|s| json!({"id": s["id"], "name": s["name"], "category": s["statusCategory"]["key"]})).collect::<Vec<_>>(),
                    })
                })
                .collect();
            spaces.push(json!({ "id": p["id"], "key": key, "name": p["name"], "issue_types": types }));
        }
        if n == 0 || page["isLast"].as_bool().unwrap_or(true) || spaces.len() > 2000 {
            break;
        }
        start += n;
    }
    let priorities: Vec<Json> = get(store, j, &j.api("/priority")).await?.as_array().into_iter().flatten().map(|p| json!({"id": p["id"], "name": p["name"]})).collect();
    let fields: Vec<Json> = get(store, j, &j.api("/field")).await?.as_array().into_iter().flatten().map(|f| json!({"id": f["id"], "name": f["name"], "custom": f["custom"]})).collect();
    Ok(json!({ "spaces": spaces, "priorities": priorities, "fields": fields }))
}

/// Register the webhook Tangent receives on, with the JQL filter when one is set. Returns
/// Jira's id for it.
pub async fn register_webhook(store: &Store, j: &Jira, url: &str, secret: &str, jql: Option<&str>) -> Result<String, String> {
    let mut body = json!({
        "name": "Tangent sync",
        "url": url,
        "events": ["jira:issue_created", "jira:issue_updated", "comment_created", "comment_updated"],
        "excludeBody": false,
        "secret": secret,
    });
    if let Some(q) = jql.filter(|q| !q.trim().is_empty()) {
        body["filters"] = json!({ "issue-related-events-section": q });
    }
    let res = call(store, j, Method::POST, "/rest/webhooks/1.0/webhook", Some(body)).await?;
    let id = res["self"].as_str().and_then(|s| s.rsplit('/').next()).map(str::to_string).or_else(|| res["id"].as_str().map(str::to_string)).or_else(|| res["id"].as_i64().map(|n| n.to_string()));
    id.ok_or_else(|| "Jira answered without a webhook id".into())
}

/// Change the webhook's JQL filter (INT-38).
pub async fn set_webhook_filter(store: &Store, j: &Jira, webhook_id: &str, url: &str, secret: Option<&str>, jql: Option<&str>) -> Result<(), String> {
    let mut body = json!({
        "name": "Tangent sync",
        "url": url,
        "events": ["jira:issue_created", "jira:issue_updated", "comment_created", "comment_updated"],
        "filters": { "issue-related-events-section": jql.unwrap_or_default() },
    });
    if let Some(s) = secret {
        body["secret"] = json!(s);
    }
    call(store, j, Method::PUT, &format!("/rest/webhooks/1.0/webhook/{webhook_id}"), Some(body)).await.map(|_| ())
}
