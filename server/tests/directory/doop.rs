//! DIR-375 Doop (github.com/MrFruitDude/doop), the open-source design canvas, against Tangent's
//! GraphQL API, and Doop links previewing in Tangent (`embeds.rs`, `doop.rs`).
//!
//! [`Doop`] below is Doop's Linear integration replayed request for request from its source
//! (`server/linear/oauth.ts`, `client.ts`, `webhook.ts`, `jobs.ts`, `connection.ts`,
//! `automation.ts`): the authorize parameters, the token form, the GraphQL documents with their
//! operation names, the `Authorization` header (a bearer for the app, the bare personal key for
//! MCP reads), the webhook checks (HMAC-SHA256 over the raw body in `Linear-Signature`, a
//! `webhookTimestamp` within one minute, the organization, app user and OAuth client) and what
//! it accepts back (its zod schemas, as assertions). Only Doop's own internals (canvases, model
//! accounts, the design runner) are stood in for; Tangent sees exactly what Doop sends.
//!
//! The previews run against a mock Doop server: its canvas page (`/c/<id>`, og tags) and its
//! public frame renders (`/i/<frame>.png`), recording every request.

use crate::agents_kit::hub;
use crate::kit::{Server, body_json, m};
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use base64::Engine;
use serde_json::{Value, json};
use sha2::Digest;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// ---- Doop's GraphQL documents, copied from its source -------------------------------------------

/// `oauth.ts` finishInstall.
const IDENTITY: &str = "query DoopAgentIdentity { viewer { id name } organization { id name } }";
/// `connection.ts` connect (personal API key).
const CONNECTION: &str = "query DoopConnection { viewer { id name } organization { id name } }";
/// `jobs.ts` activity.
const ACTIVITY: &str = "mutation DoopActivity($input: AgentActivityCreateInput!) { agentActivityCreate(input: $input) { success } }";
const ACTIVITY_EXISTS: &str = "query DoopActivityExists($id: String!) { agentActivity(id: $id) { id } }";
/// `jobs.ts` processSession.
const SESSION_LINK: &str = "mutation DoopSessionLink($id: String!, $input: AgentSessionUpdateInput!) { agentSessionUpdate(id: $id, input: $input) { success } }";
/// `client.ts`.
const FIELDS: &str = "id identifier title url priority updatedAt state { id name type } team { id name key } assignee { id name } project { id name }";
/// `automation.ts`.
const TEAMS: &str = "query DoopAutomationTeams { teams(first: 250) { nodes { id name key } } }";
const AUTOMATION_ISSUE: &str = "mutation DoopAutomationIssue($input: IssueCreateInput!) {
        issueCreate(input: $input) { success issue { identifier url } }
      }";

fn issues_query() -> String {
    format!(
        "query DoopIssues($filter: IssueFilter, $first: Int!, $after: String) {{
      issues(filter: $filter, first: $first, after: $after, orderBy: updatedAt) {{
        nodes {{ {FIELDS} }}
        pageInfo {{ hasNextPage endCursor }}
      }}
    }}"
    )
}

fn issue_query() -> String {
    format!("query DoopIssue($id: String!) {{ issue(id: $id) {{ {FIELDS} description }} }}")
}

const SCOPE: &str = "read,write,app:assignable";
const LINK_LABEL: &str = "Open design in Doop";
const ACK: &str = "Doop received the design request. I’ll create a canvas and post the result here. Follow-up edits can be made in Doop.";

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

/// `createHash('sha256').update(value).digest('base64url')`.
fn hash(value: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(value.as_bytes()))
}

/// `randomBytes(n).toString('base64url')`.
fn random_b64(n: usize) -> String {
    let mut bytes = vec![];
    while bytes.len() < n {
        bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&bytes[..n])
}

/// `nanoid(10)`.
fn nanoid() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..10].to_string()
}

/// `webhook.ts` validSignature.
fn valid_signature(raw: &[u8], signature: &str, secret: &str) -> bool {
    use hmac::Mac;
    if secret.is_empty() || signature.len() != 64 || !signature.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(raw);
    let want: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
    want.eq_ignore_ascii_case(signature)
}

// ---- Doop's client.ts linearQuery ----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum LinearError {
    /// 409 "Linear rejected this key…"
    Rejected,
    RateLimited,
    /// "Linear could not complete this request."
    Failed(String),
    /// "Linear returned an unexpected response." (a schema mismatch)
    Unexpected(String),
}

/// POST `{query, variables}` with `Authorization: <token>` as Doop does; returns `data`.
async fn linear_query(http: &reqwest::Client, api_url: &str, token: &str, query: &str, variables: Value) -> Result<Value, LinearError> {
    let res = http
        .post(api_url)
        .header("Authorization", token)
        .header("Content-Type", "application/json")
        .body(json!({"query": query, "variables": variables}).to_string())
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| LinearError::Failed(format!("could not reach: {e}")))?;
    let status = res.status().as_u16();
    let body: Value = res.bytes().await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let errors = body.get("errors").and_then(Value::as_array).cloned().unwrap_or_default();
    let codes: Vec<String> = errors.iter().filter_map(|e| e["extensions"]["code"].as_str().map(str::to_string)).collect();
    if status == 401 || status == 403 || codes.iter().any(|c| c == "AUTHENTICATION_ERROR" || c == "FORBIDDEN") {
        return Err(LinearError::Rejected);
    }
    if status == 429 || codes.iter().any(|c| c == "RATELIMITED") {
        return Err(LinearError::RateLimited);
    }
    if !(200..300).contains(&status) || !body.is_object() || !errors.is_empty() {
        return Err(LinearError::Failed(format!("HTTP {status}: {body}")));
    }
    Ok(body["data"].clone())
}

fn is_str(v: &Value) -> bool {
    v.is_string()
}
fn opt_str(v: &Value) -> bool {
    v.is_null() || v.is_string()
}

/// `client.ts`'s `issue` schema.
fn issue_shape_ok(i: &Value) -> Result<(), String> {
    let named = |v: &Value| is_str(&v["id"]) && is_str(&v["name"]);
    let checks = [
        ("id", is_str(&i["id"])),
        ("identifier", is_str(&i["identifier"])),
        ("title", is_str(&i["title"])),
        ("url", is_str(&i["url"])),
        ("priority", i["priority"].is_number()),
        ("updatedAt", is_str(&i["updatedAt"])),
        ("state", named(&i["state"]) && is_str(&i["state"]["type"])),
        ("team", named(&i["team"]) && is_str(&i["team"]["key"])),
        ("assignee", i["assignee"].is_null() || named(&i["assignee"])),
        ("project", i["project"].is_null() || named(&i["project"])),
    ];
    match checks.iter().find(|(_, ok)| !ok) {
        Some((k, _)) => Err(format!("issue.{k} does not match Doop's schema: {i}")),
        None => Ok(()),
    }
}

/// `jobs.ts` sessionEvent (zod), as a check.
fn session_event_ok(v: &Value) -> Result<(), String> {
    let nonempty = |x: &Value| x.as_str().is_some_and(|s| !s.is_empty());
    let mut bad = vec![];
    if v["type"] != "AgentSessionEvent" {
        bad.push("type");
    }
    for k in ["action"] {
        if !is_str(&v[k]) {
            bad.push(k);
        }
    }
    for k in ["organizationId", "oauthClientId", "appUserId"] {
        if !nonempty(&v[k]) {
            bad.push(k);
        }
    }
    if !v["webhookTimestamp"].is_number() {
        bad.push("webhookTimestamp");
    }
    if !(opt_str(&v["promptContext"]) && v["promptContext"].as_str().is_none_or(|s| s.chars().count() <= 100_000)) {
        bad.push("promptContext");
    }
    let s = &v["agentSession"];
    if !(nonempty(&s["id"]) && is_str(&s["appUserId"]) && is_str(&s["organizationId"]) && opt_str(&s["issueId"])) {
        bad.push("agentSession");
    }
    let i = &s["issue"];
    if !(i.is_null() || (is_str(&i["id"]) && is_str(&i["identifier"]) && is_str(&i["title"]) && opt_str(&i["description"]))) {
        bad.push("agentSession.issue");
    }
    let a = &v["agentActivity"];
    if !(a.is_null() || (is_str(&a["id"]) && is_str(&a["agentSessionId"]) && opt_str(&a["signal"]) && a["content"].is_object() && (a["content"].get("body").is_none() || is_str(&a["content"]["body"])))) {
        bad.push("agentActivity");
    }
    if bad.is_empty() { Ok(()) } else { Err(format!("Doop's sessionEvent schema rejects {bad:?}: {v}")) }
}

