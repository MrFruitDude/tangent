//! INS-04 and INS-08: the Insights panel's state history (`insights.rs`). Burn-up charts and
//! "time in triage" need each issue's status over time, which only the op log has; the client
//! asks for the issues its view shows and gets their status changes, oldest first.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const HOUR_MS: i64 = 60 * 60 * 1000;
const T0: i64 = 1_800_000_000_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) {
    store.mutate(actor, None, &[m(entity, id, kind, data)]).map_err(|e| e.message).unwrap();
}

async fn post(store: Arc<Store>, user: &str, body: Value) -> (StatusCode, Value) {
    let token = store.create_token(user, "native").unwrap();
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    let req = Request::builder()
        .method("POST")
        .uri("/api/insights/state-history")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = router.oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn state_history_lists_each_status_change_from_the_op_log_for_issues_the_viewer_sees() {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let ann = store.create_user("Ann", Some("ann@example.com"), "#123").unwrap();
    auth::set_role(&store, &ann, "owner").unwrap();
    let bob = store.create_user("Bob", Some("bob@example.com"), "#123").unwrap();
    auth::set_role(&store, &bob, "member").unwrap();
    let (eng, states) = seed::create_team(&store, &ann, "ENG", "Engineering", "#000").unwrap();
    let (sec, sec_states) = seed::create_team(&store, &ann, "SEC", "Secret", "#000").unwrap();
    one(&store, &ann, "teams", &sec, "update", json!({"private": true}));
    one(&store, &ann, "team_members", "bob-eng", "create", json!({"team_id": eng, "user_id": bob}));
    let state = |n: &str| states.iter().find(|(name, _)| name == n).unwrap().1.clone();

    // Filed into triage, accepted an hour later, renamed (not a status change), started, done.
    one(&store, &ann, "issues", "a", "create", json!({"team_id": eng, "title": "Crash", "state_id": state("Triage")}));
    store.set_now(Some(T0 + HOUR_MS));
    one(&store, &ann, "issues", "a", "update", json!({"state_id": state("Todo")}));
    store.set_now(Some(T0 + 2 * HOUR_MS));
    one(&store, &ann, "issues", "a", "update", json!({"title": "Crash on save"}));
    store.set_now(Some(T0 + 30 * HOUR_MS));
    one(&store, &ann, "issues", "a", "update", json!({"state_id": state("In Progress")}));
    store.set_now(Some(T0 + 50 * HOUR_MS));
    one(&store, &ann, "issues", "a", "update", json!({"state_id": state("Done")}));
    one(&store, &ann, "issues", "s", "create", json!({"team_id": sec, "title": "Secret", "state_id": sec_states[2].1}));
    let store = Arc::new(store);

    let (status, body) = post(store.clone(), &bob, json!({"issue_ids": ["a", "s", "missing"]})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let a = body["issues"]["a"].as_array().expect("Bob sees ENG's issue");
    let steps: Vec<(i64, String)> = a.iter().map(|e| (tangent_server::time::parse_ts(e["at"].as_str().unwrap()).unwrap() - T0, e["state_id"].as_str().unwrap().to_string())).collect();
    assert_eq!(
        steps,
        vec![(0, state("Triage")), (HOUR_MS, state("Todo")), (30 * HOUR_MS, state("In Progress")), (50 * HOUR_MS, state("Done"))],
        "one entry per status change; the rename is not one"
    );
    assert!(body["issues"].get("s").is_none(), "an issue in a private team Bob is not in is left out: {body}");
    assert!(body["issues"].get("missing").is_none());

    // Ann is in SEC (she created it) and sees both.
    let (_, all) = post(store.clone(), &ann, json!({"issue_ids": ["a", "s"]})).await;
    assert_eq!(all["issues"]["s"].as_array().map(Vec::len), Some(1));
}

#[tokio::test]
async fn state_history_refuses_oversized_requests_and_needs_a_sign_in() {
    let store = Arc::new(Store::open_memory().unwrap());
    let ann = store.create_user("Ann", Some("ann@example.com"), "#123").unwrap();
    auth::set_role(&store, &ann, "owner").unwrap();
    let ids: Vec<String> = (0..5001).map(|i| format!("i{i}")).collect();
    let (status, _) = post(store.clone(), &ann, json!({"issue_ids": ids})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "at most 5000 issues per request");

    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    let req = Request::builder().method("POST").uri("/api/insights/state-history").header("content-type", "application/json").body(Body::from("{\"issue_ids\":[]}")).unwrap();
    assert_eq!(router.oneshot(req).await.unwrap().status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_demo_workspace_has_weeks_of_status_history_for_burn_up_charts() {
    // Exercise all alignments between the demo window and the weekly cycle boundary.
    for offset in 0..7 {
        let store = Store::open_memory().unwrap();
        store.set_now(Some(T0 + offset * 24 * HOUR_MS));
        let admin = store.create_user("Admin", None, "#000").unwrap();
        auth::set_role(&store, &admin, "owner").unwrap();
        seed::demo(&store, &admin).unwrap();
        let ids: Vec<String> = store.bootstrap().unwrap()["entities"]["issues"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap().to_string()).collect();
        let store = Arc::new(store);
        let (status, body) = post(store, &admin, json!({"issue_ids": ids})).await;
        assert_eq!(status, StatusCode::OK);
        let moved = body["issues"].as_object().unwrap().values().filter(|v| v.as_array().unwrap().len() >= 3).count();
        assert!(moved >= 5, "several demo issues went Todo → In Progress → Done, got {moved} at offset {offset}");
    }
}
