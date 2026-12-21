//! Local stand-ins for the outside services external MCP connectors talk to (AI-51 to AI-56,
//! AUTO-23 to AUTO-25, DIR-081, DIR-100, DIR-331, DIR-354). Nothing here reaches a vendor.
//!
//! - [`McpFixture`] is a remote MCP server over streamable HTTP (JSON or event-stream answers,
//!   `Mcp-Session-Id`), with its own OAuth authorization server when it wants one: protected
//!   resource metadata (RFC 9728), authorization server metadata (RFC 8414), dynamic client
//!   registration (RFC 7591) or a fixed client with a secret, an authorize page that signs in
//!   whoever the test names and redirects back with `code`, `state` and `iss`, and a token
//!   endpoint that checks PKCE (S256), the resource and the client, and refreshes. Or it takes a
//!   header (an API key). Tools answer through a closure that sees who called.
//! - [`Model`] is a scripted model speaking the Anthropic Messages shape: a scripted reply made
//!   only of `<tool name="…">{…}</tool>` lines goes back as `tool_use` blocks.

#![allow(dead_code)]

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use serde_json::{Value, json};
use sha2::Digest;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How the fixture wants callers to authenticate.
#[derive(Clone, Debug)]
pub enum FixtureAuth {
    None,
    /// OAuth with discovery and dynamic client registration.
    OAuth,
    /// OAuth with one pre-registered confidential client and no registration endpoint.
    FixedClient { client_id: String, secret: String },
    /// A header with this name must carry one of the keys (key → who).
    Header { name: String, keys: HashMap<String, String> },
}

/// What a tool answers: (tool, arguments, who called) → an MCP `tools/call` result.
pub type Handler = Arc<dyn Fn(&str, &Value, &str) -> Value + Send + Sync>;

#[derive(Default)]
struct Inner {
    /// Who the authorize page signs in next.
    login: Option<String>,
    clients: HashMap<String, (Vec<String>, Option<String>)>,
    codes: HashMap<String, (String, String, String, String)>, // code -> (login, challenge, client, redirect)
    tokens: HashMap<String, (String, i64)>,                    // access -> (login, expires_ms)
    refresh: HashMap<String, String>,                          // refresh -> login
    calls: Vec<(String, Value, String)>,
    sessions: u32,
    registrations: u32,
    token_requests: Vec<Vec<(String, String)>>,
    lists: u32,
    /// Fields that replace the authorization server metadata's (a hostile server).
    metadata: Option<Value>,
}

#[derive(Clone)]
pub struct McpFixture {
    pub base: String,
    /// The MCP endpoint (`<base>/mcp`).
    pub url: String,
    pub name: String,
    inner: Arc<Mutex<Inner>>,
    /// Access token lifetime.
    ttl_ms: Arc<Mutex<i64>>,
}

#[derive(Clone)]
struct St {
    base: String,
    name: String,
    auth: FixtureAuth,
    tools: Arc<Vec<Value>>,
    handler: Handler,
    sse: bool,
    inner: Arc<Mutex<Inner>>,
    ttl_ms: Arc<Mutex<i64>>,
    page: usize,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

impl McpFixture {
    /// Start one: `name` is the server name it reports, `tools` its tool list (as `tools/list`
    /// returns them), `sse` answers requests as event streams.
    pub async fn start(name: &str, auth: FixtureAuth, tools: Vec<Value>, sse: bool, handler: Handler) -> McpFixture {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let inner = Arc::new(Mutex::new(Inner::default()));
        let ttl_ms = Arc::new(Mutex::new(3_600_000));
        if let FixtureAuth::FixedClient { client_id, secret } = &auth {
            inner.lock().unwrap().clients.insert(client_id.clone(), (vec![], Some(secret.clone())));
        }
        let st = St { base: base.clone(), name: name.to_string(), auth, tools: Arc::new(tools), handler, sse, inner: inner.clone(), ttl_ms: ttl_ms.clone(), page: 2 };
        let app = Router::new()
            .route("/mcp", post(mcp))
            .route("/.well-known/oauth-protected-resource/mcp", get(prm))
            .route("/.well-known/oauth-authorization-server", get(asm))
            .route("/register", post(register))
            .route("/authorize", get(authorize))
            .route("/token", post(token))
            .with_state(st);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        McpFixture { url: format!("{base}/mcp"), base, name: name.to_string(), inner, ttl_ms }
    }

