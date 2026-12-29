//! Agents sign what they write (`agent_identity.rs`), over real HTTP: `/mcp`, `/graphql` and
//! the sync API.

use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::compat::{Config, create_personal_key};
use tangent_server::store::Mutation;
use tangent_server::{Store, agent_identity, auth, router_with, seed};

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

struct World {
    http: reqwest::Client,
    base: String,
    store: Arc<Store>,
    ada: String,
    sam: String,
    /// Personal API keys.
    ada_key: String,
    sam_key: String,
}

impl World {
    async fn new() -> World {
        let store = Store::open_memory().unwrap();
        let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#112233").unwrap();
        auth::set_role(&store, &ada, "owner").unwrap();
        let sam = store.create_user("Sam Lee", Some("sam@example.com"), "#445566").unwrap();
        seed::create_team(&store, &ada, "TNG", "Tangent", "#000000").unwrap();
        let ada_key = create_personal_key(&store, &ada, "agents").unwrap();
        let sam_key = create_personal_key(&store, &sam, "agents").unwrap();
        let store = Arc::new(store);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = router_with(store.clone(), Config::new(base.clone()));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        World { http: reqwest::Client::new(), base, store, ada, sam, ada_key, sam_key }
    }

    async fn post(&self, path: &str, key: &str, agent: Option<&str>, body: Value) -> (u16, Value) {
        let mut req = self.http.post(format!("{}{path}", self.base)).header("authorization", format!("Bearer {key}")).header("content-type", "application/json").header("accept", "application/json, text/event-stream").body(body.to_string());
        if let Some(a) = agent {
            req = req.header("tangent-agent", a);
        }
        let res = req.send().await.unwrap();
        let status = res.status().as_u16();
        (status, serde_json::from_str(&res.text().await.unwrap()).unwrap_or(Value::Null))
    }

    async fn call(&self, key: &str, name: &str, args: Value) -> Result<Value, String> {
        let (status, v) = self.post("/mcp", key, None, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}})).await;
        assert_eq!(status, 200, "{v}");
        let r = &v["result"];
        if r["isError"] == true { Err(r["content"][0]["text"].as_str().unwrap().to_string()) } else { Ok(r["structuredContent"].clone()) }
    }

    async fn introduce(&self, key: &str, session: &str, name: &str, more: Value) -> Result<String, String> {
        let mut args = json!({"session": session, "name": name});
        for (k, v) in more.as_object().unwrap() {
            args[k] = v.clone();
        }
        self.call(key, "introduce_yourself", args).await.map(|v| v["agent"].as_str().unwrap().to_string())
    }

    fn row(&self, table: &str, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, tangent_server::schema::entity(table).unwrap(), id)).unwrap().unwrap()
    }
}

#[tokio::test]
async fn two_agents_and_their_person_are_told_apart_on_one_issue() {
    let w = World::new().await;
    let harbor = w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({"model": "Claude Opus", "harness": "Claude Code", "machine": "studio", "about": "Fixing sync"})).await.unwrap();
    let ridge = w.introduce(&w.ada_key, "thread-bbbb-2222", "Ridge", json!({"harness": "Codex", "parent": harbor})).await.unwrap();
    assert_ne!(harbor, ridge);

    let made = w.call(&w.ada_key, "create_issue", json!({"team": "TNG", "title": "Sync stalls", "agent": harbor})).await.unwrap();
    assert!(made["note"].is_null(), "a named agent gets no reminder");
    let id = made["id"].as_str().unwrap().to_string();
    let comment = w.call(&w.ada_key, "add_comment", json!({"issue": "TNG-1", "body": "Seen here too.", "agent": ridge})).await.unwrap();
    w.store.mutate(&w.ada, Some("mac"), &[m("comments", "by-hand", "create", json!({"issue_id": id, "body": "I will look."}))]).unwrap();
    w.call(&w.ada_key, "update_issue", json!({"issue": "TNG-1", "priority": "high", "agent": ridge})).await.unwrap();

    let issue = w.call(&w.ada_key, "get_issue", json!({"issue": "TNG-1"})).await.unwrap();
    assert_eq!((issue["creator"]["kind"].clone(), issue["creator"]["name"].clone(), issue["creator"]["model"].clone()), (json!("agent"), json!("Harbor"), json!("Claude Opus")));
    assert_eq!(issue["creator"]["owner"]["email"], "ada@example.com");
    let by = |body: &str| issue["comments"].as_array().unwrap().iter().find(|c| c["body"] == body).unwrap()["author"].clone();
    let second = by("Seen here too.");
    assert_eq!((second["kind"].clone(), second["name"].clone(), second["started_by"]["name"].clone()), (json!("agent"), json!("Ridge"), json!("Harbor")));
    let hand = by("I will look.");
    assert_eq!((hand["kind"].clone(), hand["name"].clone(), hand["email"].clone()), (json!("person"), json!("Ada Admin"), json!("ada@example.com")));

    // What decides access is still the person.
    assert_eq!(w.row("issues", &id)["creator_id"], json!(w.ada));
    assert_eq!(w.row("comments", comment["id"].as_str().unwrap())["user_id"], json!(w.ada));

    // Another of the person's agents changing the issue at once is history of its own, not part
    // of creating it.
    let history = tangent_server::history::entries_of(&w.store, &id, &w.ada).unwrap();
    assert_eq!(history[0].agent_id.as_deref(), Some(harbor.as_str()));
    let change = history.iter().find(|e| e.field.as_deref() == Some("priority")).expect("its own entry");
    assert_eq!((change.actor_id.as_deref(), change.agent_id.as_deref()), (Some(w.ada.as_str()), Some(ridge.as_str())));
}

