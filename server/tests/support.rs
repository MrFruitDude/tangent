//! Support connectors (`support/`): Zendesk, Intercom and Front (INT-46 to INT-59).
//!
//! Every vendor call goes to a local mock of that vendor's REST API, which serves the recorded
//! fixtures in `tests/fixtures/support/` and records each request, so the tests assert the exact
//! calls (notes, reopens, links). The sidebar app's requests are made the way the hosted page
//! makes them: Bearer the agent's sidebar token (exchanged from their own Tangent key) and the
//! ticket context the help desk signs for that ticket (`App::http` does both; `App::raw` sends
//! exactly what it is given).

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

#[path = "shared/agents.rs"]
mod template_agents;

#[derive(Clone, Debug)]
struct Call {
    method: String,
    path: String,
    auth: String,
    version: String,
    body: Value,
}

type Calls = Arc<Mutex<Vec<Call>>>;
/// How many of the next vendor writes the mock answers with 503 (a transient failure).
type Failing = Arc<Mutex<usize>>;

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/support/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

const ZENDESK_AUTH: &str = "Basic YWRtaW5AYWNtZS5jb20vdG9rZW46emQtdG9rZW4="; // admin@acme.com/token:zd-token

/// One mock for all three vendors: Zendesk under `/z`, Intercom under `/i`, Front under `/f`.
async fn mock_vendors() -> (String, Calls, Failing) {
    let calls: Calls = Arc::new(Mutex::new(vec![]));
    let failing: Failing = Arc::new(Mutex::new(0));
    let seen = calls.clone();
    let fail = failing.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: String| {
        let seen = seen.clone();
        let fail = fail.clone();
        async move {
            let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let path = uri.path().to_string();
            seen.lock().unwrap().push(Call { method: method.to_string(), path: path.clone(), auth: h("authorization"), version: h("intercom-version"), body: serde_json::from_str(&body).unwrap_or(Value::Null) });
            let reply = |s: StatusCode, v: Value| (s, [("content-type", "application/json")], v.to_string());
            if method != Method::GET {
                let mut f = fail.lock().unwrap();
                if *f > 0 {
                    *f -= 1;
                    return reply(StatusCode::SERVICE_UNAVAILABLE, json!({"error": "try again"}));
                }
            }
            // A refused key answers with text that must never reach Tangent's users.
            let refused = || reply(StatusCode::UNAUTHORIZED, json!({"error": "Couldn't authenticate you VENDOR-SECRET-BODY"}));
            if let Some(rest) = path.strip_prefix("/z") {
                if h("authorization") != ZENDESK_AUTH {
                    return refused();
                }
                if rest == "/api/v2/organizations.json" {
                    return reply(StatusCode::OK, json!({"organizations":[{"id":90,"name":"Acme","domain_names":["acme.test"],"organization_fields":{"stage":"Renewing"}}]}));
                }
                if rest == "/api/v2/users/me.json" {
                    return reply(StatusCode::OK, json!({"user": {"id": 7, "email": "admin@acme.com"}}));
                }
                if let Some(t) = rest.strip_prefix("/api/v2/tickets/") {
                    let id = t.split(['/', '.']).next().unwrap_or_default().to_string();
                    if id == "404" {
                        return reply(StatusCode::NOT_FOUND, json!({"error": "RecordNotFound"}));
                    }
                    if method == Method::PUT {
                        return reply(StatusCode::OK, json!({"ticket": {"id": id, "status": "open"}}));
                    }
                    if t.contains("/comments") {
                        return reply(StatusCode::OK, fixture("zendesk_comments"));
                    }
                    let mut f = fixture("zendesk_ticket");
                    f["ticket"]["id"] = json!(id.parse::<i64>().unwrap_or(0));
                    f["ticket"]["subject"] = json!(format!("{} ({id})", f["ticket"]["subject"].as_str().unwrap()));
                    return reply(StatusCode::OK, f);
                }
            }
            if let Some(rest) = path.strip_prefix("/i") {
                if h("authorization") != "Bearer ic-token" || h("intercom-version").is_empty() {
                    return refused();
                }
                if rest == "/companies/list" && method == Method::POST {
                    if uri.query().unwrap_or_default().starts_with("page=1&") {
                        return reply(StatusCode::OK, json!({"pages":{"total_pages":2,"next":"2"},"data":[{"company_id":"other","name":"Unknown","website":"other.test"}]}));
                    }
                    return reply(StatusCode::OK, json!({"pages":{"total_pages":2},"data":[{
                        "company_id":"i77","name":"Acme Group","website":"https://www.acme.test","size":35,"monthly_spend":2000,
                        "custom_attributes":{"rep":"maya@example.com","tier":"Premier"}
                    }]}));
                }
                match rest {
                    "/me" => return reply(StatusCode::OK, fixture("intercom_me")),
                    "/contacts/c1" => return reply(StatusCode::OK, fixture("intercom_contact")),
                    "/companies/co1" => return reply(StatusCode::OK, fixture("intercom_company")),
                    _ => {}
                }
                if let Some(c) = rest.strip_prefix("/conversations/") {
                    if c.ends_with("/reply") || c.ends_with("/parts") {
                        return reply(StatusCode::OK, json!({"type": "conversation", "id": c.split('/').next()}));
                    }
                    let mut f = fixture("intercom_conversation");
                    f["id"] = json!(c);
                    return reply(StatusCode::OK, f);
                }
            }
            if let Some(rest) = path.strip_prefix("/f") {
                if h("authorization") != "Bearer fr-token" {
                    return refused();
                }
                if rest == "/accounts" {
                    return reply(StatusCode::OK,json!({"_results":[{"id":"acc_1","name":"Acme","domains":["acme.test","new.test"],"custom_fields":{"Seats":99}}]}));
                }
                if rest == "/me" {
                    return reply(StatusCode::OK, fixture("front_me"));
                }
                // Teammates by email alias, and the inboxes a teammate and a conversation are in:
                // Maya works the inbox inb_1 (cnv_1); cnv_9 is in inb_9.
                if let Some(t) = rest.strip_prefix("/teammates/") {
                    return match t {
                        "alt:email:maya@example.com" => reply(StatusCode::OK, json!({"id": "tea_1", "email": "maya@example.com"})),
                        "tea_1/inboxes" => reply(StatusCode::OK, json!({"_results": [{"id": "inb_1"}, {"id": "inb_2"}]})),
                        _ => reply(StatusCode::NOT_FOUND, json!({"_error": {"status": 404}})),
                    };
                }
                if let Some(c) = rest.strip_prefix("/conversations/")
                    && let Some(id) = c.strip_suffix("/inboxes")
                {
                    let inbox = if id == "cnv_1" { "inb_1" } else { "inb_9" };
                    return reply(StatusCode::OK, json!({"_results": [{"id": inbox}]}));
                }
                if let Some(c) = rest.strip_prefix("/conversations/") {
                    let id = c.split('/').next().unwrap_or_default();
                    if c.ends_with("/messages") {
                        return reply(StatusCode::OK, fixture("front_messages"));
                    }
                    if c.ends_with("/comments") {
                        return reply(StatusCode::CREATED, json!({"id": "com_1"}));
                    }
                    if c.ends_with("/links") || method == Method::PATCH {
                        return (StatusCode::NO_CONTENT, [("content-type", "application/json")], String::new());
                    }
                    let mut f = fixture("front_conversation");
                    f["id"] = json!(id);
                    return reply(StatusCode::OK, f);
                }
            }
            reply(StatusCode::NOT_FOUND, json!({"message": "Not Found"}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), calls, failing)
}

/// A model that answers every call with `reply`, recording each prompt.
async fn mock_model(reply: Value) -> (String, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let text = reply.to_string();
    let ai = Router::new().fallback(move |body: String| {
        let s2 = s2.clone();
        let text = text.clone();
        async move {
            s2.lock().unwrap().push(body);
            axum::Json(json!({"content": [{"type": "text", "text": text}], "usage": {"input_tokens": 10, "output_tokens": 10}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, ai).await.unwrap() });
    (format!("http://{addr}"), seen)
}

struct App {
    router: Router,
    store: Arc<Store>,
    admin: String,
    maya: String,
    team: String,
    sup: String,
    token: String,
    maya_token: String,
    guest_token: String,
    outsider_token: String,
    api: String,
    calls: Calls,
    failing: Failing,
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// TNG (triage off) with TNG-1 … TNG-3, SUP (triage on), a private team SEC with SEC-1, Maya a
/// member of TNG and SUP, Olly a member outside SEC, a guest, labels Bug and Customer, and
/// customers switched on.
async fn app() -> App {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let maya = store.create_user("Maya Member", Some("maya@example.com"), "#654321").unwrap();
    tangent_server::auth::set_role(&store, &maya, "member").unwrap();
    let olly = store.create_user("Olly Outsider", Some("olly@example.com"), "#654322").unwrap();
    tangent_server::auth::set_role(&store, &olly, "member").unwrap();
    let guest = store.create_user("Gus Guest", Some("gus@example.com"), "#654323").unwrap();
    tangent_server::auth::set_role(&store, &guest, "guest").unwrap();
    let token = store.create_token(&admin, "test").unwrap();
    let maya_token = store.create_token(&maya, "test").unwrap();
    let outsider_token = store.create_token(&olly, "test").unwrap();
    let guest_token = store.create_token(&guest, "test").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    let (sup, _) = seed::create_team(&store, &admin, "SUP", "Support", "#0a0").unwrap();
    store.mutate(&admin, None, &[m("teams", &sup, "update", json!({"triage_enabled": true})), m("teams", &team, "update", json!({"triage_enabled": false}))]).unwrap();
    for (i, t) in [&team, &sup].iter().enumerate() {
        store.mutate(&admin, None, &[m("team_members", &format!("tm-maya-{i}"), "create", json!({"team_id": t, "user_id": maya}))]).unwrap();
    }
    for n in 1..=3 {
        store.mutate(&admin, None, &[m("issues", &format!("i{n}"), "create", json!({"team_id": team, "title": format!("Sync issue {n}"), "description": "Details."}))]).unwrap();
    }
    let (sec, _) = seed::create_team(&store, &admin, "SEC", "Security", "#f00").unwrap();
    store.mutate(&admin, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    store.mutate(&admin, None, &[m("issues", "s1", "create", json!({"team_id": sec, "title": "Sync key rotation", "description": "Secret."}))]).unwrap();
    store.mutate(&admin, None, &[m("labels", "lbl-bug", "create", json!({"name": "Bug", "color": "#f00"})), m("labels", "lbl-cust", "create", json!({"name": "Customer", "color": "#0f0"}))]).unwrap();
    store.mutate(&admin, None, &[m("customer_settings", "customers", "update", json!({"enabled": true}))]).unwrap();
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (api, calls, failing) = mock_vendors().await;
    let router = router_with(store.clone(), Config::new("http://tangent.test"));
    tangent_server::support::poster::start(&store);
    App { router, store, admin, maya, team, sup, token, maya_token, guest_token, outsider_token, api, calls, failing }
}

/// The shared secrets the help desk sides sign ticket contexts with.
const ZENDESK_APP_SECRET: &str = "zd-app-secret";
const FRONT_APP_SECRET: &str = "fr-app-secret";

fn app_secret(provider: &str) -> &'static str {
    match provider {
        "zendesk" => ZENDESK_APP_SECRET,
        "front" => FRONT_APP_SECRET,
        _ => "ic-secret",
    }
}

/// A ticket context as the help desk side signs it.
fn context_for(provider: &str, ticket: &str, email: Option<&str>, now_ms: i64) -> String {
    let p = tangent_server::support::Provider::parse(provider).unwrap();
    tangent_server::support::sidebar::sign_context(app_secret(provider), p, ticket, email, now_ms / 1000, 600)
}

impl App {
    /// As the hosted sidebar calls: a ticket route gets the person's sidebar token for that
    /// vendor and a context signed for that ticket. (Guests and strangers are sent as given.)
    async fn http(&self, method: &str, path: &str, body: Option<Value>, token: Option<&str>) -> (StatusCode, Value) {
        let parts: Vec<&str> = path.split('?').next().unwrap_or_default().split('/').collect();
        if let (["", "api", "support", provider, "tickets", ticket, ..], Some(t)) = (parts.as_slice(), token)
            && let Some(user) = self.store.authenticate(t)
            && !self.store.with_conn(|c| tangent_server::customers::is_guest(c, &user)).unwrap_or(true)
        {
            let p = tangent_server::support::Provider::parse(provider).unwrap();
            let now = self.store.now_ms();
            let (sidebar, _) = self.store.with_conn(|c| tangent_server::support::sidebar::mint_token(c, &user, p, now)).unwrap();
            let ctx = context_for(provider, ticket, None, now);
            return self.send(method, path, body, Some(&sidebar), Some(&ctx)).await;
        }
        self.send(method, path, body, token, None).await
    }

    /// A JSON body with a bearer token and no context.
    async fn raw_body(&self, method: &str, path: &str, body: Value, token: &str) -> (StatusCode, Value) {
        self.send(method, path, Some(body), Some(token), None).await
    }

    /// Exactly what is given: a bearer token and no context.
    async fn raw(&self, method: &str, path: &str, body: Option<Value>, token: Option<&str>) -> (StatusCode, Value) {
        self.send(method, path, body, token, None).await
    }

    async fn send(&self, method: &str, path: &str, body: Option<Value>, token: Option<&str>, context: Option<&str>) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        if let Some(c) = context {
            req = req.header("x-tangent-context", c);
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// As the admin.
    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.http(method, path, Some(body), Some(&self.token)).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    /// As Maya, the support agent, through the sidebar API.
    async fn agent(&self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.http(method, path, Some(body), Some(&self.maya_token)).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    async fn connect_zendesk(&self) {
        self.ok("POST", "/api/support/zendesk/connection", json!({"subdomain": "acme", "email": "admin@acme.com", "api_token": "zd-token", "app_secret": ZENDESK_APP_SECRET, "api_url": format!("{}/z", self.api)})).await;
    }
    async fn connect_intercom(&self) {
        self.ok("POST", "/api/support/intercom/connection", json!({"access_token": "ic-token", "client_secret": "ic-secret", "api_url": format!("{}/i", self.api)})).await;
    }
    async fn connect_front(&self) {
        self.ok("POST", "/api/support/front/connection", json!({"api_token": "fr-token", "app_secret": FRONT_APP_SECRET, "api_url": format!("{}/f", self.api)})).await;
    }

    fn calls(&self, method: &str, path: &str) -> Vec<Call> {
        self.calls.lock().unwrap().iter().filter(|c| c.method == method && c.path == path).cloned().collect()
    }

    fn writes(&self) -> Vec<Call> {
        self.calls.lock().unwrap().iter().filter(|c| c.method != "GET").cloned().collect()
    }

    fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }

    async fn dispatch(&self) -> usize {
        tangent_server::support::poster::dispatch_pending(&self.store, "http://tangent.test").await
    }

    fn row(&self, entity: &str, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::entity(entity).unwrap(), id)).unwrap().unwrap_or(Value::Null)
    }

    fn sql<T: rusqlite::types::FromSql>(&self, q: &str) -> T {
        self.store.with_conn(|c| c.query_row(q, [], |r| r.get(0))).unwrap()
    }

    fn state(&self, team: &str, ty: &str) -> String {
        self.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 AND COALESCE(locked, 0) = 0 ORDER BY position LIMIT 1", [team, ty], |r| r.get(0))).unwrap()
    }

    fn set_state(&self, issue: &str, ty: &str) {
        let team: String = self.store.with_conn(|c| c.query_row("SELECT team_id FROM issues WHERE id = ?1", [issue], |r| r.get(0))).unwrap();
        let st = self.state(&team, ty);
        self.store.mutate(&self.admin, None, &[m("issues", issue, "update", json!({"state_id": st}))]).unwrap();
    }

    fn comment(&self, issue: &str, body: &str) {
        self.store.mutate(&self.admin, None, &[m("comments", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": issue, "body": body}))]).unwrap();
    }
}

// ---- connecting and settings ---------------------------------------------------------------------

/// Connecting checks the credentials with the vendor; a refusal is reported by status only and
/// never echoes what the vendor wrote. Only people who manage integrations connect or change
/// settings, and each change is audited.
#[tokio::test]
async fn connecting_checks_credentials_and_settings_are_admin_only() {
    let a = app().await;
    let (s, v) = a.http("POST", "/api/support/zendesk/connection", Some(json!({"subdomain": "acme", "email": "admin@acme.com", "api_token": "wrong", "api_url": format!("{}/z", a.api)})), Some(&a.token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.contains("HTTP 401") && !msg.contains("VENDOR-SECRET-BODY"), "{msg}");
    let (s, _) = a.http("POST", "/api/support/zendesk/connection", Some(json!({"subdomain": "acme", "email": "a", "api_token": "zd-token"})), Some(&a.guest_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    a.connect_zendesk().await;
    let v = a.ok("GET", "/api/support/zendesk/settings", json!(null)).await;
    assert_eq!(v["connected"], true);
    assert_eq!(v["connection"]["account"], "acme.zendesk.com");
    assert!(v["connection"].get("credentials").is_none(), "credentials never leave the server: {v}");
    assert_eq!(v["app_url"], "http://tangent.test/support/zendesk/app");
    let (s, _) = a.http("GET", "/api/support/zendesk/settings", None, Some(&a.guest_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, v) = a.http("PUT", "/api/support/zendesk/settings", Some(json!({"reopen_on_comment": "yes"})), Some(&a.token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = a.http("PUT", "/api/support/zendesk/settings", Some(json!({"bogus": true})), Some(&a.token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = a.ok("PUT", "/api/support/zendesk/settings", json!({"reopen_on_comment": true})).await;
    assert_eq!(v["settings"]["reopen_on_comment"], true);
    let kinds: Vec<String> = a.store.with_conn(|c| c.prepare("SELECT type FROM audit_events WHERE type LIKE 'integration.support%' ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect());
    assert_eq!(kinds, vec!["integration.support_connected", "integration.support_settings_changed"]);
    let (s, _) = a.http("GET", "/api/support/nope/settings", None, Some(&a.token)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // The hosted sidebar app is served for each vendor.
    let res = a.router.clone().oneshot(Request::get("/support/front/app?conversation=cnv_1").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let html = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(html.contains("Tangent for Front") && html.contains("/api/support/\" + provider") && !html.contains("{{"), "{}", &html[..200]);
}

// ---- Zendesk ----------------------------------------------------------------------------------

/// INT-46: the Zendesk sidebar files an issue from a ticket with team, priority, assignee,
/// labels and, optionally, the ticket text (with its images), in the agent's name. A team with
/// triage gets it in Triage. The ticket is linked and the sidebar lists the issue.
#[tokio::test]
async fn int46_zendesk_sidebar_files_an_issue_with_fields_and_ticket_text() {
    let a = app().await;
    a.connect_zendesk().await;
    // Title and team are required; guests and strangers are refused.
    let (s, v) = a.http("POST", "/api/support/zendesk/tickets/4512/issues", Some(json!({"team_id": a.team})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("title"));
    let (s, _) = a.http("POST", "/api/support/zendesk/tickets/4512/issues", Some(json!({"title": "x"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = a.http("POST", "/api/support/zendesk/tickets/4512/issues", Some(json!({"team_id": a.team, "title": "x"})), Some(&a.guest_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = a.http("POST", "/api/support/zendesk/tickets/4512/issues", Some(json!({"team_id": a.team, "title": "x"})), None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    let v = a
        .agent("POST", "/api/support/zendesk/tickets/4512/issues", json!({"team_id": a.team, "title": "Sync stops after wake", "description": "Seen by several customers.", "priority": 2, "assignee_id": a.admin, "label_ids": ["lbl-bug", "lbl-cust"], "include_message": true}))
        .await;
    assert_eq!(v["issue"]["identifier"], "TNG-4");
    let id = v["issue"]["id"].as_str().unwrap();
    let issue = a.row("issues", id);
    assert_eq!(issue["title"], "Sync stops after wake");
    assert_eq!(issue["priority"], 2);
    assert_eq!(issue["assignee_id"], a.admin.as_str());
    assert_eq!(issue["label_ids"], json!(["lbl-bug", "lbl-cust"]));
    assert_eq!(issue["creator_id"], a.maya.as_str(), "filed in the agent's name");
    assert_eq!(issue["source"], "zendesk");
    let d = issue["description"].as_str().unwrap();
    assert!(d.starts_with("Seen by several customers."), "{d}");
    assert!(d.contains("> **Jane Cooper:**\n> After my laptop wakes from sleep, sync stops until I restart the app.\n> It started with 2.4."), "{d}");
    assert!(d.contains("![sync-error.png](https://acme.zendesk.com/attachments/token/abc/?name=sync-error.png)"), "{d}");
    assert!(!d.contains("Internal: reproduced"), "internal notes never leave Zendesk: {d}");
    assert!(d.ends_with("From Zendesk ticket [#4512](https://acme.zendesk.com/agent/tickets/4512)."), "{d}");
    let att = a.row("attachments", v["attachment_id"].as_str().unwrap());
    assert_eq!((att["source"].as_str(), att["external_id"].as_str()), (Some("zendesk"), Some("4512")));
    assert_eq!(att["url"], "https://acme.zendesk.com/agent/tickets/4512");
    assert_eq!(att["subtitle"], "Jane Cooper", "the apps add \"Zendesk #4512\" themselves");
    assert_eq!(att["title"], "Sync stops after my laptop wakes up (4512)");
    // Without the toggle the description holds only what was typed, plus the link back.
    let v = a.agent("POST", "/api/support/zendesk/tickets/4513/issues", json!({"team_id": a.sup, "title": "Second"})).await;
    let issue = a.row("issues", v["issue"]["id"].as_str().unwrap());
    assert_eq!(issue["description"], "From Zendesk ticket [#4513](https://acme.zendesk.com/agent/tickets/4513).");
    assert_eq!(issue["state_id"], a.state(&a.sup, "triage").as_str(), "a team with triage gets it in Triage");
    assert_eq!(v["issue"]["state"]["type"], "triage");
    // The sidebar shows the linked issue with status and assignee.
    let t = a.agent("GET", "/api/support/zendesk/tickets/4512", json!(null)).await;
    assert_eq!(t["ticket"]["subject"], "Sync stops after my laptop wakes up (4512)");
    assert_eq!(t["ticket"]["requester"]["email"], "jane@globex.com");
    assert_eq!(t["linked"].as_array().unwrap().len(), 1);
    assert_eq!(t["linked"][0]["identifier"], "TNG-4");
    assert_eq!(t["linked"][0]["assignee"], "Ada Admin");
    assert_eq!(t["linked"][0]["state"]["type"], "backlog");
    assert_eq!(t["linked"][0]["url"], "http://tangent.test/issue/TNG-4");
    let teams: Vec<&str> = t["form"]["teams"].as_array().unwrap().iter().map(|x| x["key"].as_str().unwrap()).collect();
    assert_eq!(teams, vec!["SUP", "TNG"], "the form offers teams the agent sees, not the private SEC");
    assert!(t["form"]["people"].as_array().unwrap().iter().all(|p| p["name"] != "Gus Guest"));
    // A ticket Zendesk doesn't have.
    let (s, v) = a.http("POST", "/api/support/zendesk/tickets/404/issues", Some(json!({"team_id": a.team, "title": "x"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    assert!(v["error"]["message"].as_str().unwrap().contains("HTTP 404"));
    // Every call was Zendesk's Support API with the connection's Basic token.
    assert!(a.calls.lock().unwrap().iter().all(|c| c.auth == ZENDESK_AUTH));
    assert_eq!(a.calls("GET", "/z/api/v2/tickets/4512/comments.json").len(), 2);
}

/// INT-47: search by identifier or title words and link an existing issue; many tickets on one
/// issue and one ticket on many; the sidebar lists each link; unlinking removes only that one.
/// Private issues stay hidden from agents outside the team.
#[tokio::test]
async fn int47_zendesk_links_existing_issues_many_to_many() {
    let a = app().await;
    a.connect_zendesk().await;
    let found = a.agent("GET", "/api/support/zendesk/search?q=TNG-2", json!(null)).await;
    assert_eq!(found["issues"][0]["identifier"], "TNG-2");
    let found = a.agent("GET", "/api/support/zendesk/search?q=sync%20issue", json!(null)).await;
    let idents: Vec<&str> = found["issues"].as_array().unwrap().iter().map(|i| i["identifier"].as_str().unwrap()).collect();
    assert!(idents.contains(&"TNG-1") && idents.contains(&"TNG-3"), "{idents:?}");
    let (_, out) = a.http("GET", "/api/support/zendesk/search?q=sync", None, Some(&a.outsider_token)).await;
    assert!(out["issues"].as_array().unwrap().iter().all(|i| i["identifier"] != "SEC-1"), "{out}");

    for ticket in ["4512", "4519"] {
        let v = a.agent("POST", &format!("/api/support/zendesk/tickets/{ticket}/links"), json!({"issue": "TNG-2"})).await;
        assert_eq!(v["created"], true);
    }
    let v = a.agent("POST", "/api/support/zendesk/tickets/4512/links", json!({"issue": "TNG-3"})).await;
    assert_eq!(v["created"], true);
    // Linking the same pair again updates in place.
    let v = a.agent("POST", "/api/support/zendesk/tickets/4512/links", json!({"issue": "TNG-2"})).await;
    assert_eq!(v["created"], false);
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM attachments WHERE source = 'zendesk' AND issue_id = 'i2'"), 2, "two tickets on TNG-2");
    let t = a.agent("GET", "/api/support/zendesk/tickets/4512", json!(null)).await;
    let linked: Vec<&str> = t["linked"].as_array().unwrap().iter().map(|i| i["identifier"].as_str().unwrap()).collect();
    assert_eq!(linked, vec!["TNG-2", "TNG-3"]);
    // A private issue: the admin links it, an outsider's sidebar doesn't show it and can't link it.
    a.ok("POST", "/api/support/zendesk/tickets/4512/links", json!({"issue": "SEC-1"})).await;
    let (_, t) = a.http("GET", "/api/support/zendesk/tickets/4512", None, Some(&a.outsider_token)).await;
    assert_eq!(t["linked"].as_array().unwrap().len(), 2, "{t}");
    let (s, _) = a.http("POST", "/api/support/zendesk/tickets/4519/links", Some(json!({"issue": "SEC-1"})), Some(&a.outsider_token)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Unlink one.
    let (s, _) = a.http("DELETE", "/api/support/zendesk/tickets/4512/links/TNG-3", None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let t = a.agent("GET", "/api/support/zendesk/tickets/4519", json!(null)).await;
    assert_eq!(t["linked"][0]["identifier"], "TNG-2");
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM attachments WHERE source = 'zendesk' AND issue_id = 'i3'"), 0);
    let (s, _) = a.http("DELETE", "/api/support/zendesk/tickets/4512/links/TNG-3", None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// INT-48: with AI drafting on, the model reads the whole ticket and drafts one or more issues
/// and customer requests, guided by the admin's routing notes; creating a draft makes the issue
/// and a customer request with the drafted text.
#[tokio::test]
async fn int48_zendesk_ai_drafts_issues_and_requests_from_routing_notes() {
    let a = app().await;
    a.connect_zendesk().await;
    let (s, v) = a.http("POST", "/api/support/zendesk/tickets/4512/draft", Some(json!({})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("Settings › Integrations › Zendesk"));
    let reply = json!({"issues": [
        {"title": "Sync stops after sleep", "description": "Sync halts after wake until restart.", "team": "TNG", "template": null, "priority": 2, "customer_request": "Sync should resume after waking."},
        {"title": "Explain sync status in the menu bar", "description": "Customers can't tell sync stopped.", "team": "sup", "priority": 9, "customer_request": "Show when sync is paused."},
        {"title": "", "description": "dropped"}
    ]});
    let (model, prompts) = mock_model(reply).await;
    a.ok("POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "sk-test", "base_url": model})).await;
    a.ok("PUT", "/api/support/zendesk/settings", json!({"ai_drafting": true, "routing_notes": "Sync and offline bugs go to TNG. Questions about the UI go to SUP."})).await;
    let v = a.agent("POST", "/api/support/zendesk/tickets/4512/draft", json!({"instructions": "Split UI and engine problems."})).await;
    let drafts = v["drafts"].as_array().unwrap();
    assert_eq!(drafts.len(), 2, "{v}");
    assert_eq!(drafts[0]["team_key"], "TNG");
    assert_eq!(drafts[0]["team_id"], a.team.as_str());
    assert_eq!(drafts[0]["priority"], 2);
    assert_eq!(drafts[1]["team_key"], "SUP", "team keys match in any case");
    assert!(drafts[1]["priority"].is_null(), "an out-of-range priority is dropped");
    let prompt = prompts.lock().unwrap()[0].clone();
    for want in ["Sync and offline bugs go to TNG", "Split UI and engine problems.", "After my laptop wakes from sleep", "Internal: reproduced on macOS 15.2", "Requester: Jane Cooper <jane@globex.com>", "Company: Globex", "- TNG (Tangent)", "sync-error.png"] {
        assert!(prompt.contains(want), "the model reads {want:?}: {prompt}");
    }
    assert!(!prompt.contains("SEC (Security)"), "teams the agent can't see are never offered");
    // Create the first draft as the sidebar does.
    let d = &drafts[0];
    let v = a.agent("POST", "/api/support/zendesk/tickets/4512/issues", json!({"team_id": d["team_id"], "title": d["title"], "description": d["description"], "priority": d["priority"], "customer_request": d["customer_request"]})).await;
    let req = a.row("customer_requests", v["customer_request_id"].as_str().unwrap());
    assert_eq!(req["body"], "Sync should resume after waking.");
    assert_eq!(req["issue_id"], v["issue"]["id"]);
    assert_eq!(req["source_url"], "https://acme.zendesk.com/agent/tickets/4512");
    let usage: String = a.sql("SELECT feature FROM ai_sessions ORDER BY created_ms DESC LIMIT 1");
    assert_eq!(usage, "support_draft");
}

/// INT-49: admins expose at most 10 templates in the Zendesk and Intercom forms (Front has
/// none); the form offers only those, and picking one fills the issue's properties.
#[tokio::test]
async fn int49_support_forms_offer_up_to_ten_templates() {
    let a = app().await;
    a.connect_zendesk().await;
    let mut ids = vec![];
    for n in 0..11 {
        let id = format!("tpl-{n}");
        a.store.mutate(&a.admin, None, &[m("templates", &id, "create", json!({"name": format!("Template {n}"), "team_id": a.team, "kind": "standard", "title": format!("Bug report {n}"), "body": "Steps to reproduce:", "fields": {"priority": 1, "label_ids": ["lbl-bug"]}}))]).unwrap();
        ids.push(id);
    }
    let (s, v) = a.http("PUT", "/api/support/zendesk/settings", Some(json!({"template_ids": ids})), Some(&a.token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("at most 10"));
    let (s, _) = a.http("PUT", "/api/support/front/settings", Some(json!({"template_ids": ["tpl-0"]})), Some(&a.token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "Front's form has no templates");
    let (s, _) = a.http("PUT", "/api/support/front/settings", Some(json!({"ai_drafting": true})), Some(&a.token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "nor AI drafting");
    let (s, _) = a.http("PUT", "/api/support/zendesk/settings", Some(json!({"template_ids": ["nope"]})), Some(&a.token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    a.ok("PUT", "/api/support/zendesk/settings", json!({"template_ids": ids[..10]})).await;
    a.ok("PUT", "/api/support/intercom/settings", json!({"template_ids": ["tpl-3"]})).await;
    let t = a.agent("GET", "/api/support/zendesk/tickets/4512", json!(null)).await;
    assert_eq!(t["form"]["templates"].as_array().unwrap().len(), 10);
    assert_eq!(t["form"]["templates"][0]["name"], "Template 0");
    // Picking a template fills title, body and properties left empty.
    let v = a.agent("POST", "/api/support/zendesk/tickets/4512/issues", json!({"team_id": a.team, "template_id": "tpl-0"})).await;
    let issue = a.row("issues", v["issue"]["id"].as_str().unwrap());
    assert_eq!(issue["title"], "Bug report 0");
    assert_eq!(issue["priority"], 1);
    assert_eq!(issue["label_ids"], json!(["lbl-bug"]));
    assert_eq!(issue["template_id"], "tpl-0");
    assert!(issue["description"].as_str().unwrap().starts_with("Steps to reproduce:"));
    // A template not on the list is refused.
    let (s, v) = a.http("POST", "/api/support/zendesk/tickets/4512/issues", Some(json!({"team_id": a.team, "title": "x", "template_id": "tpl-10"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
}

/// Wave 27 fix: a form template whose agent was uninstalled still creates the issue, with its
/// other presets and without the agent, and the answer says the agent was skipped.
#[tokio::test]
async fn support_templates_skip_an_agent_that_was_uninstalled() {
    let a = app().await;
    a.connect_zendesk().await;
    let coder = template_agents::install(&a.store, &a.admin, "Coder");
    a.store.mutate(&a.admin, None, &[m("templates", "tpl-agent", "create", json!({"name": "Agent fix", "team_id": a.team, "kind": "standard", "title": "Fix it", "fields": {"priority": 1, "delegate_id": coder}}))]).unwrap();
    a.ok("PUT", "/api/support/zendesk/settings", json!({"template_ids": ["tpl-agent"]})).await;
    // An agent that works only for the admin is left out when Maya files the issue.
    let private = |on: bool| {
        a.store
            .with_conn(|c| {
                c.execute("UPDATE oauth_apps SET dynamic = ?1 WHERE actor_user_id = ?2", rusqlite::params![on, coder])?;
                c.execute("UPDATE app_installs SET work_from = ?1 WHERE actor_user_id = ?2", rusqlite::params![on.then_some("owner"), coder])
            })
            .unwrap()
    };
    private(true);
    let (s, v) = a.http("POST", "/api/support/zendesk/tickets/4513/issues", Some(json!({"team_id": a.team, "template_id": "tpl-agent"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert!(v["skipped_agent"].as_str().unwrap().contains("takes work only from"), "{v}");
    private(false);
    template_agents::uninstall(&a.store, &a.admin, "Coder");
    let (s, v) = a.http("POST", "/api/support/zendesk/tickets/4512/issues", Some(json!({"team_id": a.team, "template_id": "tpl-agent"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let issue = a.row("issues", v["issue"]["id"].as_str().unwrap());
    assert_eq!(issue["priority"], 1, "the other presets apply");
    assert!(issue["delegate_id"].is_null(), "{issue}");
    assert_eq!(v["skipped_agent"], "skipped the template's agent Coder: it is no longer installed");
}

/// INT-50: on completion, cancellation or a new comment the linked ticket gets an internal note
/// and is reopened, each as configured; nothing when off; an imported comment never goes back.
#[tokio::test]
async fn int50_zendesk_reopens_with_internal_notes_as_configured() {
    let a = app().await;
    a.connect_zendesk().await;
    a.agent("POST", "/api/support/zendesk/tickets/4512/links", json!({"issue": "TNG-1", "import": "all"})).await;
    a.agent("POST", "/api/support/zendesk/tickets/4519/links", json!({"issue": "TNG-1"})).await;
    a.dispatch().await;
    a.clear();
    // Off by default: completing tells nobody.
    a.set_state("i1", "completed");
    a.dispatch().await;
    assert!(a.writes().is_empty(), "{:?}", a.writes());
    // Reopen on completion and on comments.
    a.ok("PUT", "/api/support/zendesk/settings", json!({"reopen_on_completed": true, "reopen_on_comment": true})).await;
    a.set_state("i1", "started");
    a.set_state("i1", "completed");
    a.dispatch().await;
    for t in ["4512", "4519"] {
        let puts = a.calls("PUT", &format!("/z/api/v2/tickets/{t}.json"));
        assert_eq!(puts.len(), 1, "ticket {t}: {:?}", a.writes());
        let body = &puts[0].body["ticket"];
        assert_eq!(body["status"], "open");
        assert_eq!(body["comment"]["public"], false, "an internal note");
        assert_eq!(body["comment"]["body"], "Tangent issue TNG-1 \u{201C}Sync issue 1\u{201D} was completed (Done). http://tangent.test/issue/TNG-1");
    }
    a.clear();
    a.comment("i1", "Fixed in 2.4.1, please update.");
    a.dispatch().await;
    let puts = a.calls("PUT", "/z/api/v2/tickets/4512.json");
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].body["ticket"]["status"], "open");
    assert!(puts[0].body["ticket"]["comment"]["body"].as_str().unwrap().starts_with("New comment on Tangent issue TNG-1 from Ada Admin:\n\nFixed in 2.4.1, please update."));
    // Cancel is off: no call. Then a note without reopening.
    a.clear();
    a.set_state("i1", "canceled");
    a.dispatch().await;
    assert!(a.writes().is_empty());
    a.ok("PUT", "/api/support/zendesk/settings", json!({"note_on_closed": true})).await;
    a.set_state("i1", "started");
    a.set_state("i1", "canceled");
    a.dispatch().await;
    let puts = a.calls("PUT", "/z/api/v2/tickets/4512.json");
    assert_eq!(puts.len(), 1);
    assert!(puts[0].body["ticket"].get("status").is_none(), "a note alone: {:?}", puts[0].body);
    assert!(puts[0].body["ticket"]["comment"]["body"].as_str().unwrap().contains("was canceled (Canceled)"));
    // The comment imported from the ticket never went back as a note.
    let imported: i64 = a.sql("SELECT COUNT(*) FROM support_comment_imports");
    assert_eq!(imported, 1);
}

/// INT-51: marking an issue a duplicate moves its Zendesk and Front links and the comments
/// imported from them to the surviving issue, and each ticket is told which issue it follows
/// (Front's conversation also gets the surviving issue's link).
#[tokio::test]
async fn int51_duplicate_merge_moves_support_links_and_comments() {
    let a = app().await;
    a.connect_zendesk().await;
    a.connect_front().await;
    a.agent("POST", "/api/support/zendesk/tickets/4512/links", json!({"issue": "TNG-3", "import": "all"})).await;
    a.agent("POST", "/api/support/front/tickets/cnv_1/links", json!({"issue": "TNG-3"})).await;
    // TNG-1 already links ticket 4519, which TNG-3 links too: it stays once on TNG-1.
    a.agent("POST", "/api/support/zendesk/tickets/4519/links", json!({"issue": "TNG-3"})).await;
    a.agent("POST", "/api/support/zendesk/tickets/4519/links", json!({"issue": "TNG-1"})).await;
    let comment: String = a.sql("SELECT comment_id FROM support_comment_imports");
    a.dispatch().await;
    a.clear();
    a.store.mutate(&a.maya, None, &[m("issue_relations", "rel-dup", "create", json!({"issue_id": "i3", "related_issue_id": "i1", "type": "duplicate"}))]).unwrap();
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM attachments WHERE issue_id = 'i3' AND source IS NOT NULL"), 0, "nothing left on the duplicate");
    let on_canonical: Vec<String> = a.store.with_conn(|c| c.prepare("SELECT source || ':' || external_id FROM attachments WHERE issue_id = 'i1' ORDER BY 1").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect());
    assert_eq!(on_canonical, vec!["front:cnv_1", "zendesk:4512", "zendesk:4519"]);
    assert_eq!(a.row("comments", &comment)["issue_id"], "i1", "the imported comment moved too");
    let t = a.agent("GET", "/api/support/zendesk/tickets/4512", json!(null)).await;
    assert_eq!(t["linked"][0]["identifier"], "TNG-1", "the ticket now points at the surviving issue");
    // Each ticket is told; the duplicate's own Duplicate status sends no second note.
    a.dispatch().await;
    let note = "TNG-3 was merged into TNG-1 \u{201C}Sync issue 1\u{201D} as a duplicate.";
    let z = a.calls("PUT", "/z/api/v2/tickets/4512.json");
    assert_eq!(z.len(), 1, "{:?}", a.writes());
    assert!(z[0].body["ticket"]["comment"]["body"].as_str().unwrap().starts_with(note));
    assert!(z[0].body["ticket"].get("status").is_none());
    let f = a.calls("POST", "/f/conversations/cnv_1/comments");
    assert_eq!(f.len(), 1);
    assert!(f[0].body["body"].as_str().unwrap().starts_with(note));
    let links = a.calls("POST", "/f/conversations/cnv_1/links");
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].body["link_external_urls"], json!(["http://tangent.test/issue/TNG-1"]));
}

// ---- Intercom ---------------------------------------------------------------------------------

fn signed(secret: &str, body: &Value) -> (String, String) {
    let raw = body.to_string();
    (tangent_server::compat::webhooks::sign(secret, raw.as_bytes()), raw)
}

/// A Canvas Kit request from Intercom's inbox, signed with the client secret as Intercom signs it.
async fn canvas(a: &App, admin_email: &str, component: Option<&str>, values: Value) -> Value {
    let mut req = fixture("intercom_canvas_initialize");
    req["admin"]["email"] = json!(admin_email);
    let path = match component {
        Some(c) => {
            req["component_id"] = json!(c);
            req["input_values"] = values;
            "/api/support/intercom/canvas/submit"
        }
        None => "/api/support/intercom/canvas/initialize",
    };
    let (sig, raw) = signed("ic-secret", &req);
    let res = a.router.clone().oneshot(Request::post(path).header("content-type", "application/json").header("x-body-signature", sig).body(Body::from(raw)).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let v: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    v["canvas"]["content"]["components"].clone()
}

fn comp<'a>(c: &'a Value, id: &str) -> Option<&'a Value> {
    c.as_array().unwrap().iter().find(|x| x["id"] == id)
}

fn texts(c: &Value) -> Vec<String> {
    c.as_array().unwrap().iter().filter(|x| x["type"] == "text").map(|x| x["text"].as_str().unwrap().to_string()).collect()
}

fn items(c: &Value) -> Vec<(String, String, String)> {
    c.as_array().unwrap().iter().filter(|x| x["type"] == "list").flat_map(|l| l["items"].as_array().unwrap().clone()).map(|i| (i["id"].as_str().unwrap().to_string(), i["title"].as_str().unwrap().to_string(), i["subtitle"].as_str().unwrap_or_default().to_string())).collect()
}

fn option_texts(c: &Value, id: &str) -> Vec<String> {
    let x = comp(c, id).unwrap_or_else(|| panic!("no {id} in {c}"));
    x["options"].as_array().or(x["option"].as_array()).unwrap().iter().map(|o| o["text"].as_str().unwrap().to_string()).collect()
}

/// INT-53: Intercom's inbox app shows the conversation's linked issues with identifier, status and
/// assignee, and files and links issues inside the inbox (Canvas Kit sheets are Messenger-only):
/// a form with team, title, description, priority, assignee, labels and the conversation's
/// message; a search to link with all or part of the conversation copied in; an issue's details
/// with "Open in Tangent" and "Remove link". Only signed requests are answered. A teammate whose
/// email is a Tangent account acts as themselves; anyone else in Intercom files as Tangent's
/// Intercom user and sees public teams only, so a private team never shows in Intercom.
#[tokio::test]
async fn int53_intercom_inbox_app_files_links_and_lists_issues_in_the_inbox() {
    let a = app().await;
    a.connect_intercom().await;
    // Unsigned or wrongly signed: 401.
    let raw = fixture("intercom_canvas_initialize").to_string();
    for sig in [None, Some("00".repeat(32))] {
        let mut r = Request::post("/api/support/intercom/canvas/initialize").header("content-type", "application/json");
        if let Some(s) = sig {
            r = r.header("x-body-signature", s);
        }
        assert_eq!(a.router.clone().oneshot(r.body(Body::from(raw.clone())).unwrap()).await.unwrap().status(), StatusCode::UNAUTHORIZED);
    }
    let home = canvas(&a, "maya@example.com", None, json!(null)).await;
    assert!(texts(&home).iter().any(|t| t.contains("No issues are linked")), "{home}");
    assert_eq!(comp(&home, "create").unwrap()["action"]["type"], "submit", "no sheets in the inbox");
    assert_eq!(comp(&home, "link").unwrap()["label"], "Link existing issue");
    assert!(comp(&home, "draft").is_none(), "AI drafting is off");

    // The create form: Maya sees her teams, never the private SEC.
    let form = canvas(&a, "maya@example.com", Some("create"), json!({})).await;
    assert_eq!(option_texts(&form, "team"), vec!["Support (SUP)", "Tangent (TNG)"]);
    assert_eq!(option_texts(&form, "priority"), vec!["No priority", "Urgent", "High", "Medium", "Low"]);
    assert!(option_texts(&form, "assignee").contains(&"Maya Member".to_string()));
    assert_eq!(option_texts(&form, "labels"), vec!["Bug", "Customer"]);
    assert_eq!(option_texts(&form, "include"), vec!["Include the conversation message"]);
    assert!(comp(&form, "title").is_some() && comp(&form, "description").is_some() && comp(&form, "create_submit").is_some());
    // Title missing: the form again, with the problem and what was entered; nothing is filed.
    let again = canvas(&a, "maya@example.com", Some("create_submit"), json!({"team": a.team, "description": "kept"})).await;
    assert!(texts(&again).iter().any(|t| t == "a title is required"), "{again}");
    assert_eq!(comp(&again, "description").unwrap()["value"], "kept");
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM issues WHERE source = 'intercom'"), 0);
    // Filed as Maya, with every field.
    let done = canvas(&a, "maya@example.com", Some("create_submit"), json!({"title": "CSV export drops rows", "description": "Seen on Safari.", "team": a.team, "priority": "p2", "assignee": a.maya, "labels": ["lbl-bug"], "include": ["include"]})).await;
    assert!(texts(&done).contains(&"Created TNG-4".to_string()), "{done}");
    let issue: Value = a.row("issues", &a.sql::<String>("SELECT id FROM issues WHERE source = 'intercom'"));
    assert_eq!((issue["creator_id"].as_str(), issue["assignee_id"].as_str(), issue["priority"].as_i64()), (Some(a.maya.as_str()), Some(a.maya.as_str()), Some(2)));
    assert_eq!(issue["label_ids"], json!(["lbl-bug"]));
    assert!(issue["description"].as_str().unwrap().contains("Seen on Safari.\n\n> **Lee Park:**\n> When I export my board to CSV"), "{}", issue["description"]);
    assert_eq!(items(&done), vec![(format!("issue:{}", issue["id"].as_str().unwrap()), "TNG-4 CSV export drops rows".to_string(), "Backlog · Maya Member".to_string())]);

    // Link: search by title, pick, copy the whole conversation in.
    let found = canvas(&a, "maya@example.com", Some("q"), json!({"q": "Sync issue 2"})).await;
    assert!(items(&found).iter().any(|(id, title, _)| id == "link:i2" && title == "TNG-2 Sync issue 2"), "{found}");
    assert_eq!(option_texts(&found, "import"), vec!["Nothing", "The whole conversation", "Messages I pick"]);
    assert_eq!(option_texts(&found, "messages").len(), 3, "public messages only");
    let linked = canvas(&a, "maya@example.com", Some("link:i2"), json!({"q": "Sync issue 2", "import": "all"})).await;
    assert!(texts(&linked).contains(&"Linked TNG-2".to_string()), "{linked}");
    assert_eq!(items(&linked).len(), 2);
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM support_comment_imports WHERE external_id = '215'"), 1);
    // Picked messages only.
    canvas(&a, "maya@example.com", Some("link:i3"), json!({"import": "selected", "messages": ["p2"]})).await;
    let body: String = a.sql("SELECT c.body FROM comments c JOIN support_comment_imports s ON s.comment_id = c.id WHERE c.issue_id = 'i3'");
    assert!(body.contains("Safari 18") && !body.contains("rows past 500"), "{body}");
    // An issue's details, then remove its link.
    let d = canvas(&a, "maya@example.com", Some("issue:i2"), json!({})).await;
    assert!(texts(&d).contains(&"Status: Todo".to_string()) && texts(&d).contains(&"Assignee: Unassigned".to_string()), "{d}");
    assert_eq!(comp(&d, "open").unwrap()["action"], json!({"type": "url", "url": "http://tangent.test/issue/TNG-2"}));
    let after = canvas(&a, "maya@example.com", Some("unlink:i2"), json!({})).await;
    assert!(texts(&after).contains(&"Removed the link to TNG-2".to_string()), "{after}");
    assert!(!items(&after).iter().any(|(id, _, _)| id == "issue:i2"));

    // A private team's issue linked here (by someone who sees it) stays out of Maya's list.
    a.ok("POST", "/api/support/intercom/tickets/215/links", json!({"issue": "SEC-1"})).await;
    let list = canvas(&a, "maya@example.com", None, json!(null)).await;
    assert!(!items(&list).iter().any(|(_, t, _)| t.starts_with("SEC-")), "{list}");
    let list = canvas(&a, "nobody@elsewhere.com", None, json!(null)).await;
    assert!(!items(&list).iter().any(|(_, t, _)| t.starts_with("SEC-")), "{list}");
    assert!(canvas(&a, "nobody@elsewhere.com", Some("issue:s1"), json!({})).await.to_string().contains("no longer linked"));

    // Someone in Intercom without a Tangent account: public teams only, filed as Intercom.
    let form = canvas(&a, "nobody@elsewhere.com", Some("create"), json!({})).await;
    assert_eq!(option_texts(&form, "team"), vec!["Support (SUP)", "Tangent (TNG)"]);
    let none = canvas(&a, "nobody@elsewhere.com", Some("q"), json!({"q": "Sync key rotation"})).await;
    assert!(texts(&none).contains(&"No matching issues.".to_string()), "a private team's issue never shows: {none}");
    let refused = canvas(&a, "nobody@elsewhere.com", Some("link:s1"), json!({})).await;
    assert!(texts(&refused).iter().any(|t| t.contains("no issue matches")), "{refused}");
    let sec: String = a.sql("SELECT id FROM teams WHERE key = 'SEC'");
    let refused = canvas(&a, "nobody@elsewhere.com", Some("create_submit"), json!({"title": "Leak", "team": sec})).await;
    assert!(texts(&refused).iter().any(|t| t.contains("pick one of the teams")), "{refused}");
    let done = canvas(&a, "nobody@elsewhere.com", Some("create_submit"), json!({"title": "Dark mode request", "team": "SUP"})).await;
    assert!(texts(&done).contains(&"Created SUP-1".to_string()), "{done}");
    assert_eq!(a.sql::<String>("SELECT creator_id FROM issues WHERE title = 'Dark mode request'"), "system-intercom");
    assert_eq!(a.sql::<String>("SELECT name FROM users WHERE id = 'system-intercom'"), "Intercom");
    assert!(a.calls.lock().unwrap().iter().all(|c| c.auth == "Bearer ic-token" && c.version == "2.11"));
}

/// INT-55: "Create with AI" inside Intercom's inbox: the agent adds instructions for this
/// conversation, the model reads it with the admin's routing notes and drafts issues with
/// customer requests, and the agent creates one draft or all of them.
#[tokio::test]
async fn int55_intercom_inbox_creates_issues_with_ai() {
    let a = app().await;
    a.connect_intercom().await;
    let off = canvas(&a, "maya@example.com", Some("draft_submit"), json!({"instructions": "x"})).await;
    assert!(texts(&off).iter().any(|t| t.contains("AI drafting is off")), "{off}");
    let (model, prompts) = mock_model(json!({"issues": [
        {"title": "CSV export stops at 500 rows", "description": "Rows past 500 are missing.", "team": "TNG", "priority": 2, "customer_request": "Export every row."},
        {"title": "Explain export limits in help", "description": "Customers expect no limit.", "team": "SUP", "customer_request": "Document the limit."}
    ]})).await;
    a.ok("POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "sk-test", "base_url": model})).await;
    a.ok("PUT", "/api/support/intercom/settings", json!({"ai_drafting": true, "routing_notes": "Docs questions go to SUP."})).await;
    let home = canvas(&a, "maya@example.com", None, json!(null)).await;
    assert_eq!(comp(&home, "draft").unwrap()["label"], "Create with AI");
    let form = canvas(&a, "maya@example.com", Some("draft"), json!({})).await;
    assert!(comp(&form, "instructions").is_some() && comp(&form, "draft_submit").is_some());
    let drafts = canvas(&a, "maya@example.com", Some("draft_submit"), json!({"instructions": "Split engine and docs."})).await;
    assert_eq!(texts(&drafts)[0], "*2 drafts*");
    assert!(texts(&drafts).contains(&"TNG · Customer request: Export every row.".to_string()), "{drafts}");
    let prompt = prompts.lock().unwrap()[0].clone();
    for want in ["Docs questions go to SUP.", "Split engine and docs.", "When I export my board to CSV", "- TNG (Tangent)"] {
        assert!(prompt.contains(want), "{want:?} in {prompt}");
    }
    assert!(!prompt.contains("SEC (Security)"));
    let one = drafts.as_array().unwrap().iter().find(|c| c["id"].as_str().is_some_and(|i| i.starts_with("draft_create:") && i.ends_with(":0"))).unwrap()["id"].as_str().unwrap().to_string();
    let all = comp_prefix(&drafts, "draft_create_all:");
    // Another conversation can't use these drafts.
    let mut other = fixture("intercom_canvas_initialize");
    other["conversation"]["id"] = json!("216");
    other["component_id"] = json!(one.clone());
    let (sig, raw) = signed("ic-secret", &other);
    let res = a.router.clone().oneshot(Request::post("/api/support/intercom/canvas/submit").header("x-body-signature", sig).body(Body::from(raw)).unwrap()).await.unwrap();
    let v: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(v.to_string().contains("belong to another conversation"), "{v}");
    let done = canvas(&a, "maya@example.com", Some(&one), json!({})).await;
    assert!(texts(&done).contains(&"Created TNG-4".to_string()), "{done}");
    let done = canvas(&a, "maya@example.com", Some(&all), json!({})).await;
    assert!(texts(&done).contains(&"Created SUP-1".to_string()), "only the draft not yet created: {done}");
    assert_eq!(items(&done).len(), 2);
    let reqs: Vec<String> = a.store.with_conn(|c| c.prepare("SELECT body FROM customer_requests ORDER BY created_at")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()).unwrap();
    assert_eq!(reqs, vec!["Export every row.", "Document the limit."]);
    assert_eq!(a.sql::<String>("SELECT s.name FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.title = 'Explain export limits in help'"), "Triage");
}

fn comp_prefix(c: &Value, prefix: &str) -> String {
    c.as_array().unwrap().iter().find_map(|x| x["id"].as_str().filter(|i| i.starts_with(prefix)).map(str::to_string)).unwrap_or_else(|| panic!("no {prefix} in {c}"))
}

/// INT-54: linking can copy all or chosen parts of the conversation into the issue as one
/// comment (never internal notes); links are many-to-many.
#[tokio::test]
async fn int54_intercom_link_copies_all_or_part_of_the_conversation() {
    let a = app().await;
    a.connect_intercom().await;
    let v = a.agent("POST", "/api/support/intercom/tickets/215/links", json!({"issue": "TNG-1", "import": "all"})).await;
    let c = a.row("comments", v["comment_id"].as_str().unwrap());
    let body = c["body"].as_str().unwrap();
    assert_eq!(c["issue_id"], "i1");
    assert_eq!(c["user_id"], a.maya.as_str());
    assert!(body.starts_with("From Intercom conversation [#215](https://app.intercom.com/a/inbox/abc123/inbox/conversation/215):"), "{body}");
    for want in ["> **Lee Park:**\n> When I export my board to CSV", "> **Sam Agent:**\n> Which browser do you use?", "> **Lee Park:**\n> Safari 18 on a Mac."] {
        assert!(body.contains(want), "{body}");
    }
    assert!(!body.contains("pagination bug"), "notes stay in Intercom: {body}");
    let v = a.agent("POST", "/api/support/intercom/tickets/216/links", json!({"issue": "TNG-1", "import": "selected", "message_ids": ["p2"]})).await;
    let body = a.row("comments", v["comment_id"].as_str().unwrap())["body"].as_str().unwrap().to_string();
    assert!(body.contains("Safari 18") && !body.contains("Which browser") && !body.contains("rows past 500"), "{body}");
    let (s, _) = a.http("POST", "/api/support/intercom/tickets/216/links", Some(json!({"issue": "TNG-2", "import": "selected"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "selected needs messages");
    let v = a.agent("POST", "/api/support/intercom/tickets/215/links", json!({"issue": "TNG-2"})).await;
    assert!(v["comment_id"].is_null());
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM attachments WHERE source = 'intercom'"), 3, "two conversations on TNG-1, one conversation on two issues");
    let t = a.agent("GET", "/api/support/intercom/tickets/215", json!(null)).await;
    assert_eq!(t["linked"].as_array().unwrap().len(), 2);
    assert_eq!(t["ticket"]["messages"].as_array().unwrap().len(), 3, "the picker lists public messages only");
}

/// INT-55: Intercom drafting reads the conversation with the agent's own instructions and the
/// admin's standing guidance (team and template hints).
#[tokio::test]
async fn int55_intercom_ai_drafting_with_agent_and_admin_instructions() {
    let a = app().await;
    a.connect_intercom().await;
    a.store.mutate(&a.admin, None, &[m("templates", "tpl-exp", "create", json!({"name": "Export bug", "team_id": a.team, "kind": "standard", "title": "Export: ", "fields": {"priority": 2}}))]).unwrap();
    let (model, prompts) = mock_model(json!({"issues": [{"title": "CSV export stops at 500 rows", "description": "Rows past 500 are missing in Safari.", "team": "TNG", "template": "Export bug", "customer_request": "Export every row."}]})).await;
    a.ok("POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "sk-test", "base_url": model})).await;
    a.ok("PUT", "/api/support/intercom/settings", json!({"ai_drafting": true, "routing_notes": "Use the Export bug template for anything about exports.", "template_ids": ["tpl-exp"]})).await;
    let v = a.agent("POST", "/api/support/intercom/tickets/215/draft", json!({"instructions": "Mention the browser."})).await;
    assert_eq!(v["drafts"][0]["template_id"], "tpl-exp");
    assert_eq!(v["drafts"][0]["team_id"], a.team.as_str());
    assert_eq!(v["drafts"][0]["customer_request"], "Export every row.");
    let prompt = prompts.lock().unwrap()[0].clone();
    for want in ["Use the Export bug template", "Mention the browser.", "Templates:\\n- Export bug", "When I export my board to CSV", "Safari 18", "Company: Initech"] {
        assert!(prompt.contains(want), "{want:?} in {prompt}");
    }
}

/// INT-56: by default Intercom gets a note when an issue is filed from the conversation and when
/// a linked issue completes or is canceled, and the conversation reopens; notes on every status
/// change and reopening on comments are options.
#[tokio::test]
async fn int56_intercom_reopens_and_posts_notes() {
    let a = app().await;
    a.connect_intercom().await;
    let v = a.agent("POST", "/api/support/intercom/tickets/215/issues", json!({"team_id": a.team, "title": "CSV export drops rows"})).await;
    let id = v["issue"]["id"].as_str().unwrap().to_string();
    let notes = a.calls("POST", "/i/conversations/215/reply");
    assert_eq!(notes.len(), 1, "a note on creation");
    assert_eq!(notes[0].body["message_type"], "note");
    assert_eq!(notes[0].body["type"], "admin");
    assert_eq!(notes[0].body["admin_id"], "814");
    assert_eq!(notes[0].body["body"], "Tangent issue TNG-4 \u{201C}CSV export drops rows\u{201D} was created from this conversation by Maya Member. http://tangent.test/issue/TNG-4");
    a.dispatch().await;
    a.clear();
    // A status change alone: nothing by default.
    a.set_state(&id, "started");
    a.dispatch().await;
    assert!(a.writes().is_empty());
    a.set_state(&id, "completed");
    a.dispatch().await;
    assert_eq!(a.calls("POST", "/i/conversations/215/reply").len(), 1);
    let open = a.calls("POST", "/i/conversations/215/parts");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].body, json!({"message_type": "open", "admin_id": "814"}));
    // Options: notes on every status change, reopen on comments; reopen on cancel switched off
    // still leaves the closing note.
    a.ok("PUT", "/api/support/intercom/settings", json!({"note_on_status": true, "reopen_on_comment": true, "reopen_on_canceled": false})).await;
    a.clear();
    a.set_state(&id, "started");
    a.dispatch().await;
    let n = a.calls("POST", "/i/conversations/215/reply");
    assert_eq!(n.len(), 1);
    assert!(n[0].body["body"].as_str().unwrap().contains("moved to In Progress"), "{:?}", n[0].body);
    assert!(a.calls("POST", "/i/conversations/215/parts").is_empty());
    a.clear();
    a.set_state(&id, "canceled");
    a.dispatch().await;
    assert_eq!(a.calls("POST", "/i/conversations/215/reply").len(), 1);
    assert!(a.calls("POST", "/i/conversations/215/parts").is_empty());
    a.clear();
    a.comment(&id, "Can you try 2.4.1?");
    a.dispatch().await;
    assert_eq!(a.calls("POST", "/i/conversations/215/reply").len(), 1);
    assert_eq!(a.calls("POST", "/i/conversations/215/parts").len(), 1);
}

// ---- customer requests ---------------------------------------------------------------------------

/// INT-57: linking a conversation makes a customer request from its contact and company: the
/// customer is found by email domain or the vendor's company id, or created from the company;
/// once per issue and conversation; nothing while customers are off.
#[tokio::test]
async fn int57_linking_creates_customer_requests_with_contact_and_company() {
    let a = app().await;
    a.connect_intercom().await;
    a.connect_zendesk().await;
    let v = a.agent("POST", "/api/support/intercom/tickets/215/links", json!({"issue": "TNG-1"})).await;
    let req = a.row("customer_requests", v["customer_request_id"].as_str().unwrap());
    assert_eq!(req["issue_id"], "i1");
    assert_eq!(req["requester_name"], "Lee Park");
    assert_eq!(req["requester_email"], "lee@initech.io");
    assert_eq!(req["source_url"], "https://app.intercom.com/a/inbox/abc123/inbox/conversation/215");
    assert_eq!(req["body"], "When I export my board to CSV, rows past 500 are missing.");
    let cust = a.row("customers", req["customer_id"].as_str().unwrap());
    assert_eq!(cust["name"], "Initech");
    assert_eq!(cust["domains"], json!(["initech.io"]));
    assert_eq!(cust["external_ids"], json!(["intercom:initech-77"]));
    // Linking again makes no second request; another issue gets its own, same customer.
    let again = a.agent("POST", "/api/support/intercom/tickets/215/links", json!({"issue": "TNG-1"})).await;
    assert_eq!(again["customer_request_id"], v["customer_request_id"]);
    let other = a.agent("POST", "/api/support/intercom/tickets/215/links", json!({"issue": "TNG-2"})).await;
    assert_eq!(a.row("customer_requests", other["customer_request_id"].as_str().unwrap())["customer_id"], req["customer_id"]);
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM customers"), 1);
    // Zendesk: an existing customer matches the requester's email domain.
    a.store.mutate(&a.admin, None, &[m("customers", "cus-globex", "create", json!({"name": "Globex Corp", "domains": ["globex.com"]}))]).unwrap();
    let v = a.agent("POST", "/api/support/zendesk/tickets/4512/issues", json!({"team_id": a.team, "title": "Wake bug"})).await;
    let req = a.row("customer_requests", v["customer_request_id"].as_str().unwrap());
    assert_eq!(req["customer_id"], "cus-globex");
    assert_eq!(req["requester_name"], "Jane Cooper");
    // Customers off: links still work, no request.
    a.store.mutate(&a.admin, None, &[m("customer_settings", "customers", "update", json!({"enabled": false}))]).unwrap();
    let v = a.agent("POST", "/api/support/zendesk/tickets/4519/links", json!({"issue": "TNG-3"})).await;
    assert!(v["customer_request_id"].is_null());
    assert!(v["customer_request_error"].is_null());
}

// ---- Front ------------------------------------------------------------------------------------

/// INT-58: Front's sidebar files and attaches issues from a conversation, shows each linked
/// issue's status and assignee, and the conversation lists the issue among its links.
#[tokio::test]
async fn int58_front_sidebar_creates_and_links_issues() {
    let a = app().await;
    a.connect_front().await;
    let t = a.agent("GET", "/api/support/front/tickets/cnv_1", json!(null)).await;
    assert_eq!(t["ticket"]["subject"], "Invoices page is blank");
    assert_eq!(t["ticket"]["requester"]["name"], "Ana Ruiz");
    assert_eq!(t["form"]["templates"], json!([]));
    let v = a.agent("POST", "/api/support/front/tickets/cnv_1/issues", json!({"team_id": a.team, "title": "Invoices page renders empty", "description": "Since this morning.", "priority": 1, "assignee_id": a.maya, "label_ids": ["lbl-bug"], "include_message": true})).await;
    let issue = a.row("issues", v["issue"]["id"].as_str().unwrap());
    assert_eq!((issue["priority"].as_i64(), issue["source"].as_str()), (Some(1), Some("front")));
    let d = issue["description"].as_str().unwrap();
    assert!(d.contains("> **Ana Ruiz:**\n> The invoices page shows nothing since this morning.\n>\n> ![blank.png](https://api2.frontapp.com/download/fil_1)"), "{d}");
    let att = a.row("attachments", v["attachment_id"].as_str().unwrap());
    assert_eq!((att["url"].as_str(), att["subtitle"].as_str()), (Some("https://app.frontapp.com/open/cnv_1"), Some("Ana Ruiz")));
    let links = a.calls("POST", "/f/conversations/cnv_1/links");
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].body["link_external_urls"], json!(["http://tangent.test/issue/TNG-4"]));
    a.agent("POST", "/api/support/front/tickets/cnv_1/links", json!({"issue": "TNG-2"})).await;
    assert_eq!(a.calls("POST", "/f/conversations/cnv_1/links").len(), 2);
    let t = a.agent("GET", "/api/support/front/tickets/cnv_1", json!(null)).await;
    let linked: Vec<(String, String)> = t["linked"].as_array().unwrap().iter().map(|i| (i["identifier"].as_str().unwrap().to_string(), i["assignee"].as_str().unwrap_or("Unassigned").to_string())).collect();
    assert_eq!(linked, vec![("TNG-4".into(), "Maya Member".into()), ("TNG-2".into(), "Unassigned".into())]);
    // A customer request from the sender's domain.
    let req = a.row("customer_requests", v["customer_request_id"].as_str().unwrap());
    assert_eq!(a.row("customers", req["customer_id"].as_str().unwrap())["domains"], json!(["umbrella.org"]));
    assert!(a.calls.lock().unwrap().iter().all(|c| c.auth == "Bearer fr-token"));
}

/// INT-59: when a linked issue closes or gets a comment, Front's conversation gets an internal
/// comment and is reopened, as configured.
#[tokio::test]
async fn int59_front_reopens_with_a_note() {
    let a = app().await;
    a.connect_front().await;
    a.agent("POST", "/api/support/front/tickets/cnv_1/links", json!({"issue": "TNG-1"})).await;
    a.ok("PUT", "/api/support/front/settings", json!({"reopen_on_completed": true, "reopen_on_canceled": true, "reopen_on_comment": true})).await;
    a.dispatch().await;
    a.clear();
    a.set_state("i1", "completed");
    a.dispatch().await;
    let c = a.calls("POST", "/f/conversations/cnv_1/comments");
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].body["body"], "Tangent issue TNG-1 \u{201C}Sync issue 1\u{201D} was completed (Done). http://tangent.test/issue/TNG-1");
    let p = a.calls("PATCH", "/f/conversations/cnv_1");
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].body, json!({"status": "open"}));
    a.clear();
    a.comment("i1", "Shipped the fix.");
    a.dispatch().await;
    assert_eq!(a.calls("POST", "/f/conversations/cnv_1/comments").len(), 1);
    assert_eq!(a.calls("PATCH", "/f/conversations/cnv_1").len(), 1);
    // Disconnected: nothing is sent.
    a.ok("DELETE", "/api/support/front/connection", json!(null)).await;
    a.clear();
    a.comment("i1", "Another.");
    a.dispatch().await;
    assert!(a.writes().is_empty());
}

// ---- wave 21 fixes ------------------------------------------------------------------------------

/// The confused deputy: ticket routes go through the admin's vendor token, so a member's own
/// API key is never enough. Reads and writes need a sidebar token and a context the help desk
/// signed for that very ticket; without one, nothing is asked of the vendor.
#[tokio::test]
async fn plain_member_keys_cannot_read_or_change_tickets() {
    let a = app().await;
    a.connect_zendesk().await;
    a.connect_front().await;
    a.clear();
    for (method, path, body) in [
        ("GET", "/api/support/zendesk/tickets/4512", None),
        ("POST", "/api/support/zendesk/tickets/4512/issues", Some(json!({"team_id": a.team, "title": "x"}))),
        ("POST", "/api/support/zendesk/tickets/4512/links", Some(json!({"issue": "TNG-1", "import": "all"}))),
        ("DELETE", "/api/support/zendesk/tickets/4512/links/TNG-1", None),
        ("POST", "/api/support/zendesk/tickets/4512/draft", Some(json!({}))),
        ("GET", "/api/support/front/tickets/cnv_1", None),
    ] {
        let (s, v) = a.raw(method, path, body.clone(), Some(&a.maya_token)).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path} with a personal key: {v}");
        let (s, _) = a.raw(method, path, body, Some(&a.token)).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path}: an owner's key is no exception");
    }
    assert!(a.calls.lock().unwrap().is_empty(), "the vendor was never asked: {:?}", a.calls.lock().unwrap());
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM attachments WHERE source IN ('zendesk', 'front')"), 0);

    // The exchange: a member's key for a sidebar token; guests and strangers get none.
    let (s, v) = a.raw("POST", "/api/support/zendesk/sidebar/session", None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let sidebar = v["token"].as_str().unwrap().to_string();
    assert!(sidebar.starts_with("tsb_"));
    assert_eq!(a.raw("POST", "/api/support/zendesk/sidebar/session", None, Some(&a.guest_token)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.raw("POST", "/api/support/zendesk/sidebar/session", None, None).await.0, StatusCode::UNAUTHORIZED);
    // A sidebar token alone, or with a context for another ticket, a forged or expired context,
    // or another agent's email: refused.
    let now = a.store.now_ms();
    let cases = [
        (None, "no context"),
        (Some(context_for("zendesk", "4519", None, now)), "another ticket"),
        (Some(tangent_server::support::sidebar::sign_context("guessed", tangent_server::support::Provider::Zendesk, "4512", None, now / 1000, 600)), "a forged context"),
        (Some(context_for("zendesk", "4512", None, now - 3_600_000)), "an expired context"),
        (Some(context_for("zendesk", "4512", Some("ada@example.com"), now)), "another agent's email"),
        (Some(context_for("front", "4512", None, now)), "another help desk's context"),
    ];
    for (ctx, why) in cases {
        let (s, v) = a.send("GET", "/api/support/zendesk/tickets/4512", None, Some(&sidebar), ctx.as_deref()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{why}: {v}");
    }
    assert!(a.calls.lock().unwrap().is_empty());
    // The right context: Maya reads the ticket in her sidebar.
    let ctx = context_for("zendesk", "4512", Some("MAYA@example.com"), now);
    let (s, v) = a.send("GET", "/api/support/zendesk/tickets/4512", None, Some(&sidebar), Some(&ctx)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["ticket"]["requester"]["email"], "jane@globex.com");
    // Zendesk's proxy path: the context it signed is checked and handed back.
    let (s, v) = a.raw("POST", "/api/support/zendesk/sidebar/context", None, Some(&ctx)).await;
    assert_eq!((s, v["ticket"].as_str()), (StatusCode::OK, Some("4512")));
    assert_eq!(a.raw("POST", "/api/support/zendesk/sidebar/context", None, Some("forged.token.here")).await.0, StatusCode::FORBIDDEN);
    // A sidebar token is for this vendor's sidebar only: not Front's, not the rest of the API.
    let (s, _) = a.send("GET", "/api/support/front/tickets/cnv_1", None, Some(&sidebar), Some(&context_for("front", "cnv_1", None, now))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(a.raw("GET", "/api/support/zendesk/settings", None, Some(&sidebar)).await.0, StatusCode::UNAUTHORIZED);
    let (s, _) = a.raw("POST", "/graphql", Some(json!({"query": "{ viewer { id } }"})), Some(&sidebar)).await;
    assert!(s == StatusCode::BAD_REQUEST || s == StatusCode::UNAUTHORIZED, "graphql refuses a sidebar token: {s}");
    // Search reads only Tangent's issues: a sidebar token or a key both work.
    assert_eq!(a.raw("GET", "/api/support/zendesk/search?q=TNG-1", None, Some(&sidebar)).await.0, StatusCode::OK);
    // Signing out ends the token; it also lapses after eight hours.
    assert_eq!(a.raw("DELETE", "/api/support/zendesk/sidebar/session", None, Some(&sidebar)).await.0, StatusCode::NO_CONTENT);
    assert_eq!(a.send("GET", "/api/support/zendesk/tickets/4512", None, Some(&sidebar), Some(&ctx)).await.0, StatusCode::UNAUTHORIZED);
    let (_, v) = a.raw("POST", "/api/support/zendesk/sidebar/session", None, Some(&a.maya_token)).await;
    let later = v["token"].as_str().unwrap().to_string();
    a.store.set_now(Some(a.store.now_ms() + tangent_server::support::sidebar::TOKEN_TTL_MS + 1000));
    let fresh = context_for("zendesk", "4512", None, a.store.now_ms());
    assert_eq!(a.send("GET", "/api/support/zendesk/tickets/4512", None, Some(&later), Some(&fresh)).await.0, StatusCode::UNAUTHORIZED);
    // Without an app secret the vendor's sidebar isn't set up: nothing is read.
    let b = app().await;
    b.ok("POST", "/api/support/zendesk/connection", json!({"subdomain": "acme", "email": "admin@acme.com", "api_token": "zd-token", "api_url": format!("{}/z", b.api)})).await;
    b.clear();
    let (s, v) = b.http("GET", "/api/support/zendesk/tickets/4512", None, Some(&b.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("shared secret"), "{v}");
    assert!(b.calls.lock().unwrap().is_empty());
}

async fn page(a: &App, path: &str) -> (String, String) {
    let res = a.router.clone().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
    let csp = res.headers().get("content-security-policy").unwrap().to_str().unwrap().to_string();
    (csp, String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
}

/// The sidebar page may be framed only by the vendor's own sites (configurable), hears
/// `postMessage` only from them, keeps a sidebar token instead of the API key, and opens the
/// Link tab for Intercom's link sheet (`mode=link`).
#[tokio::test]
async fn the_sidebar_page_is_framed_and_messaged_only_by_its_help_desk() {
    let a = app().await;
    let (csp, html) = page(&a, "/support/zendesk/app").await;
    let ancestors = csp.split(';').map(str::trim).find(|d| d.starts_with("frame-ancestors")).unwrap();
    assert_eq!(ancestors, "frame-ancestors https://*.zendesk.com https://*.zdusercontent.com");
    let (csp, _) = page(&a, "/support/front/app").await;
    assert!(csp.contains("frame-ancestors https://app.frontapp.com https://*.frontapp.com") && !csp.contains("frame-ancestors *"), "{csp}");
    assert!(html.contains(r#"var ORIGINS = ["https://*.zendesk.com","https://*.zdusercontent.com"];"#), "the page knows its origins");
    assert!(html.contains("if (!allowedOrigin(e.origin) || !e.data || !e.data.tangentTicket) return;"), "messages from other origins are ignored");
    assert!(!html.contains(r#"setItem("tangent.key""#) && html.contains(r#"localStorage.removeItem("tangent.key")"#), "the API key is never kept (and an old one is removed)");
    assert!(html.contains(r#"api("POST", "/sidebar/session", null, k)"#), "the key is exchanged for a sidebar token");
    assert!(html.contains(r#"params.get("mode") === "link" ? "link" : "create""#), "Intercom's link sheet opens the Link tab");
    assert!(html.contains(r#"headers["X-Tangent-Context"] = context"#) && html.contains(r#"params.get("ctx")"#));
    // An operator may name the origins.
    let mut config = Config::new("http://tangent.test");
    config.support_frame_origins = Some(vec!["https://support.example.com".into()]);
    let b = App { router: router_with(a.store.clone(), config), ..app().await };
    let (csp, html) = page(&b, "/support/intercom/app").await;
    assert!(csp.ends_with("frame-ancestors https://support.example.com"), "{csp}");
    assert!(html.contains(r#"var ORIGINS = ["https://support.example.com"];"#));
    // The page's own origin check, run as the page runs it (macOS JavaScriptCore via osascript).
    #[cfg(target_os = "macos")]
    {
        let (_, html) = page(&a, "/support/zendesk/app").await;
        let start = html.find("/* origin-check:start */").unwrap();
        let end = html.find("/* origin-check:end */").unwrap();
        let script = format!(
            "{}\n[allowedOrigin('https://acme.zendesk.com'), allowedOrigin('https://1.apps.zdusercontent.com'), allowedOrigin('https://zendesk.com.evil.example'), allowedOrigin('https://evil.example'), allowedOrigin('http://acme.zendesk.com'), allowedOrigin('https://.zendesk.com'), allowedOrigin('null'), allowedOrigin('https://app.frontapp.com', ['https://app.frontapp.com'])].join(',')",
            &html[start..end]
        );
        let out = std::process::Command::new("osascript").args(["-l", "JavaScript", "-e", &script]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "true,true,false,false,false,false,false,true", "{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// The form lists workspace labels and the labels of teams the agent sees, never a private
/// team's labels.
#[tokio::test]
async fn the_form_hides_private_teams_labels() {
    let a = app().await;
    a.connect_zendesk().await;
    let sec: String = a.sql("SELECT id FROM teams WHERE key = 'SEC'");
    a.store.mutate(&a.admin, None, &[m("labels", "lbl-sec", "create", json!({"name": "Embargoed exploit", "color": "#000", "team_id": sec})), m("labels", "lbl-tng", "create", json!({"name": "Sync", "color": "#111", "team_id": a.team}))]).unwrap();
    let names = |v: &Value| v["form"]["labels"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let v = a.agent("GET", "/api/support/zendesk/tickets/4512", json!(null)).await;
    assert_eq!(names(&v), ["Bug", "Customer", "Sync"], "Maya sees workspace and TNG labels only");
    let v = a.ok("GET", "/api/support/zendesk/tickets/4512", json!(null)).await;
    assert!(names(&v).contains(&"Embargoed exploit".to_string()), "a SEC member does see it");
}

/// The poster queues each note durably before moving its cursor and retries a failed send
/// with a backoff; old seen states are pruned.
#[tokio::test]
async fn a_failed_vendor_note_is_retried() {
    let a = app().await;
    a.connect_zendesk().await;
    a.agent("POST", "/api/support/zendesk/tickets/4512/links", json!({"issue": "TNG-1"})).await;
    a.ok("PUT", "/api/support/zendesk/settings", json!({"reopen_on_completed": true})).await;
    a.dispatch().await;
    a.clear();
    // Zendesk is down for the first try (the shared retry's three attempts all fail).
    *a.failing.lock().unwrap() = 3;
    a.set_state("i1", "completed");
    assert_eq!(a.dispatch().await, 0);
    assert_eq!(a.calls("PUT", "/z/api/v2/tickets/4512.json").len(), 3);
    let (attempts, error): (i64, String) = a.store.with_conn(|c| c.query_row("SELECT attempts, last_error FROM support_outbox", [], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!(attempts, 1, "kept for a retry");
    assert!(error.contains("503"), "{error}");
    // The cursor moved past the op: running again doesn't plan the note twice, and the queued
    // note waits for its backoff.
    assert_eq!(a.dispatch().await, 0);
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM support_outbox"), 1);
    assert_eq!(a.calls("PUT", "/z/api/v2/tickets/4512.json").len(), 3, "not before the backoff");
    // After the backoff it goes out once, and leaves the queue.
    a.store.set_now(Some(a.store.now_ms() + tangent_server::support::poster::backoff_ms(1) + 1));
    assert_eq!(a.dispatch().await, 1);
    let sent = a.calls("PUT", "/z/api/v2/tickets/4512.json");
    assert_eq!(sent.len(), 4);
    assert_eq!(sent[3].body["ticket"]["status"], "open");
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM support_outbox"), 0);
    // Seen states of comments gone or older than a week are pruned.
    a.comment("i1", "First");
    a.dispatch().await;
    let seen = || a.sql::<i64>("SELECT COUNT(*) FROM support_seen_states WHERE issue_id LIKE 'comment:%'");
    let before = seen();
    assert!(before >= 1);
    a.store.set_now(Some(a.store.now_ms() + tangent_server::support::poster::SEEN_COMMENT_TTL_MS + 1));
    a.dispatch().await;
    assert_eq!(seen(), 0, "pruned after a week");
    // Gives up after the last try.
    a.comment("i1", "Second");
    a.ok("PUT", "/api/support/zendesk/settings", json!({"reopen_on_comment": true})).await;
    a.comment("i1", "Third");
    *a.failing.lock().unwrap() = 1000;
    for _ in 0..tangent_server::support::poster::MAX_ATTEMPTS {
        a.dispatch().await;
        a.store.set_now(Some(a.store.now_ms() + tangent_server::support::poster::BACKOFF_MS.last().unwrap() + 1));
    }
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM support_outbox"), 0, "dropped after {} tries", tangent_server::support::poster::MAX_ATTEMPTS);
}

// ---- support-connectors leftovers (wave 31) -----------------------------------------------------

/// The files of a stored (uncompressed) zip.
fn unzip(bytes: &[u8]) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    let mut i = 0;
    while i + 30 <= bytes.len() && bytes[i..i + 4] == [0x50, 0x4b, 0x03, 0x04] {
        let u16_at = |o: usize| u16::from_le_bytes([bytes[i + o], bytes[i + o + 1]]) as usize;
        let size = u32::from_le_bytes(bytes[i + 18..i + 22].try_into().unwrap()) as usize;
        let (name_len, extra) = (u16_at(26), u16_at(28));
        let name = String::from_utf8(bytes[i + 30..i + 30 + name_len].to_vec()).unwrap();
        let start = i + 30 + name_len + extra;
        out.insert(name, bytes[start..start + size].to_vec());
        i = start + size;
    }
    out
}

/// INT-46, INT-47: the Zendesk app package an admin uploads to put Tangent's sidebar in every
/// ticket: a ticket sidebar app loading this server's page, this host allowed for secure requests,
/// the secure `app_secret` setting the request proxy signs ticket contexts with, translations and
/// logos. Only people who manage integrations download it, once Zendesk is connected.
#[tokio::test]
async fn int46_zendesk_app_package_puts_the_sidebar_in_every_ticket() {
    let a = app().await;
    let get = |token: String| {
        let router = a.router.clone();
        async move {
            let res = router.oneshot(Request::get("/api/support/zendesk/app-package").header("authorization", format!("Bearer {token}")).body(Body::empty()).unwrap()).await.unwrap();
            let status = res.status();
            let kind = res.headers().get("content-type").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
            (status, kind, res.into_body().collect().await.unwrap().to_bytes().to_vec())
        }
    };
    assert_eq!(get(a.token.clone()).await.0, StatusCode::CONFLICT, "connect Zendesk first");
    a.connect_zendesk().await;
    assert_eq!(get(a.guest_token.clone()).await.0, StatusCode::FORBIDDEN, "only people who manage integrations");
    let (status, kind, zip) = get(a.token.clone()).await;
    assert_eq!((status, kind.as_str()), (StatusCode::OK, "application/zip"));
    let files = unzip(&zip);
    assert_eq!(files.keys().cloned().collect::<Vec<_>>(), vec!["assets/logo-small.png", "assets/logo.png", "manifest.json", "translations/en.json"]);
    let m: Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
    assert_eq!(m["location"]["support"]["ticket_sidebar"]["url"], "http://tangent.test/support/zendesk/app");
    assert_eq!((m["frameworkVersion"].as_str(), m["defaultLocale"].as_str()), (Some("2.0"), Some("en")));
    assert_eq!(m["domainWhitelist"], json!(["tangent.test"]));
    assert_eq!(m["parameters"], json!([{"name": "app_secret", "type": "text", "secure": true, "required": true}]));
    assert_eq!(m["author"]["email"], "ada@example.com");
    let t: Value = serde_json::from_slice(&files["translations/en.json"]).unwrap();
    assert_eq!(t["app"]["parameters"]["app_secret"]["label"], "Shared secret");
    for (name, size) in [("assets/logo.png", 320u32), ("assets/logo-small.png", 128)] {
        let png = &files[name];
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), size, "{name}");
    }
    // Settings name where each vendor's app is set up.
    let z = a.ok("GET", "/api/support/zendesk/settings", json!(null)).await;
    assert_eq!(z["setup"]["package_url"], "http://tangent.test/api/support/zendesk/app-package");
    let i = a.ok("GET", "/api/support/intercom/settings", json!(null)).await;
    assert_eq!(i["setup"], json!({"initialize_url": "http://tangent.test/api/support/intercom/canvas/initialize", "submit_url": "http://tangent.test/api/support/intercom/canvas/submit"}));
    let f = a.ok("GET", "/api/support/front/settings", json!(null)).await;
    assert_eq!(f["setup"]["plugin_url"], "http://tangent.test/support/front/app");
    // The page the package loads asks Zendesk for the ticket and has the proxy sign its context
    // with the secure setting, which the browser never sees.
    let (_, html) = page(&a, "/support/zendesk/app").await;
    for want in ["client.get(\"ticket.id\")", "secure: true", "\"{\" + \"{setting.app_secret}}\"", "/api/support/zendesk/sidebar/context"] {
        assert!(html.contains(want), "{want}");
    }
}

/// INT-58: Front's plugin SDK signs nothing, so in Front the sidebar works without a ticket
/// context for a Front teammate (matched by the signed-in person's email) who has access to one of
/// the conversation's inboxes, and for no one else. Nothing about the conversation is read before
/// that check passes.
#[tokio::test]
async fn int58_front_plugin_sidebar_works_for_front_teammates_only() {
    let a = app().await;
    a.connect_front().await;
    let now = a.store.now_ms();
    let token = |user: &str| a.store.with_conn(|c| tangent_server::support::sidebar::mint_token(c, user, tangent_server::support::Provider::Front, now)).unwrap().0;
    let maya = token(&a.maya);
    a.clear();
    let (s, v) = a.send("GET", "/api/support/front/tickets/cnv_1", None, Some(&maya), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["ticket"]["subject"], "Invoices page is blank");
    let paths: Vec<String> = a.calls.lock().unwrap().iter().map(|c| c.path.clone()).collect();
    assert_eq!(&paths[..3], ["/f/teammates/alt:email:maya@example.com", "/f/teammates/tea_1/inboxes", "/f/conversations/cnv_1/inboxes"]);
    // A conversation in an inbox Maya doesn't work: refused before reading it.
    a.clear();
    let (s, v) = a.send("GET", "/api/support/front/tickets/cnv_9", None, Some(&maya), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(!a.calls.lock().unwrap().iter().any(|c| c.path == "/f/conversations/cnv_9" || c.path.ends_with("/messages")));
    // Someone who isn't a Front teammate: refused, nothing read.
    let olly_key = a.outsider_token.clone();
    let olly = a.store.authenticate(&olly_key).unwrap();
    let olly = token(&olly);
    a.clear();
    let (s, _) = a.send("GET", "/api/support/front/tickets/cnv_1", None, Some(&olly), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(a.calls.lock().unwrap().iter().map(|c| c.path.clone()).collect::<Vec<_>>(), vec!["/f/teammates/alt:email:olly@example.com"]);
    // Maya files and links from the plugin with no context; the status and assignee show.
    let (s, v) = a.send("POST", "/api/support/front/tickets/cnv_1/issues", Some(json!({"team_id": a.team, "title": "Invoices page renders empty", "assignee_id": a.maya})), Some(&maya), None).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (s, _) = a.send("POST", "/api/support/front/tickets/cnv_1/links", Some(json!({"issue": "TNG-1"})), Some(&maya), None).await;
    assert_eq!(s, StatusCode::OK);
    let (_, v) = a.send("GET", "/api/support/front/tickets/cnv_1", None, Some(&maya), None).await;
    let linked: Vec<String> = v["linked"].as_array().unwrap().iter().map(|i| format!("{} {} {}", i["identifier"].as_str().unwrap(), i["state"]["name"].as_str().unwrap(), i["assignee"].as_str().unwrap_or("Unassigned"))).collect();
    assert_eq!(linked, vec!["TNG-4 Backlog Maya Member", "TNG-1 Todo Unassigned"]);
    // A personal key is still never enough, and the other vendors still need their context.
    assert_eq!(a.raw("GET", "/api/support/front/tickets/cnv_1", None, Some(&a.maya_token)).await.0, StatusCode::FORBIDDEN);
    a.connect_zendesk().await;
    let z = a.store.with_conn(|c| tangent_server::support::sidebar::mint_token(c, &a.maya, tangent_server::support::Provider::Zendesk, now)).unwrap().0;
    assert_eq!(a.send("GET", "/api/support/zendesk/tickets/4512", None, Some(&z), None).await.0, StatusCode::FORBIDDEN);
    // The page loads Front's plugin SDK and follows the selected conversation.
    let (_, html) = page(&a, "/support/front/app").await;
    for want in ["https://dl.frontapp.com/libs/plugin-sdk-1.8.1.min.js", "Front.contextUpdates.subscribe", "singleConversation", "Select one conversation"] {
        assert!(html.contains(want), "{want}");
    }
}

/// INT-46: agents sign in to the sidebar with their own Tangent account by email, inside the help
/// desk. The emailed sign-in is used once for a sidebar token and ends there; a personal API key
/// (the fallback) is never consumed.
#[tokio::test]
async fn the_sidebar_signs_in_by_email_and_keeps_no_session() {
    let a = app().await;
    let session = a.store.create_token(&a.maya, "email sign-in").unwrap();
    let (s, v) = a.raw_body("POST", "/api/support/zendesk/sidebar/session", json!({"consume": true}), &session).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert!(v["token"].as_str().unwrap().starts_with("tsb_"));
    assert_eq!(v["user"]["name"], "Maya Member");
    assert!(a.store.authenticate(&session).is_none(), "the email sign-in ended");
    let (s, _) = a.raw_body("POST", "/api/support/zendesk/sidebar/session", json!({"consume": true}), &a.maya_token).await;
    assert_eq!(s, StatusCode::CREATED);
    assert!(a.store.authenticate(&a.maya_token).is_some(), "an API key is kept");
    let (_, html) = page(&a, "/support/zendesk/app").await;
    for want in ["Sign in with email", "/api/auth/email/start", "/api/auth/email/verify", "\"consume\": true", "Use an API key instead"] {
        assert!(html.contains(want), "{want}");
    }
}

// ---- wave 31 fixes ----------------------------------------------------------------------------

/// A Tangent guest who is also an Intercom teammate gets no more than a guest may do with
/// support integrations (nothing, as in the sidebar), never the public-team access of an Intercom
/// teammate without a Tangent account.
#[tokio::test]
async fn intercom_guest_teammates_get_no_outsider_access() {
    let a = app().await;
    a.connect_intercom().await;
    let c = canvas(&a, "gus@example.com", Some("create"), json!({})).await;
    assert!(comp(&c, "team").is_none() && comp(&c, "create_submit").is_none(), "a guest gets no create form: {c}");
    assert!(texts(&c).iter().any(|t| t.contains("guest")), "{c}");
    let c = canvas(&a, "gus@example.com", Some("create_submit"), json!({"team": "TNG", "title": "From a guest"})).await;
    assert!(texts(&c).iter().any(|t| t.contains("guest")), "{c}");
    let made: i64 = a.sql("SELECT COUNT(*) FROM issues WHERE title = 'From a guest'");
    assert_eq!(made, 0);
    let c = canvas(&a, "gus@example.com", None, json!({})).await;
    assert!(texts(&c).iter().any(|t| t.contains("guest")), "{c}");
}

/// An Intercom teammate without a Tangent account sees no member list (as Slack outsiders):
/// the assignee picker offers nobody, and an email still can't name someone.
#[tokio::test]
async fn intercom_teammates_without_an_account_see_no_people() {
    let a = app().await;
    a.connect_intercom().await;
    let c = canvas(&a, "stranger@acme.com", Some("create"), json!({})).await;
    let names = comp(&c, "assignee").map(|x| x.to_string()).unwrap_or_default();
    assert!(!names.contains("Maya Member") && !names.contains("Ada Admin"), "{c}");
    // Maya, with her account, still sees her colleagues.
    let c = canvas(&a, "maya@example.com", Some("create"), json!({})).await;
    assert!(comp(&c, "assignee").unwrap().to_string().contains("Maya Member"), "{c}");
}

/// The hosted sidebar's REST create checks label and assignee ids against the viewer's own form,
/// as the canvas does: a private team's label or a guest is refused.
#[tokio::test]
async fn the_sidebar_create_checks_labels_and_assignee_against_the_form() {
    let a = app().await;
    a.connect_front().await;
    let sec: String = a.sql("SELECT id FROM teams WHERE key = 'SEC'");
    a.store.mutate(&a.admin, None, &[m("labels", "lbl-sec", "create", json!({"name": "Embargo", "color": "#000", "team_id": sec}))]).unwrap();
    let gus: String = a.sql("SELECT id FROM users WHERE email = 'gus@example.com'");
    let path = "/api/support/front/tickets/cnv_1/issues";
    let (s, v) = a.http("POST", path, Some(json!({"team_id": a.team, "title": "Private label", "label_ids": ["lbl-sec"]})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = a.http("POST", path, Some(json!({"team_id": a.team, "title": "Guest assignee", "assignee_id": gus})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let made: i64 = a.sql("SELECT COUNT(*) FROM issues WHERE title IN ('Private label', 'Guest assignee')");
    assert_eq!(made, 0);
    // What the form offers still works.
    let (s, v) = a.http("POST", path, Some(json!({"team_id": a.team, "title": "Fine", "assignee_id": a.maya, "label_ids": ["lbl-bug"]})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
}

/// The sidebar's email sign-in is ended when it can't be exchanged for a sidebar token, by the
/// server (a refused exchange) and by the page (when the exchange never answers).
#[tokio::test]
async fn a_failed_sidebar_exchange_ends_the_email_sign_in() {
    let a = app().await;
    let gus: String = a.sql("SELECT id FROM users WHERE email = 'gus@example.com'");
    let session = a.store.create_token(&gus, "email sign-in").unwrap();
    let (s, _) = a.raw_body("POST", "/api/support/zendesk/sidebar/session", json!({"consume": true}), &session).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(a.store.authenticate(&session).is_none(), "the refused email sign-in was left valid");
    // A refused personal key is not touched.
    let (s, _) = a.raw_body("POST", "/api/support/zendesk/sidebar/session", json!({"consume": true}), &a.guest_token).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(a.store.authenticate(&a.guest_token).is_some());
    // The page signs the email sign-in out when the exchange fails.
    let maya_session = a.store.create_token(&a.maya, "email sign-in").unwrap();
    let (s, _) = a.raw("DELETE", "/api/support/zendesk/sidebar/session", None, Some(&maya_session)).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(a.store.authenticate(&maya_session).is_none());
    let (_, html) = page(&a, "/support/zendesk/app").await;
    assert!(html.contains("api(\"DELETE\", \"/sidebar/session\", null, j.token)"), "the page ends a sign-in it couldn't exchange");
}

/// Front's teammate and inbox lookups are kept for a minute, per teammate and per conversation.
#[tokio::test]
async fn front_teammate_and_inbox_lookups_are_cached_for_a_minute() {
    let a = app().await;
    a.connect_front().await;
    let t0 = 1_796_990_400_000;
    a.store.set_now(Some(t0));
    let maya = a.store.with_conn(|c| tangent_server::support::sidebar::mint_token(c, &a.maya, tangent_server::support::Provider::Front, t0)).unwrap().0;
    let lookups = |a: &App| a.calls.lock().unwrap().iter().filter(|c| c.path.starts_with("/f/teammates/") || c.path.ends_with("/inboxes")).count();
    a.clear();
    for _ in 0..3 {
        let (s, v) = a.send("GET", "/api/support/front/tickets/cnv_1", None, Some(&maya), None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }
    assert_eq!(lookups(&a), 3, "one teammate, one teammate-inboxes and one conversation-inboxes call for three loads");
    a.store.set_now(Some(t0 + 61_000));
    a.send("GET", "/api/support/front/tickets/cnv_1", None, Some(&maya), None).await;
    assert_eq!(lookups(&a), 6, "looked up again after a minute");
}

#[tokio::test]
async fn cust15_pausing_one_source_preserves_links_other_sources_and_prior_requests() {
    let a = app().await;
    a.connect_intercom().await;
    a.connect_zendesk().await;
    let disable = |sources: Value| a.store.mutate(&a.admin, None, &[m("customer_settings", "customers", "update", json!({"disabled_sources":sources}))]).unwrap();
    disable(json!(["intercom"]));
    let path = "/api/support/intercom/tickets/215/links";
    let v = a.agent("POST", path, json!({"issue":"TNG-1"})).await;
    assert!(v["customer_request_id"].is_null(), "{v}");
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM customers"), 0);
    let v = a.agent("POST", "/api/support/zendesk/tickets/4512/issues", json!({"team_id":a.team, "title":"Keep support working"})).await;
    assert!(v["customer_request_id"].is_string(), "{v}");
    disable(json!(["zendesk"]));
    let again = a.agent("POST", path, json!({"issue":"TNG-1"})).await;
    assert!(again["customer_request_id"].is_string(), "{again}");
    let v = a.agent("POST", "/api/support/zendesk/tickets/4512/issues", json!({"team_id":a.team, "title":"File without feedback"})).await;
    assert!(v["customer_request_id"].is_null(), "{v}");
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM customer_requests"), 2);
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM issues WHERE title='File without feedback'"), 1);
}

#[tokio::test]
async fn cust14_syncs_companies_by_domain_tracks_identity_and_keeps_unmapped_values() {
    let a = app().await;
    a.connect_intercom().await;
    a.connect_front().await;
    a.connect_zendesk().await;
    let path = "/api/customer-attributes";
    let save = |value: Value| a.store.mutate(&a.admin, None, &[m("customer_settings", "customers", "update", json!({"attribute_sync":value}))]);
    let config = json!({"source":"intercom","fields":{"owner":"custom_attributes.rep","tier":"custom_attributes.tier","revenue":"monthly_spend","size":"size"},"allow_manual":true});
    a.store.mutate(&a.admin,None,&[m("customers","cust","create",json!({"name":"Old","domains":["acme.test","alias.test"],"external_ids":["crm:23"],"size":1}))]).unwrap();
    save(config.clone()).unwrap();
    assert!(save(json!({"source":"random"})).is_err());
    assert!(save(json!({"source":"intercom","fields":{"domains":"web"}})).is_err());
    assert!(save(json!({"source":"salesforce","fields":{"status":"Name FROM Account"}})).is_err());
    assert!(a.store.mutate(&a.maya,None,&[m("customer_settings","customers","update",json!({"attribute_sync":{}}))]).is_err());
    assert_eq!(a.http("POST",path,None,Some(&a.maya_token)).await.0, StatusCode::FORBIDDEN);
    let report = a.ok("POST",path,Value::Null).await;
    assert_eq!(report["changed"],1,"{report}");
    assert!(report["fields"].as_array().unwrap().contains(&json!("custom_attributes.rep")));
    assert_eq!(a.calls("POST","/i/companies/list").len(),2);
    let c = a.row("customers","cust");
    assert_eq!(c["name"],"Acme Group");
    assert_eq!(c["owner_id"],a.maya);
    assert_eq!(c["revenue"],2000);
    assert_eq!(c["size"],35);
    assert_eq!(a.row("customer_tiers", c["tier_id"].as_str().unwrap())["name"],"Premier");
    assert!(c["external_ids"].as_array().unwrap().contains(&json!("intercom:i77")));
    assert!(c["external_ids"].as_array().unwrap().contains(&json!("crm:23")));
    assert_eq!(a.sql::<i64>("SELECT COUNT(*) FROM customers"),1);
    assert_eq!(a.ok("POST",path,Value::Null).await["changed"],0);
    save(json!({"source":"zendesk","fields":{"status":"organization_fields.stage"}})).unwrap();
    assert_eq!(a.ok("POST",path,Value::Null).await["changed"],1);
    let c = a.row("customers","cust");
    assert_eq!(a.row("customer_statuses",c["status_id"].as_str().unwrap())["name"],"Renewing");
    assert_eq!(c["size"],35);
    save(json!({"source":"front","fields":{"size":"custom_fields.Seats"}})).unwrap();
    assert_eq!(a.ok("POST",path,Value::Null).await["changed"],1);
    let c = a.row("customers","cust");
    assert_eq!(c["size"],99);
    assert!(c["domains"].as_array().unwrap().contains(&json!("alias.test")));
    assert!(c["domains"].as_array().unwrap().contains(&json!("new.test")));
    // The editing preference is a client rule. API writes still work.
    a.store.mutate(&a.maya,None,&[m("customers","cust","update",json!({"size":7}))]).unwrap();
    save(json!({"source":"none"})).unwrap();
    assert_eq!(a.http("POST",path,None,Some(&a.token)).await.0,StatusCode::BAD_REQUEST);
    assert_eq!(a.row("customers","cust")["size"],7);
}

#[tokio::test]
async fn cust14_conflicting_ids_exclusions_and_invalid_values_do_not_replace_data() {
    let a = app().await;
    a.connect_intercom().await;
    let path = "/api/customer-attributes";
    let cfg = json!({"source":"intercom","fields":{"owner":"name","revenue":"name","size":"no_such_field"}});
    a.store.mutate(&a.admin, None, &[
        m("customers","acme","create",json!({"name":"Acme","domains":["acme.test"],"revenue":45,"size":3,"owner_id":a.maya})),
        m("customers","id-match","create",json!({"name":"Separate","external_ids":["intercom:i77"]})),
        m("customers","skip","create",json!({"name":"Other","domains":["other.test"]})),
        m("customer_settings","customers","update",json!({"attribute_sync":cfg,"excluded_domains":["other.test"]})),
    ]).unwrap();
    let report = a.ok("POST",path,Value::Null).await;
    assert_eq!(report["conflicts"],1,"{report}");
    assert_eq!(report["changed"],0);
    assert_eq!(a.row("customers","acme")["name"],"Acme");
    assert_eq!(a.row("customers","id-match")["name"],"Separate");
    assert_eq!(a.row("customers","skip")["name"],"Other");
    a.store.mutate(&a.admin,None,&[m("customers","id-match","update",json!({"external_ids":[]}))]).unwrap();
    let report = a.ok("POST",path,Value::Null).await;
    assert_eq!(report["invalid"],2);
    assert_eq!(report["missing"],json!(["no_such_field"]));
    let c = a.row("customers","acme");
    assert_eq!((c["size"].as_i64(),c["revenue"].as_i64()),(Some(3),Some(45)));
    assert_eq!(c["owner_id"],a.maya);
    let n = a.calls("POST","/i/companies/list").len();
    a.store.mutate(&a.admin,None,&[m("customer_settings","customers","update",json!({"enabled":false}))]).unwrap();
    assert!(tangent_server::support::attributes::refresh(&a.store,true).await.unwrap().is_none());
    assert_eq!(a.calls("POST","/i/companies/list").len(),n);
}

/// Stop the old source while its HTTP request is in flight. The reply
/// must not re-enable it or overwrite the customer's new local name.
#[tokio::test]
async fn cust14_discards_a_reply_after_an_admin_selects_none() {
    let a = app().await;
    let store = a.store.clone();
    let admin = a.admin.clone();
    let mock = Router::new().fallback(move |uri: Uri| {
        let store = store.clone();
        let admin = admin.clone();
        async move {
            if uri.path() == "/me" {
                return axum::Json(fixture("intercom_me"));
            }
            assert_eq!(uri.path(), "/companies/list");
            store.mutate(&admin, None, &[
                m("customer_settings", "customers", "update", json!({"attribute_sync":{"source":"none"}})),
                m("customers", "cust", "update", json!({"name":"Local edit"})),
            ]).unwrap();
            axum::Json(json!({"data":[{"company_id":"remote","website":"sample.test","name":"Stale name"}]}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    a.ok("POST", "/api/support/intercom/connection", json!({"access_token":"ic-token","client_secret":"ic-secret","api_url":base})).await;
    a.store.mutate(&a.admin, None, &[
        m("customers", "cust", "create", json!({"name":"Sample","domains":["sample.test"]})),
        m("customer_settings", "customers", "update", json!({"attribute_sync":{"source":"intercom"}})),
    ]).unwrap();
    let result = tangent_server::support::attributes::refresh(&a.store, false).await;
    assert!(result.unwrap_err().contains("source changed"));
    assert_eq!(a.row("customers", "cust")["name"], "Local edit");
    assert_eq!(a.row("customer_settings", "customers")["attribute_sync"]["source"], "none");
    assert!(a.ok("GET", "/api/customer-attributes", Value::Null).await["last"].is_null());
}
