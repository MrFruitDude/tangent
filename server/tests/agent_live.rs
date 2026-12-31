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

/// What the reporter knows from the computer's own record puts agents on the board that say
/// nothing: what their thread is called, that they work, that they ask, and that they stopped.
#[tokio::test]
async fn threads_at_work_are_on_the_board_without_a_word() {
    let w = World::new();
    let ada = w.store.create_token(&w.ada, "native").unwrap();
    let harbor = w.agent("session-0001", "Harbor").await;
    let tell = async |session: &str, more: Value| {
        let mut r = json!({"session": session, "machine": "mini", "working": true, "doing": "Make sync faster", "since": tangent_server::time::format_ts(T0 - 60_000)});
        r.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let v = w.rpc(&w.key, "tangent/live", json!({"reports": [r]})).await;
        assert!(v["result"]["watched"].is_array(), "{v}");
    };
    let cards = async |state: &str| -> Vec<Value> {
        let (s, v) = w.send("GET", "/api/agent-board", &ada, json!({})).await;
        assert_eq!(s, 200, "{v}");
        v["columns"].as_array().unwrap().iter().find(|c| c["state"] == state).map(|c| c["cards"].as_array().unwrap().clone()).unwrap_or_default()
    };
    // One that has a name keeps it; one that never introduced itself is there too.
    tell("session-0001", json!({})).await;
    tell("session-0002", json!({"doing": "Test the \n upload"})).await;
    let working = cards("working").await;
    assert_eq!(working.len(), 2, "{working:?}");
    let mine = working.iter().find(|c| c["agent_id"] == harbor.as_str()).unwrap();
    assert_eq!((&mine["line"], &mine["since"]), (&json!("Make sync faster"), &json!(tangent_server::time::format_ts(T0 - 60_000))));
    assert!(working.iter().any(|c| c["line"] == "Test the upload"));
    // It is one agent when it says its name later, and its own words come first.
    let second = w.agent("session-0002", "Odile").await;
    w.call("set_status", json!({"agent": second, "text": "Finding out why uploads stop"})).await;
    assert_eq!(cards("working").await.iter().find(|c| c["agent_id"] == second.as_str()).unwrap()["line"], "Finding out why uploads stop");
    // Its program shows a question: its person is asked for.
    tell("session-0001", json!({"working": false, "asks": true})).await;
    let waiting = cards("waiting").await;
    assert_eq!((waiting.len(), &waiting[0]["agent_id"], &waiting[0]["need"]["person"]), (1, &json!(harbor), &json!(w.ada)));
    // It stopped, and the board knows at once instead of after five minutes. That is told once,
    // and stays true.
    tell("session-0001", json!({"working": false})).await;
    assert_eq!(cards("idle").await.len(), 1);
    w.later(2 * 60_000);
    assert_eq!(cards("idle").await[0]["agent_id"], json!(harbor));
    // A call says that it is back, before the reporter does.
    w.call("add_comment", json!({"agent": harbor, "issue": w.call("create_issue", json!({"team": "TNG", "title": "A", "agent": harbor})).await["identifier"], "body": "Hi"})).await;
    assert!(cards("working").await.iter().any(|c| c["agent_id"] == harbor.as_str()));
    // The log of an opened page ends with the turn, but the thread still waits for its own job.
    tell("session-0001", json!({})).await;
    w.report(&harbor, false, "Waiting for the build").await;
    assert_eq!(w.now(&w.ada, &harbor, "").await.1["state"], "working");
    // Nothing more is heard: not called working for longer than the grace for a quiet agent.
    w.later(6 * 60_000);
    assert_eq!(cards("working").await.len(), 0);
    // Titles are not written down, and nobody can do this for someone else's agent.
    let saved: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ops WHERE data LIKE '%Make sync faster%'", [], |r| r.get(0))).unwrap();
    assert_eq!(saved, 0);
    w.rpc(&w.sam_key, "tangent/live", json!({"reports": [{"session": "session-0001", "working": true, "doing": "Not mine"}]})).await;
    assert!(!cards("working").await.iter().any(|c| c["agent_id"] == harbor.as_str()));
}