#[tokio::test]
async fn the_same_session_is_the_same_agent_and_details_stay() {
    let w = World::new().await;
    let first = w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({"model": "Claude Opus"})).await.unwrap();
    let again = w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor Light", json!({"about": "Fixing sync"})).await.unwrap();
    assert_eq!(first, again);
    let row = w.row("agent_identities", &first);
    assert_eq!((row["name"].clone(), row["model"].clone(), row["about"].clone(), row["owner_id"].clone()), (json!("Harbor Light"), json!("Claude Opus"), json!("Fixing sync"), json!(w.ada)));
    // The key it is found by leaves the server neither in the row nor in the sync data.
    let sent = serde_json::to_string(&w.store.bootstrap_for(&w.ada).unwrap()).unwrap() + &serde_json::to_string(&w.store.ops_for(0, 1000, &w.ada).unwrap()).unwrap();
    assert!(sent.contains("Harbor Light"));
    assert!(!sent.contains("thread-aaaa-1111") && !sent.contains("key_hash"));
    // The same session of another person is another agent.
    assert_ne!(w.introduce(&w.sam_key, "thread-aaaa-1111", "Quarry", json!({})).await.unwrap(), first);
}

#[tokio::test]
async fn nobody_signs_as_someone_elses_agent() {
    let w = World::new().await;
    let harbor = w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({})).await.unwrap();
    let args = json!({"team": "TNG", "title": "Forged", "agent": harbor});
    assert!(w.call(&w.sam_key, "create_issue", args).await.unwrap_err().contains("no agent of yours"));
    assert!(w.introduce(&w.sam_key, "thread-cccc-3333", "Quarry", json!({"parent": harbor})).await.unwrap_err().contains("parent"));
    let (status, _) = w.post("/mcp", &w.sam_key, Some(&harbor), json!({"jsonrpc": "2.0", "id": 1, "method": "ping"})).await;
    assert_eq!(status, 400);
    let (status, _) = w.post("/graphql", &w.sam_key, Some(&harbor), json!({"query": "{ viewer { id } }"})).await;
    assert_eq!(status, 400);
    let issues: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issues", [], |r| r.get(0))).unwrap();
    assert_eq!(issues, 0);

    // A sync client can neither sign as an agent nor write profiles.
    let team: String = w.store.with_conn(|c| c.query_row("SELECT id FROM teams", [], |r| r.get(0))).unwrap();
    let e = w.store.mutate_request(&w.ada, Some("mac"), &[m("issues", "i1", "create", json!({"team_id": team, "title": "x", "agent_id": harbor}))], Default::default()).unwrap_err();
    assert!(e.message.contains("read-only"), "{}", e.message);
    for (kind, data) in [("create", json!({"name": "x"})), ("update", json!({"name": "x"})), ("delete", json!({}))] {
        let e = w.store.mutate_request(&w.ada, Some("mac"), &[m("agent_identities", &harbor, kind, data)], Default::default()).unwrap_err();
        assert!(e.message.contains("introduce_yourself"), "{kind}: {}", e.message);
    }
}