    /// The next sign-in on the authorize page is `login`'s.
    pub fn sign_in_as(&self, login: &str) {
        self.inner.lock().unwrap().login = Some(login.to_string());
    }

    pub fn set_token_ttl(&self, ms: i64) {
        *self.ttl_ms.lock().unwrap() = ms;
    }

    /// Every `tools/call`: (tool, arguments, who).
    pub fn calls(&self) -> Vec<(String, Value, String)> {
        self.inner.lock().unwrap().calls.clone()
    }

    pub fn registrations(&self) -> u32 {
        self.inner.lock().unwrap().registrations
    }

    pub fn token_requests(&self) -> Vec<Vec<(String, String)>> {
        self.inner.lock().unwrap().token_requests.clone()
    }

    /// Replace fields of the authorization server metadata, as a hostile server would.
    pub fn set_metadata(&self, fields: Value) {
        self.inner.lock().unwrap().metadata = Some(fields);
    }

    pub fn lists(&self) -> u32 {
        self.inner.lock().unwrap().lists
    }

    /// Expire every access token now (the next call must refresh).
    pub fn expire_tokens(&self) {
        for (_, t) in self.inner.lock().unwrap().tokens.iter_mut() {
            t.1 = 0;
        }
    }
}

/// A plain text tool result.
pub fn text(t: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": t }] })
}

pub fn tool(name: &str, description: &str, props: Value, read_only: bool) -> Value {
    json!({ "name": name, "description": description, "inputSchema": { "type": "object", "properties": props }, "annotations": { "readOnlyHint": read_only } })
}

fn who(st: &St, headers: &HeaderMap) -> Option<String> {
    match &st.auth {
        FixtureAuth::None => Some("anonymous".into()),
        FixtureAuth::Header { name, keys } => headers.get(name.as_str()).and_then(|v| v.to_str().ok()).and_then(|k| keys.get(k).cloned()),
        FixtureAuth::OAuth | FixtureAuth::FixedClient { .. } => {
            let bearer = headers.get("authorization")?.to_str().ok()?.strip_prefix("Bearer ")?.to_string();
            let inner = st.inner.lock().unwrap();
            let (login, exp) = inner.tokens.get(&bearer)?;
            (*exp > now_ms()).then(|| login.clone())
        }
    }
}

async fn mcp(State(st): State<St>, headers: HeaderMap, body: String) -> Response {
    let Some(caller) = who(&st, &headers) else {
        let challenge = format!("Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"", st.base);
        return (StatusCode::UNAUTHORIZED, [("www-authenticate", challenge)], "sign in").into_response();
    };
    assert!(headers.get("accept").and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("application/json") && a.contains("text/event-stream")), "streamable HTTP clients accept both");
    let msg: Value = serde_json::from_str(&body).unwrap();
    let method = msg["method"].as_str().unwrap_or_default().to_string();
    if method != "initialize" {
        assert!(headers.get("mcp-session-id").is_some(), "{method}: the session id goes on every request after initialize");
        assert!(headers.get("mcp-protocol-version").is_some(), "{method}: the protocol version header goes on every request after initialize");
    }
    let Some(id) = msg.get("id").cloned() else { return StatusCode::ACCEPTED.into_response() };
    let result = match method.as_str() {
        "initialize" => {
            st.inner.lock().unwrap().sessions += 1;
            json!({ "protocolVersion": msg["params"]["protocolVersion"], "capabilities": { "tools": {} }, "serverInfo": { "name": st.name.to_lowercase(), "title": st.name, "version": "1.0.0" } })
        }
        "tools/list" => {
            st.inner.lock().unwrap().lists += 1;
            // Two pages, to prove `nextCursor` is followed.
            let start: usize = msg["params"]["cursor"].as_str().and_then(|c| c.parse().ok()).unwrap_or(0);
            let end = (start + st.page).min(st.tools.len());
            let mut r = json!({ "tools": st.tools[start..end] });
            if end < st.tools.len() {
                r["nextCursor"] = json!(end.to_string());
            }
            r
        }
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or_default().to_string();
            let args = msg["params"]["arguments"].clone();
            st.inner.lock().unwrap().calls.push((name.clone(), args.clone(), caller.clone()));
            (st.handler)(&name, &args, &caller)
        }
        _ => return axum::Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "unknown" } })).into_response(),
    };
    let reply = json!({ "jsonrpc": "2.0", "id": id, "result": result });
    let mut res = if st.sse {
        let body = format!("event: message\ndata: {}\n\nevent: message\ndata: {}\n\n", json!({"jsonrpc": "2.0", "method": "notifications/message", "params": {"level": "info", "data": "working"}}), reply);
        ([("content-type", "text/event-stream")], body).into_response()
    } else {
        axum::Json(reply).into_response()
    };
    if method == "initialize" {
        res.headers_mut().insert("mcp-session-id", format!("s-{}", uuid::Uuid::new_v4().simple()).parse().unwrap());
    }
    res
}