/// A job that still runs says nothing about whether the agent needs its person or is done.
#[tokio::test]
async fn a_job_left_running_does_not_hide_what_the_agent_said() {
    let w = World::new();
    let agent = w.agent("session-0001", "Harbor").await;
    let tell = async |more: Value| {
        let mut r = json!({"session": "session-0001", "working": true, "doing": "Make sync faster"});
        r.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        w.rpc(&w.key, "tangent/live", json!({"reports": [r]})).await;
    };
    let now = async || w.now(&w.ada, &agent, "").await.1;
    w.call("set_status", json!({"agent": agent, "text": "Which of the two do you want?", "state": "waiting"})).await;
    w.later(60_000);
    tell(json!({"waits": true})).await;
    assert_eq!(now().await["state"], "waiting", "only its build runs");
    tell(json!({})).await;
    assert_eq!(now().await["state"], "working", "it got its answer");
    w.call("set_status", json!({"agent": agent, "state": "done"})).await;
    w.later(60_000);
    tell(json!({"waits": true})).await;
    assert_eq!(now().await["closed"], true, "a server it left running is not work");
    tell(json!({})).await;
    let v = now().await;
    assert_eq!((&v["state"], &v["text"]), (&json!("working"), &json!("Make sync faster")), "it is on something new");
}

