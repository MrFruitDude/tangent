//! The Linear-compatible API: GraphQL operations, auth modes, OAuth and webhooks.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::Digest;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tangent_server::compat::{self, Config};
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

struct App {
    router: Router,
    store: Arc<Store>,
    key: String,
    token: String,
    admin: String,
    team: String,
}

fn config() -> Config {
    let mut c = Config::new("http://tangent.test");
    c.webhook_retries = vec![Duration::from_millis(50)];
    c.webhook_timeout = Duration::from_secs(2);
    c
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    let token = store.create_token(&admin, "native").unwrap();
    let key = compat::create_personal_key(&store, &admin, "test").unwrap();
    // Webhook receivers in these tests run on loopback: an operator who allows that.
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    App { router: router_with(store.clone(), config()), store, key, token, admin, team }
}

async fn send(router: &Router, req: Request<Body>) -> (StatusCode, Vec<u8>, axum::http::HeaderMap) {
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    (status, res.into_body().collect().await.unwrap().to_bytes().to_vec(), headers)
}

async fn gql_as(router: &Router, auth: Option<&str>, query: &str, variables: Value) -> (StatusCode, Value) {
    let mut req = Request::post("/graphql").header(header::CONTENT_TYPE, "application/json");
    if let Some(a) = auth {
        req = req.header(header::AUTHORIZATION, a);
    }
    let body = json!({ "query": query, "variables": variables }).to_string();
    let (status, bytes, _) = send(router, req.body(Body::from(body)).unwrap()).await;
    (status, serde_json::from_slice(&bytes).unwrap())
}

