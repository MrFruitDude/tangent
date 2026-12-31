//! Issues delegated to a person's own agents (`agent_delegate.rs`): who may, what it sets off
//! (nothing), when it ends, and what MCP, history, filters and older apps see of it.

use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::compat::{Config, create_personal_key, keys};
use tangent_server::store::Mutation;
use tangent_server::{Store, auth, router_with, seed};

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

struct World {
    http: reqwest::Client,
    base: String,
    store: Arc<Store>,
    ada: String,
    sam: String,
    ada_key: String,
    sam_key: String,
    tng: String,
}

impl World {
    async fn new() -> World {
        let store = Store::open_memory().unwrap();
        let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#112233").unwrap();
        auth::set_role(&store, &ada, "owner").unwrap();
        let sam = store.create_user("Sam Lee", Some("sam@example.com"), "#445566").unwrap();
        let (tng, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000000").unwrap();
        let ada_key = create_personal_key(&store, &ada, "agents").unwrap();
        let sam_key = create_personal_key(&store, &sam, "agents").unwrap();
        let store = Arc::new(store);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = router_with(store.clone(), Config::new(base.clone()));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        World { http: reqwest::Client::new(), base, store, ada, sam, ada_key, sam_key, tng }
    }

    async fn rpc(&self, key: &str, method: &str, params: Value) -> Value {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
        let res = self.http.post(format!("{}/mcp", self.base)).header("authorization", format!("Bearer {key}")).header("content-type", "application/json").header("accept", "application/json, text/event-stream").body(body).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        serde_json::from_str(&res.text().await.unwrap()).unwrap()
    }

    async fn call(&self, key: &str, name: &str, args: Value) -> Result<Value, String> {
        let v = self.rpc(key, "tools/call", json!({"name": name, "arguments": args})).await;
        let r = &v["result"];
        assert!(r.is_object(), "{v}");
        if r["isError"] == true { Err(r["content"][0]["text"].as_str().unwrap().to_string()) } else { Ok(r["structuredContent"].clone()) }
    }

    async fn agent(&self, key: &str, name: &str) -> String {
        self.call(key, "introduce_yourself", json!({"session": format!("session-of-{name}"), "name": name})).await.unwrap()["agent"].as_str().unwrap().to_string()
    }

    fn by_hand(&self, user: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        self.store.mutate(user, Some("mac"), &[m(entity, id, kind, data)]).map(|_| ()).map_err(|e| e.message)
    }

    /// `(assignee, installed delegate, own delegate)` of an issue.
    fn held(&self, issue: &str) -> (Option<String>, Option<String>, Option<String>) {
        self.store.with_conn(|c| c.query_row("SELECT assignee_id, delegate_id, delegate_agent_id FROM issues WHERE id = ?1", [issue], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))).unwrap()
    }

    fn history(&self, issue: &str, viewer: &str) -> Vec<(Value, Value)> {
        let all = tangent_server::history::entries_of(&self.store, issue, viewer).unwrap();
        all.into_iter().filter(|e| e.field.as_deref() == Some("delegate_agent_id")).map(|e| (e.from.unwrap_or(Value::Null), e.to.unwrap_or(Value::Null))).collect()
    }

    /// Issues made long enough ago that a change isn't part of making them.
    fn issue(&self, id: &str, team: &str) {
        self.by_hand(&self.ada, "issues", id, "create", json!({"team_id": team, "title": format!("Issue {id}")})).unwrap();
        self.store.with_conn(|c| c.execute("UPDATE ops SET created_at = '2026-01-01T00:00:00.000Z' WHERE entity_id = ?1", [id])).unwrap();
    }
}

