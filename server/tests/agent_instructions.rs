//! AGENTS.md of projects and initiatives, agent members, and what is on by default
//! (`agent_instructions.rs`, `initiatives.rs`, `cycles.rs`), over real HTTP.

use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::agent_instructions::{KEPT, MAX_CHARS};
use tangent_server::compat::{Config, create_personal_key};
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
    team: String,
    key: String,
}

impl World {
    async fn new() -> World {
        let store = Store::open_memory().unwrap();
        let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#112233").unwrap();
        auth::set_role(&store, &ada, "owner").unwrap();
        let (team, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000000").unwrap();
        let key = create_personal_key(&store, &ada, "agents").unwrap();
        store
            .mutate(&ada, None, &[
                m("initiatives", "top", "create", json!({"name": "Year", "agent_instructions": "Write in plain words."})),
                m("initiatives", "sub", "create", json!({"name": "Quarter", "parent_id": "top", "agent_instructions": "Ship weekly."})),
                m("projects", "p1", "create", json!({"name": "Apollo", "team_ids": [team], "agent_instructions": "# Rules\nRun the tests.\n"})),
                m("initiative_projects", "ip", "create", json!({"initiative_id": "sub", "project_id": "p1"})),
                m("projects", "bare", "create", json!({"name": "Bare", "team_ids": [team]})),
                m("issues", "i1", "create", json!({"team_id": team, "title": "Fix it", "project_id": "p1"})),
                m("issues", "i2", "create", json!({"team_id": team, "title": "Loose"})),
            ])
            .unwrap();
        let store = Arc::new(store);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = router_with(store.clone(), Config::new(base.clone()));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        World { http: reqwest::Client::new(), base, store, ada, team, key }
    }

    async fn call(&self, key: &str, name: &str, args: Value) -> Result<Value, String> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
        let res = self.http.post(format!("{}/mcp", self.base)).header("authorization", format!("Bearer {key}")).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
        let v: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        let r = &v["result"];
        if r["isError"] == true { Err(r["content"][0]["text"].as_str().unwrap().to_string()) } else { Ok(r["structuredContent"].clone()) }
    }

    async fn agent(&self, name: &str) -> String {
        let v = self.call(&self.key, "introduce_yourself", json!({"session": format!("session-of-{name}"), "name": name})).await.unwrap();
        v["agent"].as_str().unwrap().to_string()
    }

    fn row(&self, table: &str, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, tangent_server::schema::entity(table).unwrap(), id)).unwrap().unwrap()
    }

    fn write(&self, entity: &str, id: &str, data: Value) -> Result<(), String> {
        self.store.mutate(&self.ada, None, &[m(entity, id, "update", data)]).map(|_| ()).map_err(|e| e.message)
    }
}

fn texts(v: &Value) -> Vec<&str> {
    v["documents"].as_array().unwrap().iter().map(|d| d["text"].as_str().unwrap()).collect()
}

const ALL: [&str; 3] = ["Write in plain words.", "Ship weekly.", "# Rules\nRun the tests."];

#[tokio::test]
async fn whoever_reads_or_takes_an_issue_gets_the_instructions_outermost_first() {
    let w = World::new().await;
    for (tool, args) in [("get_issue", json!({"issue": "TNG-1"})), ("get_project", json!({"project": "Apollo"})), ("update_issue", json!({"issue": "TNG-1", "assignee": "me"}))] {
        let v = w.call(&w.key, tool, args).await.unwrap();
        assert_eq!(texts(&v["agent_instructions"]), ALL, "{tool}");
        assert_eq!(v["agent_instructions"]["documents"][2]["changed_by"], "Ada Admin");
    }
    // A change that takes nothing doesn't repeat them, and nothing is said where nobody wrote any.
    assert!(w.call(&w.key, "update_issue", json!({"issue": "TNG-1", "priority": 2})).await.unwrap()["agent_instructions"].is_null());
    assert!(w.call(&w.key, "get_issue", json!({"issue": "TNG-2"})).await.unwrap()["agent_instructions"].is_null());
    assert!(w.call(&w.key, "get_project", json!({"project": "Bare"})).await.unwrap()["agent_instructions"].is_null());

    for args in [json!({"issue": "TNG-1"}), json!({"project": "P-TNG-1"}), json!({"project": "Apollo"})] {
        assert_eq!(texts(&w.call(&w.key, "get_agent_instructions", args).await.unwrap()), ALL);
    }
    assert_eq!(texts(&w.call(&w.key, "get_agent_instructions", json!({"initiative": "Quarter"})).await.unwrap()), ALL[..2]);
    assert!(texts(&w.call(&w.key, "get_agent_instructions", json!({"project": "Bare"})).await.unwrap()).is_empty());
    assert!(w.call(&w.key, "get_agent_instructions", json!({})).await.unwrap_err().contains("pass one of"));
    // An archived initiative no longer has a say.
    w.write("initiatives", "sub", json!({"archived_at": "2027-01-01T00:00:00.000Z"})).unwrap();
    assert_eq!(texts(&w.call(&w.key, "get_agent_instructions", json!({"issue": "TNG-1"})).await.unwrap()), ALL[2..]);
}

