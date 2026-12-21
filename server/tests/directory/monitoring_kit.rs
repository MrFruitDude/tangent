//! A local mock of every monitoring vendor's REST API (Sentry, Honeybadger, Spike, Flare,
//! Rollbar, Datadog, Highlight), each under its own path prefix. It checks each vendor's auth
//! header, answers the calls the connectors make with the documented shapes, and records every
//! request so the tests assert the exact write-back calls. Nothing reaches a real vendor.

#![allow(dead_code)]

use crate::kit::*;
use axum::Router;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use base64::Engine;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct Call {
    pub method: String,
    pub path: String,
    pub query: String,
    pub body: Value,
}

pub struct Mock {
    pub base: String,
    pub calls: Arc<Mutex<Vec<Call>>>,
}

impl Mock {
    /// Calls that changed something (not GETs), as `"METHOD /path body"`.
    pub fn writes(&self) -> Vec<String> {
        self.calls.lock().unwrap().iter().filter(|c| c.method != "GET").map(|c| format!("{} {} {}", c.method, c.path, c.body)).collect()
    }

    pub fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }

    pub fn find(&self, method: &str, path: &str) -> Option<Call> {
        self.calls.lock().unwrap().iter().find(|c| c.method == method && c.path == path).cloned()
    }
}

pub const SENTRY_TOKEN: &str = "sn-token";
pub const SENTRY_SECRET: &str = "sentry-client-secret";