impl App {
    /// A query with the personal API key, sent bare like Linear's.
    async fn gql(&self, query: &str, variables: Value) -> Value {
        let (status, body) = gql_as(&self.router, Some(&self.key), query, variables).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn ok(&self, query: &str, variables: Value) -> Value {
        let body = self.gql(query, variables).await;
        assert!(body.get("errors").is_none(), "unexpected errors: {body}");
        body["data"].clone()
    }

    async fn create_issue(&self, input: Value) -> Value {
        let mut input = input;
        input["teamId"] = json!(self.team);
        let d = self.ok("mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success lastSyncId issue { id identifier number title priority priorityLabel labelIds url state { name type } team { key } creator { id } } } }", json!({ "i": input })).await;
        assert_eq!(d["issueCreate"]["success"], true);
        d["issueCreate"]["issue"].clone()
    }
}

fn error_type(body: &Value) -> String {
    body["errors"][0]["extensions"]["type"].as_str().unwrap_or_default().to_string()
}

#[tokio::test]
async fn reads_match_linear_shapes() {
    let a = app();
    let d = a.ok("{ viewer { id name displayName email isMe admin active initials url } organization { id name urlKey userCount } }", json!({})).await;
    assert_eq!(d["viewer"]["id"], json!(a.admin));
    assert_eq!(d["viewer"]["isMe"], true);
    assert_eq!(d["viewer"]["initials"], "AA");
    assert!(d["organization"]["id"].as_str().unwrap().len() > 10);
    let org_id = d["organization"]["id"].clone();
    let again = a.ok("{ organization { id } }", json!({})).await;
    assert_eq!(again["organization"]["id"], org_id, "organization id is stable");

    let d = a
        .ok(
            "{ teams { nodes { id key name displayName visibility triageEnabled defaultIssueState { name } states { nodes { name type position team { key } } } } pageInfo { hasNextPage endCursor } } }",
            json!({}),
        )
        .await;
    let team = &d["teams"]["nodes"][0];
    assert_eq!(team["key"], "TNG");
    assert_eq!(team["visibility"], "public");
    assert_eq!(team["triageEnabled"], true);
    assert_eq!(team["defaultIssueState"]["name"], "Todo");
    assert_eq!(team["states"]["nodes"].as_array().unwrap().len(), 8);
    assert_eq!(d["teams"]["pageInfo"]["hasNextPage"], false);

    let by_key = a.ok("{ team(id: \"tng\") { id } }", json!({})).await;
    assert_eq!(by_key["team"]["id"], json!(a.team));
}

#[tokio::test]
async fn issue_crud_goes_through_the_op_log() {
    let a = app();
    let label = a.ok("mutation { issueLabelCreate(input: { name: \"Bug\", color: \"#ff0000\" }) { success issueLabel { id name color team { id } } } }", json!({})).await;
    let label_id = label["issueLabelCreate"]["issueLabel"]["id"].as_str().unwrap().to_string();
    assert!(label["issueLabelCreate"]["issueLabel"]["team"].is_null());

    let issue = a.create_issue(json!({ "title": "From GraphQL", "priority": 2, "labelIds": [label_id] })).await;
    assert_eq!(issue["identifier"], "TNG-1");
    assert_eq!(issue["number"], 1.0);
    assert_eq!(issue["priorityLabel"], "High");
    assert_eq!(issue["state"]["type"], "unstarted");
    assert_eq!(issue["creator"]["id"], json!(a.admin));
    assert_eq!(issue["url"], "http://tangent.test/issue/TNG-1");
    let id = issue["id"].as_str().unwrap().to_string();

    // The write is an ordinary op, so the native apps receive it over sync.
    let ops = a.store.ops_since(0, 10_000).unwrap();
    let op = ops.iter().rev().find(|o| o.entity == "issues").unwrap();
    assert_eq!(op.id, id);
    assert_eq!(op.client_id.as_deref(), Some(compat::mutation::CLIENT_ID));

    // issue(id:) takes an identifier too; update by identifier with null to unassign.
    let d = a
        .ok(
            "mutation($id: String!) { a: issueUpdate(id: $id, input: { assigneeId: \"ME\" }) { success } }".replace("\"ME\"", &format!("\"{}\"", a.admin)).as_str(),
            json!({ "id": "TNG-1" }),
        )
        .await;
    assert_eq!(d["a"]["success"], true);
    let d = a.ok("{ issue(id: \"TNG-1\") { assignee { id } } }", json!({})).await;
    assert_eq!(d["issue"]["assignee"]["id"], json!(a.admin));
    let d = a.ok("mutation($id: String!) { issueUpdate(id: $id, input: { assigneeId: null, removedLabelIds: [\"L\"] }) { issue { assignee { id } labelIds } } }".replace("\"L\"", &format!("\"{label_id}\"")).as_str(), json!({ "id": id })).await;
    assert!(d["issueUpdate"]["issue"]["assignee"].is_null(), "explicit null unassigns");
    assert_eq!(d["issueUpdate"]["issue"]["labelIds"], json!([]));

    // Absent fields are left alone.
    let d = a.ok("mutation($id: String!) { issueUpdate(id: $id, input: { title: \"Renamed\" }) { issue { title priority } } }", json!({ "id": id })).await;
    assert_eq!(d["issueUpdate"]["issue"]["title"], "Renamed");
    assert_eq!(d["issueUpdate"]["issue"]["priority"], 2.0);

    // Comments.
    let d = a.ok("mutation { commentCreate(input: { issueId: \"TNG-1\", body: \"Hello\" }) { success comment { id body user { id } issue { identifier } url } } }", json!({})).await;
    assert_eq!(d["commentCreate"]["comment"]["issue"]["identifier"], "TNG-1");
    let d = a.ok("{ issue(id: \"TNG-1\") { comments { nodes { body } } } }", json!({})).await;
    assert_eq!(d["issue"]["comments"]["nodes"][0]["body"], "Hello");

    // Archive hides the issue from lists unless asked.
    a.ok("mutation($id: String!) { issueArchive(id: $id) { success entity { archivedAt } } }", json!({ "id": id })).await;
    let d = a.ok("{ issues { nodes { id } } all: issues(includeArchived: true) { nodes { id archivedAt } } }", json!({})).await;
    assert_eq!(d["issues"]["nodes"].as_array().unwrap().len(), 0);
    assert!(d["all"]["nodes"][0]["archivedAt"].is_string());
}

#[tokio::test]
async fn pagination_and_filters() {
    let a = app();
    for i in 0..7 {
        a.create_issue(json!({ "title": format!("Issue {i}"), "priority": i % 3 })).await;
    }
    // Walk forward two at a time.
    let mut after: Option<String> = None;
    let mut seen = vec![];
    loop {
        let d = a.ok("query($after: String) { issues(first: 2, after: $after) { nodes { number } edges { cursor node { id } } pageInfo { hasNextPage endCursor hasPreviousPage } } }", json!({ "after": after })).await;
        let conn = &d["issues"];
        for n in conn["nodes"].as_array().unwrap() {
            seen.push(n["number"].as_f64().unwrap() as i64);
        }
        assert_eq!(conn["edges"][0]["cursor"], conn["edges"][0]["node"]["id"]);
        if conn["pageInfo"]["hasNextPage"] == false {
            break;
        }
        after = conn["pageInfo"]["endCursor"].as_str().map(str::to_string);
    }
    assert_eq!(seen, vec![7, 6, 5, 4, 3, 2, 1], "newest first, every issue once");

    let d = a.ok("{ issues(last: 2) { nodes { number } pageInfo { hasPreviousPage hasNextPage } } }", json!({})).await;
    assert_eq!(d["issues"]["nodes"], json!([{ "number": 2 }, { "number": 1 }]));
    assert_eq!(d["issues"]["pageInfo"]["hasPreviousPage"], true);

    let count = |d: &Value| d["issues"]["nodes"].as_array().unwrap().len();
    let d = a.ok("{ issues(filter: { priority: { eq: 1 } }) { nodes { id } } }", json!({})).await;
    assert_eq!(count(&d), 2);
    let d = a.ok("{ issues(filter: { or: [{ number: { lte: 2 } }, { title: { containsIgnoreCase: \"ISSUE 6\" } }] }) { nodes { id } } }", json!({})).await;
    assert_eq!(count(&d), 3);
    let d = a.ok("{ issues(filter: { team: { key: { eq: \"TNG\" } }, state: { type: { in: [\"unstarted\"] } }, assignee: { null: true } }) { nodes { id } } }", json!({})).await;
    assert_eq!(count(&d), 7);
    let d = a.ok("{ issues(filter: { createdAt: { gt: \"-P1D\" }, updatedAt: { lt: \"2999-01-01\" } }) { nodes { id } } }", json!({})).await;
    assert_eq!(count(&d), 7);
    let d = a.ok("{ issues(filter: { id: { in: [\"TNG-3\", \"TNG-4\"] } }) { nodes { identifier } } }", json!({})).await;
    assert_eq!(count(&d), 2, "id comparators accept identifiers");

    // Unknown filter keys fail loudly instead of matching everything.
    let body = a.gql("{ issues(filter: { customerCount: { gt: 1 } }) { nodes { id } } }", json!({})).await;
    assert_eq!(error_type(&body), "feature not accessible");
    assert!(body["errors"][0]["message"].as_str().unwrap().contains("customerCount"));
}

#[tokio::test]
async fn unsupported_fields_error_but_absent_features_are_empty() {
    let a = app();
    a.create_issue(json!({ "title": "x" })).await;
    // An issue outside any cycle or project reads null there; features Tangent lacks
    // (reactions, customers) are truthfully empty.
    let d = a.ok("{ issue(id: \"TNG-1\") { cycle { id } project { id } reactions { id } previousIdentifiers trashed customerTicketCount } }", json!({})).await;
    assert!(d["issue"]["cycle"].is_null());
    assert!(d["issue"]["project"].is_null());
    assert_eq!(d["issue"]["reactions"], json!([]));
    assert_eq!(d["issue"]["customerTicketCount"], 0);
    // Fields Tangent could answer one day but does not yet are an explicit error. (Issue
    // history answers since analytics-clients: `compat/analytics.rs`.)
    let d = a.ok("{ issue(id: \"TNG-1\") { id history { nodes { id } } } }", json!({})).await;
    assert_eq!(d["issue"]["history"]["nodes"], json!([]), "a fresh issue has no changes yet");
    // (Pages answer since docs-collab: `documents` / `documentUpdate`; roadmaps do not.)
    let body = a.gql("{ roadmaps { nodes { id } } }", json!({})).await;
    assert!(body["errors"][0]["message"].as_str().unwrap().contains("Query.roadmaps"), "{body}");
    // Unsupported input fields are rejected, not dropped.
    let body = a.gql(&format!("mutation {{ issueCreate(input: {{ teamId: \"{}\", title: \"x\", subscriberIds: [\"p\"] }}) {{ success }} }}", a.team), json!({})).await;
    assert!(body["errors"][0]["message"].as_str().unwrap().contains("subscriberIds"));
    // Schema validation is Linear's: a misspelt field never reaches Tangent.
    let body = a.gql("{ viewer { nmae } }", json!({})).await;
    assert!(body["errors"][0]["message"].as_str().unwrap().contains("nmae"));
}

#[tokio::test]
async fn auth_modes() {
    let a = app();
    let q = "{ viewer { id } }";
    let (status, body) = gql_as(&a.router, None, q, json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error_type(&body), "authentication error");
    let (_, body) = gql_as(&a.router, Some(&a.key), q, json!({})).await;
    assert_eq!(body["data"]["viewer"]["id"], json!(a.admin), "personal key, no Bearer");
    let (_, body) = gql_as(&a.router, Some(&format!("Bearer {}", a.token)), q, json!({})).await;
    assert_eq!(body["data"]["viewer"]["id"], json!(a.admin), "native token as Bearer");
    let (_, body) = gql_as(&a.router, Some("Bearer tangent_nope"), q, json!({})).await;
    assert_eq!(error_type(&body), "authentication error");

    // Minting a key over HTTP needs a full credential.
    let req = Request::post("/api/api-keys").header(header::AUTHORIZATION, format!("Bearer {}", a.token)).body(Body::from("{\"label\":\"ci\"}")).unwrap();
    let (status, bytes, _) = send(&a.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let minted: Value = serde_json::from_slice(&bytes).unwrap();
    let key = minted["key"].as_str().unwrap();
    assert!(key.starts_with("tangent_api_"));
    let (_, body) = gql_as(&a.router, Some(key), q, json!({})).await;
    assert_eq!(body["data"]["viewer"]["id"], json!(a.admin));
}

fn form(pairs: &[(&str, &str)]) -> Body {
    Body::from(serde_urlencoded::to_string(pairs).unwrap())
}

fn query_param(location: &str, key: &str) -> Option<String> {
    let q = location.split_once('?')?.1;
    serde_urlencoded::from_str::<Vec<(String, String)>>(q).ok()?.into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// Register an app and run the consent step; returns (client_id, secret, code).
async fn authorize(a: &App, scope: &str, challenge: Option<&str>) -> (String, String, String) {
    let req = Request::post("/oauth/apps")
        .header(header::AUTHORIZATION, &a.key)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "name": "Zap-like", "redirectUris": ["https://app.example/cb"] }).to_string()))
        .unwrap();
    let (status, bytes, _) = send(&a.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let reg: Value = serde_json::from_slice(&bytes).unwrap();
    let client_id = reg["clientId"].as_str().unwrap().to_string();
    let secret = reg["clientSecret"].as_str().unwrap().to_string();

    let mut params = vec![("client_id", client_id.as_str()), ("redirect_uri", "https://app.example/cb"), ("response_type", "code"), ("scope", scope), ("state", "xyz")];
    if let Some(c) = challenge {
        params.extend([("code_challenge", c), ("code_challenge_method", "S256")]);
    }
    let qs = serde_urlencoded::to_string(&params).unwrap();
    let (status, page, _) = send(&a.router, Request::get(format!("/oauth/authorize?{qs}")).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(String::from_utf8(page).unwrap().contains("Zap-like"));

    let bad = serde_urlencoded::to_string([("client_id", client_id.as_str()), ("redirect_uri", "https://evil.example/cb"), ("response_type", "code")]).unwrap();
    let (status, _, headers) = send(&a.router, Request::get(format!("/oauth/authorize?{bad}")).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "unregistered redirect_uri is refused without redirecting");
    assert!(headers.get(header::LOCATION).is_none());

    params.extend([("token", a.key.as_str()), ("decision", "approve")]);
    let req = Request::post("/oauth/authorize").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(form(&params)).unwrap();
    let (status, _, headers) = send(&a.router, req).await;
    assert!(status.is_redirection());
    let location = headers[header::LOCATION].to_str().unwrap().to_string();
    assert!(location.starts_with("https://app.example/cb?"));
    assert_eq!(query_param(&location, "state").as_deref(), Some("xyz"));
    (client_id, secret, query_param(&location, "code").unwrap())
}

async fn token_request(a: &App, pairs: &[(&str, &str)]) -> (StatusCode, Value) {
    let req = Request::post("/oauth/token").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(form(pairs)).unwrap();
    let (status, bytes, _) = send(&a.router, req).await;
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn oauth_code_flow_with_pkce_refresh_and_revoke() {
    let a = app();
    let verifier = "a-very-long-and-random-code-verifier-0123456789";
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    let (client_id, _secret, code) = authorize(&a, "read,issues:create", Some(&challenge)).await;

    let (status, body) = token_request(&a, &[("grant_type", "authorization_code"), ("code", &code), ("client_id", &client_id), ("redirect_uri", "https://app.example/cb"), ("code_verifier", "wrong")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    // The failed attempt consumed the code, as a stolen code must not be retried.
    let (status, _) = token_request(&a, &[("grant_type", "authorization_code"), ("code", &code), ("client_id", &client_id), ("redirect_uri", "https://app.example/cb"), ("code_verifier", verifier)]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (client_id, _, code) = authorize(&a, "read,issues:create", Some(&challenge)).await;
    let (status, tokens) = token_request(&a, &[("grant_type", "authorization_code"), ("code", &code), ("client_id", &client_id), ("redirect_uri", "https://app.example/cb"), ("code_verifier", verifier)]).await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    assert_eq!(tokens["token_type"], "Bearer");
    assert_eq!(tokens["scope"], "read issues:create");
    let access = tokens["access_token"].as_str().unwrap().to_string();
    let refresh = tokens["refresh_token"].as_str().unwrap().to_string();
    let bearer = format!("Bearer {access}");

    // Scopes are enforced: issues:create may create issues but not comment or manage webhooks.
    let create = format!("mutation {{ issueCreate(input: {{ teamId: \"{}\", title: \"via oauth\" }}) {{ success }} }}", a.team);
    let (_, body) = gql_as(&a.router, Some(&bearer), &create, json!({})).await;
    assert_eq!(body["data"]["issueCreate"]["success"], true, "{body}");
    let (_, body) = gql_as(&a.router, Some(&bearer), "mutation { commentCreate(input: { issueId: \"TNG-1\", body: \"x\" }) { success } }", json!({})).await;
    assert_eq!(error_type(&body), "forbidden");
    let (_, body) = gql_as(&a.router, Some(&bearer), "{ webhooks { nodes { id } } }", json!({})).await;
    assert_eq!(error_type(&body), "forbidden");
    // The access token is an OAuth token: it is not accepted as a bare personal key.
    let (_, body) = gql_as(&a.router, Some(&access), "{ viewer { id } }", json!({})).await;
    assert_eq!(error_type(&body), "authentication error");

    // Refresh rotates the grant.
    let (status, fresh) = token_request(&a, &[("grant_type", "refresh_token"), ("refresh_token", &refresh), ("client_id", &client_id)]).await;
    assert_eq!(status, StatusCode::OK, "{fresh}");
    let (_, body) = gql_as(&a.router, Some(&bearer), "{ viewer { id } }", json!({})).await;
    assert_eq!(error_type(&body), "authentication error", "old access token stops working");
    let new_bearer = format!("Bearer {}", fresh["access_token"].as_str().unwrap());
    let (_, body) = gql_as(&a.router, Some(&new_bearer), "{ viewer { id } }", json!({})).await;
    assert_eq!(body["data"]["viewer"]["id"], json!(a.admin));

    // Revoke.
    let req = Request::post("/oauth/revoke").header(header::AUTHORIZATION, &new_bearer).body(Body::empty()).unwrap();
    assert_eq!(send(&a.router, req).await.0, StatusCode::OK);
    let (_, body) = gql_as(&a.router, Some(&new_bearer), "{ viewer { id } }", json!({})).await;
    assert_eq!(error_type(&body), "authentication error");
}

#[tokio::test]
async fn oauth_confidential_client_and_bad_scope() {
    let a = app();
    let (client_id, _, code) = authorize(&a, "read write", None).await;
    let (status, _) = token_request(&a, &[("grant_type", "authorization_code"), ("code", &code), ("client_id", &client_id), ("redirect_uri", "https://app.example/cb")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "without PKCE the client secret is required");

    // HTTP Basic client authentication.
    let (client_id, secret, code) = authorize(&a, "read write", None).await;
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{client_id}:{secret}"));
    let req = Request::post("/oauth/token")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::AUTHORIZATION, format!("Basic {basic}"))
        .body(form(&[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", "https://app.example/cb")]))
        .unwrap();
    let (status, bytes, _) = send(&a.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let tokens: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(tokens["scope"], "read write");
    let (_, body) = gql_as(&a.router, Some(&format!("Bearer {}", tokens["access_token"].as_str().unwrap())), "mutation { commentCreate(input: { issueId: \"TNG-1\", body: \"x\" }) { success } }", json!({})).await;
    assert_eq!(error_type(&body), "invalid input", "write scope passes the scope check; the issue simply does not exist");

    // Unknown scopes are sent back to the app as an OAuth error.
    let qs = serde_urlencoded::to_string([("client_id", client_id.as_str()), ("redirect_uri", "https://app.example/cb"), ("response_type", "code"), ("scope", "read,timeSchedule:write"), ("state", "s")]).unwrap();
    let (status, _, headers) = send(&a.router, Request::get(format!("/oauth/authorize?{qs}")).body(Body::empty()).unwrap()).await;
    assert!(status.is_redirection());
    let location = headers[header::LOCATION].to_str().unwrap();
    assert_eq!(query_param(location, "error").as_deref(), Some("invalid_scope"));
}

#[test]
fn webhook_signature_is_hex_hmac_sha256() {
    // RFC 4231 test case 2.
    assert_eq!(compat::webhooks::sign("Jefe", b"what do ya want for nothing?"), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
}

type Delivery = (axum::http::HeaderMap, Vec<u8>);

#[derive(Clone, Default)]
struct Received(Arc<Mutex<Vec<Delivery>>>);

async fn receiver(fail_first: bool) -> (String, Received) {
    let got = Received::default();
    let calls = Arc::new(Mutex::new(0));
    let g = got.clone();
    let app = Router::new().route(
        "/hook",
        axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
            let (g, calls) = (g.clone(), calls.clone());
            async move {
                g.0.lock().unwrap().push((headers, body.to_vec()));
                let mut n = calls.lock().unwrap();
                *n += 1;
                if fail_first && *n == 1 { StatusCode::INTERNAL_SERVER_ERROR } else { StatusCode::OK }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    (format!("http://{addr}/hook"), got)
}

async fn wait_for(got: &Received, n: usize) -> Vec<Delivery> {
    for _ in 0..100 {
        if got.0.lock().unwrap().len() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    got.0.lock().unwrap().clone()
}

fn verify(secret: &str, headers: &axum::http::HeaderMap, body: &[u8]) -> Value {
    assert_eq!(headers["linear-signature"].to_str().unwrap(), compat::webhooks::sign(secret, body));
    let payload: Value = serde_json::from_slice(body).unwrap();
    let age = compat::db::now_ms() - payload["webhookTimestamp"].as_i64().unwrap();
    assert!((0..60_000).contains(&age), "timestamp is fresh");
    payload
}

#[tokio::test]
async fn webhooks_fire_for_native_and_api_writes_with_linear_payloads() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver(false).await;
    let d = a
        .ok("mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { success webhook { id secret enabled resourceTypes team { key } } } }", json!({ "i": { "url": url, "resourceTypes": ["Issue", "Comment"], "teamId": a.team } }))
        .await;
    let hook = &d["webhookCreate"]["webhook"];
    assert_eq!(hook["team"]["key"], "TNG");
    let secret = hook["secret"].as_str().unwrap().to_string();

    let issue = a.create_issue(json!({ "title": "Hooked", "priority": 3 })).await;
    let id = issue["id"].as_str().unwrap().to_string();
    // A native-app style write through the sync path fires too.
    let m: tangent_server::store::Mutation = serde_json::from_value(json!({ "entity": "issues", "id": id, "kind": "update", "data": { "priority": 1 } })).unwrap();
    a.store.mutate(&a.admin, Some("mac-app"), &[m]).unwrap();
    a.ok("mutation { commentCreate(input: { issueId: \"TNG-1\", body: \"hi\" }) { success } }", json!({})).await;

    let calls = wait_for(&got, 3).await;
    assert_eq!(calls.len(), 3, "issue create, issue update, comment create");
    let payloads: Vec<Value> = calls.iter().map(|(h, b)| verify(&secret, h, b)).collect();
    let create = payloads.iter().find(|p| p["type"] == "Issue" && p["action"] == "create").unwrap();
    assert_eq!(create["data"]["identifier"], "TNG-1");
    assert_eq!(create["data"]["teamId"], json!(a.team));
    assert_eq!(create["data"]["state"]["type"], "unstarted");
    assert_eq!(create["url"], "http://tangent.test/issue/TNG-1");
    assert!(create["organizationId"].is_string());
    assert_eq!(create["webhookId"], hook["id"]);
    let update = payloads.iter().find(|p| p["action"] == "update").unwrap();
    assert_eq!(update["updatedFrom"]["priority"], 3);
    assert_eq!(update["data"]["priority"], 1);
    assert_eq!(update["actor"]["id"], json!(a.admin));
    let comment = payloads.iter().find(|p| p["type"] == "Comment").unwrap();
    assert_eq!(comment["data"]["issueId"], json!(id));
    assert_eq!(calls[0].0["linear-event"].to_str().unwrap(), "Issue");
}

#[tokio::test]
async fn webhook_retries_are_resigned() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver(true).await;
    let d = a.ok("mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { webhook { id secret } } }", json!({ "i": { "url": url, "resourceTypes": ["Issue"], "allPublicTeams": true } })).await;
    let secret = d["webhookCreate"]["webhook"]["secret"].as_str().unwrap().to_string();
    a.create_issue(json!({ "title": "Retry me" })).await;
    let calls = wait_for(&got, 2).await;
    assert_eq!(calls.len(), 2, "first delivery fails, the retry succeeds");
    let first = verify(&secret, &calls[0].0, &calls[0].1);
    let second = verify(&secret, &calls[1].0, &calls[1].1);
    assert!(second["webhookTimestamp"].as_i64() >= first["webhookTimestamp"].as_i64());
    assert_eq!(calls[0].0["linear-delivery"], calls[1].0["linear-delivery"], "same delivery id across retries");
    let d = a.ok("{ webhooks { nodes { failures { httpStatus webhook { id } } } } }", json!({})).await;
    assert_eq!(d["webhooks"]["nodes"][0]["failures"][0]["httpStatus"], 500.0);
}

/// A webhook secret is the receiver's only proof of origin, so it can never be empty: create
/// and update refuse empty or blank secrets, and a database that already holds an empty one
/// gets a fresh random secret when it opens.
#[tokio::test]
async fn webhook_secrets_are_never_empty() {
    let a = app();
    let create = "mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { webhook { id secret } } }";
    for bad in ["", "   "] {
        let body = a.gql(create, json!({ "i": { "url": "https://example.com/hook", "resourceTypes": ["Issue"], "secret": bad } })).await;
        assert!(body["errors"][0]["message"].as_str().unwrap_or_default().contains("secret"), "create refuses {bad:?}: {body}");
    }
    let d = a.ok(create, json!({ "i": { "url": "https://example.com/hook", "resourceTypes": ["Issue"] } })).await;
    let id = d["webhookCreate"]["webhook"]["id"].as_str().unwrap().to_string();
    let original = d["webhookCreate"]["webhook"]["secret"].as_str().unwrap().to_string();
    assert!(original.len() >= 32, "a generated secret: {original}");
    let update = "mutation($id: String!, $i: WebhookUpdateInput!) { webhookUpdate(id: $id, input: $i) { webhook { secret } } }";
    for bad in [json!(""), json!(" "), Value::Null] {
        let body = a.gql(update, json!({ "id": id, "i": { "secret": bad } })).await;
        assert!(body["errors"][0]["message"].as_str().unwrap_or_default().contains("secret"), "update refuses {bad}: {body}");
    }
    let stored: String = a.store.with_conn(|c| c.query_row("SELECT secret FROM webhooks WHERE id = ?1", [&id], |r| r.get(0))).unwrap();
    assert_eq!(stored, original, "a refused update leaves the secret alone");
    let d = a.ok(update, json!({ "id": id, "i": { "secret": "a-new-secret-of-my-own" } })).await;
    assert_eq!(d["webhookUpdate"]["webhook"]["secret"], "a-new-secret-of-my-own");
}

#[test]
fn empty_webhook_secrets_in_older_databases_are_replaced() {
    let dir = std::env::temp_dir().join(format!("tangent-whsecret-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    let path = path.to_str().unwrap();
    {
        let store = Store::open(path).unwrap();
        store
            .with_conn(|c| {
                c.execute_batch(
                    "INSERT INTO webhooks (id, url, secret, resource_types, created_at, updated_at) VALUES ('w1', 'https://example.com/a', '', '[]', '2026-01-01', '2026-01-01');
                     INSERT INTO webhooks (id, url, secret, resource_types, created_at, updated_at) VALUES ('w2', 'https://example.com/b', 'kept-secret', '[]', '2026-01-01', '2026-01-01');",
                )
            })
            .unwrap();
    }
    let store = Store::open(path).unwrap();
    let secret = |id: &str| store.with_conn(|c| c.query_row("SELECT secret FROM webhooks WHERE id = ?1", [id], |r| r.get::<_, String>(0))).unwrap();
    assert!(secret("w1").len() >= 32, "the empty secret was replaced: {:?}", secret("w1"));
    assert_eq!(secret("w2"), "kept-secret", "other secrets are untouched");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn project_updates_and_their_comments_reach_the_api_and_webhooks() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver(false).await;
    let d = a.ok("mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { webhook { secret } } }", json!({ "i": { "url": url, "resourceTypes": ["Comment", "ProjectUpdate"], "teamId": a.team } })).await;
    let secret = d["webhookCreate"]["webhook"]["secret"].as_str().unwrap().to_string();
    let write = |entity: &str, id: &str, data: Value| {
        let m: tangent_server::store::Mutation = serde_json::from_value(json!({ "entity": entity, "id": id, "kind": "create", "data": data })).unwrap();
        a.store.mutate(&a.admin, Some("mac-app"), &[m]).unwrap();
    };
    write("projects", "p1", json!({ "name": "Sync engine", "team_ids": [a.team] }));
    write("project_updates", "u1", json!({ "project_id": "p1", "health": "at_risk", "body": "Slipping a week" }));
    write("comments", "c1", json!({ "project_update_id": "u1", "body": "Why?" }));

    // Webhooks: the update itself, and its comment pointing at the update (not at an issue).
    let calls = wait_for(&got, 2).await;
    let payloads: Vec<Value> = calls.iter().map(|(h, b)| verify(&secret, h, b)).collect();
    let update = payloads.iter().find(|p| p["type"] == "ProjectUpdate").expect("a ProjectUpdate event");
    assert_eq!((update["action"].as_str(), update["data"]["health"].as_str()), (Some("create"), Some("atRisk")), "{update}");
    assert_eq!(update["data"]["project"]["id"], "p1");
    let update_url = update["url"].as_str().unwrap().to_string();
    assert!(update_url.starts_with("http://tangent.test/project/") && update_url.ends_with("/updates#update-u1"), "{update_url}");
    let comment = payloads.iter().find(|p| p["type"] == "Comment").expect("a Comment event");
    assert!(comment["data"]["issue"].is_null(), "{comment}");
    assert_eq!(comment["data"]["projectUpdateId"], "u1");
    assert_eq!(comment["data"]["projectUpdate"]["id"], "u1");
    assert_eq!(comment["data"]["projectUpdate"]["project"]["id"], "p1");
    assert_eq!(comment["url"].as_str().unwrap(), update_url.replace("#update-u1", "#comment-c1"));

    // GraphQL: the project lists its updates, and updates resolve on their own and from comments.
    let d = a
        .ok(
            "{ project(id: \"p1\") { projectUpdates { nodes { id body health user { id } project { id } url commentCount comments { nodes { id body } } } } }
               projectUpdates { nodes { id } }
               projectUpdate(id: \"u1\") { id health }
               comment(id: \"c1\") { projectUpdateId projectUpdate { id } url } }",
            json!({}),
        )
        .await;
    let nodes = d["project"]["projectUpdates"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1, "{d}");
    let u = &nodes[0];
    assert_eq!((u["id"].as_str(), u["body"].as_str(), u["health"].as_str()), (Some("u1"), Some("Slipping a week"), Some("atRisk")));
    assert_eq!((u["user"]["id"].clone(), u["project"]["id"].clone()), (json!(a.admin), json!("p1")));
    assert_eq!(u["url"].as_str(), Some(update_url.as_str()));
    assert_eq!(u["commentCount"], 1);
    assert_eq!(u["comments"]["nodes"][0]["id"], "c1");
    assert_eq!(d["projectUpdates"]["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(d["projectUpdate"]["health"], "atRisk");
    assert_eq!((d["comment"]["projectUpdateId"].as_str(), d["comment"]["projectUpdate"]["id"].as_str()), (Some("u1"), Some("u1")));
    assert_eq!(d["comment"]["url"].as_str().unwrap(), update_url.replace("#update-u1", "#comment-c1"));
}

#[tokio::test]
async fn search_issues_takes_words_phrases_identifiers_and_optionally_comments() {
    let a = app();
    let first = a.create_issue(json!({ "title": "Board view filters" })).await;
    a.create_issue(json!({ "title": "View of the board" })).await;
    let third = a.create_issue(json!({ "title": "Login button", "description": "Misaligned on small screens." })).await;
    a.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({ "i": { "issueId": third["id"], "body": "The websocket reconnect loop again." } })).await;
    let ids = |d: &Value| {
        let mut v: Vec<String> = d["searchIssues"]["nodes"].as_array().unwrap().iter().map(|n| n["identifier"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    };
    let q = "query($t: String!, $c: Boolean) { searchIssues(term: $t, includeComments: $c, first: 10) { nodes { identifier } } }";
    assert_eq!(ids(&a.ok(q, json!({ "t": "\"board view\"" })).await), vec![first["identifier"].as_str().unwrap()]);
    assert_eq!(ids(&a.ok(q, json!({ "t": "board view" })).await), vec!["TNG-1", "TNG-2"]);
    assert_eq!(ids(&a.ok(q, json!({ "t": "small screens" })).await), vec!["TNG-3"], "descriptions");
    assert_eq!(ids(&a.ok(q, json!({ "t": "tng3" })).await), vec!["TNG-3"], "identifier shorthand");
    assert!(ids(&a.ok(q, json!({ "t": "reconnect" })).await).is_empty(), "comments only when asked");
    assert_eq!(ids(&a.ok(q, json!({ "t": "reconnect", "c": true })).await), vec!["TNG-3"]);
}

/// ISS-19: an issue in the trash is gone from the API until restored. Lists leave it (and its
/// comments) out unless `includeArchived: true`, where it shows with `trashed: true`;
/// `issue(id)` does not find it; counts skip it. `issueArchive(trash: true)` and `issueDelete`
/// trash, `issueUnarchive` restores.
#[tokio::test]
async fn trashed_issues_are_gone_from_the_api_until_restored() {
    let a = app();
    let keep = a.create_issue(json!({ "title": "Keep me" })).await;
    let gone = a.create_issue(json!({ "title": "Trash me" })).await;
    let gone_id = gone["id"].as_str().unwrap().to_string();
    a.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({ "i": { "issueId": gone_id, "body": "on the trashed one" } })).await;
    let d = a.ok("mutation($id: String!) { issueArchive(id: $id, trash: true) { success entity { id trashed archivedAt } } }", json!({ "id": gone_id })).await;
    assert_eq!(d["issueArchive"]["entity"]["trashed"], true, "{d}");
    assert!(d["issueArchive"]["entity"]["archivedAt"].is_string());
    assert!(a.store.bootstrap().unwrap()["entities"]["issues"].as_array().unwrap().iter().any(|i| i["id"] == gone_id.as_str() && i["trashed_at"].is_string()));

    let ids = |d: &Value, path: &[&str]| -> Vec<String> {
        let mut v = d;
        for p in path {
            v = &v[*p];
        }
        v["nodes"].as_array().unwrap().iter().map(|n| n["id"].as_str().unwrap().to_string()).collect()
    };
    let d = a.ok("{ issues { nodes { id } } comments { nodes { id } } team(id: \"TNG\") { issueCount issues { nodes { id } } } }", json!({})).await;
    assert_eq!(ids(&d, &["issues"]), vec![keep["id"].as_str().unwrap().to_string()]);
    assert!(ids(&d, &["comments"]).is_empty(), "comments on a trashed issue are gone too");
    assert_eq!(ids(&d, &["team", "issues"]).len(), 1);
    assert_eq!(d["team"]["issueCount"], 1);
    let d = a.ok("{ issues(includeArchived: true) { nodes { id trashed } } }", json!({})).await;
    let trashed: Vec<_> = d["issues"]["nodes"].as_array().unwrap().iter().filter(|n| n["trashed"] == true).collect();
    assert_eq!(trashed.len(), 1, "includeArchived lists trashed issues: {d}");
    for r in [gone_id.as_str(), "TNG-2"] {
        let body = a.gql("query($id: String!) { issue(id: $id) { id } }", json!({ "id": r })).await;
        assert!(body["errors"][0]["message"].as_str().unwrap_or_default().contains("Entity not found"), "{r}: {body}");
    }
    // Writes to it are refused like writes to a deleted issue.
    let body = a.gql("mutation($id: String!) { issueUpdate(id: $id, input: { title: \"x\" }) { success } }", json!({ "id": gone_id })).await;
    assert!(body["errors"][0]["message"].as_str().unwrap_or_default().contains("Entity not found"), "{body}");

    // Restore, then trash again with issueDelete.
    let d = a.ok("mutation($id: String!) { issueUnarchive(id: $id) { success entity { id trashed } } }", json!({ "id": gone_id })).await;
    assert_eq!(d["issueUnarchive"]["entity"]["trashed"], false);
    assert_eq!(a.ok("query($id: String!) { issue(id: $id) { title } }", json!({ "id": gone_id })).await["issue"]["title"], "Trash me");
    a.ok("mutation($id: String!) { issueDelete(id: $id) { success } }", json!({ "id": gone_id })).await;
    assert_eq!(ids(&a.ok("{ issues { nodes { id } } }", json!({})).await, &["issues"]).len(), 1);
}

/// Comments on Tangent pages have no Linear `Comment` shape here (Linear hangs them on a
/// `DocumentContent`, which this API does not serve): no webhook, not in `comments`, not by id.
#[tokio::test]
async fn page_comments_stay_out_of_linear_comments_and_webhooks() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver(false).await;
    a.ok("mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { success } }", json!({ "i": { "url": url, "resourceTypes": ["Comment"], "allPublicTeams": true } })).await;
    let mu = |entity: &str, id: &str, kind: &str, data: Value| -> tangent_server::store::Mutation {
        serde_json::from_value(json!({ "entity": entity, "id": id, "kind": kind, "data": data })).unwrap()
    };
    a.store.mutate(&a.admin, None, &[mu("documents", "d1", "create", json!({ "title": "Handbook", "workspace": true }))]).unwrap();
    a.store.mutate(&a.admin, None, &[mu("comments", "pc1", "create", json!({ "document_id": "d1", "body": "on the page" }))]).unwrap();
    a.store.mutate(&a.admin, None, &[mu("comments", "pc1", "update", json!({ "body": "edited" }))]).unwrap();
    a.store.mutate(&a.admin, None, &[mu("comments", "pc1", "delete", json!({}))]).unwrap();
    a.store.mutate(&a.admin, None, &[mu("comments", "pc2", "create", json!({ "document_id": "d1", "body": "kept" }))]).unwrap();
    // A marker: an issue comment after them, so its delivery proves the earlier ones were skipped.
    a.create_issue(json!({ "title": "Marker" })).await;
    a.ok("mutation { commentCreate(input: { issueId: \"TNG-1\", body: \"issue comment\" }) { success } }", json!({})).await;
    wait_for(&got, 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let calls: Vec<Value> = got.0.lock().unwrap().iter().map(|(_, b)| serde_json::from_slice(b).unwrap()).collect();
    assert_eq!(calls.len(), 1, "only the issue comment fires: {calls:?}");
    assert_eq!(calls[0]["data"]["body"], "issue comment");

    let d = a.ok("{ comments { nodes { id body } } }", json!({})).await;
    let bodies: Vec<&str> = d["comments"]["nodes"].as_array().unwrap().iter().map(|c| c["body"].as_str().unwrap()).collect();
    assert_eq!(bodies, vec!["issue comment"]);
    let body = a.gql("{ comment(id: \"pc2\") { id } }", json!({})).await;
    assert!(body["data"]["comment"].is_null() || body.get("errors").is_some(), "{body}");
}

#[tokio::test]
async fn teams_report_their_auto_archive_and_auto_close_periods() {
    let a = app();
    let q = "query($id: String!) { team(id: $id) { autoArchivePeriod autoClosePeriod autoCloseStateId } }";
    let d = a.ok(q, json!({ "id": a.team })).await;
    // Auto-archive is always on (six months by default); auto-close is off until a team picks it.
    assert_eq!(d["team"]["autoArchivePeriod"], json!(6.0));
    assert!(d["team"]["autoClosePeriod"].is_null());
    assert!(d["team"]["autoCloseStateId"].is_null());
    let canceled: String = a.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'canceled' LIMIT 1", [&a.team], |r| r.get(0))).unwrap();
    let m: tangent_server::store::Mutation = serde_json::from_value(json!({
        "mutation_id": "m-team", "entity": "teams", "id": a.team, "kind": "update",
        "data": { "auto_archive_months": 12, "auto_close_months": 3, "auto_close_state_id": canceled }
    }))
    .unwrap();
    a.store.mutate(&a.admin, None, &[m]).unwrap();
    let d = a.ok(q, json!({ "id": a.team })).await;
    assert_eq!(d["team"]["autoArchivePeriod"], json!(12.0));
    assert_eq!(d["team"]["autoClosePeriod"], json!(3.0));
    assert_eq!(d["team"]["autoCloseStateId"], json!(canceled));
}

/// Webhook URLs inside the server's network are refused unless the operator allows them
/// (`TANGENT_ALLOW_PRIVATE_OUTBOUND`): when created or changed, and again at delivery. A failed
/// delivery keeps only the status, never what the receiver answered.
#[tokio::test]
async fn webhook_urls_are_guarded_and_failures_keep_only_the_status() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    a.store.set_allow_private_outbound(false);
    let create = "mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { success webhook { id } } }";
    for url in ["http://127.0.0.1:9/hook", "http://localhost/hook", "http://169.254.169.254/latest", "http://[::1]/x"] {
        let body = a.gql(create, json!({ "i": { "url": url, "resourceTypes": ["Issue"], "allPublicTeams": true } })).await;
        assert!(body["errors"][0]["message"].as_str().unwrap_or_default().contains("TANGENT_ALLOW_PRIVATE_OUTBOUND"), "{url}: {body}");
    }
    assert_eq!(a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM webhooks", [], |r| r.get::<_, i64>(0))).unwrap(), 0);

    // A receiver that leaks its internals in a 500.
    let got = Received::default();
    let g = got.clone();
    let app = Router::new().route(
        "/hook",
        axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
            let g = g.clone();
            async move {
                g.0.lock().unwrap().push((headers, body.to_vec()));
                (StatusCode::INTERNAL_SERVER_ERROR, "db password is hunter2")
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(axum::serve(listener, app).into_future());
    a.store.set_allow_private_outbound(true);
    let d = a.ok(create, json!({ "i": { "url": url, "resourceTypes": ["Issue"], "allPublicTeams": true } })).await;
    let id = d["webhookCreate"]["webhook"]["id"].as_str().unwrap().to_string();
    // Changing it to a private address is refused too.
    a.store.set_allow_private_outbound(false);
    let body = a.gql("mutation($id: String!) { webhookUpdate(id: $id, input: { url: \"http://10.0.0.5/x\" }) { success } }", json!({ "id": id })).await;
    assert!(body["errors"][0]["message"].as_str().unwrap_or_default().contains("TANGENT_ALLOW_PRIVATE_OUTBOUND"), "{body}");

    // Still private at delivery: nothing is sent, and the failure says why.
    a.create_issue(json!({ "title": "Not delivered" })).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(got.0.lock().unwrap().is_empty(), "nothing reached a private address");
    let d = a.ok("{ webhooks { nodes { failures { httpStatus responseOrError } } } }", json!({})).await;
    let why = d["webhooks"]["nodes"][0]["failures"][0]["responseOrError"].as_str().unwrap_or_default().to_string();
    assert!(why.contains("TANGENT_ALLOW_PRIVATE_OUTBOUND"), "{d}");

    // Allowed: delivered; the 500's body is never kept.
    a.store.set_allow_private_outbound(true);
    a.create_issue(json!({ "title": "Delivered" })).await;
    assert!(!wait_for(&got, 1).await.is_empty());
    tokio::time::sleep(Duration::from_millis(400)).await;
    let d = a.ok("{ webhooks { nodes { failures { httpStatus responseOrError } } } }", json!({})).await;
    let text = d.to_string();
    assert!(!text.contains("hunter2"), "{text}");
    assert!(text.contains("HTTP 500"), "{text}");
}

/// `issueUpdate(input: {teamId})` moves the issue to the other team, as Linear's does ("Moving an
/// issue gives it a new team identifier and maps team-specific values, such as status and labels,
/// to the destination team. Its UUID and previous identifiers are preserved."). A caller who
/// can't reach the destination team is refused.
#[tokio::test]
async fn issue_update_team_id_moves_the_issue_like_linear() {
    let a = app();
    let started: String = a.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'started' ORDER BY position LIMIT 1", [&a.team], |r| r.get(0))).unwrap();
    let issue = a.create_issue(json!({ "title": "Move me", "stateId": started })).await;
    assert_eq!(issue["identifier"], "TNG-1");
    let (des, _) = seed::create_team(&a.store, &a.admin, "DES", "Design", "#222").unwrap();
    let d = a
        .ok(
            "mutation($id: String!, $t: String!) { issueUpdate(id: $id, input: { teamId: $t }) { success issue { id identifier team { key } state { type team { key } } previousIdentifiers } } }",
            json!({ "id": issue["id"], "t": des }),
        )
        .await;
    let moved = &d["issueUpdate"]["issue"];
    assert_eq!(d["issueUpdate"]["success"], true);
    assert_eq!(moved["id"], issue["id"], "the UUID is kept");
    assert_eq!(moved["identifier"], "DES-1");
    assert_eq!(moved["team"]["key"], "DES");
    assert_eq!((moved["state"]["type"].as_str(), moved["state"]["team"]["key"].as_str()), (Some("started"), Some("DES")), "the status maps to DES's");
    assert_eq!(moved["previousIdentifiers"], json!(["TNG-1"]));
    let by_old = a.ok("query($id: String!) { issue(id: $id) { identifier } }", json!({ "id": "TNG-1" })).await;
    assert_eq!(by_old["issue"]["identifier"], "DES-1", "the old identifier still finds it");
    // The same team again changes nothing.
    let same = a.ok("mutation($id: String!, $t: String!) { issueUpdate(id: $id, input: { teamId: $t }) { issue { identifier } } }", json!({ "id": issue["id"], "t": des })).await;
    assert_eq!(same["issueUpdate"]["issue"]["identifier"], "DES-1");
    // A member who isn't in a private destination team can't move an issue into it.
    let sam = a.store.create_user("Sam Lee", Some("sam@example.com"), "#654321").unwrap();
    tangent_server::auth::set_role(&a.store, &sam, "member").unwrap();
    let sam_key = compat::create_personal_key(&a.store, &sam, "test").unwrap();
    let (sec, _) = seed::create_team(&a.store, &a.admin, "SEC", "Security", "#111").unwrap();
    let private: tangent_server::store::Mutation = serde_json::from_value(json!({"entity": "teams", "id": sec, "kind": "update", "data": {"private": true}})).unwrap();
    a.store.mutate(&a.admin, None, &[private]).unwrap();
    let (_, body) = gql_as(&a.router, Some(&sam_key), "mutation($id: String!, $t: String!) { issueUpdate(id: $id, input: { teamId: $t }) { success } }", json!({ "id": issue["id"], "t": sec })).await;
    assert!(body.get("errors").is_some(), "{body}");
    let team: String = a.store.with_conn(|c| c.query_row("SELECT t.key FROM issues i JOIN teams t ON t.id = i.team_id WHERE i.id = ?1", [issue["id"].as_str().unwrap()], |r| r.get(0))).unwrap();
    assert_eq!(team, "DES");
}
