//! The directory test-client kit: a Tangent server on a real port, and the clients a directory
//! integration uses to talk to it. Every DIR scenario test builds on these, so each one drives
//! Tangent the way the third-party product would, over HTTP:
//!
//! - [`ApiKeyClient`]: GraphQL with a personal API key sent bare.
//! - [`OAuthApp`]: a registered OAuth app that gets a user token, as a public client with PKCE
//!   or as a confidential client with its secret; then GraphQL with `Bearer`.
//! - [`WebhookReceiver`]: a local HTTP endpoint that verifies `Linear-Signature` (HMAC-SHA256)
//!   and the timestamp on every delivery before a test sees it.
//! - [`McpClient`]: the MCP endpoint over JSON-RPC (initialize, tools/list, tools/call).
//! - [`InboundClient`]: an inbound address (`/api/inbound/<token>`, `/<adapter>`), plus email
//!   intake posts (`/api/inbound-email/<provider>`).
//!
//! No test reaches a real third-party service: vendors are represented by fixtures in
//! `server/tests/fixtures/` and by these clients.

#![allow(dead_code)]

use axum::Router;
use base64::Engine;
use serde_json::{Value, json};
use sha2::Digest;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tangent_server::compat::{self, Config};
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};

pub const EMAIL_DOMAIN: &str = "intake.tangent.test";
pub const EMAIL_SECRET: &str = "intake-secret-123";

pub fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// A response body as JSON (`null` when it is not JSON).
pub async fn body_json(res: reqwest::Response) -> Value {
    serde_json::from_str(&res.text().await.unwrap()).unwrap_or(Value::Null)
}

pub fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("fixture {path}: {e}"))
}

pub fn fixture_json(name: &str) -> Value {
    serde_json::from_slice(&fixture(name)).unwrap()
}

/// A running Tangent server with one workspace: Ada (admin), Sam, team TNG with a Bug label,
/// the webhook dispatcher, file storage in a temp directory and email intake configured.
pub struct Server {
    pub base: String,
    pub store: Arc<Store>,
    pub admin: String,
    pub sam: String,
    pub team: String,
    /// Ada's native token (for `/api/*` endpoints) and personal API key (for GraphQL).
    pub token: String,
    pub key: String,
    pub http: reqwest::Client,
}

impl Server {
    pub async fn start() -> Server {
        Server::start_with(|_| {}).await
    }

