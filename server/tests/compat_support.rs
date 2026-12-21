//! `GET /api/graphql-support` (API-17): which fields of the schema Tangent answers, which are
//! always empty, and which types it has records for. The TypeScript SDK generator selects only
//! answered fields from it.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use tangent_server::compat::{self, Config};
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

#[tokio::test]
async fn the_support_report_lists_answered_and_empty_fields() {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada", Some("ada@example.com"), "#111").unwrap();
    seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    let key = compat::create_personal_key(&store, &admin, "t").unwrap();
    let router = router_with(Arc::new(store), Config::new("http://tangent.test"));

    let res = router.clone().oneshot(Request::get("/api/graphql-support").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let res = router.oneshot(Request::get("/api/graphql-support").header(header::AUTHORIZATION, key).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let v: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let has = |ty: &str, list: &str, field: &str| v["types"][ty][list].as_array().is_some_and(|a| a.iter().any(|f| f == field));
    assert!(has("Issue", "answered", "title") && has("Issue", "answered", "team") && has("Issue", "answered", "labels"));
    assert!(has("Project", "answered", "status") && has("Cycle", "answered", "progress"));
    assert!(has("Organization", "answered", "name"));
    assert!(has("Team", "empty", "cycleLockToActive"), "not applicable: always false");
    // Issue history is answered since analytics-clients (`compat/analytics.rs`).
    assert!(has("Issue", "answered", "history") && has("Cycle", "answered", "scopeHistory"));
    assert!(!has("Issue", "answered", "documentContent") && !has("Issue", "empty", "documentContent"), "unsupported fields are in neither list");
    assert!(v["types"].get("Roadmap").is_none(), "types Tangent has no records for are left out");
    // Pages are answered since docs-collab (agents edit them with `documentUpdate`).
    assert!(has("Document", "answered", "content") && has("Document", "answered", "title"));
}
