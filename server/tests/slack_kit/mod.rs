//! Test kit for the Slack connector: a mock Slack Web API on a local port, signed Events API and
//! interactivity requests built from the fixtures in tests/fixtures/slack/, and a workspace with
//! Slack installed through the real OAuth callback. Used by tests/slack.rs and the directory
//! suite (DIR-171).
#![allow(dead_code)]

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tangent_server::chat::{self, slack::SlackConfig};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

pub const SECRET: &str = "slack-signing-secret-for-tests";
pub const WORKSPACE: &str = "T0ACME";
pub const PUBLIC_URL: &str = "http://tangent.test";

/// One Web API call the mock received: the method and its parameters (JSON or form body).
#[derive(Clone, Debug)]
pub struct Call {
    pub method: String,
    pub body: Value,
    pub token: Option<String>,
    /// When the call arrived.
    pub at: std::time::Instant,
}

#[derive(Default)]
pub struct MockState {
    pub calls: Mutex<Vec<Call>>,
    /// Override `oauth.v2.access`'s granted scopes.
    pub scope: Mutex<Option<String>>,
    /// Answer every Web API call this much later (a slow Slack).
    pub delay: Mutex<Option<std::time::Duration>>,
    /// Methods that answer `ok: false`.
    pub failing: Mutex<Vec<String>>,
    /// Methods that answer this much later (only them).
    pub slow: Mutex<HashMap<String, std::time::Duration>>,
    /// Fields that replace `oauth.v2.access`'s (another workspace: `team`, `access_token`, …).
    pub oauth: Mutex<Option<Value>>,
    /// Messages `conversations.history` / `conversations.replies` know, by ts (Asks in Slack).
    pub messages: Mutex<HashMap<String, Value>>,
    /// A channel's history (`conversations.history` without `latest`), newest first, by channel id.
    pub history: Mutex<HashMap<String, Vec<Value>>>,
    /// `conversations.info` answers by channel id, over the built-in names.
    pub channels: Mutex<HashMap<String, Value>>,
    /// The mock's own address (upload URLs and file downloads point back at it).
    pub base: Mutex<String>,
    counter: Mutex<u64>,
}

pub fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/slack/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

