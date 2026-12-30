//! Agents create, change, join and leave teams, and write their documents, over `/mcp`
//! (`agent_teams.rs`, `mcp_teams.rs`, `mcp_documents.rs`).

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

    /// The people in a team.
    fn people(&self, team: &str) -> Vec<String> {
        self.store
            .with_conn(|c| c.prepare("SELECT user_id FROM team_members WHERE team_id = ?1 ORDER BY user_id")?.query_map([team], |r| r.get(0))?.collect::<rusqlite::Result<_>>())
            .unwrap()
    }

    /// Whether what syncs to `user` now holds agents' team memberships, and the ops they got.
    fn synced(&self, user: &str) -> (usize, usize) {
        let all = self.store.bootstrap_for(user).unwrap();
        let ops = self.store.ops_for(0, 1000, user).unwrap();
        (all["entities"]["agent_teams"].as_array().map_or(0, Vec::len), ops.iter().filter(|o| o.entity == "agent_teams").count())
    }
}

#[tokio::test]
async fn an_agent_makes_a_team_with_its_own_look_and_changes_it() {
    let w = World::new().await;
    let harbor = w.agent(&w.ada_key, "Harbor").await;
    let made = w
        .call(&w.ada_key, "create_team", json!({"name": "Sync reliability", "description": "Keeps every device in step.", "color": "#0e7c66", "icon": "refresh-cw", "role": "Hunts lost writes", "agent": harbor}))
        .await
        .unwrap();
    assert_eq!((made["key"].clone(), made["color"].clone(), made["icon"].clone(), made["description"].clone()), (json!("SR"), json!("#0E7C66"), json!("refresh-cw"), json!("Keeps every device in step.")));
    assert_eq!((made["agents"][0]["name"].clone(), made["agents"][0]["role"].clone(), made["agents"][0]["owner"].clone()), (json!("Harbor"), json!("Hunts lost writes"), json!("Ada Admin")));
    // The person owns it like a team they made themselves, and it works like one.
    assert_eq!((made["people"][0]["name"].clone(), made["people"][0]["role"].clone()), (json!("Ada Admin"), json!("owner")));
    let issue = w.call(&w.ada_key, "create_issue", json!({"team": "SR", "title": "Lost write", "agent": harbor})).await.unwrap();
    assert_eq!(issue["identifier"], "SR-1");
    w.call(&w.ada_key, "create_project", json!({"name": "No lost writes", "teams": ["SR"], "agent": harbor})).await.unwrap();

    let changed = w.call(&w.ada_key, "update_team", json!({"team": "SR", "name": "Sync", "key": "sync", "icon": "zap", "description": null, "agent": harbor})).await.unwrap();
    assert_eq!((changed["name"].clone(), changed["key"].clone(), changed["icon"].clone(), changed["description"].clone(), changed["color"].clone()), (json!("Sync"), json!("SYNC"), json!("zap"), Value::Null, json!("#0E7C66")));
    assert_eq!((changed["projects"][0]["name"].clone(), changed["open_issues"].clone()), (json!("No lost writes"), json!(1)));
    assert_eq!(w.call(&w.ada_key, "get_issue", json!({"issue": "SR-1"})).await.unwrap()["identifier"], "SYNC-1", "the old identifier still works");

    let list = w.call(&w.ada_key, "list_teams", json!({})).await.unwrap();
    let of = |key: &str| list["items"].as_array().unwrap().iter().find(|t| t["key"] == key).unwrap().clone();
    assert_eq!((of("SYNC")["agents"].clone(), of("TNG")["agents"].clone(), of("SYNC")["icon"].clone()), (json!(1), json!(0), json!("zap")));
    // It finds its teams again after a restart.
    let again = w.call(&w.ada_key, "introduce_yourself", json!({"session": "session-of-Harbor", "name": "Harbor"})).await.unwrap();
    assert_eq!(again["teams"], json!([{"key": "SYNC", "name": "Sync", "role": "Hunts lost writes"}]));
}

