//! The AI gateway (AI-17..21, AI-58) and usage, limits and blocking (BILL-01..05), against a
//! local mock provider. No test calls a real model.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, Uri};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, ai, router_full, seed};
use tower::ServiceExt;

/// 2026-12-08T12:00:00Z, a Tuesday.
const T0: i64 = 1_796_731_200_000;
const DAY: i64 = 86_400_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

#[derive(Clone, Debug)]
struct Seen {
    path: String,
    headers: HeaderMap,
    body: Value,
}

/// A provider that answers the Responses, Messages and chat-completions shapes with 1,000 input
/// and 500 output tokens, and refuses keys containing "bad".
async fn mock() -> (String, Arc<Mutex<Vec<Seen>>>) {
    let seen = Arc::new(Mutex::new(vec![]));
    let s = seen.clone();
    let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap, body: String| {
        let s = s.clone();
        async move {
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            s.lock().unwrap().push(Seen { path: uri.path().to_string(), headers: headers.clone(), body: body.clone() });
            let key = headers.get("x-api-key").or_else(|| headers.get("authorization")).and_then(|v| v.to_str().ok()).unwrap_or("");
            if key.contains("bad") {
                return (StatusCode::UNAUTHORIZED, axum::Json(json!({"error": {"message": "invalid key"}})));
            }
            if key.contains("slow") {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
            let path = uri.path();
            let answer = if path.ends_with("/responses") {
                json!({"output": [{"type": "message", "content": [{"type": "output_text", "text": "from responses"}]}], "usage": {"input_tokens": 1000, "output_tokens": 500}})
            } else if path.ends_with("/messages") {
                json!({"content": [{"type": "text", "text": "from messages"}], "usage": {"input_tokens": 1000, "output_tokens": 500}})
            } else {
                json!({"choices": [{"message": {"content": "from chat"}}], "usage": {"prompt_tokens": 1000, "completion_tokens": 500}})
            };
            (StatusCode::OK, axum::Json(answer))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    tok: std::collections::HashMap<String, String>,
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#333").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let gus = store.create_user("Gus Guest", Some("gus@example.com"), "#444").unwrap();
    auth::set_role(&store, &gus, "guest").unwrap();
    let pia = store.create_user("Pia Member", Some("pia@example.com"), "#555").unwrap();
    auth::set_role(&store, &pia, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": tng, "user_id": mia}))]).unwrap();
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    // The mock provider is on loopback: these tests run as an operator who allows that.
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let auth = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    let router = router_full(store.clone(), Config::new("http://tangent.test"), auth);
    App { router, store, owner, mia, gus, pia, tng, tok }
}

impl App {
    async fn raw(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, String) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.tok[user]))
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, text) = self.raw(user, method, path, body).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&self, user: &str, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(user, method, path, Some(body)).await;
        assert!(s.is_success(), "{method} {path} -> {s}: {v}");
        v
    }

    async fn connect(&self, body: Value) -> String {
        self.ok(&self.owner, "POST", "/api/ai/providers", body).await["id"].as_str().unwrap().to_string()
    }

    async fn run(&self, user: &str, body: Value) -> (StatusCode, Value) {
        self.send(user, "POST", "/api/ai/run", Some(body)).await
    }
}

// ---- AI-18, AI-19, AI-20, AI-58: each provider kind over HTTP -----------------------------------

