//! What agents did, newest first (`agent_activity.rs`), over HTTP as the apps read it.

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::compat::{Config, create_personal_key};
use tangent_server::store::Mutation;
use tangent_server::{Store, agent_identity, auth, router_with, seed};
use tower::ServiceExt;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

struct World {
    store: Arc<Store>,
    router: Router,
    ada: String,
    sam: String,
    team: String,
    key: String,
}

impl World {
    /// Ada owns the workspace and team TNG; Sam is a member of the workspace.
    fn new() -> World {
        let store = Store::open_memory().unwrap();
        let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#112233").unwrap();
        auth::set_role(&store, &ada, "owner").unwrap();
        let sam = store.create_user("Sam Lee", Some("sam@example.com"), "#445566").unwrap();
        let (team, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000000").unwrap();
        let key = create_personal_key(&store, &ada, "agents").unwrap();
        let store = Arc::new(store);
        let router = router_with(store.clone(), Config::new("http://tangent.test".to_string()));
        World { store, router, ada, sam, team, key }
    }

    async fn send(&self, method: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
        let req = Request::builder().method(method).uri(path).header("authorization", format!("Bearer {token}")).header("content-type", "application/json").header("accept", "application/json, text/event-stream");
        let res = self.router.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = res.status().as_u16();
        (status, serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null))
    }

    async fn call(&self, name: &str, args: Value) -> Value {
        let (_, v) = self.send("POST", "/mcp", &self.key, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}})).await;
        assert_ne!(v["result"]["isError"], true, "{v}");
        v["result"]["structuredContent"].clone()
    }

    async fn agent(&self, session: &str, name: &str) -> String {
        self.call("introduce_yourself", json!({"session": session, "name": name})).await["agent"].as_str().unwrap().to_string()
    }

    async fn feed(&self, user: &str, query: &str) -> (u16, Value) {
        let token = self.store.create_token(user, "native").unwrap();
        self.send("GET", &format!("/api/agent-activity{query}"), &token, json!({})).await
    }

    async fn entries(&self, user: &str) -> Vec<Value> {
        let (status, v) = self.feed(user, "").await;
        assert_eq!(status, 200, "{v}");
        v["entries"].as_array().unwrap().clone()
    }

    fn by_hand(&self, entity: &str, id: &str, kind: &str, data: Value) {
        self.store.mutate(&self.ada, Some("mac"), &[m(entity, id, kind, data)]).unwrap_or_else(|e| panic!("{}", e.message));
    }
}

fn told(e: &Value) -> String {
    let field = e["changes"][0]["field"].as_str().map(|f| format!(" {f}")).unwrap_or_default();
    format!("{} {}{field}: {}", e["kind"].as_str().unwrap(), e["entity"].as_str().unwrap(), e["target"]["title"].as_str().unwrap())
}

#[tokio::test]
async fn it_lists_what_agents_did_and_nothing_people_did() {
    let w = World::new();
    let harbor = w.agent("thread-aaaa-1111", "Harbor").await;
    let ridge = w.agent("thread-bbbb-2222", "Ridge").await;
    w.by_hand("issues", "mine", "create", json!({"team_id": w.team, "title": "By hand"}));
    w.by_hand("comments", "c-mine", "create", json!({"issue_id": "mine", "body": "By hand"}));
    w.call("create_issue", json!({"team": "TNG", "title": "Sync stalls", "agent": harbor})).await;
    w.call("add_comment", json!({"issue": "TNG-2", "body": "Seen in [the log](https://example.com/log)\n\ntoo.", "agent": ridge})).await;
    w.call("update_issue", json!({"issue": "TNG-2", "priority": "high", "agent": ridge})).await;
    w.call("update_issue", json!({"issue": "TNG-2", "description": "Long and private-ish text", "agent": harbor})).await;
    w.call("create_project", json!({"name": "Sync v2", "teams": ["TNG"], "agent": harbor})).await;
    w.by_hand("issues", "mine", "update", json!({"title": "By hand again"}));

    let list = w.entries(&w.ada).await;
    assert_eq!(
        list.iter().map(told).collect::<Vec<_>>(),
        ["created projects: Sync v2", "changed issues description: Sync stalls", "changed issues priority: Sync stalls", "created comments: Sync stalls", "created issues: Sync stalls"]
    );
    assert_eq!(list.iter().map(|e| e["agent_id"].as_str().unwrap()).collect::<Vec<_>>(), [&harbor, &harbor, &ridge, &ridge, &harbor]);
    assert_eq!((list[3]["target"]["identifier"].clone(), list[3]["excerpt"].clone(), list[3]["actor_id"].clone()), (json!("TNG-2"), json!("Seen in the log too."), json!(w.ada)));
    assert_eq!(list[2]["changes"], json!([{"field": "priority", "from": 0, "to": 2}]));
    assert_eq!(list[1]["changes"], json!([{"field": "description"}]), "that it changed, not the text");

    // One agent, and page by page without gaps or repeats.
    let (_, v) = w.feed(&w.ada, &format!("?agent={ridge}")).await;
    assert_eq!(v["entries"].as_array().unwrap().len(), 2);
    let (mut seen, mut query) = (vec![], "?limit=2".to_string());
    loop {
        let (_, v) = w.feed(&w.ada, &query).await;
        seen.extend(v["entries"].as_array().unwrap().iter().map(told));
        let Some(next) = v["next"].as_i64() else { break };
        query = format!("?limit=2&before={next}");
    }
    assert_eq!(seen, list.iter().map(told).collect::<Vec<_>>());
}

