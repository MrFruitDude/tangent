//! The three vendors' REST APIs, as the support connectors use them. Every call goes through
//! the outbound guard and a client pinned to the checked address that follows no redirects
//! (`outbound::guard`, `outbound::pinned_client`), with the shared retry (`outbound::send`). A
//! failure is reported by its HTTP status only, never with what the vendor wrote back.
//!
//! Zendesk (Support API v2, `https://{subdomain}.zendesk.com`, Basic `{email}/token:{api_token}`
//! or a Bearer OAuth token):
//! - `GET /api/v2/users/me.json` (connect), `GET /api/v2/tickets/{id}.json?include=users,organizations`,
//!   `GET /api/v2/tickets/{id}/comments.json?include=users`;
//! - `PUT /api/v2/tickets/{id}.json` with `{"ticket": {"comment": {"body", "public": false}, "status": "open"}}`:
//!   one call adds the internal note and reopens.
//!
//! Intercom (`https://api.intercom.io`, Bearer access token, `Intercom-Version: 2.11`):
//! - `GET /me` (connect: the admin notes are written as, and the app's id for inbox links),
//!   `GET /conversations/{id}`, `GET /contacts/{id}`, `GET /companies/{id}`;
//! - `POST /conversations/{id}/reply` `{"message_type": "note", "type": "admin", "admin_id", "body"}`,
//!   `POST /conversations/{id}/parts` `{"message_type": "open", "admin_id"}`.
//!
//! Front (`https://api2.frontapp.com`, Bearer API token):
//! - `GET /me` (connect), `GET /conversations/{id}`, `GET /conversations/{id}/messages`;
//! - `POST /conversations/{id}/comments` `{"body"}` (the internal note),
//!   `PATCH /conversations/{id}` `{"status": "open"}`,
//!   `POST /conversations/{id}/links` `{"link_external_urls": [url]}` (the issue shows in Front's
//!   links, and follows a duplicate merge);
//! - `GET /teammates/alt:email:{email}`, `GET /teammates/{id}/inboxes`,
//!   `GET /conversations/{id}/inboxes`: whether the sidebar's agent may open the conversation.

use super::Provider;
use crate::Store;
use base64::Engine;
use reqwest::Method;
use serde_json::{Value as Json, json};
use std::time::Duration;

/// A connection's credentials, ready to call with.
#[derive(Clone, Debug)]
pub struct Creds {
    pub provider: Provider,
    /// The connection row (`integration_connections.id`), for health.
    pub connection: Option<String>,
    /// API base without a trailing slash.
    pub base: String,
    /// `Authorization` header value.
    pub auth: String,
    /// Zendesk subdomain, Intercom app id, Front company: what the web links use.
    pub account: String,
    /// Intercom: the admin who writes notes and reopens.
    pub admin_id: Option<String>,
}