#[tokio::test]
async fn an_agent_takes_an_issue_passes_it_on_and_lets_go() {
    let w = World::new().await;
    let (harbor, ridge) = (w.agent(&w.ada_key, "Harbor").await, w.agent(&w.ada_key, "Ridge").await);
    w.issue("i1", &w.tng);
    w.by_hand(&w.ada, "issues", "i1", "update", json!({"assignee_id": w.sam})).unwrap();
    let ops = |entity: &str| w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ops WHERE entity = ?1", [entity], |r| r.get::<_, i64>(0))).unwrap();
    let before = (ops("agent_sessions"), ops("notifications"));

    let got = w.call(&w.ada_key, "update_issue", json!({"issue": "TNG-1", "delegate": "me", "agent": harbor})).await.unwrap();
    assert_eq!((&got["delegate"]["name"], &got["delegate"]["id"], &got["delegate"]["kind"], &got["delegate"]["owner"]["name"]), (&json!("Harbor"), &json!(harbor), &json!("agent"), &json!("Ada Admin")));
    assert_eq!(got["assignee"]["name"], "Sam Lee", "a person stays the assignee");
    // Harbor hands it to Ridge, by name. Only one is responsible.
    let got = w.call(&w.ada_key, "update_issue", json!({"issue": "TNG-1", "delegate": "ridge", "agent": harbor})).await.unwrap();
    assert_eq!(got["delegate"]["name"], "Ridge");
    assert_eq!(w.held("i1"), (Some(w.sam.clone()), None, Some(ridge.clone())));
    assert_eq!((ops("agent_sessions"), ops("notifications")), before, "nothing starts and nobody is told");

    let find = async |args: Value| w.call(&w.ada_key, "search_issues", args).await.unwrap()["count"].clone();
    w.issue("i2", &w.tng);
    assert_eq!((find(json!({"delegate": "Ridge"})).await, find(json!({"delegate": "me", "agent": ridge})).await, find(json!({"delegate": "me", "agent": harbor})).await, find(json!({"delegate": "none"})).await), (json!(1), json!(1), json!(0), json!(1)));
    assert!(w.call(&w.ada_key, "search_issues", json!({"delegate": "me"})).await.unwrap_err().contains("introduce_yourself"));
    assert!(w.call(&w.ada_key, "update_issue", json!({"issue": "TNG-1", "delegate": "Nobody", "agent": harbor})).await.unwrap_err().contains("no agent of yours"));

    let got = w.call(&w.ada_key, "update_issue", json!({"issue": "TNG-1", "delegate": "none", "agent": ridge})).await.unwrap();
    assert!(got["delegate"].is_null());
    let made = w.call(&w.ada_key, "create_issue", json!({"team": "TNG", "title": "Mine", "delegate": "me", "agent": ridge})).await.unwrap();
    assert_eq!((&made["delegate"]["name"], &made["assignee"]), (&json!("Ridge"), &Value::Null));
    // Harbor's two changes, minutes apart, are one entry.
    assert_eq!(w.history("i1", &w.ada), [(Value::Null, json!(ridge)), (json!(ridge), Value::Null)]);
}

#[tokio::test]
async fn only_agents_of_the_person_and_only_where_the_person_sees_the_issue() {
    let w = World::new().await;
    let (harbor, pike) = (w.agent(&w.ada_key, "Harbor").await, w.agent(&w.sam_key, "Pike").await);
    w.issue("i1", &w.tng);
    let set = |by: &str, agent: &str| w.by_hand(by, "issues", "i1", "update", json!({"delegate_agent_id": agent}));
    assert!(set(&w.sam, &harbor).unwrap_err().contains("only the person an agent works for"));
    assert!(set(&w.ada, "nobody").unwrap_err().contains("no agent has that id"));
    assert!(w.call(&w.sam_key, "update_issue", json!({"issue": "TNG-1", "delegate": "Harbor", "agent": pike})).await.unwrap_err().contains("no agent of yours"));
    // The stand-in that agents without a profile share is nobody in particular.
    w.call(&w.ada_key, "add_comment", json!({"issue": "TNG-1", "body": "hi"})).await.unwrap();
    let stand_in: String = w.store.with_conn(|c| c.query_row("SELECT id FROM agent_identities WHERE name = 'Unnamed agent'", [], |r| r.get(0))).unwrap();
    assert!(set(&w.ada, &stand_in).unwrap_err().contains("never said who they are"));

    set(&w.ada, &harbor).unwrap();
    // Someone else can work on the issue without touching that, say it again, and take it away.
    w.by_hand(&w.sam, "issues", "i1", "update", json!({"title": "Better title", "delegate_agent_id": harbor})).unwrap();
    assert_eq!(w.held("i1").2.as_deref(), Some(harbor.as_str()));
    w.by_hand(&w.sam, "issues", "i1", "update", json!({"delegate_agent_id": null})).unwrap();
    assert_eq!(w.held("i1").2, None);

    // It gives no access: in a team its person can't see, there is nothing to delegate.
    let (secret, _) = seed::create_team(&w.store, &w.sam, "SEC", "Secret", "#111111").unwrap();
    w.by_hand(&w.sam, "teams", &secret, "update", json!({"private": true})).unwrap();
    w.by_hand(&w.sam, "issues", "s1", "create", json!({"team_id": secret, "title": "Hidden"})).unwrap();
    assert!(w.by_hand(&w.ada, "issues", "s1", "update", json!({"delegate_agent_id": harbor})).is_err());
    assert_eq!(w.held("s1").2, None);
}

