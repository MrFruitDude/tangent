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

// MARK: The graph above the feed (`agent_activity/graph.rs`)

fn ms(at: &str) -> i64 {
    tangent_server::time::parse_ts(at).unwrap()
}

/// Every count of a line added up; what was not counted is null.
fn sum(counts: &Value) -> i64 {
    counts.as_array().unwrap().iter().filter_map(Value::as_i64).sum()
}

impl World {
    /// `agent` creates an issue at a time of its own.
    fn did(&self, agent: &str, at: &str, id: &str, team: &str) {
        self.store.set_now(Some(ms(at)));
        self.by_hand("issues", id, "create", json!({"team_id": team, "title": id}));
        self.store.with_conn(|c| c.execute("UPDATE ops SET agent_id = ?1 WHERE seq = (SELECT MIN(seq) FROM ops WHERE entity = 'issues' AND entity_id = ?2)", [agent, id])).unwrap();
    }

    async fn graph(&self, user: &str, query: &str) -> Value {
        let token = self.store.create_token(user, "native").unwrap();
        let (status, v) = self.send("GET", &format!("/api/agent-activity/graph{query}"), &token, json!({})).await;
        assert_eq!(status, 200, "{query}: {v}");
        // However it is asked for, the lines add up to the total and fit the buckets.
        let lines: Vec<&Value> = v["agents"].as_array().unwrap().iter().chain(v["others"].is_object().then_some(&v["others"])).collect();
        assert_eq!(lines.iter().map(|l| sum(&l["counts"])).sum::<i64>(), v["total"].as_i64().unwrap(), "{v}");
        assert!(lines.iter().all(|l| l["counts"].as_array().unwrap().len() == v["starts"].as_array().unwrap().len()), "{v}");
        v
    }

    /// What the feed lists from `from` to before `to`, read page by page.
    async fn listed(&self, user: &str, agent: Option<&str>, from: &str, to: &str) -> i64 {
        let agent = agent.map(|a| format!("&agent={a}")).unwrap_or_default();
        let (mut n, mut query) = (0, format!("?limit=3{agent}"));
        loop {
            let (_, v) = self.feed(user, &query).await;
            n += v["entries"].as_array().unwrap().iter().filter(|e| (from..to).contains(&e["at"].as_str().unwrap())).count() as i64;
            let Some(next) = v["next"].as_i64() else { return n };
            query = format!("?limit=3&before={next}{agent}");
        }
    }
}