impl Creds {
    /// From a connection's stored credentials object.
    pub fn from_json(provider: Provider, connection: Option<String>, c: &Json) -> Result<Creds, String> {
        let s = |k: &str| c[k].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
        let base_or = |default: String| s("api_url").map(|u| u.trim_end_matches('/').to_string()).unwrap_or(default);
        match provider {
            Provider::Zendesk => {
                let sub = s("subdomain").ok_or("`subdomain` is required (the part before .zendesk.com)")?;
                if !sub.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-') {
                    return Err("`subdomain` is the part before .zendesk.com, such as `acme`".into());
                }
                let auth = match (s("oauth_token"), s("email"), s("api_token")) {
                    (Some(t), _, _) => format!("Bearer {t}"),
                    (None, Some(e), Some(t)) => format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{e}/token:{t}"))),
                    _ => return Err("send `email` and `api_token` (Admin Center › Apps and integrations › Zendesk API), or `oauth_token`".into()),
                };
                Ok(Creds { provider, connection, base: base_or(format!("https://{sub}.zendesk.com")), auth, account: sub, admin_id: None })
            }
            Provider::Intercom => {
                let token = s("access_token").ok_or("`access_token` is required (Developer Hub › your app › Authentication)")?;
                Ok(Creds { provider, connection, base: base_or("https://api.intercom.io".into()), auth: format!("Bearer {token}"), account: s("app_id").unwrap_or_default(), admin_id: s("admin_id") })
            }
            Provider::Front => {
                let token = s("api_token").ok_or("`api_token` is required (Settings › Developers › API tokens)")?;
                Ok(Creds { provider, connection, base: base_or("https://api2.frontapp.com".into()), auth: format!("Bearer {token}"), account: s("company").unwrap_or_default(), admin_id: None })
            }
            // OAuth client credentials (`salesforce.rs` asks for the token): `auth` keeps the
            // connected app's id and secret, `account` the instance address the case links use.
            Provider::Salesforce => {
                let instance = s("instance_url").map(|u| u.trim_end_matches('/').to_string()).ok_or("`instance_url` is required (your My Domain address, such as https://acme.my.salesforce.com)")?;
                if !instance.starts_with("https://") && !(instance.starts_with("http://") && s("api_url").is_some()) {
                    return Err("`instance_url` is an https address, such as https://acme.my.salesforce.com".into());
                }
                let id = s("client_id").ok_or("`client_id` is required (Setup › App Manager › your connected app › Consumer Key)")?;
                let secret = s("client_secret").ok_or("`client_secret` is required (the connected app's Consumer Secret)")?;
                Ok(Creds { provider, connection, base: base_or(instance.clone()), auth: format!("{id}\n{secret}"), account: instance, admin_id: None })
            }
        }
    }
}

/// Someone in a conversation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Person {
    pub name: Option<String>,
    pub email: Option<String>,
}

/// The requester's company.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Company {
    pub id: Option<String>,
    pub name: Option<String>,
    pub domain: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Message {
    pub id: String,
    pub author: String,
    pub body: String,
    /// An internal note, which never leaves the support tool.
    pub internal: bool,
    /// Written by the customer rather than a support agent.
    pub from_customer: bool,
    /// (file name, URL).
    pub attachments: Vec<(String, String)>,
}

/// A ticket or conversation as read from the vendor.
#[derive(Clone, Debug, Default)]
pub struct Conversation {
    pub id: String,
    pub url: String,
    pub subject: String,
    pub status: Option<String>,
    pub requester: Person,
    pub company: Company,
    pub messages: Vec<Message>,
    /// Salesforce: the case's properties (number, status, priority, origin, type, reason,
    /// account), kept on the link as `metadata.case` for filters and triage rules.
    pub case: Option<Json>,
    /// Salesforce: the mapped Account values (`salesforce::Mapping`), never stored on the link.
    pub account: Option<Json>,
    /// More link attributes shown beside the requester, company and status.
    pub attributes: Vec<(String, String)>,
}

impl Conversation {
    /// The first message the customer wrote (the ticket text), else the first message.
    pub fn first_customer_message(&self) -> Option<&Message> {
        self.messages.iter().find(|m| m.from_customer && !m.internal).or_else(|| self.messages.iter().find(|m| !m.internal))
    }

    /// The whole conversation as plain text, for a model to read.
    pub fn transcript(&self) -> String {
        let mut out = format!("Subject: {}\n", self.subject);
        if let Some(n) = &self.requester.name {
            out.push_str(&format!("Requester: {n}{}\n", self.requester.email.as_ref().map(|e| format!(" <{e}>")).unwrap_or_default()));
        }
        if let Some(c) = &self.company.name {
            out.push_str(&format!("Company: {c}\n"));
        }
        for m in &self.messages {
            let who = if m.internal { "internal note" } else if m.from_customer { "customer" } else { "support" };
            out.push_str(&format!("\n[{} ({who})]\n{}\n", m.author, m.body.trim()));
            for (name, url) in &m.attachments {
                out.push_str(&format!("Attachment: {name} {url}\n"));
            }
        }
        out
    }
}

