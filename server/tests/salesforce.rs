//! Salesforce case component (`support/salesforce.rs`, INT-60 to INT-66).
//!
//! Every Salesforce call goes to a local mock of its REST API: the OAuth token endpoint
//! (client credentials), `sobjects` (Case, Contact, Account and their descriptions), a SOQL
//! query for `CaseComment`, and the writes (`POST sobjects/CaseComment`, `PATCH sobjects/Case`).
//! The mock records each request, so the tests assert the exact calls. The component's requests
//! are made the way the hosted page makes them: `X-Tangent-Context`, a context the component's
//! Apex controller signs with the shared secret, naming the case, the user and their permission set.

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

const CASE_WEB: &str = "500Hs00001AbCdEIAQ";
const CASE_PHONE: &str = "500Hs00001PhOnEIAQ";
const ACCOUNT: &str = "001Hs00001GlobxIAA";
const CONTACT: &str = "003Hs00001JaneCIAA";
const SECRET: &str = "sf-app-secret";

#[derive(Clone, Debug)]
struct Call {
    method: String,
    path: String,
    auth: String,
    body: String,
}

impl Call {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

#[derive(Default)]
struct MockState {
    calls: Vec<Call>,
    tokens: u32,
    /// Tokens Salesforce no longer accepts (an expired session).
    revoked: Vec<String>,
    account: Value,
    /// Case statuses changed in Salesforce (by an agent there, or Tangent's reopen PATCH).
    status: std::collections::HashMap<String, String>,
}

type Mock = Arc<Mutex<MockState>>;

fn account() -> Value {
    json!({
        "Id": ACCOUNT, "Name": "Globex", "Website": "https://www.globex.example",
        "Owner_Email__c": "ada@example.com", "Tier__c": "Enterprise", "Account_Status__c": "Active",
        "AnnualRevenue": 2500000.0, "NumberOfEmployees": 1200, "Industry": "Energy",
    })
}

fn case(id: &str) -> Option<Value> {
    let (subject, origin, priority, number) = match id {
        CASE_WEB => ("Sync stops after the laptop wakes", "Web", "High", "00001026"),
        CASE_PHONE => ("Invoices page is blank", "Phone", "Medium", "00001027"),
        _ => return None,
    };
    Some(json!({
        "Id": id, "CaseNumber": number, "Subject": subject, "Description": "Since Monday the sync stops when my laptop wakes up.\nI have to restart the app.",
        "Status": "Working", "Priority": priority, "Origin": origin, "Type": "Problem", "Reason": "Performance",
        "AccountId": ACCOUNT, "ContactId": CONTACT, "SuppliedName": null, "SuppliedEmail": null,
    }))
}

async fn mock_salesforce() -> (String, Mock) {
    let state: Mock = Arc::new(Mutex::new(MockState { account: account(), ..Default::default() }));
    let s = state.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: String| {
        let s = s.clone();
        async move {
            let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let path = uri.path().to_string();
            let mut st = s.lock().unwrap();
            st.calls.push(Call { method: method.to_string(), path: path.clone(), auth: auth.clone(), body: body.clone() });
            let reply = |code: StatusCode, v: Value| (code, [("content-type", "application/json")], v.to_string());
            if path == "/services/oauth2/token" {
                if method != Method::POST || !body.contains("grant_type=client_credentials") || !body.contains("client_id=sf-client") || !body.contains("client_secret=sf-secret") {
                    return reply(StatusCode::BAD_REQUEST, json!({"error": "invalid_client", "error_description": "SF-SECRET-BODY"}));
                }
                st.tokens += 1;
                return reply(StatusCode::OK, json!({"access_token": format!("tok-{}", st.tokens), "instance_url": "https://acme.my.salesforce.com", "token_type": "Bearer"}));
            }
            let token = auth.strip_prefix("Bearer ").unwrap_or_default().to_string();
            if !token.starts_with("tok-") || st.revoked.contains(&token) {
                return reply(StatusCode::UNAUTHORIZED, json!([{"message": "Session expired or invalid", "errorCode": "INVALID_SESSION_ID"}]));
            }
            let Some(rest) = path.strip_prefix("/services/data/v61.0") else { return reply(StatusCode::NOT_FOUND, json!([])) };
            match (method.as_str(), rest) {
                ("GET", "/sobjects/Case/describe") => {
                    return reply(StatusCode::OK, json!({"name": "Case", "fields": [
                        {"name": "Status", "type": "picklist", "picklistValues": [{"value": "New", "active": true}, {"value": "Working", "active": true}, {"value": "Escalated", "active": true}, {"value": "Closed", "active": true}, {"value": "Retired", "active": false}]},
                        {"name": "Origin", "type": "picklist", "picklistValues": [{"value": "Web", "active": true}, {"value": "Phone", "active": true}]},
                    ]}));
                }
                ("GET", "/sobjects/Account/describe") => {
                    return reply(StatusCode::OK, json!({"name": "Account", "fields": [
                        {"name": "Name", "label": "Account Name", "type": "string"},
                        {"name": "Owner_Email__c", "label": "Owner Email", "type": "email"},
                        {"name": "Tier__c", "label": "Tier", "type": "picklist"},
                        {"name": "Account_Status__c", "label": "Account Status", "type": "string"},
                        {"name": "AnnualRevenue", "label": "Annual Revenue", "type": "currency"},
                        {"name": "NumberOfEmployees", "label": "Employees", "type": "int"},
                        {"name": "OwnerId", "label": "Owner ID", "type": "reference"},
                    ]}));
                }
                ("GET", "/query") => {
                    if uri.query().unwrap_or_default().ends_with("FROM%20Account") {
                        return reply(StatusCode::OK,json!({"totalSize":1, "done":true, "records":[account()]}));
                    }
                    return reply(StatusCode::OK, json!({"totalSize": 2, "done": true, "records": [
                        {"Id": "00aHs0000001", "CommentBody": "Customer confirmed it happens on Wi-Fi only.", "IsPublished": true, "CreatedBy": {"Name": "Sam Sales"}},
                        {"Id": "00aHs0000002", "CommentBody": "Internal: VIP account.", "IsPublished": false, "CreatedBy": {"Name": "Sam Sales"}},
                    ]}));
                }
                ("POST", "/sobjects/CaseComment") => return reply(StatusCode::CREATED, json!({"id": "00aHs0000009", "success": true, "errors": []})),
                _ => {}
            }
            if let Some(id) = rest.strip_prefix("/sobjects/Case/") {
                if method == Method::PATCH {
                    if let Some(s) = serde_json::from_str::<Value>(&body).ok().and_then(|b| b["Status"].as_str().map(str::to_string)) {
                        st.status.insert(id.to_string(), s);
                    }
                    return (StatusCode::NO_CONTENT, [("content-type", "application/json")], String::new());
                }
                return match case(id) {
                    Some(mut c) => {
                        if let Some(s) = st.status.get(id) {
                            c["Status"] = json!(s);
                        }
                        reply(StatusCode::OK, c)
                    }
                    None => reply(StatusCode::NOT_FOUND, json!([{"errorCode": "NOT_FOUND"}])),
                };
            }
            if rest == format!("/sobjects/Contact/{CONTACT}") {
                return reply(StatusCode::OK, json!({"Id": CONTACT, "Name": "Jane Cooper", "Email": "jane@globex.example"}));
            }
            if rest == format!("/sobjects/Account/{ACCOUNT}") {
                return reply(StatusCode::OK, st.account.clone());
            }
            reply(StatusCode::NOT_FOUND, json!([{"errorCode": "NOT_FOUND"}]))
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
    maya: String,
    team: String,
    sup: String,
    sec: String,
    token: String,
    maya_token: String,
    api: String,
    mock: Mock,
    /// Salesforce users signed in to Tangent from the component: email → sidebar token.
    signed_in: Mutex<std::collections::HashMap<String, String>>,
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// TNG (no triage) with TNG-1 … TNG-3, SUP (triage), a private SEC with SEC-1 and a project,
/// Maya in TNG and SUP, labels Bug and Customer, a template per team, customers on, and
/// Salesforce connected with both templates offered.
async fn app() -> App {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let maya = store.create_user("Maya Member", Some("maya@example.com"), "#654321").unwrap();
    tangent_server::auth::set_role(&store, &maya, "member").unwrap();
    let guest = store.create_user("Gus Guest", Some("gus@example.com"), "#654323").unwrap();
    tangent_server::auth::set_role(&store, &guest, "guest").unwrap();
    let token = store.create_token(&admin, "test").unwrap();
    let maya_token = store.create_token(&maya, "test").unwrap();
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
    store.mutate(&admin, None, &[m("projects", "p-mob", "create", json!({"name": "Mobile sync", "team_ids": [team]})), m("projects", "p-sec", "create", json!({"name": "Mobile secrets", "team_ids": [sec]}))]).unwrap();
    store.mutate(&admin, None, &[m("templates", "tpl-bug", "create", json!({"name": "Bug report", "team_id": team, "kind": "standard", "title": "Bug: ", "body": "Steps to reproduce:", "fields": {"label_ids": ["lbl-bug"]}}))]).unwrap();
    store.mutate(&admin, None, &[m("templates", "tpl-sup", "create", json!({"name": "Support request", "team_id": sup, "kind": "standard", "title": "Support: ", "fields": {}}))]).unwrap();
    store.mutate(&admin, None, &[m("templates", "tpl-sec", "create", json!({"name": "Security report", "team_id": sec, "kind": "standard", "title": "Sec: ", "fields": {}}))]).unwrap();
    store.mutate(&admin, None, &[m("customer_settings", "customers", "update", json!({"enabled": true}))]).unwrap();
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (api, mock) = mock_salesforce().await;
    let router = router_with(store.clone(), Config::new("http://tangent.test"));
    tangent_server::support::poster::start(&store);
    let a = App { router, store, admin, maya, team, sup, sec, token, maya_token, api, mock, signed_in: Mutex::default() };
    let (s, v) = a.send("POST", "/api/support/salesforce/connection", Some(json!({"instance_url": a.api, "api_url": a.api, "client_id": "sf-client", "client_secret": "sf-secret", "app_secret": SECRET})), Some(&a.token.clone()), None).await;
    assert_eq!(s, StatusCode::CREATED, "connect: {v}");
    let (s, v) = a.send("PUT", "/api/support/salesforce/settings", Some(json!({"template_ids": ["tpl-bug", "tpl-sup", "tpl-sec"]})), Some(&a.token.clone()), None).await;
    assert!(s.is_success(), "{v}");
    // Maya and Ada signed in to Tangent from the component (the per-user sign-in).
    a.sign_in("maya@example.com", &a.maya_token.clone()).await;
    a.sign_in("ada@example.com", &a.token.clone()).await;
    a
}

/// A context as the component's Apex controller signs it.
fn ctx(case: &str, email: &str, name: &str, perm: &str, now_ms: i64) -> String {
    tangent_server::support::salesforce::sign_context(SECRET, case, email, name, perm, now_ms / 1000, 600)
}

impl App {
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
        (status, serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into())))
    }

    /// As the component calls, for `email` with permission set `perm` on `case`, with the
    /// Tangent sign-in that Salesforce user made from the component, if any.
    async fn as_sf(&self, method: &str, path: &str, body: Option<Value>, email: &str, perm: &str) -> (StatusCode, Value) {
        let case = path.split('/').nth(4).unwrap_or_default().split('?').next().unwrap_or_default().to_string();
        let c = ctx(&case, email, "Someone", perm, self.store.now_ms());
        let token = self.signed_in.lock().unwrap().get(email).cloned();
        self.send(method, path, body, token.as_deref(), Some(&c)).await
    }

    /// The component's "Sign in to Tangent": a Tangent sign-in exchanged once for a Salesforce
    /// sidebar token, which the component sends from then on.
    async fn sign_in(&self, email: &str, tangent_token: &str) {
        let (s, v) = self.send("POST", "/api/support/salesforce/sidebar/session", Some(json!({})), Some(tangent_token), None).await;
        assert_eq!(s, StatusCode::CREATED, "sign in {email}: {v}");
        self.signed_in.lock().unwrap().insert(email.to_string(), v["token"].as_str().unwrap().to_string());
    }

    fn sign_out(&self, email: &str) {
        self.signed_in.lock().unwrap().remove(email);
    }

    fn case_gets(&self, case: &str) -> usize {
        self.calls("GET", &format!("/services/data/v61.0/sobjects/Case/{case}")).len()
    }

    /// Maya with Tangent Create Issues; must succeed.
    async fn maya(&self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.as_sf(method, path, Some(body), "maya@example.com", "create").await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    async fn admin_put(&self, body: Value) -> (StatusCode, Value) {
        self.send("PUT", "/api/salesforce/config", Some(body), Some(&self.token.clone()), None).await
    }

    fn calls(&self, method: &str, path: &str) -> Vec<Call> {
        self.mock.lock().unwrap().calls.iter().filter(|c| c.method == method && c.path == path).cloned().collect()
    }

    /// The writes Salesforce accepted (not those refused with a lapsed token).
    fn writes(&self) -> Vec<Call> {
        let st = self.mock.lock().unwrap();
        st.calls.iter().filter(|c| c.method != "GET" && c.path != "/services/oauth2/token" && !st.revoked.iter().any(|t| c.auth == format!("Bearer {t}"))).cloned().collect()
    }

    fn refused(&self) -> usize {
        let st = self.mock.lock().unwrap();
        st.calls.iter().filter(|c| st.revoked.iter().any(|t| c.auth == format!("Bearer {t}"))).count()
    }

    fn clear(&self) {
        self.mock.lock().unwrap().calls.clear();
    }

    fn sql<T: rusqlite::types::FromSql>(&self, q: &str) -> T {
        self.store.with_conn(|c| c.query_row(q, [], |r| r.get(0))).unwrap()
    }

    fn row(&self, entity: &str, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::entity(entity).unwrap(), id)).unwrap().unwrap_or(Value::Null)
    }