/// A restart doesn't forget who was at work.
#[tokio::test]
async fn a_restart_hides_nobody() {
    let file = std::env::temp_dir().join(format!("tangent-live-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let store = Store::open(file.to_str().unwrap()).unwrap();
    store.set_now(Some(T0));
    let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#112233").unwrap();
    auth::set_role(&store, &ada, "owner").unwrap();
    let (key, token) = (create_personal_key(&store, &ada, "agents").unwrap(), store.create_token(&ada, "native").unwrap());
    let ask = async |store: Arc<Store>, method: &str, path: &str, token: &str, body: Value| -> Value {
        let req = Request::builder().method(method).uri(path).header("authorization", format!("Bearer {token}")).header("content-type", "application/json").header("accept", "application/json, text/event-stream");
        let res = router_with(store, Config::new("http://tangent.test".to_string())).oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
    };
    let store = Arc::new(store);
    let thread = |session: &str, working: bool| json!({"session": session, "machine": "mini", "working": working, "doing": "Private title"});
    let reports = json!({"jsonrpc": "2.0", "id": 1, "method": "tangent/live", "params": {"reports": [thread("session-0001", true), thread("session-0002", true), thread("session-0003", true)]}});
    ask(store.clone(), "POST", "/mcp", &key, reports).await;
    let stopped = json!({"jsonrpc": "2.0", "id": 1, "method": "tangent/live", "params": {"reports": [thread("session-0003", false)]}});
    ask(store.clone(), "POST", "/mcp", &key, stopped).await;
    let count = |v: &Value, state: &str| v["columns"].as_array().unwrap().iter().find(|c| c["state"] == state).unwrap()["count"].clone();
    let before = ask(store.clone(), "GET", "/api/agent-board", &token, json!({})).await;
    assert_eq!((count(&before, "working"), count(&before, "idle")), (json!(2), json!(1)), "{before}");
    drop(store);
    let store = Arc::new(Store::open(file.to_str().unwrap()).unwrap());
    store.set_now(Some(T0 + 60_000));
    let after = ask(store.clone(), "GET", "/api/agent-board", &token, json!({})).await;
    assert_eq!((count(&after, "working"), count(&after, "idle")), (json!(2), json!(1)), "{after}");
    assert!(!after.to_string().contains("Private title"), "a title is not written down");
    drop(store);
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", file.display()));
    }
}

/// While someone has the board open, the reporter hears so and sends a line for each agent at work.
#[tokio::test]
async fn each_working_card_has_the_newest_thought_while_the_board_is_open() {
    let w = World::new();
    let (ada, sam) = (w.store.create_token(&w.ada, "native").unwrap(), w.store.create_token(&w.sam, "native").unwrap());
    let live = async |params: Value| w.rpc(&w.key, "tangent/live", params).await["result"].clone();
    let board = async |token: &str| w.send("GET", "/api/agent-board/now", token, json!({})).await;
    let thread = |more: Value| {
        let mut r = json!({"session": "session-0001", "machine": "mini", "working": true, "doing": "Make sync faster"});
        r.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        json!({"reports": [r]})
    };
    // Which agent the thread is comes back, so that the reporter can speak of it.
    let told = live(thread(json!({}))).await;
    let agent = told["known"]["session-0001"].as_str().unwrap().to_string();
    assert_eq!(told["board"], false);
    let line = |text: &str| json!({"reports": [{"agent": agent, "working": true, "now": {"kind": "thought", "text": text, "at": "2026-12-30T10:00:00.000Z"}}]});
    // Nobody looks: what is sent anyway is not kept.
    live(line("Too early")).await;
    assert_eq!(board(&ada).await.1["lines"], json!({}));
    assert_eq!(live(line("Two edits\n arrive at once")).await["board"], true);
    // A colleague sees it too. It is no status, and written nowhere.
    let (_, v) = board(&sam).await;
    assert_eq!((&v["lines"][&agent]["text"], &v["lines"][&agent]["kind"]), (&json!("Two edits arrive at once"), &json!("thought")));
    let saved: i64 = w.store.with_conn(|c| c.query_row("SELECT (SELECT COUNT(*) FROM ops WHERE data LIKE '%arrive at once%') + (SELECT COUNT(*) FROM agent_status WHERE text IS NOT NULL)", [], |r| r.get(0))).unwrap();
    assert_eq!(saved, 0);
    assert!(!w.send("GET", "/api/agent-board", &ada, json!({})).await.1.to_string().contains("arrive at once"), "the board itself says what it always said");
    live(line(&format!("The token is ghp_{}", "a1B2".repeat(9)))).await;
    assert!(!board(&ada).await.1.to_string().contains("ghp_"));
    // An agent that stopped, or asks, has no line.
    live(line("Almost done")).await;
    live(thread(json!({"working": false}))).await;
    assert_eq!(board(&ada).await.1["lines"], json!({}));
    live(thread(json!({}))).await;
    live(line("Back again")).await;
    assert_eq!(board(&ada).await.1["lines"][&agent]["text"], "Back again");
    // Everyone closed the board: the reporter hears so, and the line is gone.
    w.later(60_000);
    assert_eq!(live(line("Nobody reads this")).await["board"], false);
    assert_eq!(board(&ada).await.1["lines"], json!({}));
    auth::set_role(&w.store, &w.sam, "guest").unwrap();
    assert_eq!(board(&sam).await.0, 403);
    assert_eq!(w.send("GET", "/api/agent-board/now", "nobody", json!({})).await.0, 401);
}

#[tokio::test]
async fn the_board_and_the_reporter_wait_for_each_other() {
    let w = Arc::new(World::new());
    let ada = w.store.create_token(&w.ada, "native").unwrap();
    let agent = w.agent("session-0001", "Harbor").await;
    let ask = |w: &Arc<World>, params: Value| {
        let w = w.clone();
        tokio::spawn(async move { w.rpc(&w.key, "tangent/live", params).await["result"].clone() })
    };
    let get = |w: &Arc<World>, query: String| {
        let (w, ada) = (w.clone(), ada.clone());
        tokio::spawn(async move { w.send("GET", &format!("/api/agent-board/now{query}"), &ada, json!({})).await.1 })
    };
    // One from before the lines knows nothing of the board, and is not woken again and again.
    let (new, old) = (ask(&w, json!({"watched": [], "board": false})), ask(&w, json!({"watched": []})));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!new.is_finished() && !old.is_finished());
    let version = get(&w, String::new()).await.unwrap()["version"].as_u64().unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), new).await.unwrap().unwrap()["board"], true);
    assert!(!old.is_finished());
    // The board has the newest, and waits. A new line wakes it; the same one again does not.
    let board = get(&w, format!("?after={version}"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!board.is_finished());
    let line = json!({"reports": [{"agent": agent, "working": true, "now": {"kind": "run", "text": "Run the sync tests", "at": "2026-12-30T10:00:00.000Z"}}]});
    ask(&w, line.clone()).await.unwrap();
    let v = tokio::time::timeout(Duration::from_secs(5), board).await.unwrap().unwrap();
    assert_eq!(v["lines"][&agent]["text"], "Run the sync tests");
    let board = get(&w, format!("?after={}", v["version"]));
    ask(&w, line).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert!(!board.is_finished());
}