/// What a failure says: the vendor and the status, nothing the vendor wrote.
pub fn reason(p: Provider, e: &crate::outbound::OutboundError) -> String {
    let name = p.name();
    match e.status {
        Some(401 | 403) => format!("{name} refused the credentials (HTTP {}): connect again in Settings › Integrations", e.status.unwrap_or(401)),
        Some(404) => format!("{name} has no such {} (HTTP 404)", p.noun()),
        Some(429) => format!("{name} is limiting requests (HTTP 429): try again later"),
        Some(s) if (300..400).contains(&s) => format!("{name} answered with a redirect (HTTP {s}), which Tangent doesn't follow: check the address"),
        Some(s) => format!("{name} answered HTTP {s}"),
        None => format!("{name} could not be reached"),
    }
}

pub(super) async fn call(store: &Store, creds: &Creds, method: Method, path: &str, body: Option<Json>) -> Result<Json, String> {
    let p = creds.provider;
    let url = format!("{}{path}", creds.base);
    let (host, addr) = crate::outbound::guard(store, &url).await.map_err(|e| format!("{} can't be called at that address: {e}", p.name()))?;
    let http = crate::outbound::pinned_client(&host, addr, Duration::from_secs(20));
    let res = crate::outbound::send(store, creds.connection.as_deref(), &[Duration::from_millis(200), Duration::from_secs(1)], || {
        let mut b = http.request(method.clone(), &url).header("Authorization", &creds.auth).header("Accept", "application/json");
        if p == Provider::Intercom {
            b = b.header("Intercom-Version", "2.11");
        }
        if let Some(j) = &body {
            b = b.header("Content-Type", "application/json").body(j.to_string());
        }
        b
    })
    .await
    .map_err(|e| reason(p, &e))?;
    let text = res.text().await.unwrap_or_default();
    if text.trim().is_empty() {
        return Ok(Json::Null);
    }
    serde_json::from_str(&text).map_err(|_| format!("{}'s answer was not the JSON Tangent expects", p.name()))
}

fn st(v: &Json) -> Option<String> {
    match v {
        Json::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Json::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Strip HTML tags and decode the common entities (Intercom and Front bodies are HTML).
pub fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut tag = String::new();
    for ch in html.chars() {
        match ch {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' if in_tag => {
                in_tag = false;
                let t = tag.trim_start_matches('/').split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
                if matches!(t.as_str(), "p" | "br" | "div" | "li") && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            _ if in_tag => tag.push(ch),
            _ => out.push(ch),
        }
    }
    let out = out.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&");
    out.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_string()
}

fn domain_of(website_or_email: &str) -> Option<String> {
    crate::customers::normalize_domain(website_or_email)
}

/// Check credentials: who they are, as a label for the connection. Intercom also answers the
/// admin id and app id the connector needs (written back into the credentials).
pub async fn verify(store: &Store, creds: &Creds) -> Result<(String, Json), String> {
    match creds.provider {
        Provider::Zendesk => {
            let me = call(store, creds, Method::GET, "/api/v2/users/me.json", None).await?;
            // An anonymous answer means the credentials did not sign anyone in.
            if me["user"]["id"].is_null() || me["user"]["email"].as_str().is_some_and(|e| e.contains("invalid")) {
                return Err("Zendesk did not sign that user in: check the email and API token".into());
            }
            Ok((format!("{}.zendesk.com", creds.account), json!({})))
        }
        Provider::Intercom => {
            let me = call(store, creds, Method::GET, "/me", None).await?;
            let admin = st(&me["id"]).ok_or("Intercom answered without an admin")?;
            let app = st(&me["app"]["id_code"]).unwrap_or_default();
            let name = st(&me["app"]["name"]).unwrap_or_else(|| "Intercom workspace".into());
            Ok((name, json!({"admin_id": admin, "app_id": app})))
        }
        Provider::Front => {
            let me = call(store, creds, Method::GET, "/me", None).await?;
            let name = st(&me["name"]).unwrap_or_else(|| "Front".into());
            Ok((name.clone(), json!({"company": name})))
        }
        Provider::Salesforce => super::salesforce::verify(store, creds).await,
    }
}

/// Read a ticket or conversation, with its requester, company and messages.
pub async fn fetch(store: &Store, creds: &Creds, id: &str) -> Result<Conversation, String> {
    let id = id.trim();
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(format!("that is not a {} id", creds.provider.noun()));
    }
    match creds.provider {
        Provider::Zendesk => zendesk_fetch(store, creds, id).await,
        Provider::Intercom => intercom_fetch(store, creds, id).await,
        Provider::Front => front_fetch(store, creds, id).await,
        Provider::Salesforce => super::salesforce::fetch(store, creds, id).await,
    }
}

