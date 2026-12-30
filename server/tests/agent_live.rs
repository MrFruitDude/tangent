//! What an agent is working on now (`agent_live.rs`): what it says, what the reporter on the
//! person's computer sends, and who gets to see which of it.

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tangent_server::compat::{Config, create_personal_key};
use tangent_server::{Store, auth, router_with, seed};
use tower::ServiceExt;

const T0: i64 = 1_798_600_000_000;

struct World {
    store: Arc<Store>,
    router: Router,
    ada: String,
    sam: String,
    team: String,
    key: String,
    sam_key: String,
}

impl World {
    fn new() -> World {
        let store = Store::open_memory().unwrap();
        store.set_now(Some(T0));
        let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#112233").unwrap();
        auth::set_role(&store, &ada, "owner").unwrap();
        let sam = store.create_user("Sam Lee", Some("sam@example.com"), "#445566").unwrap();
        let (team, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000000").unwrap();
        let (key, sam_key) = (create_personal_key(&store, &ada, "agents").unwrap(), create_personal_key(&store, &sam, "agents").unwrap());
        let store = Arc::new(store);
        let router = router_with(store.clone(), Config::new("http://tangent.test".to_string()));
        World { store, router, ada, sam, team, key, sam_key }
    }

    async fn send(&self, method: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
        let req = Request::builder().method(method).uri(path).header("authorization", format!("Bearer {token}")).header("content-type", "application/json").header("accept", "application/json, text/event-stream");
        let res = self.router.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = res.status().as_u16();
        (status, serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null))
    }

    async fn rpc(&self, key: &str, method: &str, params: Value) -> Value {
        self.send("POST", "/mcp", key, json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).await.1
    }

    async fn call(&self, name: &str, args: Value) -> Value {
        let v = self.rpc(&self.key, "tools/call", json!({"name": name, "arguments": args})).await;
        assert_ne!(v["result"]["isError"], true, "{v}");
        v["result"]["structuredContent"].clone()
    }

    async fn refused(&self, args: Value) -> String {
        let v = self.rpc(&self.key, "tools/call", json!({"name": "set_status", "arguments": args})).await;
        assert_eq!(v["result"]["isError"], true, "{v}");
        v["result"]["content"][0]["text"].as_str().unwrap().to_string()
    }

    async fn agent(&self, session: &str, name: &str) -> String {
        self.call("introduce_yourself", json!({"session": session, "name": name})).await["agent"].as_str().unwrap().to_string()
    }

    async fn now(&self, user: &str, agent: &str, query: &str) -> (u16, Value) {
        let token = self.store.create_token(user, "native").unwrap();
        self.send("GET", &format!("/api/agents/{agent}/now{query}"), &token, json!({})).await
    }

    fn later(&self, ms: i64) {
        self.store.set_now(Some(self.store.now_ms() + ms));
    }

    async fn report(&self, agent: &str, working: bool, thought: &str) -> Value {
        self.rpc(&self.key, "tangent/live", json!({"reports": [{"agent": agent, "working": working, "branch": "feature/x", "steps": [{"kind": "thought", "text": thought, "at": "2026-12-29T10:00:00.000Z"}]}]})).await
    }
}

#[tokio::test]
async fn an_agent_says_what_it_works_on() {
    let w = World::new();
    let agent = w.agent("session-0001", "Harbor").await;
    let issue = w.call("create_issue", json!({"team": "TNG", "title": "Sync drops edits", "agent": agent})).await;
    w.call("set_status", json!({"agent": agent, "text": "Finding out why sync drops edits", "issue": issue["identifier"]})).await;
    w.later(60_000);
    // Saying the same again doesn't start the time over.
    w.call("set_status", json!({"agent": agent, "text": "Finding out why sync drops edits", "issue": issue["identifier"]})).await;
    let (status, v) = w.now(&w.sam, &agent, "").await;
    assert_eq!((status, &v["state"], &v["text"]), (200, &json!("working"), &json!("Finding out why sync drops edits")), "{v}");
    assert_eq!(v["since"], json!(tangent_server::time::format_ts(T0)));
    assert!(v["issue_id"].is_string());

    w.call("set_status", json!({"agent": agent, "text": "Which of the two fixes do you want?", "state": "waiting"})).await;
    w.later(3 * 3600_000);
    assert_eq!(w.now(&w.ada, &agent, "").await.1["state"], "waiting", "a question stays until it is answered");

    // Done keeps what it was, so that the page can say what came last.
    w.call("set_status", json!({"agent": agent, "state": "done"})).await;
    let v = w.now(&w.ada, &agent, "").await.1;
    assert_eq!((&v["state"], &v["text"]), (&json!("idle"), &json!("Which of the two fixes do you want?")));
}

#[tokio::test]
async fn an_agent_that_goes_quiet_is_not_called_working() {
    let w = World::new();
    let agent = w.agent("session-0001", "Harbor").await;
    w.call("set_status", json!({"agent": agent, "text": "Reading the docs"})).await;
    w.later(4 * 60_000);
    assert_eq!(w.now(&w.ada, &agent, "").await.1["state"], "working");
    // Any call counts as a sign of life.
    w.call("add_comment", json!({"agent": agent, "issue": w.call("create_issue", json!({"team": "TNG", "title": "A", "agent": agent})).await["identifier"], "body": "Hi"})).await;
    w.later(4 * 60_000);
    assert_eq!(w.now(&w.ada, &agent, "").await.1["state"], "working");
    w.later(2 * 60_000);
    let v = w.now(&w.ada, &agent, "").await.1;
    assert_eq!((&v["state"], &v["text"]), (&json!("idle"), &json!("Reading the docs")));
}

