//! Shared issue ordering: the manual rank (`sort_order`) and the priority rank
//! (`priority_sort_order`) are issue columns every member syncs, so a drag by one person
//! reorders the view for everyone.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::compat::{self, Config};
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

fn mutation(id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}-{}", data), "entity": "issues", "id": id, "kind": kind, "data": data})).unwrap()
}

fn issue(store: &Store, id: &str) -> Value {
    store.bootstrap().unwrap()["entities"]["issues"].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null)
}

#[test]
fn priority_rank_is_a_shared_issue_column() {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    let other = store.create_user("Other", None, "#111").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "eng", "Engineering", "#123").unwrap();

    // A new issue starts with its priority rank equal to its manual rank, so existing
    // relative order carries over into priority-ordered views.
    store.mutate(&admin, None, &[mutation("a", "create", json!({"team_id": team, "title": "A", "priority": 2, "sort_order": 7.0}))]).unwrap();
    assert_eq!(issue(&store, "a")["priority_sort_order"], json!(7.0));
    store.mutate(&admin, None, &[mutation("b", "create", json!({"team_id": team, "title": "B", "priority": 2}))]).unwrap();
    let b = issue(&store, "b");
    assert_eq!(b["priority_sort_order"], b["sort_order"], "defaults to the server-assigned manual rank");
    // An explicit rank on create is kept.
    store.mutate(&admin, None, &[mutation("c", "create", json!({"team_id": team, "title": "C", "priority": 2, "priority_sort_order": 42.5}))]).unwrap();
    assert_eq!(issue(&store, "c")["priority_sort_order"], json!(42.5));

    // Anyone can re-rank; the change is an ordinary op every client receives.
    let ops = store.mutate(&other, None, &[mutation("a", "update", json!({"priority_sort_order": 100.0}))]).unwrap();
    assert!(ops.iter().any(|o| o.entity == "issues" && o.id == "a"), "re-ranking emits an issue op");
    assert_eq!(issue(&store, "a")["priority_sort_order"], json!(100.0));
    let seen_by_other = store.bootstrap_for(&other).unwrap()["entities"]["issues"].as_array().unwrap().iter().find(|r| r["id"] == "a").cloned().unwrap();
    assert_eq!(seen_by_other["priority_sort_order"], json!(100.0));

    // Manual rank works the same way (board default, keyboard nudges, drags).
    store.mutate(&other, None, &[mutation("b", "update", json!({"sort_order": -3.25}))]).unwrap();
    assert_eq!(issue(&store, "b")["sort_order"], json!(-3.25));
}

#[test]
fn databases_from_before_get_priority_rank_from_manual_rank() {
    let dir = std::env::temp_dir().join(format!("tangent-ordering-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.db");
    let _ = std::fs::remove_file(&path);
    let path = path.to_str().unwrap().to_string();
    {
        let store = Store::open(&path).unwrap();
        let admin = store.create_user("Admin", None, "#000").unwrap();
        let (team, _) = seed::create_team(&store, &admin, "eng", "Engineering", "#123").unwrap();
        store.mutate(&admin, None, &[mutation("old", "create", json!({"team_id": team, "title": "Old", "sort_order": 5.0}))]).unwrap();
    }
    // Simulate a database made before the column existed.
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("ALTER TABLE issues DROP COLUMN priority_sort_order").unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(issue(&store, "old")["priority_sort_order"], json!(5.0), "back-filled from sort_order once");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn compat_api_reads_and_writes_priority_sort_order() {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    let key = compat::create_personal_key(&store, &admin, "test").unwrap();
    let store = Arc::new(store);
    let router = router_with(store.clone(), Config::new("http://tangent.test"));
    let gql = |query: &'static str, variables: Value| {
        let router = router.clone();
        let key = key.clone();
        async move {
            let body = json!({ "query": query, "variables": variables }).to_string();
            let req = Request::post("/graphql").header(header::CONTENT_TYPE, "application/json").header(header::AUTHORIZATION, key).body(Body::from(body)).unwrap();
            let res = router.oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let v: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
            assert!(v.get("errors").is_none(), "unexpected errors: {v}");
            v["data"].clone()
        }
    };
    let d = gql("mutation($t: String!) { issueCreate(input: { teamId: $t, title: \"Ranked\", priority: 2, sortOrder: 9 }) { issue { id prioritySortOrder } } }", json!({"t": team})).await;
    let id = d["issueCreate"]["issue"]["id"].as_str().unwrap().to_string();
    assert_eq!(d["issueCreate"]["issue"]["prioritySortOrder"], json!(9.0));
    let d = gql("mutation($id: String!) { issueUpdate(id: $id, input: { prioritySortOrder: 12.5 }) { issue { prioritySortOrder sortOrder } } }", json!({"id": id})).await;
    assert_eq!(d["issueUpdate"]["issue"]["prioritySortOrder"], json!(12.5));
    assert_eq!(d["issueUpdate"]["issue"]["sortOrder"], json!(9.0));
    assert_eq!(issue(&store, &id)["priority_sort_order"], json!(12.5));
}