#[tokio::test]
async fn names_that_mislead_are_refused() {
    let w = World::new().await;
    w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({})).await.unwrap();
    for name in ["Ada Admin", "sam  lee", "harbor", "The Harbor", "Tangent", "Unnamed agent", "Hаrbor", "a\u{200b}b", ""] {
        assert!(w.introduce(&w.sam_key, "thread-dddd-4444", name, json!({})).await.is_err(), "{name:?}");
    }
    let key = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
    assert!(w.introduce(&w.sam_key, "thread-dddd-4444", "Quarry", json!({"about": key})).await.unwrap_err().contains("key or password"));
    assert!(w.introduce(&w.sam_key, "short", "Quarry", json!({})).await.unwrap_err().contains("session"));
    let quarry = w.introduce(&w.sam_key, "thread-dddd-4444", "Quarry", json!({})).await.unwrap();
    let child = w.introduce(&w.sam_key, "thread-eeee-5555", "Flint", json!({"parent": quarry})).await.unwrap();
    assert!(w.introduce(&w.sam_key, "thread-dddd-4444", "Quarry", json!({"parent": child})).await.unwrap_err().contains("started"));
}

#[tokio::test]
async fn an_agent_that_gives_no_name_is_still_not_its_person() {
    let w = World::new().await;
    let made = w.call(&w.ada_key, "create_issue", json!({"team": "TNG", "title": "Quiet one"})).await.unwrap();
    assert!(made["note"].as_str().unwrap().contains("introduce_yourself"));
    assert_eq!((made["creator"]["kind"].clone(), made["creator"]["name"].clone()), (json!("agent"), json!("Unnamed agent")));
    w.call(&w.ada_key, "add_comment", json!({"issue": "TNG-1", "body": "And again."})).await.unwrap();
    let n: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM agent_identities", [], |r| r.get(0))).unwrap();
    assert_eq!(n, 1, "one stand-in per person");
    assert!(w.call(&w.ada_key, "list_teams", json!({})).await.unwrap()["note"].is_null());
}

#[tokio::test]
async fn every_tool_that_changes_something_takes_the_agent() {
    let w = World::new().await;
    let (_, v) = w.post("/mcp", &w.ada_key, None, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).await;
    let tools = v["result"]["tools"].as_array().unwrap();
    assert_eq!(tools[0]["name"], "introduce_yourself");
    let takes = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap()["inputSchema"]["properties"]["agent"].is_object();
    for name in ["create_issue", "update_issue", "add_comment", "update_comment", "delete_comment", "create_project", "update_project"] {
        assert!(takes(name), "{name}");
    }
    assert!(!takes("get_issue"));
    let (_, v) = w.post("/mcp", &w.ada_key, None, json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})).await;
    assert!(v["result"]["instructions"].as_str().unwrap().contains("introduce_yourself"));

    let harbor = w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({})).await.unwrap();
    let project = w.call(&w.ada_key, "create_project", json!({"name": "Sync v2", "teams": ["TNG"], "agent": harbor})).await.unwrap();
    let signed: Option<String> = w
        .store
        .with_conn(|c| c.query_row("SELECT agent_id FROM ops WHERE entity = 'projects' AND entity_id = ?1", [project["id"].as_str().unwrap_or_default()], |r| r.get(0)))
        .unwrap();
    assert_eq!(signed.as_deref(), Some(harbor.as_str()));
}