async fn web_api(State(st): State<Arc<MockState>>, Path(method): Path<String>, headers: axum::http::HeaderMap, body: Bytes) -> axum::Json<Value> {
    let ct = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let params: Value = if ct.starts_with("application/json") {
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    } else {
        let map: HashMap<String, String> = serde_urlencoded::from_bytes(&body).unwrap_or_default();
        json!(map)
    };
    let token = headers.get("authorization").and_then(|v| v.to_str().ok()).map(|v| v.trim_start_matches("Bearer ").to_string());
    st.calls.lock().unwrap().push(Call { method: method.clone(), body: params.clone(), token, at: std::time::Instant::now() });
    let delay = (*st.delay.lock().unwrap()).or_else(|| st.slow.lock().unwrap().get(&method).copied());
    if let Some(d) = delay {
        tokio::time::sleep(d).await;
    }
    let next = {
        let mut c = st.counter.lock().unwrap();
        *c += 1;
        *c
    };
    if st.failing.lock().unwrap().contains(&method) {
        return axum::Json(json!({ "ok": false, "error": "channel_not_found" }));
    }
    let out = match method.as_str() {
        "oauth.v2.access" => {
            let mut f = fixture("oauth_access");
            if let Some(s) = st.scope.lock().unwrap().clone() {
                f["scope"] = json!(s);
            }
            if let Some(Value::Object(o)) = st.oauth.lock().unwrap().clone() {
                for (k, v) in o {
                    f[k] = v;
                }
            }
            f
        }
        "chat.postMessage" => json!({ "ok": true, "channel": params["channel"], "ts": format!("1765239{next:03}.000100"), "message": { "text": params["text"] } }),
        "chat.getPermalink" => json!({
            "ok": true, "channel": params["channel"],
            "permalink": format!("https://acme.slack.com/archives/{}/p{}", params["channel"].as_str().unwrap_or(""), params["message_ts"].as_str().unwrap_or("").replace('.', "")),
        }),
        "users.info" => {
            let users = fixture("users_info");
            match users.get(params["user"].as_str().unwrap_or_default()) {
                Some(u) => json!({ "ok": true, "user": u }),
                None => json!({ "ok": false, "error": "user_not_found" }),
            }
        }
        "conversations.list" => json!({ "ok": true, "channels": [
            { "id": "C0SUPPORT", "name": "support" }, { "id": "C0ENG", "name": "eng" }, { "id": "C0LAUNCH", "name": "launch" }, { "id": "C0HELP", "name": "help-desk" }
        ] }),
        "views.open" => json!({ "ok": true, "view": { "id": "V0OPENED" } }),
        "conversations.create" => json!({ "ok": true, "channel": { "id": format!("C0PROJ{next:03}"), "name": params["name"] } }),
        "conversations.rename" => json!({ "ok": true, "channel": { "id": params["channel"], "name": params["name"] } }),
        "conversations.history" if params["latest"].is_null() => {
            let oldest: f64 = params["oldest"].as_str().and_then(|o| o.parse().ok()).unwrap_or(0.0);
            let list = st.history.lock().unwrap().get(params["channel"].as_str().unwrap_or_default()).cloned().unwrap_or_default();
            json!({ "ok": true, "messages": list.into_iter().filter(|m| m["ts"].as_str().and_then(|t| t.parse::<f64>().ok()).unwrap_or(0.0) > oldest).collect::<Vec<_>>() })
        }
        "conversations.history" | "conversations.replies" => {
            let wanted = params["latest"].as_str().or(params["ts"].as_str()).unwrap_or_default().to_string();
            match st.messages.lock().unwrap().get(&wanted) {
                Some(m) => json!({ "ok": true, "messages": [m] }),
                None => json!({ "ok": true, "messages": [] }),
            }
        }
        "conversations.open" => json!({ "ok": true, "channel": { "id": format!("D0{}", params["users"].as_str().unwrap_or("X")) } }),
        "files.getUploadURLExternal" => json!({ "ok": true, "upload_url": format!("{}/file.upload", st.base.lock().unwrap()), "file_id": "F0UP" }),
        "conversations.info" if st.channels.lock().unwrap().contains_key(params["channel"].as_str().unwrap_or_default()) => {
            json!({ "ok": true, "channel": st.channels.lock().unwrap()[params["channel"].as_str().unwrap_or_default()].clone() })
        }
        "conversations.info" => {
            let names = [("C0SUPPORT", "support"), ("C0ENG", "eng"), ("C0LAUNCH", "launch"), ("C0HELP", "help-desk"), ("C0ASKB", "ask-beta")];
            match names.iter().find(|(id, _)| params["channel"] == *id) {
                Some((id, name)) => json!({ "ok": true, "channel": { "id": id, "name": name } }),
                None => json!({ "ok": false, "error": "channel_not_found" }),
            }
        }
        _ => json!({ "ok": true }),
    };
    axum::Json(out)
}

pub struct Mock {
    pub url: String,
    pub state: Arc<MockState>,
}

impl Mock {
    pub fn calls(&self, method: &str) -> Vec<Call> {
        self.state.calls.lock().unwrap().iter().filter(|c| c.method == method).cloned().collect()
    }

    pub fn clear(&self) {
        self.state.calls.lock().unwrap().clear();
    }

    pub fn all(&self) -> Vec<Call> {
        self.state.calls.lock().unwrap().clone()
    }
}

pub async fn mock() -> Mock {
    let state = Arc::new(MockState::default());
    let app = Router::new()
        .route("/{method}", axum::routing::post(web_api))
        // A file Slack hosts (`url_private_download`), fetched with the bot token.
        .route("/files/{name}", axum::routing::get(|| async { (StatusCode::OK, [("content-type", "image/png")], b"\x89PNG\r\n\x1a\nfake".to_vec()) }))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    *state.base.lock().unwrap() = format!("http://{addr}");
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Mock { url: format!("http://{addr}"), state }
}