    async fn dispatch(&self) -> usize {
        tangent_server::support::poster::dispatch_pending(&self.store, "http://tangent.test").await
    }

    fn state(&self, team: &str, ty: &str) -> String {
        self.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 AND COALESCE(locked, 0) = 0 ORDER BY position LIMIT 1", [team, ty], |r| r.get(0))).unwrap()
    }
}

/// INT-60: on a case, create an issue from a template (required), with the case description
/// included as the customer request; link existing issues and projects; the case's properties
/// ride on the link. Connecting uses OAuth client credentials.
#[tokio::test]
async fn int60_case_component_creates_from_templates_and_links_issues_and_projects() {
    let a = app().await;
    // Connecting asked for a token with the connected app's credentials, then described Case.
    let token = &a.calls("POST", "/services/oauth2/token")[0];
    assert!(token.body.contains("grant_type=client_credentials") && token.body.contains("client_id=sf-client"));
    assert_eq!(a.calls("GET", "/services/data/v61.0/sobjects/Case/describe")[0].auth, "Bearer tok-1");
    let settings = a.send("GET", "/api/support/salesforce/settings", None, Some(&a.token.clone()), None).await.1;
    assert_eq!(settings["setup"]["component_url"], "http://tangent.test/support/salesforce/component");
    assert!(settings["connection"].to_string().find("sf-secret").is_none(), "no credentials in the answer");

    // What the component shows Maya: the case, nothing linked, her teams and the templates she may use.
    let v = a.maya("GET", &format!("/api/salesforce/cases/{CASE_WEB}"), json!(null)).await;
    assert_eq!(v["case"]["subject"], "Sync stops after the laptop wakes");
    assert_eq!(v["case"]["number"], "00001026");
    assert_eq!(v["case"]["origin"], "Web");
    assert_eq!(v["case"]["requester"]["name"], "Jane Cooper");
    assert_eq!(v["linked"], json!([]));
    let teams: Vec<&str> = v["form"]["teams"].as_array().unwrap().iter().map(|t| t["key"].as_str().unwrap()).collect();
    assert_eq!(teams, ["SUP", "TNG"], "never the private SEC");
    let templates: Vec<&str> = v["form"]["templates"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(templates, ["Bug report", "Support request"], "a private team's template stays hidden");
    assert_eq!(v["permission_set"], "Tangent Create Issues");
    assert_eq!(v["can"], json!({"create_issue": true, "link_issue": true, "link_project": true, "unlink": true, "configure": false}));
    assert_eq!(v["user"]["tangent"], true);

    // A template is required.
    let (s, e) = a.as_sf("POST", &format!("/api/salesforce/cases/{CASE_WEB}/issues"), Some(json!({"title": "Sync stops"})), "maya@example.com", "create").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(e["error"]["message"].as_str().unwrap().contains("pick a template"), "{e}");
    let (s, _) = a.as_sf("POST", &format!("/api/salesforce/cases/{CASE_WEB}/issues"), Some(json!({"template_id": "tpl-sec", "title": "x"})), "maya@example.com", "create").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a template in a private team is refused");

    let created = a.maya("POST", &format!("/api/salesforce/cases/{CASE_WEB}/issues"), json!({"template_id": "tpl-bug", "title": "Sync stops after wake", "description": "Seen on 2.3.", "include_case_description": true})).await;
    let issue_id = created["issue"]["id"].as_str().unwrap().to_string();
    assert_eq!(created["issue"]["identifier"], "TNG-4");
    let issue = a.row("issues", &issue_id);
    assert_eq!(issue["creator_id"], json!(a.maya), "filed in Maya's name");
    assert_eq!(issue["template_id"], "tpl-bug");
    assert_eq!(issue["source"], "salesforce", "the issue says it came from Salesforce");
    assert_eq!(issue["label_ids"], json!(["lbl-bug"]), "the template's properties");
    let desc = issue["description"].as_str().unwrap();
    assert!(desc.starts_with("Seen on 2.3.\n\n> **Jane Cooper:**\n> Since Monday the sync stops"), "{desc}");
    assert!(desc.contains(&format!("From Salesforce case [#00001026]({}/lightning/r/Case/{CASE_WEB}/view).", a.api)), "the case number, not the record id: {desc}");
    assert!(!desc.contains("VIP"), "an internal case comment never leaves Salesforce");
    // The link: source, case id, the case's properties and attributes.
    let att: Value = a.store.with_conn(|c| c.query_row("SELECT id FROM attachments WHERE issue_id = ?1 AND source = 'salesforce'", [&issue_id], |r| r.get::<_, String>(0))).map(|id| a.row("attachments", &id)).unwrap();
    assert_eq!(att["external_id"], CASE_WEB);
    assert_eq!(att["subtitle"], "Jane Cooper");
    assert_eq!(att["metadata"]["case"], json!({"number": "00001026", "status": "Working", "priority": "High", "origin": "Web", "type": "Problem", "reason": "Performance", "account": "Globex"}));
    let attrs: Vec<String> = att["metadata"]["attributes"].as_array().unwrap().iter().map(|x| format!("{}={}", x["name"].as_str().unwrap(), x["value"].as_str().unwrap())).collect();
    assert_eq!(attrs, ["Requester=Jane Cooper", "Company=Globex", "Status=Working", "Case=00001026", "Priority=High", "Origin=Web", "Type=Problem", "Reason=Performance"]);
    // "Include case description": the description becomes the customer request.
    let (body, cust): (String, String) = a.store.with_conn(|c| c.query_row("SELECT r.body, c.name FROM customer_requests r JOIN customers c ON c.id = r.customer_id WHERE r.issue_id = ?1", [&issue_id], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!((body.as_str(), cust.as_str()), ("Since Monday the sync stops when my laptop wakes up.\nI have to restart the app.", "Globex"));

    // Link an existing issue, then a project.
    let linked = a.maya("POST", &format!("/api/salesforce/cases/{CASE_WEB}/links"), json!({"issue": "TNG-1"})).await;
    assert_eq!(linked["issue"]["identifier"], "TNG-1");
    let found = a.maya("GET", &format!("/api/salesforce/cases/{CASE_WEB}/search?q=Mobile"), json!(null)).await;
    let names: Vec<&str> = found["projects"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Mobile sync"], "a private team's project stays hidden");
    let (s, _) = a.as_sf("POST", &format!("/api/salesforce/cases/{CASE_WEB}/projects"), Some(json!({"project": "p-sec"})), "maya@example.com", "create").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let p = a.maya("POST", &format!("/api/salesforce/cases/{CASE_WEB}/projects"), json!({"project": "p-mob"})).await;
    assert_eq!((p["project"]["name"].as_str(), p["created"].as_bool()), (Some("Mobile sync"), Some(true)));
    let label: String = a.sql("SELECT label FROM project_links WHERE project_id = 'p-mob'");
    assert_eq!(label, "Salesforce case 00001026: Sync stops after the laptop wakes");
    let project_requests: i64 = a.sql("SELECT COUNT(*) FROM customer_requests WHERE project_id = 'p-mob'");
    assert_eq!(project_requests, 1, "the project gets the customer request");
    a.maya("POST", &format!("/api/salesforce/cases/{CASE_WEB}/projects"), json!({"project": "p-mob"})).await;
    let again: i64 = a.sql("SELECT COUNT(*) FROM project_links WHERE project_id = 'p-mob'");
    assert_eq!(again, 1, "linking again adds nothing");

    let v = a.maya("GET", &format!("/api/salesforce/cases/{CASE_WEB}"), json!(null)).await;
    let ids: Vec<&str> = v["linked"].as_array().unwrap().iter().map(|i| i["identifier"].as_str().unwrap()).collect();
    assert_eq!(ids, ["TNG-4", "TNG-1"]);
    assert_eq!(v["projects"][0]["name"], "Mobile sync");

    // Unlinking.
    let (s, _) = a.as_sf("DELETE", &format!("/api/salesforce/cases/{CASE_WEB}/links/TNG-1"), None, "maya@example.com", "create").await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = a.as_sf("DELETE", &format!("/api/salesforce/cases/{CASE_WEB}/projects/p-mob"), None, "maya@example.com", "create").await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let v = a.maya("GET", &format!("/api/salesforce/cases/{CASE_WEB}"), json!(null)).await;
    assert_eq!(v["linked"].as_array().unwrap().len(), 1);
    assert_eq!(v["projects"], json!([]));
}

/// The component's calls need a context signed for that case with the shared secret, and the
/// help desks' generic sidebar routes refuse Salesforce cases.
#[tokio::test]
async fn salesforce_calls_need_a_signed_context_for_that_case() {
    let a = app().await;
    let path = format!("/api/salesforce/cases/{CASE_WEB}");
    let (s, _) = a.send("GET", &path, None, None, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = a.send("GET", &path, None, Some(&a.maya_token.clone()), None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "a Tangent key alone is not enough");
    let now = a.store.now_ms();
    let forged = tangent_server::support::salesforce::sign_context("wrong", CASE_WEB, "maya@example.com", "Maya", "admin", now / 1000, 600);
    assert_eq!(a.send("GET", &path, None, None, Some(&forged)).await.0, StatusCode::FORBIDDEN);
    let other = ctx(CASE_PHONE, "maya@example.com", "Maya", "admin", now);
    let (s, e) = a.send("GET", &path, None, None, Some(&other)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(e.to_string().contains("another case"));
    let long = tangent_server::support::salesforce::sign_context(SECRET, CASE_WEB, "maya@example.com", "Maya", "admin", now / 1000, 86_400);
    assert_eq!(a.send("GET", &path, None, None, Some(&long)).await.0, StatusCode::FORBIDDEN);
    // Generic ticket routes: refused for Salesforce even with a sidebar token and context.
    let p = tangent_server::support::Provider::Salesforce;
    let (sidebar, _) = a.store.with_conn(|c| tangent_server::support::sidebar::mint_token(c, &a.maya, p, now)).unwrap();
    let c = tangent_server::support::sidebar::sign_context(SECRET, p, CASE_WEB, None, now / 1000, 600);
    let (s, _) = a.send("GET", &format!("/api/support/salesforce/tickets/{CASE_WEB}"), None, Some(&sidebar), Some(&c)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // The page: framed only by Salesforce's sites, no placeholders left.
    let res = a.router.clone().oneshot(Request::builder().uri("/support/salesforce/component").body(Body::empty()).unwrap()).await.unwrap();
    let csp = res.headers()["content-security-policy"].to_str().unwrap().to_string();
    assert!(csp.ends_with("frame-ancestors https://*.lightning.force.com https://*.my.salesforce.com"), "{csp}");
    let page = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(!page.contains("{{") && page.contains("https://*.lightning.force.com"));
}

/// INT-61: the component reads linked issues from Tangent each time, so status and priority are
/// always the issue's current ones.
#[tokio::test]
async fn int61_linked_issues_show_live_status_and_priority() {
    let a = app().await;
    a.maya("POST", &format!("/api/salesforce/cases/{CASE_WEB}/links"), json!({"issue": "TNG-2"})).await;
    let v = a.maya("GET", &format!("/api/salesforce/cases/{CASE_WEB}"), json!(null)).await;
    let i = &v["linked"][0];
    assert_eq!((i["identifier"].as_str(), i["state"]["name"].as_str(), i["priority_label"].as_str()), (Some("TNG-2"), Some("Todo"), Some("No priority")));
    let started = a.state(&a.team, "started");
    a.store.mutate(&a.admin, None, &[m("issues", "i2", "update", json!({"state_id": started, "priority": 1, "assignee_id": a.maya}))]).unwrap();
    let v = a.maya("GET", &format!("/api/salesforce/cases/{CASE_WEB}"), json!(null)).await;
    let i = &v["linked"][0];
    assert_eq!(i["state"]["name"], "In Progress");
    assert_eq!(i["state"]["type"], "started");
    assert!(i["state"]["color"].is_string());
    assert_eq!((i["priority"].as_i64(), i["priority_label"].as_str(), i["assignee"].as_str()), (Some(1), Some("Urgent"), Some("Maya Member")));
}

/// INT-62: Tangent Admin, Tangent Create Issues and Tangent Link Only, enforced on the server. A
/// Salesforce user without a Tangent account files as Salesforce, in public teams only.
#[tokio::test]
async fn int62_permission_sets_limit_what_salesforce_users_do() {
    let a = app().await;
    let base = format!("/api/salesforce/cases/{CASE_WEB}");
    // No permission set: nothing.
    let (s, e) = a.as_sf("GET", &base, None, "maya@example.com", "").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(e.to_string().contains("no Tangent permission set"), "{e}");
    // Link Only: link existing issues, nothing else.
    let (s, v) = a.as_sf("GET", &base, None, "maya@example.com", "link").await;
    assert!(s.is_success());
    assert_eq!(v["can"], json!({"create_issue": false, "link_issue": true, "link_project": false, "unlink": false, "configure": false}));
    let (s, e) = a.as_sf("POST", &format!("{base}/issues"), Some(json!({"template_id": "tpl-bug", "title": "x"})), "maya@example.com", "link").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(e.to_string().contains("Tangent Link Only can't create issues"), "{e}");
    assert!(a.as_sf("POST", &format!("{base}/links"), Some(json!({"issue": "TNG-3"})), "maya@example.com", "link").await.0.is_success());
    assert_eq!(a.as_sf("DELETE", &format!("{base}/links/TNG-3"), None, "maya@example.com", "link").await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.as_sf("POST", &format!("{base}/projects"), Some(json!({"project": "p-mob"})), "maya@example.com", "link").await.0, StatusCode::FORBIDDEN);
    let (_, found) = a.as_sf("GET", &format!("{base}/search?q=Mobile"), None, "maya@example.com", "link").await;
    assert_eq!(found["projects"], json!([]), "no projects for Link Only");
    assert_eq!(a.as_sf("GET", &format!("{base}/config"), None, "maya@example.com", "link").await.0, StatusCode::FORBIDDEN);
    // Create Issues: everything but the settings.
    assert_eq!(a.as_sf("GET", &format!("{base}/config"), None, "maya@example.com", "create").await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.as_sf("PUT", &format!("{base}/config"), Some(json!({"restrict_search": true})), "maya@example.com", "create").await.0, StatusCode::FORBIDDEN);
    // Admin: the component's settings too.
    let (s, cfg) = a.as_sf("GET", &format!("{base}/config"), None, "ada@example.com", "admin").await;
    assert!(s.is_success(), "{cfg}");
    assert_eq!(cfg["case_statuses"], json!(["New", "Working", "Escalated", "Closed"]));
    let (s, cfg) = a.as_sf("PUT", &format!("{base}/config"), Some(json!({"restrict_search": true, "reopen_status": "Escalated"})), "ada@example.com", "admin").await;
    assert!(s.is_success(), "{cfg}");
    assert_eq!((cfg["restrict_search"].as_bool(), cfg["reopen_status"].as_str()), (Some(true), Some("Escalated")));

    // A Salesforce user with no Tangent account: public teams only, filed as Salesforce.
    let (s, v) = a.as_sf("GET", &base, None, "sam@acme.example", "create").await;
    assert!(s.is_success());
    assert_eq!(v["user"]["tangent"], false);
    let teams: Vec<&str> = v["form"]["teams"].as_array().unwrap().iter().map(|t| t["key"].as_str().unwrap()).collect();
    assert!(!teams.contains(&"SEC"));
    let c = ctx(CASE_WEB, "sam@acme.example", "Sam Sales", "create", a.store.now_ms());
    let (s, created) = a.send("POST", &format!("{base}/issues"), Some(json!({"template_id": "tpl-bug", "title": "Sync stops for Sam"})), None, Some(&c)).await;
    assert_eq!(s, StatusCode::CREATED, "{created}");
    let issue = a.row("issues", created["issue"]["id"].as_str().unwrap());
    assert_eq!(issue["creator_id"], "system-salesforce");
    assert!(issue["description"].as_str().unwrap().contains("Filed in Salesforce by Sam Sales (sam@acme.example)."));
    a.store.mutate(&a.admin, None, &[m("teams", &a.sec, "update", json!({"private": true}))]).unwrap();
    a.admin_put(json!({"restrict_search": false})).await;
    let (_, found) = a.send("GET", &format!("{base}/search?q=key%20rotation"), None, None, Some(&c)).await;
    assert_eq!(found["issues"], json!([]), "a private team's issue is never found");
    assert_eq!(a.send("POST", &format!("{base}/links"), Some(json!({"issue": "SEC-1"})), None, Some(&c)).await.0, StatusCode::NOT_FOUND);
    // An admin's SEC-1 linked to the case (Ada signed in to Tangent from the component) stays
    // out of what Sam sees.
    let admin_ctx = ctx(CASE_WEB, "ada@example.com", "Ada", "admin", a.store.now_ms());
    let ada = a.signed_in.lock().unwrap()["ada@example.com"].clone();
    assert!(a.send("POST", &format!("{base}/links"), Some(json!({"issue": "SEC-1"})), Some(&ada), Some(&admin_ctx)).await.0.is_success());
    let (_, v) = a.send("GET", &base, None, None, Some(&c)).await;
    assert!(!v.to_string().contains("SEC-1") && !v.to_string().contains("key rotation"), "{v}");
    let (_, v) = a.send("GET", &base, None, Some(&ada), Some(&admin_ctx)).await;
    assert!(v.to_string().contains("SEC-1"));
}

/// INT-63: with restricted search on, search from Salesforce finds only issues created from or
/// linked to Salesforce, including ones linked before and unlinked since.
#[tokio::test]
async fn int63_restricted_search_finds_only_salesforce_issues() {
    let a = app().await;
    let base = format!("/api/salesforce/cases/{CASE_WEB}");
    let ids = |v: &Value| -> Vec<String> { v["issues"].as_array().unwrap().iter().map(|i| i["identifier"].as_str().unwrap().to_string()).collect() };
    let open = a.maya("GET", &format!("{base}/search?q=Sync%20issue"), json!(null)).await;
    assert_eq!(ids(&open).len(), 3);
    a.maya("POST", &format!("{base}/links"), json!({"issue": "TNG-1"})).await;
    let (s, v) = a.admin_put(json!({"restrict_search": true})).await;
    assert!(s.is_success(), "{v}");
    let r = a.maya("GET", &format!("{base}/search?q=Sync%20issue"), json!(null)).await;
    assert_eq!(ids(&r), ["TNG-1"]);
    assert_eq!(r["restricted"], true);
    a.as_sf("DELETE", &format!("{base}/links/TNG-1"), None, "maya@example.com", "create").await;
    let r = a.maya("GET", &format!("{base}/search?q=Sync%20issue"), json!(null)).await;
    assert_eq!(ids(&r), ["TNG-1"], "previously linked still counts");
    let (s, _) = a.as_sf("POST", &format!("{base}/links"), Some(json!({"issue": "TNG-2"})), "maya@example.com", "create").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "what search hides can't be linked");
    // Created from Salesforce counts too.
    let created = a.maya("POST", &format!("{base}/issues"), json!({"template_id": "tpl-bug", "title": "Sync issue from a case"})).await;
    let r = a.maya("GET", &format!("{base}/search?q=Sync%20issue"), json!(null)).await;
    let mut got = ids(&r);
    got.sort();
    let mut want = vec![created["issue"]["identifier"].as_str().unwrap().to_string(), "TNG-1".to_string()];
    want.sort();
    assert_eq!(got, want);
}

/// INT-64: an internal case comment when a linked issue completes or is canceled, and the case
/// reopened to the status the admin chose (a live case status); a duplicate counts as canceled.
#[tokio::test]
async fn int64_case_notes_and_reopen_to_the_chosen_status() {
    let a = app().await;
    let (s, e) = a.admin_put(json!({"reopen_status": "Bogus"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(e.to_string().contains("isn't a case status"), "{e}");
    let (s, v) = a.admin_put(json!({"reopen_status": "Escalated", "reopen_on_completed": true, "reopen_on_canceled": true, "note_on_closed": true})).await;
    assert!(s.is_success(), "{v}");
    a.maya("POST", &format!("/api/salesforce/cases/{CASE_WEB}/links"), json!({"issue": "TNG-1"})).await;
    a.maya("POST", &format!("/api/salesforce/cases/{CASE_PHONE}/links"), json!({"issue": "TNG-3"})).await;
    a.dispatch().await;
    a.clear();
    // The Salesforce session lapsed: the poster asks for a new token once and goes on.
    {
        let mut st = a.mock.lock().unwrap();
        let n = st.tokens;
        st.revoked.push(format!("tok-{n}"));
    }
    let done = a.state(&a.team, "completed");
    a.store.mutate(&a.maya, None, &[m("issues", "i1", "update", json!({"state_id": done}))]).unwrap();
    assert_eq!(a.dispatch().await, 1);
    let writes = a.writes();
    assert_eq!(writes.len(), 2, "{writes:?}");
    assert_eq!((writes[0].method.as_str(), writes[0].path.as_str()), ("POST", "/services/data/v61.0/sobjects/CaseComment"));
    let note = writes[0].json();
    assert_eq!(note["ParentId"], CASE_WEB);
    assert_eq!(note["IsPublished"], false);
    assert_eq!(note["CommentBody"], "Tangent issue TNG-1 \u{201C}Sync issue 1\u{201D} was completed (Done). http://tangent.test/issue/TNG-1");
    assert_eq!((writes[1].method.as_str(), writes[1].path.as_str()), ("PATCH", format!("/services/data/v61.0/sobjects/Case/{CASE_WEB}").as_str()));
    assert_eq!(writes[1].json(), json!({"Status": "Escalated"}));
    assert_eq!(a.calls("POST", "/services/oauth2/token").len(), 1, "one fresh token after the 401");
    assert_eq!(a.refused(), 1, "the one call with the lapsed token");
    // A duplicate: canceled for Salesforce, and the case stays on the duplicate.
    a.clear();
    a.store.mutate(&a.maya, None, &[m("issue_relations", "rel-dup", "create", json!({"issue_id": "i3", "related_issue_id": "i2", "type": "duplicate"}))]).unwrap();
    a.dispatch().await;
    let writes = a.writes();
    assert_eq!(writes.len(), 2, "{writes:?}");
    assert!(writes[0].json()["CommentBody"].as_str().unwrap().contains("TNG-3 \u{201C}Sync issue 3\u{201D} was closed as a duplicate"), "{:?}", writes[0].body);
    assert_eq!(writes[1].json(), json!({"Status": "Escalated"}));
    let on_dup: i64 = a.sql(&format!("SELECT COUNT(*) FROM attachments WHERE issue_id = 'i3' AND external_id = '{CASE_PHONE}'"));
    assert_eq!(on_dup, 1, "cases are not merged");
    // Reopening off: the note alone.
    a.admin_put(json!({"reopen_on_canceled": false})).await;
    a.clear();
    let canceled = a.state(&a.team, "canceled");
    a.store.mutate(&a.maya, None, &[m("issues", "i3", "update", json!({"state_id": canceled}))]).unwrap();
    a.dispatch().await;
    let writes = a.writes();
    assert!(writes.iter().all(|w| w.method == "POST"), "{writes:?}");
}

/// INT-65: Account fields onto customer attributes: owner (an email), tier, status, revenue and
/// size, with the field types checked against the Account's description.
#[tokio::test]
async fn int65_account_fields_map_onto_customer_attributes() {
    let a = app().await;
    let (s, cfg) = a.send("GET", "/api/salesforce/config", None, Some(&a.token.clone()), None).await;
    assert!(s.is_success());
    let owner_field = cfg["account_fields"].as_array().unwrap().iter().find(|f| f["name"] == "Owner_Email__c").unwrap().clone();
    assert_eq!(owner_field["fits"], json!(["owner", "tier", "status"]));
    let (s, _) = a.send("GET", "/api/salesforce/config", None, Some(&a.maya_token.clone()), None).await;
    assert_eq!(s, StatusCode::OK, "members may manage integrations by default");
    for (bad, why) in [
        (json!({"size": "Name"}), "size takes a number field; `Name` is a string field"),
        (json!({"owner": "OwnerId"}), "owner takes an email (text) field; `OwnerId` is a reference field"),
        (json!({"tier": "Nope__c"}), "the Account has no field `Nope__c`"),
    ] {
        let (s, e) = a.admin_put(json!({"account_mapping": bad})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(e.to_string().contains(why), "{e}");
    }
    let mapping = json!({"owner": "Owner_Email__c", "tier": "Tier__c", "status": "Account_Status__c", "revenue": "AnnualRevenue", "size": "NumberOfEmployees"});
    let (s, v) = a.admin_put(json!({"account_mapping": mapping})).await;
    assert!(s.is_success(), "{v}");
    assert_eq!(v["account_mapping"], mapping);
    let created = a.maya("POST", &format!("/api/salesforce/cases/{CASE_WEB}/issues"), json!({"template_id": "tpl-bug", "title": "Sync stops"})).await;
    assert_eq!(created["customer_attributes_error"], Value::Null, "{created}");
    let globex: String = a.sql("SELECT id FROM customers WHERE name = 'Globex'");
    let c = a.row("customers", &globex);
    assert_eq!(c["owner_id"], json!(a.admin), "owner by email");
    assert_eq!((c["revenue"].as_i64(), c["size"].as_i64()), (Some(2_500_000), Some(1200)));
    let tier: String = a.sql(&format!("SELECT name FROM customer_tiers WHERE id = '{}'", c["tier_id"].as_str().unwrap()));
    let status: String = a.sql(&format!("SELECT name FROM customer_statuses WHERE id = '{}'", c["status_id"].as_str().unwrap()));
    assert_eq!((tier.as_str(), status.as_str()), ("Enterprise", "Active"));
    // The Account changes in Salesforce: opening the case brings the customer up to date, and an
    // existing tier is reused by name.
    {
        let mut st = a.mock.lock().unwrap();
        st.account["Tier__c"] = json!("enterprise");
        st.account["NumberOfEmployees"] = json!(1500);
        st.account["Account_Status__c"] = json!("Churn risk");
    }
    // Opening the case (the component's first load asks for a fresh read).
    a.maya("GET", &format!("/api/salesforce/cases/{CASE_WEB}?fresh=1"), json!(null)).await;
    let c = a.row("customers", &globex);
    assert_eq!(c["size"].as_i64(), Some(1500));
    let tiers: i64 = a.sql("SELECT COUNT(*) FROM customer_tiers WHERE lower(name) = 'enterprise'");
    assert_eq!(tiers, 1, "matched by name, not made twice");
    let status: String = a.sql(&format!("SELECT name FROM customer_statuses WHERE id = '{}'", c["status_id"].as_str().unwrap()));
    assert_eq!(status, "Churn risk");
}

/// INT-66: the linked case's properties are view filter fields, and triage rules route on them
/// (rules run again when a case is linked to an issue still in triage).
#[tokio::test]
async fn int66_case_properties_filter_views_and_drive_triage_rules() {
    let a = app().await;
    let filter = json!({"match": "all", "conditions": [{"field": "salesforceCaseOrigin", "op": "in", "values": ["Phone"]}]});
    a.store
        .mutate(&a.admin, None, &[m("rules", "r-phone", "create", json!({"team_id": a.sup, "kind": "triage", "name": "Phone cases are urgent", "position": 1, "filters": filter, "actions": {"priority": 1, "label_ids": ["lbl-cust"]}}))])
        .unwrap();
    let phone = a.maya("POST", &format!("/api/salesforce/cases/{CASE_PHONE}/issues"), json!({"template_id": "tpl-sup", "title": "Invoices blank"})).await;
    let web = a.maya("POST", &format!("/api/salesforce/cases/{CASE_WEB}/issues"), json!({"template_id": "tpl-sup", "title": "Sync stops"})).await;
    let phone = a.row("issues", phone["issue"]["id"].as_str().unwrap());
    let web = a.row("issues", web["issue"]["id"].as_str().unwrap());
    assert_eq!((phone["priority"].as_i64(), phone["label_ids"].clone()), (Some(1), json!(["lbl-cust"])), "the rule routed the phone case");
    assert_eq!(web["priority"].as_i64(), Some(0), "the web case did not match");
    // The same filter in a view (the server's evaluator; the apps run the shared fixture too).
    let atts: Vec<String> = a.store.with_conn(|c| c.prepare("SELECT id FROM attachments WHERE issue_id = ?1").and_then(|mut s| s.query_map([phone["id"].as_str().unwrap()], |r| r.get(0))?.collect())).unwrap();
    let entities = json!({"issues": [phone.clone()], "attachments": atts.iter().map(|id| a.row("attachments", id)).collect::<Vec<_>>()});
    let snap = tangent_server::viewfilter::Snapshot::from_entities(&entities, None);
    let f = tangent_server::viewfilter::ViewFilter::parse(&filter).unwrap();
    assert!(f.matches(&phone, &snap, a.store.now_ms(), &jiff::tz::TimeZone::UTC));
    for (field, value, hit) in [("salesforceCasePriority", "Medium", true), ("salesforceCaseStatus", "Working", true), ("salesforceCaseType", "Problem", true), ("salesforceCaseReason", "Billing", false)] {
        let f = tangent_server::viewfilter::ViewFilter::parse(&json!({"conditions": [{"field": field, "op": "in", "values": [value]}]})).unwrap();
        assert_eq!(f.matches(&phone, &snap, a.store.now_ms(), &jiff::tz::TimeZone::UTC), hit, "{field}");
    }
    // An issue already in triage gets its rules again when a phone case is linked to it.
    let triage = a.state(&a.sup, "triage");
    a.store.mutate(&a.maya, None, &[m("issues", "sup-billing", "create", json!({"team_id": a.sup, "title": "Billing question", "state_id": triage}))]).unwrap();
    assert_eq!(a.row("issues", "sup-billing")["priority"].as_i64(), Some(0));
    a.maya("POST", &format!("/api/salesforce/cases/{CASE_PHONE}/links"), json!({"issue": "sup-billing"})).await;
    assert_eq!(a.row("issues", "sup-billing")["priority"].as_i64(), Some(1));
}

// ---- wave 32 fix pass -----------------------------------------------------------------------------

/// Whether the "Case status" filter matches issue `issue` for `status`, from its links as stored.
fn status_filter_hits(a: &App, issue: &str, status: &str) -> bool {
    let row = a.row("issues", issue);
    let atts: Vec<String> = a.store.with_conn(|c| c.prepare("SELECT id FROM attachments WHERE issue_id = ?1").and_then(|mut s| s.query_map([issue], |r| r.get(0))?.collect())).unwrap();
    let entities = json!({"issues": [row.clone()], "attachments": atts.iter().map(|id| a.row("attachments", id)).collect::<Vec<_>>()});
    let snap = tangent_server::viewfilter::Snapshot::from_entities(&entities, None);
    let f = tangent_server::viewfilter::ViewFilter::parse(&json!({"conditions": [{"field": "salesforceCaseStatus", "op": "in", "values": [status]}]})).unwrap();
    f.matches(&row, &snap, a.store.now_ms(), &jiff::tz::TimeZone::UTC)
}

/// Identity: a Salesforce user acts as a Tangent account only after signing in to Tangent from
/// the component. A matching email alone acts as the Salesforce system user, in public teams
/// only, exactly like someone with no account.
#[tokio::test]
async fn salesforce_email_match_alone_never_grants_private_team_access() {
    let a = app().await;
    a.store.mutate(&a.admin, None, &[m("team_members", "tm-maya-sec", "create", json!({"team_id": a.sec, "user_id": a.maya}))]).unwrap();
    let base = format!("/api/salesforce/cases/{CASE_WEB}");
    // Signed in: Maya sees her private team.
    let v = a.maya("GET", &base, json!(null)).await;
    assert_eq!(v["user"]["tangent"], true);
    let teams: Vec<&str> = v["form"]["teams"].as_array().unwrap().iter().map(|t| t["key"].as_str().unwrap()).collect();
    assert!(teams.contains(&"SEC"), "signed in, Maya sees SEC: {teams:?}");
    // Not signed in: the same email is a stranger.
    a.sign_out("maya@example.com");
    let (s, v) = a.as_sf("GET", &base, None, "maya@example.com", "create").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["user"]["tangent"], false, "an email match alone is not a sign-in: {v}");
    let teams: Vec<&str> = v["form"]["teams"].as_array().unwrap().iter().map(|t| t["key"].as_str().unwrap()).collect();
    assert!(!teams.contains(&"SEC"), "{teams:?}");
    let templates: Vec<&str> = v["form"]["templates"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(!templates.contains(&"Security report"), "{templates:?}");
    let (s, _) = a.as_sf("POST", &format!("{base}/issues"), Some(json!({"template_id": "tpl-sec", "title": "x"})), "maya@example.com", "create").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "the private team's template is refused");
    let (_, found) = a.as_sf("GET", &format!("{base}/search?q=key%20rotation"), None, "maya@example.com", "create").await;
    assert_eq!(found["issues"], json!([]), "SEC-1 stays hidden: {found}");
    let (s, _) = a.as_sf("POST", &format!("{base}/links"), Some(json!({"issue": "SEC-1"})), "maya@example.com", "create").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let created = a.maya("POST", &format!("{base}/issues"), json!({"template_id": "tpl-bug", "title": "Filed before signing in"})).await;
    let issue = a.row("issues", created["issue"]["id"].as_str().unwrap());
    assert_eq!(issue["creator_id"], "system-salesforce");
    assert!(issue["description"].as_str().unwrap().contains("Filed in Salesforce by Someone (maya@example.com)."));
    // Someone else's Tangent sign-in can't stand in for the Salesforce user.
    let ada = a.signed_in.lock().unwrap()["ada@example.com"].clone();
    let c = ctx(CASE_WEB, "maya@example.com", "Maya", "create", a.store.now_ms());
    let (s, e) = a.send("GET", &base, None, Some(&ada), Some(&c)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    assert!(e.to_string().contains("someone other than"), "{e}");
    // A Zendesk sidebar token or a personal API key is not a Salesforce sign-in.
    let (zd, _) = a.store.with_conn(|c| tangent_server::support::sidebar::mint_token(c, &a.maya, tangent_server::support::Provider::Zendesk, a.store.now_ms())).unwrap();
    for t in [zd.as_str(), a.maya_token.as_str()] {
        let (_, v) = a.send("GET", &base, None, Some(t), Some(&c)).await;
        assert_eq!(v["user"]["tangent"], false, "{v}");
    }
    // Signing in from the component (an emailed code, then the exchange) makes her herself again.
    a.sign_in("maya@example.com", &a.maya_token.clone()).await;
    let v = a.maya("GET", &base, json!(null)).await;
    assert_eq!(v["user"]["tangent"], true);
}

/// Case properties follow Salesforce: they are refreshed when the component reads the case and
/// after Tangent's own reopen, and the "Case status" filter follows them.
#[tokio::test]
async fn salesforce_case_properties_refresh_on_view_and_after_reopen() {
    let a = app().await;
    a.maya("POST", &format!("/api/salesforce/cases/{CASE_WEB}/links"), json!({"issue": "TNG-1"})).await;
    assert!(status_filter_hits(&a, "i1", "Working"));
    // An agent in Salesforce moves the case on; the component reads it.
    a.mock.lock().unwrap().status.insert(CASE_WEB.into(), "Escalated".into());
    let v = a.maya("GET", &format!("/api/salesforce/cases/{CASE_WEB}?fresh=1"), json!(null)).await;
    assert_eq!(v["case"]["status"], "Escalated");
    let meta: String = a.sql(&format!("SELECT metadata FROM attachments WHERE issue_id = 'i1' AND external_id = '{CASE_WEB}'"));
    assert_eq!(serde_json::from_str::<Value>(&meta).unwrap()["case"]["status"], "Escalated", "{meta}");
    assert!(status_filter_hits(&a, "i1", "Escalated") && !status_filter_hits(&a, "i1", "Working"), "the filter follows the case");
    // Tangent reopens the case when the issue completes: the link says so at once.
    a.admin_put(json!({"reopen_status": "New", "reopen_on_completed": true})).await;
    a.dispatch().await;
    let done = a.state(&a.team, "completed");
    a.store.mutate(&a.maya, None, &[m("issues", "i1", "update", json!({"state_id": done}))]).unwrap();
    a.dispatch().await;
    assert!(a.writes().iter().any(|w| w.method == "PATCH" && w.json() == json!({"Status": "New"})));
    assert!(status_filter_hits(&a, "i1", "New"), "after the reopen PATCH the link reads New");
    assert!(!status_filter_hits(&a, "i1", "Escalated"));
}

/// API load: the component's 15-second poll serves issue status from Tangent and reuses the case
/// it read; Salesforce is asked again only after a few minutes, or on open or an explicit refresh.
#[tokio::test]
async fn salesforce_polls_make_at_most_one_case_fetch_per_window() {
    let a = app().await;
    a.store.set_now(Some(a.store.now_ms()));
    a.maya("POST", &format!("/api/salesforce/cases/{CASE_WEB}/links"), json!({"issue": "TNG-2"})).await;
    a.clear();
    let base = format!("/api/salesforce/cases/{CASE_WEB}");
    // Opening the component reads the case once.
    let v = a.maya("GET", &format!("{base}?fresh=1"), json!(null)).await;
    assert_eq!(v["case"]["number"], "00001026");
    // Twenty polls, 15 seconds apart (five minutes): no more Salesforce reads; status stays live.
    let started = a.state(&a.team, "started");
    for n in 0..20 {
        a.store.set_now(Some(a.store.now_ms() + 14_000));
        if n == 10 {
            a.store.mutate(&a.admin, None, &[m("issues", "i2", "update", json!({"state_id": started}))]).unwrap();
        }
        let v = a.maya("GET", &base, json!(null)).await;
        assert_eq!(v["case"]["number"], "00001026", "the case stays shown from the last read");
        if n >= 10 {
            assert_eq!(v["linked"][0]["state"]["name"], "In Progress", "live status comes from Tangent");
        }
    }
    assert_eq!(a.case_gets(CASE_WEB), 1, "20 polls in one window make no Salesforce read beyond the open");
    let rest = a.mock.lock().unwrap().calls.iter().filter(|c| c.path.contains("/sobjects/Account/") || c.path.contains("/sobjects/Contact/") || c.path == "/services/data/v61.0/query").count();
    assert_eq!(rest, 3, "one contact, one account and one comment query, for the open only");
    // After the window, a poll reads the case once more; an explicit refresh always does.
    a.store.set_now(Some(a.store.now_ms() + 60_000));
    a.maya("GET", &base, json!(null)).await;
    a.maya("GET", &base, json!(null)).await;
    assert_eq!(a.case_gets(CASE_WEB), 2);
    a.maya("GET", &format!("{base}?fresh=1"), json!(null)).await;
    assert_eq!(a.case_gets(CASE_WEB), 3);
}

/// The signed context comes only by postMessage: the page never reads it from its address, and
/// a context must name its help desk (`iss`).
#[tokio::test]
async fn salesforce_context_never_comes_from_the_address_and_needs_its_issuer() {
    let a = app().await;
    let res = a.router.clone().oneshot(Request::builder().uri("/support/salesforce/component?case=500Hs00001AbCdEIAQ&ctx=abc").body(Body::empty()).unwrap()).await.unwrap();
    let page = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(!page.contains("params.get('ctx')") && !page.contains("get(\"ctx\")"), "the page must not take the context from the address");
    for want in ["/api/auth/email/start", "/api/auth/email/verify", "/api/support/salesforce/sidebar/session", "Sign in to Tangent"] {
        assert!(page.contains(want), "the component signs in per user: missing {want}");
    }
    // A context without `iss` is refused, for Salesforce and the shared sidebar check.
    use base64::Engine;
    let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    let now = a.store.now_ms() / 1000;
    let claims = json!({"ticket": CASE_WEB, "email": "maya@example.com", "name": "Maya", "perm": "admin", "iat": now, "exp": now + 600});
    let signing = format!("{}.{}", b64(br#"{"alg":"HS256","typ":"JWT"}"#), b64(claims.to_string().as_bytes()));
    let sig = {
        use hmac::Mac;
        let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
        mac.update(signing.as_bytes());
        b64(&mac.finalize().into_bytes())
    };
    let no_iss = format!("{signing}.{sig}");
    let (s, e) = a.send("GET", &format!("/api/salesforce/cases/{CASE_WEB}"), None, None, Some(&no_iss)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    assert!(e.to_string().contains("help desk"), "{e}");
}

#[tokio::test]
async fn cust14_account_refresh_is_periodic_and_does_not_need_an_open_case() {
    let a = app().await;
    let now = a.store.now_ms();
    a.store.set_now(Some(now));
    let cfg = json!({"source":"salesforce","fields":{"size":"NumberOfEmployees","owner":"Owner_Email__c"}});
    a.store.mutate(&a.admin,None,&[
        m("customers","co","create",json!({"name":"Previous","domains":["globex.example"]})),
        m("customer_settings","customers","update",json!({"attribute_sync":cfg}))
    ]).unwrap();
    use tangent_server::support::attributes::refresh;
    let first = refresh(&a.store,false).await.unwrap().unwrap();
    assert_eq!(first["changed"],1);
    assert_eq!(a.row("customers","co")["owner_id"],a.admin);
    a.store.mutate(&a.admin,None,&[m("customers","co","update",json!({"size":40}))]).unwrap();
    a.store.set_now(Some(now+899_999));
    assert!(refresh(&a.store,false).await.unwrap().is_none());
    assert_eq!(a.row("customers","co")["size"],40);
    a.store.set_now(Some(now+900_000));
    assert_eq!(refresh(&a.store,false).await.unwrap().unwrap()["changed"],1);
    assert_eq!(a.row("customers","co")["size"],1200);
}