#[tokio::test]
async fn what_a_team_can_be_called_and_look_like_is_checked() {
    let w = World::new().await;
    let harbor = w.agent(&w.ada_key, "Harbor").await;
    let no = async |more: Value| {
        let mut args = json!({"name": "Design", "description": "How it looks.", "agent": harbor});
        for (k, v) in more.as_object().unwrap() {
            args[k] = v.clone();
        }
        w.call(&w.ada_key, "create_team", args).await.unwrap_err()
    };
    assert!(no(json!({"icon": "rocketship"})).await.contains("icon must be one of"));
    assert!(no(json!({"icon": "🚀"})).await.contains("icon must be one of"));
    assert!(no(json!({"color": "teal"})).await.contains("color must look like"));
    assert!(no(json!({"key": "1AB"})).await.contains("starting with a letter"));
    assert!(no(json!({"key": "tng"})).await.contains("already used"));
    assert!(no(json!({"name": " "})).await.contains("name"));
    assert!(no(json!({"description": null})).await.contains("description is required"));
    assert!(no(json!({"description": "x".repeat(501)})).await.contains("at most 500"));
    assert!(no(json!({"description": format!("use ghp_{}", "a1B2".repeat(9))})).await.contains("key or password"));
    assert_eq!(w.call(&w.ada_key, "list_teams", json!({})).await.unwrap()["items"].as_array().unwrap().len(), 1, "nothing was made");

    // A free key and a color no team has yet.
    let mut looks = vec![];
    for name in ["Triage now", "Tidy notes", "Überblick", "42"] {
        let t = w.call(&w.ada_key, "create_team", json!({"name": name, "description": "One of many.", "agent": harbor})).await.unwrap();
        looks.push((t["key"].as_str().unwrap().to_string(), t["color"].as_str().unwrap().to_string()));
    }
    assert_eq!(looks.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["TN", "TN2", "BERB", "TEAM"]);
    let mut colors: Vec<_> = looks.iter().map(|l| &l.1).collect();
    colors.sort();
    colors.dedup();
    assert_eq!(colors.len(), 4);
}

#[tokio::test]
async fn two_agents_with_the_same_idea_end_up_in_one_team() {
    let w = World::new().await;
    let (harbor, ridge) = (w.agent(&w.ada_key, "Harbor").await, w.agent(&w.sam_key, "Ridge").await);
    let make = |key: String, agent: String| {
        let w = &w;
        async move { w.call(&key, "create_team", json!({"name": "Release checks", "description": "Every release is tried first.", "agent": agent})).await }
    };
    let (a, b) = tokio::join!(make(w.ada_key.clone(), harbor.clone()), make(w.sam_key.clone(), ridge.clone()));
    assert_ne!(a.is_ok(), b.is_ok(), "one makes it, the other hears of it");
    let why = a.as_ref().err().or(b.as_ref().err()).unwrap();
    assert!(why.contains("already a team called Release checks (RC)") && why.contains("join_team"), "{why}");
    let (key, late) = if a.is_ok() { (&w.sam_key, &ridge) } else { (&w.ada_key, &harbor) };
    let joined = w.call(key, "join_team", json!({"team": "RC", "role": "Tries it on iPhone", "agent": late})).await.unwrap();
    assert_eq!(joined["agents"].as_array().unwrap().len(), 2);
    // Renaming a team to another's name is refused as well.
    assert!(w.call(key, "join_team", json!({"team": "TNG", "agent": late})).await.is_ok());
    assert!(w.call(key, "update_team", json!({"team": "TNG", "name": "release CHECKS", "agent": late})).await.unwrap_err().contains("already a team"));
}

