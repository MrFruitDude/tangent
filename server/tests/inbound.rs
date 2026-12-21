//! The generic inbound endpoint and its per-team tokens.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::compat::Config;
use tangent_server::inbound::INBOUND_USER_ID;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

struct App {
    router: Router,
    store: Arc<Store>,
    token: String,
    admin: String,
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    seed::create_team(&store, &admin, "APP", "Apps", "#111").unwrap();
    let label: Mutation = serde_json::from_value(json!({"entity": "labels", "id": "bug", "kind": "create", "data": {"team_id": team, "name": "Bug"}})).unwrap();
    store.mutate(&admin, None, &[label]).unwrap();
    let token = store.create_token(&admin, "native").unwrap();
    let store = Arc::new(store);
    App { router: router_with(store.clone(), Config::new("http://tangent.test")), store, token, admin }
}

impl App {
    async fn send(&self, method: &str, path: &str, auth: bool, body: &str) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path);
        if auth {
            req = req.header("authorization", format!("Bearer {}", self.token));
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn new_token(&self, team: &str) -> Value {
        let (status, body) = self.send("POST", "/api/inbound-tokens", true, &json!({"team": team, "label": "Sentry"}).to_string()).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body
    }
}

#[tokio::test]
async fn creates_issues_from_json() {
    let app = app();
    let tok = app.new_token("tng").await;
    let secret = tok["token"].as_str().unwrap();
    assert!(secret.starts_with("tangent_in_"));
    assert_eq!(tok["url"], format!("http://tangent.test/api/inbound/{secret}"));
    let path = format!("/api/inbound/{secret}");

    // No content type needed; unknown labels and assignee are reported, not fatal.
    let body = json!({"title": "  Checkout fails with 500  ", "description": "Sentry alert #4411", "team": "TNG", "priority": "urgent",
        "labels": ["bug", "nope"], "assignee": "ADA@example.com"});
    let (status, reply) = app.send("POST", &path, false, &body.to_string()).await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(reply["identifier"], "TNG-1");
    assert_eq!(reply["url"], "http://tangent.test/issue/TNG-1");
    assert_eq!(reply["ignored"], json!({"labels": ["nope"]}));
    let issue = app.store.with_conn(|c| tangent_server::lookup::issue(c, "TNG-1")).unwrap();
    assert_eq!(issue["title"], "Checkout fails with 500");
    assert_eq!(issue["description"], "Sentry alert #4411");
    assert_eq!(issue["priority"], 1);
    assert_eq!(issue["label_ids"], json!(["bug"]));
    assert_eq!(issue["assignee_id"], app.admin);
    assert_eq!(issue["creator_id"], INBOUND_USER_ID);
    assert_eq!(app.store.user(INBOUND_USER_ID).unwrap()["kind"], "system");

    // Just a title is enough; an unknown assignee is ignored.
    let (status, reply) = app.send("POST", &path, false, r#"{"title": "Form submission", "assignee": "who@nowhere.test"}"#).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(reply["identifier"], "TNG-2");
    assert_eq!(reply["ignored"], json!({"assignee": "who@nowhere.test"}));

    // Bad bodies are 400.
    for bad in [
        "not json",
        "[1, 2]",
        r#"{}"#,
        r#"{"title": ""}"#,
        r#"{"title": 42}"#,
        r#"{"title": "x", "priority": 9}"#,
        r#"{"title": "x", "description": 5}"#,
        r#"{"title": "x", "labels": "bug"}"#,
        r#"{"title": "x", "team": "APP"}"#,
    ] {
        let (status, reply) = app.send("POST", &path, false, bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {reply}");
        assert!(reply["error"]["message"].is_string());
    }

    // Unknown tokens are 404, whatever the body.
    assert_eq!(app.send("POST", "/api/inbound/tangent_in_unknown", false, r#"{"title": "x"}"#).await.0, StatusCode::NOT_FOUND);
    assert_eq!(app.send("POST", "/api/inbound/tangent_in_unknown", false, "garbage").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn members_manage_tokens() {
    let app = app();
    assert_eq!(app.send("POST", "/api/inbound-tokens", false, r#"{"team": "TNG"}"#).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.send("GET", "/api/inbound-tokens", false, "").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.send("POST", "/api/inbound-tokens", true, r#"{"team": "NOPE"}"#).await.0, StatusCode::BAD_REQUEST);

    let tng = app.new_token("TNG").await;
    let apps = app.new_token("Apps").await;
    assert_eq!(apps["team_key"], "APP");
    let (status, list) = app.send("GET", "/api/inbound-tokens", true, "").await;
    assert_eq!(status, StatusCode::OK);
    let tokens = list["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 2);
    assert!(tokens.iter().all(|t| t.get("token").is_none() && t.get("token_hash").is_none()), "secrets are never listed");
    assert_eq!(tokens[0]["label"], "Sentry");

    // A token files into its own team.
    let path = format!("/api/inbound/{}", apps["token"].as_str().unwrap());
    let (status, reply) = app.send("POST", &path, false, r#"{"title": "From the apps form"}"#).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(reply["identifier"], "APP-1");
    let (_, list) = app.send("GET", "/api/inbound-tokens", true, "").await;
    assert!(list["tokens"].as_array().unwrap().iter().any(|t| t["team_key"] == "APP" && t["last_used_at"].is_string()));

    // Revoked tokens stop working.
    let id = tng["id"].as_str().unwrap();
    assert_eq!(app.send("DELETE", &format!("/api/inbound-tokens/{id}"), false, "").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.send("DELETE", &format!("/api/inbound-tokens/{id}"), true, "").await.0, StatusCode::NO_CONTENT);
    assert_eq!(app.send("DELETE", &format!("/api/inbound-tokens/{id}"), true, "").await.0, StatusCode::NOT_FOUND);
    let path = format!("/api/inbound/{}", tng["token"].as_str().unwrap());
    assert_eq!(app.send("POST", &path, false, r#"{"title": "x"}"#).await.0, StatusCode::NOT_FOUND);
}

/// A Vercel comment delivery to `/api/inbound/<token>/vercel`, signed with `secret` (hex
/// HMAC-SHA1 of the body in `x-vercel-signature`). Returns the status.
async fn vercel_delivery(app: &App, token: &str, thread: &str, secret: &str) -> StatusCode {
    use hmac::Mac;
    let body = json!({
        "id": format!("evt_{thread}"), "type": "comment.created", "createdAt": 1_765_270_000_000i64,
        "payload": {
            "thread": {"id": thread, "url": format!("https://vercel.com/acme/web/comments/{thread}"), "page": {"url": "https://web-acme.vercel.app/pricing"}},
            "comment": {"text": format!("Button overlaps the price ({thread})"), "author": {"name": "Priya"}},
            "deployment": {"url": "web-acme.vercel.app", "meta": {}}
        }
    })
    .to_string();
    let mut mac = hmac::Hmac::<sha1::Sha1>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    let sig: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/inbound/{token}/vercel"))
        .header("content-type", "application/json")
        .header("x-vercel-signature", sig)
        .body(Body::from(body))
        .unwrap();
    app.router.clone().oneshot(req).await.unwrap().status()
}

/// Rotating an address's signing secret keeps its token and URL: the vendor only takes the new
/// secret. The old secret stops working at once, and the change is audited without the secret.
#[tokio::test]
async fn an_address_signing_secret_rotates_in_place() {
    let app = app();
    let (status, tok) = app.send("POST", "/api/inbound-tokens", true, &json!({"team": "TNG", "label": "Vercel previews", "signing_secret": "old-vercel-secret"}).to_string()).await;
    assert_eq!(status, StatusCode::CREATED, "{tok}");
    let (id, token, url) = (tok["id"].as_str().unwrap(), tok["token"].as_str().unwrap(), tok["url"].clone());
    assert_eq!(vercel_delivery(&app, token, "th_1", "old-vercel-secret").await, StatusCode::CREATED);

    let path = format!("/api/inbound-tokens/{id}/signing-secret");
    assert_eq!(app.send("PUT", &path, false, r#"{"signing_secret": "new-vercel-secret"}"#).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.send("PUT", &path, true, r#"{"signing_secret": "short"}"#).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(app.send("PUT", "/api/inbound-tokens/nope/signing-secret", true, "{}").await.0, StatusCode::NOT_FOUND);
    let (status, rotated) = app.send("PUT", &path, true, r#"{"signing_secret": "new-vercel-secret"}"#).await;
    assert_eq!(status, StatusCode::OK, "{rotated}");
    assert_eq!((rotated["id"].as_str(), rotated["signed"].as_bool(), rotated["signing_secret"].as_str()), (Some(id), Some(true), Some("new-vercel-secret")));
    // Same token, same URL: the old secret no longer verifies, the new one does.
    assert_eq!(vercel_delivery(&app, token, "th_2", "old-vercel-secret").await, StatusCode::UNAUTHORIZED);
    assert_eq!(vercel_delivery(&app, token, "th_3", "new-vercel-secret").await, StatusCode::CREATED);
    let (_, list) = app.send("GET", "/api/inbound-tokens", true, "").await;
    let listed = list["tokens"].as_array().unwrap().iter().find(|t| t["id"] == id).unwrap().clone();
    assert_eq!(listed["signed"], true);
    assert_eq!(url, format!("http://tangent.test/api/inbound/{token}"));

    // `{}`: the server makes one, shown once.
    let (status, made) = app.send("PUT", &path, true, "{}").await;
    assert_eq!(status, StatusCode::OK);
    let made = made["signing_secret"].as_str().unwrap().to_string();
    assert!(made.len() >= 32, "{made}");
    assert_eq!(vercel_delivery(&app, token, "th_4", "new-vercel-secret").await, StatusCode::UNAUTHORIZED);
    assert_eq!(vercel_delivery(&app, token, "th_5", &made).await, StatusCode::CREATED);

    // Audited twice, never with the secret.
    let audits: Vec<String> = app.store.with_conn(|c| {
        c.prepare("SELECT data FROM audit_events WHERE type = 'integration.inbound_secret_rotated' AND target_id = ?1").unwrap().query_map([id], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap).collect()
    });
    assert_eq!(audits.len(), 2);
    assert!(audits.iter().all(|d| !d.contains("vercel-secret") && !d.contains(&made)), "{audits:?}");
}
