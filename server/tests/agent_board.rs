//! The board of everyone's agents (`agent_board.rs`), and the filter it shares with the activity
//! feed and its graph (`agent_filter.rs`), over HTTP as the apps read them.

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use futures_util::StreamExt;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tangent_server::compat::{Config, create_personal_key};
use tangent_server::store::Mutation;
use tangent_server::{Store, auth, router_with, seed};
use tower::ServiceExt;

const T0: i64 = 1_798_600_000_000;
const MINUTE: i64 = 60_000;
const DAY: i64 = 86_400_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// A value for a query.
fn q(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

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

    async fn call_as(&self, key: &str, name: &str, args: Value) -> Value {
        let (_, v) = self.send("POST", "/mcp", key, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}})).await;
        assert_ne!(v["result"]["isError"], true, "{v}");
        v["result"]["structuredContent"].clone()
    }

    async fn call(&self, name: &str, args: Value) -> Value {
        self.call_as(&self.key, name, args).await
    }

    async fn agent(&self, name: &str) -> String {
        self.call("introduce_yourself", json!({"session": format!("session-{name}"), "name": name})).await["agent"].as_str().unwrap().to_string()
    }

    async fn get(&self, user: &str, path: &str) -> (u16, Value) {
        let token = self.store.create_token(user, "native").unwrap();
        self.send("GET", path, &token, json!({})).await
    }

    async fn board(&self, user: &str, query: &str) -> Value {
        let (status, v) = self.get(user, &format!("/api/agent-board{query}")).await;
        assert_eq!(status, 200, "{query}: {v}");
        v
    }

    /// "Harbor: Fixing sync", by column.
    async fn lanes(&self, query: &str) -> [Vec<String>; 4] {
        let v = self.board(&self.ada, query).await;
        ["working", "waiting", "idle", "closed"].map(|s| cards(&v, s).iter().map(|c| format!("{}: {}", self.name(c), c["line"].as_str().unwrap_or("-"))).collect())
    }

    fn name(&self, card: &Value) -> String {
        let id = card["agent_id"].as_str().or(card["actor_id"].as_str()).unwrap().to_string();
        self.store.with_conn(|c| c.query_row("SELECT name FROM agent_identities WHERE id = ?1 UNION ALL SELECT name FROM users WHERE id = ?1", [id], |r| r.get(0))).unwrap()
    }

    fn later(&self, ms: i64) {
        self.store.set_now(Some(self.store.now_ms() + ms));
    }

    fn by_hand(&self, entity: &str, id: &str, kind: &str, data: Value) {
        self.store.mutate(&self.ada, Some("mac"), &[m(entity, id, kind, data)]).unwrap_or_else(|e| panic!("{}", e.message));
    }
}

fn column<'a>(v: &'a Value, state: &str) -> &'a Value {
    v["columns"].as_array().unwrap().iter().find(|c| c["state"] == state).unwrap()
}

fn cards(v: &Value, state: &str) -> Vec<Value> {
    column(v, state)["cards"].as_array().unwrap().clone()
}

fn none() -> Vec<String> {
    vec![]
}

