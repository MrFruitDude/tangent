//! Saved views over MCP (`mcp_views.rs`), and who may see a personal one.

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::compat::{self, Config};
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Ada (admin) and Sam share TNG; OPS is Ada's private team.
struct World {
    store: Arc<Store>,
    app: axum::Router,
    ada: String,
    sam: String,
    ada_key: String,
    sam_key: String,
    tng: String,
}

fn world() -> World {
    let store = Store::open_memory().unwrap();
    let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#123").unwrap();
    let sam = store.create_user("Sam Lee", Some("sam@example.com"), "#456").unwrap();
    let (tng, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    let (ops, _) = seed::create_team(&store, &ada, "OPS", "Operations", "#111").unwrap();
    store
        .mutate(
            &ada,
            None,
            &[
                m("team_members", "tm-sam", "create", json!({"team_id": tng, "user_id": sam})),
                m("teams", &ops, "update", json!({"private": true})),
                m("labels", "bug", "create", json!({"team_id": tng, "name": "Bug"})),
                m("projects", "p1", "create", json!({"name": "Sync v2", "team_ids": [tng], "status": "started", "lead_id": sam})),
                m("projects", "p2", "create", json!({"name": "Old site", "team_ids": [tng], "status": "completed"})),
                m("issues", "i1", "create", json!({"team_id": tng, "title": "Crash on launch", "priority": 1, "label_ids": ["bug"], "assignee_id": sam})),
                m("issues", "i2", "create", json!({"team_id": tng, "title": "Tidy the copy", "priority": 4})),
                m("issues", "o1", "create", json!({"team_id": ops, "title": "Rotate the keys", "priority": 1})),
            ],
        )
        .unwrap();
    let ada_key = compat::create_personal_key(&store, &ada, "agent").unwrap();
    let sam_key = compat::create_personal_key(&store, &sam, "agent").unwrap();
    let store = Arc::new(store);
    let app = router_with(store.clone(), Config::new("https://tangent.example.com"));
    World { store, app, ada, sam, ada_key, sam_key, tng }
}

impl World {
    async fn rpc(&self, key: &str, method: &str, params: Value) -> Value {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let req = Request::post("/mcp").header("authorization", format!("Bearer {key}")).header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }

    async fn call(&self, key: &str, name: &str, args: Value) -> Result<Value, String> {
        let v = self.rpc(key, "tools/call", json!({"name": name, "arguments": args})).await;
        let r = &v["result"];
        if r["isError"] == false { Ok(r["structuredContent"].clone()) } else { Err(r["content"][0]["text"].as_str().unwrap_or(&v.to_string()).to_string()) }
    }

    async fn names(&self, key: &str, args: Value) -> Vec<String> {
        self.call(key, "list_views", args).await.unwrap()["items"].as_array().unwrap().iter().map(|v| v["name"].as_str().unwrap().to_string()).collect()
    }

    /// The ids of the views in `user`'s replica.
    fn replica(&self, user: &str) -> Vec<String> {
        self.store.bootstrap_for(user).unwrap()["entities"]["views"].as_array().unwrap().iter().map(|v| v["id"].as_str().unwrap().to_string()).collect()
    }
}

fn titles(v: &Value) -> Vec<&str> {
    v["issues"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn an_agent_creates_reads_and_changes_an_issue_view_with_names() {
    let w = world();
    let made = w
        .call(
            &w.sam_key,
            "create_view",
            json!({"name": "Urgent bugs", "description": "What to fix first.", "team": "tng",
                "filters": {"conditions": [{"field": "label", "op": "in", "values": ["bug"]}, {"field": "priority", "op": "in", "values": ["urgent"]}, {"field": "assignee", "op": "in", "values": ["me"]}]},
                "display": {"layout": "board", "grouping": "assignee"}}),
        )
        .await
        .unwrap();
    assert_eq!((made["kind"].as_str(), made["visible_to"].as_str(), made["team"].as_str(), made["owner"].as_str()), (Some("issues"), Some("me"), Some("TNG"), Some("Sam Lee")));
    // Names were stored as the ids and values the apps compare.
    assert_eq!(made["filters"]["conditions"][0]["values"], json!(["bug"]));
    assert_eq!(made["filters"]["conditions"][1]["values"], json!(["1"]));
    assert_eq!(made["filters"]["conditions"][2]["values"], json!([w.sam]));
    assert_eq!((made["count"].as_i64(), titles(&made)), (Some(1), vec!["Crash on launch"]));

    // Only what is passed changes; the view is found by name.
    let changed = w
        .call(&w.sam_key, "update_view", json!({"view": "urgent BUGS", "name": "All bugs", "filters": {"match": "any", "conditions": [{"field": "status", "op": "notIn", "values": ["done"]}]}, "display": {"ordering": "priority"}}))
        .await
        .unwrap();
    assert_eq!((changed["id"].clone(), changed["name"].as_str(), changed["description"].as_str()), (made["id"].clone(), Some("All bugs"), Some("What to fix first.")));
    assert_eq!(changed["display"], json!({"layout": "board", "grouping": "assignee", "ordering": "priority"}));
    assert_eq!(changed["filters"]["conditions"][0]["values"], json!(["Done"]), "the status as the workspace spells it");
    assert_eq!(changed["count"], 2);
    let read = w.call(&w.sam_key, "get_view", json!({"view": made["id"], "limit": 1})).await.unwrap();
    assert_eq!((read["count"].as_i64(), read["issues"].as_array().unwrap().len()), (Some(2), 1));
}

#[tokio::test]
async fn an_agent_creates_a_project_view() {
    let w = world();
    let made = w
        .call(
            &w.sam_key,
            "create_view",
            json!({"name": "Under way", "kind": "projects", "filters": {"conditions": [{"field": "projectStatus", "op": "in", "values": ["started"]}, {"field": "lead", "op": "in", "values": ["Sam Lee"]}]},
                "display": {"layout": "timeline", "timelineZoom": "year", "properties": ["lead", "targetDate"], "showEmptyGroups": false}}),
        )
        .await
        .unwrap();
    assert_eq!(made["projects"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Sync v2"]);
    assert_eq!(w.names(&w.sam_key, json!({"kind": "projects"})).await, ["Under way"]);
    assert!(w.names(&w.sam_key, json!({"kind": "issues"})).await.is_empty());
}

#[tokio::test]
async fn a_personal_view_is_its_owners_alone_everywhere() {
    let w = world();
    let mine = w.call(&w.sam_key, "create_view", json!({"name": "Sam only", "team": "TNG"})).await.unwrap()["id"].as_str().unwrap().to_string();
    // Ada is an admin and in the same team: still nothing, by list, id or name, and no change or delete.
    assert!(w.names(&w.ada_key, json!({})).await.is_empty());
    for view in [mine.as_str(), "Sam only"] {
        assert!(w.call(&w.ada_key, "get_view", json!({"view": view})).await.unwrap_err().contains("no view matches"));
        assert!(w.call(&w.ada_key, "update_view", json!({"view": view, "name": "Taken"})).await.unwrap_err().contains("no view matches"));
    }
    assert!(w.store.mutate(&w.ada, None, &[m("views", &mine, "update", json!({"name": "Taken"}))]).is_err());
    assert!(w.store.mutate(&w.ada, None, &[m("views", &mine, "delete", json!({}))]).is_err());
    assert!(!w.replica(&w.ada).contains(&mine) && w.replica(&w.sam).contains(&mine));

    // Shared, the team has it; made personal again, it leaves everyone else's replica.
    w.call(&w.sam_key, "update_view", json!({"view": mine, "visible_to": "everyone"})).await.unwrap();
    assert_eq!(w.names(&w.ada_key, json!({"team": "TNG"})).await, ["Sam only"]);
    assert!(w.replica(&w.ada).contains(&mine));
    assert!(w.store.mutate(&w.ada, None, &[m("views", &mine, "update", json!({"shared": false}))]).is_err(), "only the owner decides who sees it");
    w.call(&w.sam_key, "update_view", json!({"view": mine, "visible_to": "me"})).await.unwrap();
    assert!(w.names(&w.ada_key, json!({})).await.is_empty() && !w.replica(&w.ada).contains(&mine));
}

#[tokio::test]
async fn a_view_never_shows_or_names_what_its_reader_cannot_see() {
    let w = world();
    // Ada shares a view over every team with the workspace.
    let made = w.call(&w.ada_key, "create_view", json!({"name": "Urgent", "visible_to": "everyone", "filters": {"conditions": [{"field": "priority", "op": "in", "values": [1]}]}})).await.unwrap();
    assert_eq!(made["count"], 2);
    let sam = w.call(&w.sam_key, "get_view", json!({"view": "Urgent"})).await.unwrap();
    assert_eq!((sam["count"].as_i64(), titles(&sam)), (Some(1), vec!["Crash on launch"]), "not the private team's issue");
    assert!(w.call(&w.sam_key, "create_view", json!({"name": "Peek", "team": "OPS"})).await.is_err());
    let e = w.call(&w.sam_key, "create_view", json!({"name": "Peek", "filters": {"conditions": [{"field": "team", "op": "in", "values": ["OPS"]}]}})).await.unwrap_err();
    assert!(!e.contains("Operations"), "{e}");
    assert_eq!(w.names(&w.sam_key, json!({})).await, ["Urgent"], "nothing was half made");
}

#[tokio::test]
async fn what_the_apps_could_not_read_is_refused() {
    let w = world();
    for (args, why) in [
        (json!({}), "name is required"),
        (json!({"name": "x", "kind": "initiatives"}), "kind must be one of"),
        (json!({"name": "x", "visible_to": "team"}), "visible_to must be one of"),
        (json!({"name": "x", "filters": {"conditions": [{"field": "label", "op": "in", "values": ["nope"]}]}}), "no label matches 'nope'"),
        (json!({"name": "x", "filters": {"conditions": [{"field": "colour", "op": "in", "values": ["red"]}]}}), "invalid view filter"),
        (json!({"name": "x", "filters": {"conditions": [{"field": "status", "op": "is", "values": ["Done"]}]}}), "invalid view filter"),
        (json!({"name": "x", "kind": "projects", "filters": {"conditions": [{"field": "assignee", "op": "in", "values": ["me"]}]}}), "cannot use field 'assignee'"),
        (json!({"name": "x", "display": {"layout": "timeline"}}), "display layout must be one of"),
        (json!({"name": "x", "display": {"colour": "red"}}), "no display option 'colour'"),
        (json!({"name": "x", "kind": "projects", "display": {"properties": ["budget"]}}), "display properties must be one of"),
    ] {
        let e = w.call(&w.sam_key, "create_view", args.clone()).await.unwrap_err();
        assert!(e.contains(why), "{args}: {e}");
    }
    assert!(w.names(&w.sam_key, json!({})).await.is_empty());
    // The server checks the same project options when an app writes them.
    let e = w.store.mutate(&w.sam, None, &[m("views", "v", "create", json!({"name": "x", "kind": "projects", "display": {"properties": ["budget"]}}))]).unwrap_err();
    assert!(e.message.contains("display property"), "{}", e.message);
}

#[tokio::test]
async fn a_team_limited_or_read_only_key_stays_inside_its_limits() {
    let w = world();
    let limits = |scopes: Option<Vec<String>>, teams: Option<Vec<String>>| compat::keys::Limits { scopes, teams };
    let (team_key, _) = compat::keys::create(&w.store, &w.ada, "team", &limits(None, Some(vec![w.tng.clone()]))).unwrap();
    let made = w.call(&team_key, "create_view", json!({"name": "Inside", "team": "TNG", "visible_to": "everyone"})).await.unwrap();
    assert_eq!(made["count"], 2);
    assert!(w.call(&team_key, "create_view", json!({"name": "Outside", "team": "OPS"})).await.is_err());
    let (reader, _) = compat::keys::create(&w.store, &w.sam, "reader", &limits(Some(vec!["read".into()]), None)).unwrap();
    assert_eq!(w.names(&reader, json!({})).await, ["Inside"]);
    assert!(w.call(&reader, "create_view", json!({"name": "No"})).await.unwrap_err().contains("read-only"));
    assert!(w.call(&reader, "update_view", json!({"view": "Inside", "name": "No"})).await.unwrap_err().contains("read-only"));
    let list = w.rpc(&w.sam_key, "tools/list", json!({})).await;
    for name in ["list_views", "get_view", "create_view", "update_view"] {
        assert!(list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == name), "missing {name}");
    }
}