async fn zendesk_fetch(store: &Store, creds: &Creds, id: &str) -> Result<Conversation, String> {
    let t = call(store, creds, Method::GET, &format!("/api/v2/tickets/{id}.json?include=users,organizations"), None).await?;
    let c = call(store, creds, Method::GET, &format!("/api/v2/tickets/{id}/comments.json?include=users"), None).await?;
    let ticket = &t["ticket"];
    let mut users: Vec<&Json> = t["users"].as_array().into_iter().flatten().collect();
    users.extend(c["users"].as_array().into_iter().flatten());
    let user = |uid: &Json| users.iter().find(|u| u["id"] == *uid && !uid.is_null()).copied();
    let requester_id = &ticket["requester_id"];
    let requester = user(requester_id).map(|u| Person { name: st(&u["name"]), email: st(&u["email"]) }).unwrap_or_default();
    let org = t["organizations"].as_array().into_iter().flatten().find(|o| o["id"] == ticket["organization_id"] && !o["id"].is_null());
    let company = org
        .map(|o| Company { id: st(&o["id"]), name: st(&o["name"]), domain: o["domain_names"].as_array().and_then(|d| d.first()).and_then(Json::as_str).and_then(domain_of) })
        .unwrap_or_default();
    let messages = c["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| Message {
            id: st(&m["id"]).unwrap_or_default(),
            author: user(&m["author_id"]).and_then(|u| st(&u["name"])).unwrap_or_else(|| "Someone".into()),
            body: st(&m["plain_body"]).or_else(|| st(&m["body"])).unwrap_or_default(),
            internal: m["public"] == json!(false),
            from_customer: m["author_id"] == *requester_id,
            attachments: m["attachments"].as_array().into_iter().flatten().filter_map(|a| Some((st(&a["file_name"])?, st(&a["content_url"])?))).collect(),
        })
        .collect();
    Ok(Conversation {
        id: id.to_string(),
        url: format!("https://{}.zendesk.com/agent/tickets/{id}", creds.account),
        subject: st(&ticket["subject"]).unwrap_or_else(|| format!("Ticket #{id}")),
        status: st(&ticket["status"]),
        requester,
        company,
        messages,
        ..Default::default()
    })
}

fn intercom_customer(author: &Json) -> bool {
    matches!(author["type"].as_str(), Some("user" | "lead" | "contact"))
}