#[tokio::test]
async fn an_agent_moves_through_the_columns_as_it_works() {
    let w = World::new();
    let agent = w.agent("Harbor").await;
    let issue = w.call("create_issue", json!({"team": "TNG", "title": "Sync drops edits", "agent": agent})).await;
    // It never said what it does: its last step stands for it.
    let v = w.board(&w.ada, "").await;
    let card = &cards(&v, "working")[0];
    assert_eq!((&card["line"], &card["did"]["entity"], &card["issue"]["title"], &card["since"]), (&Value::Null, &json!("issues"), &json!("Sync drops edits"), &Value::Null), "{card}");

    w.call("set_status", json!({"agent": agent, "text": "Finding the lost edit", "issue": issue["identifier"]})).await;
    let v = w.board(&w.ada, "").await;
    let card = &cards(&v, "working")[0];
    assert_eq!((&card["line"], &card["issue"]["identifier"], &card["issue"]["team_id"], &card["agent_id"], &card["actor_id"]), (&json!("Finding the lost edit"), &issue["identifier"], &json!(w.team), &json!(agent), &json!(w.ada)));
    assert_eq!((v["recheck_in"].as_i64().unwrap(), card["need"].is_null()), (301, true), "it may go quiet");

    // Quiet for five minutes is idle, never working.
    w.later(5 * MINUTE);
    assert_eq!(w.lanes("").await, [none(), none(), vec!["Harbor: Finding the lost edit".into()], none()]);

    // A question waits, however long the answer takes, and says for whom.
    w.call("set_status", json!({"agent": agent, "text": "Which fix do you want?", "state": "waiting"})).await;
    w.later(3 * DAY);
    let v = w.board(&w.sam, "").await;
    assert_eq!(cards(&v, "waiting")[0]["need"], json!({"person": w.ada, "reason": "question"}));

    w.call("set_status", json!({"agent": agent, "state": "done"})).await;
    assert_eq!(w.lanes("").await, [none(), none(), none(), vec!["Harbor: Which fix do you want?".into()]]);
    // A last comment is part of being done. Writing later is something new.
    w.later(MINUTE);
    w.call("add_comment", json!({"agent": agent, "issue": issue["identifier"], "body": "Done"})).await;
    assert_eq!(w.lanes("").await[3].len(), 1);
    w.later(10 * MINUTE);
    w.call("add_comment", json!({"agent": agent, "issue": issue["identifier"], "body": "Looking again"})).await;
    let v = w.board(&w.ada, "").await;
    assert_eq!((&cards(&v, "working")[0]["line"], &cards(&v, "working")[0]["did"]["excerpt"]), (&Value::Null, &json!("Looking again")));

    // Nothing for a week: closed by itself.
    w.later(8 * DAY);
    let v = w.board(&w.ada, "").await;
    assert_eq!((column(&v, "closed")["count"].clone(), cards(&v, "closed").len()), (json!(1), 0), "counted, but not of the last day");
    assert_eq!(cards(&w.board(&w.ada, "?closed=10").await, "closed").len(), 1);
    w.later(40 * DAY);
    assert_eq!(column(&w.board(&w.ada, "?closed=10").await, "closed")["count"], 0, "the board goes back 30 days");
    assert_eq!(column(&w.board(&w.ada, "?closed=10&last=60d").await, "closed")["count"], 1);
}

#[tokio::test]
async fn yours_to_answer_comes_first_and_can_be_put_away() {
    let w = World::new();
    let mine = w.agent("Harbor").await;
    let sams = w.call_as(&w.sam_key, "introduce_yourself", json!({"session": "session-ridge", "name": "Ridge"})).await["agent"].clone();
    w.call("set_status", json!({"agent": mine, "text": "Mine", "state": "waiting"})).await;
    w.later(MINUTE);
    w.call_as(&w.sam_key, "set_status", json!({"agent": sams, "text": "Not mine", "state": "waiting"})).await;
    assert_eq!(w.lanes("").await[1], ["Harbor: Mine", "Ridge: Not mine"]);

    let token = w.store.create_token(&w.ada, "native").unwrap();
    assert_eq!(w.send("POST", &format!("/api/agents/{}/close", sams.as_str().unwrap()), &token, json!({})).await.0, 404, "only its own person");
    assert_eq!(w.send("POST", &format!("/api/agents/{mine}/close"), &token, json!({})).await.0, 200);
    let lanes = w.lanes("").await;
    assert_eq!((lanes[1].clone(), lanes[3].clone()), (vec!["Ridge: Not mine".to_string()], vec!["Harbor: Mine".to_string()]));
    w.call("set_status", json!({"agent": mine, "text": "Back"})).await;
    assert_eq!(w.lanes("").await[0], ["Harbor: Back"]);
}

#[tokio::test]
async fn a_project_can_stand_for_the_issue() {
    let w = World::new();
    let agent = w.agent("Harbor").await;
    let project = w.call("create_project", json!({"name": "Sync v2", "teams": ["TNG"], "agent": agent})).await;
    w.call("set_status", json!({"agent": agent, "text": "Planning", "project": "Sync v2"})).await;
    let card = cards(&w.board(&w.ada, &format!("?project={}&team={}", project["id"].as_str().unwrap(), w.team)).await, "working")[0].clone();
    assert_eq!((&card["project"]["name"], &card["issue"], &card["team_ids"]), (&json!("Sync v2"), &Value::Null, &json!([w.team])));
}

#[tokio::test]
async fn what_the_viewer_cannot_see_is_left_out_and_cannot_be_found() {
    let w = World::new();
    let agent = w.agent("Harbor").await;
    let (secret, _) = seed::create_team(&w.store, &w.ada, "SEC", "Secret", "#000000").unwrap();
    w.by_hand("teams", &secret, "update", json!({"private": true}));
    let issue = w.call("create_issue", json!({"team": "SEC", "title": "Hidden plan", "agent": agent})).await;
    let v = w.board(&w.sam, "").await;
    assert!(!v.to_string().contains("Hidden"), "{v}");
    assert_eq!(cards(&v, "working").len(), 1);
    w.call("set_status", json!({"agent": agent, "text": "Fixing it", "issue": issue["identifier"]})).await;
    assert_eq!(cards(&w.board(&w.ada, &format!("?team={secret}")).await, "working").len(), 1);
    for query in [format!("?team={secret}"), "?q=hidden".to_string(), "?q=SEC-1".to_string()] {
        assert_eq!(cards(&w.board(&w.sam, &query).await, "working").len(), 0, "{query}");
    }
    auth::set_role(&w.store, &w.sam, "guest").unwrap();
    for path in ["/api/agent-board", "/api/agent-board/agents"] {
        assert_eq!(w.get(&w.sam, path).await.0, 403);
        assert_eq!(w.send("GET", path, "nonsense", json!({})).await.0, 401);
    }
}