#[tokio::test]
async fn the_graph_counts_what_the_feed_lists() {
    let w = World::new();
    let harbor = w.agent("thread-aaaa-1111", "Harbor").await;
    let ridge = w.agent("thread-bbbb-2222", "Ridge").await;
    let (secret, _) = seed::create_team(&w.store, &w.ada, "SEC", "Secret", "#000000").unwrap();
    w.by_hand("teams", &secret, "update", json!({"private": true}));
    let bot = w.store.create_user("Reviewer", None, "#778899").unwrap();
    w.store.with_conn(|c| c.execute("UPDATE users SET kind = 'system', agent = '{\"teams\":null}' WHERE id = ?1", [&bot])).unwrap();

    w.did(&harbor, "2031-05-06T08:59:59.999Z", "before", &w.team);
    w.did(&harbor, "2031-05-06T09:00:00.000Z", "first", &w.team);
    w.did(&harbor, "2031-05-06T09:04:00.000Z", "thrown-away", &w.team);
    w.did(&harbor, "2031-05-06T10:00:00.000Z", "hidden", &secret);
    w.did(&ridge, "2031-05-06T10:07:00.000Z", "second", &w.team);
    w.store.mutate(&bot, Some("app"), &[m("comments", "c-bot", "create", json!({"issue_id": "second", "body": "Looks right."}))]).unwrap();
    // Nobody's activity: a person's own work, and an agent's op that changes nothing listed.
    w.by_hand("issues", "mine", "create", json!({"team_id": w.team, "title": "By hand"}));
    w.store.with_conn(|c| c.execute("INSERT INTO ops (entity, entity_id, kind, data, actor_id, created_at, agent_id, scope) SELECT entity, entity_id, kind, data, actor_id, created_at, agent_id, scope FROM ops WHERE entity_id = 'second' AND agent_id IS NOT NULL", [])).unwrap();
    w.did(&ridge, "2031-05-06T12:00:00.000Z", "after", &w.team);
    w.by_hand("issues", "thrown-away", "delete", json!({}));
    w.store.set_now(Some(ms("2031-05-08T12:00:00Z")));

    let (from, to) = ("2031-05-06T09:00:00.000Z", "2031-05-06T12:00:00.000Z");
    let period = format!("?from={from}&to={to}");
    for user in [&w.ada, &w.sam] {
        for agent in [None, Some(harbor.as_str()), Some(ridge.as_str()), Some(bot.as_str()), Some("nobody")] {
            let of = agent.map(|a| format!("&agent={a}")).unwrap_or_default();
            assert_eq!(w.graph(user, &format!("{period}{of}")).await["total"].as_i64().unwrap(), w.listed(user, agent, from, to).await, "{agent:?}");
        }
    }

    // The beginning belongs to the period, the end doesn't.
    let v = w.graph(&w.ada, &period).await;
    assert_eq!((v["total"].clone(), v["step_minutes"].clone(), v["cut_first"].clone(), v["cut_last"].clone(), v["counted_from"].clone()), (json!(4), json!(5), json!(false), json!(false), Value::Null));
    assert_eq!((v["starts"][0].clone(), v["starts"].as_array().unwrap().len(), v["to"].clone()), (json!(from), 36, json!(to)));
    let of = |who: &str| v["agents"].as_array().unwrap().iter().find(|l| l["agent_id"].as_str().or(l["actor_id"].as_str()) == Some(who)).unwrap().clone();
    assert_eq!((of(&harbor)["counts"][0].clone(), of(&harbor)["counts"][12].clone(), of(&harbor)["total"].clone()), (json!(1), json!(1), json!(2)));
    assert_eq!((of(&ridge)["counts"][13].clone(), of(&ridge)["total"].clone()), (json!(1), json!(1)));
    assert_eq!((of(&bot)["counts"][13].clone(), of(&bot)["agent_id"].clone(), of(&bot)["actor_id"].clone()), (json!(1), Value::Null, json!(bot)));
    // Sam isn't in the private team.
    assert_eq!(w.graph(&w.sam, &period).await["total"], 3);
    w.by_hand("teams", &secret, "update", json!({"private": false}));
    assert_eq!(w.graph(&w.sam, &period).await["total"], 4);
}

#[tokio::test]
async fn the_graph_reaches_up_to_now_in_buckets_of_the_time_zone() {
    let w = World::new();
    let harbor = w.agent("thread-aaaa-1111", "Harbor").await;
    // Written first although it is the latest: the clock was set back since.
    w.did(&harbor, "2031-03-31T21:30:00Z", "now", &w.team);
    w.did(&harbor, "2031-03-29T22:59:00Z", "saturday", &w.team);
    w.did(&harbor, "2031-03-29T23:01:00Z", "sunday", &w.team);
    w.did(&harbor, "2031-03-30T21:59:00Z", "late-sunday", &w.team);
    w.did(&harbor, "2031-03-30T22:01:00Z", "monday", &w.team);
    w.store.set_now(Some(ms("2031-03-31T21:30:00Z")));
    // On 30 March 2031 clocks in Zurich go forward: that day is 23 hours long.
    let v = w.graph(&w.ada, "?last=30d&time_zone=Europe/Zurich").await;
    let n = v["starts"].as_array().unwrap().len();
    assert_eq!((v["step_minutes"].clone(), n, v["time_zone"].clone(), v["cut_last"].clone()), (json!(1440), 31, json!("Europe/Zurich"), json!(true)));
    assert_eq!((v["starts"][n - 2].clone(), v["starts"][n - 1].clone()), (json!("2031-03-29T23:00:00.000Z"), json!("2031-03-30T22:00:00.000Z")));
    let counts = |v: &Value| v["agents"][0]["counts"].as_array().unwrap().iter().rev().take(3).map(|n| n.as_i64().unwrap()).collect::<Vec<_>>();
    assert_eq!(counts(&v), [2, 2, 1]);
    // The same in UTC, which an unknown zone counts as.
    for zone in ["", "&time_zone=Mars/Olympus"] {
        let v = w.graph(&w.ada, &format!("?last=30d{zone}")).await;
        assert_eq!((counts(&v), v["time_zone"].clone()), (vec![1, 2, 2], json!("UTC")));
    }
    // The last 3 hours unless asked otherwise, with what happened this moment, and nothing else.
    let v = w.graph(&w.ada, "").await;
    assert_eq!((v["total"].clone(), v["step_minutes"].clone(), v["from"].clone(), v["to"].clone()), (json!(1), json!(5), json!("2031-03-31T18:30:00.000Z"), json!("2031-03-31T21:30:00.000Z")));
    let v = w.graph(&w.ada, "?last=1h&agent=nobody").await;
    assert_eq!((v["total"].clone(), v["agents"].clone(), v["others"].clone()), (json!(0), json!([]), Value::Null));

    let token = w.store.create_token(&w.ada, "native").unwrap();
    for bad in ["last=soon", "last=0h", "last=-3h", "last=367d", "last=9999999999999999d", "to=2031-03-01", "from=yesterday", "from=2031-03-02&to=2031-03-01", "from=2031-04-02", "from=2029-01-01", "last=3h&from=2031-03-02"] {
        assert_eq!(w.send("GET", &format!("/api/agent-activity/graph?{bad}"), &token, json!({})).await.0, 400, "{bad}");
    }
    auth::set_role(&w.store, &w.sam, "guest").unwrap();
    let sam = w.store.create_token(&w.sam, "native").unwrap();
    for query in ["", "?last=soon"] {
        assert_eq!(w.send("GET", &format!("/api/agent-activity/graph{query}"), &sam, json!({})).await.0, 403);
        assert_eq!(w.send("GET", &format!("/api/agent-activity/graph{query}"), "nonsense", json!({})).await.0, 401);
    }
}