#[tokio::test]
async fn it_ends_when_the_agents_person_is_out_of_reach_and_history_keeps_who_it_was() {
    let w = World::new().await;
    let pike = w.agent(&w.sam_key, "Pike").await;
    let (open, _) = seed::create_team(&w.store, &w.ada, "OPN", "Open", "#222222").unwrap();
    let (secret, _) = seed::create_team(&w.store, &w.ada, "SEC", "Secret", "#111111").unwrap();
    w.by_hand(&w.ada, "teams", &secret, "update", json!({"private": true})).unwrap();
    for (id, team) in [("moved", &w.tng), ("stays", &w.tng), ("closed-off", &open), ("left", &w.tng)] {
        w.issue(id, team);
        w.by_hand(&w.sam, "issues", id, "update", json!({"delegate_agent_id": pike})).unwrap();
    }
    // Into a team Sam doesn't see, and into one Sam does.
    w.by_hand(&w.ada, "issues", "moved", "update", json!({"team_id": secret})).unwrap();
    w.by_hand(&w.ada, "issues", "stays", "update", json!({"team_id": open})).unwrap();
    assert_eq!((w.held("moved").2, w.held("stays").2.as_deref()), (None, Some(pike.as_str())));
    // The team turns private.
    w.by_hand(&w.ada, "teams", &open, "update", json!({"private": true})).unwrap();
    assert_eq!((w.held("closed-off").2, w.held("stays").2), (None, None));
    // Sam is suspended for a while: nothing changes. Then leaves for good.
    let change = |active: bool, depart: bool| {
        let ch = tangent_server::members::Change { role: None, active: Some(active), depart };
        tangent_server::members::change_many(&w.store, &w.ada, Default::default(), &[(w.sam.clone(), ch)]).unwrap().unwrap();
    };
    change(false, false);
    assert_eq!(w.held("left").2.as_deref(), Some(pike.as_str()));
    change(false, true);
    assert_eq!(w.held("left").2, None);
    assert_eq!(w.history("left", &w.ada), [(Value::Null, json!(pike)), (json!(pike), Value::Null)]);
    // The agent's profile stays, so the entry can say its name.
    let agents = w.store.bootstrap_for(&w.ada).unwrap()["entities"]["agent_identities"].clone();
    assert!(agents.as_array().unwrap().iter().any(|a| a["id"] == pike.as_str()));
}

#[tokio::test]
async fn guests_dont_learn_which_agent_works_on_an_issue() {
    let w = World::new().await;
    let harbor = w.agent(&w.ada_key, "Harbor").await;
    let gil = w.store.create_user("Gil Guest", Some("gil@example.com"), "#778899").unwrap();
    auth::set_role(&w.store, &gil, "guest").unwrap();
    w.by_hand(&w.ada, "team_members", "tm-gil", "create", json!({"team_id": w.tng, "user_id": gil})).unwrap();
    w.issue("i1", &w.tng);
    w.by_hand(&w.ada, "issues", "i1", "update", json!({"delegate_agent_id": harbor})).unwrap();
    let row = |who: &str| w.store.bootstrap_for(who).unwrap()["entities"]["issues"][0].clone();
    assert_eq!(row(&w.sam)["delegate_agent_id"], harbor.as_str());
    assert_eq!((&row(&gil)["title"], &row(&gil)["delegate_agent_id"]), (&json!("Issue i1"), &Value::Null));
    assert!(w.store.ops_for(0, 1000, &gil).unwrap().iter().all(|o| !o.data.as_ref().is_some_and(|d| d.to_string().contains(&harbor))));
    assert!(w.history("i1", &gil).is_empty());
    let gil_key = create_personal_key(&w.store, &gil, "agents").unwrap();
    assert!(w.call(&gil_key, "get_issue", json!({"issue": "TNG-1"})).await.unwrap()["delegate"].is_null());
}

#[tokio::test]
async fn a_saved_view_filters_by_it() {
    let w = World::new().await;
    let harbor = w.agent(&w.ada_key, "Harbor").await;
    let made = w.call(&w.ada_key, "create_view", json!({"name": "Harbor's", "filters": {"match": "all", "conditions": [{"field": "delegate", "op": "in", "values": ["Harbor"]}]}, "agent": harbor})).await.unwrap();
    let view = made["id"].as_str().unwrap();
    let filters: String = w.store.with_conn(|c| c.query_row("SELECT filters FROM views WHERE id = ?1", [view], |r| r.get(0))).unwrap();
    assert!(filters.contains(&harbor), "{filters}");
    // Agents hear of it when they connect, and can ask for their own issues.
    let hello = w.rpc(&w.ada_key, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})).await;
    assert!(hello["result"]["instructions"].as_str().unwrap().contains("delegate 'me'"));
    let tools = w.rpc(&w.ada_key, "tools/list", json!({})).await["result"]["tools"].clone();
    let search = tools.as_array().unwrap().iter().find(|t| t["name"] == "search_issues").unwrap()["inputSchema"]["properties"].clone();
    assert!(search["agent"].is_object() && search["delegate"].is_object());
}