async fn intercom_fetch(store: &Store, creds: &Creds, id: &str) -> Result<Conversation, String> {
    let c = call(store, creds, Method::GET, &format!("/conversations/{id}"), None).await?;
    let src = &c["source"];
    let attachments = |v: &Json| -> Vec<(String, String)> { v["attachments"].as_array().into_iter().flatten().filter_map(|a| Some((st(&a["name"])?, st(&a["url"])?))).collect() };
    let mut messages = vec![Message {
        id: st(&src["id"]).unwrap_or_else(|| "source".into()),
        author: st(&src["author"]["name"]).unwrap_or_else(|| "Customer".into()),
        body: plain(src["body"].as_str().unwrap_or_default()),
        internal: false,
        from_customer: intercom_customer(&src["author"]),
        attachments: attachments(src),
    }];
    for part in c["conversation_parts"]["conversation_parts"].as_array().into_iter().flatten() {
        let kind = part["part_type"].as_str().unwrap_or_default();
        let body = plain(part["body"].as_str().unwrap_or_default());
        if !matches!(kind, "comment" | "note" | "assignment") || (body.is_empty() && attachments(part).is_empty()) {
            continue;
        }
        messages.push(Message {
            id: st(&part["id"]).unwrap_or_default(),
            author: st(&part["author"]["name"]).unwrap_or_else(|| "Someone".into()),
            body,
            internal: kind == "note",
            from_customer: intercom_customer(&part["author"]),
            attachments: attachments(part),
        });
    }
    let mut requester = Person { name: st(&src["author"]["name"]), email: st(&src["author"]["email"]) };
    let mut company = Company::default();
    if let Some(contact) = c["contacts"]["contacts"].as_array().and_then(|l| l.first()).and_then(|x| st(&x["id"])) {
        if let Ok(ct) = call(store, creds, Method::GET, &format!("/contacts/{contact}"), None).await {
            requester = Person { name: st(&ct["name"]).or(requester.name), email: st(&ct["email"]).or(requester.email) };
            if let Some(cid) = ct["companies"]["data"].as_array().and_then(|l| l.first()).and_then(|x| st(&x["id"]))
                && let Ok(co) = call(store, creds, Method::GET, &format!("/companies/{cid}"), None).await
            {
                company = Company { id: st(&co["company_id"]).or(st(&co["id"])), name: st(&co["name"]), domain: st(&co["website"]).and_then(|w| domain_of(&w)) };
            }
        }
    }
    let subject = st(&c["title"]).unwrap_or_else(|| messages[0].body.lines().next().unwrap_or("Conversation").chars().take(80).collect());
    Ok(Conversation {
        id: id.to_string(),
        url: format!("https://app.intercom.com/a/inbox/{}/inbox/conversation/{id}", if creds.account.is_empty() { "_" } else { &creds.account }),
        subject,
        status: st(&c["state"]),
        requester,
        company,
        messages,
        ..Default::default()
    })
}

async fn front_fetch(store: &Store, creds: &Creds, id: &str) -> Result<Conversation, String> {
    let c = call(store, creds, Method::GET, &format!("/conversations/{id}"), None).await?;
    let ms = call(store, creds, Method::GET, &format!("/conversations/{id}/messages"), None).await?;
    let requester = Person { name: st(&c["recipient"]["name"]), email: st(&c["recipient"]["handle"]).filter(|h| h.contains('@')) };
    let company = Company { id: None, name: None, domain: requester.email.as_deref().and_then(domain_of) };
    let mut messages: Vec<Message> = ms["_results"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let from = m["recipients"].as_array().into_iter().flatten().find(|r| r["role"] == "from");
            let author = st(&m["author"]["first_name"])
                .map(|f| format!("{f} {}", m["author"]["last_name"].as_str().unwrap_or_default()).trim().to_string())
                .or_else(|| from.and_then(|r| st(&r["name"]).or_else(|| st(&r["handle"]))))
                .unwrap_or_else(|| "Someone".into());
            Message {
                id: st(&m["id"]).unwrap_or_default(),
                author,
                body: st(&m["text"]).unwrap_or_else(|| plain(m["body"].as_str().unwrap_or_default())),
                internal: false,
                from_customer: m["is_inbound"] == json!(true),
                attachments: m["attachments"].as_array().into_iter().flatten().filter_map(|a| Some((st(&a["filename"])?, st(&a["url"])?))).collect(),
            }
        })
        .collect();
    // Front lists messages newest first.
    messages.reverse();
    Ok(Conversation {
        id: id.to_string(),
        url: format!("https://app.frontapp.com/open/{id}"),
        subject: st(&c["subject"]).unwrap_or_else(|| "Front conversation".into()),
        status: st(&c["status"]),
        requester,
        company,
        messages,
        ..Default::default()
    })
}