#[tokio::test]
async fn an_edit_by_another_hand_is_marked() {
    let w = World::new().await;
    let harbor = w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({})).await.unwrap();
    let ridge = w.introduce(&w.ada_key, "thread-bbbb-2222", "Ridge", json!({})).await.unwrap();
    w.call(&w.ada_key, "create_issue", json!({"team": "TNG", "title": "Edits", "agent": harbor})).await.unwrap();
    let id = w.call(&w.ada_key, "add_comment", json!({"issue": "TNG-1", "body": "one", "agent": harbor})).await.unwrap()["id"].as_str().unwrap().to_string();
    let edit = async |agent: &str, body: &str| {
        w.call(&w.ada_key, "update_comment", json!({"id": id, "body": body, "agent": agent})).await.unwrap();
        w.row("comments", &id)
    };
    assert!(edit(&harbor, "two").await["edited_by"].is_null(), "its own edit");
    let row = edit(&ridge, "three").await;
    assert_eq!((row["agent_id"].clone(), row["edited_by"].clone()), (json!(harbor), json!({"agent_id": ridge})));
    let list = w.call(&w.ada_key, "list_comments", json!({"issue": "TNG-1"})).await.unwrap();
    assert_eq!((list["comments"][0]["author"]["name"].clone(), list["comments"][0]["edited_by"]["name"].clone()), (json!("Harbor"), json!("Ridge")));
    w.store.mutate(&w.ada, Some("mac"), &[m("comments", &id, "update", json!({"body": "four"}))]).unwrap();
    assert_eq!(w.row("comments", &id)["edited_by"], json!({"agent_id": null}), "by the person");
}

#[tokio::test]
async fn an_agent_can_call_its_person_but_does_not_flood_them() {
    let w = World::new().await;
    let harbor = w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({})).await.unwrap();
    w.call(&w.ada_key, "create_issue", json!({"team": "TNG", "title": "Decide", "agent": harbor, "assignee": "me"})).await.unwrap();
    w.call(&w.ada_key, "add_comment", json!({"issue": "TNG-1", "body": "Working on it.", "agent": harbor})).await.unwrap();
    let inbox = || -> Vec<(String, Option<String>)> {
        w.store
            .with_conn(|c| c.prepare("SELECT kind, agent_id FROM notifications WHERE user_id = ?1")?.query_map([&w.ada], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>())
            .unwrap()
    };
    assert_eq!(inbox(), vec![]);
    let body = format!("[@Ada Admin](tangent://user/{}) which one?", w.ada);
    w.call(&w.ada_key, "add_comment", json!({"issue": "TNG-1", "body": body, "agent": harbor})).await.unwrap();
    assert_eq!(inbox(), vec![("mention".to_string(), Some(harbor))]);
    // Naming yourself by hand stays quiet, as before.
    let issue: String = w.store.with_conn(|c| c.query_row("SELECT id FROM issues", [], |r| r.get(0))).unwrap();
    w.store.mutate(&w.ada, Some("mac"), &[m("comments", "self", "create", json!({"issue_id": issue, "body": body}))]).unwrap();
    assert_eq!(inbox().len(), 1);
}

#[tokio::test]
async fn graphql_writes_are_signed_by_the_header() {
    let w = World::new().await;
    let harbor = w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({})).await.unwrap();
    w.call(&w.ada_key, "create_issue", json!({"team": "TNG", "title": "Over GraphQL", "agent": harbor})).await.unwrap();
    let issue: String = w.store.with_conn(|c| c.query_row("SELECT id FROM issues", [], |r| r.get(0))).unwrap();
    let add = json!({"query": "mutation($i: CommentCreateInput!) { commentCreate(input: $i) { comment { id user { name } botActor { type name userDisplayName } } } }",
        "variables": {"i": {"issueId": issue, "body": "Signed."}}});
    let (status, v) = w.post("/graphql", &w.ada_key, Some(&harbor), add.clone()).await;
    assert_eq!(status, 200, "{v}");
    let c = &v["data"]["commentCreate"]["comment"];
    assert_eq!(c["botActor"], json!({"type": "agent", "name": "Harbor", "userDisplayName": "Ada Admin"}), "{v}");
    assert_eq!(w.row("comments", c["id"].as_str().unwrap())["agent_id"], json!(harbor));
    // Without the header it is the key's person, as it always was.
    let (_, v) = w.post("/graphql", &w.ada_key, None, add).await;
    assert!(v["data"]["commentCreate"]["comment"]["botActor"].is_null(), "{v}");
}