pub fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

pub struct App {
    pub router: Router,
    pub store: Arc<Store>,
    pub config: Arc<Config>,
    pub mock: Mock,
    pub admin: String,
    pub admin_token: String,
    pub team: String,
    pub states: Vec<(String, String)>,
}

pub fn config(mock: &Mock) -> Config {
    let mut config = Config::new(PUBLIC_URL);
    config.slack = SlackConfig {
        client_id: Some("1234.5678".into()),
        client_secret: Some("client-secret".into()),
        signing_secret: Some(SECRET.into()),
        api_url: mock.url.clone(),
        retries: vec![],
        ..Default::default()
    };
    config
}

/// A workspace with team TNG and issues TNG-1 … TNG-3, Ada (owner, ada@example.com), and Slack
/// not yet installed.
pub async fn app_uninstalled() -> App {
    let mock = mock().await;
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let admin_token = store.create_token(&admin, "test").unwrap();
    let (team, states) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    for n in 1..=3 {
        store.mutate(&admin, None, &[m("issues", &format!("i{n}"), "create", json!({"team_id": team, "title": format!("Issue {n}")}))]).unwrap();
    }
    let config = config(&mock);
    let store = Arc::new(store);
    let router = router_with(store.clone(), config.clone());
    App { router, store, config: Arc::new(config), mock, admin, admin_token, team, states }
}

/// `app_uninstalled`, then installed through the OAuth callback, with the poster started.
pub async fn app() -> App {
    let app = app_uninstalled().await;
    app.install().await;
    chat::notify::start(&app.store);
    app.mock.clear();
    app
}

pub async fn body(res: axum::response::Response) -> (StatusCode, Value, String) {
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes).to_string();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), text)
}

impl App {
    pub fn state(&self, name: &str) -> String {
        self.states.iter().find(|(n, _)| n == name).unwrap().1.clone()
    }

    pub fn now_secs(&self) -> i64 {
        self.store.now_ms() / 1000
    }

    /// Send a request and wait for the background work it started (Slack callbacks answer at
    /// once and do their Web API calls afterwards).
    pub async fn send(&self, req: Request<Body>) -> (StatusCode, Value, String) {
        let out = body(self.router.clone().oneshot(req).await.unwrap()).await;
        self.config.slack.tasks.settle().await;
        out
    }

    /// A Tangent API call with `token`.
    pub async fn api(&self, method: &str, path: &str, token: &str, json_body: Option<Value>) -> (StatusCode, Value, String) {
        let mut b = Request::builder().method(method).uri(path).header("authorization", format!("Bearer {token}"));
        let body = match json_body {
            Some(v) => {
                b = b.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        self.send(b.body(body).unwrap()).await
    }

    /// A request Slack signed with the test secret (or `secret`), at `ts`.
    pub fn signed_with(&self, path: &str, content_type: &str, body: Vec<u8>, secret: &str, ts: i64) -> Request<Body> {
        let ts = ts.to_string();
        let sig = chat::sign_v0(secret, &ts, &body);
        Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", content_type)
            .header("x-slack-request-timestamp", ts)
            .header("x-slack-signature", sig)
            .body(Body::from(body))
            .unwrap()
    }

    pub async fn event(&self, payload: &Value) -> (StatusCode, Value, String) {
        let req = self.signed_with("/api/slack/events", "application/json", payload.to_string().into_bytes(), SECRET, self.now_secs());
        self.send(req).await
    }

    pub async fn interaction(&self, payload: &Value) -> (StatusCode, Value, String) {
        let form = serde_urlencoded::to_string([("payload", payload.to_string())]).unwrap();
        let req = self.signed_with("/api/slack/interactions", "application/x-www-form-urlencoded", form.into_bytes(), SECRET, self.now_secs());
        self.send(req).await
    }

    /// Install through `POST /api/slack/install` and the OAuth callback, as Ada.
    pub async fn install(&self) -> (StatusCode, Value, String) {
        let (status, out, _) = self.api("POST", "/api/slack/install", &self.admin_token, None).await;
        assert_eq!(status, StatusCode::OK, "{out}");
        let url = out["url"].as_str().unwrap().to_string();
        let state = url.split("state=").nth(1).unwrap().split('&').next().unwrap().to_string();
        let req = Request::builder().uri(format!("/api/slack/oauth/callback?code=c0de&state={state}")).body(Body::empty()).unwrap();
        self.send(req).await
    }

    /// Only admins manage integrations (the default lets members), and initiatives are on.
    pub async fn admins_manage_integrations(&self) {
        let (s, out, _) = self.api("PUT", "/api/workspace/permissions", &self.admin_token, Some(json!({"manage_integrations": "admin"}))).await;
        assert_eq!(s, StatusCode::OK, "{out}");
    }

    pub async fn enable_initiatives(&self) {
        let (s, out, _) = self.api("PUT", "/api/workspace/initiatives", &self.admin_token, Some(json!({"enabled": true}))).await;
        assert_eq!(s, StatusCode::OK, "{out}");
    }

    /// Run the outbound poster over everything written since the last run.
    pub async fn dispatch(&self) -> usize {
        chat::notify::dispatch_pending(&self.store, &self.config).await
    }

    pub fn issue(&self, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::ISSUES, id).unwrap().unwrap())
    }