#[tokio::test]
async fn provider_settings_are_admin_only_and_keys_never_leave_the_server() {
    let a = app();
    let (base, _) = mock().await;
    for u in [&a.mia, &a.gus] {
        let (s, _) = a.send(u, "GET", "/api/ai/settings", None).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, _) = a.send(u, "POST", "/api/ai/providers", Some(json!({"kind": "anthropic", "api_key": "sk-x"}))).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
    }
    let id = a.connect(json!({"kind": "anthropic", "name": "Our Anthropic org", "api_key": "sk-ant-very-secret", "base_url": base})).await;
    let (_, text) = a.raw(&a.owner, "GET", "/api/ai/settings", None).await;
    assert!(!text.contains("very-secret"), "the key is never returned: {text}");
    let settings: Value = serde_json::from_str(&text).unwrap();
    let p = &settings["providers"][0];
    assert_eq!((p["id"].as_str(), p["has_key"].as_bool(), p["family"].as_str()), (Some(id.as_str()), Some(true), Some("anthropic")));
    // Sealed at rest.
    let stored: String = a.store.with_conn(|c| c.query_row("SELECT api_key FROM ai_providers", [], |r| r.get(0))).unwrap();
    assert!(stored.starts_with("v1:") && !stored.contains("very-secret"));
    // Leaving the key out of an edit keeps it.
    a.ok(&a.owner, "PATCH", &format!("/api/ai/providers/{id}"), json!({"name": "Renamed"})).await;
    let (s, _) = a.run(&a.mia, json!({"feature": "coding", "prompt": "hi"})).await;
    assert_eq!(s, StatusCode::CREATED);
    // Missing fields are refused.
    let (s, v) = a.send(&a.owner, "POST", "/api/ai/providers", Some(json!({"kind": "bedrock", "api_key": "k"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = a.send(&a.owner, "POST", "/api/ai/providers", Some(json!({"kind": "openai"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Guests cannot start agent work.
    let (s, _) = a.run(&a.gus, json!({"feature": "coding", "prompt": "hi"})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn each_provider_kind_calls_its_endpoint_with_its_credentials() {
    let a = app();
    let (base, seen) = mock().await;
    let last = |seen: &Arc<Mutex<Vec<Seen>>>| seen.lock().unwrap().last().cloned().unwrap();

    // AI-19: the workspace's own Anthropic key, Messages API.
    a.connect(json!({"kind": "anthropic", "api_key": "sk-ant-1", "base_url": base})).await;
    let (s, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "fix the bug", "team_id": a.tng})).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!((v["text"].as_str(), v["model"].as_str()), (Some("from messages"), Some("claude-opus-5-5")), "Auto picks the recommended Claude model");
    assert_eq!(v["usage"]["cost_micros"], 14_000, "1,000 in at $4/M + 500 out at $20/M");
    let r = last(&seen);
    assert_eq!(r.path, "/v1/messages");
    assert_eq!(r.headers["x-api-key"], "sk-ant-1");
    assert_eq!(r.headers["anthropic-version"], ai::providers::ANTHROPIC_VERSION);
    assert_eq!((r.body["model"].as_str(), r.body["messages"][0]["content"].as_str()), (Some("claude-opus-5-5"), Some("fix the bug")));

    // AI-20: Amazon Bedrock (here at a custom base standing in for bedrock-mantle.{region}),
    // bearer key, `anthropic.` model ids. It replaces the Anthropic connection for the family.
    let bedrock = a.connect(json!({"kind": "bedrock", "region": "eu-west-1", "api_key": "bedrock-key", "base_url": format!("{base}/anthropic")})).await;
    let settings = a.ok(&a.owner, "GET", "/api/ai/settings", json!({})).await;
    let enabled: Vec<&str> = settings["providers"].as_array().unwrap().iter().filter(|p| p["enabled"] == true).map(|p| p["kind"].as_str().unwrap()).collect();
    assert_eq!(enabled, vec!["bedrock"], "one connection per model family");
    a.run(&a.mia, json!({"feature": "coding", "prompt": "hi"})).await;
    let r = last(&seen);
    assert_eq!(r.path, "/anthropic/v1/messages");
    assert_eq!(r.headers["authorization"], "Bearer bedrock-key");
    assert_eq!(r.body["model"], "anthropic.claude-opus-5-5");
    // Without a base URL Bedrock targets the region's Messages endpoint.
    let c = ai::providers::Draft { kind: Some("bedrock".into()), region: Some("us-west-2".into()), api_key: Some("k".into()), ..Default::default() }.config(None).unwrap();
    assert_eq!(c.endpoint().unwrap(), "https://bedrock-mantle.us-west-2.api.aws/anthropic/v1/messages");
    a.ok(&a.owner, "DELETE", &format!("/api/ai/providers/{bedrock}"), json!({})).await;

    // AI-18: OpenAI's Responses API (or any endpoint speaking it), picked by the model choice.
    a.connect(json!({"kind": "openai", "api_key": "sk-openai", "base_url": format!("{base}/v1")})).await;
    a.ok(&a.owner, "PUT", "/api/ai/settings", json!({"coding_model": "gpt-5-codex"})).await;
    let (_, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "write tests", "system": "Be brief."})).await;
    assert_eq!((v["text"].as_str(), v["usage"]["cost_micros"].as_i64()), (Some("from responses"), Some(6_250)));
    let r = last(&seen);
    assert_eq!(r.path, "/v1/responses");
    assert_eq!(r.headers["authorization"], "Bearer sk-openai");
    assert_eq!((r.body["model"].as_str(), r.body["instructions"].as_str(), r.body["input"][0]["content"].as_str()), (Some("gpt-5-codex"), Some("Be brief."), Some("write tests")));

    // AI-58: open-weight models are off until an admin enables one.
    a.connect(json!({"kind": "openai_compatible", "name": "Local GLM", "base_url": format!("{base}/v1")})).await;
    let (s, v) = a.send(&a.owner, "PUT", "/api/ai/settings", Some(json!({"coding_model": "glm-4.6"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    a.ok(&a.owner, "POST", "/api/ai/models", json!({"id": "glm-4.6", "enabled": true})).await;
    let settings = a.ok(&a.owner, "PUT", "/api/ai/settings", json!({"coding_model": "glm-4.6"})).await;
    assert_eq!((settings["resolved"]["model"].as_str(), settings["resolved"]["family"].as_str()), (Some("glm-4.6"), Some("open_weight")));
    let (_, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "refactor"})).await;
    assert_eq!((v["text"].as_str(), v["usage"]["cost_micros"].as_i64()), (Some("from chat"), Some(1_700)));
    let r = last(&seen);
    assert_eq!(r.path, "/v1/chat/completions");
    assert!(r.headers.get("authorization").is_none(), "no key configured, none sent");
    assert_eq!(r.body["model"], "glm-4.6");
    // Switching the chosen open-weight model off sends the workspace back to Auto.
    let v = a.ok(&a.owner, "POST", "/api/ai/models", json!({"id": "glm-4.6", "enabled": false})).await;
    assert_eq!(v["settings"]["coding_model"], "auto");
    // Admins can add their own open-weight model with its price.
    let v = a.ok(&a.owner, "POST", "/api/ai/models", json!({"id": "z-ai/glm-5", "family": "open_weight", "label": "GLM 5", "input_per_mtok": 1.0, "output_per_mtok": 3.0})).await;
    assert_eq!((v["model"]["open_weight"].as_bool(), v["model"]["enabled"].as_bool()), (Some(true), Some(true)));
}

// ---- AI-17: workspace model choice --------------------------------------------------------------

#[tokio::test]
async fn the_coding_model_choice_routes_new_work() {
    let a = app();
    let (base, seen) = mock().await;
    // Nothing connected: no agent work, a clear message.
    let (s, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "hi"})).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    a.connect(json!({"kind": "anthropic", "api_key": "k", "base_url": base})).await;
    // A model of a family without a connection cannot route.
    a.ok(&a.owner, "PUT", "/api/ai/settings", json!({"coding_model": "gpt-5"})).await;
    let (s, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "hi"})).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert!(v["error"]["message"].as_str().unwrap().contains("No connection serves GPT-5"), "{v}");
    a.ok(&a.owner, "PUT", "/api/ai/settings", json!({"coding_model": "claude-sonnet-5-5"})).await;
    let (_, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "hi"})).await;
    assert_eq!(v["model"], "claude-sonnet-5-5");
    assert_eq!(seen.lock().unwrap().last().unwrap().body["model"], "claude-sonnet-5-5");
    let (s, _) = a.send(&a.owner, "PUT", "/api/ai/settings", Some(json!({"coding_model": "no-such-model"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = a.send(&a.mia, "PUT", "/api/ai/settings", Some(json!({"coding_model": "auto"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

// ---- AI-21: test button, changes affect only new sessions ----------------------------------------

#[tokio::test]
async fn test_connection_and_changes_apply_only_to_new_sessions() {
    let a = app();
    let (base1, seen1) = mock().await;
    let (base2, seen2) = mock().await;
    // Test before saving, then after.
    let v = a.ok(&a.owner, "POST", "/api/ai/providers/test", json!({"kind": "anthropic", "api_key": "bad-key", "base_url": base1})).await;
    assert_eq!(v["ok"], false);
    assert!(v["message"].as_str().unwrap().contains("401"), "{v}");
    let v = a.ok(&a.owner, "POST", "/api/ai/providers/test", json!({"kind": "anthropic", "api_key": "good", "base_url": base1})).await;
    assert_eq!((v["ok"].as_bool(), v["model"].as_str()), (Some(true), Some("claude-opus-5-5")));
    let id = a.connect(json!({"kind": "anthropic", "api_key": "good", "base_url": base1})).await;
    let v = a.ok(&a.owner, "POST", &format!("/api/ai/providers/{id}/test"), json!({})).await;
    assert_eq!(v["ok"], true);
    let settings = a.ok(&a.owner, "GET", "/api/ai/settings", json!({})).await;
    assert_eq!(settings["providers"][0]["last_test_ok"], true);

    // A session starts on the first endpoint.
    let (_, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "step one"})).await;
    let session = v["session_id"].as_str().unwrap().to_string();
    assert_eq!(seen1.lock().unwrap().len(), 4, "two draft tests (one refused), one saved test, one run");

    // The admin moves the connection to another endpoint and key.
    a.ok(&a.owner, "PATCH", &format!("/api/ai/providers/{id}"), json!({"base_url": base2, "api_key": "other"})).await;
    // The running session keeps what it started with...
    a.ok(&a.mia, "POST", &format!("/api/ai/sessions/{session}/reply"), json!({"prompt": "step two"})).await;
    assert_eq!(seen1.lock().unwrap().len(), 5);
    let last = seen1.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last.headers["x-api-key"], "good");
    assert_eq!(last.body["messages"].as_array().unwrap().len(), 3, "the conversation so far: user, assistant, user");
    // ...new sessions use the change.
    a.run(&a.mia, json!({"feature": "coding", "prompt": "new work"})).await;
    assert_eq!(seen2.lock().unwrap().len(), 1);
    assert_eq!(seen2.lock().unwrap()[0].headers["x-api-key"], "other");

    // A failing provider is reported and the session records the error.
    let bad = a.connect(json!({"kind": "anthropic", "api_key": "bad", "base_url": base2})).await;
    let v = a.ok(&a.owner, "POST", &format!("/api/ai/providers/{bad}/test"), json!({})).await;
    assert_eq!(v["ok"], false);
    let (s, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "x"})).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY, "{v}");
    let failed = v["error"]["session_id"].as_str().unwrap();
    assert_eq!(a.ok(&a.mia, "GET", &format!("/api/ai/sessions/{failed}"), json!({})).await["status"], "error");

    // Removing every connection leaves no provider (the server default needs TANGENT_AI_*).
    for p in a.ok(&a.owner, "GET", "/api/ai/settings", json!({})).await["providers"].as_array().unwrap() {
        a.ok(&a.owner, "DELETE", &format!("/api/ai/providers/{}", p["id"].as_str().unwrap()), json!({})).await;
    }
    let (s, _) = a.run(&a.mia, json!({"feature": "coding", "prompt": "x"})).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    // The old session still runs on its snapshot.
    a.ok(&a.mia, "POST", &format!("/api/ai/sessions/{session}/run"), json!({})).await;
    // Someone else's session is not yours to continue.
    let (s, _) = a.send(&a.pia, "POST", &format!("/api/ai/sessions/{session}/run"), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

// ---- BILL-01, BILL-02: usage accounting, explorer, CSV ------------------------------------------

#[tokio::test]
async fn usage_is_recorded_per_person_team_feature_and_automation() {
    let a = app();
    let (base, _) = mock().await;
    a.connect(json!({"kind": "anthropic", "api_key": "k", "base_url": base})).await;
    // Day 1: Mia's coding session on TNG with a reply (two calls), Pia's triage call.
    let (_, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "a", "team_id": a.tng})).await;
    let mia_session = v["session_id"].as_str().unwrap().to_string();
    a.ok(&a.mia, "POST", &format!("/api/ai/sessions/{mia_session}/reply"), json!({"prompt": "b"})).await;
    a.run(&a.pia, json!({"feature": "triage", "prompt": "c"})).await;
    // Day 2: an automation run, attributed by an admin.
    a.store.set_now(Some(T0 + DAY));
    let (s, _) = a.run(&a.mia, json!({"feature": "coding", "prompt": "d", "automation_id": "auto-1"})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "members cannot attribute work to an automation");
    a.run(&a.owner, json!({"feature": "coding", "prompt": "d", "automation_id": "auto-1", "automation_name": "Nightly triage", "team_id": a.tng})).await;

    let (s, _) = a.send(&a.mia, "GET", "/api/ai/usage", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let v = a.ok(&a.owner, "GET", "/api/ai/usage?from=2026-12-08&to=2026-12-09&group=actor&bucket=day", json!({})).await;
    assert_eq!(v["buckets"], json!(["2026-12-08", "2026-12-09"]));
    assert_eq!(v["total"]["spend_micros"], 4 * 14_000);
    assert_eq!((v["total"]["sessions"].as_i64(), v["total"]["runs"].as_i64(), v["total"]["avg_session_micros"].as_i64()), (Some(3), Some(4), Some(4 * 14_000 / 3)));
    let groups: Vec<(String, i64, i64)> = v["groups"].as_array().unwrap().iter().map(|g| (g["label"].as_str().unwrap().to_string(), g["spend_micros"].as_i64().unwrap(), g["sessions"].as_i64().unwrap())).collect();
    assert_eq!(groups, vec![("Mia Member".into(), 28_000, 1), ("Automation · Nightly triage".into(), 14_000, 1), ("Pia Member".into(), 14_000, 1)]);
    let day2: Vec<&Value> = v["points"].as_array().unwrap().iter().filter(|p| p["bucket"] == "2026-12-09").collect();
    assert_eq!(day2.len(), 1);
    assert_eq!(day2[0]["key"], "automation:auto-1");

    let v = a.ok(&a.owner, "GET", "/api/ai/usage?from=2026-12-08&to=2026-12-09&group=team", json!({})).await;
    let teams: Vec<(String, i64)> = v["groups"].as_array().unwrap().iter().map(|g| (g["label"].as_str().unwrap().to_string(), g["spend_micros"].as_i64().unwrap())).collect();
    assert_eq!(teams, vec![("Tangent".into(), 42_000), ("No team".into(), 14_000)]);
    let v = a.ok(&a.owner, "GET", "/api/ai/usage?from=2026-12-08&to=2026-12-09&group=feature&feature=triage", json!({})).await;
    assert_eq!(v["groups"][0]["label"], "Triage suggestions");
    assert_eq!(v["total"]["spend_micros"], 14_000);
    let v = a.ok(&a.owner, "GET", &format!("/api/ai/usage?from=2026-12-01&to=2026-12-31&bucket=month&person={}", a.mia), json!({})).await;
    assert_eq!((v["buckets"].as_array().unwrap().len(), v["total"]["spend_micros"].as_i64()), (1, Some(28_000)));

    // Per-session cost detail.
    let v = a.ok(&a.owner, "GET", "/api/ai/usage/sessions?from=2026-12-08&to=2026-12-09", json!({})).await;
    let sessions = v["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 3);
    assert_eq!(sessions[0]["automation_name"], "Nightly triage", "newest first");
    let mia = sessions.iter().find(|s| s["id"] == mia_session.as_str()).unwrap();
    assert_eq!((mia["runs"].as_i64(), mia["spend_micros"].as_i64(), mia["team_name"].as_str()), (Some(2), Some(28_000), Some("Tangent")));
    let d = a.ok(&a.owner, "GET", &format!("/api/ai/sessions/{mia_session}"), json!({})).await;
    assert_eq!((d["calls"].as_array().unwrap().len(), d["spend_micros"].as_i64(), d["messages"].as_array().unwrap().len()), (2, Some(28_000), 4));

    // BILL-02: CSV of grouped totals and of sessions, for the same filters.
    let (s, csv) = a.raw(&a.owner, "GET", "/api/ai/usage/export.csv?from=2026-12-08&to=2026-12-09&group=actor&kind=grouped", None).await;
    assert_eq!(s, StatusCode::OK);
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines[0], "day,group,cost_usd,sessions,runs,average_session_usd,input_tokens,output_tokens");
    assert!(lines.contains(&"2026-12-08,Mia Member,0.028000,1,2,0.028000,2000,1000"), "{csv}");
    assert!(lines.contains(&"2026-12-09,Automation · Nightly triage,0.014000,1,1,0.014000,1000,500"), "{csv}");
    let (_, csv) = a.raw(&a.owner, "GET", "/api/ai/usage/export.csv?from=2026-12-08&to=2026-12-09&kind=sessions&feature=coding", None).await;
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines[0], "session_id,started_at,person,team,feature,automation,model,status,runs,input_tokens,output_tokens,cost_usd");
    assert_eq!(lines.len(), 3, "two coding sessions: {csv}");
    assert!(lines[2].contains(",Mia Member,Tangent,Coding agent,,claude-opus-5-5,active,2,2000,1000,0.028000"), "{csv}");
    let (s, _) = a.raw(&a.owner, "GET", "/api/ai/usage/export.csv?kind=nope", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

// ---- BILL-03, BILL-04, BILL-05: limits, reset schedule, blocking -------------------------------

#[tokio::test]
async fn spend_limits_block_new_work_until_raised_or_reset() {
    let a = app();
    let (base, seen) = mock().await;
    a.connect(json!({"kind": "anthropic", "api_key": "k", "base_url": base})).await;
    // Each call costs 14,000 µ$. Weekly reset on Monday 09:00 Zurich time; a person default of
    // 20,000 µ$ (two calls), and an override for Pia.
    let (s, _) = a.send(&a.mia, "PUT", "/api/ai/limits", Some(json!({"person_default_micros": 1}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let v = a
        .ok(&a.owner, "PUT", "/api/ai/limits", json!({"person_default_micros": 20_000, "reset": {"period": "weekly", "weekday": 1, "time": "09:00", "time_zone": "Europe/Zurich"}}))
        .await;
    assert_eq!(v["period"], json!({"start": "2026-12-07T08:00:00.000Z", "end": "2026-12-14T08:00:00.000Z"}));
    let (s, _) = a.send(&a.owner, "PUT", "/api/ai/limits", Some(json!({"reset": {"time_zone": "Nowhere/Land"}}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Mia: first call fine, second fine (14,000 < 20,000), third refused.
    let (_, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "one"})).await;
    let session = v["session_id"].as_str().unwrap().to_string();
    a.ok(&a.mia, "POST", &format!("/api/ai/sessions/{session}/reply"), json!({"prompt": "two"})).await;
    let calls = seen.lock().unwrap().len();
    let (s, v) = a.send(&a.mia, "POST", &format!("/api/ai/sessions/{session}/reply"), Some(json!({"prompt": "three"}))).await;
    assert_eq!(s, StatusCode::PAYMENT_REQUIRED, "{v}");
    assert_eq!((v["error"]["code"].as_str(), v["error"]["scope"].as_str(), v["error"]["spent_micros"].as_i64()), (Some("spend_limit_reached"), Some("person"), Some(28_000)));
    assert_eq!(v["error"]["resets_at"], "2026-12-14T08:00:00.000Z");
    assert_eq!(seen.lock().unwrap().len(), calls, "a blocked call never reaches the provider");
    let d = a.ok(&a.mia, "GET", &format!("/api/ai/sessions/{session}"), json!({})).await;
    assert_eq!((d["status"].as_str(), d["blocked"]["scope"].as_str()), (Some("blocked"), Some("person")));
    // New work in that scope is refused too, and waits as a blocked session.
    let (s, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "new"})).await;
    assert_eq!(s, StatusCode::PAYMENT_REQUIRED);
    let waiting = v["error"]["session_id"].as_str().unwrap().to_string();
    // The waiting session shows in the explorer's session list, though it has no calls yet.
    let list = a.ok(&a.owner, "GET", "/api/ai/usage/sessions?from=2026-12-08&to=2026-12-08", json!({})).await;
    let w = list["sessions"].as_array().unwrap().iter().find(|s| s["id"] == waiting.as_str()).expect("blocked session listed");
    assert_eq!((w["status"].as_str(), w["spend_micros"].as_i64(), w["runs"].as_i64(), w["user_name"].as_str()), (Some("blocked"), Some(0), Some(0), Some("Mia Member")));
    // Other people are not affected.
    let (s, _) = a.run(&a.pia, json!({"feature": "coding", "prompt": "fine"})).await;
    assert_eq!(s, StatusCode::CREATED);

    // A manual run stays refused until the cap moves; then a reply or a manual run continues.
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/ai/sessions/{session}/run"), None).await;
    assert_eq!(s, StatusCode::PAYMENT_REQUIRED);
    // BILL-03: bulk override for Mia and Pia at once.
    let v = a.ok(&a.owner, "PUT", "/api/ai/limits/overrides", json!({"scope": "person", "ids": [a.mia, a.pia], "limit_micros": 50_000})).await;
    let mia = v["people"].as_array().unwrap().iter().find(|p| p["id"] == a.mia.as_str()).unwrap();
    assert_eq!((mia["override"].as_bool(), mia["effective_micros"].as_i64(), mia["spent_micros"].as_i64()), (Some(true), Some(50_000), Some(28_000)));
    let v = a.ok(&a.mia, "POST", &format!("/api/ai/sessions/{session}/run"), json!({})).await;
    assert_eq!(v["status"], "active");
    let last = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last.body["messages"].as_array().unwrap().last().unwrap()["content"], "three", "the reply that waited is what runs");
    a.ok(&a.mia, "POST", &format!("/api/ai/sessions/{waiting}/run"), json!({})).await;
    // Spent 56,000 now: blocked again under the 50,000 override.
    let (s, _) = a.run(&a.mia, json!({"feature": "coding", "prompt": "more"})).await;
    assert_eq!(s, StatusCode::PAYMENT_REQUIRED);
    // Clearing the override returns Mia to the default; null means no limit.
    let v = a.ok(&a.owner, "PUT", "/api/ai/limits/overrides", json!({"scope": "person", "ids": [a.pia], "clear": true})).await;
    let pia = v["people"].as_array().unwrap().iter().find(|p| p["id"] == a.pia.as_str()).unwrap();
    assert_eq!((pia["override"].as_bool(), pia["effective_micros"].as_i64()), (Some(false), Some(20_000)));
    a.ok(&a.owner, "PUT", "/api/ai/limits/overrides", json!({"scope": "person", "ids": [a.mia], "limit_micros": null})).await;
    let (s, _) = a.run(&a.mia, json!({"feature": "coding", "prompt": "unlimited"})).await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, _) = a.send(&a.owner, "PUT", "/api/ai/limits/overrides", Some(json!({"scope": "person", "ids": ["not-a-person"], "limit_micros": 1}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Workspace cap: blocks everyone, admins too.
    let v = a.ok(&a.owner, "PUT", "/api/ai/limits", json!({"workspace_micros": 80_000})).await;
    assert!(v["workspace_spent_micros"].as_i64().unwrap() >= 80_000, "{v}");
    let (s, v) = a.run(&a.owner, json!({"feature": "coding", "prompt": "x"})).await;
    assert_eq!((s, v["error"]["scope"].as_str()), (StatusCode::PAYMENT_REQUIRED, Some("workspace")));

    // BILL-04: the weekly reset. Sunday evening is still this week; Monday 09:00 Zurich resets.
    a.store.set_now(Some(crate_ts("2026-12-13T22:00:00.000Z")));
    let (s, _) = a.run(&a.owner, json!({"feature": "coding", "prompt": "x"})).await;
    assert_eq!(s, StatusCode::PAYMENT_REQUIRED);
    a.store.set_now(Some(crate_ts("2026-12-14T08:00:00.000Z")));
    let (s, _) = a.run(&a.owner, json!({"feature": "coding", "prompt": "x"})).await;
    assert_eq!(s, StatusCode::CREATED);
    let v = a.ok(&a.owner, "GET", "/api/ai/limits", json!({})).await;
    assert_eq!(v["period"]["start"], "2026-12-14T08:00:00.000Z");
    assert_eq!(v["workspace_spent_micros"], 14_000);
}

#[tokio::test]
async fn automation_limits_cap_automation_runs_only() {
    let a = app();
    let (base, _) = mock().await;
    a.connect(json!({"kind": "anthropic", "api_key": "k", "base_url": base})).await;
    a.ok(&a.owner, "PUT", "/api/ai/limits", json!({"automation_default_micros": 10_000, "reset": {"period": "daily", "time": "00:00", "time_zone": "UTC"}})).await;
    let auto = json!({"feature": "coding", "prompt": "run", "automation_id": "nightly", "automation_name": "Nightly"});
    let (s, _) = a.run(&a.owner, auto.clone()).await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, v) = a.run(&a.owner, auto.clone()).await;
    assert_eq!((s, v["error"]["scope"].as_str(), v["error"]["subject"].as_str()), (StatusCode::PAYMENT_REQUIRED, Some("automation"), Some("nightly")));
    // The owner's own work is a different scope.
    let (s, _) = a.run(&a.owner, json!({"feature": "coding", "prompt": "mine"})).await;
    assert_eq!(s, StatusCode::CREATED);
    let v = a.ok(&a.owner, "GET", "/api/ai/limits", json!({})).await;
    let n = &v["automations"][0];
    assert_eq!((n["name"].as_str(), n["effective_micros"].as_i64(), n["spent_micros"].as_i64()), (Some("Nightly"), Some(10_000), Some(14_000)));
    // Daily reset at midnight UTC.
    a.store.set_now(Some(crate_ts("2026-12-09T00:00:00.000Z")));
    let (s, _) = a.run(&a.owner, auto).await;
    assert_eq!(s, StatusCode::CREATED);
    let _ = (&a.gus, &a.mia);
}

fn crate_ts(s: &str) -> i64 {
    tangent_server::time::parse_ts(s).unwrap()
}

// ---- wave 8 verifier defects ---------------------------------------------------------------------

/// Provider base URLs can't reach loopback, private or link-local hosts unless the operator
/// allows them (TANGENT_ALLOW_PRIVATE_OUTBOUND), and errors carry the status, never the body.
#[tokio::test]
async fn provider_base_urls_are_guarded_and_errors_do_not_echo_the_provider() {
    let a = app();
    let (base, seen) = mock().await;
    a.store.set_allow_private_outbound(false);
    for url in [base.clone(), "http://169.254.169.254/latest".to_string(), "http://10.0.0.7/v1".to_string()] {
        let (s, v) = a.send(&a.owner, "POST", "/api/ai/providers", Some(json!({"kind": "openai_compatible", "base_url": url}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{url}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains("TANGENT_ALLOW_PRIVATE_OUTBOUND"), "{v}");
        let (s, _) = a.send(&a.owner, "POST", "/api/ai/providers/test", Some(json!({"kind": "openai_compatible", "base_url": url, "model": "glm-4.6"}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    assert!(seen.lock().unwrap().is_empty(), "nothing was called");
    // A connection saved while allowed is checked again at call time.
    a.store.set_allow_private_outbound(true);
    a.connect(json!({"kind": "anthropic", "api_key": "k", "base_url": base})).await;
    let id = a.ok(&a.owner, "GET", "/api/ai/settings", json!({})).await["providers"][0]["id"].as_str().unwrap().to_string();
    a.store.set_allow_private_outbound(false);
    let (s, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "hi"})).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY, "{v}");
    assert!(seen.lock().unwrap().is_empty());
    let (s, _) = a.send(&a.owner, "PATCH", &format!("/api/ai/providers/{id}"), Some(json!({"base_url": "http://127.0.0.1:9/x"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // The provider's answer is never echoed: a refused key reads as its status only.
    a.store.set_allow_private_outbound(true);
    let v = a.ok(&a.owner, "POST", "/api/ai/providers/test", json!({"kind": "anthropic", "api_key": "bad-key", "base_url": base})).await;
    assert_eq!(v["ok"], false);
    let message = v["message"].as_str().unwrap();
    assert!(message.contains("401") && !message.contains("invalid key"), "{message}");
}

/// A connection's default model must be a switched-on model of its family.
#[tokio::test]
async fn a_connections_default_model_is_checked_against_the_catalog() {
    let a = app();
    let (base, _) = mock().await;
    let draft = |model: &str| json!({"kind": "anthropic", "api_key": "k", "base_url": base, "default_model": model});
    for (model, why) in [("gpt-5", "is not a model"), ("no-such-model", "unknown model")] {
        let (s, v) = a.send(&a.owner, "POST", "/api/ai/providers", Some(draft(model))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{model}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(why), "{v}");
    }
    a.ok(&a.owner, "POST", "/api/ai/models", json!({"id": "claude-haiku-5-5", "enabled": false})).await;
    let (s, v) = a.send(&a.owner, "POST", "/api/ai/providers", Some(draft("claude-haiku-5-5"))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("switched off"), "{v}");
    let id = a.connect(draft("claude-sonnet-5-5")).await;
    let (s, _) = a.send(&a.owner, "PATCH", &format!("/api/ai/providers/{id}"), Some(json!({"default_model": "gpt-5"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (_, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "hi"})).await;
    assert_eq!(v["model"], "claude-sonnet-5-5");
    // A default switched off later is skipped by Auto rather than used.
    a.ok(&a.owner, "POST", "/api/ai/models", json!({"id": "claude-sonnet-5-5", "enabled": false})).await;
    let (_, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "hi"})).await;
    assert_eq!(v["model"], "claude-opus-5-5", "{v}");
}

/// Connection tests are spend, not sessions: they never count as sessions or in the averages.
#[tokio::test]
async fn connection_tests_are_not_sessions() {
    let a = app();
    let (base, _) = mock().await;
    a.ok(&a.owner, "POST", "/api/ai/providers/test", json!({"kind": "anthropic", "api_key": "good", "base_url": base})).await;
    a.ok(&a.owner, "POST", "/api/ai/providers/test", json!({"kind": "anthropic", "api_key": "good", "base_url": base})).await;
    let v = a.ok(&a.owner, "GET", "/api/ai/usage?from=2026-12-08&to=2026-12-08&group=feature", json!({})).await;
    assert!(v["total"]["spend_micros"].as_i64().unwrap() > 0, "{v}");
    assert_eq!((v["total"]["runs"].as_i64(), v["total"]["sessions"].as_i64(), v["total"]["avg_session_micros"].as_i64()), (Some(2), Some(0), Some(0)), "{v}");
    let list = a.ok(&a.owner, "GET", "/api/ai/usage/sessions?from=2026-12-08&to=2026-12-08", json!({})).await;
    assert_eq!(list["sessions"], json!([]), "{list}");
}

/// The limit check and the cost are recorded together: two calls at once can't both pass a cap
/// that only one fits under.
#[tokio::test]
async fn concurrent_calls_cannot_overshoot_a_spend_limit() {
    let a = app();
    let (base, seen) = mock().await;
    a.connect(json!({"kind": "anthropic", "api_key": "slow-key", "base_url": base})).await;
    a.ok(&a.owner, "PUT", "/api/ai/limits", json!({"person_default_micros": 10_000})).await;
    let (one, two) = tokio::join!(a.run(&a.mia, json!({"feature": "coding", "prompt": "one"})), a.run(&a.mia, json!({"feature": "coding", "prompt": "two"})));
    let mut statuses = vec![one.0, two.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::CREATED, StatusCode::PAYMENT_REQUIRED], "{one:?} {two:?}");
    assert_eq!(seen.lock().unwrap().len(), 1, "only one call reached the provider");
    // The reservation settled into the real cost; nothing is left pending.
    let v = a.ok(&a.owner, "GET", "/api/ai/limits", json!({})).await;
    let mia = v["people"].as_array().unwrap().iter().find(|p| p["id"] == a.mia.as_str()).unwrap().clone();
    assert_eq!(mia["spent_micros"], 14_000, "{mia}");
    let u = a.ok(&a.owner, "GET", "/api/ai/usage?from=2026-12-08&to=2026-12-08", json!({})).await;
    assert_eq!((u["total"]["runs"].as_i64(), u["total"]["spend_micros"].as_i64()), (Some(1), Some(14_000)), "{u}");
}

/// `/api/ai/run` takes only a team or issue the caller can see.
#[tokio::test]
async fn agent_work_refuses_teams_and_issues_the_caller_cannot_see() {
    let a = app();
    let (base, _) = mock().await;
    a.connect(json!({"kind": "anthropic", "api_key": "k", "base_url": base})).await;
    let (sec, _) = seed::create_team(&a.store, &a.owner, "SEC", "Security", "#000").unwrap();
    a.store.mutate(&a.owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    a.store.mutate(&a.owner, None, &[m("issues", "hidden", "create", json!({"team_id": sec, "title": "Embargoed"}))]).unwrap();
    a.store.mutate(&a.owner, None, &[m("issues", "open", "create", json!({"team_id": a.tng, "title": "Public"}))]).unwrap();
    let (s, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "x", "team_id": sec})).await;
    assert_eq!((s, v["error"]["message"].as_str()), (StatusCode::BAD_REQUEST, Some("unknown team_id")), "{v}");
    let (s, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "x", "issue_id": "hidden"})).await;
    assert_eq!((s, v["error"]["message"].as_str()), (StatusCode::BAD_REQUEST, Some("unknown issue_id")), "{v}");
    let (s, _) = a.run(&a.mia, json!({"feature": "coding", "prompt": "x", "team_id": a.tng, "issue_id": "open"})).await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, _) = a.run(&a.owner, json!({"feature": "coding", "prompt": "x", "team_id": sec, "issue_id": "hidden"})).await;
    assert_eq!(s, StatusCode::CREATED, "a member of the private team may");
}

/// The blocked message says "Your" only to the person it blocks; an admin looking at their
/// session reads a neutral message naming them.
#[tokio::test]
async fn the_blocked_message_is_neutral_for_someone_else() {
    let a = app();
    let (base, _) = mock().await;
    a.connect(json!({"kind": "anthropic", "api_key": "k", "base_url": base})).await;
    a.ok(&a.owner, "PUT", "/api/ai/limits", json!({"person_default_micros": 10_000})).await;
    let (_, v) = a.run(&a.mia, json!({"feature": "coding", "prompt": "one"})).await;
    let session = v["session_id"].as_str().unwrap().to_string();
    let (s, v) = a.send(&a.mia, "POST", &format!("/api/ai/sessions/{session}/reply"), Some(json!({"prompt": "two"}))).await;
    assert_eq!(s, StatusCode::PAYMENT_REQUIRED);
    assert!(v["error"]["message"].as_str().unwrap().starts_with("Your AI spend limit is reached."), "{v}");
    let mine = a.ok(&a.mia, "GET", &format!("/api/ai/sessions/{session}"), json!({})).await;
    assert!(mine["blocked"]["message"].as_str().unwrap().starts_with("Your AI spend limit"), "{mine}");
    let theirs = a.ok(&a.owner, "GET", &format!("/api/ai/sessions/{session}"), json!({})).await;
    assert!(theirs["blocked"]["message"].as_str().unwrap().starts_with("The AI spend limit for Mia Member is reached."), "{theirs}");
    // An admin running it by hand reads the neutral message too.
    let (s, v) = a.send(&a.owner, "POST", &format!("/api/ai/sessions/{session}/run"), None).await;
    assert_eq!(s, StatusCode::PAYMENT_REQUIRED);
    assert!(v["error"]["message"].as_str().unwrap().starts_with("The AI spend limit for Mia Member"), "{v}");
}

/// Testing an unsaved address with a saved connection's key: `provider_id` + `use_saved_key`
/// test the draft's settings with the stored key, which never comes back. Admins only.
#[tokio::test]
async fn a_draft_test_can_use_the_saved_key() {
    let a = app();
    let (base1, _) = mock().await;
    let (base2, seen2) = mock().await;
    let id = a.connect(json!({"kind": "anthropic", "api_key": "good-saved-key", "base_url": base1})).await;
    let draft = json!({"kind": "anthropic", "name": "Claude", "base_url": base2, "provider_id": id, "use_saved_key": true});
    let (s, text) = a.raw(&a.owner, "POST", "/api/ai/providers/test", Some(draft.clone())).await;
    assert_eq!(s, StatusCode::OK, "{text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["ok"], true, "{v}");
    assert!(!text.contains("good-saved-key"), "the key stays on the server: {text}");
    let seen = seen2.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "the draft's address was called");
    assert_eq!(seen[0].headers.get("x-api-key").unwrap(), "good-saved-key");
    // A typed key wins over the saved one.
    let mut typed = draft.clone();
    typed["api_key"] = json!("bad-typed");
    let v = a.ok(&a.owner, "POST", "/api/ai/providers/test", typed).await;
    assert_eq!(v["ok"], false, "{v}");
    // Members can't, and an unknown connection is 404.
    assert_eq!(a.send(&a.mia, "POST", "/api/ai/providers/test", Some(draft.clone())).await.0, StatusCode::FORBIDDEN);
    let mut unknown = draft.clone();
    unknown["provider_id"] = json!("nope");
    assert_eq!(a.send(&a.owner, "POST", "/api/ai/providers/test", Some(unknown)).await.0, StatusCode::NOT_FOUND);
    // The saved connection itself is untouched.
    let settings = a.ok(&a.owner, "GET", "/api/ai/settings", json!({})).await;
    assert_eq!(settings["providers"][0]["base_url"], base1.as_str(), "{settings}");
}
