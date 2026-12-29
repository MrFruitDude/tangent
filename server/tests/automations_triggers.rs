//! Automation triggers on pull requests (AUTO-14, AUTO-15), customers and documents (AUTO-46),
//! teams (AUTO-47), Slack messages and reactions with the Slack connector and its admin gate
//! (AUTO-19 to AUTO-22), and rule-based hand-off to outside agents (AUTO-43). Pull request
//! activity arrives as signed GitHub deliveries (tests/fixtures/github/), Slack's as signed
//! Events API callbacks (tests/fixtures/slack/ and slack_kit), against a scripted model.

mod slack_kit;
#[path = "shared/agents.rs"]
mod agents;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, automations, router_with, seed};
use tower::ServiceExt;

/// 2026-12-08 12:00 UTC.
const T0: i64 = 1_796_731_200_000;
const URL: &str = slack_kit::PUBLIC_URL;
const GH_SECRET: &str = "github-secret-for-automation-triggers";
const REPO: &str = "tangent-dev/tangent";

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn gh_fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/github/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

/// A model that answers from a script; lines of `<tool name="…">{…}</tool>` become tool calls.
struct Model {
    base: String,
    seen: Arc<Mutex<Vec<String>>>,
    script: Arc<Mutex<VecDeque<String>>>,
}

impl Model {
    fn push(&self, text: &str) {
        self.script.lock().unwrap().push_back(text.to_string());
    }
    fn last_prompt(&self) -> String {
        self.seen.lock().unwrap().last().cloned().unwrap_or_default()
    }
}

