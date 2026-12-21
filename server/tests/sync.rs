use tangent_server::store::Mutation;
use tangent_server::{Store, router, seed};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::sync::Arc;

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn setup() -> (Store, String, String, Vec<(String, String)>) {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    let (team, states) = seed::create_team(&store, &admin, "eng", "Engineering", "#123").unwrap();
    (store, admin, team, states)
}

fn state(states: &[(String, String)], name: &str) -> String {
    states.iter().find(|(n, _)| n == name).unwrap().1.clone()
}

/// Wave 20 fix: an app that sets labels and files a sub-issue under an issue shows both in the
/// parent's activity, by the app, next to the status change. Labels no longer need verbose history.
#[test]
fn history_lists_label_changes_and_sub_issues_by_their_actor() {
    let (store, admin, team, states) = setup();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let app = store.create_user("TestOrchestrator", None, "#0a0").unwrap();
    tangent_server::auth::set_role(&store, &app, "admin").unwrap();
    store
        .mutate(&admin, None, &[
            mutation("labels", "needs-fix", "create", json!({"name": "needs-fix", "color": "#f00", "team_id": team})),
            mutation("issues", "p", "create", json!({"team_id": team, "title": "Checkout", "state_id": state(&states, "Done")})),
            // Filed with the issue by its creator: part of creating it, not an entry.
            mutation("issues", "c0", "create", json!({"team_id": team, "title": "Spec", "parent_id": "p"})),
        ])
        .unwrap();
    store.set_now(Some(store.now_ms() + 10 * 60_000));
    store
        .mutate(&app, Some("oauth:testorch"), &[
            mutation("issues", "p", "update", json!({"state_id": state(&states, "In Progress"), "label_ids": ["needs-fix"]})),
            mutation("issues", "c1", "create", json!({"team_id": team, "title": "Fix failing checkout test", "parent_id": "p"})),
        ])
        .unwrap();
    store.set_now(Some(store.now_ms() + 10 * 60_000));
    // Someone moves a sub-issue out again, then moves another one in.
    store.mutate(&admin, None, &[mutation("issues", "c0", "update", json!({"parent_id": null}))]).unwrap();
    store.mutate(&admin, None, &[mutation("issues", "c2", "create", json!({"team_id": team, "title": "Loose end"}))]).unwrap();
    store.set_now(Some(store.now_ms() + 10 * 60_000));
    store.mutate(&admin, None, &[mutation("issues", "c2", "update", json!({"parent_id": "p"}))]).unwrap();
    // A trashed sub-issue is gone from the parent's activity.
    store.mutate(&app, None, &[mutation("issues", "c3", "create", json!({"team_id": team, "title": "Trashed", "parent_id": "p"}))]).unwrap();
    store.mutate(&admin, None, &[mutation("issues", "c3", "update", json!({"trashed_at": "2027-01-01T00:00:00.000Z"}))]).unwrap();

    let entries = tangent_server::history::entries_of(&store, "p", &admin).unwrap();
    let seen: Vec<(String, String, Value, Value)> = entries
        .iter()
        .filter(|e| e.kind == "changed")
        .map(|e| (e.actor_id.clone().unwrap(), e.field.clone().unwrap(), e.from.clone().unwrap_or(Value::Null), e.to.clone().unwrap_or(Value::Null)))
        .collect();
    assert_eq!(
        seen,
        vec![
            (app.clone(), "state_id".into(), json!(state(&states, "Done")), json!(state(&states, "In Progress"))),
            (app.clone(), "label_ids".into(), json!([]), json!(["needs-fix"])),
            (app.clone(), "sub_issues".into(), Value::Null, json!("c1")),
            (admin.clone(), "sub_issues".into(), json!("c0"), Value::Null),
            (admin.clone(), "sub_issues".into(), Value::Null, json!("c2")),
        ],
        "{entries:?}"
    );
    // The child's own history still says it was made a sub-issue.
    let c2 = tangent_server::history::entries_of(&store, "c2", &admin).unwrap();
    assert!(c2.iter().any(|e| e.field.as_deref() == Some("parent_id")), "{c2:?}");
}