/// Post an internal note and/or reopen the ticket or conversation.
pub async fn act(store: &Store, creds: &Creds, id: &str, note: Option<&str>, reopen: bool) -> Result<(), String> {
    if note.is_none() && !reopen {
        return Ok(());
    }
    match creds.provider {
        Provider::Zendesk => {
            let mut ticket = serde_json::Map::new();
            if let Some(n) = note {
                ticket.insert("comment".into(), json!({"body": n, "public": false}));
            }
            if reopen {
                ticket.insert("status".into(), json!("open"));
            }
            call(store, creds, Method::PUT, &format!("/api/v2/tickets/{id}.json"), Some(json!({ "ticket": ticket }))).await.map(|_| ())
        }
        Provider::Intercom => {
            let admin = creds.admin_id.clone().ok_or("the Intercom connection has no admin; connect again")?;
            if let Some(n) = note {
                call(store, creds, Method::POST, &format!("/conversations/{id}/reply"), Some(json!({"message_type": "note", "type": "admin", "admin_id": admin, "body": n}))).await?;
            }
            if reopen {
                call(store, creds, Method::POST, &format!("/conversations/{id}/parts"), Some(json!({"message_type": "open", "admin_id": admin}))).await?;
            }
            Ok(())
        }
        Provider::Front => {
            if let Some(n) = note {
                call(store, creds, Method::POST, &format!("/conversations/{id}/comments"), Some(json!({ "body": n }))).await?;
            }
            if reopen {
                call(store, creds, Method::PATCH, &format!("/conversations/{id}"), Some(json!({"status": "open"}))).await?;
            }
            Ok(())
        }
        Provider::Salesforce => super::salesforce::act(store, creds, id, note, reopen).await,
    }
}

