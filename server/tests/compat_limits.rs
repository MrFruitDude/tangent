//! Rate and complexity limits on the Linear-compatible API (API-21): per-person request and
//! complexity budgets and a per-address request budget, reported in response headers.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::compat::limits::Limits;
use tangent_server::compat::{self, Config};
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

const T0: i64 = 1_800_000_000_000;

struct App {
    router: Router,
    store: Arc<Store>,
    keys: Vec<String>,
}

fn app(limits: Limits) -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let a = store.create_user("Ada", Some("ada@example.com"), "#111").unwrap();
    let b = store.create_user("Bo", Some("bo@example.com"), "#222").unwrap();
    seed::create_team(&store, &a, "TNG", "Tangent", "#000").unwrap();
    let keys = vec![compat::create_personal_key(&store, &a, "t").unwrap(), compat::create_personal_key(&store, &b, "t").unwrap()];
    let mut config = Config::new("http://tangent.test");
    config.limits = limits;
    let store = Arc::new(store);
    App { router: router_with(store.clone(), config), store, keys }
}

impl App {
    async fn post(&self, key: Option<&str>, address: &str, query: &str) -> (StatusCode, HeaderMap, Value) {
        let mut req = Request::post("/graphql").header(header::CONTENT_TYPE, "application/json");
        if let Some(k) = key {
            req = req.header(header::AUTHORIZATION, k);
        }
        let mut req = req.body(Body::from(json!({ "query": query }).to_string())).unwrap();
        // The caller connects from `address` (the socket peer).
        req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::new(address.parse().unwrap(), 50_000)));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        (status, headers, serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap())
    }
}

fn h(headers: &HeaderMap, k: &str) -> String {
    headers.get(k).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default()
}

#[tokio::test]
async fn request_budgets_are_per_person_and_reported() {
    let a = app(Limits { requests_per_hour: 3.0, complexity_per_hour: 1000.0, max_complexity: 500.0, ip_requests_per_hour: 1000.0 });
    let q = "{ viewer { id name } }";
    for remaining in ["2", "1", "0"] {
        let (status, headers, body) = a.post(Some(&a.keys[0]), "10.0.0.1", q).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(h(&headers, "x-ratelimit-requests-limit"), "3");
        assert_eq!(h(&headers, "x-ratelimit-requests-remaining"), remaining);
        assert_eq!(h(&headers, "x-ratelimit-complexity-limit"), "1000");
        assert_eq!(h(&headers, "x-complexity"), "2", "one object and two fields, rounded up");
        assert!(h(&headers, "x-ratelimit-requests-reset").parse::<i64>().unwrap() > T0);
    }
    let (status, headers, body) = a.post(Some(&a.keys[0]), "10.0.0.1", q).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["errors"][0]["extensions"]["type"], "ratelimited", "{body}");
    assert_eq!(h(&headers, "retry-after"), "1200", "three an hour: one frees up every 20 minutes");
    assert_eq!(h(&headers, "x-ratelimit-requests-remaining"), "0");

    // Someone else is not affected, and the first person's budget refills over time.
    assert_eq!(a.post(Some(&a.keys[1]), "10.0.0.1", q).await.0, StatusCode::OK);
    a.store.set_now(Some(T0 + 1_200_000));
    assert_eq!(a.post(Some(&a.keys[0]), "10.0.0.1", q).await.0, StatusCode::OK);
}

#[tokio::test]
async fn query_cost_is_capped_per_query_and_per_hour() {
    let a = app(Limits { requests_per_hour: 100.0, complexity_per_hour: 300.0, max_complexity: 200.0, ip_requests_per_hour: 1000.0 });
    // 100 issues with two fields: 1 + 100 × 1.2 = 121.
    let page = "{ issues(first: 100) { nodes { id title } } }";
    let (status, headers, _) = a.post(Some(&a.keys[0]), "10.0.0.2", page).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h(&headers, "x-complexity"), "121");
    assert_eq!(h(&headers, "x-ratelimit-complexity-remaining"), "179");
    assert_eq!(a.post(Some(&a.keys[0]), "10.0.0.2", page).await.0, StatusCode::OK);
    let (status, headers, body) = a.post(Some(&a.keys[0]), "10.0.0.2", page).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(h(&headers, "x-ratelimit-complexity-remaining"), "58");
    assert!(h(&headers, "retry-after").parse::<i64>().unwrap() > 0);

    // One query over the per-query cap is refused whatever the budget.
    let big = "{ issues(first: 250) { nodes { id labels(first: 50) { nodes { name } } } } }";
    let (status, headers, body) = a.post(Some(&a.keys[1]), "10.0.0.2", big).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["extensions"]["type"], "ratelimited");
    assert!(body["errors"][0]["message"].as_str().unwrap().contains("complexity"), "{body}");
    assert!(h(&headers, "x-complexity").parse::<f64>().unwrap() > 200.0);
}