#[test]
fn creates_issue_with_number_default_state_and_ops() {
    let (store, admin, team, states) = setup();
    let ops = store.mutate(&admin, Some("c1"), &[mutation("issues", "i1", "create", json!({"team_id": team, "title": "First"}))]).unwrap();
    let issue = ops.iter().find(|o| o.entity == "issues").unwrap();
    let data = issue.data.as_ref().unwrap();
    assert_eq!(data["number"], 1);
    assert_eq!(data["state_id"], state(&states, "Todo"));
    assert_eq!(data["creator_id"], admin);
    assert_eq!(data["label_ids"], json!([]));
    assert!(ops.iter().any(|o| o.entity == "teams"), "team counter change is synced");

    let ops = store.mutate(&admin, None, &[mutation("issues", "i2", "create", json!({"team_id": team, "title": "Second"}))]).unwrap();
    assert_eq!(ops.iter().find(|o| o.entity == "issues").unwrap().data.as_ref().unwrap()["number"], 2);
}

#[test]
fn state_change_sets_lifecycle_timestamps() {
    let (store, admin, team, states) = setup();
    store.mutate(&admin, None, &[mutation("issues", "i1", "create", json!({"team_id": team, "title": "T"}))]).unwrap();
    let ops = store.mutate(&admin, None, &[mutation("issues", "i1", "update", json!({"state_id": state(&states, "In Progress")}))]).unwrap();
    assert!(ops[0].data.as_ref().unwrap()["started_at"].is_string());
    let ops = store.mutate(&admin, None, &[mutation("issues", "i1", "update", json!({"state_id": state(&states, "Done")}))]).unwrap();
    let d = ops[0].data.as_ref().unwrap();
    assert!(d["completed_at"].is_string());
    assert!(d["canceled_at"].is_null());
}

#[test]
fn rejects_bad_mutations_atomically() {
    let (store, admin, team, _) = setup();
    let before = store.ops_since(0, 10_000).unwrap().len();
    let err = store
        .mutate(&admin, None, &[
            mutation("issues", "ok", "create", json!({"team_id": team, "title": "Fine"})),
            mutation("issues", "bad", "create", json!({"team_id": team, "title": "x", "number": 99})),
        ])
        .unwrap_err();
    assert_eq!(err.mutation_id.as_deref(), Some("m-bad"));
    assert!(err.message.contains("read-only"));
    assert_eq!(store.ops_since(0, 10_000).unwrap().len(), before, "whole batch rolled back");

    for (data, msg) in [
        (json!({"team_id": team}), "required"),
        (json!({"team_id": team, "title": 5}), "wrong type"),
        (json!({"team_id": team, "title": "x", "priority": 9}), "priority"),
        (json!({"team_id": team, "title": "x", "nope": 1}), "unknown field"),
    ] {
        let e = store.mutate(&admin, None, &[mutation("issues", "z", "create", data)]).unwrap_err();
        assert!(e.message.contains(msg), "{} should mention {msg}", e.message);
    }
}

#[test]
fn delete_cascades_are_recorded() {
    let (store, admin, team, _) = setup();
    store
        .mutate(&admin, None, &[
            mutation("issues", "p", "create", json!({"team_id": team, "title": "Parent"})),
            mutation("issues", "c", "create", json!({"team_id": team, "title": "Child", "parent_id": "p"})),
            mutation("comments", "k", "create", json!({"issue_id": "p", "body": "hi"})),
        ])
        .unwrap();
    let ops = store.mutate(&admin, None, &[mutation("issues", "p", "delete", json!({}))]).unwrap();
    assert!(ops.iter().any(|o| o.entity == "comments" && o.id == "k" && o.kind == "delete"));
    let child = ops.iter().find(|o| o.id == "c").unwrap();
    assert!(child.data.as_ref().unwrap()["parent_id"].is_null());
    assert!(ops.iter().any(|o| o.id == "p" && o.kind == "delete"));
}

#[test]
fn bootstrap_plus_ops_reproduces_state() {
    let (store, admin, team, _) = setup();
    store.mutate(&admin, None, &[mutation("issues", "i1", "create", json!({"team_id": team, "title": "A"}))]).unwrap();
    let boot = store.bootstrap().unwrap();
    let seq = boot["seq"].as_i64().unwrap();
    store.mutate(&admin, None, &[mutation("issues", "i1", "update", json!({"title": "B"}))]).unwrap();
    let later = store.ops_since(seq, 100).unwrap();
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].data.as_ref().unwrap()["title"], "B");
    assert_eq!(boot["entities"]["issues"][0]["title"], "A");
    assert_eq!(boot["entities"]["workflow_states"].as_array().unwrap().len(), seed::DEFAULT_STATES.len());
}

#[test]
fn demo_seed_runs() {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    seed::demo(&store, &admin).unwrap();
    let boot = store.bootstrap().unwrap();
    assert!(boot["entities"]["issues"].as_array().unwrap().len() > 20);
}