#[tokio::test]
async fn joining_and_leaving_never_touch_the_persons_own_teams() {
    let w = World::new().await;
    let harbor = w.agent(&w.ada_key, "Harbor").await;
    assert_eq!(w.people(&w.tng), std::slice::from_ref(&w.ada));
    // The person leaves the team, so it leaves their sidebar. Their agent joining doesn't bring it back.
    let row: String = w.store.with_conn(|c| c.query_row("SELECT id FROM team_members", [], |r| r.get(0))).unwrap();
    w.by_hand(&w.ada, "team_members", &row, "delete", json!({})).unwrap();
    let t = w.call(&w.ada_key, "join_team", json!({"team": "Tangent", "role": "Fixes sync", "agent": harbor})).await.unwrap();
    assert_eq!((t["people"].clone(), t["agents"][0]["role"].clone()), (json!([]), json!("Fixes sync")));
    assert!(w.people(&w.tng).is_empty());

    // Again without a role keeps it; with one changes it; there is one membership.
    let role = async |args: Value| w.call(&w.ada_key, "join_team", args).await.unwrap()["agents"].clone();
    assert_eq!(role(json!({"team": "TNG", "agent": harbor})).await[0]["role"], "Fixes sync");
    let changed = role(json!({"team": "TNG", "role": "Reviews sync", "agent": harbor})).await;
    assert_eq!((changed[0]["role"].clone(), changed.as_array().unwrap().len()), (json!("Reviews sync"), 1));
    assert!(role(json!({"team": "TNG", "role": null, "agent": harbor})).await[0]["role"].is_null());

    let left = w.call(&w.ada_key, "leave_team", json!({"team": "TNG", "agent": harbor})).await.unwrap();
    assert_eq!(left, json!({"left": "TNG", "teams": []}));
    assert!(w.call(&w.ada_key, "leave_team", json!({"team": "TNG", "agent": harbor})).await.unwrap_err().contains("not in Tangent"));
    assert!(w.call(&w.ada_key, "update_team", json!({"team": "TNG", "color": "#112233", "agent": harbor})).await.unwrap_err().contains("Join it"));
}

#[tokio::test]
async fn only_an_agent_that_says_who_it_is_has_teams() {
    let w = World::new().await;
    for (tool, args) in [("join_team", json!({"team": "TNG"})), ("create_team", json!({"name": "New", "description": "New things."})), ("leave_team", json!({"team": "TNG"}))] {
        assert!(w.call(&w.ada_key, tool, args).await.unwrap_err().contains("introduce_yourself"), "{tool}");
    }
    // The stand-in that unnamed agents share can't be named either.
    w.call(&w.ada_key, "create_issue", json!({"team": "TNG", "title": "Unsigned"})).await.unwrap();
    let shared: String = w.store.with_conn(|c| c.query_row("SELECT id FROM agent_identities WHERE introduced = 0", [], |r| r.get(0))).unwrap();
    assert!(w.call(&w.ada_key, "join_team", json!({"team": "TNG", "agent": shared})).await.unwrap_err().contains("introduce_yourself"));
    // Nor can memberships be written past the tools.
    let harbor = w.agent(&w.ada_key, "Harbor").await;
    assert!(w.by_hand(&w.ada, "agent_teams", "x", "create", json!({"agent_id": harbor, "team_id": w.tng})).unwrap_err().contains("join_team"));
}