#[tokio::test]
async fn a_reader_gets_only_what_it_may_see() {
    let w = World::new().await;
    let gus = w.store.create_user("Gus Guest", Some("gus@example.com"), "#445566").unwrap();
    auth::set_role(&w.store, &gus, "guest").unwrap();
    w.store.mutate(&w.ada, None, &[m("team_members", "tm", "create", json!({"team_id": w.team, "user_id": gus}))]).unwrap();
    let key = create_personal_key(&w.store, &gus, "k").unwrap();
    // Guests never see initiatives, so not their text either.
    assert_eq!(texts(&w.call(&key, "get_agent_instructions", json!({"project": "Apollo"})).await.unwrap()), ALL[2..]);
    assert!(w.call(&key, "get_agent_instructions", json!({"initiative": "Year"})).await.is_err());

    let (secret, _) = seed::create_team(&w.store, &w.ada, "SEC", "Secret", "#000").unwrap();
    w.store.mutate(&w.ada, None, &[m("teams", &secret, "update", json!({"private": true})), m("projects", "hush", "create", json!({"name": "Hush", "team_ids": [secret], "agent_instructions": "Quiet."}))]).unwrap();
    assert!(w.call(&key, "get_agent_instructions", json!({"project": "hush"})).await.is_err());
    assert!(w.call(&key, "join_project", json!({"project": "hush"})).await.is_err());
}

#[tokio::test]
async fn the_text_is_limited_keeps_no_keys_and_has_versions() {
    let w = World::new().await;
    let long = "é".repeat(MAX_CHARS);
    w.write("projects", "p1", json!({"agent_instructions": long})).unwrap();
    assert!(w.write("projects", "p1", json!({"agent_instructions": format!("{long}é")})).unwrap_err().contains("at most"));
    assert!(w.write("initiatives", "top", json!({"agent_instructions": format!("{long}é")})).unwrap_err().contains("at most"));
    assert!(w.write("projects", "p1", json!({"agent_instructions": format!("Use sk-ant-{}", "a1".repeat(15))})).unwrap_err().contains("key or password"));

    let read = |path: &str| w.http.get(format!("{}{path}", w.base)).header("authorization", format!("Bearer {}", w.store.create_token(&w.ada, "t").unwrap()));
    let v: Value = serde_json::from_str(&read("/api/projects/p1/instructions").send().await.unwrap().text().await.unwrap()).unwrap();
    let list = v["versions"].as_array().unwrap();
    assert_eq!((list.len(), list[1]["body"].as_str(), list[1]["user_id"].as_str()), (2, Some(ALL[2]), Some(w.ada.as_str())));
    // Saving the same text again, or another field, makes no version. Only the last ones stay.
    w.write("projects", "p1", json!({"agent_instructions": long, "priority": 1})).unwrap();
    for n in 0..KEPT + 5 {
        w.write("initiatives", "top", json!({"agent_instructions": format!("v{n}")})).unwrap();
    }
    let count = |place: &str| -> i64 { w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM agent_instruction_versions WHERE place_id = ?1", [place], |r| r.get(0))).unwrap() };
    assert_eq!((count("p1"), count("top")), (2, KEPT));
    assert_eq!(read("/api/projects/nope/instructions").send().await.unwrap().status(), 404);
    // The line under the name.
    w.write("projects", "p1", json!({"summary": " One\nline "})).unwrap();
    assert_eq!(w.row("projects", "p1")["summary"], "One line");
    assert!(w.write("initiatives", "top", json!({"summary": "x".repeat(256)})).is_err());
    // Clearing it is allowed.
    w.write("projects", "p1", json!({"agent_instructions": null})).unwrap();
    assert_eq!(w.row("projects", "p1")["agent_instructions"], "");
}

#[tokio::test]
async fn agents_join_and_leave_apart_from_people() {
    let w = World::new().await;
    assert!(w.call(&w.key, "join_project", json!({"project": "Apollo"})).await.unwrap_err().contains("introduce_yourself"));
    let names: Vec<String> = (0..12).map(|n| format!("Harbor {}", ["One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine", "Ten", "Eleven", "Twelve"][n])).collect();
    let mut agents = vec![];
    for n in &names {
        agents.push(w.agent(n).await);
    }
    // Many at once: nobody is lost.
    let joined = futures_util::future::join_all(agents.iter().map(|a| w.call(&w.key, "join_project", json!({"project": "Apollo", "agent": a})))).await;
    assert!(joined.iter().all(|v| texts(&v.as_ref().unwrap()["agent_instructions"]) == ALL));
    assert_eq!(w.row("projects", "p1")["agent_ids"].as_array().unwrap().len(), 12);
    assert_eq!(w.row("projects", "p1")["member_ids"], json!([]));
    w.call(&w.key, "join_project", json!({"project": "Apollo", "agent": agents[0]})).await.unwrap();
    w.call(&w.key, "join_project", json!({"project": "Apollo", "leave": true, "agent": agents[1]})).await.unwrap();
    assert_eq!(w.row("projects", "p1")["agent_ids"].as_array().unwrap().len(), 11);
    let v = w.call(&w.key, "join_project", json!({"initiative": "I-1", "agent": agents[0]})).await.unwrap();
    assert_eq!((v["initiative"].as_str(), v["member"].as_bool()), (Some("Year"), Some(true)));
    assert_eq!(w.row("initiatives", "top")["agent_ids"], json!([agents[0]]));

    w.write("projects", "p1", json!({"member_ids": [w.ada]})).unwrap();
    w.write("initiatives", "top", json!({"member_ids": [w.ada, w.ada]})).unwrap();
    assert_eq!(w.row("initiatives", "top")["member_ids"], json!([w.ada]));
    let p = w.call(&w.key, "get_project", json!({"project": "Apollo"})).await.unwrap();
    assert_eq!((p["people"].clone(), p["agents"].as_array().unwrap().len()), (json!(["Ada Admin"]), 11));
    // The lists never mix.
    assert!(w.write("projects", "p1", json!({"agent_ids": [w.ada]})).unwrap_err().contains("does not exist"));
    assert!(w.write("projects", "p1", json!({"member_ids": [agents[0]]})).is_err());
    assert!(w.write("initiatives", "top", json!({"member_ids": [agents[0]]})).unwrap_err().contains("agent_ids"));
}

#[tokio::test]
async fn initiatives_are_on_until_someone_turns_them_off() {
    let w = World::new().await;
    let enabled = || w.store.with_conn(tangent_server::initiatives::settings).unwrap().enabled;
    assert!(enabled());
    w.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: false, updates_by_anyone: false })).unwrap();
    assert!(!enabled());
}

