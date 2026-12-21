//! Chat tests use the same private repository. The fixture answers only after the
//! contents request and a subsequent model request containing the returned source.
use super::App;
use base64::Engine;
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode, Uri},
};
use serde_json::{Value, json};

pub const ANSWER: &str = "sync.rs uses a retry limit of 17.";
pub const REFUSAL: &str = "No code access here.";

async fn respond(uri: Uri, headers: HeaderMap, body: String) -> Json<Value> {
    if uri.path().ends_with("/messages") {
        let request: Value = serde_json::from_str(&body).unwrap();
        let tools = request["tools"].as_array().unwrap();
        let content = if !tools.iter().any(|t| t["name"] == "code_intelligence") {
            json!({"type":"text","text":REFUSAL})
        } else if request["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .to_string()
            .contains("const RETRIES: usize = 17;")
        {
            json!({"type":"text","text":ANSWER})
        } else {
            json!({"type":"tool_use","name":"code_intelligence","id":"toolu_read",
                   "input":{"action":"read","repo":"github.com/acme/app","path":"sync.rs"}})
        };
        let reason = if content["type"] == "text" { "end_turn" } else { "tool_use" };
        return Json(json!({"content":[content],"stop_reason":reason,"usage":{"input_tokens":10,"output_tokens":5}}));
    }
    if uri.path() == "/app/installations/7/access_tokens" {
        return Json(json!({"token":"chat-installation","expires_at":"2099-01-01T00:00:00Z"}));
    }
    assert_eq!(uri.path(), "/repos/acme/app/contents/sync.rs");
    assert_eq!(headers["authorization"], "Bearer chat-installation");
    Json(json!({"type":"file","encoding":"base64","content":base64::engine::general_purpose::STANDARD.encode("const RETRIES: usize = 17;")}))
}

pub async fn setup(app: &App) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, Router::new().fallback(respond)).await.unwrap() });
    app.store.set_allow_private_outbound(true);
    let put = |path, value| app.api("PUT", path, &app.admin_token, Some(value));
    let ai = json!({"kind":"anthropic","api_key":"sk-test","base_url":url});
    assert_eq!(app.api("POST", "/api/ai/providers", &app.admin_token, Some(ai)).await.0, StatusCode::CREATED);
    let key = std::process::Command::new("openssl").args(["genrsa", "2048"]).output().unwrap();
    let host = json!({"kind":"github","app_id":"4242","app_slug":"tangent-test",
                      "private_key":String::from_utf8(key.stdout).unwrap(),"webhook_secret":"fake","api_url":url});
    assert_eq!(put("/api/github/hosts", host).await.0, StatusCode::OK);
    app.store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO github_installations (id, installation_id, account_login, repository_selection, repositories, created_at, updated_at, host)
         VALUES ('gi1', 7, 'acme', 'selected', ?1, '2026-12-01', '2026-12-01', 'github.com')",
                [json!([{"full_name":"acme/app","private":true}]).to_string()],
            )
        })
        .unwrap();
    assert_eq!(
        put("/api/github/code-access", json!({"repo":"acme/app","enabled":true})).await.0,
        StatusCode::OK
    );
}

pub async fn policy(app: &App, slack: bool, teams: bool) {
    let value = json!({"enabled":true,"slack":slack,"teams":teams,"all_repositories":true,"repositories":[],"extend":true,"extend_all":true,"shared":[]});
    let result = app
        .api("PUT", "/api/agent/settings", &app.admin_token, Some(json!({"code_intelligence":value})))
        .await;
    assert_eq!(result.0, StatusCode::OK, "{}", result.1);
}
