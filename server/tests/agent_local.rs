//! The Tangent agent on a person's own subscription (`agent/local.rs`), over real HTTP: what its
//! short-lived token can reach, whose name its writes carry, and when it stops working.

use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::compat::Config;
use tangent_server::{Store, auth, router_with, seed};

struct World {
    http: reqwest::Client,
    base: String,
    store: Arc<Store>,
    sam: String,
    ada_token: String,
    sam_token: String,
}

impl World {
    async fn new() -> World {
        let store = Store::open_memory().unwrap();
        let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#112233").unwrap();
        auth::set_role(&store, &ada, "owner").unwrap();
        let sam = store.create_user("Sam Lee", Some("sam@example.com"), "#445566").unwrap();
        seed::create_team(&store, &ada, "TNG", "Tangent", "#000000").unwrap();
        let ada_token = store.create_token(&ada, "mac").unwrap();
        let sam_token = store.create_token(&sam, "mac").unwrap();
        let store = Arc::new(store);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = router_with(store.clone(), Config::new(base.clone()));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        World { http: reqwest::Client::new(), base, store, sam, ada_token, sam_token }
    }

    async fn send(&self, method: reqwest::Method, path: &str, token: &str, body: Value) -> (u16, Value) {
        let res = self.http.request(method, format!("{}{path}", self.base)).bearer_auth(token).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
        let status = res.status().as_u16();
        (status, serde_json::from_str(&res.text().await.unwrap()).unwrap_or(Value::Null))
    }

    async fn start(&self, token: &str, body: Value) -> (u16, Value) {
        self.send(reqwest::Method::POST, "/api/agent/local-session", token, body).await
    }

    async fn mcp(&self, token: &str, method: &str, params: Value) -> (u16, Value) {
        self.send(reqwest::Method::POST, "/mcp", token, json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).await
    }

    async fn call(&self, token: &str, name: &str, args: Value) -> Value {
        let (status, v) = self.mcp(token, "tools/call", json!({"name": name, "arguments": args})).await;
        assert_eq!(status, 200, "{v}");
        assert_eq!(v["result"]["isError"], false, "{v}");
        v["result"]["structuredContent"].clone()
    }
}

#[tokio::test]
async fn what_it_writes_is_signed_by_the_agent_without_introducing_itself() {
    let w = World::new().await;
    let (status, s) = w.start(&w.sam_token, json!({"provider": "Claude", "model": "Opus 5.6", "effort": "high", "harness": "Claude Code"})).await;
    assert_eq!(status, 201, "{s}");
    assert_eq!(s["name"], "Claude for Sam");
    let token = s["token"].as_str().unwrap();

    let (_, hello) = w.mcp(token, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})).await;
    let text = hello["result"]["instructions"].as_str().unwrap();
    assert!(text.contains("already introduced") && !text.contains("call introduce_yourself once"), "{text}");

    let made = w.call(token, "create_issue", json!({"team": "TNG", "title": "From the panel"})).await;
    assert!(made["note"].is_null(), "a signed agent gets no reminder: {made}");
    let issue = w.call(token, "get_issue", json!({"issue": "TNG-1"})).await;
    assert_eq!((issue["creator"]["kind"].clone(), issue["creator"]["name"].clone(), issue["creator"]["model"].clone()), (json!("agent"), json!("Claude for Sam"), json!("Opus 5.6")));
    assert_eq!(issue["creator"]["owner"]["email"], "sam@example.com");

    // The next chat is the same agent, and another provider is another one.
    let (_, again) = w.start(&w.sam_token, json!({"provider": "Claude"})).await;
    assert_eq!(again["agent"], s["agent"]);
    assert_ne!(again["token"], s["token"]);
    let (_, codex) = w.start(&w.sam_token, json!({"provider": "Codex"})).await;
    assert_ne!(codex["agent"], s["agent"]);
}

