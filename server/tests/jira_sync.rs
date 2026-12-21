//! Jira sync (`jira_sync/`, INT-28 to INT-40).
//!
//! Every Jira call goes to an in-process mock of Jira's REST API (v3 for Cloud, v2 for Server) and
//! its webhook registration API. The mock holds issues, comments and transitions, applies the
//! writes Tangent sends and records each request, so the tests check both directions: webhook
//! deliveries (the recorded payloads in `tests/fixtures/jira/`, signed the way Jira signs them)
//! coming in, and the poster's REST writes going out.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

const BASE: &str = "http://tangent.test";

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/jira/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

fn basic(user: &str, token: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{token}")))
}

#[derive(Clone, Debug)]
struct Call {
    method: String,
    path: String,
    auth: String,
    body: Value,
}

#[derive(Default)]
struct Jira {
    issues: HashMap<String, Value>,
    comments: HashMap<String, Vec<Value>>,
    calls: Vec<Call>,
    next: u64,
    extra_spaces: Vec<Value>,
    /// Issue ids whose edits Jira refuses with 403.
    forbid: Vec<String>,
}

type Shared = Arc<Mutex<Jira>>;

fn who(auth: &str) -> Option<(&'static str, &'static str)> {
    if auth == basic("ada@acme.test", "jira-token") {
        Some(("acc-admin", "Ada Admin"))
    } else if auth == basic("sam@acme.test", "sam-token") {
        Some(("acc-sam", "Sam Jira"))
    } else if auth == "Bearer svc-token" {
        Some(("acc-svc", "Tangent service account"))
    } else if auth == "Bearer pat-token" {
        Some(("jdoe", "Jo Doe"))
    } else if auth == "Bearer sam-pat" {
        Some(("sam", "Sam Server"))
    } else {
        None
    }
}

fn statuses() -> Value {
    json!([
        {"id": "1", "name": "To Do", "statusCategory": {"key": "new"}},
        {"id": "3", "name": "In Progress", "statusCategory": {"key": "indeterminate"}},
        {"id": "10001", "name": "Done", "statusCategory": {"key": "done"}}
    ])
}

fn transitions() -> Value {
    json!({"transitions": [
        {"id": "11", "name": "To Do", "to": {"name": "To Do", "statusCategory": {"key": "new"}}},
        {"id": "21", "name": "Start progress", "to": {"name": "In Progress", "statusCategory": {"key": "indeterminate"}}},
        {"id": "31", "name": "Done", "to": {"name": "Done", "statusCategory": {"key": "done"}}}
    ]})
}

async fn mock_jira() -> (String, Shared) {
    let state: Shared = Arc::new(Mutex::new(Jira { next: 100, ..Default::default() }));
    for f in ["issue_eng1", "epic_eng5"] {
        let i = fixture(f);
        state.lock().unwrap().issues.insert(i["id"].as_str().unwrap().to_string(), i);
    }
    state.lock().unwrap().comments.insert("10001".into(), vec![fixture("comment_20001")]);
    let s2 = state.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: String| {
        let st = s2.clone();
        async move {
            let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let path = uri.path().to_string();
            let full = uri.path_and_query().map(|p| p.to_string()).unwrap_or_default();
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let reply = |s: StatusCode, v: Value| (s, [("content-type", "application/json")], if v.is_null() { String::new() } else { v.to_string() });
            let mut j = st.lock().unwrap();
            j.calls.push(Call { method: method.to_string(), path: full.clone(), auth: auth.clone(), body: body.clone() });
            // The site's public tenant info, read to address it through Atlassian's gateway.
            if path == "/_edge/tenant_info" {
                return reply(StatusCode::OK, json!({"cloudId": "cloud-123"}));
            }
            // This mock also stands in for the gateway: `/ex/jira/<cloudId>/rest/…`.
            let path = path.strip_prefix("/ex/jira/cloud-123").map(str::to_string).unwrap_or(path);
            let Some((account, name)) = who(&auth) else {
                return reply(StatusCode::UNAUTHORIZED, json!({"errorMessages": ["Client must be authenticated JIRA-SECRET-BODY"]}));
            };
            let path = path.strip_prefix("/second").map(str::to_string).unwrap_or(path);
            if let Some(rest) = path.strip_prefix("/rest/webhooks/1.0/webhook") {
                return if rest.is_empty() { reply(StatusCode::CREATED, json!({"self": "https://acme.atlassian.net/rest/webhooks/1.0/webhook/7", "name": body["name"]})) } else { reply(StatusCode::OK, json!({})) };
            }
            // A second site served under /second (Jira Server's context path).
            let path = path.strip_prefix("/second").map(str::to_string).unwrap_or(path);
            let Some(rest) = path.strip_prefix("/rest/api/3").or_else(|| path.strip_prefix("/rest/api/2")) else { return reply(StatusCode::NOT_FOUND, json!({})) };
            let segs: Vec<&str> = rest.trim_matches('/').split('/').collect();
            match (method.as_str(), segs.as_slice()) {
                // Jira Server 8+: a user's key (`JIRAUSER…`) is not their username.
                ("GET", ["myself"]) if path.contains("/rest/api/2/") => reply(StatusCode::OK, json!({"key": format!("JIRAUSER-{account}"), "name": account, "displayName": name})),
                ("GET", ["myself"]) => reply(StatusCode::OK, json!({"accountId": account, "displayName": name, "key": account})),
                ("GET", ["project", "search"]) => {
                    let mut values = vec![json!({"id": "10000", "key": "ENG", "name": "Engineering"}), json!({"id": "10010", "key": "OPS", "name": "Operations"})];
                    values.extend(j.extra_spaces.clone());
                    reply(StatusCode::OK, json!({"values": values, "isLast": true, "startAt": 0}))
                }
                ("GET", ["project", _, "statuses"]) => reply(
                    StatusCode::OK,
                    json!([
                        {"id": "10002", "name": "Task", "subtask": false, "statuses": statuses()},
                        {"id": "10000", "name": "Epic", "subtask": false, "statuses": statuses()},
                        {"id": "10003", "name": "Sub-task", "subtask": true, "statuses": statuses()}
                    ]),
                ),
                ("GET", ["priority"]) => reply(StatusCode::OK, json!(["Highest", "High", "Medium", "Low", "Lowest"].iter().enumerate().map(|(i, n)| json!({"id": (i + 1).to_string(), "name": n})).collect::<Vec<_>>())),
                ("GET", ["field"]) => reply(StatusCode::OK, json!([{"id": "summary", "name": "Summary", "custom": false}, {"id": "customfield_10014", "name": "Epic Link", "custom": true}])),
                ("GET", ["issue", id]) => match j.issues.get(*id) {
                    Some(i) => reply(StatusCode::OK, i.clone()),
                    None => reply(StatusCode::NOT_FOUND, json!({"errorMessages": ["Issue does not exist"]})),
                },
                ("POST", ["issue"]) => {
                    j.next += 1;
                    let n = j.next;
                    let id = format!("{}", 10000 + n);
                    let space = body["fields"]["project"]["key"].as_str().unwrap_or("ENG").to_string();
                    let key = format!("{space}-{n}");
                    let mut fields = body["fields"].clone();
                    fields["status"] = json!({"name": "To Do", "statusCategory": {"key": "new"}});
                    fields["issuetype"] = json!({"name": "Task", "hierarchyLevel": 0});
                    j.issues.insert(id.clone(), json!({"id": id, "key": key, "fields": fields}));
                    reply(StatusCode::CREATED, json!({"id": id, "key": key, "self": format!("https://acme.atlassian.net/rest/api/3/issue/{id}")}))
                }
                ("PUT", ["issue", id]) => {
                    if j.forbid.iter().any(|f| f == id) {
                        return reply(StatusCode::FORBIDDEN, json!({"errorMessages": ["You do not have permission JIRA-SECRET-BODY"]}));
                    }
                    let Some(issue) = j.issues.get_mut(*id) else { return reply(StatusCode::NOT_FOUND, json!({})) };
                    for (k, v) in body["fields"].as_object().cloned().unwrap_or_default() {
                        let v = match k.as_str() {
                            "assignee" => {
                                if v.is_null() {
                                    v
                                } else {
                                    json!({"accountId": v["accountId"], "displayName": "someone"})
                                }
                            }
                            _ => v,
                        };
                        issue["fields"][k] = v;
                    }
                    reply(StatusCode::NO_CONTENT, Value::Null)
                }
                ("GET", ["issue", _, "transitions"]) => reply(StatusCode::OK, transitions()),
                ("POST", ["issue", id, "transitions"]) => {
                    let t = transitions()["transitions"].as_array().unwrap().iter().find(|t| t["id"] == body["transition"]["id"]).cloned();
                    let Some(t) = t else { return reply(StatusCode::BAD_REQUEST, json!({})) };
                    if let Some(issue) = j.issues.get_mut(*id) {
                        issue["fields"]["status"] = json!({"name": t["to"]["name"], "statusCategory": t["to"]["statusCategory"]});
                    }
                    reply(StatusCode::NO_CONTENT, Value::Null)
                }
                ("GET", ["issue", id, "comment", cid]) => {
                    let c = j.comments.get(*id).and_then(|l| l.iter().find(|c| c["id"] == *cid).cloned());
                    match c {
                        Some(c) => reply(StatusCode::OK, c),
                        None => reply(StatusCode::NOT_FOUND, json!({})),
                    }
                }
                ("POST", ["issue", id, "comment"]) => {
                    j.next += 1;
                    let cid = format!("{}", 30000 + j.next);
                    let c = json!({"id": cid, "author": {"accountId": account, "displayName": name}, "body": body["body"]});
                    j.comments.entry(id.to_string()).or_default().push(c);
                    reply(StatusCode::CREATED, json!({"id": cid}))
                }
                _ => reply(StatusCode::NOT_FOUND, json!({"errorMessages": ["no route"]})),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), state)
}

struct App {
    router: Router,
    store: Arc<Store>,
    admin: String,
    sam: String,
    maya: String,
    team: String,
    token: String,
    sam_token: String,
    maya_token: String,
    guest_token: String,
    jira: String,
    mock: Shared,
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Team TNG (no triage), a second team OPS, Ada (owner), Sam and Maya (members), a guest, labels
/// Bug and Customer, project label payments.
async fn app() -> App {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@acme.test"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let sam = store.create_user("Sam Member", Some("sam@acme.test"), "#654321").unwrap();
    tangent_server::auth::set_role(&store, &sam, "member").unwrap();
    let maya = store.create_user("Maya Member", Some("maya@acme.test"), "#654322").unwrap();
    tangent_server::auth::set_role(&store, &maya, "member").unwrap();
    let guest = store.create_user("Gus Guest", Some("gus@acme.test"), "#654323").unwrap();
    tangent_server::auth::set_role(&store, &guest, "guest").unwrap();
    let token = store.create_token(&admin, "test").unwrap();
    let sam_token = store.create_token(&sam, "test").unwrap();
    let maya_token = store.create_token(&maya, "test").unwrap();
    let guest_token = store.create_token(&guest, "test").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    store.mutate(&admin, None, &[m("teams", &team, "update", json!({"triage_enabled": false}))]).unwrap();
    for (i, u) in [&sam, &maya].iter().enumerate() {
        store.mutate(&admin, None, &[m("team_members", &format!("tm-{i}"), "create", json!({"team_id": team, "user_id": u}))]).unwrap();
    }
    store.mutate(&admin, None, &[m("labels", "lbl-bug", "create", json!({"name": "Bug", "color": "#f00"})), m("labels", "lbl-cust", "create", json!({"name": "Customer", "color": "#0f0"}))]).unwrap();
    store.mutate(&admin, None, &[m("project_labels", "pl-pay", "create", json!({"name": "payments", "color": "#00f"}))]).unwrap();
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (jira, mock) = mock_jira().await;
    // The mock also answers as Atlassian's API gateway.
    let mut config = Config::new(BASE);
    config.atlassian_gateway = jira.clone();
    let router = router_with(store.clone(), config);
    tangent_server::jira_sync::outbound::start(&store);
    // Only admins set up Jira here (the workspace's "Manage integrations" permission).
    let app0 = router_with(store.clone(), Config::new(BASE));
    let res = app0
        .oneshot(Request::builder().method("PUT").uri("/api/workspace/permissions").header("content-type", "application/json").header("authorization", format!("Bearer {token}")).body(Body::from(json!({"manage_integrations": "admin"}).to_string())).unwrap())
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.status());
    App { router, store, admin, sam, maya, team, token, sam_token, maya_token, guest_token, jira, mock }
}

async fn call(app: &App, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let res = app.router.clone().oneshot(req.body(body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty)).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn calls(app: &App, method: &str, path_part: &str) -> Vec<Call> {
    app.mock.lock().unwrap().calls.iter().filter(|c| c.method == method && c.path.contains(path_part)).cloned().collect()
}

struct SiteInfo {
    id: String,
    path: String,
    secret: String,
}

/// Connect the mock as a Cloud site with Ada's token; the webhook's path and secret are read from
/// what Tangent registered with Jira.
async fn connect(app: &App) -> SiteInfo {
    let (s, v) = call(app, "POST", "/api/jira/sites", Some(&app.token), Some(json!({"host": app.jira, "kind": "cloud", "email": "ada@acme.test", "token": "jira-token"}))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let reg = calls(app, "POST", "/rest/webhooks/1.0/webhook").pop().expect("webhook registered");
    let url = reg.body["url"].as_str().unwrap().to_string();
    SiteInfo { id: v["site_id"].as_str().unwrap().into(), path: url.strip_prefix(BASE).unwrap().to_string(), secret: reg.body["secret"].as_str().unwrap().to_string() }
}

async fn map(app: &App, site: &str, space: &str, direction: &str) -> (StatusCode, Value) {
    call(app, "POST", "/api/jira/mappings", Some(&app.token), Some(json!({"site_id": site, "space_key": space, "team_id": app.team, "direction": direction}))).await
}

async fn deliver(app: &App, path: &str, secret: Option<&str>, payload: &Value) -> (StatusCode, Value) {
    let body = payload.to_string();
    let mut req = Request::builder().method("POST").uri(path).header("content-type", "application/json");
    if let Some(s) = secret {
        req = req.header("x-hub-signature", tangent_server::jira_sync::inbound::sign(s, body.as_bytes()));
    }
    let res = app.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn issue_by_title(app: &App, title: &str) -> Option<Value> {
    app.store.with_conn(|c| c.query_row("SELECT id FROM issues WHERE title = ?1", [title], |r| r.get::<_, String>(0))).ok().and_then(|id| app.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::ISSUES, &id)).ok().flatten())
}

fn issue(app: &App, id: &str) -> Value {
    app.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::ISSUES, id)).unwrap().unwrap()
}

