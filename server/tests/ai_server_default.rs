//! AI-21: the server operator's provider (`TANGENT_AI_*`) is the self-hosted "platform billing".
//! A workspace connection takes over its model family; switching it off goes back to the server
//! default. Its test runs in a process of its own, since it sets environment variables.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::{Store, router_full};
use tower::ServiceExt;

#[path = "shared/alone.rs"]
mod alone;

async fn mock() -> (String, Arc<Mutex<Vec<String>>>) {
    let keys = Arc::new(Mutex::new(vec![]));
    let k = keys.clone();
    let app = Router::new().fallback(move |headers: HeaderMap| {
        let k = k.clone();
        async move {
            k.lock().unwrap().push(headers.get("x-api-key").and_then(|v| v.to_str().ok()).unwrap_or("").to_string());
            axum::Json(json!({"content": [{"type": "text", "text": "ok"}], "usage": {"input_tokens": 10, "output_tokens": 5}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), keys)
}

async fn send(router: &Router, token: &str, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = router.clone().oneshot(req).await.unwrap();
    let s = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn switching_a_connection_off_returns_to_the_server_default() {
    if alone::again(module_path!(), "switching_a_connection_off_returns_to_the_server_default") {
        return;
    }
    let (base, keys) = mock().await;
    // SAFETY: this test has a process of its own, so nothing reads the environment concurrently.
    unsafe {
        std::env::set_var("TANGENT_AI_PROVIDER", "anthropic");
        std::env::set_var("TANGENT_AI_BASE_URL", &base);
        std::env::set_var("TANGENT_AI_API_KEY", "operator-key");
        std::env::set_var("TANGENT_AI_MODEL", "claude-sonnet-5-5");
        // The workspace's own connection below points at the loopback mock too, which the
        // operator allows (the operator's default itself is never checked).
        std::env::set_var("TANGENT_ALLOW_PRIVATE_OUTBOUND", "1");
    }
    let store = Store::open_memory().unwrap();
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let token = store.create_token(&owner, "native").unwrap();
    let (mailer, _) = Mailer::capture();
    let router = router_full(Arc::new(store), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));

    let (_, s) = send(&router, &token, "GET", "/api/ai/settings", json!({})).await;
    assert_eq!(s["families"][0], json!({"family": "anthropic", "source": "server", "provider_id": null}));
    assert_eq!((s["resolved"]["model"].as_str(), s["resolved"]["source"].as_str()), (Some("claude-sonnet-5-5"), Some("server")));
    assert_eq!(s["server_default"]["kind"], "anthropic");
    let (st, v) = send(&router, &token, "POST", "/api/ai/run", json!({"feature": "coding", "prompt": "a"})).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["model"], "claude-sonnet-5-5");

    // The workspace's own key takes over the family...
    let (_, v) = send(&router, &token, "POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "workspace-key", "base_url": base})).await;
    let id = v["id"].as_str().unwrap().to_string();
    send(&router, &token, "POST", "/api/ai/run", json!({"feature": "coding", "prompt": "b"})).await;
    // ...and switching it off goes back to the operator's provider.
    let (_, v) = send(&router, &token, "PATCH", &format!("/api/ai/providers/{id}"), json!({"enabled": false})).await;
    assert_eq!(v["settings"]["families"][0]["source"], "server");
    send(&router, &token, "POST", "/api/ai/run", json!({"feature": "coding", "prompt": "c"})).await;
    assert_eq!(*keys.lock().unwrap(), vec!["operator-key", "workspace-key", "operator-key"]);
}