async fn prm(State(st): State<St>) -> Response {
    axum::Json(json!({ "resource": format!("{}/mcp", st.base), "authorization_servers": [st.base], "scopes_supported": ["read", "write"], "bearer_methods_supported": ["header"] })).into_response()
}

async fn asm(State(st): State<St>) -> Response {
    let mut v = json!({
        "issuer": st.base, "authorization_endpoint": format!("{}/authorize", st.base), "token_endpoint": format!("{}/token", st.base),
        "response_types_supported": ["code"], "grant_types_supported": ["authorization_code", "refresh_token"], "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_post"], "authorization_response_iss_parameter_supported": true,
    });
    if matches!(st.auth, FixtureAuth::OAuth) {
        v["registration_endpoint"] = json!(format!("{}/register", st.base));
    }
    if let Some(Value::Object(m)) = st.inner.lock().unwrap().metadata.clone() {
        for (k, x) in m {
            v[k] = x;
        }
    }
    axum::Json(v).into_response()
}

async fn register(State(st): State<St>, body: String) -> Response {
    let b: Value = serde_json::from_str(&body).unwrap();
    let id = format!("client-{}", uuid::Uuid::new_v4().simple());
    let redirects: Vec<String> = b["redirect_uris"].as_array().unwrap().iter().map(|r| r.as_str().unwrap().to_string()).collect();
    let mut inner = st.inner.lock().unwrap();
    inner.registrations += 1;
    inner.clients.insert(id.clone(), (redirects.clone(), None));
    (StatusCode::CREATED, axum::Json(json!({ "client_id": id, "redirect_uris": redirects, "token_endpoint_auth_method": "none" }))).into_response()
}

async fn authorize(State(st): State<St>, Query(q): Query<HashMap<String, String>>) -> Response {
    let client = q.get("client_id").cloned().unwrap_or_default();
    let redirect = q.get("redirect_uri").cloned().unwrap_or_default();
    let mut inner = st.inner.lock().unwrap();
    let Some((redirects, _)) = inner.clients.get(&client).cloned() else { return (StatusCode::BAD_REQUEST, "unknown client").into_response() };
    if !redirects.is_empty() && !redirects.contains(&redirect) {
        return (StatusCode::BAD_REQUEST, "redirect_uri not registered").into_response();
    }
    assert_eq!(q.get("code_challenge_method").map(String::as_str), Some("S256"), "PKCE S256");
    assert_eq!(q.get("resource"), Some(&format!("{}/mcp", st.base)), "RFC 8707 resource");
    let login = inner.login.clone().expect("the test names who signs in");
    let code = format!("code-{}", uuid::Uuid::new_v4().simple());
    inner.codes.insert(code.clone(), (login, q["code_challenge"].clone(), client, redirect.clone()));
    let back = format!("{redirect}?{}", serde_urlencoded::to_string([("code", code.as_str()), ("state", q["state"].as_str()), ("iss", st.base.as_str())]).unwrap());
    (StatusCode::FOUND, [("location", back)]).into_response()
}