#[tokio::test]
async fn earlier_posts_can_be_marked_without_guessing_names() {
    let w = World::new().await;
    let team: String = w.store.with_conn(|c| c.query_row("SELECT id FROM teams", [], |r| r.get(0))).unwrap();
    w.store.mutate(&w.ada, Some("linear-api"), &[m("issues", "old", "create", json!({"team_id": team, "title": "Old"}))]).unwrap();
    w.store.mutate(&w.ada, Some("linear-api"), &[m("comments", "old-c", "create", json!({"issue_id": "old", "body": "Old"}))]).unwrap();
    w.store.mutate(&w.ada, Some("mac"), &[m("comments", "hand", "create", json!({"issue_id": "old", "body": "Mine"}))]).unwrap();
    w.store.mutate(&w.sam, Some("linear-api"), &[m("comments", "sams", "create", json!({"issue_id": "old", "body": "Sam's script"}))]).unwrap();
    assert_eq!(agent_identity::mark_earlier(&w.store, &w.ada, &["mcp", "linear-api"]).unwrap(), 2);
    let agent = w.row("issues", "old")["agent_id"].clone();
    assert_eq!(w.row("agent_identities", agent.as_str().unwrap())["name"], "Unnamed agent");
    assert_eq!(w.row("comments", "old-c")["agent_id"], agent);
    assert!(w.row("comments", "hand")["agent_id"].is_null() && w.row("comments", "sams")["agent_id"].is_null());
    let history = tangent_server::history::entries_of(&w.store, "old", &w.ada).unwrap();
    assert_eq!(json!(history[0].agent_id), agent);
    assert_eq!(agent_identity::mark_earlier(&w.store, &w.ada, &["mcp", "linear-api"]).unwrap(), 0, "a second run changes nothing");
}

#[tokio::test]
async fn guests_do_not_read_what_agents_say_about_themselves() {
    let w = World::new().await;
    auth::set_role(&w.store, &w.sam, "guest").unwrap();
    let team: String = w.store.with_conn(|c| c.query_row("SELECT id FROM teams", [], |r| r.get(0))).unwrap();
    w.store.mutate(&w.ada, None, &[m("team_members", "tm", "create", json!({"team_id": team, "user_id": w.sam}))]).unwrap();
    let harbor = w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({"about": "Private plan"})).await.unwrap();
    w.call(&w.ada_key, "create_issue", json!({"team": "TNG", "title": "Shared", "agent": harbor})).await.unwrap();
    let seen = w.call(&w.sam_key, "get_issue", json!({"issue": "TNG-1"})).await.unwrap();
    assert_eq!((seen["creator"]["kind"].clone(), seen["creator"]["name"].clone(), seen["creator"]["id"].clone()), (json!("agent"), json!("An agent"), Value::Null));
    let sent = serde_json::to_string(&w.store.bootstrap_for(&w.sam).unwrap()).unwrap() + &serde_json::to_string(&w.store.ops_for(0, 1000, &w.sam).unwrap()).unwrap();
    assert!(!sent.contains("Harbor") && !sent.contains("Private plan"));
}

#[tokio::test]
async fn a_persons_latest_agents_have_different_colors() {
    let w = World::new().await;
    let mut colors = std::collections::HashSet::new();
    for name in ["Harbor", "Ridge", "Buoy", "Cedar", "Flint", "Heron", "Lark", "Moss", "Fern", "Wren"] {
        let id = w.introduce(&w.ada_key, &format!("thread-color-{name}"), name, json!({})).await.unwrap();
        colors.insert(w.row("agent_identities", &id)["color"].as_str().unwrap().to_string());
    }
    assert_eq!(colors.len(), 10);
}