#[tokio::test]
async fn each_address_has_a_budget_even_without_a_key() {
    let a = app(Limits { requests_per_hour: 100.0, complexity_per_hour: 10_000.0, max_complexity: 5_000.0, ip_requests_per_hour: 4.0 });
    for _ in 0..2 {
        assert_eq!(a.post(None, "203.0.113.9", "{ viewer { id } }").await.0, StatusCode::BAD_REQUEST, "no key: an authentication error");
    }
    for _ in 0..2 {
        assert_eq!(a.post(Some(&a.keys[0]), "203.0.113.9", "{ viewer { id } }").await.0, StatusCode::OK);
    }
    let (status, headers, body) = a.post(Some(&a.keys[0]), "203.0.113.9", "{ viewer { id } }").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["errors"][0]["extensions"]["type"], "ratelimited");
    assert_eq!(h(&headers, "retry-after"), "900");
    assert_eq!(a.post(Some(&a.keys[0]), "203.0.113.10", "{ viewer { id } }").await.0, StatusCode::OK, "another address has its own budget");
}

/// Budgets scale by plan (API-21). A self-hosted server has no billing, so its operator defines
/// plans in `TANGENT_API_PLANS` and assigns them to roles, to OAuth apps and to named people.
/// The plan in force shows in `X-RateLimit-Plan` and in `rateLimitStatus`, and each plan keeps
/// its own buckets.
#[tokio::test]
async fn budgets_scale_by_the_callers_plan() {
    use tangent_server::compat::limits::Plans;
    let base = Limits { requests_per_hour: 4.0, complexity_per_hour: 100_000.0, max_complexity: 500.0, ip_requests_per_hour: 10_000.0 };
    let plans = Plans::parse(
        r#"{ "plans": { "light": { "requestsPerHour": 2 }, "integration": { "requestsPerHour": 50, "maxComplexity": 5000 } },
             "roles": { "guest": "light" }, "oauth": "integration", "people": { "BOT@example.com": "integration" } }"#,
        &base,
    )
    .unwrap();
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let ada = store.create_user("Ada", Some("ada@example.com"), "#111").unwrap();
    tangent_server::auth::set_role(&store, &ada, "owner").unwrap();
    let gus = store.create_user("Gus", Some("gus@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&store, &gus, "guest").unwrap();
    let bot = store.create_user("Bot", Some("bot@example.com"), "#333").unwrap();
    tangent_server::auth::set_role(&store, &bot, "member").unwrap();
    let (team, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    store
        .mutate(&ada, None, &[serde_json::from_value(json!({"entity": "team_members", "id": "gm", "kind": "create", "data": {"team_id": team, "user_id": gus}})).unwrap()])
        .unwrap();
    let key = |u: &str| compat::create_personal_key(&store, u, "t").unwrap();
    let (ada_key, gus_key, bot_key) = (key(&ada), key(&gus), key(&bot));
    // An OAuth app Ada authorized.
    let oauth = "tangent_oauth_test_token_for_ada";
    store
        .with_conn(|c| {
            c.execute("INSERT INTO oauth_apps (client_id, secret_hash, name, redirect_uris, owner_id, created_at) VALUES ('app1', 'x', 'Sync tool', '[]', ?1, '2027-01-01')", [&ada])?;
            c.execute(
                "INSERT INTO oauth_tokens (token_hash, kind, grant_id, client_id, user_id, scopes, expires_at, created_at) VALUES (?1, 'access', 'g1', 'app1', ?2, 'read write', NULL, '2027-01-01')",
                [tangent_server::store::hash_token(oauth), ada.clone()],
            )
        })
        .unwrap();
    let mut config = Config::new("http://tangent.test");
    config.limits = base;
    config.plans = plans;
    let store = Arc::new(store);
    let a = App { router: router_with(store.clone(), config), store, keys: vec![] };
    let q = "{ viewer { id } }";

    // Gus, a guest: the light plan.
    for _ in 0..2 {
        let (status, headers, _) = a.post(Some(&gus_key), "10.0.1.1", q).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!((h(&headers, "x-ratelimit-plan"), h(&headers, "x-ratelimit-requests-limit")), ("light".into(), "2".into()));
    }
    assert_eq!(a.post(Some(&gus_key), "10.0.1.1", q).await.0, StatusCode::TOO_MANY_REQUESTS, "the light plan allows two an hour");
    // Ada with her key: the defaults. Through her OAuth app: the integration plan, with its own
    // budget and a higher per-query cap.
    let (status, headers, _) = a.post(Some(&ada_key), "10.0.1.1", q).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((h(&headers, "x-ratelimit-plan"), h(&headers, "x-ratelimit-requests-limit")), ("default".into(), "4".into()));
    let bearer = format!("Bearer {oauth}");
    let (status, headers, _) = a.post(Some(&bearer), "10.0.1.1", q).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((h(&headers, "x-ratelimit-plan"), h(&headers, "x-ratelimit-requests-limit")), ("integration".into(), "50".into()));
    assert_eq!(h(&headers, "x-ratelimit-requests-remaining"), "49", "the OAuth app does not spend Ada's key budget");
    let bigger = "{ issues(first: 250) { nodes { id title state { id name } } } }";
    assert_eq!(a.post(Some(&ada_key), "10.0.1.1", bigger).await.0, StatusCode::BAD_REQUEST, "over the default per-query cap");
    assert_eq!(a.post(Some(&bearer), "10.0.1.1", bigger).await.0, StatusCode::OK, "within the integration plan's cap");
    // The bot account, named by email (case-insensitively): the integration plan.
    let (_, headers, _) = a.post(Some(&bot_key), "10.0.1.1", q).await;
    assert_eq!(h(&headers, "x-ratelimit-plan"), "integration");

    // rateLimitStatus reports the same, in Linear's shape.
    let (status, headers, body) = a.post(Some(&bot_key), "10.0.1.1", "{ rateLimitStatus { identifier kind limits { type allowedAmount remainingAmount requestedAmount period reset } } }").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let s = &body["data"]["rateLimitStatus"];
    assert_eq!(s["kind"], "integration");
    assert_eq!(s["identifier"], json!(bot));
    let limits = s["limits"].as_array().unwrap();
    assert_eq!(limits[0]["type"], "requestLimit");
    assert_eq!(limits[0]["allowedAmount"], 50.0);
    assert_eq!(limits[0]["remainingAmount"], 48.0, "this request is counted");
    assert_eq!(limits[0]["period"], 3_600_000.0);
    assert_eq!(limits[1]["type"], "complexityLimit");
    assert_eq!(limits[1]["requestedAmount"].as_f64().unwrap().to_string(), h(&headers, "x-complexity"));
}

#[test]
fn plan_settings_are_checked() {
    use tangent_server::compat::limits::Plans;
    let base = Limits::default();
    for (bad, why) in [
        (r#"{ "roles": { "guest": "nope" } }"#, "undefined plan"),
        (r#"{ "plans": { "x": {} }, "roles": { "intern": "x" } }"#, "roles are"),
        (r#"{ "plans": { "default": {} } }"#, "reserved"),
        (r#"{ "plans": { "x": { "requestsPerHour": 0 } } }"#, "positive"),
        (r#"{ "plans": { "x": { "requestsPerDay": 5 } } }"#, "unknown budget"),
        (r#"{ "plan": {} }"#, "unknown key"),
        ("not json", "not JSON"),
    ] {
        let err = Plans::parse(bad, &base).unwrap_err();
        assert!(err.contains(why), "{bad}: {err}");
    }
    let p = Plans::parse(r#"{ "plans": { "x": { "maxComplexity": 10 } }, "oauth": "x" }"#, &base).unwrap();
    let (name, l) = p.choose(&base, None, Some("member"), true);
    assert_eq!((name, l.max_complexity, l.requests_per_hour), ("x", 10.0, base.requests_per_hour), "missing budgets are the defaults");
    assert_eq!(p.choose(&base, None, Some("member"), false).0, "default");
}