async fn model() -> Model {
    let seen = Arc::new(Mutex::new(vec![]));
    let script: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    let (s, sc) = (seen.clone(), script.clone());
    let app = Router::new().fallback(move |body: String| {
        let (s, sc) = (s.clone(), sc.clone());
        async move {
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            s.lock().unwrap().push(body["messages"].to_string());
            let tools = body["tools"].as_array().is_some_and(|t| !t.is_empty());
            let text = sc.lock().unwrap().pop_front().unwrap_or_else(|| "Done.".into());
            let re = regex::Regex::new(r#"^<tool name="([a-z_]+)">(.*)</tool>$"#).unwrap();
            let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            let blocks: Vec<Value> = lines
                .iter()
                .enumerate()
                .filter_map(|(i, l)| {
                    let c = re.captures(l)?;
                    Some(json!({"type": "tool_use", "id": format!("toolu_{}_{i}", uuid::Uuid::new_v4().simple()), "name": &c[1], "input": serde_json::from_str::<Value>(&c[2]).unwrap_or(json!({}))}))
                })
                .collect();
            let content = if tools && !blocks.is_empty() && blocks.len() == lines.len() { json!(blocks) } else { json!([{"type": "text", "text": text}]) };
            (StatusCode::OK, axum::Json(json!({"content": content, "usage": {"input_tokens": 100, "output_tokens": 20}})))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { base: format!("http://{addr}"), seen, script }
}

/// Ada the owner (Slack user U0ADA), Mia a member of TNG, Bo a member of TNG (Slack U0BO), team
/// TNG with TNG-1, Slack installed (workspace T0ACME), automations on, the GitHub repo allowed.
struct App {
    router: Router,
    store: Arc<Store>,
    config: Config,
    slack: slack_kit::Mock,
    model: Model,
    ada: String,
    mia: String,
    bo: String,
    tng: String,
    tok: std::collections::HashMap<String, String>,
}

async fn app() -> App {
    let slack = slack_kit::mock().await;
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let mk = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        tangent_server::auth::set_role(&store, &id, role).unwrap();
        id
    };
    let ada = mk("Ada Admin", "ada@example.com", "owner");
    let mia = mk("Mia Member", "mia@example.com", "member");
    let bo = mk("Bo Builder", "bo@example.com", "member");
    let (tng, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    for u in [&mia, &bo] {
        store.mutate(&ada, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": tng, "user_id": u}))]).unwrap();
    }
    store.mutate(&ada, None, &[m("issues", "tng-1", "create", json!({"team_id": tng, "title": "Login button is broken on Safari"}))]).unwrap();
    let mut tok = std::collections::HashMap::new();
    for u in [&ada, &mia, &bo] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let mut config = slack_kit::config(&slack);
    config.github_webhook_secret = Some(GH_SECRET.into());
    automations::slack::register(&store, Arc::new(config.clone()));
    let router = router_with(store.clone(), config.clone());
    let model = model().await;
    let a = App { router, store, config, slack, model, ada, mia, bo, tng, tok };
    a.ok(&a.ada, "POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "sk-test", "base_url": a.model.base})).await;
    a.ok(&a.ada, "PUT", "/api/automations/settings", json!({"enabled": true})).await;
    a.ok(&a.ada, "PUT", "/api/codehost/settings", json!({"automation_repos": [REPO]})).await;
    // Slack, through the real OAuth callback.
    let out = a.ok(&a.ada, "POST", "/api/slack/install", json!({})).await;
    let url = out["url"].as_str().unwrap().to_string();
    let state = url.split("state=").nth(1).unwrap().split('&').next().unwrap().to_string();
    let req = Request::builder().uri(format!("/api/slack/oauth/callback?code=c0de&state={state}")).body(Body::empty()).unwrap();
    let _ = a.router.clone().oneshot(req).await.unwrap();
    a.pump().await;
    a
}

impl App {
    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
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
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn ok(&self, user: &str, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(user, method, path, Some(body)).await;
        assert!(s.is_success(), "{method} {path} -> {s}: {v}");
        v
    }

    async fn mutate(&self, user: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        let body = json!({"client_id": "test", "mutations": [{"mutation_id": uuid::Uuid::new_v4().to_string(), "entity": entity, "id": id, "kind": kind, "data": data}]});
        let (s, v) = self.send(user, "POST", "/api/mutate", Some(body)).await;
        if s.is_success() { Ok(()) } else { Err(v["error"]["message"].as_str().unwrap_or_default().to_string()) }
    }

    /// A published, switched-on automation as `user`.
    async fn automation(&self, user: &str, data: Value) -> Result<String, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut d = json!({"name": "Automation", "instructions": "Do the thing.", "draft": false, "enabled": true});
        for (k, v) in data.as_object().unwrap() {
            d[k] = v.clone();
        }
        self.mutate(user, "automations", &id, "create", d).await.map(|_| id)
    }

    async fn pump(&self) -> Vec<String> {
        automations::pump(&self.store, URL).await
    }

    /// Run the engine and wait for the runs it started.
    async fn fire(&self) -> Vec<Value> {
        let ids = self.pump().await;
        let mut out = vec![];
        for id in ids {
            out.push(self.wait(&id).await);
        }
        out
    }

    fn run(&self, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &automations::AUTOMATION_RUNS, id)).unwrap().unwrap_or(Value::Null)
    }

    async fn wait(&self, run: &str) -> Value {
        for _ in 0..400 {
            let r = self.run(run);
            if !matches!(r["status"].as_str(), Some("queued" | "running")) {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("run {run} never finished");
    }

    async fn github(&self, event: &str, payload: &Value) -> Value {
        let body = payload.to_string().into_bytes();
        let req = Request::post("/api/github/webhook")
            .header("content-type", "application/json")
            .header("x-github-event", event)
            .header("x-hub-signature-256", tangent_server::github::sign(GH_SECRET, &body))
            .body(Body::from(body))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        assert_eq!(status, StatusCode::OK, "{event}: {v}");
        v
    }

    async fn slack_event(&self, payload: &Value) {
        let body = payload.to_string().into_bytes();
        let ts = (self.store.now_ms() / 1000).to_string();
        let req = Request::post("/api/slack/events")
            .header("content-type", "application/json")
            .header("x-slack-request-timestamp", &ts)
            .header("x-slack-signature", tangent_server::chat::sign_v0(slack_kit::SECRET, &ts, &body))
            .body(Body::from(body))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        self.config.slack.tasks.settle().await;
    }

    fn count(&self, sql: &str) -> i64 {
        self.store.with_conn(|c| c.query_row(sql, [], |r| r.get(0))).unwrap()
    }

    fn link_slack(&self, user: &str, external: &str) {
        self.store
            .with_conn(|c| {
                c.execute(
                    "INSERT OR REPLACE INTO chat_users (provider, workspace_id, external_user_id, user_id, confirmed, dm, created_at) VALUES ('slack', 'T0ACME', ?1, ?2, 1, 0, '2026-12-08')",
                    [external, user],
                )
            })
            .unwrap();
    }
}

fn pr_trigger(events: &[&str]) -> Value {
    json!({"type": "pull_request", "events": events, "repos": [REPO]})
}

// ---- AUTO-14: pull request triggers ----------------------------------------------------------------

#[tokio::test]
async fn pull_request_triggers_fire_on_every_kind_of_pull_request_activity() {
    let a = app().await;
    let every = ["opened", "team_reviewers_added", "checks_passed", "checks_failed", "comment_added", "comment_resolved", "merged"];
    let mut ids = std::collections::HashMap::new();
    for e in every {
        ids.insert(a.automation(&a.ada, json!({"name": format!("On {e}"), "trigger": pr_trigger(&[e])})).await.unwrap(), e);
    }
    // A repository automations may not use is refused.
    let err = a.automation(&a.ada, json!({"trigger": {"type": "pull_request", "events": ["opened"], "repos": ["acme/other"]}})).await.unwrap_err();
    assert!(err.contains("isn't a repository automations may use"), "{err}");
    let fired_for = |runs: &[Value]| -> Vec<String> { runs.iter().map(|r| r["trigger"]["event"].as_str().unwrap_or_default().to_string()).collect() };

    a.github("pull_request", &gh_fixture("pull_request_opened")).await;
    assert_eq!(fired_for(&a.fire().await), ["opened"]);
    a.github("pull_request", &gh_fixture("pull_request_team_review_requested")).await;
    assert_eq!(fired_for(&a.fire().await), ["team_reviewers_added"]);
    // Checks of the head commit pass, then another suite fails: two transitions.
    a.github("check_suite", &gh_fixture("check_suite_completed")).await;
    assert_eq!(fired_for(&a.fire().await), ["checks_passed"]);
    a.github("check_suite", &gh_fixture("check_suite_failed")).await;
    let runs = a.fire().await;
    assert_eq!(fired_for(&runs), ["checks_failed"]);
    assert!(a.model.last_prompt().contains("Checks: failed"), "{}", a.model.last_prompt());
    // The same failure again changes nothing.
    a.github("check_suite", &gh_fixture("check_suite_failed")).await;
    assert!(a.fire().await.is_empty());
    a.github("issue_comment", &gh_fixture("issue_comment_pull_request_created")).await;
    let runs = a.fire().await;
    assert_eq!(fired_for(&runs), ["comment_added"]);
    assert!(a.model.last_prompt().contains("Can we cache the team list here as well?"));
    a.github("pull_request_review_comment", &gh_fixture("pull_request_review_comment_created")).await;
    assert_eq!(fired_for(&a.fire().await), ["comment_added"]);
    a.github("pull_request_review_thread", &gh_fixture("pull_request_review_thread_resolved")).await;
    assert_eq!(fired_for(&a.fire().await), ["comment_resolved"]);
    // Merged fires once: a redelivery (or a later update) of a merged pull request doesn't again.
    let merged = gh_fixture("pull_request_merged");
    a.github("pull_request", &merged).await;
    let runs = a.fire().await;
    assert_eq!(fired_for(&runs), ["merged"]);
    assert_eq!(runs[0]["status"], "succeeded", "{}", runs[0]);
    a.github("pull_request", &merged).await;
    assert!(a.fire().await.is_empty());
    // Every automation fired for its own event only.
    for (id, e) in &ids {
        let n = a.count(&format!("SELECT COUNT(*) FROM automation_runs WHERE automation_id = '{id}'"));
        let want = if *e == "comment_added" { 2 } else { 1 };
        assert_eq!(n, want, "{e}");
    }
}

// ---- AUTO-15: pull request trigger filters ------------------------------------------------------------

#[tokio::test]
async fn pull_request_filters_check_the_pull_request_as_it_is_after_the_change() {
    let a = app().await;
    let qa = a.automation(&a.ada, json!({"name": "QA reviews", "trigger": {"type": "pull_request", "events": ["review_approved", "label_removed"], "repos": [REPO], "filters": {"labels": ["QA"]}}})).await.unwrap();
    let by_maya = a.automation(&a.ada, json!({"name": "Maya to main", "trigger": {"type": "pull_request", "events": ["opened"], "repos": [REPO], "filters": {"authors": ["maya"], "base_branches": ["main"]}}})).await.unwrap();
    let by_sam = a.automation(&a.ada, json!({"name": "Sam only", "trigger": {"type": "pull_request", "events": ["opened"], "repos": [REPO], "filters": {"authors": ["sam"]}}})).await.unwrap();
    assert!(a.automation(&a.ada, json!({"trigger": {"type": "pull_request", "events": ["opened"], "repos": [REPO], "filters": {"milestone": ["x"]}}})).await.unwrap_err().contains("pull request filters are"));
    a.github("pull_request", &gh_fixture("pull_request_opened")).await;
    let runs = a.fire().await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["automation_id"], json!(by_maya));
    // Approved without the QA label: nothing; the label added, then approved again: it runs.
    a.github("pull_request_review", &gh_fixture("pull_request_review_approved")).await;
    assert!(a.fire().await.iter().all(|r| r["automation_id"] != json!(qa)));
    let mut labeled = gh_fixture("pull_request_opened");
    labeled["action"] = json!("labeled");
    labeled["label"] = json!({"name": "QA"});
    labeled["pull_request"]["labels"] = json!([{"name": "QA"}]);
    a.github("pull_request", &labeled).await;
    a.fire().await;
    let mut approved = gh_fixture("pull_request_review_approved");
    approved["pull_request"]["labels"] = json!([{"name": "QA"}]);
    a.github("pull_request_review", &approved).await;
    let runs = a.fire().await;
    assert_eq!(runs.iter().filter(|r| r["automation_id"] == json!(qa)).count(), 1, "{runs:?}");
    assert_eq!(runs.iter().find(|r| r["automation_id"] == json!(qa)).unwrap()["trigger"]["labels"], json!(["QA"]));
    // Removing QA: the label isn't there after the change, so a QA filter doesn't match.
    let mut unlabeled = labeled.clone();
    unlabeled["action"] = json!("unlabeled");
    unlabeled["pull_request"]["labels"] = json!([]);
    a.github("pull_request", &unlabeled).await;
    assert!(a.fire().await.iter().all(|r| r["automation_id"] != json!(qa)));
    assert_eq!(a.count(&format!("SELECT COUNT(*) FROM automation_runs WHERE automation_id = '{by_sam}'")), 0);
}

// ---- AUTO-46: customer and document triggers ------------------------------------------------------------

#[tokio::test]
async fn customer_changes_and_document_edits_start_automations() {
    let a = app().await;
    let cust = a.automation(&a.ada, json!({"name": "Customer watch", "trigger": {"type": "event", "entity": "customers", "event": "updated"}})).await.unwrap();
    let docs = a.automation(&a.ada, json!({"name": "Spec keeper", "trigger": {"type": "event", "entity": "documents", "event": "content_changed"}})).await.unwrap();
    let err = a.automation(&a.ada, json!({"team_id": a.tng, "trigger": {"type": "event", "entity": "customers", "event": "updated"}})).await.unwrap_err();
    assert!(err.contains("belong to the workspace"), "{err}");
    assert!(a.automation(&a.ada, json!({"trigger": {"type": "event", "entity": "documents", "event": "content_changed", "conditions": [{"field": "title", "op": "contains", "value": "x"}]}})).await.unwrap_err().contains("unknown condition field"));
    a.mutate(&a.ada, "customer_settings", "customers", "update", json!({"enabled": true})).await.unwrap();
    a.fire().await;
    a.mutate(&a.mia, "customers", "acme", "create", json!({"name": "Acme Corp"})).await.unwrap();
    assert!(a.fire().await.is_empty(), "created isn't updated");
    a.mutate(&a.mia, "customers", "acme", "update", json!({"revenue": 50000})).await.unwrap();
    let runs = a.fire().await;
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0]["automation_id"].as_str(), runs[0]["trigger"]["label"].as_str(), runs[0]["target_kind"].as_str()), (Some(cust.as_str()), Some("Customer updated"), Some("customer")));
    assert!(a.model.last_prompt().contains("The customer: “Acme Corp”"), "{}", a.model.last_prompt());
    a.mutate(&a.mia, "documents", "spec", "create", json!({"title": "Sync spec", "body": "First draft.", "team_id": a.tng})).await.unwrap();
    assert!(a.fire().await.is_empty(), "creating a document isn't editing it");
    a.mutate(&a.mia, "documents", "spec", "update", json!({"title": "Sync spec v2"})).await.unwrap();
    assert!(a.fire().await.is_empty(), "a new title isn't new content");
    a.mutate(&a.mia, "documents", "spec", "update", json!({"body": "Second draft: batching."})).await.unwrap();
    let runs = a.fire().await;
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0]["automation_id"].as_str(), runs[0]["trigger"]["label"].as_str()), (Some(docs.as_str()), Some("Document content changed")));
    assert!(a.model.last_prompt().contains("Second draft: batching."));
    // Run now needs the change that starts it.
    let (s, _) = a.send(&a.ada, "POST", &format!("/api/automations/{docs}/run"), Some(json!({}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

// ---- AUTO-47: team membership triggers --------------------------------------------------------------------

#[tokio::test]
async fn team_creation_members_and_issues_moving_in_start_automations() {
    let a = app().await;
    let created = a.automation(&a.ada, json!({"name": "New teams", "trigger": {"type": "event", "entity": "teams", "event": "created"}})).await.unwrap();
    let joined = a.automation(&a.ada, json!({"name": "Onboarding", "team_id": a.tng, "trigger": {"type": "event", "entity": "teams", "event": "member_joined"}})).await.unwrap();
    let left = a.automation(&a.ada, json!({"name": "Reassign", "team_id": a.tng, "trigger": {"type": "event", "entity": "teams", "event": "member_left"}})).await.unwrap();
    let moved = a.automation(&a.ada, json!({"name": "Moved in", "team_id": a.tng, "trigger": {"type": "event", "entity": "teams", "event": "issue_moved_in"}})).await.unwrap();
    assert!(a.automation(&a.ada, json!({"team_id": a.tng, "trigger": {"type": "event", "entity": "teams", "event": "created"}})).await.unwrap_err().contains("never in this team"));
    let (ops, _) = seed::create_team(&a.store, &a.ada, "OPS", "Operations", "#000").unwrap();
    let runs = a.fire().await;
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0]["automation_id"].as_str(), runs[0]["trigger"]["label"].as_str()), (Some(created.as_str()), Some("Team created")));
    // Someone joins TNG: the TNG automation; joining OPS doesn't start it.
    let pia = a.store.create_user("Pia New", Some("pia@example.com"), "#111").unwrap();
    tangent_server::auth::set_role(&a.store, &pia, "member").unwrap();
    a.mutate(&a.ada, "team_members", "pia-tng", "create", json!({"team_id": a.tng, "user_id": pia})).await.unwrap();
    a.mutate(&a.ada, "team_members", "pia-ops", "create", json!({"team_id": ops, "user_id": pia})).await.unwrap();
    let runs = a.fire().await;
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0]["automation_id"].as_str(), runs[0]["trigger"]["label"].as_str()), (Some(joined.as_str()), Some("Pia New joined Tangent")));
    assert!(a.model.last_prompt().contains("pia@example.com"));
    a.mutate(&a.ada, "team_members", "pia-tng", "delete", json!({})).await.unwrap();
    let runs = a.fire().await;
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0]["automation_id"].as_str(), runs[0]["trigger"]["label"].as_str()), (Some(left.as_str()), Some("Pia New left Tangent")));
    // An issue moved from OPS into TNG.
    a.mutate(&a.ada, "issues", "ops-1", "create", json!({"team_id": ops, "title": "Rotate the keys"})).await.unwrap();
    a.fire().await;
    a.mutate(&a.ada, "issues", "ops-1", "update", json!({"team_id": a.tng})).await.unwrap();
    let runs = a.fire().await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!((runs[0]["automation_id"].as_str(), runs[0]["trigger"]["label"].as_str(), runs[0]["target_kind"].as_str()), (Some(moved.as_str()), Some("Issue moved into Tangent"), Some("issue")));
    assert!(a.model.last_prompt().contains("It came from the team Operations"));
}