async fn token(State(st): State<St>, body: String) -> Response {
    let form: Vec<(String, String)> = serde_urlencoded::from_str(&body).unwrap();
    let f: HashMap<String, String> = form.iter().cloned().collect();
    let mut inner = st.inner.lock().unwrap();
    inner.token_requests.push(form.clone());
    let bad = |m: &str| (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": "invalid_grant", "error_description": m }))).into_response();
    let client = f.get("client_id").cloned().unwrap_or_default();
    let Some((_, secret)) = inner.clients.get(&client).cloned() else { return bad("unknown client") };
    if let Some(s) = secret
        && f.get("client_secret") != Some(&s)
    {
        return (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "invalid_client" }))).into_response();
    }
    if f.get("resource") != Some(&format!("{}/mcp", st.base)) {
        return bad("wrong resource");
    }
    let login = match f.get("grant_type").map(String::as_str) {
        Some("authorization_code") => {
            let Some((login, challenge, code_client, redirect)) = inner.codes.remove(f.get("code").map(String::as_str).unwrap_or_default()) else { return bad("unknown code") };
            let verifier = f.get("code_verifier").cloned().unwrap_or_default();
            let want = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
            if want != challenge || code_client != client || f.get("redirect_uri") != Some(&redirect) {
                return bad("PKCE, client or redirect mismatch");
            }
            login
        }
        Some("refresh_token") => match inner.refresh.remove(f.get("refresh_token").map(String::as_str).unwrap_or_default()) {
            Some(l) => l,
            None => return bad("unknown refresh token"),
        },
        _ => return bad("unsupported grant"),
    };
    let access = format!("at-{}", uuid::Uuid::new_v4().simple());
    let refresh = format!("rt-{}", uuid::Uuid::new_v4().simple());
    let ttl = *st.ttl_ms.lock().unwrap();
    inner.tokens.insert(access.clone(), (login.clone(), now_ms() + ttl));
    inner.refresh.insert(refresh.clone(), login);
    axum::Json(json!({ "access_token": access, "token_type": "Bearer", "expires_in": ttl / 1000, "refresh_token": refresh })).into_response()
}

// ---- the person's browser ----------------------------------------------------------------------

/// A browser with its own cookies, doing what a person's browser does with the sign-in page
/// Tangent's app opens.
#[derive(Clone)]
pub struct Browser {
    http: reqwest::Client,
    cookies: Arc<Mutex<Vec<(String, String)>>>,
}

impl Default for Browser {
    fn default() -> Self {
        Browser { http: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap(), cookies: Arc::default() }
    }
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

impl Browser {
    /// GET `url` with this browser's cookies, keeping any it is given. Returns the status, the
    /// `Location` header and the body.
    pub async fn get(&self, url: &str) -> (u16, Option<String>, String) {
        let cookie = self.cookies.lock().unwrap().iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ");
        let mut req = self.http.get(url);
        if !cookie.is_empty() {
            req = req.header("cookie", cookie);
        }
        let res = req.send().await.unwrap();
        for v in res.headers().get_all("set-cookie") {
            let first = v.to_str().unwrap().split(';').next().unwrap().to_string();
            if let Some((k, val)) = first.split_once('=') {
                let mut jar = self.cookies.lock().unwrap();
                jar.retain(|(n, _)| n != k);
                if !val.is_empty() {
                    jar.push((k.to_string(), val.to_string()));
                }
            }
        }
        let status = res.status().as_u16();
        let location = res.headers().get("location").map(|v| v.to_str().unwrap().to_string());
        (status, location, res.text().await.unwrap_or_default())
    }

    /// Open Tangent's sign-in start page: its text and the provider page its Continue link goes to.
    pub async fn open_start(&self, start: &str) -> (String, Option<String>) {
        let (_, _, page) = self.get(start).await;
        let link = page.split("data-continue href=\"").nth(1).and_then(|r| r.split('"').next()).map(unescape);
        (page, link)
    }

    /// The whole sign-in: open the start page, continue to the provider (which signs in whoever
    /// the fixture names), and come back to Tangent. Returns the last page's text.
    pub async fn sign_in(&self, start: &str) -> String {
        let (page, link) = self.open_start(start).await;
        let Some(link) = link else { return page };
        let (_, back, _) = self.get(&link).await;
        let back = back.expect("the provider sends the browser back");
        self.get(&back).await.2
    }
}

// ---- the scripted model --------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Seen {
    pub system: String,
    pub messages: Vec<Value>,
    pub tools: Vec<String>,
}

