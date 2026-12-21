//! Kit for the workflow-bot, estimation and two-way-sync scenarios (wave 15, process-bots-sync).
//!
//! These products react to Tangent's webhooks and write back through the GraphQL API. The risk
//! such a product carries is a loop: its own write fires another webhook, which it answers again.
//! So every scenario runs the product's webhook handler in a loop until no new deliveries arrive
//! ([`settle!`] / [`sync_loop!`]) and asserts the loop ends within a few rounds.
//!
//! - [`Inbox`]: a local webhook endpoint. [`Inbox::next`] waits until deliveries stop, checks the
//!   `Linear-Signature` and timestamp of each new one, and returns their payloads.
//! - [`Bot`]: a product's connection: an app installed for the workspace as its own actor (with
//!   the app webhook pointed at its inbox), or a person's OAuth grant plus a REST hook. It knows
//!   its own user id (`viewer`), so it can tell its own writes from people's (`Bot::mine`).
//! - [`External`]: the other product's records (a Jira project, a Coffee board, …) with the
//!   change events that product would send, each naming who made the change.

#![allow(dead_code)]

use crate::kit::*;
use crate::mcp_kit::{OAuthTokens, oauth_install, oauth_user};
use axum::Router;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tangent_server::compat;

/// A webhook endpoint that hands out new deliveries, verified.
pub struct Inbox {
    pub url: String,
    pub secret: String,
    got: Arc<Mutex<Vec<(axum::http::HeaderMap, Vec<u8>)>>>,
    read: usize,
}

impl Inbox {
    pub async fn start() -> Inbox {
        let got: Arc<Mutex<Vec<(axum::http::HeaderMap, Vec<u8>)>>> = Arc::default();
        let g = got.clone();
        let app = Router::new().route(
            "/hook",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let g = g.clone();
                async move {
                    g.lock().unwrap().push((headers, body.to_vec()));
                    axum::http::StatusCode::OK
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Inbox { url: format!("http://{addr}/hook"), secret: String::new(), got, read: 0 }
    }

    /// Deliveries that arrived since the last call, once they stop coming (nothing new for
    /// 400 ms). Each is checked: signed with the secret, fresh timestamp, `Linear-Event` header.
    pub async fn next(&mut self) -> Vec<Value> {
        let mut seen = self.got.lock().unwrap().len();
        let mut quiet = 0;
        while quiet < 16 {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let now = self.got.lock().unwrap().len();
            if now == seen {
                quiet += 1;
            } else {
                seen = now;
                quiet = 0;
            }
        }
        let got = self.got.lock().unwrap().clone();
        let fresh = got[self.read..].to_vec();
        self.read = got.len();
        fresh
            .iter()
            .map(|(headers, body)| {
                let sig = headers.get("linear-signature").and_then(|v| v.to_str().ok()).expect("every delivery is signed");
                assert_eq!(sig, compat::webhooks::sign(&self.secret, body), "signature verifies");
                let payload: Value = serde_json::from_slice(body).unwrap();
                let age = compat::db::now_ms() - payload["webhookTimestamp"].as_i64().unwrap();
                assert!((0..60_000).contains(&age), "timestamp is fresh");
                assert_eq!(headers["linear-event"].to_str().unwrap(), payload["type"].as_str().unwrap());
                payload
            })
            .collect()
    }
}

/// A product connected to Tangent, with its webhook inbox and a count of its writes.
pub struct Bot {
    pub name: String,
    pub api: ApiKeyClient,
    pub tokens: OAuthTokens,
    /// The product's own user id (`viewer.id`): the app actor, or the person who authorized it.
    pub me: String,
    pub inbox: Inbox,
    /// GraphQL mutations the product sent.
    pub writes: usize,
    /// Deliveries it dropped because it caused them itself.
    pub echoes: usize,
}

impl Bot {
    /// An admin installs the product for the workspace as its own actor (`actor=app`); its app
    /// webhook (issues, comments, labels, projects, cycles in all public teams) goes to its inbox.
    pub async fn install(s: &Server, name: &str, scope: &str) -> Bot {
        crate::mcp_kit::make_owner(s);
        let mut inbox = Inbox::start().await;
        let tokens = oauth_install(s, name, scope, Some(&inbox.url)).await;
        inbox.secret = tokens.webhook_secret.clone().expect("the app has a webhook secret");
        Bot::with(name, tokens, inbox).await
    }

    /// A person (`approver`: their native token) authorizes the product for themselves; the
    /// product sets up its own subscription afterwards (`webhookCreate`), giving `inbox.secret`.
    pub async fn authorize(s: &Server, approver: &str, name: &str, scope: &str) -> Bot {
        let inbox = Inbox::start().await;
        let tokens = oauth_user(s, approver, name, scope).await;
        Bot::with(name, tokens, inbox).await
    }

    /// A person (`approver`: their native token) authorizes the product for themselves; it
    /// subscribes a REST hook (`/api/hooks`) for these resource types.
    pub async fn connect(s: &Server, approver: &str, name: &str, scope: &str, types: &[&str]) -> Bot {
        let mut inbox = Inbox::start().await;
        let tokens = oauth_user(s, approver, name, scope).await;
        let res = s
            .http
            .post(format!("{}/api/hooks", s.base))
            .header("authorization", format!("Bearer {}", tokens.access))
            .header("content-type", "application/json")
            .body(json!({"url": inbox.url, "resourceTypes": types, "label": name}).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 201);
        inbox.secret = body_json(res).await["secret"].as_str().unwrap().to_string();
        Bot::with(name, tokens, inbox).await
    }

    async fn with(name: &str, tokens: OAuthTokens, inbox: Inbox) -> Bot {
        let me = tokens.api.ok("{ viewer { id name } }", json!({})).await["viewer"]["id"].as_str().unwrap().to_string();
        Bot { name: name.into(), api: ApiKeyClient { http: tokens.api.http.clone(), url: tokens.api.url.clone(), auth: tokens.api.auth.clone() }, tokens, me, inbox, writes: 0, echoes: 0 }
    }

    /// Whether a delivery was caused by this product's own write (its actor is the product).
    /// Counts it as an echo when it was.
    pub fn mine(&mut self, e: &Value) -> bool {
        let mine = e["actor"]["id"].as_str() == Some(self.me.as_str());
        if mine {
            self.echoes += 1;
        }
        mine
    }

    /// A query or mutation that must succeed; mutations are counted.
    pub async fn ok(&mut self, query: &str, variables: Value) -> Value {
        if query.trim_start().starts_with("mutation") {
            self.writes += 1;
        }
        self.api.ok(query, variables).await
    }

    pub async fn comment(&mut self, issue: &str, body: &str) -> Value {
        let d = self.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success comment { id body user { id } } } }", json!({"i": {"issueId": issue, "body": body}})).await;
        d["commentCreate"]["comment"].clone()
    }