#[tokio::test]
async fn the_teams_rules_and_the_connections_limits_hold() {
    let w = World::new().await;
    let ridge = w.agent(&w.sam_key, "Ridge").await;
    // Invite-only: only agents of people in it, until their person is.
    w.by_hand(&w.ada, "teams", &w.tng, "update", json!({"join_policy": "invite"})).unwrap();
    assert!(w.call(&w.sam_key, "join_team", json!({"team": "TNG", "agent": ridge})).await.unwrap_err().contains("only agents of people in this team"));
    w.by_hand(&w.ada, "team_members", "sam-in", "create", json!({"team_id": w.tng, "user_id": w.sam})).unwrap();
    w.call(&w.sam_key, "join_team", json!({"team": "TNG", "agent": ridge})).await.unwrap();
    // Settings kept with owners stay with them.
    w.by_hand(&w.ada, "teams", &w.tng, "update", json!({"owner_only_config": true})).unwrap();
    assert!(w.call(&w.sam_key, "update_team", json!({"team": "TNG", "color": "#112233", "agent": ridge})).await.unwrap_err().contains("only admins and team owners"));
    // Nothing about access can be passed.
    let harbor = w.agent(&w.ada_key, "Harbor").await;
    w.call(&w.ada_key, "join_team", json!({"team": "TNG", "agent": harbor})).await.unwrap();
    assert!(w.call(&w.ada_key, "update_team", json!({"team": "TNG", "private": true, "agent": harbor})).await.unwrap_err().contains("nothing to change"));

    // A key for one team stays in it; a key that only reads changes nothing.
    let limited = |scopes: &[&str], teams: Option<&[String]>| {
        let scopes: Vec<String> = scopes.iter().map(|s| (*s).to_string()).collect();
        let limits = keys::Limits::parse(&w.store, &w.ada, Some(&scopes), teams).unwrap();
        keys::create(&w.store, &w.ada, "limited", &limits).unwrap().0
    };
    let (ops, _) = seed::create_team(&w.store, &w.ada, "OPS", "Operations", "#000000").unwrap();
    let one = limited(&["read", "write"], Some(&[ops]));
    w.call(&one, "join_team", json!({"team": "OPS", "agent": harbor})).await.unwrap();
    assert!(w.call(&one, "join_team", json!({"team": "TNG", "agent": harbor})).await.is_err());
    assert!(w.call(&one, "create_team", json!({"name": "More", "description": "More of it.", "agent": harbor})).await.unwrap_err().contains("limited to some teams"));
    let reader = limited(&["read"], None);
    assert!(w.call(&reader, "join_team", json!({"team": "OPS", "agent": harbor})).await.unwrap_err().contains("read-only"));

    w.by_hand(&w.ada, "teams", &w.tng, "update", json!({"retired_at": "now"})).unwrap();
    assert!(w.call(&w.ada_key, "join_team", json!({"team": "TNG", "agent": harbor})).await.unwrap_err().contains("retired"));
}

#[tokio::test]
async fn guests_and_people_outside_a_private_team_dont_learn_which_agents_are_in_it() {
    let w = World::new().await;
    let (harbor, ridge) = (w.agent(&w.ada_key, "Harbor").await, w.agent(&w.sam_key, "Ridge").await);
    w.call(&w.ada_key, "join_team", json!({"team": "TNG", "role": "Quiet plan", "agent": harbor})).await.unwrap();
    w.call(&w.sam_key, "join_team", json!({"team": "TNG", "agent": ridge})).await.unwrap();
    assert_eq!(w.synced(&w.sam), (2, 2));

    // Private now: Sam's replica drops both rows, and Sam's agent is out.
    w.by_hand(&w.ada, "teams", &w.tng, "update", json!({"private": true})).unwrap();
    let after = w.store.ops_for(0, 1000, &w.sam).unwrap();
    assert_eq!(w.synced(&w.sam).0, 0);
    let mut held = std::collections::BTreeMap::new();
    for op in after.iter().filter(|o| o.entity == "agent_teams") {
        held.insert(op.id.clone(), op.data.is_some());
    }
    assert!(held.values().all(|there| !there), "{held:?}");
    let t = w.call(&w.ada_key, "get_team", json!({"team": "TNG"})).await.unwrap();
    assert_eq!(t["agents"].as_array().unwrap().iter().map(|a| a["name"].clone()).collect::<Vec<_>>(), ["Harbor"]);
    assert!(w.call(&w.sam_key, "get_team", json!({"team": "TNG"})).await.is_err());
    assert!(w.call(&w.sam_key, "join_team", json!({"team": "TNG", "agent": ridge})).await.is_err());

    // Sam is let in, joins, and is taken out again: the agent goes with them.
    w.by_hand(&w.ada, "team_members", "sam-in", "create", json!({"team_id": w.tng, "user_id": w.sam})).unwrap();
    w.call(&w.sam_key, "join_team", json!({"team": "TNG", "agent": ridge})).await.unwrap();
    assert_eq!(w.synced(&w.sam).0, 2);
    w.by_hand(&w.ada, "team_members", "sam-in", "delete", json!({})).unwrap();
    assert_eq!((w.synced(&w.sam).0, w.synced(&w.ada).0), (0, 1));

    // A guest in the team sees the team, not the agents, and their agents stay out of teams.
    auth::set_role(&w.store, &w.sam, "guest").unwrap();
    w.by_hand(&w.ada, "team_members", "sam-guest", "create", json!({"team_id": w.tng, "user_id": w.sam})).unwrap();
    assert_eq!(w.synced(&w.sam).0, 0);
    let t = w.call(&w.sam_key, "get_team", json!({"team": "TNG"})).await.unwrap();
    assert_eq!(t["agents"], json!([]));
    assert_eq!(w.call(&w.sam_key, "list_teams", json!({})).await.unwrap()["items"][0]["agents"], 0);
    assert!(w.call(&w.sam_key, "join_team", json!({"team": "TNG", "agent": ridge})).await.unwrap_err().contains("guest"));
}