#[test]
fn a_team_that_never_had_cycles_did_not_turn_them_off() {
    let dir = std::env::temp_dir().join(format!("cycles-off-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db").to_str().unwrap().to_string();
    let store = Store::open(&path).unwrap();
    let ada = store.create_user("Ada", Some("ada@example.com"), "#112233").unwrap();
    auth::set_role(&store, &ada, "owner").unwrap();
    let team = |key: &str| seed::create_team(&store, &ada, key, key, "#000000").unwrap().0;
    let (never, stopped, running, hidden) = (team("NEV"), team("STO"), team("RUN"), team("HID"));
    let set = |t: &str, on: bool| store.mutate(&ada, None, &[m("teams", t, "update", json!({"cycles_enabled": on}))]).unwrap();
    set(&stopped, true);
    set(&stopped, false);
    set(&running, true);
    // The start prompt's "Hide cycles" says it outright.
    set(&hidden, false);
    // A sub-team goes along with its parent.
    let (above, below) = (team("ABV"), team("BLW"));
    store.mutate(&ada, None, &[m("teams", &below, "update", json!({"parent_team_id": above}))]).unwrap();
    let off = |store: &Store, t: &str| store.with_conn(|c| tangent_server::store::read_row(c, tangent_server::schema::entity("teams").unwrap(), t)).unwrap().unwrap()["cycles_off"].clone();
    assert_eq!([&never, &stopped, &running, &hidden].map(|t| off(&store, t)), [json!(false), json!(true), json!(false), json!(true)]);
    assert_eq!(off(&store, &below), json!(false));
    set(&above, true);
    set(&above, false);
    assert_eq!(off(&store, &below), json!(true));
    // A database from before the column finds out from what happened.
    store.with_conn(|c| c.execute_batch("ALTER TABLE teams DROP COLUMN cycles_off")).unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!([&never, &stopped, &running].map(|t| off(&store, t)), [json!(false), json!(true), json!(false)]);
    set_on(&store, &ada, &stopped);
    assert_eq!(off(&store, &stopped), json!(false));
    drop(store);
    std::fs::remove_dir_all(dir).unwrap();
}

fn set_on(store: &Store, user: &str, team: &str) {
    store.mutate(user, None, &[m("teams", team, "update", json!({"cycles_enabled": true}))]).unwrap();
}