// ---- Doop, the server ----------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Installation {
    organization_id: String,
    app_user_id: String,
    name: String,
    access_token: String,
    refresh_token: String,
    expires_at: i64,
}

#[derive(Clone, Debug)]
struct Session {
    id: String,
    organization_id: String,
    issue_id: Option<String>,
    title: String,
    prompt: String,
    status: String,
    error: Option<String>,
    ack_id: String,
    result_id: String,
    acknowledged: bool,
    linked: bool,
    reported: bool,
    canvas_id: Option<String>,
    /// The stand-in design run: `Some(true)` finished, `Some(false)` failed.
    run: Option<bool>,
}

#[derive(Default)]
struct DoopState {
    /// linearOAuthStates: hash(state) → (verifier, expiresAt).
    oauth_states: HashMap<String, (String, i64)>,
    installation: Option<Installation>,
    sessions: Vec<Session>,
    /// Every delivery Doop accepted: (type, action).
    accepted: Vec<(String, String)>,
    /// Deliveries Doop refused and why (always expected to stay empty).
    refused: Vec<String>,
    /// Session events whose organization, app user or client didn't match (ignored by Doop).
    ignored: Vec<String>,
    /// The last delivery of each event type: its headers and body `webhookTimestamp`. (The
    /// app's webhook URL also gets the data webhooks it is subscribed to.)
    last: HashMap<String, (HashMap<String, String>, f64)>,
    /// The last body of each event type.
    bodies: HashMap<String, Value>,
}

struct Shared {
    client_id: Mutex<String>,
    webhook_secret: Mutex<String>,
    state: Mutex<DoopState>,
}

/// Doop configured for a Tangent server: `LINEAR_API_URL`, `LINEAR_TOKEN_URL`, the authorize
/// URL, `LINEAR_CLIENT_ID`, `LINEAR_CLIENT_SECRET`, `LINEAR_WEBHOOK_SECRET`, `BETTER_AUTH_URL`.
struct Doop {
    origin: String,
    api_url: String,
    token_url: String,
    authorize_url: String,
    client_secret: String,
    shared: Arc<Shared>,
    http: reqwest::Client,
    /// The redirect URI and webhook URL Doop registers (`/api/integrations/linear/callback`,
    /// `/webhooks/linear`).
    callback: String,
    webhook_url: String,
}

const ACTIVE: [&str; 3] = ["pending", "preparing", "running"];
const TERMINAL: [&str; 3] = ["complete", "failed", "canceled"];

/// `webhook.ts` linearWebhookRouter, with `jobs.ts` receiveSession / disconnectAgent.
async fn webhook(State(d): State<Arc<Shared>>, headers: HeaderMap, raw: axum::body::Bytes) -> impl IntoResponse {
    let mut st = d.state.lock().unwrap();
    let seen: HashMap<String, String> = headers.iter().map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or_default().to_string())).collect();
    let secret = d.webhook_secret.lock().unwrap().clone();
    let sig = headers.get("linear-signature").and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !valid_signature(&raw, sig, &secret) {
        st.refused.push("Invalid Linear signature.".into());
        return (StatusCode::UNAUTHORIZED, json!({"error": "Invalid Linear signature."}).to_string());
    }
    let Ok(body) = serde_json::from_slice::<Value>(&raw) else {
        st.refused.push("Invalid JSON.".into());
        return (StatusCode::BAD_REQUEST, json!({"error": "Invalid JSON."}).to_string());
    };
    let envelope_ok = is_str(&body["type"])
        && is_str(&body["action"])
        && body["webhookTimestamp"].is_number()
        && body.get("oauthClientId").is_none_or(Value::is_string)
        && body.get("organizationId").is_none_or(Value::is_string);
    let ts = body["webhookTimestamp"].as_f64().unwrap_or(0.0);
    st.last.insert(body["type"].as_str().unwrap_or_default().to_string(), (seen, ts));
    st.bodies.insert(body["type"].as_str().unwrap_or_default().to_string(), body.clone());
    if !envelope_ok || (now_ms() as f64 - ts).abs() > 60_000.0 {
        st.refused.push(format!("Invalid or expired Linear event: {body}"));
        return (StatusCode::BAD_REQUEST, json!({"error": "Invalid or expired Linear event."}).to_string());
    }
    let (ty, action) = (body["type"].as_str().unwrap().to_string(), body["action"].as_str().unwrap().to_string());
    let client_id = d.client_id.lock().unwrap().clone();
    if ty == "OAuthApp" && action == "revoked" && body["oauthClientId"].as_str() == Some(client_id.as_str()) && body["organizationId"].is_string() {
        let org = body["organizationId"].as_str().unwrap();
        if st.installation.as_ref().is_some_and(|i| i.organization_id == org) {
            // disconnectAgent: cancel active work, mark everything reported, drop the install.
            for s in st.sessions.iter_mut().filter(|s| s.organization_id == org) {
                if ACTIVE.contains(&s.status.as_str()) {
                    s.status = "canceled".into();
                    s.error = Some("The Linear agent was disconnected.".into());
                }
                s.reported = true;
            }
            st.installation = None;
        }
    } else if ty == "AgentSessionEvent" {
        if let Err(e) = session_event_ok(&body) {
            st.refused.push(e);
            return (StatusCode::BAD_REQUEST, json!({"error": "Invalid Linear agent event."}).to_string());
        }
        receive_session(&mut st, &client_id, &body);
    }
    st.accepted.push((ty, action));
    (StatusCode::OK, json!({"ok": true}).to_string())
}

/// `jobs.ts` receiveSession.
fn receive_session(st: &mut DoopState, client_id: &str, e: &Value) {
    let s = &e["agentSession"];
    if e["oauthClientId"] != json!(client_id) || e["appUserId"] != s["appUserId"] || e["organizationId"] != s["organizationId"] {
        st.ignored.push(format!("mismatch: {e}"));
        return;
    }
    let (org, app_user) = (e["organizationId"].as_str().unwrap(), e["appUserId"].as_str().unwrap());
    if !st.installation.as_ref().is_some_and(|i| i.organization_id == org && i.app_user_id == app_user) {
        st.ignored.push(format!("no installation for {org}/{app_user}"));
        return;
    }
    let a = &e["agentActivity"];
    let stop = e["action"] == "prompted" && a["agentSessionId"] == s["id"] && a["signal"] == "stop";
    if e["action"] != "created" && !stop {
        return;
    }
    let id = s["id"].as_str().unwrap().to_string();
    if !st.sessions.iter().any(|x| x.id == id) {
        let issue = &s["issue"];
        let title = if issue.is_object() { format!("{}: {}", issue["identifier"].as_str().unwrap(), issue["title"].as_str().unwrap()) } else { "Linear design request".into() };
        let brief = e["promptContext"].as_str().filter(|p| !p.is_empty()).map(str::to_string).unwrap_or_else(|| [issue["title"].as_str(), issue["description"].as_str()].into_iter().flatten().collect::<Vec<_>>().join("\n\n"));
        st.sessions.push(Session {
            id: id.clone(),
            organization_id: org.into(),
            issue_id: issue["id"].as_str().or(s["issueId"].as_str()).map(str::to_string),
            title: title.chars().take(200).collect(),
            prompt: brief.chars().take(3400).collect(),
            status: if stop { "canceled".into() } else { "pending".into() },
            error: stop.then(|| "Stopped from Linear.".into()),
            ack_id: uuid::Uuid::new_v4().to_string(),
            result_id: uuid::Uuid::new_v4().to_string(),
            acknowledged: false,
            linked: false,
            reported: false,
            canvas_id: None,
            run: None,
        });
    }
    if stop {
        // cancelSessions(organizationId, 'Stopped from Linear.', id)
        for x in st.sessions.iter_mut().filter(|x| x.id == id && x.organization_id == org && ACTIVE.contains(&x.status.as_str())) {
            x.status = "canceled".into();
            x.error = Some("Stopped from Linear.".into());
        }
    }
}