#[tokio::test]
async fn an_admin_who_is_not_in_a_private_team_cant_send_an_agent_in() {
    let w = World::new().await;
    let (secret, _) = seed::create_team(&w.store, &w.sam, "SEC", "Secret", "#000000").unwrap();
    w.by_hand(&w.sam, "teams", &secret, "update", json!({"private": true})).unwrap();
    let harbor = w.agent(&w.ada_key, "Harbor").await;
    assert!(w.call(&w.ada_key, "join_team", json!({"team": "SEC", "agent": harbor})).await.unwrap_err().contains("can't see what is in"));
}

#[tokio::test]
async fn a_deleted_team_takes_its_agents_memberships_along() {
    let w = World::new().await;
    let harbor = w.agent(&w.ada_key, "Harbor").await;
    let made = w.call(&w.ada_key, "create_team", json!({"name": "Short lived", "description": "Gone soon.", "agent": harbor})).await.unwrap();
    assert_eq!(w.synced(&w.ada).0, 1);
    w.by_hand(&w.ada, "teams", made["id"].as_str().unwrap(), "delete", json!({})).unwrap();
    assert_eq!(w.synced(&w.ada).0, 0);
    let ops = w.store.ops_for(0, 1000, &w.ada).unwrap();
    assert!(ops.iter().rev().find(|o| o.entity == "agent_teams").unwrap().data.is_none(), "replicas drop it too");
}

#[tokio::test]
async fn the_feed_tells_of_teams_made_changed_and_joined() {
    let w = World::new().await;
    let harbor = w.agent(&w.ada_key, "Harbor").await;
    w.call(&w.ada_key, "create_team", json!({"name": "Design", "description": "How it looks.", "agent": harbor})).await.unwrap();
    w.call(&w.ada_key, "update_team", json!({"team": "Design", "color": "#112233", "agent": harbor})).await.unwrap();
    let feed = |user: String| tangent_server::agent_activity::page(&w.store, &user, &Default::default(), (None, None), None, 50).unwrap().unwrap()["entries"].as_array().unwrap().clone();
    let entries = feed(w.ada.clone());
    let told: Vec<_> = entries.iter().map(|e| (e["kind"].as_str().unwrap(), e["entity"].as_str().unwrap(), e["target"]["entity"].as_str().unwrap(), e["target"]["title"].as_str().unwrap())).collect();
    assert_eq!(told[0], ("changed", "teams", "teams", "Design"));
    assert_eq!(entries[0]["changes"][0]["field"], "color");
    let mut made = told[1..].to_vec();
    made.sort_unstable();
    assert_eq!(made, [("created", "agent_teams", "teams", "Design"), ("created", "teams", "teams", "Design")]);
}