#[tokio::test]
async fn the_token_reaches_tangents_tools_and_nothing_else() {
    let w = World::new().await;
    let (_, s) = w.start(&w.sam_token, json!({"provider": "Claude"})).await;
    let token = s["token"].as_str().unwrap();
    assert_eq!(w.mcp(token, "tools/list", json!({})).await.0, 200);
    for (method, path) in [("GET", "/api/me"), ("GET", "/api/agent/settings"), ("GET", "/api/api-keys"), ("POST", "/api/api-keys"), ("POST", "/api/agent/local-session"), ("GET", "/api/sessions")] {
        let (status, v) = w.send(method.parse().unwrap(), path, token, json!({"label": "x", "provider": "Claude"})).await;
        assert!((400..500).contains(&status), "{method} {path} answered {status}: {v}");
    }
    let (_, gql) = w.send(reqwest::Method::POST, "/graphql", token, json!({"query": "{ viewer { id } }"})).await;
    assert!(gql["data"]["viewer"].is_null(), "{gql}");
}

#[tokio::test]
async fn it_ends_when_stopped_expired_signed_out_or_switched_off() {
    let w = World::new().await;
    let fresh = || async {
        let (status, s) = w.start(&w.sam_token, json!({"provider": "Claude"})).await;
        assert_eq!(status, 201, "{s}");
        s["token"].as_str().unwrap().to_string()
    };

    let stopped = fresh().await;
    assert_eq!(w.mcp(&stopped, "ping", json!({})).await.0, 200);
    assert_eq!(w.send(reqwest::Method::DELETE, "/api/agent/local-session", &stopped, json!({})).await.0, 204);
    assert_eq!(w.mcp(&stopped, "ping", json!({})).await.0, 401);

    let expired = fresh().await;
    w.store.with_conn(|c| c.execute("UPDATE agent_local_sessions SET expires_ms = 1", [])).unwrap();
    assert_eq!(w.mcp(&expired, "ping", json!({})).await.0, 401);

    let off = fresh().await;
    assert_eq!(w.send(reqwest::Method::PUT, "/api/agent/settings", &w.ada_token, json!({"enabled": false})).await.0, 200);
    assert_eq!(w.mcp(&off, "ping", json!({})).await.0, 401);
    assert_eq!(w.start(&w.sam_token, json!({"provider": "Claude"})).await.0, 403);
    assert_eq!(w.send(reqwest::Method::PUT, "/api/agent/settings", &w.ada_token, json!({"enabled": true})).await.0, 200);
    assert_eq!(w.mcp(&off, "ping", json!({})).await.0, 200);

    // Signing out of the app that asked for it.
    w.store.with_conn(|c| c.execute("DELETE FROM tokens WHERE user_id = ?1", [&w.sam])).unwrap();
    assert_eq!(w.mcp(&off, "ping", json!({})).await.0, 401);
}

#[tokio::test]
async fn two_people_with_one_first_name_get_two_agents() {
    let w = World::new().await;
    let other = w.store.create_user("Sam Stone", Some("stone@example.com"), "#778899").unwrap();
    let token = w.store.create_token(&other, "mac").unwrap();
    assert_eq!(w.start(&w.sam_token, json!({"provider": "Claude"})).await.1["name"], "Claude for Sam");
    assert_eq!(w.start(&token, json!({"provider": "Claude"})).await.1["name"], "Claude for Sam Stone");
    let far = w.store.create_user("Иван Петров", Some("ivan@example.com"), "#778899").unwrap();
    let token = w.store.create_token(&far, "mac").unwrap();
    assert_eq!(w.start(&token, json!({"provider": "Claude"})).await.1["name"], "Claude in Tangent 1");
    assert_eq!(w.start(&token, json!({"provider": ""})).await.0, 400);
}

#[tokio::test]
async fn settings_say_whether_the_server_has_a_model_of_its_own() {
    let w = World::new().await;
    let ready = || async { w.send(reqwest::Method::GET, "/api/agent/settings", &w.sam_token, json!({})).await.1["model_ready"].clone() };
    assert_eq!(ready().await, false);
    let (status, v) = w.send(reqwest::Method::POST, "/api/ai/providers", &w.ada_token, json!({"kind": "anthropic", "name": "Ours", "api_key": "test-only"})).await;
    assert!((200..300).contains(&status), "{v}");
    assert_eq!(ready().await, true);
}