// ---- AUTO-19 to AUTO-22: Slack ----------------------------------------------------------------------------

fn message(event_id: &str, channel: &str, user: &str, ts: &str, thread: Option<&str>, text: &str) -> Value {
    slack_kit::message_event(event_id, channel, user, ts, thread, text)
}

fn reaction(event_id: &str, channel: &str, user: &str, ts: &str, emoji: &str) -> Value {
    json!({"token": "unused", "team_id": "T0ACME", "api_app_id": "A0TANGENT", "type": "event_callback", "event_id": event_id, "event_time": 1765229100,
        "event": {"type": "reaction_added", "user": user, "reaction": emoji, "item_user": "U0BO", "item": {"type": "message", "channel": channel, "ts": ts}, "event_ts": "1765229200.000100"}})
}

#[tokio::test]
async fn slack_needs_the_admin_gate_and_a_linked_account() {
    let a = app().await;
    let trig = json!({"type": "slack", "event": "message_posted", "workspace_id": "T0ACME", "channels": ["C0SUPPORT"]});
    let err = a.automation(&a.ada, json!({"trigger": trig})).await.unwrap_err();
    assert!(err.contains("Enable the agent in Slack"), "{err}");
    // Members can't open the gate; admins can, one switch at a time.
    let (s, _) = a.send(&a.mia, "PUT", "/api/automations/slack", Some(json!({"workspace_id": "T0ACME", "agent": true, "automations": true}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let v = a.ok(&a.ada, "PUT", "/api/automations/slack", json!({"workspace_id": "T0ACME", "agent": true})).await;
    assert_eq!((v["workspaces"][0]["agent"].as_bool(), v["workspaces"][0]["automations"].as_bool()), (Some(true), Some(false)));
    assert!(a.automation(&a.ada, json!({"trigger": trig})).await.unwrap_err().contains("Allow automations"));
    a.ok(&a.ada, "PUT", "/api/automations/slack", json!({"workspace_id": "T0ACME", "automations": true})).await;
    assert_eq!(a.count("SELECT COUNT(*) FROM audit_events WHERE type = 'workspace.slack_automations_changed'"), 2);
    // Mia has no Slack account linked in that workspace.
    let err = a.automation(&a.mia, json!({"trigger": trig})).await.unwrap_err();
    assert!(err.contains("connect your Slack account"), "{err}");
    a.link_slack(&a.mia, "U0BO2");
    let id = a.automation(&a.mia, json!({"trigger": trig})).await.unwrap();
    // The Slack trigger brings the Slack connector.
    let caps: String = a.store.with_conn(|c| c.query_row("SELECT json_extract(capabilities, '$.slack') FROM automations WHERE id = ?1", [&id], |r| r.get(0))).unwrap();
    assert_eq!(caps, "T0ACME");
    // Closing the gate stops Slack runs at once.
    a.ok(&a.ada, "PUT", "/api/automations/slack", json!({"workspace_id": "T0ACME", "automations": false})).await;
    a.slack_event(&message("Ev1", "C0SUPPORT", "U0BO", "1765229001.000100", None, "Is the sync down?")).await;
    assert!(a.fire().await.is_empty());
    let (s, _) = a.send(&a.ada, "GET", "/api/automations/slack/channels?workspace_id=T0ACME", None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    a.ok(&a.ada, "PUT", "/api/automations/slack", json!({"workspace_id": "T0ACME", "automations": true})).await;
    let v = a.ok(&a.ada, "GET", "/api/automations/slack/channels?workspace_id=T0ACME", json!(null)).await;
    assert_eq!(v["channels"][0]["name"], "support");
}

#[tokio::test]
async fn question_starter_checks_slack_access_and_channel_before_creating_a_draft() {
    let a = app().await;
    let path = "/api/automations/from-template";
    let draft = json!({"template":"answer_questions", "team_id":a.tng, "answers":{"workspace_id":"T0ACME", "channel":"C0SUPPORT", "detail":"sources"}});
    let (status, _) = a.send(&a.ada, "POST", path, Some(draft.clone())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    a.ok(&a.ada, "PUT", "/api/automations/slack", json!({"workspace_id":"T0ACME", "agent":true, "automations":true})).await;
    let (status, _) = a.send(&a.mia, "POST", path, Some(draft.clone())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for channel in ["", "C0MISSING"] {
        let mut invalid = draft.clone();
        invalid["answers"]["channel"] = json!(channel);
        let (status, _) = a.send(&a.ada, "POST", path, Some(invalid)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(a.count("SELECT COUNT(*) FROM automations WHERE name = 'Question answerer'"), 0);
    let v = a.ok(&a.ada, "POST", path, draft).await;
    let d = &v["automation"];
    assert_eq!(d["draft"], true);
    assert_eq!(d["enabled"], false);
    assert_eq!(d["trigger"]["event"], "message_posted");
    assert_eq!(d["trigger"]["channels"], json!(["C0SUPPORT"]));
    assert_eq!(d["trigger"]["channel_names"], json!(["support"]));
    assert_eq!(d["capabilities"]["slack"], "T0ACME");
    let prompt = d["instructions"].as_str().unwrap();
    assert!(prompt.contains("source links") && prompt.contains("thread_ts"), "{d}");
}

#[tokio::test]
async fn slack_message_and_reaction_triggers_follow_slack_rules() {
    let a = app().await;
    a.ok(&a.ada, "PUT", "/api/automations/slack", json!({"workspace_id": "T0ACME", "agent": true, "automations": true})).await;
    a.link_slack(&a.ada, "U0ADA");
    let posted = a.automation(&a.ada, json!({"name": "Support triage", "trigger": {"type": "slack", "event": "message_posted", "workspace_id": "T0ACME", "channels": ["C0SUPPORT"]}})).await.unwrap();
    let reacted = a.automation(&a.ada, json!({"name": "Ticket on eyes", "trigger": {"type": "slack", "event": "reaction_added", "workspace_id": "T0ACME", "channels": ["C0SUPPORT"], "reactions": ["eyes", "ticket"]}})).await.unwrap();
    assert!(a.automation(&a.ada, json!({"trigger": {"type": "slack", "event": "reaction_added", "workspace_id": "T0ACME", "channels": ["C0SUPPORT"]}})).await.unwrap_err().contains("at least one reaction"));
    // A new top-level post by a full member in a chosen channel runs it.
    a.slack_event(&message("Ev1", "C0SUPPORT", "U0BO", "1765229001.000100", None, "Is the sync down?")).await;
    let runs = a.fire().await;
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0]["automation_id"].as_str(), runs[0]["trigger"]["label"].as_str()), (Some(posted.as_str()), Some("Message posted in #support")));
    assert!(a.model.last_prompt().contains("Is the sync down?"));
    // Never: a thread reply, an edit, a bot post, a DM, another channel, a guest, someone from
    // another organization, a message mentioning Tangent, an externally shared channel.
    a.slack_event(&message("Ev2", "C0SUPPORT", "U0BO", "1765229002.000100", Some("1765229001.000100"), "Same here")).await;
    let mut edit = message("Ev3", "C0SUPPORT", "U0BO", "1765229003.000100", None, "Edited");
    edit["event"]["subtype"] = json!("message_changed");
    a.slack_event(&edit).await;
    let mut bot = message("Ev4", "C0SUPPORT", "U0BO", "1765229004.000100", None, "A bot");
    bot["event"]["bot_id"] = json!("B0OTHER");
    a.slack_event(&bot).await;
    let mut dm = message("Ev5", "D0BO", "U0BO", "1765229005.000100", None, "Hi");
    dm["event"]["channel_type"] = json!("im");
    a.slack_event(&dm).await;
    a.slack_event(&message("Ev6", "C0ENG", "U0BO", "1765229006.000100", None, "Other channel")).await;
    a.slack_event(&message("Ev7", "C0SUPPORT", "U0GUEST", "1765229007.000100", None, "Guest asks")).await;
    a.slack_event(&message("Ev8", "C0SUPPORT", "U0EXT", "1765229008.000100", None, "Partner asks")).await;
    a.slack_event(&message("Ev9", "C0SUPPORT", "U0BO", "1765229009.000100", None, "<@U0BOT> file this")).await;
    let mut shared = message("Ev10", "C0SUPPORT", "U0BO", "1765229010.000100", None, "Shared");
    shared["is_ext_shared_channel"] = json!(true);
    a.slack_event(&shared).await;
    assert!(a.fire().await.is_empty());
    // Reactions: on a top-level post, once per message whichever chosen reactions are added.
    a.slack.state.messages.lock().unwrap().insert("1765229001.000100".into(), json!({"ts": "1765229001.000100", "user": "U0BO", "text": "Is the sync down?"}));
    a.slack_event(&reaction("Ev11", "C0SUPPORT", "U0ADA", "1765229001.000100", "eyes")).await;
    a.slack_event(&reaction("Ev12", "C0SUPPORT", "U0BO", "1765229001.000100", "ticket")).await;
    a.slack_event(&reaction("Ev13", "C0SUPPORT", "U0ADA", "1765229001.000100", "tada")).await;
    let runs = a.fire().await;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!((runs[0]["automation_id"].as_str(), runs[0]["trigger"]["label"].as_str()), (Some(reacted.as_str()), Some(":eyes: added in #support")));
    // A reaction on a thread reply (not in the channel's history) doesn't count.
    a.slack_event(&reaction("Ev14", "C0SUPPORT", "U0ADA", "1765229002.000100", "eyes")).await;
    assert!(a.fire().await.is_empty());
}

#[tokio::test]
async fn the_slack_connector_posts_reacts_and_continues_its_own_threads() {
    let a = app().await;
    a.ok(&a.ada, "PUT", "/api/automations/slack", json!({"workspace_id": "T0ACME", "agent": true, "automations": true})).await;
    a.link_slack(&a.ada, "U0ADA");
    a.link_slack(&a.bo, "U0BO");
    a.slack.state.channels.lock().unwrap().insert("C0PRIV".into(), json!({"id": "C0PRIV", "name": "leadership", "is_private": true}));
    let id = a
        .automation(&a.ada, json!({"name": "Support triage", "instructions": "Answer support questions.", "trigger": {"type": "slack", "event": "message_posted", "workspace_id": "T0ACME", "channels": ["C0SUPPORT"]}}))
        .await
        .unwrap();
    a.model.push(
        r##"<tool name="slack_add_reaction">{"channel": "C0SUPPORT", "ts": "1765229001.000100", "reaction": "eyes"}</tool>
<tool name="slack_post_message">{"channel": "#support", "text": "Looking into it @here", "thread_ts": "1765229001.000100"}</tool>
<tool name="slack_post_message">{"channel": "C0SUPPORT", "text": "Sync status: investigating"}</tool>
<tool name="slack_read_message">{"link": "https://acme.slack.com/archives/C0PRIV/p1765229099000100"}</tool>
<tool name="slack_send_dm">{"user": "Bo Builder", "text": "You asked about sync"}</tool>
<tool name="slack_send_dm">{"user": "U0GUEST", "text": "Hi"}</tool>"##,
    );
    a.model.push("Reacted, replied and posted a status thread.");
    a.slack_event(&message("Ev1", "C0SUPPORT", "U0BO", "1765229001.000100", None, "Is the sync down?")).await;
    let runs = a.fire().await;
    assert_eq!(runs[0]["status"], "succeeded", "{}", runs[0]);
    let calls = |m: &str| a.slack.calls(m);
    assert_eq!(calls("reactions.add")[0].body["name"], "eyes");
    let posts = calls("chat.postMessage");
    assert_eq!(posts[0].body["thread_ts"], "1765229001.000100");
    assert_eq!(posts[0].body["text"], "Looking into it <!here>");
    assert!(posts[1].body["thread_ts"].is_null());
    assert_eq!(posts.len(), 3, "the guest gets no DM: {:?}", posts.iter().map(|p| p.body.clone()).collect::<Vec<_>>());
    assert_eq!(posts[2].body["channel"], "D0U0BO");
    let actions = runs[0]["actions"].as_array().unwrap();
    let failed: Vec<&str> = actions.iter().filter(|x| x["state"] == "failed").map(|x| x["tool"].as_str().unwrap()).collect();
    assert_eq!(failed, ["slack_read_message", "slack_send_dm"], "{actions:?}");
    let posted: Vec<&str> = runs[0]["summary"]["posted"].as_array().unwrap().iter().map(|p| p["where"].as_str().unwrap()).collect();
    assert_eq!(posted, ["Slack C0SUPPORT", "Slack #support", "Slack #support", "Slack DM to Bo Builder"]);
    // The new post is the automation's thread: Bo (linked, but not whom it ran as) replying
    // doesn't continue it; Ada (whom it ran as) does, in the same session.
    let thread = posts[1].clone();
    let ts = a.store.with_conn(|c| c.query_row("SELECT ts FROM automation_slack_threads WHERE automation_id = ?1", [&id], |r| r.get::<_, String>(0))).unwrap();
    assert_eq!(thread.body["text"], "Sync status: investigating");
    a.slack_event(&message("Ev2", "C0SUPPORT", "U0BO", "1765229100.000100", Some(&ts), "Any news?")).await;
    assert!(a.fire().await.is_empty());
    a.slack_event(&message("Ev3", "C0SUPPORT", "U0ADA", "1765229101.000100", Some(&ts), "Please also check the EU region")).await;
    let runs2 = a.fire().await;
    assert_eq!(runs2.len(), 1);
    assert_eq!(runs2[0]["trigger"]["label"], "Reply in #support");
    assert_eq!(runs2[0]["session_id"], runs[0]["session_id"], "the reply continues the same agent session");
    assert!(a.model.last_prompt().contains("Please also check the EU region"));
    // A dry run posts nothing.
    a.slack.clear();
    a.model.push(r#"<tool name="slack_post_message">{"channel": "C0SUPPORT", "text": "Rehearsal"}</tool>"#);
    let (s, v) = a.send(&a.ada, "POST", &format!("/api/automations/{id}/dry-run"), Some(json!({}))).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let dry = a.wait(v["id"].as_str().unwrap()).await;
    assert_eq!(dry["actions"][0]["detail"], "Not saved (dry run)");
    assert!(a.slack.calls("chat.postMessage").is_empty());
    // Closing the gate stops the tools.
    a.ok(&a.ada, "PUT", "/api/automations/slack", json!({"workspace_id": "T0ACME", "agent": false})).await;
    let out = tangent_server::automations::capabilities::call(&a.store, &a.ada, &json!({"capabilities": {"slack": "T0ACME"}}), "slack_list_channels", &serde_json::Map::new()).await;
    assert!(out.unwrap_err().contains("Enable the agent in Slack"));
}

// ---- AUTO-43: hand-off to outside agents ----------------------------------------------------------------

#[tokio::test]
async fn triage_rules_and_automations_hand_issues_to_agents_with_a_teammates_identity() {
    let a = app().await;
    let coder = agents::install(&a.store, &a.ada, "Coder");
    let triage = a.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'triage' LIMIT 1", [&a.tng], |r| r.get::<_, String>(0))).unwrap();
    let bug = uuid::Uuid::new_v4().to_string();
    a.mutate(&a.ada, "labels", &bug, "create", json!({"name": "Bug", "team_id": a.tng})).await.unwrap();
    // A rule that delegates and a rule that assigns: assignment and delegation need not be the same rule.
    let filter = json!({"conditions": [{"field": "label", "op": "in", "values": [bug]}]});
    a.mutate(&a.ada, "rules", "r1", "create", json!({"team_id": a.tng, "kind": "triage", "name": "Hand bugs to Coder", "position": 1, "filters": filter, "actions": {"delegate_id": coder}})).await.unwrap();
    a.mutate(&a.ada, "rules", "r2", "create", json!({"team_id": a.tng, "kind": "triage", "name": "Bugs to Bo", "position": 2, "filters": filter, "actions": {"assignee_id": a.bo}})).await.unwrap();
    // A person can't be a rule's delegate.
    assert!(a.mutate(&a.ada, "rules", "r3", "create", json!({"team_id": a.tng, "kind": "triage", "name": "x", "position": 3, "filters": filter, "actions": {"delegate_id": a.mia}})).await.unwrap_err().contains("only an installed agent"));
    // Nor can an agent that works only for one person: a rule acts for nobody.
    let own = agents::install(&a.store, &a.ada, "Private");
    a.store.with_conn(|c| c.execute("UPDATE app_installs SET work_from = 'owner' WHERE actor_user_id = ?1", [&own])).unwrap();
    assert!(a.mutate(&a.ada, "rules", "r3", "create", json!({"team_id": a.tng, "kind": "triage", "name": "x", "position": 3, "filters": filter, "actions": {"delegate_id": own}})).await.unwrap_err().contains("a rule can't hand it"));
    a.mutate(&a.mia, "issues", "bug-1", "create", json!({"team_id": a.tng, "title": "Crash on paste", "state_id": triage, "label_ids": [bug]})).await.unwrap();
    let row = |id: &str| a.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::ISSUES, id)).unwrap().unwrap();
    assert_eq!((row("bug-1")["assignee_id"].as_str(), row("bug-1")["delegate_id"].as_str()), (Some(a.bo.as_str()), Some(coder.as_str())));
    let creator = |issue: &str| a.store.with_conn(|c| c.query_row("SELECT creator_id FROM agent_sessions WHERE issue_id = ?1", [issue], |r| r.get::<_, String>(0)).ok());
    assert_eq!(creator("bug-1").as_deref(), Some(a.bo.as_str()), "the session takes Bo's identity");
    // Assigned by hand before it arrived: no identity, the delegation is skipped and recorded.
    a.mutate(&a.mia, "issues", "bug-2", "create", json!({"team_id": a.tng, "title": "Crash on copy", "state_id": triage, "label_ids": [bug], "assignee_id": a.mia})).await.unwrap();
    assert!(row("bug-2")["delegate_id"].is_null());
    let skipped = a.count("SELECT COUNT(*) FROM issue_history_notes WHERE issue_id = 'bug-2' AND kind = 'rule_skipped' AND field = 'delegate_id'");
    assert_eq!(skipped, 1);
    // Triage responsibility assigns: that identity counts too.
    a.mutate(&a.ada, "rules", "r2", "update", json!({"actions": {"priority": 2}})).await.unwrap();
    a.mutate(&a.ada, "teams", &a.tng, "update", json!({"triage_owner_ids": [a.mia], "triage_duty_mode": "assign"})).await.unwrap();
    a.mutate(&a.bo, "issues", "bug-3", "create", json!({"team_id": a.tng, "title": "Crash on cut", "state_id": triage, "label_ids": [bug]})).await.unwrap();
    assert_eq!((row("bug-3")["assignee_id"].as_str(), row("bug-3")["delegate_id"].as_str()), (Some(a.mia.as_str()), Some(coder.as_str())));
    assert_eq!(creator("bug-3").as_deref(), Some(a.mia.as_str()));

    // Automations: the current assignee (a manual one counts) is the identity; no assignee, no hand-off.
    let auto = a.automation(&a.ada, json!({"name": "Hand off", "instructions": "Hand the issue to Coder.", "trigger": {"type": "event", "entity": "issues", "event": "commented"}})).await.unwrap();
    a.mutate(&a.ada, "issues", "tng-2", "create", json!({"team_id": a.tng, "title": "Slow search"})).await.unwrap();
    a.mutate(&a.ada, "issues", "tng-3", "create", json!({"team_id": a.tng, "title": "Old icons", "assignee_id": a.mia})).await.unwrap();
    a.fire().await;
    let ident = |id: &str| {
        let r = row(id);
        a.store.with_conn(|c| tangent_server::lookup::identifier(c, &r))
    };
    let (slow, icons) = (ident("tng-2"), ident("tng-3"));
    a.model.push(&format!("<tool name=\"delegate_issue\">{{\"issue\": \"{slow}\", \"agent\": \"Coder\"}}</tool>\n<tool name=\"delegate_issue\">{{\"issue\": \"{icons}\", \"agent\": \"Coder\"}}</tool>"));
    a.mutate(&a.ada, "comments", "c1", "create", json!({"issue_id": "tng-1", "body": "Hand these off"})).await.unwrap();
    let runs = a.fire().await;
    let run = runs.iter().find(|r| r["automation_id"] == json!(auto)).unwrap();
    let states: Vec<&str> = run["actions"].as_array().unwrap().iter().map(|x| x["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["failed", "done"], "{}", run["actions"]);
    assert!(run["actions"][0]["detail"].as_str().unwrap().contains("assign the issue to an active teammate"), "{}", run["actions"][0]);
    assert!(row("tng-2")["delegate_id"].is_null());
    assert_eq!(row("tng-3")["delegate_id"].as_str(), Some(coder.as_str()));
    assert_eq!(creator("tng-3").as_deref(), Some(a.mia.as_str()), "Mia's identity, not the automation owner's");
    assert_eq!(run["summary"]["changed"][0]["label"], json!(format!("{icons} to Coder as Mia Member")));
}

/// Wave 30 fix (defect 1): the Slack channel list names private channels, so it needs the right
/// to manage automations (workspace, or the team named), and guests never get it or the list of
/// connected Slack workspaces. A refused call stores nothing.
#[tokio::test]
async fn wave30_fix_slack_channel_list_needs_the_automation_right() {
    let mut a = app().await;
    a.ok(&a.ada, "PUT", "/api/automations/slack", json!({"workspace_id": "T0ACME", "agent": true, "automations": true})).await;
    let gus = a.store.create_user("Gus Guest", Some("gus@example.com"), "#333").unwrap();
    tangent_server::auth::set_role(&a.store, &gus, "guest").unwrap();
    a.tok.insert(gus.clone(), a.store.create_token(&gus, "native").unwrap());
    a.store.with_conn(|c| c.execute("DELETE FROM chat_channels", [])).unwrap();
    // Guests: neither the channels nor the Slack workspaces.
    let (s, v) = a.send(&gus, "GET", "/api/automations/slack/channels?workspace_id=T0ACME", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(a.count("SELECT COUNT(*) FROM chat_channels"), 0, "a refused call stores no channel names");
    let (s, v) = a.send(&gus, "GET", "/api/automations/slack", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    // A member whose role can't manage workspace automations: refused for the workspace,
    // allowed for a team automation in a team they belong to.
    a.ok(&a.ada, "PUT", "/api/workspace/permissions", json!({"manage_automations": "admin"})).await;
    let (s, _) = a.send(&a.mia, "GET", "/api/automations/slack/channels?workspace_id=T0ACME", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(a.count("SELECT COUNT(*) FROM chat_channels"), 0);
    let v = a.ok(&a.mia, "GET", &format!("/api/automations/slack/channels?workspace_id=T0ACME&team_id={}", a.tng), json!(null)).await;
    assert_eq!(v["channels"][0]["name"], "support");
    // Admins still can.
    let v = a.ok(&a.ada, "GET", "/api/automations/slack/channels?workspace_id=T0ACME", json!(null)).await;
    assert_eq!(v["channels"][0]["name"], "support");
}