pub async fn start() -> Mock {
    let calls: Arc<Mutex<Vec<Call>>> = Arc::new(Mutex::new(vec![]));
    let seen = calls.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: String| {
        let seen = seen.clone();
        async move {
            let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let path = uri.path().to_string();
            let query = uri.query().unwrap_or_default().to_string();
            seen.lock().unwrap().push(Call { method: method.to_string(), path: path.clone(), query: query.clone(), body: serde_json::from_str(&body).unwrap_or(Value::Null) });
            let reply = |s: StatusCode, v: Value| (s, [("content-type", "application/json")], v.to_string());
            // A refused key answers with text that must never reach Tangent's users.
            let refused = || reply(StatusCode::UNAUTHORIZED, json!({"error": "VENDOR-SECRET-BODY bad key"}));
            let get = method == Method::GET;
            if let Some(rest) = path.strip_prefix("/hb") {
                if h("authorization") != format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("hb-key:")) {
                    return refused();
                }
                if rest == "/v2/projects" {
                    return reply(StatusCode::OK, json!({"results": [{"id": 1001, "name": "Billing API"}]}));
                }
                return reply(StatusCode::OK, json!({"id": 1}));
            }
            if let Some(rest) = path.strip_prefix("/spike") {
                if h("x-api-key") != "sp-key" {
                    return refused();
                }
                if rest == "/teams/get-all-teams" && get {
                    return reply(StatusCode::OK, json!({"teams":[{"_id": "64aa00000000000000000001", "uid":"ops", "name": "Ops"}]}));
                }
                if h("x-team-id") != "64aa00000000000000000001" {
                    return refused();
                }
                if rest == "/incidents/ops-116" && get {
                    return reply(StatusCode::OK, json!({"incident":{"counterId":"ops-116","message":"CPU saturation","status":"ACK"}}));
                }
                if rest == "/incidents/ops-116/notes/list" && get {
                    return reply(StatusCode::OK, json!({"success":true,"incident":{"counterId":"ops-116"},"notes":[
                        {"_id":"note1","author":{"name":"Ravi"},"content":"Investigating **CPU**."},
                        {"_id":"note2","archived":true,"content":"hidden"},
                        {"_id":"note3","content":"From Tangent issue TNG-1, comment by Ada Admin: echoed"}
                    ]}));
                }
                if rest == "/incidents/ops-116/notes" && method == Method::POST {
                    return reply(StatusCode::OK, json!({"success":true,"note":{"_id":"new-note"}}));
                }
                return reply(StatusCode::OK, json!({"success": true, "incidents": [{"counterId": "ops-116"}]}));
            }
            if let Some(rest) = path.strip_prefix("/flare") {
                if h("authorization") != "Bearer fl-key" {
                    return refused();
                }
                if rest == "/api/projects" {
                    return reply(StatusCode::OK, json!({"data": [{"id": 77, "name": "Shop", "team": {"name": "Acme"}}]}));
                }
                return reply(if rest.ends_with("/notes") { StatusCode::CREATED } else { StatusCode::OK }, json!({"id": 4242}));
            }
            if path.starts_with("/rb") {
                if h("x-rollbar-access-token") != "rb-key" {
                    return refused();
                }
                return reply(StatusCode::OK, json!({"err": 0, "result": {}}));
            }
            if let Some(rest) = path.strip_prefix("/dd") {
                if h("dd-api-key") != "dd-key" || h("dd-application-key") != "dd-app" {
                    return refused();
                }
                if rest == "/api/v1/validate" {
                    return reply(StatusCode::OK, json!({"valid": true}));
                }
                return reply(StatusCode::OK, json!({"data": {"type": "case"}}));
            }
            if path.starts_with("/hl") {
                if h("authorization") != "Bearer hl-key" {
                    return refused();
                }
                return reply(StatusCode::OK, json!({"data": {"ok": true}}));
            }
            if let Some(rest) = path.strip_prefix("/sentry") {
                if rest.ends_with("/authorizations/") {
                    return reply(StatusCode::CREATED, json!({"token": SENTRY_TOKEN, "refreshToken": "sn-refresh", "expiresAt": "2099-01-01T00:00:00.000Z"}));
                }
                if h("authorization") != format!("Bearer {SENTRY_TOKEN}") {
                    return refused();
                }
                if rest == "/api/0/organizations/acme/" {
                    return reply(StatusCode::OK, json!({"slug": "acme", "name": "Acme"}));
                }
                if rest.starts_with("/api/0/organizations/acme/members/") {
                    let found = if query.contains("sam%40example.com") { json!([{"email": "sam@example.com", "user": {"id": "42", "email": "sam@example.com"}}]) } else { json!([]) };
                    return reply(StatusCode::OK, found);
                }
                if rest.ends_with("/external-issues/") && get {
                    return reply(StatusCode::OK, json!([{"id": "88", "issueId": "1170820242", "webUrl": "http://elsewhere/issue/OTHER-1"}, {"id": "89", "issueId": "1170820242", "webUrl": "http://tangent.test/issue/TNG-2"}]));
                }
                if rest.ends_with("/external-issues/") {
                    return reply(StatusCode::CREATED, json!({"id": "77"}));
                }
                if rest.starts_with("/api/0/organizations/acme/issues/") && get {
                    return reply(StatusCode::OK, fixture_json("monitoring/sentry-issue.json"));
                }
                if method == Method::DELETE {
                    return (StatusCode::NO_CONTENT, [("content-type", "application/json")], String::new());
                }
                return reply(StatusCode::OK, json!({}));
            }
            reply(StatusCode::NOT_FOUND, json!({"detail": "not found"}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Mock { base: format!("http://{addr}"), calls }
}

/// Connect a vendor as Ada: `(status, body)`.
pub async fn connect(s: &Server, vendor: &str, body: Value) -> (u16, Value) {
    let res = s.http.post(format!("{}/api/monitoring/{vendor}/connection", s.base)).bearer_auth(&s.token).body(body.to_string()).send().await.unwrap();
    let status = res.status().as_u16();
    (status, body_json(res).await)
}

/// Run the write-back once.
pub async fn write_back(s: &Server) -> usize {
    tangent_server::monitoring::writeback::dispatch_pending(&s.store, &s.base).await
}

/// Move an issue (identifier) to the first state of a type, as Ada in the app.
pub fn move_to(s: &Server, r: &str, ty: &str) {
    let id = s.issue(r)["id"].as_str().unwrap().to_string();
    s.native(&[m("issues", &id, "update", json!({"state_id": s.state(ty)}))]);
}

pub fn comment(s: &Server, r: &str, body: &str) {
    let id = s.issue(r)["id"].as_str().unwrap().to_string();
    s.native(&[m("comments", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": id, "body": body}))]);
}

/// The issue's vendor links: `(source, external_id, url)`.
pub fn records(s: &Server, r: &str) -> Vec<(String, String, String)> {
    let id = s.issue(r)["id"].as_str().unwrap().to_string();
    s.attachments(&id)
        .iter()
        .filter(|a| a["external_id"].is_string())
        .map(|a| (a["source"].as_str().unwrap_or("").to_string(), a["external_id"].as_str().unwrap_or("").to_string(), a["url"].as_str().unwrap_or("").to_string()))
        .collect()
}

pub fn state_type(s: &Server, r: &str) -> String {
    crate::alerts::state_type(s, r)
}