#[tokio::test]
async fn a_status_is_checked() {
    let w = World::new();
    let agent = w.agent("session-0001", "Harbor").await;
    assert!(w.refused(json!({"text": "Working"})).await.contains("introduce_yourself"));
    assert!(w.refused(json!({"agent": agent})).await.contains("text is required"));
    assert!(w.refused(json!({"agent": agent, "text": "x", "state": "asleep"})).await.contains("state must be"));
    assert!(w.refused(json!({"agent": agent, "text": "x", "issue": "TNG-999"})).await.contains("issue"));
    assert!(w.refused(json!({"agent": agent, "text": format!("Using ghp_{}", "a1B2".repeat(9))})).await.contains("key or password"));
    // It is offered, with the argument that says whose it is, and leaves nothing in the history.
    let tools = w.rpc(&w.key, "tools/list", json!({})).await;
    let tool = tools["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "set_status").unwrap().clone();
    assert!(tool["inputSchema"]["properties"]["agent"].is_object());
    let ops = |w: &World| w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ops", [], |r| r.get::<_, i64>(0))).unwrap();
    let before = ops(&w);
    w.call("set_status", json!({"agent": agent, "text": "Counting"})).await;
    assert_eq!(ops(&w), before);
}

#[tokio::test]
async fn thoughts_are_shown_while_someone_watches_and_kept_nowhere() {
    let w = World::new();
    let agent = w.agent("session-0001", "Harbor").await;
    // Nobody watches: the reporter hears so, and what it sends anyway is not kept.
    assert_eq!(w.report(&agent, true, "Too early").await["result"]["watched"], json!([]));
    assert_eq!(w.now(&w.sam, &agent, "").await.1["steps"], json!([]));
    // Now a colleague has the page open, and that is enough.
    assert_eq!(w.report(&agent, true, "The edit is lost\n when two arrive at once").await["result"]["watched"], json!([agent]));
    for person in [&w.ada, &w.sam] {
        let v = w.now(person, &agent, "").await.1;
        assert_eq!((&v["state"], &v["branch"], &v["steps"][0]["text"]), (&json!("working"), &json!("feature/x"), &json!("The edit is lost when two arrive at once")));
    }
    w.report(&agent, true, &format!("The token is ghp_{}", "a1B2".repeat(9))).await;
    assert!(!w.now(&w.ada, &agent, "").await.1.to_string().contains("ghp_"));
    // Everyone closes it, and the thoughts are gone.
    w.later(60_000);
    assert_eq!(w.report(&agent, true, "Another thought").await["result"]["watched"], json!([]));
    assert_eq!(w.now(&w.ada, &agent, "").await.1["steps"], json!([]));
    // Nothing of it was written down.
    let saved: i64 = w.store.with_conn(|c| c.query_row("SELECT (SELECT COUNT(*) FROM ops WHERE data LIKE '%edit is lost%') + (SELECT COUNT(*) FROM agent_status WHERE text IS NOT NULL)", [], |r| r.get(0))).unwrap();
    assert_eq!(saved, 0);
}

#[tokio::test]
async fn nobody_reports_for_someone_elses_agent() {
    let w = World::new();
    let agent = w.agent("session-0001", "Harbor").await;
    let v = w.rpc(&w.sam_key, "tangent/live", json!({"reports": [{"agent": agent, "working": true, "steps": []}]})).await;
    assert!(v["error"]["message"].as_str().unwrap().contains("no agent of yours"), "{v}");
    w.now(&w.ada, &agent, "").await;
    assert_eq!(w.rpc(&w.sam_key, "tangent/live", json!({})).await["result"]["watched"], json!([]), "each reporter hears about its own person's agents");
    assert_eq!(w.now(&w.ada, "nobody", "").await.0, 404);
    auth::set_role(&w.store, &w.sam, "guest").unwrap();
    assert_eq!(w.now(&w.sam, &agent, "").await.0, 404);
}

#[tokio::test]
async fn an_issue_out_of_sight_is_left_out() {
    let w = World::new();
    let agent = w.agent("session-0001", "Harbor").await;
    let issue = w.call("create_issue", json!({"team": "TNG", "title": "Private", "agent": agent})).await;
    w.call("set_status", json!({"agent": agent, "text": "Fixing it", "issue": issue["identifier"]})).await;
    w.store
        .mutate(&w.ada, Some("mac"), &[serde_json::from_value(json!({"entity": "teams", "id": w.team, "kind": "update", "data": {"private": true}})).unwrap()])
        .unwrap_or_else(|e| panic!("{}", e.message));
    assert!(w.now(&w.ada, &agent, "").await.1["issue_id"].is_string());
    assert!(w.now(&w.sam, &agent, "").await.1["issue_id"].is_null());
}

#[tokio::test]
async fn both_sides_wait_instead_of_asking_again_and_again() {
    let w = Arc::new(World::new());
    let agent = w.agent("session-0001", "Harbor").await;
    // The reporter knows that nobody watches, and waits. Opening the page wakes it.
    let waiting = tokio::spawn({
        let w = w.clone();
        async move { w.rpc(&w.key, "tangent/live", json!({"watched": []})).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!waiting.is_finished());
    let started = Instant::now();
    let version = w.now(&w.ada, &agent, "").await.1["version"].as_u64().unwrap();
    assert_eq!(waiting.await.unwrap()["result"]["watched"], json!([agent]));
    // The page has the newest version, and waits. A new thought wakes it.
    let page = tokio::spawn({
        let (w, agent) = (w.clone(), agent.clone());
        async move { w.now(&w.ada, &agent, &format!("?after={version}")).await.1 }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!page.is_finished());
    w.report(&agent, true, "Two edits arrive at once").await;
    assert_eq!(page.await.unwrap()["steps"][0]["text"], "Two edits arrive at once");
    assert!(started.elapsed() < Duration::from_secs(10));
}
