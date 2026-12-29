//! Client replays for the MCP and AI-client directory rows (`mcp_editors.rs`, `mcp_agents.rs`).
//!
//! An [`McpProfile`] is what one MCP client puts on the wire when a person points it at
//! Tangent's `/mcp` with a bearer header: its `clientInfo`, the `protocolVersion` it asks for,
//! its capabilities, its HTTP headers and whether its transport opens the optional standalone
//! event stream (`GET /mcp`) after the handshake. [`McpSession::connect`] replays that client's
//! handshake (`initialize`, `notifications/initialized`, the optional stream, `tools/list`, and
//! the `prompts/list` / `resources/list` calls some clients make), checking every answer the way
//! that client's SDK would; the scenario then plays the client's typical calls.
//!
//! [`oauth_user`] / [`oauth_install`] get tokens as a GraphQL client that signs in with OAuth
//! (a person's grant, or an admin's app-actor install), keeping the refresh token and the app's
//! webhook secret so a scenario can refresh, revoke and verify deliveries.
//!
//! Nothing here reaches a vendor. The profiles are written from each product's public setup
//! docs and the SDK it is built on; the server does not branch on any of them.

#![allow(dead_code)]

use crate::kit::*;
use base64::Engine;
use serde_json::{Value, json};
use sha2::Digest;

/// One MCP client as it connects.
#[derive(Clone, Debug)]
pub struct McpProfile {
    /// The product (for messages).
    pub product: &'static str,
    /// The `clientInfo` it sends.
    pub client_info: Value,
    /// The `protocolVersion` it asks for, and the one it must end up with.
    pub asks: &'static str,
    pub expects: &'static str,
    pub capabilities: Value,
    pub user_agent: &'static str,
    /// Its Streamable HTTP transport opens the standalone `GET` stream after the handshake
    /// (TypeScript, Python and Rust SDK clients do; a 405 means "no stream" to all of them).
    pub opens_stream: bool,
    /// It lists prompts and resources after tools, whatever the server advertises.
    pub lists_everything: bool,
    /// How tool names reach the model: the prefix the client puts before each tool name and the
    /// longest qualified name it accepts (model function-name limits).
    pub tool_prefix: &'static str,
    pub max_tool_name: usize,
}

/// A connected MCP session: the negotiated version and the server's tools.
pub struct McpSession {
    pub http: reqwest::Client,
    pub url: String,
    /// The full `Authorization` value (`Bearer …`).
    pub auth: String,
    pub profile: McpProfile,
    pub protocol: String,
    pub init: Value,
    pub tools: Vec<Value>,
    next: i64,
}