#[tokio::test]
async fn an_agent_designs_its_own_avatar() {
    let w = World::new().await;
    let made = w
        .call(&w.ada_key, "introduce_yourself", json!({"session": "thread-aaaa-1111", "name": "Harbor", "color": "#69d2e7", "avatar": {"eyes": "wink", "mouth": "laugh", "background": "#0a5b83", "tilt": -8, "look": "up-right", "eye_spacing": "wide"}}))
        .await
        .unwrap();
    let chosen = json!({"eyes": "wink", "mouth": "laugh", "background": "#0A5B83", "tilt": -8, "look": "up-right", "eye_spacing": "wide"});
    assert_eq!((made["color"].clone(), made["avatar"].clone()), (json!("#69D2E7"), chosen.clone()));
    let id = made["agent"].as_str().unwrap().to_string();
    let row = || w.row("agent_identities", &id);
    let ops = || -> i64 { w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ops WHERE entity = 'agent_identities'", [], |r| r.get(0))).unwrap() };
    let change = async |more: Value| w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", more).await;

    // Saying the same again changes nothing, and neither does leaving the look out.
    let before = ops();
    change(json!({"avatar": {"tilt": -8, "eyes": "wink"}})).await.unwrap();
    change(json!({})).await.unwrap();
    assert_eq!((ops(), row()["avatar"].clone()), (before, chosen));
    // One part changes alone.
    change(json!({"avatar": {"eyes": "hearts"}})).await.unwrap();
    assert_eq!((ops(), row()["avatar"]["eyes"].clone(), row()["avatar"]["mouth"].clone()), (before + 1, json!("hearts"), json!("laugh")));
    // A color that would hide it gets a background it shows on; asking for one that hides it is refused.
    change(json!({"color": "#0A5B80"})).await.unwrap();
    assert_ne!(row()["avatar"]["background"], "#0A5B83");
    assert!(change(json!({"avatar": {"background": "#0A5B83"}})).await.unwrap_err().contains("too close"));
    // What isn't offered is refused with what is, and nothing is saved.
    let saved = row();
    for (avatar, says) in [
        (json!({"eyes": "laser"}), "round, tall"),
        (json!({"mouth": 3}), "smile, grin"),
        (json!({"tilt": 90}), "-20 to 20"),
        (json!({"background": "blue"}), "#69D2E7"),
        (json!({"hat": "top"}), "no hat"),
        (json!("cute"), "object"),
    ] {
        let e = change(json!({"about": "Not saved", "avatar": avatar})).await.unwrap_err();
        assert!(e.contains(says), "{e}");
    }
    assert_eq!(row(), saved);
    // Starting over gives the automatic look, always the same one.
    change(json!({"avatar": null})).await.unwrap();
    let auto = row()["avatar"].clone();
    change(json!({"avatar": {"eyes": "hearts"}})).await.unwrap();
    change(json!({"avatar": {"eyes": null}})).await.unwrap();
    assert_eq!(row()["avatar"], auto);
    assert!(auto["mouth"].is_string() && auto["tilt"].is_i64() && auto["eyes"] != "hearts");
}

#[tokio::test]
async fn what_an_agent_runs_on_follows_its_model() {
    let w = World::new().await;
    let id = w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({"model": "Claude Opus 5.6", "provider": "Anthropic", "effort": "high"})).await.unwrap();
    let runs = || {
        let r = w.row("agent_identities", &id);
        (r["model"].clone(), r["provider"].clone(), r["effort"].clone())
    };
    assert_eq!(runs(), (json!("Claude Opus 5.6"), json!("Anthropic"), json!("high")));
    w.call(&w.ada_key, "create_issue", json!({"team": "TNG", "title": "Signed", "agent": id})).await.unwrap();
    let creator = w.call(&w.ada_key, "get_issue", json!({"issue": "TNG-1"})).await.unwrap()["creator"].clone();
    assert_eq!((creator["provider"].clone(), creator["effort"].clone()), (json!("Anthropic"), json!("high")));
    // Saying the same model again, or only another level, keeps the rest.
    w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({"model": "Claude Opus 5.6"})).await.unwrap();
    assert_eq!(runs(), (json!("Claude Opus 5.6"), json!("Anthropic"), json!("high")));
    w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({"effort": "max"})).await.unwrap();
    assert_eq!(runs(), (json!("Claude Opus 5.6"), json!("Anthropic"), json!("max")));
    // Another model has its own provider and level.
    w.introduce(&w.ada_key, "thread-aaaa-1111", "Harbor", json!({"model": "GPT-6"})).await.unwrap();
    assert_eq!(runs(), (json!("GPT-6"), Value::Null, Value::Null));
}

#[test]
fn a_database_from_before_reasoning_levels_opens() {
    let dir = std::env::temp_dir().join(format!("agent-levels-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db").to_str().unwrap().to_string();
    let store = Store::open(&path).unwrap();
    store.with_conn(|c| c.execute_batch("ALTER TABLE agent_identities DROP COLUMN provider; ALTER TABLE agent_identities DROP COLUMN effort;")).unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    let n: i64 = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM pragma_table_info('agent_identities') WHERE name IN ('provider', 'effort')", [], |r| r.get(0))).unwrap();
    assert_eq!(n, 2);
    drop(store);
    std::fs::remove_dir_all(dir).unwrap();
}