#[tokio::test]
async fn an_agent_without_a_name_and_an_installed_agent_are_listed_too() {
    let w = World::new();
    w.call("create_issue", json!({"team": "TNG", "title": "Quiet one"})).await;
    let bot = w.store.create_user("Reviewer", None, "#778899").unwrap();
    w.store.with_conn(|c| c.execute("UPDATE users SET kind = 'system', agent = '{\"teams\":null}' WHERE id = ?1", [&bot])).unwrap();
    let issue: String = w.store.with_conn(|c| c.query_row("SELECT id FROM issues", [], |r| r.get(0))).unwrap();
    w.store.mutate(&bot, Some("app"), &[m("comments", "c-bot", "create", json!({"issue_id": issue, "body": "Looks right."}))]).unwrap();
    let list = w.entries(&w.ada).await;
    assert_eq!(list.iter().map(told).collect::<Vec<_>>(), ["created comments: Quiet one", "created issues: Quiet one"]);
    assert_eq!((list[0]["actor_id"].clone(), list[0]["agent_id"].clone()), (json!(bot), Value::Null));
    assert!(list[1]["agent_id"].is_string());
    let (_, v) = w.feed(&w.ada, &format!("?agent={bot}")).await;
    assert_eq!(v["entries"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn marking_earlier_posts_adds_no_activity_of_its_own() {
    let w = World::new();
    w.store.mutate(&w.ada, Some("linear-api"), &[m("issues", "old", "create", json!({"team_id": w.team, "title": "Old"}))]).unwrap();
    w.store.mutate(&w.ada, Some("linear-api"), &[m("comments", "old-c", "create", json!({"issue_id": "old", "body": "Old"}))]).unwrap();
    assert!(w.entries(&w.ada).await.is_empty());
    assert_eq!(agent_identity::mark_earlier(&w.store, &w.ada, &["mcp", "linear-api"]).unwrap(), 2);
    assert_eq!(w.entries(&w.ada).await.iter().map(told).collect::<Vec<_>>(), ["created comments: Old", "created issues: Old"]);
}

#[tokio::test]
async fn it_shows_only_what_the_reader_may_see_now() {
    let w = World::new();
    let harbor = w.agent("thread-aaaa-1111", "Harbor").await;
    w.call("create_issue", json!({"team": "TNG", "title": "Open", "agent": harbor})).await;
    let (secret, _) = seed::create_team(&w.store, &w.ada, "SEC", "Secret", "#000000").unwrap();
    w.by_hand("teams", &secret, "update", json!({"private": true}));
    w.call("create_issue", json!({"team": "SEC", "title": "Hidden plan", "agent": harbor})).await;
    w.call("add_comment", json!({"issue": "SEC-1", "body": "Hidden words", "agent": harbor})).await;
    w.call("create_project", json!({"name": "Hidden project", "teams": ["SEC"], "agent": harbor})).await;
    w.call("create_issue", json!({"team": "TNG", "title": "Thrown away", "agent": harbor})).await;
    let trashed: String = w.store.with_conn(|c| c.query_row("SELECT id FROM issues WHERE title = 'Thrown away'", [], |r| r.get(0))).unwrap();
    assert_eq!(w.entries(&w.ada).await.len(), 5);
    let sams = w.entries(&w.sam).await;
    assert_eq!(sams.iter().map(told).collect::<Vec<_>>(), ["created issues: Thrown away", "created issues: Open"]);
    assert!(!json!(sams).to_string().contains("Hidden"));

    w.by_hand("issues", &trashed, "delete", json!({}));
    assert_eq!(w.entries(&w.sam).await.iter().map(told).collect::<Vec<_>>(), ["created issues: Open"]);

    // A page with no place of its own is its creator's alone.
    w.by_hand("documents", "doc", "create", json!({"title": "Notes", "body": "Text"}));
    w.store.with_conn(|c| c.execute("UPDATE ops SET agent_id = ?1 WHERE entity = 'documents' AND entity_id = 'doc'", [&harbor])).unwrap();
    assert_eq!(w.entries(&w.sam).await.iter().map(told).collect::<Vec<_>>(), ["created issues: Open"]);
    assert_eq!(told(&w.entries(&w.ada).await[0]), "created documents: Notes");

    auth::set_role(&w.store, &w.sam, "guest").unwrap();
    assert_eq!(w.feed(&w.sam, "").await.0, 403);
    assert_eq!(w.send("GET", "/api/agent-activity", "nonsense", json!({})).await.0, 401);
}