impl McpSession {
    /// Replay `p`'s handshake against `base`/mcp with `token` as the bearer header.
    pub async fn connect(base: &str, token: &str, p: McpProfile) -> McpSession {
        let http = reqwest::Client::new();
        let mut s = McpSession { http, url: format!("{base}/mcp"), auth: format!("Bearer {token}"), profile: p.clone(), protocol: String::new(), init: Value::Null, tools: vec![], next: 0 };
        // 1. initialize, with no protocol-version header yet (the version is not agreed).
        let id = s.bump();
        let (status, init) = s.post(json!({"jsonrpc": "2.0", "id": id, "method": "initialize", "params": {"protocolVersion": p.asks, "capabilities": p.capabilities, "clientInfo": p.client_info}})).await;
        assert_eq!(status, 200, "{}: initialize answers 200: {init}", p.product);
        let result = &init["result"];
        assert_eq!(result["protocolVersion"], p.expects, "{}: negotiated version", p.product);
        assert_eq!(result["serverInfo"]["name"], "tangent");
        assert!(result["serverInfo"]["version"].is_string(), "SDKs require serverInfo.version");
        assert!(result["capabilities"]["tools"].is_object(), "{}: tools capability", p.product);
        s.protocol = result["protocolVersion"].as_str().unwrap().to_string();
        s.init = init.clone();
        // 2. notifications/initialized: 202 with no body.
        let res = s.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
        assert_eq!(res.status().as_u16(), 202, "{}: initialized gets 202", p.product);
        assert_eq!(res.text().await.unwrap(), "");
        // 3. The optional standalone stream: 405 tells the transport there is none.
        if p.opens_stream {
            let res = s.http.get(&s.url).header("authorization", &s.auth).header("accept", "text/event-stream").header("mcp-protocol-version", &s.protocol).header("user-agent", p.user_agent).send().await.unwrap();
            assert_eq!(res.status().as_u16(), 405, "{}: no event stream", p.product);
        }
        // 4. tools/list, checked the way the client turns tools into model functions.
        let list = s.rpc("tools/list", json!({})).await;
        s.tools = list["result"]["tools"].as_array().cloned().unwrap_or_default();
        assert!(s.tools.len() >= 11, "{}: the tools arrive", p.product);
        assert!(list["result"].get("nextCursor").map_or(true, Value::is_null), "one page of tools");
        for t in &s.tools {
            let name = t["name"].as_str().unwrap();
            assert!(!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'), "{}: tool name {name}", p.product);
            assert!(name.chars().next().unwrap().is_ascii_alphabetic(), "function names start with a letter: {name}");
            let qualified = format!("{}{name}", p.tool_prefix);
            assert!(qualified.len() <= p.max_tool_name, "{}: {qualified} is longer than {}", p.product, p.max_tool_name);
            assert!(!t["description"].as_str().unwrap_or_default().is_empty(), "{name} has a description");
            assert_eq!(t["inputSchema"]["type"], "object", "{name} takes an object");
            assert!(t["inputSchema"]["properties"].is_object(), "{name} lists its properties");
        }
        // 5. Clients that list prompts and resources whatever the server advertises get lists,
        //    not errors. Every prompt can be offered as a command.
        if p.lists_everything {
            let r = s.rpc("prompts/list", json!({})).await;
            for q in r["result"]["prompts"].as_array().unwrap_or_else(|| panic!("{}: {r}", p.product)) {
                assert!(q["name"].is_string() && q["description"].is_string() && q["arguments"].is_array(), "{}: {q}", p.product);
            }
            for (method, key) in [("resources/list", "resources"), ("resources/templates/list", "resourceTemplates")] {
                let r = s.rpc(method, json!({})).await;
                assert_eq!(r["result"][key], json!([]), "{}: {method} answers an empty list: {r}", p.product);
            }
        }
        s
    }

    fn bump(&mut self) -> i64 {
        self.next += 1;
        self.next
    }

    /// Send one message (or batch) with this client's headers; the raw response.
    pub async fn send(&self, body: Value) -> reqwest::Response {
        let mut req = self
            .http
            .post(&self.url)
            .header("authorization", &self.auth)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("user-agent", self.profile.user_agent);
        if !self.protocol.is_empty() {
            req = req.header("mcp-protocol-version", &self.protocol);
        }
        req.body(body.to_string()).send().await.unwrap()
    }

    /// `(status, JSON body)` of one message.
    pub async fn post(&self, body: Value) -> (u16, Value) {
        let res = self.send(body).await;
        let status = res.status().as_u16();
        assert!(status != 200 || res.headers()["content-type"].to_str().unwrap().starts_with("application/json"), "plain JSON answers");
        (status, body_json(res).await)
    }

    pub async fn rpc(&mut self, method: &str, params: Value) -> Value {
        let id = self.bump();
        let (status, v) = self.post(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await;
        assert_eq!(status, 200, "{method}: {v}");
        assert_eq!(v["id"], id);
        assert_eq!(v["jsonrpc"], "2.0");
        v
    }

    /// Call a tool that must succeed; its structured content. The text content must carry the
    /// same JSON (clients that ignore `structuredContent` read the text).
    pub async fn call(&mut self, name: &str, args: Value) -> Value {
        assert!(self.tools.iter().any(|t| t["name"] == name), "{}: {name} is not in tools/list", self.profile.product);
        let v = self.rpc("tools/call", json!({"name": name, "arguments": args})).await;
        let r = &v["result"];
        assert_eq!(r["isError"], false, "{name} failed: {v}");
        let text: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
        let structured = r["structuredContent"].clone();
        assert!(structured == text || structured["items"] == text, "text and structured content agree");
        structured
    }

    /// Call a tool that must fail as a tool result (`isError`); the message.
    pub async fn call_err(&mut self, name: &str, args: Value) -> String {
        let v = self.rpc("tools/call", json!({"name": name, "arguments": args})).await;
        assert_eq!(v["result"]["isError"], true, "{name} should fail: {v}");
        v["result"]["content"][0]["text"].as_str().unwrap().to_string()
    }

    pub fn has_tool(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t["name"] == name)
    }
}

/// `items` or a named list from a tool's structured content.
pub fn list_of<'a>(v: &'a Value, key: &str) -> &'a Vec<Value> {
    v.get(key).or(v.get("items")).and_then(Value::as_array).unwrap_or_else(|| panic!("no {key} in {v}"))
}