    pub async fn update(&mut self, issue: &str, input: Value) -> Value {
        let d = self
            .ok(
                "mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success issue { id identifier title estimate priority dueDate description assignee { id } state { id name type } labels { nodes { id name } } } } }",
                json!({"id": issue, "i": input}),
            )
            .await;
        assert_eq!(d["issueUpdate"]["success"], true);
        d["issueUpdate"]["issue"].clone()
    }

    pub async fn create(&mut self, input: Value) -> Value {
        let d = self
            .ok("mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success issue { id identifier title url description dueDate priority parent { id } state { type } } } }", json!({"i": input}))
            .await;
        assert_eq!(d["issueCreate"]["success"], true);
        d["issueCreate"]["issue"].clone()
    }

    pub async fn attach(&mut self, issue: &str, url: &str, title: &str, metadata: Value) -> Value {
        let d = self
            .ok("mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id url title subtitle metadata } } }", json!({"i": {"issueId": issue, "url": url, "title": title, "metadata": metadata}}))
            .await;
        assert_eq!(d["attachmentCreate"]["success"], true);
        d["attachmentCreate"]["attachment"].clone()
    }

    /// The issue an external URL is linked to (`attachmentsForURL`), if any.
    pub async fn linked(&mut self, url: &str) -> Option<String> {
        let d = self.ok("query($u: String!) { attachmentsForURL(url: $u) { nodes { issue { id } } } }", json!({"u": url})).await;
        d["attachmentsForURL"]["nodes"].as_array().and_then(|n| n.first()).and_then(|a| a["issue"]["id"].as_str()).map(str::to_string)
    }

    /// One issue with the fields the scenarios read.
    pub async fn issue(&mut self, id: &str) -> Value {
        self.ok(
            "query($id: String!) { issue(id: $id) { id identifier title description estimate priority dueDate url branchName assignee { id email } state { id name type } labels { nodes { id name } } parent { id } children { nodes { id title state { type } } } comments { nodes { id body user { id } } } attachments { nodes { url title subtitle metadata } } } }",
            json!({"id": id}),
        )
        .await["issue"]
            .clone()
    }
}

/// Run a product's webhook handler until deliveries stop. `$body` handles one delivery `$e`
/// and may use the bot. Evaluates to the number of rounds; fails when the loop goes past `$max`
/// rounds (a webhook to write-back loop that does not end).
#[macro_export]
macro_rules! settle {
    ($bot:expr, $max:expr, |$e:ident| $body:block) => {{
        let mut rounds = 0usize;
        loop {
            let events = $bot.inbox.next().await;
            if events.is_empty() {
                break rounds;
            }
            rounds += 1;
            assert!(rounds <= $max, "{}: the webhook to write-back loop did not settle within {} rounds", $bot.name, $max);
            for $e in events {
                $body
            }
        }
    }};
}