    pub fn query(&self, sql: &str) -> Vec<Vec<Value>> {
        self.store.with_conn(|c| {
            let mut stmt = c.prepare(sql).unwrap();
            let n = stmt.column_count();
            stmt.query_map([], |r| Ok((0..n).map(|i| r.get::<_, rusqlite::types::Value>(i).map(|v| match v {
                rusqlite::types::Value::Null => Value::Null,
                rusqlite::types::Value::Integer(i) => json!(i),
                rusqlite::types::Value::Real(f) => json!(f),
                rusqlite::types::Value::Text(t) => json!(t),
                rusqlite::types::Value::Blob(_) => json!("<blob>"),
            }).unwrap()).collect::<Vec<_>>()))
            .unwrap()
            .map(Result::unwrap)
            .collect()
        })
    }

    /// The newest issue's id.
    pub fn newest_issue(&self) -> Value {
        let id = self.query("SELECT id FROM issues ORDER BY created_at DESC, rowid DESC LIMIT 1")[0][0].as_str().unwrap().to_string();
        self.issue(&id)
    }

    pub fn identifier(&self, issue: &Value) -> String {
        self.store.with_conn(|c| tangent_server::lookup::identifier(c, issue))
    }
}

/// The view_submission fixture, for `team`.
pub fn submission(team: &str) -> Value {
    let mut v = fixture("view_submission");
    v["view"]["state"]["values"]["team"]["team"]["selected_option"]["value"] = json!(team);
    v
}

/// A message event in a channel (`thread` for a reply).
pub fn message_event(event_id: &str, channel: &str, user: &str, ts: &str, thread: Option<&str>, text: &str) -> Value {
    let mut e = json!({ "type": "message", "channel": channel, "user": user, "text": text, "ts": ts, "event_ts": ts, "channel_type": "channel" });
    if let Some(t) = thread {
        e["thread_ts"] = json!(t);
    }
    json!({ "token": "unused", "team_id": WORKSPACE, "api_app_id": "A0TANGENT", "event": e, "type": "event_callback", "event_id": event_id, "event_time": 1765229100 })
}

pub fn mention_event(event_id: &str, channel: &str, user: &str, ts: &str, thread: Option<&str>, text: &str) -> Value {
    let mut v = fixture("event_app_mention");
    v["event_id"] = json!(event_id);
    v["event"]["channel"] = json!(channel);
    v["event"]["user"] = json!(user);
    v["event"]["ts"] = json!(ts);
    v["event"]["text"] = json!(format!("<@U0BOT> {text}"));
    if let Some(t) = thread {
        v["event"]["thread_ts"] = json!(t);
    }
    v
}