/// Front only: whether `email` is a Front teammate who can open conversation `id`, which is to
/// say one of the conversation's inboxes is among the teammate's
/// (`GET /teammates/alt:email:{email}`, `GET /teammates/{id}/inboxes`,
/// `GET /conversations/{id}/inboxes`). Front's plugin SDK gives the sidebar no signed context,
/// so this is how a Front ticket call proves the person may read that conversation anyway.
/// Nothing about the conversation itself is read before the answer is yes.
pub async fn front_teammate_sees(store: &Store, creds: &Creds, email: &str, id: &str) -> Result<bool, String> {
    if creds.provider != Provider::Front || email.trim().is_empty() || !email.contains('@') {
        return Ok(false);
    }
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Ok(false);
    }
    let email = email.trim().to_ascii_lowercase();
    // A teammate's inboxes and a conversation's inboxes are kept for a minute (`FRONT_TTL_MS`):
    // every sidebar load checks them, and they rarely change. A 404 (no such teammate or
    // conversation) is kept as no inboxes; errors are not kept.
    let mine = match front_cached(store, creds, &format!("teammate:{email}")) {
        Some(m) => m,
        None => {
            let alias: String = email.bytes().map(|b| if b.is_ascii_alphanumeric() || b"@.-_+".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
            let found = match call(store, creds, Method::GET, &format!("/teammates/alt:email:{alias}"), None).await {
                Ok(t) => st(&t["id"]).filter(|tid| tid.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')),
                // No such teammate.
                Err(e) if e.contains("HTTP 404") => None,
                Err(e) => return Err(e),
            };
            let mine = match found {
                Some(tid) => inbox_ids(&call(store, creds, Method::GET, &format!("/teammates/{tid}/inboxes"), None).await?),
                None => Default::default(),
            };
            front_keep(store, creds, &format!("teammate:{email}"), &mine);
            mine
        }
    };
    if mine.is_empty() {
        return Ok(false);
    }
    let theirs = match front_cached(store, creds, &format!("conversation:{id}")) {
        Some(t) => t,
        None => {
            let theirs = match call(store, creds, Method::GET, &format!("/conversations/{id}/inboxes"), None).await {
                Ok(v) => inbox_ids(&v),
                Err(e) if e.contains("HTTP 404") => Default::default(),
                Err(e) => return Err(e),
            };
            front_keep(store, creds, &format!("conversation:{id}"), &theirs);
            theirs
        }
    };
    Ok(!mine.is_disjoint(&theirs))
}

/// How long Front teammate and conversation inbox lookups are kept.
pub const FRONT_TTL_MS: i64 = 60_000;

type InboxCache = std::collections::HashMap<String, (i64, std::collections::HashSet<String>)>;
static FRONT_CACHE: std::sync::LazyLock<std::sync::Mutex<InboxCache>> = std::sync::LazyLock::new(Default::default);

fn inbox_ids(v: &Json) -> std::collections::HashSet<String> {
    v["_results"].as_array().into_iter().flatten().filter_map(|i| st(&i["id"])).collect()
}

/// Kept per Front account (its API base and token), so two connections never share answers.
fn front_key(creds: &Creds, what: &str) -> String {
    use sha2::Digest;
    let account: String = sha2::Sha256::digest(format!("{}\n{}", creds.base, creds.auth).as_bytes()).iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("{account}|{what}")
}

fn front_cached(store: &Store, creds: &Creds, what: &str) -> Option<std::collections::HashSet<String>> {
    let now = store.now_ms();
    let cache = FRONT_CACHE.lock().ok()?;
    cache.get(&front_key(creds, what)).filter(|(at, _)| now >= *at && now - at < FRONT_TTL_MS).map(|(_, v)| v.clone())
}

fn front_keep(store: &Store, creds: &Creds, what: &str, value: &std::collections::HashSet<String>) {
    let now = store.now_ms();
    if let Ok(mut cache) = FRONT_CACHE.lock() {
        cache.retain(|_, (at, _)| now >= *at && now - *at < FRONT_TTL_MS);
        cache.insert(front_key(creds, what), (now, value.clone()));
    }
}

/// Front only: show the issue in the conversation's links (the others read the link from the
/// sidebar app).
pub async fn add_link(store: &Store, creds: &Creds, id: &str, url: &str) -> Result<(), String> {
    if creds.provider != Provider::Front {
        return Ok(());
    }
    call(store, creds, Method::POST, &format!("/conversations/{id}/links"), Some(json!({ "link_external_urls": [url] }))).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_bodies_become_plain_text() {
        assert_eq!(plain("<p>The export <b>fails</b></p><p>since Monday &amp; today</p>"), "The export fails\nsince Monday & today");
        assert_eq!(plain("one<br>two"), "one\ntwo");
    }

    #[test]
    fn credentials_are_checked_per_vendor() {
        assert!(Creds::from_json(Provider::Zendesk, None, &json!({"subdomain": "acme"})).is_err());
        assert!(Creds::from_json(Provider::Zendesk, None, &json!({"subdomain": "ac/me", "oauth_token": "x"})).is_err());
        let z = Creds::from_json(Provider::Zendesk, None, &json!({"subdomain": "acme", "email": "a@acme.com", "api_token": "t"})).unwrap();
        assert_eq!(z.base, "https://acme.zendesk.com");
        assert_eq!(z.auth, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("a@acme.com/token:t")));
        assert_eq!(Creds::from_json(Provider::Intercom, None, &json!({"access_token": "i"})).unwrap().base, "https://api.intercom.io");
        assert_eq!(Creds::from_json(Provider::Front, None, &json!({"api_token": "f", "api_url": "http://127.0.0.1:9/"})).unwrap().base, "http://127.0.0.1:9");
    }
}