impl Seen {
    /// The last user message as text; tool results read as `<result name="…">…</result>`.
    pub fn last_user(&self) -> String {
        let Some(m) = self.messages.iter().rev().find(|m| m["role"] == "user") else { return String::new() };
        if let Some(t) = m["content"].as_str() {
            return t.to_string();
        }
        let name_of = |id: &str| {
            self.messages
                .iter()
                .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
                .find(|b| b["type"] == "tool_use" && b["id"] == id)
                .and_then(|b| b["name"].as_str().map(str::to_string))
                .unwrap_or_default()
        };
        m["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| match b["type"].as_str() {
                Some("tool_result") => {
                    let tag = if b["is_error"] == true { "error" } else { "result" };
                    format!("<{tag} name=\"{}\">{}</{tag}>\n", name_of(b["tool_use_id"].as_str().unwrap_or_default()), b["content"].as_str().unwrap_or_default())
                }
                _ => b["text"].as_str().unwrap_or_default().to_string(),
            })
            .collect()
    }
}

#[derive(Clone)]
pub struct Model {
    pub base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    script: Arc<Mutex<VecDeque<String>>>,
    held: Arc<std::sync::atomic::AtomicBool>,
}

impl Model {
    pub fn push(&self, text: &str) {
        self.script.lock().unwrap().push_back(text.to_string());
    }
    /// Script a reply the model holds back until `release` (the turn stays running meanwhile).
    pub fn push_held(&self, text: &str) {
        self.held.store(true, std::sync::atomic::Ordering::SeqCst);
        self.script.lock().unwrap().push_back(format!("{HOLD}{text}"));
    }
    pub fn release(&self) {
        self.held.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
    pub fn last(&self) -> Seen {
        self.seen().last().cloned().expect("the model was called")
    }
}

fn as_tool_use(text: &str, n: usize) -> Option<Vec<Value>> {
    let re = regex::Regex::new(r#"^<tool name="([a-z0-9_]+)">(.*)</tool>$"#).unwrap();
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let blocks: Vec<Value> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            let c = re.captures(l)?;
            let input: Value = if c[2].trim().is_empty() { json!({}) } else { serde_json::from_str(&c[2]).unwrap_or(json!("bad")) };
            Some(json!({"type": "tool_use", "id": format!("toolu_{n}_{i}"), "name": &c[1], "input": input}))
        })
        .collect();
    (!lines.is_empty() && blocks.len() == lines.len()).then_some(blocks)
}

const HOLD: &str = "<<hold>>";

pub async fn model() -> Model {
    let seen = Arc::new(Mutex::new(vec![]));
    let script: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    let held = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (s, sc, h) = (seen.clone(), script.clone(), held.clone());
    let app = Router::new().fallback(move |body: String| {
        let (s, sc, h) = (s.clone(), sc.clone(), h.clone());
        async move {
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let tools: Vec<String> = body["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
            let n = {
                let mut seen = s.lock().unwrap();
                seen.push(Seen { system: body["system"].as_str().unwrap_or_default().to_string(), messages: body["messages"].as_array().cloned().unwrap_or_default(), tools: tools.clone() });
                seen.len()
            };
            let mut text = sc.lock().unwrap().pop_front().unwrap_or_else(|| "Done.".into());
            if let Some(rest) = text.strip_prefix(HOLD) {
                text = rest.to_string();
                while h.load(std::sync::atomic::Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
            let content = match as_tool_use(&text, n).filter(|_| !tools.is_empty()) {
                Some(blocks) => json!(blocks),
                None => json!([{"type": "text", "text": text}]),
            };
            (StatusCode::OK, axum::Json(json!({"content": content, "usage": {"input_tokens": 1000, "output_tokens": 200}})))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { base: format!("http://{addr}"), seen, script, held }
}

/// Wait until `f` is true (up to ~6 s).
pub async fn until(mut f: impl FnMut() -> bool) -> bool {
    for _ in 0..300 {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}