#[tokio::test]
async fn http_and_websocket_round_trip() {
    let (store, admin, team, _) = setup();
    let token = store.create_token(&admin, "test").unwrap();
    let store = Arc::new(store);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, router(store.clone())).into_future());

    let base = format!("http://{addr}");
    let client = |method: &str, path: &str, body: Option<Value>, auth: bool| {
        let (method, url, token) = (method.to_string(), format!("{base}{path}"), token.clone());
        async move {
            // Minimal HTTP/1.1 client over a raw TCP stream keeps dev-dependencies small.
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let host = url.trim_start_matches("http://").split('/').next().unwrap().to_string();
            let path = url.trim_start_matches("http://").trim_start_matches(&host).to_string();
            let body = body.map(|b| b.to_string()).unwrap_or_default();
            let auth = if auth { format!("Authorization: Bearer {token}\r\n") } else { String::new() };
            let req = format!(
                "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let mut s = tokio::net::TcpStream::connect(&host).await.unwrap();
            s.write_all(req.as_bytes()).await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            let status: u16 = out[9..12].parse().unwrap();
            let body = out.split("\r\n\r\n").nth(1).unwrap_or_default().to_string();
            (status, body)
        }
    };

    let (status, _) = client("GET", "/api/bootstrap", None, false).await;
    assert_eq!(status, 401);
    let (status, body) = client("GET", "/api/bootstrap", None, true).await;
    assert_eq!(status, 200);
    let seq = serde_json::from_str::<Value>(&body).unwrap()["seq"].as_i64().unwrap();

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/sync?since={seq}&token={token}")).await.unwrap();
    let ready: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(ready["type"], "ready");

    let (status, body) = client(
        "POST",
        "/api/mutate",
        Some(json!({"client_id": "c1", "mutations": [{"mutation_id": "m1", "entity": "issues", "id": "i1", "kind": "create", "data": {"team_id": team, "title": "Live"}}]})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{body}");

    let pushed: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(pushed["type"], "ops");
    let issue = pushed["ops"].as_array().unwrap().iter().find(|o| o["entity"] == "issues").unwrap();
    assert_eq!(issue["data"]["title"], "Live");
    assert_eq!(issue["mutation_id"], "m1");
    assert_eq!(issue["client_id"], "c1");

    let (status, body) = client(
        "POST",
        "/api/mutate",
        Some(json!({"mutations": [{"entity": "issues", "id": "i1", "kind": "update", "data": {"priority": 42}}]})),
        true,
    )
    .await;
    assert_eq!(status, 422);
    assert!(body.contains("priority"));

    // History: a priority change always shows; a title change only with verbose history.
    // (Changes within the first minutes count as creating the issue, so step past them.)
    store.set_now(Some(store.now_ms() + 10 * 60_000));
    let mutate = |data: Value| json!({"mutations": [{"entity": "issues", "id": "i1", "kind": "update", "data": data}]});
    assert_eq!(client("POST", "/api/mutate", Some(mutate(json!({"priority": 2}))), true).await.0, 200);
    assert_eq!(client("POST", "/api/mutate", Some(mutate(json!({"title": "Live edited"}))), true).await.0, 200);
    let history = |_: ()| client("GET", "/api/issues/i1/history", None, true);
    let (status, body) = history(()).await;
    assert_eq!(status, 200, "{body}");
    let h: Value = serde_json::from_str(&body).unwrap();
    let fields: Vec<&str> = h["entries"].as_array().unwrap().iter().filter_map(|e| e["field"].as_str()).collect();
    assert_eq!((h["verbose"].as_bool(), fields.clone()), (Some(false), vec!["priority"]));
    assert_eq!(h["entries"][0]["kind"], "created");
    let team_update = json!({"mutations": [{"entity": "teams", "id": team, "kind": "update", "data": {"verbose_history": true}}]});
    assert_eq!(client("POST", "/api/mutate", Some(team_update), true).await.0, 200);
    let h: Value = serde_json::from_str(&history(()).await.1).unwrap();
    let fields: Vec<&str> = h["entries"].as_array().unwrap().iter().filter_map(|e| e["field"].as_str()).collect();
    assert_eq!(fields, vec!["priority", "title"]);
    assert_eq!(client("GET", "/api/issues/nope/history", None, true).await.0, 404);
    assert_eq!(client("GET", "/api/issues/i1/history", None, false).await.0, 401);

    // An older client and the native archive index can share the same op stream.
    let (mut compact, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/sync?since={}&token={token}&archive_index=true",
        store.bootstrap().unwrap()["seq"])).await.unwrap();
    let ready: Value = serde_json::from_str(compact.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(ready["type"], "ready");
    let at = "2026-12-12T00:00:00.000Z";
    let update = mutate(json!({"archived_at":at,"description":"Archive-only running notes café"}));
    let (code, ack) = client("POST", "/api/mutate?archive_index=true", Some(update), true).await;
    assert_eq!(code, 200, "{ack}");
    assert!(!ack.contains("Archive-only"));
    let frame = compact.next().await.unwrap().unwrap().into_text().unwrap();
    assert!(frame.contains("archive_ref") && !frame.contains("Archive-only"));
    let legacy = client("GET", "/api/bootstrap", None, true).await.1;
    assert!(legacy.contains("Archive-only running notes café"));
    for path in ["/api/bootstrap?archive_index=true", "/api/ops?archive_index=true"] {
        let (code, answer) = client("GET", path, None, true).await;
        assert_eq!(code, 200);
        assert!(answer.contains("archive_ref") && answer.contains("Live edited") && !answer.contains("Archive-only running notes café"));
    }
    let path = "/api/archive/issues";
    let query = json!({"ids":["i1","unknown"]});
    assert_eq!(client("POST", path, Some(query.clone()), false).await.0, 401);
    for invalid in [json!({}), json!({"ids": vec!["i1";65]}), json!({"ids":["i1"],"prefixes":["live"]})] {
        assert_eq!(client("POST", path, Some(invalid), true).await.0, 400);
    }
    for body in [query.clone(), json!({"prefixes":["run"]}), json!({"prefixes":["cafe"]})] {
        let (code, answer) = client("POST", path, Some(body), true).await;
        assert_eq!(code, 200);
        let value: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(value["issues"].as_array().unwrap().len(), 1);
        assert_eq!(value["issues"][0]["description"], "Archive-only running notes café");
        assert!(value["next"].is_null());
    }
    let find = |word: &str| client("POST", path, Some(json!({"prefixes":[word]})), true);
    assert_eq!(serde_json::from_str::<Value>(&find("unrelated").await.1).unwrap()["issues"], json!([]));
    assert_eq!(find("*").await.0, 400);
    for (trash, count) in [(json!(at), 0), (Value::Null, 1)] {
        assert_eq!(client("POST", "/api/mutate", Some(mutate(json!({"trashed_at":trash}))), true).await.0, 200);
        assert_eq!(serde_json::from_str::<Value>(&find("cafe").await.1).unwrap()["issues"].as_array().unwrap().len(), count);
    }
    let (code, restored) = client("POST", "/api/mutate?archive_index=true", Some(mutate(json!({"archived_at":null}))), true).await;
    assert_eq!(code, 200);
    assert!(restored.contains("Archive-only running notes café") && !restored.contains("archive_ref"));
    assert!(!client("POST", path, Some(query), true).await.1.contains("Archive-only"));

    let other = store.create_user("Other", None, "#888").unwrap();
    let (hidden, _) = seed::create_team(&store, &other, "SECRET", "Private", "#123").unwrap();
    store.mutate(&other, None, &[
        mutation("teams", &hidden, "update", json!({"private":true})),
        mutation("issues", "private", "create", json!({"team_id":hidden, "title":"Hidden", "description":"running privately", "archived_at":at})),
    ]).unwrap();
    assert!(!client("GET", "/api/bootstrap?archive_index=true", None, true).await.1.contains("Hidden"));
    for body in [json!({"ids":["private"]}), json!({"prefixes":["run"]})] {
        let (code, answer) = client("POST", path, Some(body), true).await;
        assert_eq!(code, 200);
        assert_eq!(serde_json::from_str::<Value>(&answer).unwrap()["issues"], json!([]));
    }
    let mutations = (0..65).map(|n| mutation("issues", &format!("batch-{n:02}"), "create",
        json!({"team_id":team, "title":"Log", "description":"run history", "archived_at":at}))).collect::<Vec<_>>();
    store.mutate(&admin, None, &mutations).unwrap();
    let page = client("POST", path, Some(json!({"prefixes":["run"]})), true).await;
    let first: Value = serde_json::from_str(&page.1).unwrap();
    assert_eq!(first["issues"].as_array().unwrap().len(), 64);
    assert_eq!(first["next"], "batch-63");
    let page = client("POST", path, Some(json!({"prefixes":["run"],"after":first["next"]})), true).await;
    let last: Value = serde_json::from_str(&page.1).unwrap();
    assert_eq!(last["issues"].as_array().unwrap().len(), 1);
    assert_eq!(last["issues"][0]["id"], "batch-64");
    assert!(last["next"].is_null());

}