impl Doop {
    /// Doop running at a loopback address, configured with this Tangent server's compat URLs.
    async fn start(tangent: &str) -> Doop {
        let shared = Arc::new(Shared { client_id: Mutex::default(), webhook_secret: Mutex::default(), state: Mutex::default() });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        Doop {
            callback: format!("{origin}/api/integrations/linear/callback"),
            webhook_url: format!("{origin}/webhooks/linear"),
            origin,
            api_url: format!("{tangent}/graphql"),
            token_url: format!("{tangent}/oauth/token"),
            authorize_url: format!("{tangent}/oauth/authorize"),
            client_secret: String::new(),
            shared,
            http: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap(),
        }
        .serve(listener)
    }

    fn serve(self, listener: tokio::net::TcpListener) -> Doop {
        let app = Router::new().route("/webhooks/linear", axum::routing::post(webhook)).with_state(self.shared.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        self
    }

    /// Set `LINEAR_CLIENT_ID`, `LINEAR_CLIENT_SECRET`, `LINEAR_WEBHOOK_SECRET` from the app
    /// registered in Tangent.
    fn configure(&mut self, client_id: &str, client_secret: &str, webhook_secret: &str) {
        *self.shared.client_id.lock().unwrap() = client_id.into();
        *self.shared.webhook_secret.lock().unwrap() = webhook_secret.into();
        self.client_secret = client_secret.into();
    }

    fn client_id(&self) -> String {
        self.shared.client_id.lock().unwrap().clone()
    }

    fn with<T>(&self, f: impl FnOnce(&mut DoopState) -> T) -> T {
        f(&mut self.shared.state.lock().unwrap())
    }

    async fn wait(&self, what: &str, pred: impl Fn(&DoopState) -> bool) {
        for _ in 0..500 {
            if self.with(|s| pred(s)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (acc, refused, ignored) = self.with(|s| (s.accepted.clone(), s.refused.clone(), s.ignored.clone()));
        panic!("Doop never saw {what}; accepted {acc:?}, refused {refused:?}, ignored {ignored:?}");
    }

    fn session(&self, id: &str) -> Session {
        self.with(|s| s.sessions.iter().find(|x| x.id == id).cloned()).expect("session")
    }

    fn canvas_url(&self, canvas: &str) -> String {
        format!("{}/c/{canvas}", self.origin)
    }

    // ---- oauth.ts ----

    /// startInstall: the authorize URL (Doop hard-codes linear.app's; pointed at Tangent here).
    fn start_install(&self) -> String {
        let state = random_b64(32);
        let verifier = random_b64(32);
        self.with(|s| s.oauth_states.insert(hash(&state), (verifier.clone(), now_ms() + 10 * 60_000)));
        let params = serde_urlencoded::to_string([
            ("client_id", self.client_id().as_str()),
            ("redirect_uri", &self.callback),
            ("response_type", "code"),
            ("actor", "app"),
            ("scope", SCOPE),
            ("state", &state),
            ("code_challenge", &hash(&verifier)),
            ("code_challenge_method", "S256"),
            ("prompt", "consent"),
        ])
        .unwrap();
        format!("{}?{params}", self.authorize_url)
    }

    /// exchange: the token endpoint with `client_id`, `client_secret` and the grant's fields.
    async fn exchange(&self, form: &[(&str, &str)]) -> Result<(String, String, i64), LinearError> {
        let mut body = vec![("client_id", self.client_id()), ("client_secret", self.client_secret.clone())];
        body.extend(form.iter().map(|(k, v)| (*k, v.to_string())));
        let res = self
            .http
            .post(&self.token_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(serde_urlencoded::to_string(&body).unwrap())
            .send()
            .await
            .map_err(|_| LinearError::Failed("Could not reach Linear. Try connecting again.".into()))?;
        let ok = res.status().is_success();
        let t: Value = res.bytes().await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        // tokenSchema: access_token and refresh_token non-empty strings, expires_in positive.
        let valid = t["access_token"].as_str().is_some_and(|s| !s.is_empty()) && t["refresh_token"].as_str().is_some_and(|s| !s.is_empty()) && t["expires_in"].as_f64().is_some_and(|n| n > 0.0);
        if !ok || !valid {
            return Err(LinearError::Rejected);
        }
        Ok((t["access_token"].as_str().unwrap().into(), t["refresh_token"].as_str().unwrap().into(), now_ms() + (t["expires_in"].as_f64().unwrap() * 1000.0) as i64))
    }

    /// finishInstall(state, code) from the callback.
    async fn finish_install(&self, state: &str, code: &str) -> Result<Installation, String> {
        let now = now_ms();
        let verifier = self
            .with(|s| s.oauth_states.remove(&hash(state)))
            .filter(|(_, exp)| *exp > now)
            .map(|(v, _)| v)
            .filter(|_| !code.is_empty())
            .ok_or("The Linear handoff expired. Start the installation again.")?;
        let (access, refresh, expires_at) = self
            .exchange(&[("code", code), ("grant_type", "authorization_code"), ("redirect_uri", &self.callback), ("code_verifier", &verifier)])
            .await
            .map_err(|e| format!("token exchange: {e:?}"))?;
        let id = linear_query(&self.http, &self.api_url, &format!("Bearer {access}"), IDENTITY, json!({})).await.map_err(|e| format!("identity: {e:?}"))?;
        for k in ["viewer", "organization"] {
            if !(is_str(&id[k]["id"]) && is_str(&id[k]["name"])) {
                return Err(format!("{k} does not match Doop's schema: {id}"));
            }
        }
        let inst = Installation {
            organization_id: id["organization"]["id"].as_str().unwrap().into(),
            app_user_id: id["viewer"]["id"].as_str().unwrap().into(),
            name: id["organization"]["name"].as_str().unwrap().into(),
            access_token: access,
            refresh_token: refresh,
            expires_at,
        };
        self.with(|s| s.installation = Some(inst.clone()));
        Ok(inst)
    }

    /// agentToken: refresh (with rotation) when within five minutes of expiry.
    async fn agent_token(&self) -> Result<String, LinearError> {
        let inst = self.with(|s| s.installation.clone()).ok_or(LinearError::Failed("The Linear agent has been disconnected.".into()))?;
        if inst.expires_at > now_ms() + 5 * 60_000 {
            return Ok(format!("Bearer {}", inst.access_token));
        }
        let (access, refresh, expires_at) = self.exchange(&[("grant_type", "refresh_token"), ("refresh_token", &inst.refresh_token)]).await?;
        self.with(|s| {
            if let Some(i) = s.installation.as_mut() {
                (i.access_token, i.refresh_token, i.expires_at) = (access.clone(), refresh, expires_at);
            }
        });
        Ok(format!("Bearer {access}"))
    }

    // ---- jobs.ts ----

    /// activity(session, type, body): fixed ids make retrying the result outbox safe.
    async fn activity(&self, session: &Session, kind: &str, body: &str) -> Result<&'static str, LinearError> {
        let token = self.agent_token().await?;
        let id = if kind == "thought" { &session.ack_id } else { &session.result_id };
        let first = linear_query(&self.http, &self.api_url, &token, ACTIVITY, json!({"input": {"id": id, "agentSessionId": session.id, "content": {"type": kind, "body": body}}})).await;
        let failure = match first {
            Ok(d) if d["agentActivityCreate"]["success"] == json!(true) => return Ok("created"),
            Ok(d) => LinearError::Unexpected(d.to_string()),
            Err(e) => e,
        };
        // Linear rejects a duplicate activity ID. Confirm it exists before treating that as success.
        match linear_query(&self.http, &self.api_url, &token, ACTIVITY_EXISTS, json!({"id": id})).await {
            Ok(d) if d["agentActivity"]["id"] == json!(id) => Ok("already there"),
            _ => Err(failure),
        }
    }

    /// processSession, minus Doop's own canvas and runner (the design run is the test's).
    async fn process(&self, id: &str) -> Result<(), LinearError> {
        let mut session = self.session(id);
        if self.with(|s| s.installation.is_none()) {
            return Ok(());
        }
        if !session.acknowledged && !TERMINAL.contains(&session.status.as_str()) {
            self.activity(&session, "thought", ACK).await?;
            self.with(|s| s.sessions.iter_mut().find(|x| x.id == id).unwrap().acknowledged = true);
        }
        session = self.session(id);
        if session.status == "pending" {
            // dispatch: a canvas and a design card, then the runner starts.
            if session.issue_id.is_none() {
                self.with(|s| {
                    let x = s.sessions.iter_mut().find(|x| x.id == id).unwrap();
                    (x.status, x.error) = ("failed".into(), Some("Delegate an issue with a design brief to Doop.".into()));
                });
            } else {
                self.with(|s| {
                    let x = s.sessions.iter_mut().find(|x| x.id == id).unwrap();
                    (x.status, x.canvas_id) = ("running".into(), Some(nanoid()));
                });
            }
            return Ok(());
        }
        if session.status == "running" && session.canvas_id.is_some() {
            if !session.linked {
                let d = linear_query(
                    &self.http,
                    &self.api_url,
                    &self.agent_token().await?,
                    SESSION_LINK,
                    json!({"id": session.id, "input": {"externalUrls": [{"label": LINK_LABEL, "url": self.canvas_url(session.canvas_id.as_deref().unwrap())}]}}),
                )
                .await?;
                if d["agentSessionUpdate"]["success"] != json!(true) {
                    return Err(LinearError::Unexpected(d.to_string()));
                }
                self.with(|s| s.sessions.iter_mut().find(|x| x.id == id).unwrap().linked = true);
            }
            match session.run {
                None => return Ok(()),
                Some(ok) => self.with(|s| {
                    let x = s.sessions.iter_mut().find(|x| x.id == id).unwrap();
                    x.status = if ok { "complete".into() } else { "failed".into() };
                    x.error = (!ok).then(|| "The design did not finish. Open the canvas to inspect the work and retry in Doop.".into());
                }),
            }
        }
        session = self.session(id);
        if TERMINAL.contains(&session.status.as_str()) && !session.reported {
            let link = session.canvas_id.as_deref().map(|c| format!("[Open the design in Doop]({})", self.canvas_url(c))).unwrap_or_default();
            let (kind, body) = if session.status == "complete" {
                ("response", format!("The design is ready for review. {link}\n\nThe canvas belongs to the Doop installer; they can invite collaborators or enable link sharing."))
            } else {
                ("error", format!("{} {link}", session.error.clone().unwrap_or_else(|| "The design was stopped.".into())))
            };
            self.activity(&session, kind, &body).await?;
            self.with(|s| s.sessions.iter_mut().find(|x| x.id == id).unwrap().reported = true);
        }
        Ok(())
    }

    /// The stand-in design runner finishes.
    fn finish_design(&self, id: &str, ok: bool) {
        self.with(|s| s.sessions.iter_mut().find(|x| x.id == id).unwrap().run = Some(ok));
    }
}

/// Ada, a workspace owner, approves Doop's install on Tangent's consent page as a browser would:
/// the page's hidden fields, her CSRF token, Approve, and the teams it may work in.
async fn consent(s: &Server, authorize_url: &str) -> (String, String) {
    let cookie = format!("tangent_oauth={}", s.token);
    let page = s.http.get(authorize_url).header("cookie", &cookie).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("Doop") && page.contains("Install") && page.contains("Teams this agent can work in"), "the install page: {page}");
    assert!(page.contains("Be delegated issues"), "app:assignable is asked for");
    let mut form: Vec<(String, String)> = vec![];
    for part in page.split("<input type=\"hidden\" ").skip(1) {
        let attr = |n: &str| part.split(&format!("{n}=\"")).nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().replace("&amp;", "&").replace("&quot;", "\"");
        form.push((attr("name"), attr("value")));
    }
    assert!(form.iter().any(|(k, v)| k == "code_challenge" && !v.is_empty()), "PKCE survives the page: {form:?}");
    form.extend([("decision".into(), "approve".into()), ("reach_mode".into(), "some".into()), ("reach".into(), s.team.clone())]);
    let res = s.http.post(format!("{}/oauth/authorize", s.base)).header("cookie", &cookie).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(&form).unwrap()).send().await.unwrap();
    assert!(res.status().is_redirection(), "approval redirects back to Doop: {}", res.status());
    let loc = res.headers()["location"].to_str().unwrap().to_string();
    let q: HashMap<String, String> = serde_urlencoded::from_str(loc.split_once('?').unwrap().1).unwrap();
    (q["state"].clone(), q["code"].clone())
}

/// Register Doop as an OAuth app the way docs/integrations/doop.md says: named Doop, its
/// callback, its webhook URL (agent session events). Returns (client id, secret, webhook secret).
async fn register(s: &Server, doop: &Doop) -> (String, String, String) {
    let res = s
        .http
        .post(format!("{}/api/oauth/apps", s.base))
        .bearer_auth(&s.token)
        .header("content-type", "application/json")
        .body(json!({"name": "Doop", "redirectUris": [doop.callback], "webhookUrl": doop.webhook_url, "description": "Designs delegated issues on a Doop canvas", "developer": "Doop"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let reg = body_json(res).await;
    (reg["clientId"].as_str().unwrap().into(), reg["clientSecret"].as_str().unwrap().into(), reg["webhookSecret"].as_str().expect("a webhook secret with a webhook URL").into())
}

fn activities(s: &Server, session: &str) -> Vec<(String, String, String)> {
    s.store
        .with_conn(|c| {
            c.prepare("SELECT id, type, COALESCE(body, '') FROM agent_activities WHERE session_id = ?1 ORDER BY created_at, rowid")?
                .query_map([session], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap()
}

fn session_row(s: &Server, id: &str) -> Value {
    s.store.with_conn(|c| tangent_server::agent_apps::session(c, id)).unwrap().unwrap()
}

fn comments_by(s: &Server, issue: &str, user: &str) -> Vec<String> {
    s.store.with_conn(|c| {
        let mut st = c.prepare("SELECT body FROM comments WHERE issue_id = ?1 AND user_id = ?2 ORDER BY created_at, rowid").unwrap();
        st.query_map([issue, user], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    })
}

fn new_issue(s: &Server, title: &str, description: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    s.native(&[m("issues", &id, "create", json!({"team_id": s.team, "title": title, "description": description}))]);
    id
}

/// The created session for `issue` once Doop has it.
async fn created_session(s: &Server, doop: &Doop, issue: &str) -> String {
    let issue = issue.to_string();
    doop.wait("the created event", |st| st.sessions.iter().any(|x| x.issue_id.as_deref() == Some(issue.as_str()))).await;
    let sid = doop.with(|st| st.sessions.iter().find(|x| x.issue_id.as_deref() == Some(issue.as_str())).unwrap().id.clone());
    assert_eq!(session_row(s, &sid)["issue_id"], json!(issue));
    sid
}

/// DIR-375 Doop: install as an agent (PKCE, one-time state, `actor=app`,
/// `read,write,app:assignable`), a delegated issue reaching Doop as a verified agent session
/// event, the acknowledgment, the "Open design in Doop" link, the result (and its safe retry),
/// refresh-token rotation, Stop, and the app-revoked webhook disconnecting it.
#[tokio::test]
async fn dir_375_doop_designs_delegated_issues() {
    let h = hub().await;
    let s = &h.s;
    let mut doop = Doop::start(&s.base).await;
    let (cid, secret, hook_secret) = register(s, &doop).await;
    doop.configure(&cid, &secret, &hook_secret);

    // Install: Doop's authorize URL, Ada consents, Doop's callback finishes it.
    let url = doop.start_install();
    assert!(url.contains("actor=app") && url.contains("scope=read%2Cwrite%2Capp%3Aassignable") && url.contains("code_challenge_method=S256") && url.contains("prompt=consent"), "{url}");
    let (state, code) = consent(s, &url).await;
    let inst = doop.finish_install(&state, &code).await.expect("install");
    assert!(!inst.name.is_empty(), "organization.name names the installation");
    let app_user: String = s.store.with_conn(|c| c.query_row("SELECT actor_user_id FROM oauth_apps WHERE client_id = ?1", [&cid], |r| r.get(0))).unwrap();
    assert_eq!(inst.app_user_id, app_user, "viewer is Doop's app user");
    assert_eq!(inst.organization_id, s.store.with_conn(tangent_server::compat::db::organization_id).unwrap());
    // The state works once: replaying the callback fails as Doop says.
    assert_eq!(doop.finish_install(&state, &code).await.unwrap_err(), "The Linear handoff expired. Start the installation again.");

    // The directory's Doop listing reads the app from its redirect host (doop.rs).
    let res = s.http.put(format!("{}/api/integrations/doop", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(json!({"hosts": ["doop.design", doop.origin]}).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 200);
    let state_now = body_json(res).await;
    assert_eq!(state_now["apps"][0]["clientId"], json!(cid));
    assert_eq!(state_now["apps"][0]["installed"], true);
    let dir = body_json(s.http.get(format!("{}/api/integrations/directory", s.base)).bearer_auth(&s.token).send().await.unwrap()).await;
    let listing = dir["entries"].as_array().unwrap().iter().find(|e| e["id"] == "doop").expect("the Doop listing").clone();
    assert_eq!(listing["health"]["state"], "connected", "{listing}");
    assert!(listing["health"]["detail"].as_str().unwrap().starts_with("Installed from 127.0.0.1:"), "{listing}");

    // Delegate an issue to Doop.
    let issue = new_issue(s, "Checkout redesign", "Design the new checkout screen: one page, Apple Pay first.");
    s.native(&[m("issues", &issue, "update", json!({"delegate_id": app_user}))]);
    let sid = created_session(s, &doop, &issue).await;
    let (headers, ts) = doop.with(|st| st.last["AgentSessionEvent"].clone());
    assert_eq!(headers.get("linear-event").map(String::as_str), Some("AgentSessionEvent"));
    assert!(headers.contains_key("linear-delivery"));
    assert_eq!(headers.get("linear-timestamp").and_then(|t| t.parse::<f64>().ok()), Some(ts), "the header and body timestamps agree");
    let ses = doop.session(&sid);
    assert_eq!(ses.title, format!("{}: Checkout redesign", ident(s, &issue)), "the issue's identifier and title reach Doop");
    assert!(ses.prompt.contains("Apple Pay first"), "the brief reaches Doop: {}", ses.prompt);

    // Acknowledge and start the design, then link the canvas.
    doop.process(&sid).await.expect("acknowledge");
    assert_eq!(activities(s, &sid).iter().map(|a| a.1.as_str()).collect::<Vec<_>>(), ["thought"]);
    assert_eq!(activities(s, &sid)[0].0, ses.ack_id, "Doop's own activity id is kept");
    assert_eq!(session_row(s, &sid)["status"], "active");
    doop.process(&sid).await.expect("link");
    let canvas = doop.session(&sid).canvas_id.unwrap();
    let row = session_row(s, &sid);
    let links: Value = match &row["external_links"] {
        Value::String(t) => serde_json::from_str(t).unwrap(),
        v => v.clone(),
    };
    assert_eq!(links, json!([{"label": LINK_LABEL, "url": doop.canvas_url(&canvas)}]));
    // Over the API too, as Linear's agentSession.externalUrls.
    let api = crate::kit::ApiKeyClient { http: s.http.clone(), url: format!("{}/graphql", s.base), auth: s.key.clone() };
    let seen = api.ok("query($id: String!) { agentSession(id: $id) { status externalLinks { label url } externalUrls externalLink appUser { id } issue { id } } }", json!({"id": sid})).await;
    assert_eq!(seen["agentSession"]["externalLinks"], json!([{"label": LINK_LABEL, "url": doop.canvas_url(&canvas)}]), "{seen}");
    assert_eq!(seen["agentSession"]["externalLink"], json!(doop.canvas_url(&canvas)));
    assert_eq!(seen["agentSession"]["appUser"]["id"], json!(app_user));

    // The design finishes; Doop reports the result.
    doop.finish_design(&sid, true);
    doop.process(&sid).await.expect("report");
    let acts = activities(s, &sid);
    assert_eq!(acts.iter().map(|a| a.1.as_str()).collect::<Vec<_>>(), ["thought", "response"]);
    assert_eq!(acts[1].0, ses.result_id);
    assert!(acts[1].2.contains(&format!("[Open the design in Doop]({})", doop.canvas_url(&canvas))));
    let row = session_row(s, &sid);
    assert_eq!(row["status"], "complete");
    assert!(row["ended_at"].is_string());
    let said = comments_by(s, &issue, &app_user);
    assert_eq!(said.len(), 1, "the result is Doop's comment: {said:?}");
    // Retrying the result (an ambiguous network failure): the same id is refused, Doop finds it
    // with agentActivity(id) and counts it done. Nothing is posted twice.
    let mut again = doop.session(&sid);
    again.reported = false;
    assert_eq!(doop.activity(&again, "response", "The design is ready for review.").await, Ok("already there"));
    let app_token = doop.agent_token().await.unwrap();
    let raw = linear_query(&doop.http, &doop.api_url, &app_token, ACTIVITY, json!({"input": {"id": ses.result_id, "agentSessionId": sid, "content": {"type": "response", "body": "again"}}})).await;
    assert!(matches!(&raw, Err(LinearError::Failed(m)) if m.contains("already exists")), "the duplicate is refused: {raw:?}");
    assert_eq!(activities(s, &sid).len(), 2);
    assert_eq!(comments_by(s, &issue, &app_user).len(), 1, "no second comment");
    // An activity id that is not a UUID is refused plainly.
    let token = doop.agent_token().await.unwrap();
    let bad = linear_query(&doop.http, &doop.api_url, &token, ACTIVITY, json!({"input": {"id": "not-a-uuid", "agentSessionId": sid, "content": {"type": "thought", "body": "x"}}})).await;
    assert!(matches!(bad, Err(LinearError::Failed(ref m)) if m.contains("UUID")), "{bad:?}");

    // Refresh-token rotation: Doop refreshes within five minutes of expiry.
    let before = doop.with(|st| st.installation.clone()).unwrap();
    doop.with(|st| st.installation.as_mut().unwrap().expires_at = now_ms());
    let fresh = doop.agent_token().await.expect("refresh");
    let after = doop.with(|st| st.installation.clone()).unwrap();
    assert_ne!(after.access_token, before.access_token);
    assert_ne!(after.refresh_token, before.refresh_token, "the refresh token rotates");
    assert!(after.expires_at > now_ms() + 60 * 60_000);
    assert!(linear_query(&doop.http, &doop.api_url, &fresh, IDENTITY, json!({})).await.is_ok());
    assert_eq!(linear_query(&doop.http, &doop.api_url, &format!("Bearer {}", before.access_token), IDENTITY, json!({})).await, Err(LinearError::Rejected), "the old access token stops");
    assert_eq!(doop.exchange(&[("grant_type", "refresh_token"), ("refresh_token", &before.refresh_token)]).await, Err(LinearError::Rejected), "the old refresh token stops");

    // Stop: a second delegation, stopped from Tangent while Doop designs.
    let issue2 = new_issue(s, "Empty state for search", "Illustrated empty state.");
    s.native(&[m("issues", &issue2, "update", json!({"delegate_id": app_user}))]);
    let sid2 = created_session(s, &doop, &issue2).await;
    doop.process(&sid2).await.unwrap();
    doop.process(&sid2).await.unwrap();
    assert_eq!(doop.session(&sid2).status, "running");
    let res = s.http.post(format!("{}/api/agent-sessions/{sid2}/stop", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body("{}").send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(session_row(s, &sid2)["status"], "stopping");
    doop.wait("the stop signal", |st| st.sessions.iter().any(|x| x.id == sid2 && x.status == "canceled")).await;
    assert_eq!(doop.session(&sid2).error.as_deref(), Some("Stopped from Linear."));
    doop.process(&sid2).await.unwrap();
    let acts2 = activities(s, &sid2);
    assert_eq!(acts2.iter().map(|a| a.1.as_str()).collect::<Vec<_>>(), ["thought", "prompt", "error"], "{acts2:?}");
    assert!(acts2[2].2.starts_with("Stopped from Linear. [Open the design in Doop]("));
    assert_eq!(session_row(s, &sid2)["status"], "error", "Doop's error ends the stopping session");

    // A third delegation is still running when the app is revoked.
    let issue3 = new_issue(s, "Pricing page", "Three tiers.");
    s.native(&[m("issues", &issue3, "update", json!({"delegate_id": app_user}))]);
    let sid3 = created_session(s, &doop, &issue3).await;
    doop.process(&sid3).await.unwrap();

    // App revoked: an admin uninstalls Doop in Tangent; Doop hears it and disconnects.
    let res = s.http.delete(format!("{}/api/oauth/apps/{cid}/install", s.base)).bearer_auth(&s.token).send().await.unwrap();
    assert_eq!(res.status(), 200);
    doop.wait("OAuthApp revoked", |st| st.installation.is_none()).await;
    assert!(doop.with(|st| st.accepted.contains(&("OAuthApp".into(), "revoked".into()))));
    let (revoked_headers, revoked_ts) = doop.with(|st| st.last["OAuthApp"].clone());
    assert_eq!(revoked_headers.get("linear-event").map(String::as_str), Some("OAuthApp"));
    assert_eq!(revoked_headers.get("linear-timestamp").and_then(|t| t.parse::<f64>().ok()), Some(revoked_ts));
    // Linear's OAuthAppWebhookPayload: action, createdAt, oauthClientId, organizationId, type,
    // webhookId, webhookTimestamp.
    let revoked = doop.with(|st| st.bodies["OAuthApp"].clone());
    for k in ["action", "createdAt", "oauthClientId", "organizationId", "type", "webhookId"] {
        assert!(revoked[k].is_string(), "OAuthApp revoked carries {k}: {revoked}");
    }
    assert!(revoked["webhookTimestamp"].is_number());
    // The session event's ids, as Doop checks them (AgentSessionEventWebhookPayload).
    let ev = doop.with(|st| st.bodies["AgentSessionEvent"].clone());
    assert_eq!((ev["oauthClientId"].as_str(), ev["appUserId"].as_str()), (Some(cid.as_str()), Some(app_user.as_str())));
    assert_eq!(ev["organizationId"], ev["agentSession"]["organizationId"]);
    assert_eq!(ev["appUserId"], ev["agentSession"]["appUserId"]);
    let s3 = doop.session(&sid3);
    assert_eq!((s3.status.as_str(), s3.error.as_deref(), s3.reported), ("canceled", Some("The Linear agent was disconnected."), true));
    assert_eq!(linear_query(&doop.http, &doop.api_url, &fresh, IDENTITY, json!({})).await, Err(LinearError::Rejected), "the token is gone with the install");
    let listing = body_json(s.http.get(format!("{}/api/integrations/directory", s.base)).bearer_auth(&s.token).send().await.unwrap()).await["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "doop")
        .unwrap()
        .clone();
    assert_eq!(listing["health"]["state"], "attention", "registered, no longer installed: {listing}");

    // Every delivery Doop got verified, matched its schema and its installation.
    doop.with(|st| {
        assert!(st.refused.is_empty(), "Doop refused: {:?}", st.refused);
        assert!(st.ignored.iter().all(|i| !i.starts_with("mismatch")), "ids in the payload match: {:?}", st.ignored);
    });
}

/// `TNG-12` for an issue id.
fn ident(s: &Server, issue: &str) -> String {
    let row = s.issue(issue);
    s.store.with_conn(|c| tangent_server::lookup::identifier(c, &row))
}

/// DIR-375 Doop's read-only MCP tools (`list_linear_issues`, `get_linear_issue`) and its
/// automation step, with a personal API key sent bare in `Authorization` as Doop sends it.
#[tokio::test]
async fn dir_375_doop_reads_issues_with_a_personal_key() {
    let s = Server::start().await;
    let http = reqwest::Client::new();
    let api = format!("{}/graphql", s.base);
    // connection.ts: the key's shape, then who it is.
    let key = &s.key;
    assert!((20..=400).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'), "Doop accepts the key's shape: {key}");
    let who = linear_query(&http, &api, key, CONNECTION, json!({})).await.expect("DoopConnection");
    assert_eq!(who["viewer"]["name"], "Ada Admin");
    assert!(is_str(&who["organization"]["id"]) && is_str(&who["organization"]["name"]));

    // Issues to list: open ones in TNG, one done, one canceled, one assigned to Sam, one in a
    // project, and a second team.
    s.native(&[m("team_members", "tm-sam", "create", json!({"team_id": s.team, "user_id": s.sam}))]);
    let (des, _) = tangent_server::seed::create_team(&s.store, &s.admin, "DES", "Design", "#111").unwrap();
    let mk = |team: &str, title: &str, extra: Value| {
        let id = uuid::Uuid::new_v4().to_string();
        let mut data = json!({"team_id": team, "title": title, "description": format!("About {title}")});
        for (k, v) in extra.as_object().unwrap() {
            data[k] = v.clone();
        }
        s.native(&[m("issues", &id, "create", data)]);
        id
    };
    let project = uuid::Uuid::new_v4().to_string();
    s.native(&[m("projects", &project, "create", json!({"name": "Mobile launch", "status": "started", "team_ids": [s.team], "lead_id": s.admin}))]);
    let a = mk(&s.team, "Open one", json!({}));
    let _b = mk(&s.team, "Assigned to Sam", json!({"assignee_id": s.sam, "state_id": s.state("started")}));
    let _c = mk(&s.team, "Done one", json!({"state_id": s.state("completed")}));
    let _d = mk(&s.team, "Canceled one", json!({"state_id": s.state("canceled")}));
    let _e = mk(&s.team, "In a project", json!({"project_id": project}));
    let _f = mk(&des, "Design team issue", json!({}));

    // list_linear_issues with no filter: open, unarchived, newest updates first.
    let list = |filter: Value, first: i64, after: Option<String>| {
        let (http, api, key) = (http.clone(), api.clone(), key.clone());
        async move {
            let mut vars = json!({"filter": filter, "first": first});
            if let Some(a) = after {
                vars["after"] = json!(a);
            }
            let d = linear_query(&http, &api, &key, &issues_query(), vars).await.expect("DoopIssues");
            for i in d["issues"]["nodes"].as_array().unwrap() {
                issue_shape_ok(i).unwrap();
            }
            assert!(d["issues"]["pageInfo"]["hasNextPage"].is_boolean() && opt_str(&d["issues"]["pageInfo"]["endCursor"]));
            d["issues"].clone()
        }
    };
    let open_filter = json!({"state": {"type": {"nin": ["completed", "canceled"]}}});
    let all_open = list(open_filter.clone(), 25, None).await;
    let titles: Vec<&str> = all_open["nodes"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap()).collect();
    assert_eq!(titles.len(), 4, "{titles:?}");
    assert!(!titles.contains(&"Done one") && !titles.contains(&"Canceled one"));
    let updated: Vec<&str> = all_open["nodes"].as_array().unwrap().iter().map(|i| i["updatedAt"].as_str().unwrap()).collect();
    let mut sorted = updated.clone();
    sorted.sort_by(|x, y| y.cmp(x));
    assert_eq!(updated, sorted, "newest updates first");
    let in_project = all_open["nodes"].as_array().unwrap().iter().find(|i| i["title"] == "In a project").unwrap();
    assert_eq!(in_project["project"]["name"], "Mobile launch");

    // team_key, assignee_id, state_type.
    let tng = list(json!({"team": {"key": {"eq": "TNG"}}, "state": {"type": {"nin": ["completed", "canceled"]}}}), 25, None).await;
    assert_eq!(tng["nodes"].as_array().unwrap().len(), 3);
    assert!(tng["nodes"].as_array().unwrap().iter().all(|i| i["team"]["key"] == "TNG"));
    let sams = list(json!({"assignee": {"id": {"eq": s.sam}}, "state": {"type": {"nin": ["completed", "canceled"]}}}), 25, None).await;
    assert_eq!(sams["nodes"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap()).collect::<Vec<_>>(), ["Assigned to Sam"]);
    assert_eq!(sams["nodes"][0]["assignee"]["name"], "Sam Lee");
    let done = list(json!({"state": {"type": {"eq": "completed"}}}), 25, None).await;
    assert_eq!(done["nodes"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap()).collect::<Vec<_>>(), ["Done one"]);
    assert_eq!(done["nodes"][0]["state"]["type"], "completed");

    // Cursor paging, two at a time.
    let p1 = list(open_filter.clone(), 2, None).await;
    assert_eq!(p1["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(p1["pageInfo"]["hasNextPage"], true);
    let p2 = list(open_filter.clone(), 2, p1["pageInfo"]["endCursor"].as_str().map(str::to_string)).await;
    assert_eq!(p2["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(p2["pageInfo"]["hasNextPage"], false);
    let ids: std::collections::HashSet<&str> = p1["nodes"].as_array().unwrap().iter().chain(p2["nodes"].as_array().unwrap()).map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 4, "no repeats across pages");

    // get_linear_issue by identifier and by UUID.
    let ident = ident(&s, &a);
    for id in [ident.clone(), a.clone()] {
        let d = linear_query(&http, &api, key, &issue_query(), json!({"id": id})).await.expect("DoopIssue");
        issue_shape_ok(&d["issue"]).unwrap();
        assert_eq!(d["issue"]["identifier"], json!(ident));
        assert_eq!(d["issue"]["description"], "About Open one");
        assert!(d["issue"]["url"].as_str().unwrap().contains(&ident));
    }
    // An unknown id: Doop's schema allows `issue: null` or the request fails plainly.
    let missing = linear_query(&http, &api, key, &issue_query(), json!({"id": "TNG-999"})).await;
    assert!(matches!(&missing, Ok(d) if d["issue"].is_null()) || matches!(missing, Err(LinearError::Failed(_))), "{missing:?}");

    // automation.ts: teams, then an issue filed by the automation step.
    let teams = linear_query(&http, &api, key, TEAMS, json!({})).await.expect("DoopAutomationTeams");
    let tng_team = teams["teams"]["nodes"].as_array().unwrap().iter().find(|t| t["key"] == "TNG").unwrap().clone();
    assert!(is_str(&tng_team["id"]) && is_str(&tng_team["name"]));
    let made = linear_query(&http, &api, key, AUTOMATION_ISSUE, json!({"input": {"teamId": tng_team["id"], "title": "Review the checkout design", "description": "From a Doop automation\n\nCanvas: https://doop.design/c/EUq6e92D4h"}})).await.expect("DoopAutomationIssue");
    assert_eq!(made["issueCreate"]["success"], true);
    assert!(made["issueCreate"]["issue"]["identifier"].as_str().unwrap().starts_with("TNG-"));
    assert!(reqwest::Url::parse(made["issueCreate"]["issue"]["url"].as_str().unwrap()).is_ok(), "z.url()");

    // A revoked or wrong key reads as Doop's "rejected this key".
    assert_eq!(linear_query(&http, &api, "lin_api_0000000000000000000000000", CONNECTION, json!({})).await, Err(LinearError::Rejected));
}

// ---- previews ------------------------------------------------------------------------------------

const PUBLIC: &str = "CanvasPub1";
const PRIVATE: &str = "CanvasPriv1";

#[derive(Clone, Debug)]
struct Call {
    path: String,
    query: String,
    accept: String,
}

struct MockDoop {
    base: String,
    calls: Arc<Mutex<Vec<Call>>>,
    version: Arc<AtomicU64>,
}

/// A PNG header with a size (enough for the server's size probe and content sniffing).
fn png(w: u32, h: u32, tag: u8) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    b.extend(w.to_be_bytes());
    b.extend(h.to_be_bytes());
    b.extend([8, 6, 0, 0, 0, tag]);
    b
}

impl MockDoop {
    /// Doop's public surface: `/c/<id>` serves its app page (production `index.html`, with a
    /// canvas card for canvases that may be previewed), `/i/<frame>.png` the frame's render.
    async fn start() -> MockDoop {
        let calls: Arc<Mutex<Vec<Call>>> = Arc::default();
        let version = Arc::new(AtomicU64::new(1));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (seen, v) = (calls.clone(), version.clone());
        let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
            let (seen, v) = (seen.clone(), v.load(Ordering::SeqCst));
            async move {
                let accept = headers.get("accept").and_then(|x| x.to_str().ok()).unwrap_or_default().to_string();
                seen.lock().unwrap().push(Call { path: uri.path().to_string(), query: uri.query().unwrap_or_default().to_string(), accept });
                let html = |body: String| (StatusCode::OK, [("content-type", "text/html; charset=utf-8")], body).into_response();
                let generic = r#"<!doctype html><html><head><title>Doop — designed by Agents &amp; Humans</title><meta property="og:title" content="Doop — designed by Agents &amp; Humans" /><meta property="og:description" content="A multiplayer design canvas" /><meta property="og:type" content="website" /></head><body><div id="root"></div></body></html>"#;
                match uri.path() {
                    p if p == format!("/c/{PUBLIC}") => {
                        let title = if v == 1 { "Checkout redesign" } else { "Checkout redesign (v2)" };
                        html(format!(r#"<!doctype html><html><head><meta property="og:title" content="{title}"><meta property="og:image" content="/i/cover01.png"><meta property="og:site_name" content="Doop"></head><body></body></html>"#))
                    }
                    p if p == format!("/c/{PRIVATE}") || p.starts_with("/c/") => html(generic.to_string()),
                    "/i/fr4me01.png" => (StatusCode::OK, [("content-type", "image/png")], png(1600, 1000, v as u8)).into_response(),
                    "/i/cover01.png" => (StatusCode::OK, [("content-type", "image/png")], png(1200, 630, 9)).into_response(),
                    "/i/busy01.png" => (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "10")], "{\"error\":\"renderer busy\"}").into_response(),
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        MockDoop { base, calls, version }
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }
}

async fn embed(s: &Server, token: &str, url: &str) -> (u16, Value) {
    let res = s.http.get(format!("{}/api/embeds", s.base)).query(&[("url", url)]).bearer_auth(token).send().await.unwrap();
    (res.status().as_u16(), body_json(res).await)
}

async fn refresh(s: &Server, token: &str, url: &str) -> (u16, Value) {
    let res = s.http.post(format!("{}/api/embeds/refresh", s.base)).bearer_auth(token).header("content-type", "application/json").body(json!({"url": url}).to_string()).send().await.unwrap();
    (res.status().as_u16(), body_json(res).await)
}

async fn image(s: &Server, token: &str, path: &str) -> (u16, Vec<u8>) {
    let res = s.http.get(format!("{}{path}", s.base)).bearer_auth(token).send().await.unwrap();
    (res.status().as_u16(), res.bytes().await.unwrap().to_vec())
}

async fn put_hosts(s: &Server, token: &str, hosts: Value) -> (u16, Value) {
    let res = s.http.put(format!("{}/api/integrations/doop", s.base)).bearer_auth(token).header("content-type", "application/json").body(json!({"hosts": hosts}).to_string()).send().await.unwrap();
    (res.status().as_u16(), body_json(res).await)
}

/// Doop links preview: a frame as Doop's render of it, a canvas as its page's card image, a
/// private canvas as a plain card (`no_preview`); kept until refreshed; only for people who
/// can see the link; on the workspace's Doop servers, wildcards included; within the embeds
/// rate limit and storage cap, and swept when no longer used.
#[tokio::test]
async fn doop_links_preview_frames_and_canvases() {
    let s = Server::start().await;
    let mock = MockDoop::start().await;
    // Every Doop link goes to the mock (the endpoint override is for test doubles and proxies).
    let res = s.http.put(format!("{}/api/embeds/settings", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(json!({"endpoints": {"doop": mock.base}}).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 200);
    let sam = s.store.create_token(&s.sam, "native").unwrap();
    s.native(&[m("team_members", "tm-sam", "create", json!({"team_id": s.team, "user_id": s.sam}))]);

    // The setting starts with Doop's hosted server.
    let st = body_json(s.http.get(format!("{}/api/integrations/doop", s.base)).bearer_auth(&s.token).send().await.unwrap()).await;
    assert_eq!(st["hosts"], json!(["doop.design"]));
    assert_eq!(st["editable"], true);
    assert_eq!(st["health"]["state"], "available");

    let frame = format!("https://doop.design/c/{PUBLIC}?frame=fr4me01");
    let canvas = format!("https://doop.design/c/{PUBLIC}");
    let private = format!("https://doop.design/c/{PRIVATE}");
    let issue = uuid::Uuid::new_v4().to_string();
    s.native(&[m("issues", &issue, "create", json!({"team_id": s.team, "title": "Design review", "description": format!("The frame:\n\n{frame}&element=btn\n\nThe canvas:\n\n{canvas}\n\nDraft:\n\n{private}\n")}))]);

    // A frame: the canvas page names it, Doop's render is the image.
    let (status, e) = embed(&s, &sam, &frame).await;
    assert_eq!(status, 200, "{e}");
    assert_eq!((e["provider"].as_str(), e["providerName"].as_str(), e["kind"].as_str(), e["status"].as_str()), (Some("doop"), Some("Doop"), Some("design"), Some("ok")));
    assert_eq!(e["url"], json!(frame));
    assert_eq!(e["title"], "Checkout redesign");
    assert_eq!(e["subtitle"], "doop.design");
    assert_eq!((e["imageWidth"].as_i64(), e["imageHeight"].as_i64()), (Some(1600), Some(1000)));
    assert!(e["player"].is_null());
    let calls = mock.calls();
    assert_eq!(calls.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), [format!("/c/{PUBLIC}").as_str(), "/i/fr4me01.png"]);
    assert_eq!(calls[0].query, "frame=fr4me01");
    assert!(calls[0].accept.contains("text/html") && calls[1].accept.contains("image/png"));
    let (st_img, bytes) = image(&s, &sam, e["image"].as_str().unwrap()).await;
    assert_eq!((st_img, bytes), (200, png(1600, 1000, 1)));
    // Kept: another look (another spelling) contacts nobody.
    mock.clear();
    let (_, again) = embed(&s, &s.token, &format!("{frame}&element=btn")).await;
    assert_eq!(again["image"], e["image"]);
    assert!(mock.calls().is_empty());

    // A canvas: its card image.
    let (status, c) = embed(&s, &sam, &canvas).await;
    assert_eq!(status, 200, "{c}");
    assert_eq!((c["title"].as_str(), c["imageWidth"].as_i64()), (Some("Checkout redesign"), Some(1200)));
    assert_eq!(mock.calls().iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), [format!("/c/{PUBLIC}").as_str(), "/i/cover01.png"]);

    // A private canvas: Doop serves only its generic page, so there is no preview; the apps draw
    // a plain card. No image is fetched and Doop's generic title is not taken for the canvas's.
    mock.clear();
    let (status, p) = embed(&s, &sam, &private).await;
    assert_eq!(status, 200, "{p}");
    assert_eq!((p["status"].as_str(), p["error"]["code"].as_str()), (Some("error"), Some("no_preview")));
    assert!(p["image"].is_null() && p["title"].is_null());
    assert_eq!(p["providerName"], "Doop");
    assert_eq!(mock.calls().iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), [format!("/c/{PRIVATE}").as_str()]);

    // A frame Doop has no render of (deleted): no_preview too.
    let gone = format!("https://doop.design/c/{PRIVATE}?frame=gone01");
    s.native(&[m("comments", "c-gone", "create", json!({"issue_id": issue, "body": gone.clone()}))]);
    let (_, g) = embed(&s, &sam, &gone).await;
    assert_eq!(g["error"]["code"], "no_preview", "{g}");
    // A busy renderer reads plainly, and nothing of Doop's text is shown.
    let busy = format!("https://doop.design/c/{PUBLIC}?frame=busy01");
    s.native(&[m("comments", "c-busy", "create", json!({"issue_id": issue, "body": busy.clone()}))]);
    let (_, b) = embed(&s, &sam, &busy).await;
    assert_eq!(b["error"]["code"], "busy");
    assert!(!b.to_string().contains("renderer busy"));

    // Refresh: the design changed in Doop.
    mock.version.store(2, Ordering::SeqCst);
    let (status, r) = refresh(&s, &sam, &frame).await;
    assert_eq!(status, 200, "{r}");
    assert_eq!((r["title"].as_str(), r["refreshes"].as_i64()), (Some("Checkout redesign (v2)"), Some(1)));
    assert_ne!(r["image"], e["image"]);
    assert_eq!(image(&s, &sam, r["image"].as_str().unwrap()).await, (200, png(1600, 1000, 2)));
    assert_eq!(image(&s, &sam, e["image"].as_str().unwrap()).await.0, 404, "the old snapshot is dropped");

    // Who sees what: a guest outside the team, a link nobody posted, a traversal-shaped id.
    let gus = s.store.create_user("Gus Guest", Some("gus@example.com"), "#999999").unwrap();
    tangent_server::auth::set_role(&s.store, &gus, "guest").unwrap();
    let gus_token = s.store.create_token(&gus, "native").unwrap();
    mock.clear();
    assert_eq!(embed(&s, &gus_token, &frame).await.0, 404, "outside the team the preview does not exist");
    assert_eq!(image(&s, &gus_token, r["image"].as_str().unwrap()).await.0, 404);
    assert_eq!(embed(&s, &sam, &format!("https://doop.design/c/{PUBLIC}?frame=nobody01")).await.0, 404);
    assert_eq!(embed(&s, &sam, "https://doop.design/c/..%2F..%2Fapi%2Fx?frame=a").await.0, 422);
    assert_eq!(embed(&s, &sam, &format!("https://doop.design/c/{PUBLIC}?frame=a%2Fb")).await.0, 422);
    assert!(mock.calls().is_empty(), "nothing reached Doop: {:?}", mock.calls());
    // Guests learn the hosts (to draw links), not the workspace's apps; they can't change them.
    let gst = body_json(s.http.get(format!("{}/api/integrations/doop", s.base)).bearer_auth(&gus_token).send().await.unwrap()).await;
    assert_eq!(gst["hosts"], json!(["doop.design"]));
    assert!(gst.get("apps").is_none() && gst["editable"] == false);
    assert_eq!(put_hosts(&s, &gus_token, json!(["x.example.com"])).await.0, 403);

    // Team servers from Doop's launch flow: a wildcard.
    let team_link = format!("https://acme-doop.example.com/c/{PUBLIC}?frame=fr4me01");
    s.native(&[m("comments", "c-team", "create", json!({"issue_id": issue, "body": team_link.clone()}))]);
    assert_eq!(embed(&s, &sam, &team_link).await.0, 422, "not a Doop server yet");
    for bad in [json!(["*"]), json!(["*.ca"]), json!(["doop.example.com/c/x"]), json!("doop.example.com")] {
        assert_eq!(put_hosts(&s, &s.token, bad.clone()).await.0, 400, "{bad}");
    }
    let (status, saved) = put_hosts(&s, &s.token, json!(["doop.design", "*-doop.example.com", "DOOP.design"])).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["hosts"], json!(["doop.design", "*-doop.example.com"]));
    let (status, t) = embed(&s, &sam, &team_link).await;
    assert_eq!((status, t["status"].as_str()), (200, Some("ok")), "{t}");
    assert_eq!(t["subtitle"], "acme-doop.example.com");
    assert_eq!(embed(&s, &sam, &format!("https://a.b-doop.example.com/c/{PUBLIC}")).await.0, 422);
    let audited: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type = 'integration.doop_hosts_changed'", [], |r| r.get(0))).unwrap_or(-1);
    assert_eq!(audited, 1, "the change is audited once");
    assert!(tangent_server::audit::EVENT_TYPES.iter().any(|(k, _)| *k == "integration.doop_hosts_changed"));
    // Back to the default.
    let (_, reset) = put_hosts(&s, &s.token, Value::Null).await;
    assert_eq!(reset["hosts"], json!(["doop.design"]));

    // Rate limit: each person's vendor fetches are counted together with every other preview.
    s.store.with_conn(|c| tangent_server::audit::set_setting(c, "embeds_fetches_per_window", Some("1"))).unwrap();
    let canvas_page = format!("https://doop.design/c/{PUBLIC}?page=pg02");
    s.native(&[m("comments", "c-page", "create", json!({"issue_id": issue, "body": canvas_page.clone()}))]);
    assert_eq!(embed(&s, &sam, &canvas_page).await.0, 429, "Sam has used his fetches");
    let (ok_status, pg) = embed(&s, &s.token, &canvas_page).await;
    assert_eq!(ok_status, 200, "{pg}");
    assert_eq!(pg["url"], json!(canvas_page));
    s.store.with_conn(|c| tangent_server::audit::set_setting(c, "embeds_fetches_per_window", None)).unwrap();

    // Storage cap: past it, the least recently viewed snapshot goes.
    let used: i64 = s.store.with_conn(|c| c.query_row("SELECT SUM(length(bytes)) FROM link_embed_images", [], |r| r.get(0))).unwrap();
    s.store.with_conn(|c| tangent_server::audit::set_setting(c, "embeds_storage_max_bytes", Some(&(used - 1).to_string()))).unwrap();
    let (_, fresh) = refresh(&s, &s.token, &canvas).await;
    assert_eq!(fresh["status"], "ok");
    let kept: i64 = s.store.with_conn(|c| c.query_row("SELECT SUM(length(bytes)) FROM link_embed_images", [], |r| r.get(0))).unwrap();
    assert!(kept < used, "something was evicted ({kept} of {used})");
    s.store.with_conn(|c| tangent_server::audit::set_setting(c, "embeds_storage_max_bytes", None)).unwrap();

    // Cleanup: the frame link leaves the description; the hourly sweep drops its snapshot.
    s.native(&[m("issues", &issue, "update", json!({"description": "Nothing linked here any more."}))]);
    assert!(tangent_server::embeds::sweep(&s.store) >= 2);
    let left: Vec<String> = s.store.with_conn(|c| c.prepare("SELECT key FROM link_embeds ORDER BY key")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()).unwrap();
    assert!(!left.contains(&frame) && !left.contains(&canvas) && !left.contains(&private), "{left:?}");
    assert!(left.contains(&team_link) || left.contains(&canvas_page), "links still in comments stay: {left:?}");
}