#[tokio::test]
async fn one_filter_works_on_the_board_the_feed_and_the_graph() {
    let w = World::new();
    let project = w.call("create_project", json!({"name": "Sync v2", "teams": ["TNG"]})).await["id"].as_str().unwrap().to_string();
    let (other, _) = seed::create_team(&w.store, &w.ada, "OTH", "Other", "#000000").unwrap();
    let harbor = w.call("introduce_yourself", json!({"session": "session-harbor", "name": "Harbor", "harness": "Codex", "provider": "OpenAI", "model": "GPT-6", "machine": "mini"})).await["agent"].as_str().unwrap().to_string();
    let ridge = w.call_as(&w.sam_key, "introduce_yourself", json!({"session": "session-ridge", "name": "Ridge", "harness": "Claude Code", "model": "Claude Opus 5.6", "machine": "Sam's Mac"})).await["agent"].as_str().unwrap().to_string();
    w.call("join_team", json!({"team": "OTH", "agent": harbor})).await;
    w.call("create_issue", json!({"team": "TNG", "title": "100% of edits", "project": "Sync v2", "agent": harbor})).await;
    w.call("add_comment", json!({"issue": "TNG-1", "body": "Seen in the relay log", "agent": harbor})).await;
    w.call_as(&w.sam_key, "create_issue", json!({"team": "OTH", "title": "Icons", "agent": ridge})).await;
    w.call("set_status", json!({"agent": harbor, "text": "Fixing the relay", "issue": "TNG-1"})).await;
    w.call_as(&w.sam_key, "set_status", json!({"agent": ridge, "text": "Which icon?", "issue": "OTH-1", "state": "waiting"})).await;

    let codex = q(r#"["Codex","OpenAI","GPT-6"]"#);
    // The filter, whose cards it leaves, and how many of the feed's entries: joining the team is one.
    for (query, who, entries) in [
        (String::new(), vec!["Harbor", "Ridge"], 4),
        (format!("agent={harbor}"), vec!["Harbor"], 3),
        (format!("agent={harbor}&agent={ridge}"), vec!["Harbor", "Ridge"], 4),
        (format!("owner={}", w.sam), vec!["Ridge"], 1),
        (format!("agent_team={other}"), vec!["Harbor"], 3),
        (format!("machine={}", q("Sam's Mac")), vec!["Ridge"], 1),
        (format!("runs={codex}"), vec!["Harbor"], 3),
        ("state=waiting".into(), vec!["Ridge"], 1),
        (format!("project={project}"), vec!["Harbor"], 2),
        (format!("team={}", w.team), vec!["Harbor"], 2),
        (format!("team={other}"), vec!["Ridge"], 2),
        (format!("team={other}&owner={}", w.ada), vec![], 1),
        ("q=ridge".into(), vec!["Ridge"], 1),
        ("q=TNG-1".into(), vec!["Harbor"], 2),
        ("q=RELAY".into(), vec!["Harbor"], 1),
        ("q=100%25".into(), vec!["Harbor"], 2),
        ("q=1%25edits".into(), vec![], 0),
        ("agent=nobody".into(), vec![], 0),
    ] {
        let v = w.board(&w.ada, &format!("?{query}")).await;
        let mut found: Vec<String> = ["working", "waiting", "idle", "closed"].iter().flat_map(|s| cards(&v, s)).map(|c| w.name(&c)).collect();
        found.sort();
        assert_eq!(found, who, "{query}");
        // The project itself was made by an agent that gave no name: it is in no count but its own.
        let named = |v: &Value| v["entries"].as_array().unwrap().iter().filter(|e| [&harbor, &ridge].iter().any(|a| e["agent_id"] == json!(a))).count();
        let (_, feed) = w.get(&w.ada, &format!("/api/agent-activity?{query}")).await;
        assert_eq!(named(&feed), entries, "{query}: {feed}");
        let (_, graph) = w.get(&w.ada, &format!("/api/agent-activity/graph?last=1h&{query}")).await;
        assert_eq!(graph["total"].as_u64().unwrap() as usize, feed["entries"].as_array().unwrap().len(), "{query}: {graph}");
    }
    w.later(2 * 60 * MINUTE);
    let count = |v: &(u16, Value)| v.1["entries"].as_array().unwrap().len();
    assert_eq!(count(&w.get(&w.ada, "/api/agent-activity?last=1h").await), 0);
    assert_eq!(count(&w.get(&w.ada, "/api/agent-activity?last=3h").await), 5);
    for bad in ["state=asleep", "last=soon", "runs=Codex", "from=yesterday"] {
        assert_eq!(w.get(&w.ada, &format!("/api/agent-board?{bad}")).await.0, 400, "{bad}");
        assert_eq!(w.get(&w.ada, &format!("/api/agent-activity?{bad}")).await.0, 400, "{bad}");
    }
    let (_, v) = w.get(&w.ada, "/api/agent-board/agents").await;
    let list = v["agents"].as_array().unwrap();
    assert!(list.len() == 3 && list[0]["seen_at"].as_str() >= list[1]["seen_at"].as_str(), "{v}");
    assert_eq!(list.iter().find(|a| a["who"] == json!(ridge)).unwrap()["state"], "waiting");
}

#[tokio::test]
async fn the_sync_socket_says_when_to_look_again() {
    let w = World::new();
    let agent = w.agent("Harbor").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = w.router.clone();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let token = w.store.create_token(&w.sam, "native").unwrap();
    let seq = w.store.with_conn(|c| c.query_row("SELECT MAX(seq) FROM ops", [], |r| r.get::<_, i64>(0))).unwrap();
    let open = |more: &'static str| tokio_tungstenite::connect_async(format!("ws://{addr}/api/sync?since={seq}&token={token}{more}"));
    let ((mut told, _), (mut plain, _)) = (open("&agents=true").await.unwrap(), open("").await.unwrap());
    async fn kind<S: StreamExt<Item = Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>> + Unpin>(ws: &mut S, wait: u64) -> Option<String> {
        let text = tokio::time::timeout(Duration::from_millis(wait), ws.next()).await.ok()??.ok()?;
        serde_json::from_str::<Value>(text.to_text().ok()?).ok()?["type"].as_str().map(str::to_string)
    }
    assert_eq!((kind(&mut told, 2000).await.as_deref(), kind(&mut plain, 2000).await.as_deref()), (Some("ready"), Some("ready")));
    // It is told once for a burst, and never what changed.
    for n in 0..5 {
        w.call("set_status", json!({"agent": agent, "text": format!("Step {n}")})).await;
    }
    assert_eq!(kind(&mut told, 1500).await.as_deref(), Some("agents"));
    assert_eq!(kind(&mut told, 3000).await.as_deref(), Some("agents"), "the rest of the burst");
    assert_eq!(kind(&mut told, 2500).await, None);
    assert_eq!(kind(&mut plain, 100).await, None, "older apps hear nothing new");
}

/// 500 agents and 50,000 things they did. Debug builds are several times slower than the server
/// people run, so the limits here are generous; the times are printed.
#[tokio::test]
async fn it_stays_quick_with_500_agents_and_50000_entries() {
    let w = World::new();
    let project = "p-rare";
    w.by_hand("projects", project, "create", json!({"name": "Rare one", "team_ids": [w.team]}));
    w.by_hand("issues", "seed", "create", json!({"team_id": w.team, "title": "Seed"}));
    w.store.with_conn(|c| {
        c.execute_batch(&format!(
            "BEGIN;
             CREATE TEMP TABLE n AS WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 49999) SELECT i FROM n;
             INSERT INTO agent_identities (id, owner_id, name, harness, provider, model, machine, color, introduced, created_at, updated_at)
               SELECT 'a' || i, CASE i % 2 WHEN 0 THEN '{ada}' ELSE '{sam}' END, 'Agent ' || i, CASE i % 3 WHEN 0 THEN 'Codex' ELSE 'Claude Code' END, NULL, 'Model ' || (i % 7), 'machine ' || (i % 20), '#112233', 1,
                 strftime('%Y-%m-%dT%H:%M:%fZ', {t0} / 1000.0, 'unixepoch'), strftime('%Y-%m-%dT%H:%M:%fZ', {t0} / 1000.0, 'unixepoch') FROM n WHERE i < 500;
             INSERT INTO agent_status (agent_id, text, issue_id, state, since_ms, seen_ms)
               SELECT 'a' || i, 'Doing thing ' || i, 'i' || i, CASE WHEN i % 5 = 0 THEN 'waiting' WHEN i % 7 = 0 THEN 'idle' ELSE 'working' END, {t0} - i * 60000, {t0} - (i % 50) * 20000 FROM n WHERE i < 450;",
            ada = w.ada, sam = w.sam, t0 = T0
        ))
        .unwrap();
        let copy = |table: &str, id: &str, set: &[(&str, &str)], count: i64| {
            let names: Vec<String> = c.prepare(&format!("SELECT name FROM pragma_table_info('{table}')")).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
            let values: Vec<String> = names.iter().map(|n| if n == "id" { id.to_string() } else { set.iter().find(|(k, _)| k == n).map_or(format!("s.{n}"), |(_, v)| v.to_string()) }).collect();
            c.execute(&format!("INSERT INTO {table} ({}) SELECT {} FROM n, (SELECT * FROM {table} LIMIT 1) s WHERE i < {count}", names.join(","), values.join(",")), []).unwrap();
        };
        copy("issues", "'i' || i", &[("title", "'Issue number ' || i"), ("number", "i + 100"), ("project_id", "CASE WHEN i % 1000 = 0 THEN 'p-rare' END")], 5000);
        c.execute(&format!("INSERT INTO comments (id, issue_id, user_id, body, created_at, updated_at) SELECT 'c' || i, 'i' || (i % 5000), '{}', 'Words about ' || i || ' ' || hex(zeroblob(120)), '2026', '2026' FROM n", w.ada), []).unwrap();
        c.execute(
            &format!(
                "INSERT INTO ops (entity, entity_id, kind, data, actor_id, client_id, created_at, scope, agent_id)
                 SELECT 'comments', 'c' || i, 'create', json_object('id', 'c' || i, 'issue_id', 'i' || (i % 5000), 'body', 'Words about ' || i || ' ' || hex(zeroblob(120))), '{ada}', 'mcp',
                   strftime('%Y-%m-%dT%H:%M:%fZ', ({T0} - (50000 - i) * 40000) / 1000.0, 'unixepoch'), (SELECT scope FROM ops WHERE entity = 'issues' LIMIT 1), 'a' || (i % 500) FROM n",
                ada = w.ada
            ),
            [],
        )
        .unwrap();
        c.execute_batch("DROP TABLE n; COMMIT; ANALYZE;").unwrap();
    });
    let v = w.board(&w.ada, "").await;
    let count = |s: &str| column(&v, s)["count"].as_u64().unwrap() as usize;
    assert_eq!(["working", "waiting", "idle", "closed"].iter().map(|s| count(s)).sum::<usize>(), 500);
    // Nothing that is working or waits is left out, whatever the number.
    assert_eq!((cards(&v, "working").len(), cards(&v, "waiting").len(), cards(&v, "idle").len()), (count("working"), count("waiting"), 25));
    assert!(count("working") > 50 && count("waiting") == 90, "{} {}", count("working"), count("waiting"));

    let codex = q(r#"["Codex",null,"Model 3"]"#);
    for (path, most) in [
        ("/api/agent-board".to_string(), 1500),
        ("/api/agent-board?idle=200&closed=200".to_string(), 1500),
        (format!("/api/agent-board?project={project}&q=thing"), 1000),
        ("/api/agent-board/agents".to_string(), 1000),
        ("/api/agent-activity".to_string(), 500),
        (format!("/api/agent-activity?runs={codex}"), 500),
        ("/api/agent-activity?agent=a77".to_string(), 500),
        (format!("/api/agent-activity?project={project}"), 1000),
        ("/api/agent-activity?q=about%2049".to_string(), 1500),
        ("/api/agent-activity?q=nothing%20like%20it".to_string(), 1500),
        ("/api/agent-activity?state=waiting&last=24h".to_string(), 1000),
        ("/api/agent-activity/graph?last=3h".to_string(), 1000),
        (format!("/api/agent-activity/graph?last=7d&project={project}"), 1000),
    ] {
        let started = Instant::now();
        let (status, v) = w.get(&w.ada, &path).await;
        let took = started.elapsed().as_millis();
        println!("{took:>5} ms  {path}  {}", v["entries"].as_array().map(|e| format!("{} entries", e.len())).unwrap_or_default());
        assert_eq!(status, 200, "{path}: {v}");
        assert!(took < most, "{path} took {took} ms");
    }
    // Rare ones are found among all, not only among the latest.
    let (_, v) = w.get(&w.ada, &format!("/api/agent-activity?project={project}&limit=200")).await;
    assert_eq!((v["entries"].as_array().unwrap().len(), v["next"].clone()), (50, Value::Null));
}