fn mock_issue(app: &App, id: &str) -> Value {
    app.mock.lock().unwrap().issues.get(id).cloned().unwrap()
}

async fn dispatch(app: &App) -> usize {
    tangent_server::jira_sync::outbound::dispatch_pending(&app.store, BASE).await
}

fn op_count(app: &App) -> i64 {
    app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ops", [], |r| r.get(0))).unwrap()
}

async fn link_sam(app: &App, site: &str) {
    let (s, v) = call(app, "POST", "/api/jira/accounts", Some(&app.sam_token), Some(json!({"site_id": site, "email": "sam@acme.test", "token": "sam-token"}))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
}

/// Connected, ENG mapped one-way, Sam linked, ENG-1 delivered.
async fn synced(app: &App) -> (SiteInfo, String) {
    let site = connect(app).await;
    assert_eq!(map(app, &site.id, "ENG", "jira").await.0, StatusCode::CREATED);
    link_sam(app, &site.id).await;
    let (s, v) = deliver(app, &site.path, Some(&site.secret), &fixture("webhook_issue_created")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["ok"], true, "{v}");
    let id = issue_by_title(app, "Checkout fails for EU cards").expect("created")["id"].as_str().unwrap().to_string();
    (site, id)
}

// ---- INT-28 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int28_connect_with_admin_token_installs_webhook_and_new_jira_items_create_linked_issues() {
    let app = app().await;
    // Only admins connect; a refused token is reported by status only.
    let (s, _) = call(&app, "POST", "/api/jira/sites", Some(&app.maya_token), Some(json!({"host": app.jira, "email": "ada@acme.test", "token": "jira-token"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, v) = call(&app, "POST", "/api/jira/sites", Some(&app.token), Some(json!({"host": app.jira, "email": "ada@acme.test", "token": "wrong"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.contains("HTTP 401") && !msg.contains("JIRA-SECRET-BODY"), "{msg}");
    let (s, _) = call(&app, "POST", "/api/jira/sites", Some(&app.token), Some(json!({"host": app.jira, "email": "", "token": "jira-token"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "Cloud needs the account's email");

    let site = connect(&app).await;
    let reg = calls(&app, "POST", "/rest/webhooks/1.0/webhook").pop().unwrap();
    assert_eq!(reg.auth, basic("ada@acme.test", "jira-token"), "Basic email:token");
    assert_eq!(reg.body["events"], json!(["jira:issue_created", "jira:issue_updated", "comment_created", "comment_updated"]));
    assert!(reg.body["url"].as_str().unwrap().starts_with(&format!("{BASE}/api/jira/webhook/{}/", site.id)));
    assert!(site.secret.len() >= 32, "a generated secret");
    let creds: String = app.store.with_conn(|c| c.query_row("SELECT credentials FROM integration_connections WHERE provider = 'jira'", [], |r| r.get(0))).unwrap();
    assert!(!creds.contains("jira-token"), "credentials are encrypted at rest");
    let (_, ov) = call(&app, "GET", "/api/jira", Some(&app.token), None).await;
    assert_eq!(ov["sites"][0]["webhook"], "installed");
    assert_eq!(ov["sites"][0]["enabled_by"], "Ada Admin");
    assert_eq!(ov["sites"][0]["spaces"].as_array().unwrap().len(), 2);
    let (s, _) = call(&app, "POST", "/api/jira/sites", Some(&app.token), Some(json!({"host": app.jira, "email": "ada@acme.test", "token": "jira-token"}))).await;
    assert_eq!(s, StatusCode::CONFLICT, "one connection per host");

    assert_eq!(map(&app, &site.id, "ENG", "jira").await.0, StatusCode::CREATED);
    // Unsigned or wrongly signed deliveries are refused.
    assert_eq!(deliver(&app, &site.path, None, &fixture("webhook_issue_created")).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(deliver(&app, &site.path, Some("not-the-secret"), &fixture("webhook_issue_created")).await.0, StatusCode::UNAUTHORIZED);
    let wrong_token = format!("/api/jira/webhook/{}/nope", site.id);
    assert_eq!(deliver(&app, &wrong_token, Some(&site.secret), &fixture("webhook_issue_created")).await.0, StatusCode::NOT_FOUND);

    let (s, v) = deliver(&app, &site.path, Some(&site.secret), &fixture("webhook_issue_created")).await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["result"].as_str().unwrap().starts_with("ENG-1: created"), "{v}");
    let i = issue_by_title(&app, "Checkout fails for EU cards").expect("a linked tracker issue");
    assert_eq!(i["team_id"], app.team);
    assert_eq!(i["source"], "jira");
    let id = i["id"].as_str().unwrap();
    let att: (String, String, String) = app.store.with_conn(|c| c.query_row("SELECT url, external_id, subtitle FROM attachments WHERE issue_id = ?1 AND source = 'jira'", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))).unwrap();
    assert_eq!(att, (format!("{}/browse/ENG-1", app.jira), "ENG-1".to_string(), "In Progress".to_string()));
    // The same delivery again creates nothing.
    let (_, v) = deliver(&app, &site.path, Some(&site.secret), &fixture("webhook_issue_created")).await;
    assert_eq!(v["result"], "ENG-1: nothing changed");
    let n: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issues WHERE title = 'Checkout fails for EU cards'", [], |r| r.get(0))).unwrap();
    assert_eq!(n, 1);
    // An item that existed before arrives with its first update.
    let mut old = fixture("issue_eng1");
    old["id"] = json!("10009");
    old["key"] = json!("ENG-9");
    old["fields"]["summary"] = json!("Older Jira issue");
    app.mock.lock().unwrap().issues.insert("10009".into(), old);
    let mut upd = fixture("webhook_issue_updated");
    upd["issue"]["id"] = json!("10009");
    let (_, v) = deliver(&app, &site.path, Some(&site.secret), &upd).await;
    assert!(v["result"].as_str().unwrap().starts_with("ENG-9: created"), "{v}");
    let audit: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type = 'integration.jira_connected'", [], |r| r.get(0))).unwrap_or(-1);
    assert_eq!(audit, 1);
}

// ---- INT-29 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int29_service_account_forces_a_manual_webhook_saved_with_its_secret() {
    let app = app().await;
    let before = calls(&app, "POST", "/rest/webhooks").len();
    let (s, v) = call(&app, "POST", "/api/jira/sites", Some(&app.token), Some(json!({"host": app.jira, "token": "svc-token", "service_account": true, "manual_webhook": false}))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(calls(&app, "POST", "/rest/webhooks").len(), before, "no webhook installed through the API");
    assert_eq!(calls(&app, "GET", "/myself").last().unwrap().auth, "Bearer svc-token", "the service account's scoped token");
    let url = v["webhook_url"].as_str().expect("the URL to give the Jira admin").to_string();
    let site = v["site_id"].as_str().unwrap().to_string();
    let (_, ov) = call(&app, "GET", "/api/jira", Some(&app.token), None).await;
    assert_eq!(ov["sites"][0]["manual_webhook"], true, "forced on");
    assert_eq!(ov["sites"][0]["webhook"], "awaiting_secret");
    let path = url.strip_prefix(BASE).unwrap().to_string();
    assert_eq!(map(&app, &site, "ENG", "jira").await.0, StatusCode::CREATED);
    // Refused until the admin saves the secret the Jira admin chose.
    assert_eq!(deliver(&app, &path, Some("shared-in-1password"), &fixture("webhook_issue_created")).await.0, StatusCode::FORBIDDEN);
    let (s, _) = call(&app, "PUT", &format!("/api/jira/sites/{site}/webhook"), Some(&app.maya_token), Some(json!({"secret": "shared-in-1password"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = call(&app, "PUT", &format!("/api/jira/sites/{site}/webhook"), Some(&app.token), Some(json!({"secret": "short"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, ov) = call(&app, "PUT", &format!("/api/jira/sites/{site}/webhook"), Some(&app.token), Some(json!({"secret": "shared-in-1password"}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ov["sites"][0]["webhook"], "manual");
    let (s, v) = deliver(&app, &path, Some("shared-in-1password"), &fixture("webhook_issue_created")).await;
    assert_eq!((s, v["ok"].clone()), (StatusCode::OK, json!(true)), "{v}");
    assert!(issue_by_title(&app, "Checkout fails for EU cards").is_some());
    assert_eq!(calls(&app, "GET", "/issue/10001").last().unwrap().auth, "Bearer svc-token");

    // A manual webhook with a normal user token (Jira Server with a personal access token).
    let host2 = format!("{}/second", app.jira);
    let (s, v) = call(&app, "POST", "/api/jira/sites", Some(&app.token), Some(json!({"host": host2, "kind": "server", "username": "jdoe", "token": "pat-token", "manual_webhook": true}))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert!(v["webhook_url"].is_string());
    let me = calls(&app, "GET", "/myself").pop().unwrap();
    assert_eq!((me.path.as_str(), me.auth.as_str()), ("/second/rest/api/2/myself", "Bearer pat-token"), "Server uses REST v2 and the PAT");
}

// ---- INT-30 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int30_each_space_maps_to_one_team_and_several_spaces_can_feed_a_team() {
    let app = app().await;
    let site = connect(&app).await;
    assert_eq!(map(&app, &site.id, "ENG", "jira").await.0, StatusCode::CREATED);
    assert_eq!(map(&app, &site.id, "OPS", "both").await.0, StatusCode::CREATED, "a second space into the same team");
    let (s, v) = map(&app, &site.id, "ENG", "jira").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("one team"));
    let (s, _) = map(&app, &site.id, "NOPE", "jira").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "only spaces Jira lists");
    let (s, _) = call(&app, "POST", "/api/jira/mappings", Some(&app.maya_token), Some(json!({"site_id": site.id, "space_key": "OPS", "team_id": app.team}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (_, ov) = call(&app, "GET", "/api/jira", Some(&app.token), None).await;
    let rows: Vec<(String, String, String)> = ov["mappings"].as_array().unwrap().iter().map(|m| (m["space_key"].as_str().unwrap().into(), m["team_key"].as_str().unwrap().into(), m["direction"].as_str().unwrap().into())).collect();
    assert_eq!(rows, vec![("ENG".into(), "TNG".into(), "jira".into()), ("OPS".into(), "TNG".into(), "both".into())]);
    assert_eq!(ov["mappings"][0]["space_name"], "Engineering");
    // An item in an unmapped space is not created.
    let mut other = fixture("issue_eng1");
    other["id"] = json!("10077");
    other["key"] = json!("WEB-1");
    other["fields"]["project"] = json!({"key": "WEB"});
    app.mock.lock().unwrap().issues.insert("10077".into(), other);
    let mut ev = fixture("webhook_issue_created");
    ev["issue"]["id"] = json!("10077");
    let (_, v) = deliver(&app, &site.path, Some(&site.secret), &ev).await;
    assert_eq!(v["result"], "WEB-1: space WEB is not mapped");
    // Members see no mappings; removing one works for admins.
    let (_, ov) = call(&app, "GET", "/api/jira", Some(&app.maya_token), None).await;
    assert_eq!(ov["mappings"], json!([]));
    assert!(ov["sites"][0].get("webhook_url").is_none(), "no webhook address for members");
    let mid = call(&app, "GET", "/api/jira", Some(&app.token), None).await.1["mappings"][1]["id"].as_str().unwrap().to_string();
    let (s, ov) = call(&app, "DELETE", &format!("/api/jira/mappings/{mid}"), Some(&app.token), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ov["mappings"].as_array().unwrap().len(), 1);
}

// ---- INT-31 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int31_one_way_mappings_never_create_in_jira_two_way_ones_do() {
    let app = app().await;
    let (site, synced_id) = synced(&app).await;
    // One-way: an issue made in Tangent stays in Tangent…
    app.store.mutate(&app.admin, None, &[m("issues", "local-1", "create", json!({"team_id": app.team, "title": "Made in Tangent"}))]).unwrap();
    dispatch(&app).await;
    assert!(calls(&app, "POST", "/rest/api/3/issue").is_empty(), "one-way: Jira creates, Tangent doesn't");
    // …while edits to synced issues flow both ways.
    app.store.mutate(&app.admin, None, &[m("issues", &synced_id, "update", json!({"title": "Checkout fails for EU cards (Visa)"}))]).unwrap();
    dispatch(&app).await;
    assert_eq!(mock_issue(&app, "10001")["fields"]["summary"], "Checkout fails for EU cards (Visa)");

    // Two-way: switching the mapping makes new issues in the team go to Jira as Tasks.
    let mid = call(&app, "GET", "/api/jira", Some(&app.token), None).await.1["mappings"][0]["id"].as_str().unwrap().to_string();
    let (s, _) = call(&app, "PUT", &format!("/api/jira/mappings/{mid}"), Some(&app.token), Some(json!({"direction": "sideways"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "PUT", &format!("/api/jira/mappings/{mid}"), Some(&app.token), Some(json!({"direction": "both"}))).await.0, StatusCode::OK);
    app.store.mutate(&app.sam, None, &[m("issues", "local-2", "create", json!({"team_id": app.team, "title": "Made in Tangent, two-way", "description": "Steps: **click** pay", "priority": 2, "label_ids": ["lbl-bug"]}))]).unwrap();
    dispatch(&app).await;
    let created = calls(&app, "POST", "/rest/api/3/issue").into_iter().find(|c| c.path == "/rest/api/3/issue").expect("created in Jira");
    let f = &created.body["fields"];
    assert_eq!(f["project"], json!({"key": "ENG"}));
    assert_eq!(f["issuetype"], json!({"id": "10002"}), "Task");
    assert_eq!(f["summary"], "Made in Tangent, two-way");
    assert_eq!(f["priority"], json!({"name": "High"}));
    assert_eq!(f["labels"], json!(["Bug"]));
    assert_eq!(f["description"]["content"][0]["content"][1], json!({"type": "text", "text": "click", "marks": [{"type": "strong"}]}));
    assert_eq!(f["reporter"], json!({"accountId": "acc-sam"}), "the creator's linked account reports it");
    let key: String = app.store.with_conn(|c| c.query_row("SELECT jira_key FROM jira_links WHERE tangent_id = 'local-2'", [], |r| r.get(0))).unwrap();
    assert_eq!(key, "ENG-101");
    // Status follows through a transition (new issues land in Todo = Jira's To Do category already).
    assert_eq!(mock_issue(&app, "10101")["fields"]["status"]["name"], "To Do");
    // An issue moved into the two-way team is not created in Jira.
    let (other, _) = seed::create_team(&app.store, &app.admin, "OTH", "Other", "#111").unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "moved", "create", json!({"team_id": other, "title": "Moved later"}))]).unwrap();
    dispatch(&app).await;
    app.store.mutate(&app.admin, None, &[m("issues", "moved", "update", json!({"team_id": app.team}))]).unwrap();
    dispatch(&app).await;
    assert_eq!(calls(&app, "POST", "/rest/api/3/issue").iter().filter(|c| c.path == "/rest/api/3/issue").count(), 1, "moved issues are not created");
    let _ = site;
}

// ---- INT-32 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int32_fields_stay_aligned_both_ways_without_echo_loops() {
    let app = app().await;
    let (site, id) = synced(&app).await;
    let i = issue(&app, &id);
    assert_eq!(i["title"], "Checkout fails for EU cards");
    assert_eq!(i["description"], "Customers in **Austria** see a 502 on pay.\n\n- Open the cart\n- Pay with a `SEPA` card", "ADF read as Markdown");
    assert_eq!(i["assignee_id"], app.sam, "assignee through Sam's linked account");
    assert_eq!(i["creator_id"], app.sam, "reporter -> creator");
    assert_eq!(i["priority"], 2, "High");
    let state: String = app.store.with_conn(|c| c.query_row("SELECT name FROM workflow_states WHERE id = ?1", [i["state_id"].as_str().unwrap()], |r| r.get(0))).unwrap();
    assert_eq!(state, "In Progress");
    let labels: Vec<String> = i["label_ids"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).collect();
    assert!(labels.contains(&"lbl-bug".to_string()), "existing label Bug");
    assert_eq!(labels.len(), 2, "Bug and the Backend component; `needs-repro` has no tracker label and is not made");
    assert_eq!(i["due_date"], "2026-12-20");

    // Jira -> Tangent: an edit in Jira.
    {
        let mut j = app.mock.lock().unwrap();
        let f = &mut j.issues.get_mut("10001").unwrap()["fields"];
        f["summary"] = json!("Checkout fails for EU and UK cards");
        f["status"] = json!({"name": "Done", "statusCategory": {"key": "done"}});
        f["priority"] = json!({"name": "Highest"});
        f["duedate"] = json!("2026-12-24");
        f["assignee"] = Value::Null;
    }
    let (_, v) = deliver(&app, &site.path, Some(&site.secret), &fixture("webhook_issue_updated")).await;
    assert!(v["result"].as_str().unwrap().contains("updated"), "{v}");
    let i = issue(&app, &id);
    assert_eq!(i["title"], "Checkout fails for EU and UK cards");
    assert_eq!(i["priority"], 1);
    assert_eq!(i["due_date"], "2026-12-24");
    assert!(i["assignee_id"].is_null());
    assert!(i["completed_at"].is_string(), "Done -> completed status");
    // The poster sends none of the sync's own writes back.
    let puts = calls(&app, "PUT", "/issue/10001").len();
    dispatch(&app).await;
    assert_eq!(calls(&app, "PUT", "/issue/10001").len(), puts, "no echo to Jira");

    // Tangent -> Jira: Maya edits; only changed fields go, with ADF and a transition.
    let todo: String = app.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND name = 'In Progress'", [&app.team], |r| r.get(0))).unwrap();
    let comp: String = app.store.with_conn(|c| c.query_row("SELECT label_id FROM jira_component_labels", [], |r| r.get(0))).unwrap();
    app.store
        .mutate(&app.maya, None, &[m("issues", &id, "update", json!({"description": "Now with a [log](https://logs.test/1).", "priority": 3, "assignee_id": app.sam, "state_id": todo, "due_date": null, "label_ids": ["lbl-bug", "lbl-cust", comp]}))])
        .unwrap();
    dispatch(&app).await;
    let put = calls(&app, "PUT", "/issue/10001").pop().unwrap();
    let f = put.body["fields"].as_object().unwrap();
    let mut keys: Vec<&String> = f.keys().collect();
    keys.sort();
    assert_eq!(keys, vec!["assignee", "description", "duedate", "labels", "priority"], "only what changed (components unchanged)");
    assert_eq!(f["assignee"], json!({"accountId": "acc-sam"}));
    assert_eq!(f["priority"], json!({"name": "Medium"}));
    assert_eq!(f["labels"], json!(["Bug", "Customer", "needs-repro"]), "Jira-only labels stay in Jira");
    assert_eq!(f["description"]["content"][0]["content"][1]["marks"][0]["attrs"]["href"], "https://logs.test/1");
    assert!(f["duedate"].is_null());
    assert_eq!(mock_issue(&app, "10001")["fields"]["status"]["name"], "In Progress", "moved by the matching transition");
    assert_eq!(calls(&app, "POST", "/issue/10001/transitions").pop().unwrap().body, json!({"transition": {"id": "21"}}));

    // Jira's echo of that edit writes nothing in Tangent, so nothing goes back again.
    let ops = op_count(&app);
    let (_, v) = deliver(&app, &site.path, Some(&site.secret), &fixture("webhook_issue_updated")).await;
    assert_eq!(v["result"], "ENG-1: nothing changed", "loop stopped");
    assert_eq!(op_count(&app), ops);
    assert_eq!(dispatch(&app).await, 0);
}

// ---- INT-33 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int33_epics_arrive_as_projects_and_stay_in_sync() {
    let app = app().await;
    let (site, issue_id) = synced(&app).await;
    let mut ev = fixture("webhook_issue_created");
    ev["issue"]["id"] = json!("10005");
    let (_, v) = deliver(&app, &site.path, Some(&site.secret), &ev).await;
    assert!(v["result"].as_str().unwrap().starts_with("ENG-5: created project"), "{v}");
    let pid: String = app.store.with_conn(|c| c.query_row("SELECT tangent_id FROM jira_links WHERE kind = 'project' AND jira_key = 'ENG-5'", [], |r| r.get(0))).unwrap();
    let p = app.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::PROJECTS, &pid)).unwrap().unwrap();
    assert_eq!(p["name"], "EU payments overhaul");
    assert_eq!(p["description"], "Everything for SEPA and local cards.");
    assert_eq!(p["status"], "started");
    assert_eq!(p["priority"], 1);
    assert_eq!(p["lead_id"], app.sam, "epic assignee -> lead");
    assert_eq!(p["label_ids"], json!(["pl-pay"]));
    assert_eq!(p["team_ids"], json!([app.team]));
    let link: String = app.store.with_conn(|c| c.query_row("SELECT url FROM project_links WHERE project_id = ?1", [&pid], |r| r.get(0))).unwrap();
    assert_eq!(link, format!("{}/browse/ENG-5", app.jira));
    let issues_before: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issues", [], |r| r.get(0))).unwrap();
    // A child issue joins the project.
    app.mock.lock().unwrap().issues.get_mut("10001").unwrap()["fields"]["parent"] = json!({"id": "10005", "key": "ENG-5"});
    deliver(&app, &site.path, Some(&site.secret), &fixture("webhook_issue_updated")).await;
    assert_eq!(issue(&app, &issue_id)["project_id"], pid);
    let issues_after: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issues", [], |r| r.get(0))).unwrap();
    assert_eq!(issues_before, issues_after, "an epic is not an issue");
    // Taking the issue out of the project removes the epic as its Jira parent; putting it back sets it.
    app.store.mutate(&app.maya, None, &[m("issues", &issue_id, "update", json!({"project_id": null}))]).unwrap();
    dispatch(&app).await;
    assert_eq!(calls(&app, "PUT", "/issue/10001").pop().unwrap().body["fields"], json!({"parent": null}));
    app.store.mutate(&app.maya, None, &[m("issues", &issue_id, "update", json!({"project_id": pid}))]).unwrap();
    dispatch(&app).await;
    assert_eq!(calls(&app, "PUT", "/issue/10001").pop().unwrap().body["fields"], json!({"parent": {"id": "10005"}}));
    // Tangent -> Jira: the project's edits go to the epic.
    app.store.mutate(&app.admin, None, &[m("projects", &pid, "update", json!({"name": "EU payments overhaul 2027", "status": "completed", "priority": 2}))]).unwrap();
    dispatch(&app).await;
    let e = mock_issue(&app, "10005");
    assert_eq!(e["fields"]["summary"], "EU payments overhaul 2027");
    assert_eq!(e["fields"]["priority"], json!({"name": "High"}));
    assert_eq!(e["fields"]["status"]["name"], "Done");
    // And Jira -> Tangent for the epic.
    app.mock.lock().unwrap().issues.get_mut("10005").unwrap()["fields"]["description"] = json!({"type": "doc", "version": 1, "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Scope moved to 2027."}]}]});
    let (_, v) = deliver(&app, &site.path, Some(&site.secret), &ev).await;
    assert_eq!(v["result"], "ENG-5: updated project description", "only the description changed in Jira");
}

// ---- INT-34 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int34_components_are_labels_that_cant_be_grouped_or_deleted_and_removal_clears_jira() {
    let app = app().await;
    let (_site, id) = synced(&app).await;
    let label: (String, String, Option<String>) = app.store.with_conn(|c| c.query_row("SELECT l.id, l.name, l.team_id FROM labels l JOIN jira_component_labels j ON j.label_id = l.id", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))).unwrap();
    assert_eq!(label.1, "Component: Backend");
    assert_eq!(label.2.as_deref(), Some(app.team.as_str()));
    assert!(issue(&app, &id)["label_ids"].as_array().unwrap().contains(&json!(label.0)));
    // People can't group, rename or delete it.
    app.store.mutate(&app.admin, None, &[m("labels", "grp", "create", json!({"name": "Area", "is_group": true}))]).unwrap();
    for (data, what) in [(json!({"parent_id": "grp"}), "group"), (json!({"name": "Backend"}), "rename"), (json!({"is_group": true}), "make a group")] {
        let e = app.store.mutate(&app.admin, None, &[m("labels", &label.0, "update", data)]).expect_err(what);
        assert!(e.message.contains("Jira component"), "{what}: {}", e.message);
    }
    let e = app.store.mutate(&app.admin, None, &[m("labels", &label.0, "delete", json!({}))]).expect_err("delete");
    assert!(e.message.contains("can't be deleted"), "{}", e.message);
    // Its color may change, like any label.
    app.store.mutate(&app.admin, None, &[m("labels", &label.0, "update", json!({"color": "#123123"}))]).unwrap();
    // The apps learn which labels are components, to hide Group and Delete for them.
    let (_, ov) = call(&app, "GET", "/api/jira", Some(&app.maya_token), None).await;
    assert_eq!(ov["component_labels"], json!([label.0]));
    // Removing it from the issue clears the component in Jira.
    app.store.mutate(&app.maya, None, &[m("issues", &id, "update", json!({"label_ids": ["lbl-bug"]}))]).unwrap();
    dispatch(&app).await;
    let put = calls(&app, "PUT", "/issue/10001").pop().unwrap();
    assert_eq!(put.body["fields"]["components"], json!([]));
    assert!(put.body["fields"].get("labels").is_none(), "labels unchanged");
    assert_eq!(mock_issue(&app, "10001")["fields"]["components"], json!([]));
}

// ---- INT-35 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int35_people_link_their_atlassian_account_so_assignee_and_creator_map() {
    let app = app().await;
    let site = connect(&app).await;
    assert_eq!(map(&app, &site.id, "ENG", "jira").await.0, StatusCode::CREATED);
    // Before Sam links: unassigned, and the creator falls back to the person who configured Jira.
    deliver(&app, &site.path, Some(&site.secret), &fixture("webhook_issue_created")).await;
    let i = issue_by_title(&app, "Checkout fails for EU cards").unwrap();
    assert!(i["assignee_id"].is_null());
    assert_eq!(i["creator_id"], app.admin);
    // A Tangent edit meanwhile doesn't unassign Jira's (unmapped) assignee.
    app.store.mutate(&app.maya, None, &[m("issues", i["id"].as_str().unwrap(), "update", json!({"title": "Checkout fails for EU cards"}))]).unwrap();
    app.store.mutate(&app.maya, None, &[m("issues", i["id"].as_str().unwrap(), "update", json!({"priority": 3}))]).unwrap();
    dispatch(&app).await;
    let put = calls(&app, "PUT", "/issue/10001").pop().expect("the priority went to Jira");
    assert!(put.body["fields"].get("assignee").is_none(), "{}", put.body);
    assert_eq!(mock_issue(&app, "10001")["fields"]["assignee"]["accountId"], "acc-sam");
    // Linking checks the token with Jira and keeps the account id.
    let (s, v) = call(&app, "POST", "/api/jira/accounts", Some(&app.sam_token), Some(json!({"site_id": site.id, "email": "sam@acme.test", "token": "bad"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(!v.to_string().contains("JIRA-SECRET-BODY"));
    let (s, _) = call(&app, "POST", "/api/jira/accounts", Some(&app.guest_token), Some(json!({"site_id": site.id, "email": "sam@acme.test", "token": "sam-token"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "guests don't link");
    link_sam(&app, &site.id).await;
    let (_, ov) = call(&app, "GET", "/api/jira", Some(&app.sam_token), None).await;
    assert_eq!(ov["sites"][0]["my_account"], json!({"account_id": "acc-sam", "display_name": "Sam Jira"}));
    assert_eq!(ov["may_manage"], false);
    let (s, _) = call(&app, "POST", "/api/jira/accounts", Some(&app.maya_token), Some(json!({"site_id": site.id, "email": "sam@acme.test", "token": "sam-token"}))).await;
    assert_eq!(s, StatusCode::CONFLICT, "one person per Atlassian account");
    // Reassigned in Jira to Ola (no linked account): still unassigned here.
    app.mock.lock().unwrap().issues.get_mut("10001").unwrap()["fields"]["assignee"] = json!({"accountId": "acc-ola", "displayName": "Ola Jira"});
    let mut upd = fixture("webhook_issue_updated");
    upd["user"] = json!({"accountId": "acc-ola"});
    deliver(&app, &site.path, Some(&site.secret), &upd).await;
    assert!(issue_by_title(&app, "Checkout fails for EU cards").unwrap()["assignee_id"].is_null());
    // Back to Sam, now linked: it maps to him.
    app.mock.lock().unwrap().issues.get_mut("10001").unwrap()["fields"]["assignee"] = json!({"accountId": "acc-sam", "displayName": "Sam Jira"});
    deliver(&app, &site.path, Some(&site.secret), &upd).await;
    assert_eq!(issue_by_title(&app, "Checkout fails for EU cards").unwrap()["assignee_id"], app.sam);
    // Assigning Sam in Tangent sends his account id; Maya (unlinked) is left alone in Jira.
    let id = issue_by_title(&app, "Checkout fails for EU cards").unwrap()["id"].as_str().unwrap().to_string();
    app.store.mutate(&app.admin, None, &[m("issues", &id, "update", json!({"assignee_id": app.maya}))]).unwrap();
    let puts = calls(&app, "PUT", "/issue/10001").len();
    dispatch(&app).await;
    assert!(calls(&app, "PUT", "/issue/10001").iter().skip(puts).all(|c| c.body["fields"].get("assignee").is_none()), "an unlinked assignee is not pushed");
    // Unlinking removes the mapping and the stored credentials.
    let (s, ov) = call(&app, "DELETE", &format!("/api/jira/accounts/{}", site.id), Some(&app.sam_token), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(ov["sites"][0]["my_account"].is_null());
    let n: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM integration_connections WHERE provider = 'jira' AND user_id IS NOT NULL", [], |r| r.get(0))).unwrap();
    assert_eq!(n, 0);
}

// ---- INT-36 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int36_synced_thread_replies_post_as_the_linked_user() {
    let app = app().await;
    let (site, id) = synced(&app).await;
    // Jira -> Tangent: an unlinked Jira user's comment shows under their name.
    let (_, v) = deliver(&app, &site.path, Some(&site.secret), &fixture("webhook_comment_created")).await;
    assert!(v["result"].as_str().unwrap().starts_with("comment 20001: created"), "{v}");
    let (body, created_as): (String, Option<String>) = app.store.with_conn(|c| c.query_row("SELECT body, created_as FROM comments WHERE issue_id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!(body, "Reproduced on **staging**.");
    assert!(created_as.unwrap().contains("Ola Jira (Jira)"));
    let (_, v) = deliver(&app, &site.path, Some(&site.secret), &fixture("webhook_comment_created")).await;
    assert_eq!(v["result"], "comment 20001: already synced");
    dispatch(&app).await;
    assert!(calls(&app, "POST", "/comment").is_empty(), "imported comments never go back");

    // Tangent -> Jira: Sam (linked) replies; it posts with his own credentials.
    app.store.mutate(&app.sam, None, &[m("comments", "c-sam", "create", json!({"issue_id": id, "body": "Fixed the **rate** table."}))]).unwrap();
    // Maya has no linked account: her reply stays in Tangent.
    app.store.mutate(&app.maya, None, &[m("comments", "c-maya", "create", json!({"issue_id": id, "body": "Thanks!"}))]).unwrap();
    dispatch(&app).await;
    let posts = calls(&app, "POST", "/issue/10001/comment");
    assert_eq!(posts.len(), 1, "only the linked person's reply");
    assert_eq!(posts[0].auth, basic("sam@acme.test", "sam-token"), "as Sam, not the integration account");
    assert_eq!(posts[0].body["body"]["content"][0]["content"][1], json!({"type": "text", "text": "rate", "marks": [{"type": "strong"}]}));
    // Jira's webhook for Sam's comment is recognised and not copied back.
    let cid = app.mock.lock().unwrap().comments["10001"].last().unwrap()["id"].as_str().unwrap().to_string();
    let mut ev = fixture("webhook_comment_created");
    ev["comment"]["id"] = json!(cid);
    let (_, v) = deliver(&app, &site.path, Some(&site.secret), &ev).await;
    assert_eq!(v["result"], format!("comment {cid}: already synced"));
    let n: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM comments WHERE issue_id = ?1", [&id], |r| r.get(0))).unwrap();
    assert_eq!(n, 3, "Ola's, Sam's and Maya's; no duplicate");
    // A Jira comment by Sam's Atlassian account is written as Sam.
    app.mock.lock().unwrap().comments.get_mut("10001").unwrap().push(json!({"id": "20002", "author": {"accountId": "acc-sam", "displayName": "Sam Jira"}, "body": {"type": "doc", "version": 1, "content": [{"type": "paragraph", "content": [{"type": "text", "text": "From Jira directly."}]}]}}));
    let mut ev = fixture("webhook_comment_created");
    ev["comment"]["id"] = json!("20002");
    deliver(&app, &site.path, Some(&site.secret), &ev).await;
    let (user, ca): (String, Option<String>) = app.store.with_conn(|c| c.query_row("SELECT user_id, created_as FROM comments WHERE body = 'From Jira directly.'", [], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!((user.as_str(), ca), (app.sam.as_str(), None));
}

// ---- INT-37 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int37_banner_shows_link_state_and_sync_or_permission_errors() {
    let app = app().await;
    let (_site, id) = synced(&app).await;
    let (s, v) = call(&app, "GET", &format!("/api/jira/items/issues/{id}"), Some(&app.maya_token), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["linked"], true);
    assert_eq!(v["key"], "ENG-1");
    assert_eq!(v["url"], format!("{}/browse/ENG-1", app.jira));
    assert_eq!(v["state"], "synced");
    assert_eq!(v["direction"], "jira");
    assert_eq!(v["account_linked"], false, "Maya hasn't linked, so her replies stay here");
    assert_eq!(call(&app, "GET", &format!("/api/jira/items/issues/{id}"), Some(&app.sam_token), None).await.1["account_linked"], true);
    app.store.mutate(&app.admin, None, &[m("issues", "plain", "create", json!({"team_id": app.team, "title": "Not synced"}))]).unwrap();
    assert_eq!(call(&app, "GET", "/api/jira/items/issues/plain", Some(&app.maya_token), None).await.1, json!({"linked": false}));
    assert_eq!(call(&app, "GET", &format!("/api/jira/items/issues/{id}"), None, None).await.0, StatusCode::UNAUTHORIZED);
    // Jira refuses an edit: the banner says why, without anything Jira wrote.
    app.mock.lock().unwrap().forbid.push("10001".into());
    app.store.mutate(&app.maya, None, &[m("issues", &id, "update", json!({"title": "Edited without permission in Jira"}))]).unwrap();
    dispatch(&app).await;
    let (_, v) = call(&app, "GET", &format!("/api/jira/items/issues/{id}"), Some(&app.maya_token), None).await;
    assert_eq!(v["state"], "error");
    let e = v["error"].as_str().unwrap();
    assert!(e.contains("HTTP 403") && e.contains("permission") && !e.contains("JIRA-SECRET-BODY"), "{e}");
    let (_, ov) = call(&app, "GET", "/api/jira", Some(&app.token), None).await;
    assert_eq!(ov["mappings"][0]["errors"], 1, "the mapping counts items in error");
    // Fixed in Jira: the next sync clears it.
    app.mock.lock().unwrap().forbid.clear();
    app.store.mutate(&app.maya, None, &[m("issues", &id, "update", json!({"title": "Edited again"}))]).unwrap();
    dispatch(&app).await;
    assert_eq!(call(&app, "GET", &format!("/api/jira/items/issues/{id}"), Some(&app.maya_token), None).await.1["state"], "synced");
}

// ---- INT-38 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int38_a_jql_filter_is_written_into_the_webhook() {
    let app = app().await;
    let site = connect(&app).await;
    let (s, ov) = call(&app, "PUT", &format!("/api/jira/sites/{}/webhook", site.id), Some(&app.token), Some(json!({"jql": "labels = Bug"}))).await;
    assert_eq!(s, StatusCode::OK, "{ov}");
    let put = calls(&app, "PUT", "/rest/webhooks/1.0/webhook/7").pop().expect("the webhook was updated in Jira");
    assert_eq!(put.body["filters"], json!({"issue-related-events-section": "labels = Bug"}));
    assert_eq!(put.body["secret"], json!(site.secret), "the secret is kept");
    assert_eq!(ov["sites"][0]["jql"], "labels = Bug");
    let (s, _) = call(&app, "PUT", &format!("/api/jira/sites/{}/webhook", site.id), Some(&app.token), Some(json!({"jql": "x".repeat(2001)}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "PUT", &format!("/api/jira/sites/{}/webhook", site.id), Some(&app.maya_token), Some(json!({"jql": "labels = Bug"}))).await.0, StatusCode::FORBIDDEN);
    // Clearing it syncs everything again.
    call(&app, "PUT", &format!("/api/jira/sites/{}/webhook", site.id), Some(&app.token), Some(json!({"jql": ""}))).await;
    assert_eq!(calls(&app, "PUT", "/rest/webhooks/1.0/webhook/7").pop().unwrap().body["filters"]["issue-related-events-section"], "");
    let audit: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type = 'integration.jira_webhook_changed'", [], |r| r.get(0))).unwrap_or(-1);
    assert_eq!(audit, 2);
}

// ---- INT-39 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int39_several_jira_sites_connect_and_sync_separately() {
    let app = app().await;
    let a = connect(&app).await;
    let host2 = format!("{}/second", app.jira);
    let (s, v) = call(&app, "POST", "/api/jira/sites", Some(&app.token), Some(json!({"host": host2, "kind": "cloud", "email": "ada@acme.test", "token": "jira-token"}))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let b = v["site_id"].as_str().unwrap().to_string();
    let reg = calls(&app, "POST", "/rest/webhooks/1.0/webhook").pop().unwrap();
    let b_path = reg.body["url"].as_str().unwrap().strip_prefix(BASE).unwrap().to_string();
    let b_secret = reg.body["secret"].as_str().unwrap().to_string();
    assert_ne!(b_secret, a.secret, "each site its own secret");
    // The same space key on two sites maps independently.
    assert_eq!(map(&app, &a.id, "ENG", "jira").await.0, StatusCode::CREATED);
    let (other, _) = seed::create_team(&app.store, &app.admin, "SEC", "Second", "#222").unwrap();
    let (s, _) = call(&app, "POST", "/api/jira/mappings", Some(&app.token), Some(json!({"site_id": b, "space_key": "ENG", "team_id": other, "direction": "jira"}))).await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, ov) = call(&app, "GET", "/api/jira", Some(&app.token), None).await;
    assert_eq!(ov["sites"].as_array().unwrap().len(), 2);
    assert_eq!(ov["mappings"].as_array().unwrap().len(), 2);
    // A delivery signed for site A doesn't pass at site B.
    assert_eq!(deliver(&app, &b_path, Some(&a.secret), &fixture("webhook_issue_created")).await.0, StatusCode::UNAUTHORIZED);
    deliver(&app, &a.path, Some(&a.secret), &fixture("webhook_issue_created")).await;
    deliver(&app, &b_path, Some(&b_secret), &fixture("webhook_issue_created")).await;
    let teams: Vec<String> = app.store.with_conn(|c| c.prepare("SELECT team_id FROM issues WHERE title = 'Checkout fails for EU cards' ORDER BY team_id").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>()).unwrap();
    let mut want = vec![app.team.clone(), other.clone()];
    want.sort();
    assert_eq!(teams, want, "one issue per site, each in its site's team");
    // Disconnecting one site leaves the other.
    let (s, ov) = call(&app, "DELETE", &format!("/api/jira/sites/{b}"), Some(&app.token), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ov["sites"].as_array().unwrap().len(), 1);
    assert_eq!(ov["mappings"].as_array().unwrap().len(), 1);
}

// ---- INT-40 -------------------------------------------------------------------------------------

#[tokio::test]
async fn int40_refresh_rereads_spaces_and_field_metadata() {
    let app = app().await;
    let site = connect(&app).await;
    app.mock.lock().unwrap().extra_spaces.push(json!({"id": "10020", "key": "MOB", "name": "Mobile"}));
    let (s, v) = map(&app, &site.id, "MOB", "jira").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "unknown until refreshed: {v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("refresh"));
    let reads = calls(&app, "GET", "/project/search").len();
    let (s, ov) = call(&app, "POST", &format!("/api/jira/sites/{}/refresh", site.id), Some(&app.token), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(calls(&app, "GET", "/project/search").len(), reads + 1);
    assert!(calls(&app, "GET", "/project/MOB/statuses").len() == 1, "issue types and statuses per space");
    let keys: Vec<&str> = ov["sites"][0]["spaces"].as_array().unwrap().iter().map(|s| s["key"].as_str().unwrap()).collect();
    assert_eq!(keys, vec!["ENG", "OPS", "MOB"]);
    assert_eq!(ov["sites"][0]["priorities"], 5);
    assert_eq!(ov["sites"][0]["fields"], 2);
    assert!(ov["sites"][0]["metadata_at"].is_string());
    assert_eq!(map(&app, &site.id, "MOB", "jira").await.0, StatusCode::CREATED);
    // A renamed space shows its new name after a refresh.
    app.mock.lock().unwrap().extra_spaces[0]["name"] = json!("Mobile apps");
    let (_, ov) = call(&app, "POST", &format!("/api/jira/sites/{}/refresh", site.id), Some(&app.token), None).await;
    assert_eq!(ov["mappings"][0]["space_name"], "Mobile apps");
    assert_eq!(call(&app, "POST", &format!("/api/jira/sites/{}/refresh", site.id), Some(&app.maya_token), None).await.0, StatusCode::FORBIDDEN);
}

// ---- wave 22 defects ----------------------------------------------------------------------------

fn component_label(app: &App) -> String {
    app.store.with_conn(|c| c.query_row("SELECT label_id FROM jira_component_labels", [], |r| r.get(0))).unwrap()
}

async fn mutate_as(app: &App, token: &str, client_id: &str, mutations: Value) -> (StatusCode, Value) {
    call(app, "POST", "/api/mutate", Some(token), Some(json!({"client_id": client_id, "mutations": mutations}))).await
}

/// Jira changes ENG-1 (the fixture, as the mock now holds it) and delivers the update.
async fn jira_edit(app: &App, site: &SiteInfo, edit: impl FnOnce(&mut Value)) -> Value {
    edit(&mut app.mock.lock().unwrap().issues.get_mut("10001").unwrap()["fields"]);
    let (s, v) = deliver(app, &site.path, Some(&site.secret), &fixture("webhook_issue_updated")).await;
    assert_eq!((s, v["ok"].clone()), (StatusCode::OK, json!(true)), "{v}");
    v
}

#[tokio::test]
async fn a_requests_client_id_jira_is_an_ordinary_write() {
    let app = app().await;
    let (_site, id) = synced(&app).await;
    let comp = component_label(&app);
    // The component guard still applies to a request that names the connector's client id.
    let (_, v) = mutate_as(&app, &app.token, "jira", json!([{"entity": "labels", "id": comp, "kind": "delete", "data": {}}])).await;
    assert!(v.to_string().contains("can't be deleted"), "{v}");
    assert!(app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM labels WHERE id = ?1", [&comp], |r| r.get::<_, i64>(0))).unwrap() == 1, "the component label is still there");
    // The person's edit is theirs: it is pushed to Jira, and the op log doesn't carry `jira`.
    let (s, v) = mutate_as(&app, &app.maya_token, "jira", json!([{"entity": "issues", "id": id, "kind": "update", "data": {"title": "Edited by Maya"}}])).await;
    assert!(s.is_success(), "{v}");
    let client: Option<String> = app.store.with_conn(|c| c.query_row("SELECT client_id FROM ops WHERE entity = 'issues' AND entity_id = ?1 ORDER BY seq DESC LIMIT 1", [&id], |r| r.get(0))).unwrap();
    assert_eq!(client, None);
    dispatch(&app).await;
    assert_eq!(mock_issue(&app, "10001")["fields"]["summary"], "Edited by Maya", "pushed like any edit");
    // An issue it creates is the app's, not Jira's.
    let (s, v) = mutate_as(&app, &app.maya_token, "jira", json!([{"entity": "issues", "id": "maya-new", "kind": "create", "data": {"team_id": app.team, "title": "Mine"}}])).await;
    assert!(s.is_success(), "{v}");
    assert_eq!(issue(&app, "maya-new")["source"], "app");
}

/// Open from wave 22: no connector's (or the server's) client id passes from a request. Each
/// reserved id sent to `/api/mutate` is dropped: the op log doesn't carry it and the issue is
/// the app's, so nothing downstream (Slack's echo guard, import rules, Jira's push, the issue
/// source) treats the person's write as the connector's.
#[tokio::test]
async fn a_request_claiming_any_reserved_client_id_is_an_ordinary_write() {
    let app = app().await;
    let reserved = [
        "jira", "import", "slack", "gong", "github", "gitlab", "bitbucket", "codehost", "zendesk", "intercom", "front", "linear-api", "mcp", "automation", "asks", "inbound",
        "agent-session", "server", "agent",
    ];
    for (n, client) in reserved.iter().enumerate() {
        assert!(tangent_server::store::reserved_client_id(client), "{client} is reserved");
        let id = format!("claim-{n}");
        let (s, v) = mutate_as(&app, &app.maya_token, client, json!([{"entity": "issues", "id": id, "kind": "create", "data": {"team_id": app.team, "title": format!("Claims {client}")}}])).await;
        assert!(s.is_success(), "{client}: {v}");
        let logged: Option<String> = app.store.with_conn(|c| c.query_row("SELECT client_id FROM ops WHERE entity = 'issues' AND entity_id = ?1 ORDER BY seq DESC LIMIT 1", [&id], |r| r.get(0))).unwrap();
        assert_eq!(logged, None, "a request's {client} is dropped from the op log");
        assert_eq!(issue(&app, &id)["source"], "app", "an issue a request files claiming {client} is the app's");
    }
    // Ordinary client ids are kept (the apps use theirs to recognise their own writes).
    let (s, _) = mutate_as(&app, &app.maya_token, "mac-4f2a", json!([{"entity": "issues", "id": "claim-mac", "kind": "create", "data": {"team_id": app.team, "title": "From the Mac"}}])).await;
    assert!(s.is_success());
    let logged: Option<String> = app.store.with_conn(|c| c.query_row("SELECT client_id FROM ops WHERE entity = 'issues' AND entity_id = 'claim-mac'", [], |r| r.get(0))).unwrap();
    assert_eq!(logged.as_deref(), Some("mac-4f2a"));
}

#[tokio::test]
async fn a_tangent_edit_never_moves_a_jira_status_without_a_tangent_state_of_its_name() {
    let app = app().await;
    let (site, id) = synced(&app).await;
    // "Waiting for QA" has no Tangent state of its name: it maps by category to a started state.
    jira_edit(&app, &site, |f| f["status"] = json!({"name": "Waiting for QA", "statusCategory": {"key": "indeterminate"}})).await;
    let moves = calls(&app, "POST", "/issue/10001/transitions").len();
    app.store.mutate(&app.maya, None, &[m("issues", &id, "update", json!({"title": "Only the title changed"}))]).unwrap();
    dispatch(&app).await;
    assert_eq!(mock_issue(&app, "10001")["fields"]["summary"], "Only the title changed");
    assert_eq!(calls(&app, "POST", "/issue/10001/transitions").len(), moves, "no transition for a title edit");
    assert_eq!(mock_issue(&app, "10001")["fields"]["status"]["name"], "Waiting for QA");
    // A status change made in Tangent still moves it.
    let done: String = app.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'completed' LIMIT 1", [&app.team], |r| r.get(0))).unwrap();
    app.store.mutate(&app.maya, None, &[m("issues", &id, "update", json!({"state_id": done}))]).unwrap();
    dispatch(&app).await;
    assert_eq!(mock_issue(&app, "10001")["fields"]["status"]["name"], "Done");
}

#[tokio::test]
async fn many_to_one_priorities_and_label_case_stay_until_tangent_changes_them() {
    let app = app().await;
    let (site, id) = synced(&app).await;
    jira_edit(&app, &site, |f| {
        f["priority"] = json!({"name": "Blocker"});
        f["labels"] = json!(["bug", "needs-repro"]);
    })
    .await;
    assert_eq!(issue(&app, &id)["priority"], 1, "Blocker reads as Urgent");
    app.store.mutate(&app.maya, None, &[m("issues", &id, "update", json!({"title": "Title only"}))]).unwrap();
    dispatch(&app).await;
    let put = calls(&app, "PUT", "/issue/10001").pop().unwrap();
    assert_eq!(put.body["fields"].as_object().unwrap().keys().collect::<Vec<_>>(), vec!["summary"], "{}", put.body);
    let f = mock_issue(&app, "10001")["fields"].clone();
    assert_eq!((f["priority"]["name"].clone(), f["labels"].clone()), (json!("Blocker"), json!(["bug", "needs-repro"])));
    // Once Tangent changes them, they go (Jira's own spelling of a label kept).
    app.store.mutate(&app.maya, None, &[m("issues", &id, "update", json!({"priority": 2, "label_ids": ["lbl-bug", "lbl-cust", component_label(&app)]}))]).unwrap();
    dispatch(&app).await;
    let put = calls(&app, "PUT", "/issue/10001").pop().unwrap();
    assert_eq!(put.body["fields"]["priority"], json!({"name": "High"}));
    assert_eq!(put.body["fields"]["labels"], json!(["Customer", "bug", "needs-repro"]));
}

#[tokio::test]
async fn a_comment_edited_in_jira_by_a_linked_user_is_applied_as_its_author() {
    let app = app().await;
    let (site, _id) = synced(&app).await;
    let body = |t: &str| json!({"type": "doc", "version": 1, "content": [{"type": "paragraph", "content": [{"type": "text", "text": t}]}]});
    app.mock.lock().unwrap().comments.get_mut("10001").unwrap().push(json!({"id": "20002", "author": {"accountId": "acc-sam", "displayName": "Sam Jira"}, "body": body("From Jira directly.")}));
    let mut ev = fixture("webhook_comment_created");
    ev["comment"]["id"] = json!("20002");
    deliver(&app, &site.path, Some(&site.secret), &ev).await;
    let cid: String = app.store.with_conn(|c| c.query_row("SELECT id FROM comments WHERE body = 'From Jira directly.'", [], |r| r.get(0))).unwrap();
    let hash = |a: &App| -> String { a.store.with_conn(|c| c.query_row("SELECT body_hash FROM jira_comments WHERE comment_id = ?1", [&cid], |r| r.get(0))).unwrap() };
    // Sam edits it in Jira.
    app.mock.lock().unwrap().comments.get_mut("10001").unwrap().last_mut().unwrap()["body"] = body("From Jira, edited.");
    ev["webhookEvent"] = json!("comment_updated");
    let (_, v) = deliver(&app, &site.path, Some(&site.secret), &ev).await;
    assert_eq!((v["ok"].clone(), v["result"].clone()), (json!(true), json!("comment 20002: updated")), "{v}");
    let (text, user): (String, String) = app.store.with_conn(|c| c.query_row("SELECT body, user_id FROM comments WHERE id = ?1", [&cid], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!((text.as_str(), user.as_str()), ("From Jira, edited.", app.sam.as_str()));
    // An edit that can't be applied keeps the old hash, so a redelivery tries again.
    let before = hash(&app);
    app.store.mutate(&app.sam, None, &[m("comments", &cid, "delete", json!({}))]).unwrap();
    app.mock.lock().unwrap().comments.get_mut("10001").unwrap().last_mut().unwrap()["body"] = body("Edited once more.");
    let (_, v) = deliver(&app, &site.path, Some(&site.secret), &ev).await;
    assert_eq!(v["ok"], false, "{v}");
    assert_eq!(hash(&app), before);
}

#[tokio::test]
async fn jira_server_assignees_are_pushed_by_username_not_user_key() {
    let app = app().await;
    let host = format!("{}/second", app.jira);
    let (s, v) = call(&app, "POST", "/api/jira/sites", Some(&app.token), Some(json!({"host": host, "kind": "server", "username": "jdoe", "token": "pat-token"}))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let site = v["site_id"].as_str().unwrap().to_string();
    let reg = calls(&app, "POST", "/rest/webhooks/1.0/webhook").pop().unwrap();
    let path = reg.body["url"].as_str().unwrap().strip_prefix(BASE).unwrap().to_string();
    let secret = reg.body["secret"].as_str().unwrap().to_string();
    assert_eq!(map(&app, &site, "ENG", "jira").await.0, StatusCode::CREATED);
    let (s, ov) = call(&app, "POST", "/api/jira/accounts", Some(&app.sam_token), Some(json!({"site_id": site, "token": "sam-pat"}))).await;
    assert_eq!(s, StatusCode::CREATED, "{ov}");
    assert_eq!(ov["sites"][0]["my_account"]["account_id"], "sam", "the username, not the JIRAUSER key");
    let (_, v) = deliver(&app, &path, Some(&secret), &fixture("webhook_issue_created")).await;
    assert_eq!(v["ok"], true, "{v}");
    let id = issue_by_title(&app, "Checkout fails for EU cards").unwrap()["id"].as_str().unwrap().to_string();
    app.store.mutate(&app.admin, None, &[m("issues", &id, "update", json!({"assignee_id": app.sam}))]).unwrap();
    dispatch(&app).await;
    let put = calls(&app, "PUT", "/second/rest/api/2/issue/10001").pop().expect("pushed to Jira Server");
    assert_eq!(put.body["fields"]["assignee"], json!({"name": "sam"}));
}

#[tokio::test]
async fn settings_show_jiras_refusals_by_status_only() {
    let app = app().await;
    let (_site, id) = synced(&app).await;
    app.mock.lock().unwrap().forbid.push("10001".into());
    app.store.mutate(&app.maya, None, &[m("issues", &id, "update", json!({"title": "Refused in Jira"}))]).unwrap();
    dispatch(&app).await;
    let (_, ov) = call(&app, "GET", "/api/jira", Some(&app.token), None).await;
    assert_eq!(ov["sites"][0]["last_error"], "HTTP 403 after 1 attempt(s): permission is missing", "{ov}");
}

#[tokio::test]
async fn a_service_account_calls_through_atlassians_gateway_and_links_to_the_site() {
    let app = app().await;
    let (s, v) = call(&app, "POST", "/api/jira/sites", Some(&app.token), Some(json!({"host": app.jira, "token": "svc-token", "service_account": true}))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(calls(&app, "GET", "/_edge/tenant_info").len(), 1, "the cloud id is read from the site");
    let me = calls(&app, "GET", "/myself").pop().unwrap();
    assert_eq!((me.path.as_str(), me.auth.as_str()), ("/ex/jira/cloud-123/rest/api/3/myself", "Bearer svc-token"));
    let site = v["site_id"].as_str().unwrap().to_string();
    let path = v["webhook_url"].as_str().unwrap().strip_prefix(BASE).unwrap().to_string();
    assert_eq!(map(&app, &site, "ENG", "jira").await.0, StatusCode::CREATED);
    call(&app, "PUT", &format!("/api/jira/sites/{site}/webhook"), Some(&app.token), Some(json!({"secret": "shared-in-1password"}))).await;
    let (_, v) = deliver(&app, &path, Some("shared-in-1password"), &fixture("webhook_issue_created")).await;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(calls(&app, "GET", "/issue/10001").pop().unwrap().path, "/ex/jira/cloud-123/rest/api/3/issue/10001");
    // Browse links stay on the site.
    let i = issue_by_title(&app, "Checkout fails for EU cards").unwrap();
    let url: String = app.store.with_conn(|c| c.query_row("SELECT url FROM attachments WHERE issue_id = ?1 AND source = 'jira'", [i["id"].as_str().unwrap()], |r| r.get(0))).unwrap();
    assert_eq!(url, format!("{}/browse/ENG-1", app.jira));
    let (_, b) = call(&app, "GET", &format!("/api/jira/items/issues/{}", i["id"].as_str().unwrap()), Some(&app.maya_token), None).await;
    assert_eq!(b["url"], format!("{}/browse/ENG-1", app.jira));
    // Edits go through the gateway too.
    app.store.mutate(&app.maya, None, &[m("issues", i["id"].as_str().unwrap(), "update", json!({"title": "Through the gateway"}))]).unwrap();
    dispatch(&app).await;
    assert_eq!(calls(&app, "PUT", "/issue/10001").pop().unwrap().path, "/ex/jira/cloud-123/rest/api/3/issue/10001");
}

#[tokio::test]
async fn basic_credentials_never_go_over_plain_http_to_a_public_or_unallowed_host() {
    let app = app().await;
    // Loopback, but the operator hasn't allowed private addresses.
    app.store.set_allow_private_outbound(false);
    let (s, v) = call(&app, "POST", "/api/jira/sites", Some(&app.token), Some(json!({"host": app.jira, "email": "ada@acme.test", "token": "jira-token"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("https://"), "{v}");
    // A public host over http, even when private addresses are allowed.
    app.store.set_allow_private_outbound(true);
    let (s, v) = call(&app, "POST", "/api/jira/sites", Some(&app.token), Some(json!({"host": "http://jira.example.com", "email": "ada@acme.test", "token": "jira-token"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("https://"), "{v}");
    assert!(calls(&app, "GET", "/myself").is_empty(), "the token was never sent");
    // Allowed loopback works (the other tests), and so does disconnecting with bound parameters.
    let site = connect(&app).await;
    let (s, ov) = call(&app, "DELETE", &format!("/api/jira/sites/{}", site.id), Some(&app.token), None).await;
    assert_eq!((s, ov["sites"].as_array().unwrap().len()), (StatusCode::OK, 0));
}