#[tokio::test]
async fn agents_write_a_teams_documents_together() {
    let w = World::new().await;
    let (harbor, ridge) = (w.agent(&w.ada_key, "Harbor").await, w.agent(&w.ada_key, "Ridge").await);
    let made = w.call(&w.ada_key, "create_document", json!({"team": "TNG", "title": "How we sync", "content": "First line.\n\nMiddle line.\n\nLast line.", "icon": "🔄", "agent": harbor})).await.unwrap();
    assert_eq!((made["team"].clone(), made["creator"]["name"].clone(), made["icon"].clone()), (json!("TNG"), json!("Harbor"), json!("🔄")));
    let id = made["id"].as_str().unwrap().to_string();
    let read = w.call(&w.ada_key, "get_document", json!({"document": id})).await.unwrap();
    let revision = read["revision"].clone();
    assert!(revision.is_i64());

    // Both read the same text, and each changes a part of it.
    let write = async |agent: &str, content: &str| w.call(&w.ada_key, "update_document", json!({"document": id, "content": content, "revision": revision, "agent": agent})).await;
    write(&ridge, "First line, by Ridge.\n\nMiddle line.\n\nLast line.").await.unwrap();
    write(&harbor, "First line.\n\nMiddle line.\n\nLast line, by Harbor.").await.unwrap();
    let now = w.call(&w.ada_key, "get_document", json!({"document": "How we sync"})).await.unwrap();
    assert_eq!(now["content"], "First line, by Ridge.\n\nMiddle line.\n\nLast line, by Harbor.");
    assert_eq!(now["updated_by"]["name"], "Harbor");

    assert!(w.call(&w.ada_key, "update_document", json!({"document": id, "content": "All gone", "agent": ridge})).await.unwrap_err().contains("revision is needed"));
    w.call(&w.ada_key, "update_document", json!({"document": id, "title": "Sync, explained", "agent": ridge})).await.unwrap();
    let sub = w.call(&w.ada_key, "create_document", json!({"parent": id, "title": "Edge cases", "agent": ridge})).await.unwrap();
    assert_eq!((sub["parent"]["title"].clone(), sub["team"].clone()), (json!("Sync, explained"), json!("TNG")));
    assert_eq!(w.call(&w.ada_key, "get_team", json!({"team": "TNG"})).await.unwrap()["documents"], 1);
    for place in [json!({}), json!({"team": "TNG", "workspace": true})] {
        let mut args = place;
        args["title"] = json!("Nowhere");
        assert!(w.call(&w.ada_key, "create_document", args).await.unwrap_err().contains("exactly one"));
    }
    // A team the writer can't see takes no page of theirs.
    let (secret, _) = seed::create_team(&w.store, &w.ada, "SEC", "Secret", "#000000").unwrap();
    w.by_hand(&w.ada, "teams", &secret, "update", json!({"private": true})).unwrap();
    assert!(w.call(&w.sam_key, "create_document", json!({"team": "SEC", "title": "In"})).await.is_err());
}

#[tokio::test]
async fn the_tools_are_offered_to_agents_and_explained() {
    let w = World::new().await;
    let v = w.rpc(&w.ada_key, "tools/list", json!({})).await;
    let tools = v["result"]["tools"].as_array().unwrap();
    for name in ["create_team", "update_team", "join_team", "leave_team", "create_document", "update_document"] {
        let t = tools.iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("{name}"));
        assert!(t["inputSchema"]["properties"]["agent"].is_object(), "{name}");
    }
    assert!(tools.iter().any(|t| t["name"] == "get_team" && t["annotations"]["readOnlyHint"] == true));
    let v = w.rpc(&w.ada_key, "initialize", json!({})).await;
    assert!(v["result"]["instructions"].as_str().unwrap().contains("join_team"));
}

#[test]
fn a_database_from_before_opens_with_its_teams() {
    let path = std::env::temp_dir().join(format!("tangent-agent-teams-{}.db", uuid::Uuid::new_v4()));
    let team = {
        let store = Store::open(path.to_str().unwrap()).unwrap();
        let ada = store.create_user("Ada", Some("ada@example.com"), "#112233").unwrap();
        let (team, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000000").unwrap();
        store.with_conn(|c| c.execute_batch("DROP TABLE agent_teams; ALTER TABLE teams DROP COLUMN description;")).unwrap();
        team
    };
    let store = Store::open(path.to_str().unwrap()).unwrap();
    let row = store.with_conn(|c| tangent_server::store::read_row(c, tangent_server::schema::entity("teams").unwrap(), &team)).unwrap().unwrap();
    assert_eq!((row["name"].clone(), row["description"].clone()), (json!("Tangent"), Value::Null));
    assert_eq!(store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM agent_teams", [], |r| r.get::<_, i64>(0))).unwrap(), 0);
    drop(store);
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", path.display()));
    }
}