/// Issues created by the op log's `mcp` client (what the apps receive from an MCP write).
pub fn mcp_ops(s: &Server, entity: &str) -> Vec<String> {
    s.store.ops_since(0, 100_000).unwrap().into_iter().filter(|o| o.client_id.as_deref() == Some("mcp") && o.entity == entity).map(|o| o.id).collect()
}

// ---- OAuth GraphQL clients ---------------------------------------------------------------

/// Tokens from an OAuth sign-in, and the app's registration.
pub struct OAuthTokens {
    pub api: ApiKeyClient,
    pub access: String,
    pub refresh: Option<String>,
    pub client_id: String,
    pub client_secret: String,
    pub webhook_secret: Option<String>,
    pub base: String,
    pub http: reqwest::Client,
}

impl OAuthTokens {
    /// The refresh grant; replaces `api` with the new access token.
    pub async fn refresh(&mut self) {
        let form = [("grant_type", "refresh_token"), ("refresh_token", self.refresh.as_deref().expect("a refresh token")), ("client_id", &self.client_id), ("client_secret", &self.client_secret)];
        let res = self.http.post(format!("{}/oauth/token", self.base)).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(form).unwrap()).send().await.unwrap();
        assert_eq!(res.status(), 200);
        let t = body_json(res).await;
        self.set(&t);
    }

    fn set(&mut self, t: &Value) {
        self.access = t["access_token"].as_str().unwrap().to_string();
        self.refresh = t["refresh_token"].as_str().map(str::to_string).or(self.refresh.take());
        self.api = ApiKeyClient { http: self.http.clone(), url: format!("{}/graphql", self.base), auth: format!("Bearer {}", self.access) };
    }

    /// `POST /oauth/revoke` (the app's disconnect).
    pub async fn revoke(&self) {
        let res = self.http.post(format!("{}/oauth/revoke", self.base)).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string([("token", &self.access)]).unwrap()).send().await.unwrap();
        assert_eq!(res.status(), 200);
    }
}

pub async fn register(s: &Server, name: &str, webhook: Option<&str>) -> Value {
    register_at(s, name, webhook, CALLBACK).await
}

