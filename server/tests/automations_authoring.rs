//! Automation authoring (AUTO-03, 04, 05, 07, 08, 09, 10, 17, 18, 27, 28, 50): drafting from a
//! chat or a prompt, starter and workspace templates, duplicate and move, version history, failure
//! notifications, runs on a selection, webhook idempotency and Standard Webhooks signatures.
//! Against a scripted mock model speaking the Anthropic Messages shape and an injected clock (the
//! helpers are those of `tests/automations.rs`). No test calls a real model.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, automations, router_full, seed};
use tower::ServiceExt;

/// 2026-12-08 12:00 UTC, a Tuesday.
const T0: i64 = 1_796_731_200_000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
const URL: &str = "http://tangent.test";

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}
/// One request the mock model saw.
#[derive(Clone, Debug)]
struct Seen {
    system: String,
    messages: Vec<Value>,
}

impl Seen {
    /// Every text the requests' messages carried, joined.
    fn text(&self) -> String {
        self.messages
            .iter()
            .map(|m| match &m["content"] {
                Value::String(s) => s.clone(),
                Value::Array(blocks) => blocks.iter().map(|b| b["text"].as_str().or(b["content"].as_str()).unwrap_or_default().to_string()).collect::<Vec<_>>().join("\n"),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A model that answers from a script, in order: (delay in ms, reply). When the script runs out
/// it answers "Done.". A reply made only of `<tool name="…">{…}</tool>` lines comes back as
/// native `tool_use` blocks.
struct Model {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    script: Arc<Mutex<VecDeque<(u64, String)>>>,
}

impl Model {
    fn push(&self, delay: u64, text: &str) {
        self.script.lock().unwrap().push_back((delay, text.to_string()));
    }
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn as_tool_use(text: &str, n: usize) -> Option<Vec<Value>> {
    let re = regex::Regex::new(r#"^<tool name="([a-z_]+)">(.*)</tool>$"#).unwrap();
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

async fn model() -> Model {
    let seen = Arc::new(Mutex::new(vec![]));
    let script: Arc<Mutex<VecDeque<(u64, String)>>> = Arc::new(Mutex::new(VecDeque::new()));
    let (s, sc) = (seen.clone(), script.clone());
    let app = Router::new().fallback(move |body: String| {
        let (s, sc) = (s.clone(), sc.clone());
        async move {
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let messages = body["messages"].as_array().cloned().unwrap_or_default();
            let system = body["system"].as_str().unwrap_or_default().to_string();
            let tools = body["tools"].as_array().is_some_and(|t| !t.is_empty());
            let n = {
                let mut seen = s.lock().unwrap();
                seen.push(Seen { system, messages });
                seen.len()
            };
            let (delay, text) = sc.lock().unwrap().pop_front().unwrap_or((0, "Done.".into()));
            tokio::time::sleep(Duration::from_millis(delay)).await;
            // "FAIL" in the script: the provider refuses the request (a 4xx is final at once).
            if text == "FAIL" {
                return (StatusCode::BAD_REQUEST, axum::Json(json!({"type": "error", "error": {"type": "invalid_request_error", "message": "The prompt is too long."}})));
            }
            let content = match as_tool_use(&text, n).filter(|_| tools) {
                Some(blocks) => json!(blocks),
                None => json!([{"type": "text", "text": text}]),
            };
            (StatusCode::OK, axum::Json(json!({"content": content, "usage": {"input_tokens": 1000, "output_tokens": 200}})))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { base: format!("http://{addr}"), seen, script }
}

/// Olga the owner (and TNG's team owner, having made it), Adam an admin, Mia a member of TNG,
/// Gus a guest of TNG and Pia, the only member of the private team SEC. The workspace runs on
/// the mock model and automations are switched on unless a test says otherwise.
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    adam: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
    model: Model,
}

async fn app_with(enabled: bool) -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let mk = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let owner = mk("Olga Owner", "olga@example.com", "owner");
    let adam = mk("Adam Admin", "adam@example.com", "admin");
    let mia = mk("Mia Member", "mia@example.com", "member");
    let gus = mk("Gus Guest", "gus@example.com", "guest");
    let pia = mk("Pia Private", "pia@example.com", "member");
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &gus), (&sec, &pia)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    store.mutate(&owner, None, &[m("issues", "tng-1", "create", json!({"team_id": tng, "title": "Login button is broken on Safari"}))]).unwrap();
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &adam, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let config = AuthConfig::new(Some("https://tangent.example".into()), URL, mailer);
    let router = router_full(store.clone(), Config::new(URL), config);
    let model = model().await;
    let a = App { router, store, owner, adam, mia, gus, pia, tng, sec, tok, model };
    a.ok(&a.owner, "POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "sk-test", "base_url": a.model.base})).await;
    if enabled {
        a.ok(&a.owner, "PUT", "/api/automations/settings", json!({"enabled": true})).await;
    }
    // The engine's first pass starts its cursors at the end of the log.
    a.pump().await;
    a
}

async fn app() -> App {
    app_with(true).await
}

impl App {
    async fn send_raw(&self, method: &str, path: &str, auth: Option<&str>, extra: &[(&str, &str)], body: String) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let auth = format!("Bearer {}", self.tok[user]);
        self.send_raw(method, path, Some(&auth), &[], body.map(|b| b.to_string()).unwrap_or_default()).await
    }

    async fn ok(&self, user: &str, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(user, method, path, Some(body)).await;
        assert!(s.is_success(), "{method} {path} -> {s}: {v}");
        v
    }

    /// One mutation through `/api/mutate`, as `user`: Ok, or the refusal's message.
    async fn mutate(&self, user: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        let body = json!({"client_id": "test", "mutations": [{"mutation_id": "m1", "entity": entity, "id": id, "kind": kind, "data": data}]});
        let (s, v) = self.send(user, "POST", "/api/mutate", Some(body)).await;
        if s.is_success() { Ok(()) } else { Err(v["error"]["message"].as_str().unwrap_or_default().to_string()) }
    }

    /// Create a published, switched-on automation; returns its id.
    async fn automation(&self, user: &str, data: Value) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let mut d = json!({"name": "Automation", "instructions": "Do the thing.", "draft": false, "enabled": true});
        for (k, v) in data.as_object().unwrap() {
            d[k] = v.clone();
        }
        self.mutate(user, "automations", &id, "create", d).await.unwrap();
        id
    }

    async fn pump(&self) -> Vec<String> {
        automations::pump(&self.store, URL).await
    }

    fn row(&self, entity: &tangent_server::schema::Entity, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, entity, id)).unwrap().unwrap_or(Value::Null)
    }

    fn auto(&self, id: &str) -> Value {
        self.row(&automations::AUTOMATIONS, id)
    }

    fn runs(&self, automation: &str) -> Vec<Value> {
        let ids: Vec<String> = self.store.with_conn(|c| {
            c.prepare("SELECT id FROM automation_runs WHERE automation_id = ?1 ORDER BY created_at, rowid").unwrap().query_map([automation], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
        });
        ids.iter().map(|i| self.row(&automations::AUTOMATION_RUNS, i)).collect()
    }

    /// Wait for a run to finish (or block).
    async fn wait(&self, run: &str) -> Value {
        for _ in 0..400 {
            let r = self.row(&automations::AUTOMATION_RUNS, run);
            if !matches!(r["status"].as_str(), Some("queued" | "running")) {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("run {run} never finished: {}", self.row(&automations::AUTOMATION_RUNS, run));
    }

    async fn wait_all(&self, runs: &[String]) -> Vec<Value> {
        let mut out = vec![];
        for r in runs {
            out.push(self.wait(r).await);
        }
        out
    }

    fn state(&self, team: &str, kind: &str) -> String {
        self.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 ORDER BY position LIMIT 1", [team, kind], |r| r.get(0))).unwrap()
    }

    fn sql_count(&self, sql: &str) -> i64 {
        self.store.with_conn(|c| c.query_row(sql, [], |r| r.get(0))).unwrap()
    }
}

fn schedule(freq: &str, start: &str, time: &str, tz: &str, weekdays: &[u8]) -> Value {
    json!({"type": "schedule", "schedule": {"frequency": freq, "interval": 1, "start_date": start, "time": time, "timezone": tz, "weekdays": weekdays}})
}

// ---- AUTO-01, AUTO-11: schedules run on time as their owner --------------------------------------

/// A Standard Webhooks signature: `v1,` + base64(HMAC-SHA256(key, "{id}.{timestamp}.{body}")),
/// the key being the base64 after `whsec_`.
fn sign(secret: &str, id: &str, ts: i64, body: &str) -> String {
    use base64::Engine;
    use hmac::{Hmac, Mac};
    let b64 = base64::engine::general_purpose::STANDARD;
    let key = b64.decode(secret.strip_prefix("whsec_").expect("a whsec_ secret")).expect("base64 key");
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(&key).unwrap();
    mac.update(format!("{id}.{ts}.{body}").as_bytes());
    format!("v1,{}", b64.encode(mac.finalize().into_bytes()))
}

fn notifications(a: &App, user: &str, kind: &str) -> Vec<Value> {
    let ids: Vec<String> = a.store.with_conn(|c| {
        c.prepare("SELECT id FROM notifications WHERE user_id = ?1 AND kind = ?2 ORDER BY created_at, rowid").unwrap().query_map([user, kind], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    });
    ids.iter().map(|i| a.row(&tangent_server::schema::NOTIFICATIONS, i)).collect()
}

// ---- AUTO-17: webhook idempotency -----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn webhook_retries_with_the_same_event_id_run_once_even_when_they_race() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Alerts", "trigger": {"type": "webhook"}})).await;
    let path = format!("/api/automations/{auto}/webhook");
    let secret = a.ok(&a.mia, "GET", &path, json!({})).await["secret"].as_str().unwrap().to_string();
    let bearer = format!("Bearer {secret}");
    for _ in 0..8 {
        a.model.push(40, "Noted.");
    }
    // Eight deliveries of one event at the same moment, on separate threads (a sender's retry
    // storm): one run.
    let barrier = Arc::new(tokio::sync::Barrier::new(8));
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let (router, path, bearer, barrier) = (a.router.clone(), path.clone(), bearer.clone(), barrier.clone());
            tokio::spawn(async move {
                let req = Request::builder().method("POST").uri(&path).header("content-type", "application/json").header("authorization", bearer).header("webhook-id", "evt-race");
                let req = req.body(Body::from(r#"{"alert": "disk full"}"#)).unwrap();
                barrier.wait().await;
                let res = router.oneshot(req).await.unwrap();
                let status = res.status();
                let bytes = res.into_body().collect().await.unwrap().to_bytes();
                (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
            })
        })
        .collect();
    let answers: Vec<(StatusCode, Value)> = futures_util::future::join_all(tasks).await.into_iter().map(Result::unwrap).collect();
    let mut run_ids = std::collections::HashSet::new();
    for (s, v) in &answers {
        assert_eq!(*s, StatusCode::ACCEPTED, "{v}");
        run_ids.insert(v["run_id"].as_str().unwrap_or_default().to_string());
    }
    assert_eq!(run_ids.len(), 1, "every delivery names the same run: {answers:?}");
    assert_eq!(answers.iter().filter(|(_, v)| v["duplicate"] == json!(true)).count(), 7);
    assert_eq!(a.runs(&auto).len(), 1);
    // Another event id is another run; ids are per automation.
    let (s, v) = a.send_raw("POST", &path, Some(&bearer), &[("webhook-id", "evt-other")], "{}".into()).await;
    assert_eq!((s, v["duplicate"].clone()), (StatusCode::ACCEPTED, Value::Null));
    let other = a.automation(&a.mia, json!({"name": "Alerts 2", "trigger": {"type": "webhook"}})).await;
    let p2 = format!("/api/automations/{other}/webhook");
    let s2 = a.ok(&a.mia, "GET", &p2, json!({})).await["secret"].as_str().unwrap().to_string();
    let (s, v) = a.send_raw("POST", &p2, Some(&format!("Bearer {s2}")), &[("webhook-id", "evt-race")], "{}".into()).await;
    assert_eq!((s, v["duplicate"].clone()), (StatusCode::ACCEPTED, Value::Null));
    let runs: Vec<String> = a.runs(&auto).iter().chain(a.runs(&other).iter()).map(|r| r["id"].as_str().unwrap().to_string()).collect();
    a.wait_all(&runs).await;
    assert_eq!((a.runs(&auto).len(), a.runs(&other).len()), (2, 1));
}

// ---- AUTO-18: Standard Webhooks signatures, rotation and revoking ----------------------------------

#[tokio::test]
async fn standard_webhooks_signatures_authenticate_and_rotating_or_revoking_takes_effect_at_once() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Signed alerts", "trigger": {"type": "webhook"}})).await;
    let path = format!("/api/automations/{auto}/webhook");
    let hook = a.ok(&a.mia, "GET", &path, json!({})).await;
    let secret = hook["secret"].as_str().unwrap().to_string();
    assert!(secret.starts_with("whsec_"), "a Standard Webhooks secret: {secret}");
    assert_eq!(hook["signing"], "standard-webhooks");
    let body = r#"{"alert": "cpu hot"}"#;
    let now = T0 / 1000;
    let ts = now.to_string();
    let ar = &a;
    let send = |id: &'static str, ts: String, sig: String| {
        let path = path.clone();
        async move { ar.send_raw("POST", &path, None, &[("webhook-id", id), ("webhook-timestamp", &ts), ("webhook-signature", &sig)], body.to_string()).await }
    };
    // A good signature is enough, with no Authorization header.
    let (s, v) = send("msg_1", ts.clone(), sign(&secret, "msg_1", now, body)).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let run = a.wait(v["run_id"].as_str().unwrap()).await;
    assert_eq!((run["status"].as_str(), run["trigger"]["body"]["alert"].as_str(), run["trigger"]["signed"].as_bool()), (Some("succeeded"), Some("cpu hot"), Some(true)));
    // Several signatures (a sender mid-rotation): any valid one counts.
    let (s, v) = send("msg_2", ts.clone(), format!("v1,bm9wZQ== {}", sign(&secret, "msg_2", now, body))).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    a.wait(v["run_id"].as_str().unwrap()).await;
    // The same message again: deduped by its id.
    let (s, v) = send("msg_2", ts.clone(), sign(&secret, "msg_2", now, body)).await;
    assert_eq!((s, v["duplicate"].clone()), (StatusCode::ACCEPTED, json!(true)));
    // Wrong signature, signature over another id, a stale or future timestamp, a missing id: 401.
    for (id, t, sig) in [
        ("msg_3", now, "v1,AAAA".to_string()),
        ("msg_3", now, sign(&secret, "msg_other", now, body)),
        ("msg_3", now - 6 * 60, sign(&secret, "msg_3", now - 6 * 60, body)),
        ("msg_3", now + 6 * 60, sign(&secret, "msg_3", now + 6 * 60, body)),
        ("msg_3", now, sign(&secret, "msg_3", now, r#"{"alert": "changed"}"#)),
    ] {
        let (s, v) = send(id, t.to_string(), sig).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{v}");
    }
    let (s, _) = a.send_raw("POST", &path, None, &[("webhook-timestamp", &ts), ("webhook-signature", &sign(&secret, "", now, body))], body.into()).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // Bearer still works with the same secret.
    let (s, v) = a.send_raw("POST", &path, Some(&format!("Bearer {secret}")), &[], body.into()).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    a.wait(v["run_id"].as_str().unwrap()).await;
    // Rotating: the old secret stops signing at once; the new one signs.
    let rotated = a.ok(&a.mia, "POST", &format!("{path}/rotate"), json!({})).await["secret"].as_str().unwrap().to_string();
    let (s, _) = send("msg_4", ts.clone(), sign(&secret, "msg_4", now, body)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, v) = send("msg_4", ts.clone(), sign(&rotated, "msg_4", now, body)).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    a.wait(v["run_id"].as_str().unwrap()).await;
    // Revoking: no secret at all until a new one is made; neither bearer nor signatures work.
    let (s, _) = a.send(&a.gus, "DELETE", &format!("{path}/secret"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "guests don't see it");
    let revoked = a.ok(&a.mia, "DELETE", &format!("{path}/secret"), json!({})).await;
    assert_eq!((revoked["secret"].clone(), revoked["revoked"].clone()), (Value::Null, json!(true)));
    let (s, _) = send("msg_5", ts.clone(), sign(&rotated, "msg_5", now, body)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = a.send_raw("POST", &path, Some(&format!("Bearer {rotated}")), &[], body.into()).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // Looking at the webhook doesn't quietly make a new secret.
    let shown = a.ok(&a.mia, "GET", &path, json!({})).await;
    assert_eq!((shown["secret"].clone(), shown["revoked"].clone()), (Value::Null, json!(true)));
    let fresh = a.ok(&a.mia, "POST", &format!("{path}/rotate"), json!({})).await["secret"].as_str().unwrap().to_string();
    let (s, v) = send("msg_6", ts.clone(), sign(&fresh, "msg_6", now, body)).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    a.wait(v["run_id"].as_str().unwrap()).await;
    let audit: i64 = a.sql_count("SELECT COUNT(*) FROM audit_events WHERE type IN ('automation.webhook_secret_rotated', 'automation.webhook_secret_revoked')");
    assert_eq!(audit, 3);
}

// ---- AUTO-28: version history ------------------------------------------------------------------------

#[tokio::test]
async fn published_versions_are_kept_and_restoring_one_saves_a_new_version() {
    let a = app().await;
    let id = "auto-v";
    a.mutate(&a.mia, "automations", id, "create", json!({"name": "Digest", "team_id": a.tng})).await.unwrap();
    let path = format!("/api/automations/{id}/versions");
    // A draft has no published versions.
    assert_eq!(a.ok(&a.mia, "GET", &path, json!({})).await["versions"], json!([]));
    let sched = schedule("daily", "2026-12-09", "09:00", "UTC", &[]);
    a.mutate(&a.mia, "automations", id, "update", json!({"instructions": "Post a digest.", "trigger": sched})).await.unwrap();
    assert_eq!(a.ok(&a.mia, "GET", &path, json!({})).await["versions"], json!([]), "draft edits are not versions");
    a.mutate(&a.mia, "automations", id, "update", json!({"draft": false, "enabled": true})).await.unwrap();
    a.store.set_now(Some(T0 + HOUR));
    a.mutate(&a.mia, "automations", id, "update", json!({"instructions": "Post a digest of bugs only."})).await.unwrap();
    // Switching it off and on is not a new version.
    a.mutate(&a.mia, "automations", id, "update", json!({"enabled": false})).await.unwrap();
    a.mutate(&a.mia, "automations", id, "update", json!({"enabled": true})).await.unwrap();
    let v = a.ok(&a.mia, "GET", &path, json!({})).await;
    let list = v["versions"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{v}");
    assert_eq!((list[0]["number"].as_i64(), list[0]["instructions"].as_str()), (Some(2), Some("Post a digest of bugs only.")));
    assert_eq!((list[1]["number"].as_i64(), list[1]["instructions"].as_str()), (Some(1), Some("Post a digest.")));
    assert_eq!(list[1]["trigger"]["schedule"]["time"], "09:00");
    assert_eq!((list[0]["published_by"].as_str(), list[0]["published_at"].as_str()), (Some(a.mia.as_str()), Some("2026-12-08T13:00:00.000Z")));
    assert_eq!(list[1]["access"], json!({"write": true, "teams": null}));
    // Restore = load version 1 into the editor and save it: that save is version 3, the same as 1.
    let v1 = list[1].clone();
    a.mutate(&a.mia, "automations", id, "update", json!({"instructions": v1["instructions"], "trigger": v1["trigger"], "access": v1["access"], "name": v1["name"]})).await.unwrap();
    let list = a.ok(&a.mia, "GET", &path, json!({})).await["versions"].as_array().unwrap().clone();
    assert_eq!(list.len(), 3);
    assert_eq!((list[0]["number"].as_i64(), list[0]["instructions"].as_str(), list[0]["trigger"].clone()), (Some(3), Some("Post a digest."), v1["trigger"].clone()));
    assert_eq!(a.auto(id)["instructions"], "Post a digest.");
    // One version can be read alone; people who don't see the automation get 404.
    let one = a.ok(&a.mia, "GET", &format!("{path}/1"), json!({})).await;
    assert_eq!(one["instructions"], "Post a digest.");
    let secret = a.automation(&a.owner, json!({"name": "Secret digest", "team_id": a.sec, "trigger": {"type": "webhook"}}));
    let secret = secret.await;
    let (s, _) = a.send(&a.mia, "GET", &format!("/api/automations/{secret}/versions"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Versions go with the automation when it is purged.
    a.store.with_conn(|c| c.execute("DELETE FROM automations WHERE id = ?1", [id])).unwrap();
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM automation_versions WHERE automation_id = 'auto-v'"), 0);
}

// ---- AUTO-27: run failure notifications --------------------------------------------------------------

#[tokio::test]
async fn failed_runs_notify_the_owner_and_whoever_started_them_in_the_inbox() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Daily digest", "team_id": a.tng, "trigger": schedule("daily", "2026-12-08", "13:00", "UTC", &[])})).await;
    // A run that succeeds notifies nobody.
    a.model.push(0, "All good.");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    assert_eq!(a.wait(v["id"].as_str().unwrap()).await["status"], "succeeded");
    assert!(notifications(&a, &a.mia, "automation_run_failed").is_empty());
    // A scheduled run fails: its owner hears about it, with the error and the run to open.
    a.model.push(0, "FAIL");
    a.store.set_now(Some(T0 + HOUR));
    let started = a.pump().await;
    let run = a.wait(&started[0]).await;
    assert_eq!(run["status"], "failed", "{run} {started:?} seen {}", a.model.seen().len());
    let n = notifications(&a, &a.mia, "automation_run_failed");
    assert_eq!(n.len(), 1);
    assert_eq!((n[0]["data"]["automation_id"].as_str(), n[0]["data"]["run_id"].as_str(), n[0]["data"]["automation_name"].as_str()), (Some(auto.as_str()), run["id"].as_str(), Some("Daily digest")));
    assert!(n[0]["data"]["error"].as_str().unwrap_or_default().len() > 3, "{}", n[0]);
    assert_eq!(n[0]["actor_id"], Value::Null);
    // It reached Mia's replica as a private op (nobody else's).
    let op_audience: String = a.store.with_conn(|c| c.query_row("SELECT audience FROM ops WHERE entity = 'notifications' AND entity_id = ?1", [n[0]["id"].as_str().unwrap()], |r| r.get(0))).unwrap();
    assert_eq!(op_audience, a.mia);
    // A manual run by an admin that fails: the owner and the admin who started it.
    a.model.push(0, "FAIL");
    let v = a.ok(&a.adam, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    assert_eq!(a.wait(v["id"].as_str().unwrap()).await["status"], "failed");
    assert_eq!(notifications(&a, &a.mia, "automation_run_failed").len(), 2);
    assert_eq!(notifications(&a, &a.adam, "automation_run_failed").len(), 1);
    // A failed dry run is only shown to its starter in the run itself: no inbox item.
    a.model.push(0, "FAIL");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/dry-run"), json!({})).await;
    assert_eq!(a.wait(v["id"].as_str().unwrap()).await["status"], "failed");
    assert_eq!(notifications(&a, &a.mia, "automation_run_failed").len(), 2);
    // Cancelled runs aren't failures.
    a.model.push(400, "Slow answer.");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    let rid = v["id"].as_str().unwrap().to_string();
    tokio::time::sleep(Duration::from_millis(60)).await;
    a.ok(&a.mia, "POST", &format!("/api/automation-runs/{rid}/cancel"), json!({})).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(a.row(&automations::AUTOMATION_RUNS, &rid)["status"], "cancelled");
    assert_eq!(notifications(&a, &a.mia, "automation_run_failed").len(), 2);
}

// ---- AUTO-04: draft from a prompt ----------------------------------------------------------------

#[tokio::test]
async fn drafting_from_a_prompt_proposes_instructions_and_a_trigger_for_review() {
    let a = app().await;
    a.model.push(0, r#"Here is a draft:
{"name": "Weekly wins", "description": "Monday summary of finished work", "instructions": "Every Monday, list the issues the team completed last week and post a short summary.", "trigger": {"type": "schedule", "schedule": {"frequency": "weekly", "interval": 1, "start_date": "2026-12-14", "time": "09:00", "timezone": "Europe/Zurich", "weekdays": [1]}}}"#);
    let v = a.ok(&a.mia, "POST", "/api/automations/draft", json!({"prompt": "Every Monday, summarize the issues my team completed last week", "team_id": a.tng})).await;
    let d = &v["automation"];
    assert_eq!((d["name"].as_str(), d["draft"].as_bool(), d["enabled"].as_bool(), d["team_id"].as_str(), d["owner_id"].as_str()), (Some("Weekly wins"), Some(true), Some(false), Some(a.tng.as_str()), Some(a.mia.as_str())));
    assert_eq!(d["trigger"]["type"], "schedule");
    assert_eq!(d["trigger"]["schedule"]["weekdays"], json!([1]));
    assert!(d["instructions"].as_str().unwrap().contains("completed last week"));
    assert_eq!(v["trigger_note"], Value::Null);
    // The model saw the request, the place and today's date; it ran as Mia, billed as drafting.
    let seen = a.model.seen();
    let last = seen.last().unwrap();
    assert!(last.text().contains("summarize the issues my team completed"), "{}", last.text());
    assert!(last.system.contains("schedule") && last.system.contains("2026-12-08"), "{}", last.system);
    let (feature, user): (String, String) = a.store.with_conn(|c| c.query_row("SELECT feature, user_id FROM ai_usage ORDER BY created_ms DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!((feature.as_str(), user.as_str()), ("automation_draft", a.mia.as_str()));
    // A proposed trigger the place can't have is left out, with the reason, for the person to fix.
    a.model.push(0, r#"{"name": "Initiative watch", "instructions": "Comment when an initiative changes.", "trigger": {"type": "event", "entity": "initiatives", "event": "updated"}}"#);
    let v = a.ok(&a.mia, "POST", "/api/automations/draft", json!({"prompt": "Watch initiatives", "team_id": a.tng})).await;
    assert_eq!(v["automation"]["trigger"], json!({}));
    assert!(v["trigger_note"].as_str().unwrap().contains("workspace automation"), "{v}");
    // No usable answer: 502, nothing created.
    let before = a.sql_count("SELECT COUNT(*) FROM automations");
    a.model.push(0, "I can't help with that.");
    let (s, _) = a.send(&a.mia, "POST", "/api/automations/draft", Some(json!({"prompt": "Something"}))).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM automations"), before);
    // Empty prompts, guests and a workspace without automations are refused.
    let (s, _) = a.send(&a.mia, "POST", "/api/automations/draft", Some(json!({"prompt": "  "}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = a.send(&a.gus, "POST", "/api/automations/draft", Some(json!({"prompt": "x", "team_id": a.tng}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    a.ok(&a.owner, "PUT", "/api/automations/settings", json!({"enabled": false})).await;
    let (s, _) = a.send(&a.mia, "POST", "/api/automations/draft", Some(json!({"prompt": "x"}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
}

// ---- AUTO-03: build an automation from an agent chat ----------------------------------------------

#[tokio::test]
async fn the_agent_turns_a_chat_into_an_automation_draft_and_asks_where_it_should_live() {
    let a = app().await;
    let args = |v: Value| v.as_object().unwrap().clone();
    let call = |user: &str, v: Value| tangent_server::agent::tools::call(&a.store, user, URL, "create_automation", &args(v), false);
    // Several places to choose from and none named: the agent is told to ask.
    let asked = call(&a.mia, json!({"name": "Weekly wins", "instructions": "Summarize finished issues."})).unwrap_err();
    assert!(asked.contains("Ask") && asked.contains("Workspace") && asked.contains("TNG"), "{asked}");
    // A trigger the place can't have: created without it, and the agent hears what is missing.
    let r = call(&a.mia, json!({"name": "Initiative watch", "instructions": "Note changes.", "team": "TNG", "trigger": {"type": "event", "entity": "initiatives", "event": "updated"}})).unwrap();
    assert_eq!((r["draft"].as_bool(), r["place"].as_str()), (Some(true), Some("Tangent")));
    assert!(r["missing"].as_array().unwrap().iter().any(|m| m.as_str().unwrap().contains("trigger")), "{r}");
    // Read-only callers (comment invocations) can't create automations.
    assert!(tangent_server::agent::tools::call(&a.store, &a.mia, URL, "create_automation", &args(json!({"name": "x", "instructions": "y", "team": "TNG"})), true).is_err());
    // Guests can't; nor can anyone while automations are off (the store refuses).
    assert!(call(&a.gus, json!({"name": "x", "instructions": "y", "team": "TNG"})).is_err());

    // In a chat: after a good result the person asks for an automation, and the agent calls the tool.
    a.model.push(0, r#"<tool name="create_automation">{"name": "Weekly wins", "description": "Monday summary", "instructions": "Every Monday at 9, list the issues TNG completed last week and post a short summary.", "team": "TNG", "trigger": {"type": "schedule", "schedule": {"frequency": "weekly", "interval": 1, "start_date": "2026-12-14", "time": "09:00", "timezone": "UTC", "weekdays": [1]}}}</tool>"#);
    a.model.push(0, "I made a draft automation, **Weekly wins**. Review it under Automations › Drafts and create it when it looks right.");
    let answer = tangent_server::agent::ask(&a.store, URL, &a.mia, "Turn what we just did into an automation that runs every Monday.", None).await.unwrap();
    assert!(answer.contains("Weekly wins"));
    let id: String = a.store.with_conn(|c| c.query_row("SELECT id FROM automations WHERE name = 'Weekly wins'", [], |r| r.get(0))).unwrap();
    let row = a.auto(&id);
    assert_eq!((row["draft"].as_bool(), row["owner_id"].as_str(), row["team_id"].as_str()), (Some(true), Some(a.mia.as_str()), Some(a.tng.as_str())));
    assert_eq!(row["trigger"]["schedule"]["weekdays"], json!([1]));
    // The tool's result told the model where it is and that it awaits review.
    let fed = a.model.seen().last().unwrap().text();
    assert!(fed.contains("\"draft\":true") || fed.contains("\"draft\": true"), "{fed}");
    // Automation runs never create automations.
    a.ok(&a.owner, "PUT", "/api/automations/settings", json!({"enabled": false})).await;
    assert!(call(&a.mia, json!({"name": "x", "instructions": "y", "team": "TNG"})).unwrap_err().contains("switched off"));
}

// ---- AUTO-05, AUTO-08, AUTO-09, AUTO-10: templates -----------------------------------------------

#[tokio::test]
async fn starter_templates_ask_setup_questions_and_start_drafts() {
    let a = app().await;
    let t = a.ok(&a.mia, "GET", "/api/automations/templates", json!({})).await;
    let keys: Vec<&str> = t["builtin"].as_array().unwrap().iter().map(|x| x["key"].as_str().unwrap()).collect();
    assert_eq!(keys, ["fix_bugs", "triage_helper", "answer_questions", "weekly_recap", "project_hygiene"]);
    let recap = t["builtin"].as_array().unwrap().iter().find(|x| x["key"] == "weekly_recap").unwrap();
    assert!(recap["questions"].as_array().unwrap().len() >= 2, "{recap}");
    let slack = t["builtin"].as_array().unwrap().iter().find(|x| x["key"] == "answer_questions").unwrap();
    assert_eq!(slack["available"], json!(true));
    assert_eq!(slack["questions"][0]["key"], "detail");
    // Weekly recap in TNG, posted Fridays, about projects: a draft for review with the answers applied.
    let v = a.ok(&a.mia, "POST", "/api/automations/from-template", json!({"template": "weekly_recap", "team_id": a.tng, "answers": {"day": "friday", "scope": "projects"}})).await;
    let d = &v["automation"];
    assert_eq!((d["draft"].as_bool(), d["enabled"].as_bool(), d["owner_id"].as_str(), d["name"].as_str()), (Some(true), Some(false), Some(a.mia.as_str()), Some("Weekly recap")));
    assert_eq!(d["trigger"]["schedule"]["weekdays"], json!([5]));
    assert_eq!(d["trigger"]["schedule"]["frequency"], "weekly");
    assert!(d["instructions"].as_str().unwrap().to_lowercase().contains("project"), "{d}");
    // Unanswered questions take their first choice.
    let v = a.ok(&a.mia, "POST", "/api/automations/from-template", json!({"template": "project_hygiene", "team_id": null})).await;
    assert_eq!(v["automation"]["team_id"], Value::Null);
    // A wrong answer, a triage template outside a team, missing Slack destination: 400.
    for body in [
        json!({"template": "weekly_recap", "team_id": a.tng, "answers": {"day": "someday"}}),
        json!({"template": "triage_helper", "team_id": null}),
        json!({"template": "answer_questions", "team_id": a.tng}),
        json!({"template": "nope", "team_id": a.tng}),
    ] {
        let (s, v) = a.send(&a.mia, "POST", "/api/automations/from-template", Some(body.clone())).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body} -> {v}");
    }
    // Triage helper in TNG: a triage trigger, its question applied.
    let v = a.ok(&a.mia, "POST", "/api/automations/from-template", json!({"template": "triage_helper", "team_id": a.tng, "answers": {"reply": "ask"}})).await;
    assert_eq!(v["automation"]["trigger"]["type"], "triage");
    assert!(v["automation"]["instructions"].as_str().unwrap().contains("steps to reproduce"));
    let (s, _) = a.send(&a.gus, "POST", "/api/automations/from-template", Some(json!({"template": "weekly_recap", "team_id": a.tng}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn workspace_templates_keep_the_workflow_but_not_owner_state_or_access() {
    let a = app().await;
    let sched = schedule("weekly", "2026-12-09", "08:30", "Europe/Zurich", &[3]);
    let src = a
        .automation(&a.mia, json!({"name": "Release notes", "description": "Draft notes", "team_id": a.tng, "instructions": "Write release notes from merged work.", "trigger": sched, "access": {"write": false, "teams": [a.tng]}}))
        .await;
    let hook = a.automation(&a.mia, json!({"name": "Hook", "trigger": {"type": "webhook"}})).await;
    // Webhook (and pull request) automations can't be templates.
    let (s, v) = a.send(&a.mia, "POST", &format!("/api/automations/{hook}/save-as-template"), Some(json!({"name": "Hook template"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let t = a.ok(&a.mia, "POST", &format!("/api/automations/{src}/save-as-template"), json!({"name": "Weekly release notes", "icon": "📝", "description": "Notes every Wednesday"})).await;
    let tid = t["id"].as_str().unwrap().to_string();
    assert_eq!((t["name"].as_str(), t["icon"].as_str(), t["created_by"].as_str()), (Some("Weekly release notes"), Some("📝"), Some(a.mia.as_str())));
    assert_eq!(t["workflow"]["instructions"], "Write release notes from merged work.");
    assert_eq!(t["workflow"]["trigger"]["schedule"]["weekdays"], json!([3]));
    for gone in ["owner_id", "enabled", "access", "draft", "team_id"] {
        assert!(t["workflow"].get(gone).is_none(), "{gone} carried over: {t}");
    }
    // Listed for everyone but guests, workspace templates first.
    let list = a.ok(&a.adam, "GET", "/api/automations/templates", json!({})).await;
    assert_eq!(list["workspace"][0]["id"], json!(tid));
    let (s, _) = a.send(&a.gus, "GET", "/api/automations/templates", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // Using it: a separate draft, owned by whoever uses it, off, with default access.
    let v = a.ok(&a.owner, "POST", "/api/automations/from-template", json!({"template": tid, "team_id": null})).await;
    let d = &v["automation"];
    assert_eq!((d["draft"].as_bool(), d["enabled"].as_bool(), d["owner_id"].as_str(), d["team_id"].clone()), (Some(true), Some(false), Some(a.owner.as_str()), Value::Null));
    assert_eq!(d["access"], json!({"write": true, "teams": null}));
    assert_eq!(d["instructions"], "Write release notes from merged work.");
    assert_eq!(d["name"], "Weekly release notes");
    // Edit details: name, icon and description only; the workflow can't change this way.
    let e = a.ok(&a.mia, "PATCH", &format!("/api/automation-templates/{tid}"), json!({"name": "Release notes (Wed)", "icon": "🚀", "description": ""})).await;
    assert_eq!((e["name"].as_str(), e["icon"].as_str(), e["workflow"]["instructions"].as_str()), (Some("Release notes (Wed)"), Some("🚀"), Some("Write release notes from merged work.")));
    let (s, v) = a.send(&a.mia, "PATCH", &format!("/api/automation-templates/{tid}"), Some(json!({"instructions": "Other"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = a.send(&a.mia, "PATCH", &format!("/api/automation-templates/{tid}"), Some(json!({"name": ""}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // A triage template needs a team with triage on.
    let tri = a.automation(&a.mia, json!({"name": "Triage", "team_id": a.tng, "trigger": {"type": "triage", "conditions": []}})).await;
    let tt = a.ok(&a.mia, "POST", &format!("/api/automations/{tri}/save-as-template"), json!({"name": "Triage template"})).await;
    let (s, _) = a.send(&a.mia, "POST", "/api/automations/from-template", Some(json!({"template": tt["id"], "team_id": null}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // AUTO-10: who may manage templates, set by owners: all members (default), admins, owners.
    let perms = a.ok(&a.mia, "GET", "/api/workspace/permissions", json!({})).await;
    assert_eq!(perms["permissions"]["manage_automation_templates"], "member");
    let (s, _) = a.send(&a.adam, "PUT", "/api/workspace/permissions", Some(json!({"manage_automation_templates": "owner"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "only owners set it");
    a.ok(&a.owner, "PUT", "/api/workspace/permissions", json!({"manage_automation_templates": "admin"})).await;
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/automations/{src}/save-as-template"), Some(json!({"name": "Again"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = a.send(&a.mia, "PATCH", &format!("/api/automation-templates/{tid}"), Some(json!({"name": "Mine"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = a.send(&a.mia, "DELETE", &format!("/api/automation-templates/{tid}"), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // Members may still use templates.
    a.ok(&a.mia, "POST", "/api/automations/from-template", json!({"template": tid, "team_id": a.tng})).await;
    // Admins may; saving also needs the right to edit that automation (Adam may, as an admin).
    a.ok(&a.adam, "POST", &format!("/api/automations/{src}/save-as-template"), json!({"name": "Adam's"})).await;
    a.ok(&a.adam, "DELETE", &format!("/api/automation-templates/{tid}"), json!({})).await;
    let list = a.ok(&a.mia, "GET", "/api/automations/templates", json!({})).await;
    assert!(!list["workspace"].as_array().unwrap().iter().any(|t| t["id"] == json!(tid)));
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM audit_events WHERE type LIKE 'automation_template.%'"), 5);
}

// ---- AUTO-07: duplicate and move -----------------------------------------------------------------------

#[tokio::test]
async fn automations_duplicate_and_move_between_the_workspace_and_teams() {
    let a = app().await;
    let sched = schedule("daily", "2026-12-09", "09:00", "UTC", &[]);
    let ws_auto = a.automation(&a.mia, json!({"name": "Digest", "description": "Daily", "instructions": "Post a digest.", "trigger": sched})).await;
    // Duplicate: a draft copy in the same place, owned by whoever duplicated it.
    let copy = a.ok(&a.adam, "POST", &format!("/api/automations/{ws_auto}/duplicate"), json!({})).await;
    assert_eq!((copy["name"].as_str(), copy["draft"].as_bool(), copy["enabled"].as_bool(), copy["owner_id"].as_str(), copy["team_id"].clone()), (Some("Digest (copy)"), Some(true), Some(false), Some(a.adam.as_str()), Value::Null));
    assert_eq!((copy["instructions"].as_str(), copy["trigger"].clone()), (Some("Post a digest."), a.auto(&ws_auto)["trigger"].clone()));
    let (s, _) = a.send(&a.gus, "POST", &format!("/api/automations/{ws_auto}/duplicate"), Some(json!({}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Move the workspace automation into TNG (Mia is a member): it keeps its id, runs and settings.
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{ws_auto}/run"), json!({})).await;
    a.wait(v["id"].as_str().unwrap()).await;
    a.mutate(&a.mia, "automations", &ws_auto, "update", json!({"team_id": a.tng})).await.unwrap();
    let row = a.auto(&ws_auto);
    assert_eq!((row["team_id"].as_str(), row["enabled"].as_bool(), row["owner_id"].as_str()), (Some(a.tng.as_str()), Some(true), Some(a.mia.as_str())));
    assert_eq!(a.runs(&ws_auto)[0]["team_id"].as_str(), Some(a.tng.as_str()), "its runs follow");
    // Guests of TNG now see it; the move is recorded for them.
    // Into a team Mia isn't in: refused. Back to the workspace: fine.
    let err = a.mutate(&a.mia, "automations", &ws_auto, "update", json!({"team_id": a.sec})).await.unwrap_err();
    assert!(err.contains("join the team") || err.contains("access to that team"), "{err}");
    a.mutate(&a.mia, "automations", &ws_auto, "update", json!({"team_id": null})).await.unwrap();
    assert_eq!(a.auto(&ws_auto)["team_id"], Value::Null);
    // Gus (a guest of TNG) loses it again: an access delete op just for him.
    let gus_deletes: i64 = a.store.with_conn(|c| {
        c.query_row("SELECT COUNT(*) FROM ops WHERE entity = 'automations' AND entity_id = ?1 AND data IS NULL AND audience = ?2", [&ws_auto, &a.gus], |r| r.get(0))
    }).unwrap();
    assert_eq!(gus_deletes, 1);
    // Into the private team SEC (Olga is in it): people outside SEC get a delete op for it and its runs.
    a.mutate(&a.owner, "automations", &ws_auto, "update", json!({"team_id": a.sec})).await.unwrap();
    let mia_deletes: i64 = a.store.with_conn(|c| {
        c.query_row("SELECT COUNT(*) FROM ops WHERE entity IN ('automations', 'automation_runs') AND data IS NULL AND audience = ?1", [&a.mia], |r| r.get(0))
    }).unwrap();
    assert_eq!(mia_deletes, 2, "the automation and its one run");
    // A triage automation can't leave its team for the workspace; workspace-only triggers can't enter a team.
    let tri = a.automation(&a.mia, json!({"name": "Triage", "team_id": a.tng, "trigger": {"type": "triage", "conditions": []}})).await;
    let err = a.mutate(&a.mia, "automations", &tri, "update", json!({"team_id": null})).await.unwrap_err();
    assert!(err.contains("triage automations belong to a team"), "{err}");
    let ini = a.automation(&a.mia, json!({"name": "Initiatives", "trigger": {"type": "event", "entity": "initiatives", "event": "updated"}})).await;
    let err = a.mutate(&a.mia, "automations", &ini, "update", json!({"team_id": a.tng})).await.unwrap_err();
    assert!(err.contains("workspace automation"), "{err}");
    // Moving doesn't change what it does, so it keeps its owner, and it's audited.
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM audit_events WHERE type = 'automation.moved'"), 3);
}

// ---- AUTO-50: run on a multi-issue selection ----------------------------------------------------------

#[tokio::test]
async fn running_on_a_selection_starts_one_run_per_issue() {
    let a = app().await;
    for (id, t) in [("tng-2", "Second"), ("tng-3", "Third")] {
        a.mutate(&a.mia, "issues", id, "create", json!({"team_id": a.tng, "title": t})).await.unwrap();
    }
    a.mutate(&a.owner, "issues", "sec-1", "create", json!({"team_id": a.sec, "title": "Secret"})).await.unwrap();
    let auto = a.automation(&a.mia, json!({"name": "Label helper", "team_id": a.tng, "trigger": {"type": "event", "entity": "issues", "event": "updated"}})).await;
    let path = format!("/api/automations/{auto}/run");
    let v = a.ok(&a.mia, "POST", &path, json!({"targets": ["TNG-1", "TNG-2", "TNG-3"]})).await;
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 3);
    let ids: Vec<String> = runs.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
    let done = a.wait_all(&ids).await;
    let mut targets: Vec<&str> = done.iter().map(|r| r["target_id"].as_str().unwrap()).collect();
    targets.sort();
    assert_eq!(targets, ["tng-1", "tng-2", "tng-3"]);
    assert!(done.iter().all(|r| r["status"] == "succeeded" && r["trigger_kind"] == "manual" && r["trigger"]["selection"] == json!(3)), "{done:?}");
    // One bad item refuses the whole selection before anything starts.
    let before = a.runs(&auto).len();
    let (s, v) = a.send(&a.mia, "POST", &path, Some(json!({"targets": ["TNG-1", "SEC-1"]}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = a.send(&a.owner, "POST", &path, Some(json!({"targets": ["TNG-1", "SEC-1"]}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "an issue outside the automation's team");
    let many: Vec<String> = (0..51).map(|_| "TNG-1".to_string()).collect();
    let (s, _) = a.send(&a.mia, "POST", &path, Some(json!({"targets": many}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(a.runs(&auto).len(), before);
    // A schedule automation in the workspace takes a selection too: each issue as the run's item.
    let ws = a.automation(&a.mia, json!({"name": "Digest", "trigger": schedule("daily", "2026-12-09", "09:00", "UTC", &[])})).await;
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{ws}/run"), json!({"targets": ["TNG-2", "TNG-3"]})).await;
    assert_eq!(v["runs"].as_array().unwrap().len(), 2);
    let ids: Vec<String> = v["runs"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
    a.wait_all(&ids).await;
    assert!(a.model.seen().last().unwrap().text().contains("The issue: TNG-"));
}

/// AUTO-03 privacy: the create-automation tool resolves `team` only among the teams the caller
/// sees, so a private team they're not in answers exactly like one that doesn't exist, by key,
/// name or id.
#[tokio::test]
async fn the_create_automation_tool_answers_a_hidden_team_like_a_missing_one() {
    let a = app().await;
    let args = |v: Value| v.as_object().unwrap().clone();
    let call = |user: &str, team: &str| tangent_server::agent::tools::call(&a.store, user, URL, "create_automation", &args(json!({"name": "x", "instructions": "y", "team": team})), false);
    for (hidden, missing) in [("SEC", "NOPE"), ("Secret", "Nonexistent"), (a.sec.as_str(), "00000000-0000-0000-0000-000000000000")] {
        let (h, m) = (call(&a.mia, hidden).unwrap_err(), call(&a.mia, missing).unwrap_err());
        assert_eq!(h.replace(hidden, "?"), m.replace(missing, "?"), "a hidden team reads as a missing one");
    }
    // Pia, in SEC, can still name it.
    assert_eq!(call(&a.pia, "SEC").unwrap()["place"], "Secret");
}

#[tokio::test]
async fn bug_fixer_needs_a_real_label_and_hosted_drafts_require_a_prepared_repository() {
    let a = app().await;
    let endpoint = "/api/automations/from-template";
    a.mutate(&a.mia, "labels", "bug-test", "create", json!({"name":"Regression","team_id":a.tng,"color":"#eee"})).await.unwrap();
    let mut request = json!({"template":"fix_bugs","team_id":a.tng,"answers":{"when":"high","action":"plan","label":"bug-test"}});
    let plan = a.ok(&a.mia, "POST",endpoint,request.clone()).await;
    let row = &plan["automation"];
    assert_eq!(row["trigger"]["conditions"], json!([
        {"field":"priority","op":"is","value":2}, {"field":"label","op":"includes","value":["bug-test"]}]));
    assert_ne!(row["capabilities"]["code"], "write");
    assert!(row["instructions"].as_str().unwrap().contains("fix plan"));
    request["team_id"] = Value::Null;
    assert_eq!(a.send(&a.mia, "POST",endpoint,Some(request.clone())).await.0, StatusCode::BAD_REQUEST);
    request["team_id"] = json!(a.tng);
    request["answers"]["action"] = json!("draft");
    request["answers"]["repository"] = json!("studio/web");
    let (code, err) = a.send(&a.mia, "POST",endpoint,Some(request)).await;
    assert_eq!(code,StatusCode::BAD_REQUEST);
    assert!(err.to_string().contains("prepared repository"), "{err}");
}

#[test]
fn hosted_drafts_are_opt_in_and_not_exposed_for_read_only_runs() {
    use automations::capabilities::{Caps, tool_specs};
    let mut caps = Caps::of(&json!({"code":"write","coding_repo":"studio/web"}));
    assert_eq!(caps.json()["coding_repo"], "studio/web");
    let start = |c: &Caps, write| tool_specs(c,false,write).into_iter().find(|t|t["name"]=="start_coding_session");
    let spec = start(&caps,true).unwrap();
    assert_eq!(spec["inputSchema"]["properties"]["repo"]["enum"],json!(["studio/web"]));
    assert!(spec["inputSchema"]["properties"]["agent"].is_null());
    assert!(start(&caps,false).is_none());
    caps.code = "read".into();
    assert!(start(&caps,true).is_none());
    caps.code = "none".into();
    assert!(start(&caps,true).is_none());
    let old = Caps::of(&json!({"code":"write"}));
    assert!(old.json().get("coding_repo").is_none());
    assert!(start(&old,true).unwrap()["inputSchema"]["properties"]["agent"].is_object());
}