    /// A server whose configuration `adjust` changes first (an operator's OAuth app, …).
    pub async fn start_with(adjust: impl FnOnce(&mut Config)) -> Server {
        let store = Store::open_memory().unwrap();
        // Webhook receivers and partner mocks run on loopback: an operator who allows that.
        store.set_allow_private_outbound(true);
        let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
        let sam = store.create_user("Sam Lee", Some("sam@example.com"), "#654321").unwrap();
        let (team, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
        store
            .mutate(
                &admin,
                None,
                &[
                    m("labels", "bug", "create", json!({"team_id": team, "name": "Bug"})),
                    m("labels", "feedback", "create", json!({"team_id": team, "name": "Feedback"})),
                    m("labels", "review", "create", json!({"team_id": team, "name": "Review"})),
                ],
            )
            .unwrap();
        let dir = std::env::temp_dir().join(format!("tangent-directory-{}", uuid::Uuid::new_v4().simple()));
        store.set_files_dir(Some(dir));
        let token = store.create_token(&admin, "native").unwrap();
        let key = compat::create_personal_key(&store, &admin, "directory").unwrap();
        let store = Arc::new(store);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let mut config = Config::new(base.clone());
        config.webhook_retries = vec![Duration::from_millis(50)];
        config.webhook_timeout = Duration::from_secs(2);
        config.inbound_email_domain = Some(EMAIL_DOMAIN.into());
        config.inbound_email_secret = Some(EMAIL_SECRET.into());
        adjust(&mut config);
        compat::webhooks::spawn(store.clone(), Arc::new(config.clone()));
        let app = router_with(store.clone(), config);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Server { base, store, admin, sam, team, token, key, http: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap() }
    }

    pub fn api_key(&self) -> ApiKeyClient {
        ApiKeyClient { http: self.http.clone(), url: format!("{}/graphql", self.base), auth: self.key.clone() }
    }

    pub fn mcp(&self) -> McpClient {
        McpClient { http: self.http.clone(), url: format!("{}/mcp", self.base), token: self.key.clone(), next: 0 }
    }

    /// Write as Ada through the native mutation path (what the Mac and iOS apps do).
    pub fn native(&self, muts: &[Mutation]) {
        self.store.mutate(&self.admin, None, muts).unwrap();
    }

    /// The id of TNG's workflow state of a type (`completed`, `started`, …).
    pub fn state(&self, ty: &str) -> String {
        self.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 ORDER BY position LIMIT 1", [&self.team, ty], |r| r.get(0)).unwrap())
    }

    /// An issue row by identifier (`TNG-1`) or id.
    pub fn issue(&self, r: &str) -> Value {
        self.store.with_conn(|c| tangent_server::lookup::issue(c, r)).unwrap()
    }

    pub fn issue_count(&self) -> i64 {
        self.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issues", [], |r| r.get(0)).unwrap())
    }

    pub fn attachments(&self, issue_id: &str) -> Vec<Value> {
        self.store
            .with_conn(|c| tangent_server::compat::db::plain_rows(c, "SELECT * FROM attachments WHERE issue_id = ?1 ORDER BY created_at", [issue_id]))
            .unwrap()
    }

    pub fn comments(&self, issue_id: &str) -> Vec<String> {
        self.store.with_conn(|c| {
            let mut s = c.prepare("SELECT body FROM comments WHERE issue_id = ?1 ORDER BY created_at").unwrap();
            s.query_map([issue_id], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
        })
    }

    /// Create an inbound address for TNG with the given extra settings (`label`,
    /// `email_alias`, `template`, `signing_secret`).
    pub async fn inbound(&self, extra: Value) -> InboundClient {
        let mut body = json!({"team": "TNG", "label": "directory"});
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            body[k] = v;
        }
        let res = self.http.post(format!("{}/api/inbound-tokens", self.base)).bearer_auth(&self.token).body(body.to_string()).send().await.unwrap();
        assert_eq!(res.status(), 201);
        let created: Value = body_json(res).await;
        InboundClient { http: self.http.clone(), base: self.base.clone(), token: created["token"].as_str().unwrap().to_string(), created }
    }

    /// Post an email to the intake endpoint: `(status, body)`.
    pub async fn email(&self, provider: &str, query: &str, content_type: &str, body: Vec<u8>) -> (u16, Value) {
        let url = format!("{}/api/inbound-email/{provider}{}{query}", self.base, if query.is_empty() { "" } else { "?" });
        let res = self.http.post(url).header("content-type", content_type).body(body).send().await.unwrap();
        let status = res.status().as_u16();
        (status, body_json(res).await)
    }

    /// Register an OAuth app owned by Ada.
    pub async fn oauth_app(&self, name: &str) -> OAuthApp {
        self.oauth_app_with(name, false).await
    }

    /// Register an OAuth app any member may authorize (a public, listed vendor app).
    pub async fn public_oauth_app(&self, name: &str) -> OAuthApp {
        self.oauth_app_with(name, true).await
    }

    async fn oauth_app_with(&self, name: &str, public: bool) -> OAuthApp {
        let redirect = "https://vendor.example/oauth/callback".to_string();
        let res = self
            .http
            .post(format!("{}/oauth/apps", self.base))
            .header("authorization", &self.key)
            .header("content-type", "application/json")
            .body(json!({"name": name, "redirectUris": [redirect], "public": public}).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let reg: Value = body_json(res).await;
        OAuthApp {
            http: self.http.clone(),
            base: self.base.clone(),
            client_id: reg["clientId"].as_str().unwrap().to_string(),
            client_secret: reg["clientSecret"].as_str().unwrap().to_string(),
            redirect,
            approver_key: self.key.clone(),
        }
    }
}

// ---- GraphQL clients ----------------------------------------------------------------------

/// GraphQL as a client sends it. `auth` is the full `Authorization` value.
pub struct ApiKeyClient {
    pub http: reqwest::Client,
    pub url: String,
    pub auth: String,
}

impl ApiKeyClient {
    pub async fn gql(&self, query: &str, variables: Value) -> Value {
        let res = self.http.post(&self.url).header("authorization", &self.auth).header("content-type", "application/json").body(json!({"query": query, "variables": variables}).to_string()).send().await.unwrap();
        body_json(res).await
    }

    /// A query that must succeed; returns `data`.
    pub async fn ok(&self, query: &str, variables: Value) -> Value {
        let body = self.gql(query, variables).await;
        assert!(body.get("errors").is_none(), "{body}");
        body["data"].clone()
    }

    /// `issueCreate`; returns the issue (`id identifier title url dueDate priority`).
    pub async fn create_issue(&self, input: Value) -> Value {
        let d = self
            .ok("mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success issue { id identifier title url dueDate priority description labels { nodes { name } } } } }", json!({"i": input}))
            .await;
        assert_eq!(d["issueCreate"]["success"], true);
        d["issueCreate"]["issue"].clone()
    }

    /// Issues in a team whose title contains `text` (the de-duplication look-up clients do).
    pub async fn find_issues(&self, text: &str) -> Vec<Value> {
        let d = self.ok("query($f: IssueFilter) { issues(filter: $f, first: 50) { nodes { id identifier title dueDate } } }", json!({"f": {"title": {"containsIgnoreCase": text}}})).await;
        d["issues"]["nodes"].as_array().cloned().unwrap_or_default()
    }

    /// Issues matching an `IssueFilter`.
    pub async fn issues(&self, filter: Value) -> Vec<Value> {
        let d = self
            .ok("query($f: IssueFilter) { issues(filter: $f, first: 100) { nodes { id identifier title description dueDate priority state { type } labels { nodes { name } } } } }", json!({"f": filter}))
            .await;
        d["issues"]["nodes"].as_array().cloned().unwrap_or_default()
    }

    /// Create an issue unless one whose description carries `marker` exists (how a sync tool
    /// keeps its own external ids); returns `(issue, created)`.
    pub async fn upsert_by_marker(&self, marker: &str, input: Value) -> (Value, bool) {
        if let Some(found) = self.issues(json!({"description": {"contains": marker}})).await.into_iter().next() {
            return (found, false);
        }
        (self.create_issue(input).await, true)
    }

    /// Create a webhook to `url` for these resource types (all public teams); returns its id
    /// and signing secret.
    pub async fn webhook(&self, url: &str, types: &[&str]) -> (String, String) {
        let d = self
            .ok("mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { success webhook { id secret } } }", json!({"i": {"url": url, "resourceTypes": types, "allPublicTeams": true, "label": "directory"}}))
            .await;
        let w = &d["webhookCreate"]["webhook"];
        (w["id"].as_str().unwrap().to_string(), w["secret"].as_str().unwrap().to_string())
    }
}

pub struct OAuthApp {
    pub http: reqwest::Client,
    pub base: String,
    pub client_id: String,
    pub client_secret: String,
    pub redirect: String,
    /// The user who approves the consent screen (Ada's API key).
    approver_key: String,
}

fn query_param(location: &str, key: &str) -> Option<String> {
    let q = location.split_once('?')?.1;
    serde_urlencoded::from_str::<Vec<(String, String)>>(q).ok()?.into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

impl OAuthApp {
    /// Have another person approve the consent screen (their API key), e.g. a member.
    pub fn approved_by(mut self, key: &str) -> OAuthApp {
        self.approver_key = key.to_string();
        self
    }

    /// Consent: open the authorize page, then approve it as the user. Returns the code.
    async fn consent(&self, scope: &str, challenge: Option<&str>) -> String {
        let mut params = vec![("client_id", self.client_id.clone()), ("redirect_uri", self.redirect.clone()), ("response_type", "code".into()), ("scope", scope.into()), ("state", "st4te".into())];
        if let Some(c) = challenge {
            params.extend([("code_challenge", c.to_string()), ("code_challenge_method", "S256".into())]);
        }
        let page = self.http.get(format!("{}/oauth/authorize?{}", self.base, serde_urlencoded::to_string(&params).unwrap())).send().await.unwrap();
        assert_eq!(page.status(), 200, "the consent page renders");
        params.extend([("token", self.approver_key.clone()), ("decision", "approve".into())]);
        let res = self.http.post(format!("{}/oauth/authorize", self.base)).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(&params).unwrap()).send().await.unwrap();
        assert!(res.status().is_redirection(), "approval redirects back to the app");
        let location = res.headers()["location"].to_str().unwrap().to_string();
        assert!(location.starts_with(&self.redirect));
        assert_eq!(query_param(&location, "state").as_deref(), Some("st4te"));
        query_param(&location, "code").unwrap()
    }

    async fn exchange(&self, form: &[(&str, &str)]) -> Value {
        let res = self.http.post(format!("{}/oauth/token", self.base)).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(form).unwrap()).send().await.unwrap();
        assert_eq!(res.status(), 200);
        body_json(res).await
    }

    /// Public client: authorization code with PKCE (S256), no client secret.
    pub async fn authorize_pkce(&self, scope: &str) -> ApiKeyClient {
        let verifier = format!("verifier-{}-{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
        let code = self.consent(scope, Some(&challenge)).await;
        let t = self.exchange(&[("grant_type", "authorization_code"), ("code", &code), ("client_id", &self.client_id), ("redirect_uri", &self.redirect), ("code_verifier", &verifier)]).await;
        self.client(&t)
    }

    /// Public client with PKCE, returning the raw token response (`access_token`,
    /// `refresh_token`) for tests that refresh or revoke.
    pub async fn authorize_pkce_tokens(&self, scope: &str) -> Value {
        let verifier = format!("verifier-{}-{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
        let code = self.consent(scope, Some(&challenge)).await;
        self.exchange(&[("grant_type", "authorization_code"), ("code", &code), ("client_id", &self.client_id), ("redirect_uri", &self.redirect), ("code_verifier", &verifier)]).await
    }

    /// Refresh a public client's grant; the raw token response.
    pub async fn refresh(&self, refresh_token: &str) -> Value {
        self.exchange(&[("grant_type", "refresh_token"), ("refresh_token", refresh_token), ("client_id", &self.client_id)]).await
    }

    /// Confidential client: authorization code with the client secret.
    pub async fn authorize_confidential(&self, scope: &str) -> ApiKeyClient {
        let code = self.consent(scope, None).await;
        let t = self
            .exchange(&[("grant_type", "authorization_code"), ("code", &code), ("client_id", &self.client_id), ("client_secret", &self.client_secret), ("redirect_uri", &self.redirect)])
            .await;
        self.client(&t)
    }

    fn client(&self, tokens: &Value) -> ApiKeyClient {
        ApiKeyClient { http: self.http.clone(), url: format!("{}/graphql", self.base), auth: format!("Bearer {}", tokens["access_token"].as_str().unwrap()) }
    }
}

// ---- webhook receiver ---------------------------------------------------------------------

/// A local webhook endpoint. Deliveries are kept raw; [`WebhookReceiver::verified`] checks the
/// signature and timestamp of each before returning its payload.
#[derive(Clone)]
pub struct WebhookReceiver {
    pub url: String,
    got: Arc<Mutex<Vec<(axum::http::HeaderMap, Vec<u8>)>>>,
}

impl WebhookReceiver {
    pub async fn start() -> WebhookReceiver {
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
        WebhookReceiver { url: format!("http://{addr}/hook"), got }
    }

    /// Wait until at least `n` deliveries arrived, then verify every one with `secret` and
    /// return their payloads in arrival order.
    pub async fn verified(&self, secret: &str, n: usize) -> Vec<Value> {
        for _ in 0..200 {
            if self.got.lock().unwrap().len() >= n {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let got = self.got.lock().unwrap().clone();
        assert!(got.len() >= n, "expected {n} deliveries, got {}", got.len());
        got.iter()
            .map(|(headers, body)| {
                let sig = headers.get("linear-signature").and_then(|v| v.to_str().ok()).expect("every delivery is signed");
                assert_eq!(sig, compat::webhooks::sign(secret, body), "signature verifies");
                let payload: Value = serde_json::from_slice(body).unwrap();
                let age = compat::db::now_ms() - payload["webhookTimestamp"].as_i64().unwrap();
                assert!((0..60_000).contains(&age), "timestamp is fresh");
                assert_eq!(headers["linear-event"].to_str().unwrap(), payload["type"].as_str().unwrap());
                payload
            })
            .collect()
    }

    /// Settle: wait a moment so late deliveries arrive, then return how many came.
    pub async fn settle(&self) -> usize {
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.got.lock().unwrap().len()
    }
}

// ---- MCP ---------------------------------------------------------------------------------

pub struct McpClient {
    pub http: reqwest::Client,
    pub url: String,
    pub token: String,
    next: i64,
}

impl McpClient {
    pub async fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let res = self
            .http
            .post(&self.url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .bearer_auth(&self.token)
            .body(json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = body_json(res).await;
        assert_eq!(v["id"], self.next);
        v
    }

    pub async fn initialize(&mut self) -> Value {
        self.rpc("initialize", json!({"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "directory-kit", "version": "1"}})).await
    }

    /// Call a tool; it must succeed. Returns its structured content.
    pub async fn tool(&mut self, name: &str, args: Value) -> Value {
        let v = self.rpc("tools/call", json!({"name": name, "arguments": args})).await;
        assert_eq!(v["result"]["isError"], false, "{name} failed: {v}");
        v["result"]["structuredContent"].clone()
    }
}

// ---- inbound -----------------------------------------------------------------------------

pub struct InboundClient {
    pub http: reqwest::Client,
    pub base: String,
    pub token: String,
    /// The creation answer (`email_alias`, `email_address`, `url`, …).
    pub created: Value,
}

pub struct Reply {
    pub status: u16,
    pub body: Value,
    pub location: Option<String>,
}

impl InboundClient {
    /// The generic JSON body.
    pub async fn post(&self, body: Value) -> Reply {
        self.send(&format!("{}/api/inbound/{}", self.base, self.token), "application/json", body.to_string().into_bytes(), &[]).await
    }

    /// A vendor adapter delivery.
    pub async fn adapter(&self, adapter: &str, content_type: &str, body: Vec<u8>, headers: &[(&str, String)]) -> Reply {
        self.send(&format!("{}/api/inbound/{}/{adapter}", self.base, self.token), content_type, body, headers).await
    }

    async fn send(&self, url: &str, content_type: &str, body: Vec<u8>, headers: &[(&str, String)]) -> Reply {
        let mut req = self.http.post(url).header("content-type", content_type).body(body);
        for (k, v) in headers {
            req = req.header(*k, v);
        }
        let res = req.send().await.unwrap();
        let status = res.status().as_u16();
        let location = res.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string);
        Reply { status, location, body: body_json(res).await }
    }

    pub fn alias(&self) -> String {
        self.created["email_alias"].as_str().unwrap().to_string()
    }
}

/// A `multipart/form-data` body: `(name, filename, content type, bytes)` per part.
pub fn multipart(parts: &[(&str, Option<&str>, Option<&str>, &[u8])]) -> (String, Vec<u8>) {
    let boundary = "----tangent-directory-boundary";
    let mut out = Vec::new();
    for (name, filename, ct, data) in parts {
        out.extend(format!("--{boundary}\r\n").as_bytes());
        match filename {
            Some(f) => out.extend(format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{f}\"\r\n").as_bytes()),
            None => out.extend(format!("Content-Disposition: form-data; name=\"{name}\"\r\n").as_bytes()),
        }
        if let Some(ct) = ct {
            out.extend(format!("Content-Type: {ct}\r\n").as_bytes());
        }
        out.extend(b"\r\n");
        out.extend(*data);
        out.extend(b"\r\n");
    }
    out.extend(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), out)
}

/// HMAC-SHA256 of `body` with `secret`, as hex and as base64.
pub fn hmac(secret: &str, body: &[u8]) -> (String, String) {
    use hmac::Mac;
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    let bytes = mac.finalize().into_bytes();
    (bytes.iter().map(|b| format!("{b:02x}")).collect(), base64::engine::general_purpose::STANDARD.encode(bytes))
}