/// `register`, with the app's own callback.
pub async fn register_at(s: &Server, name: &str, webhook: Option<&str>, callback: &str) -> Value {
    let mut body = json!({"name": name, "redirectUris": [callback], "description": format!("{name} (directory scenario)"), "developer": name, "public": true});
    if let Some(u) = webhook {
        body["webhookUrl"] = json!(u);
    }
    let res = s.http.post(format!("{}/api/oauth/apps", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
    assert_eq!(res.status(), 200);
    body_json(res).await
}

pub const CALLBACK: &str = "https://vendor.example/oauth/linear/callback";

pub async fn consent(s: &Server, approver: &str, flow: Vec<(&str, String)>, extra: &[(&str, String)]) -> String {
    let cookie = format!("tangent_oauth={approver}");
    let page = s.http.get(format!("{}/oauth/authorize?{}", s.base, serde_urlencoded::to_string(&flow).unwrap())).header("cookie", &cookie).send().await.unwrap();
    let status = page.status();
    let page = page.text().await.unwrap();
    assert_eq!(status, 200, "the consent page renders: {page}");
    let at = page.find("name=\"csrf\" value=\"").unwrap_or_else(|| panic!("no csrf on {page}")) + 19;
    let csrf = page[at..at + page[at..].find('"').unwrap()].to_string();
    let mut form = flow.clone();
    form.extend([("csrf", csrf), ("decision", "approve".into())]);
    form.extend(extra.iter().cloned());
    let res = s
        .http
        .post(format!("{}/oauth/authorize", s.base))
        .header("cookie", &cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(serde_urlencoded::to_string(&form).unwrap())
        .send()
        .await
        .unwrap();
    assert!(res.status().is_redirection(), "approval redirects back: {}", res.text().await.unwrap_or_default());
    let loc = res.headers()["location"].to_str().unwrap().to_string();
    serde_urlencoded::from_str::<Vec<(String, String)>>(loc.split_once('?').unwrap().1).unwrap().into_iter().find(|(k, _)| k == "code").expect("a code").1
}

pub async fn exchange(s: &Server, form: &[(&str, &str)]) -> Value {
    let res = s.http.post(format!("{}/oauth/token", s.base)).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(form).unwrap()).send().await.unwrap();
    assert_eq!(res.status(), 200);
    body_json(res).await
}

pub fn tokens(s: &Server, reg: &Value, t: &Value) -> OAuthTokens {
    let mut out = OAuthTokens {
        api: s.api_key(),
        access: String::new(),
        refresh: None,
        client_id: reg["clientId"].as_str().unwrap().to_string(),
        client_secret: reg["clientSecret"].as_str().unwrap().to_string(),
        webhook_secret: reg["webhookSecret"].as_str().map(str::to_string),
        base: s.base.clone(),
        http: s.http.clone(),
    };
    out.set(t);
    out
}

/// A person (`approver`: their native token) authorizes app `name` for themselves with `scope`
/// (authorization code + PKCE + the client secret, as a server-side web app does).
pub async fn oauth_user(s: &Server, approver: &str, name: &str, scope: &str) -> OAuthTokens {
    let reg = register(s, name, None).await;
    authorize(s, &reg, approver, scope, CALLBACK, &[]).await
}

/// A person authorizes an already registered app (`reg`, from `register_at`) for themselves,
/// returning to `callback`; `teams` limits the grant at consent (team scoping).
pub async fn authorize(s: &Server, reg: &Value, approver: &str, scope: &str, callback: &str, teams: &[&str]) -> OAuthTokens {
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let verifier = format!("v-{}-{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    let flow = vec![
        ("client_id", cid.clone()),
        ("redirect_uri", callback.to_string()),
        ("response_type", "code".into()),
        ("scope", scope.into()),
        ("state", "vendor-state".into()),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256".into()),
    ];
    // Team scoping is offered for connections to the MCP resource (`mcp_auth::picked_teams`).
    let mut flow = flow;
    let resource = format!("{}/mcp", s.base);
    let mut extra: Vec<(&str, String)> = vec![];
    if !teams.is_empty() {
        flow.push(("resource", resource.clone()));
        extra.push(("team_mode", "some".into()));
        extra.extend(teams.iter().map(|t| ("scope_team", t.to_string())));
    }
    let code = consent(s, approver, flow, &extra).await;
    let mut form = vec![("grant_type", "authorization_code"), ("code", code.as_str()), ("client_id", cid.as_str()), ("client_secret", reg["clientSecret"].as_str().unwrap()), ("redirect_uri", callback), ("code_verifier", verifier.as_str())];
    if !teams.is_empty() {
        form.push(("resource", resource.as_str()));
    }
    let t = exchange(s, &form).await;
    tokens(s, reg, &t)
}

/// Ada (an admin) installs app `name` for the workspace as its own actor (`actor=app`), with a
/// webhook URL when given: the app then gets the workspace webhook signed with its secret.
pub async fn oauth_install(s: &Server, name: &str, scope: &str, webhook: Option<&str>) -> OAuthTokens {
    let reg = register(s, name, webhook).await;
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let flow = vec![("client_id", cid.clone()), ("redirect_uri", CALLBACK.to_string()), ("response_type", "code".into()), ("scope", scope.into()), ("state", "install".into()), ("actor", "app".into())];
    let code = consent(s, &s.token, flow, &[]).await;
    let t = exchange(s, &[("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("client_secret", reg["clientSecret"].as_str().unwrap()), ("redirect_uri", CALLBACK)]).await;
    tokens(s, &reg, &t)
}

/// Make Ada the workspace owner (Server::start creates her without a role).
pub fn make_owner(s: &Server) {
    tangent_server::auth::set_role(&s.store, &s.admin, "owner").unwrap();
}