/// [`settle!`] for a two-way sync: Tangent's deliveries (`$e`) and the other product's change
/// events (`$x`) are handled until neither side has anything new.
#[macro_export]
macro_rules! sync_loop {
    ($bot:expr, $ext:expr, $max:expr, |$e:ident| $tangent:block, |$x:ident| $external:block) => {{
        let mut rounds = 0usize;
        loop {
            let events = $bot.inbox.next().await;
            let changes = $ext.take_events();
            if events.is_empty() && changes.is_empty() {
                break rounds;
            }
            rounds += 1;
            assert!(rounds <= $max, "{}: the two-way sync did not settle within {} rounds", $bot.name, $max);
            for $e in events {
                $tangent
            }
            for $x in changes {
                $external
            }
        }
    }};
}

// ---- the other product's side -----------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct ExtItem {
    pub id: String,
    pub fields: BTreeMap<String, Value>,
    /// `(author, body)` in order.
    pub comments: Vec<(String, String)>,
}

/// One change event the other product sends (its webhook), naming who made the change.
#[derive(Clone, Debug)]
pub struct ExtEvent {
    pub item: String,
    pub author: String,
    /// `created`, `updated` or `commented`.
    pub kind: &'static str,
    pub field: Option<String>,
    pub value: Value,
}

/// The other product's records. Every change, including the sync bot's own, raises an event,
/// as real products' webhooks do; the bot must skip the ones it caused.
pub struct External {
    pub prefix: &'static str,
    pub base_url: &'static str,
    pub items: BTreeMap<String, ExtItem>,
    events: Vec<ExtEvent>,
    next: usize,
}

impl External {
    pub fn new(prefix: &'static str, base_url: &'static str) -> External {
        External { prefix, base_url, items: BTreeMap::new(), events: vec![], next: 0 }
    }

    pub fn url(&self, id: &str) -> String {
        format!("{}{id}", self.base_url)
    }

    pub fn create(&mut self, author: &str, fields: Value) -> String {
        self.next += 1;
        let id = format!("{}-{}", self.prefix, self.next);
        let fields: BTreeMap<String, Value> = fields.as_object().cloned().unwrap_or_default().into_iter().collect();
        self.items.insert(id.clone(), ExtItem { id: id.clone(), fields: fields.clone(), comments: vec![] });
        self.events.push(ExtEvent { item: id.clone(), author: author.into(), kind: "created", field: None, value: json!(fields) });
        id
    }

    pub fn set(&mut self, author: &str, id: &str, field: &str, value: Value) {
        self.items.get_mut(id).unwrap().fields.insert(field.into(), value.clone());
        self.events.push(ExtEvent { item: id.into(), author: author.into(), kind: "updated", field: Some(field.into()), value });
    }

    pub fn comment(&mut self, author: &str, id: &str, body: &str) {
        self.items.get_mut(id).unwrap().comments.push((author.into(), body.into()));
        self.events.push(ExtEvent { item: id.into(), author: author.into(), kind: "commented", field: None, value: json!(body) });
    }

    pub fn get(&self, id: &str) -> &ExtItem {
        &self.items[id]
    }

    pub fn take_events(&mut self) -> Vec<ExtEvent> {
        std::mem::take(&mut self.events)
    }
}

// ---- small helpers ----------------------------------------------------------------------------

/// A workspace member in TNG with a native token and a personal API key.
pub fn teammate(s: &Server, name: &str, email: &str) -> (String, String, String) {
    let id = s.store.create_user(name, Some(email), "#3366aa").unwrap();
    s.native(&[m("team_members", &format!("tm-{id}"), "create", json!({"team_id": s.team, "user_id": id}))]);
    let token = s.store.create_token(&id, "native").unwrap();
    let key = compat::create_personal_key(&s.store, &id, "bots").unwrap();
    (id, token, key)
}

/// A GraphQL client acting as a person with this personal API key (what the apps' edits look
/// like to a bot: someone else's change).
pub fn person(s: &Server, key: &str) -> ApiKeyClient {
    ApiKeyClient { http: s.http.clone(), url: format!("{}/graphql", s.base), auth: key.to_string() }
}

pub async fn set_state(api: &ApiKeyClient, issue: &str, state: &str) -> Value {
    let d = api.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success issue { id state { id type } } } }", json!({"id": issue, "i": {"stateId": state}})).await;
    d["issueUpdate"]["issue"].clone()
}

pub fn label_id(s: &Server, name: &str) -> String {
    s.store.with_conn(|c| c.query_row("SELECT id FROM labels WHERE name = ?1", [name], |r| r.get(0))).unwrap()
}

pub fn types(events: &[Value]) -> Vec<String> {
    events.iter().map(|e| format!("{}.{}", e["type"].as_str().unwrap(), e["action"].as_str().unwrap())).collect()
}