#[tokio::test]
async fn the_graph_names_the_most_active_agents_and_says_when_it_stopped_counting() {
    let w = World::new();
    let mut agents = vec![];
    for n in 0..7 {
        agents.push(w.agent(&format!("thread-{n}-aaaa-bbbb"), &format!("Agent {n}")).await);
    }
    for (n, id) in agents.iter().enumerate() {
        for i in 0..=n {
            w.did(id, &format!("2031-05-06T1{n}:{:02}:00Z", i * 5), &format!("i{n}-{i}"), &w.team);
        }
    }
    w.store.set_now(Some(ms("2031-05-06T18:00:00Z")));
    let v = w.graph(&w.ada, "?last=24h").await;
    assert_eq!(v["agents"].as_array().unwrap().iter().map(|l| (l["agent_id"].as_str().unwrap(), l["total"].as_i64().unwrap())).collect::<Vec<_>>(), (2..7).rev().map(|n| (agents[n].as_str(), n as i64 + 1)).collect::<Vec<_>>());
    assert_eq!((v["others"]["agents"].clone(), v["others"]["total"].clone(), v["total"].clone()), (json!(2), json!(3), json!(28)));

    // Looking at 8 ops gets through the last agent's seven and one of the agent before.
    let ask = tangent_server::agent_activity::graph::Ask { last: Some("24h".into()), ..Default::default() };
    let graph = |agent: Option<&str>, most: usize| {
        let filter = tangent_server::agent_filter::Filter { agents: agent.map(str::to_string).into_iter().collect(), ..Default::default() };
        tangent_server::agent_activity::graph::graph(&w.store, &w.ada, &ask, &filter, most).unwrap().unwrap()
    };
    let v = graph(None, 8);
    assert_eq!((v["total"].clone(), v["counted_from"].clone()), (json!(8), json!("2031-05-06T15:25:00.000Z")));
    let (starts, counts) = (v["starts"].as_array().unwrap(), v["agents"][0]["counts"].as_array().unwrap());
    for (start, n) in starts.iter().zip(counts) {
        assert_eq!(n.is_null(), start.as_str().unwrap() < "2031-05-06T15:00:00.000Z", "{start}: what wasn't counted is not 0");
    }
    // Exactly as many as there are is all of them.
    assert_eq!(graph(None, 28)["counted_from"], Value::Null);
    assert_eq!(graph(Some(&agents[6]), 7)["counted_from"], Value::Null);
    assert_eq!(graph(Some(&agents[6]), 6)["total"], 6);
}

#[tokio::test]
async fn the_graph_counts_across_batches() {
    let w = World::new();
    let harbor = w.agent("thread-aaaa-1111", "Harbor").await;
    let new: Vec<Mutation> = (0..230).map(|n| m("issues", &format!("i{n}"), "create", json!({"team_id": w.team, "title": "One of many"}))).collect();
    // All at the same moment: the place in the log tells them apart.
    w.store.set_now(Some(ms("2031-05-06T10:00:00Z")));
    w.store.mutate(&w.ada, Some("mcp"), &new).unwrap();
    w.store.with_conn(|c| c.execute("UPDATE ops SET agent_id = ?1 WHERE entity = 'issues'", [&harbor])).unwrap();
    assert_eq!(w.graph(&w.ada, "?last=1h").await["total"], 230);
}
