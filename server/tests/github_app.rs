//! The outbound GitHub App client (`github_app.rs`): hosts (github.com, ghe.com, GitHub
//! Enterprise Server), the app JWT and installation tokens, more organizations, code access,
//! linkbacks, closing PRs of cancelled issues, autolinks, and the person a pull request's
//! GitHub account belongs to. Every outbound call goes to a local mock of GitHub's REST API,
//! which checks the JWT's RS256 signature and records each request so the tests can assert the
//! exact calls.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::compat::Config;
use tangent_server::github::sign;
use tangent_server::store::Mutation;
use tangent_server::{Store, github_app, router_with, seed};
use tower::ServiceExt;

const APP_ID: &str = "424242";

#[derive(Clone, Debug)]
struct Call {
    method: String,
    path: String,
    query: String,
    auth: String,
    accept: String,
    api_version: String,
    body: Value,
}

type Calls = Arc<Mutex<Vec<Call>>>;

/// A throwaway RSA key for the app, made once per test run with `openssl` (no key is kept in
/// the repository). PKCS#1 when the local openssl can, else PKCS#8; the client reads both.
fn key_pem() -> String {
    static KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        for args in [&["genrsa", "-traditional", "2048"][..], &["genrsa", "2048"][..]] {
            if let Ok(out) = std::process::Command::new("openssl").args(args).stderr(std::process::Stdio::null()).output()
                && out.status.success()
            {
                return String::from_utf8(out.stdout).unwrap();
            }
        }
        panic!("these tests need openssl to make a test key")
    })
    .clone()
}

/// The public half of the test key, as ring wants it to verify an RS256 signature.
fn public_der() -> Vec<u8> {
    let pem = key_pem();
    let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
    let pair = if pem.contains("BEGIN PRIVATE KEY") { ring::signature::RsaKeyPair::from_pkcs8(&der) } else { ring::signature::RsaKeyPair::from_der(&der) };
    pair.unwrap().public().as_ref().to_vec()
}

/// A stand-in for GitHub's REST API (also under `/api/v3`, as on GitHub Enterprise Server).
async fn mock_github() -> (String, Calls) {
    let calls: Calls = Arc::new(Mutex::new(vec![]));
    let seen = calls.clone();
    let der = public_der();
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: String| {
        let seen = seen.clone();
        let der = der.clone();
        async move {
            let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let path = uri.path().strip_prefix("/api/v3").unwrap_or(uri.path()).to_string();
            let call = Call {
                method: method.to_string(),
                path: uri.path().to_string(),
                query: uri.query().unwrap_or_default().to_string(),
                auth: h("authorization"),
                accept: h("accept"),
                api_version: h("x-github-api-version"),
                body: serde_json::from_str(&body).unwrap_or(Value::Null),
            };
            seen.lock().unwrap().push(call.clone());
            let json_reply = |s: StatusCode, v: Value| (s, [("content-type", "application/json")], v.to_string());
            let text_reply = |s: StatusCode, t: &str| (s, [("content-type", "text/plain")], t.to_string());
            if path == "/app/installations" && call.auth.starts_with("Bearer ey") {
                return json_reply(StatusCode::OK, json!([{"id":9542,"app_id":424242,"account":{"type":"Organization","login":"test-org"},"repository_selection":"selected"}]));
            }
            if path == "/installation/repositories" && call.auth == "Bearer ghs_inst_9542" {
                return json_reply(StatusCode::OK, json!({"total_count":1,"repositories":[{"id":333,"full_name":"test-org/selected","private":true}]}));
            }
            if let Some(rest) = path.strip_prefix("/app/installations/") {
                // POST /app/installations/{id}/access_tokens with an RS256 app JWT.
                let id = rest.trim_end_matches("/access_tokens");
                let jwt = call.auth.strip_prefix("Bearer ").unwrap_or_default().to_string();
                let parts: Vec<&str> = jwt.split('.').collect();
                if parts.len() != 3 {
                    return json_reply(StatusCode::UNAUTHORIZED, json!({"message": "not a JWT"}));
                }
                let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
                let header: Value = serde_json::from_slice(&b64.decode(parts[0]).unwrap()).unwrap();
                let claims: Value = serde_json::from_slice(&b64.decode(parts[1]).unwrap()).unwrap();
                let sig = b64.decode(parts[2]).unwrap();
                let key = ring::signature::UnparsedPublicKey::new(&ring::signature::RSA_PKCS1_2048_8192_SHA256, &der);
                let signed = format!("{}.{}", parts[0], parts[1]);
                let ok = header["alg"] == "RS256"
                    && claims["iss"] == APP_ID
                    && key.verify(signed.as_bytes(), &sig).is_ok()
                    && claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap() <= 600;
                if method != Method::POST || !ok {
                    return json_reply(StatusCode::UNAUTHORIZED, json!({"message": "A JSON web token could not be decoded"}));
                }
                return json_reply(StatusCode::CREATED, json!({"token": format!("ghs_inst_{id}"), "expires_at": "2099-01-01T00:00:00Z"}));
            }
            if !call.auth.starts_with("Bearer ghs_inst_") {
                return json_reply(StatusCode::UNAUTHORIZED, json!({"message": "Bad credentials"}));
            }
            if path.ends_with("/autolinks") {
                return if method == Method::GET {
                    json_reply(StatusCode::OK, json!([{"id": 1, "key_prefix": "OLD-", "url_template": "https://elsewhere.example/OLD-<num>", "is_alphanumeric": false}]))
                } else {
                    json_reply(StatusCode::CREATED, json!({"id": 2, "key_prefix": call.body["key_prefix"], "url_template": call.body["url_template"]}))
                };
            }
            if path.contains("/contents/") {
                return text_reply(StatusCode::OK, "fn main() {}\n");
            }
            if path.contains("/pulls/") && method == Method::GET {
                return text_reply(StatusCode::OK, "diff --git a/src/sync.rs b/src/sync.rs\n+resume after sleep\n");
            }
            if path.contains("/pulls/") && method == Method::PATCH {
                return json_reply(StatusCode::OK, json!({"state": "closed"}));
            }
            // Pull request #66's first comments fail (GitHub has a bad moment, through the client's own
            // quick retry); later ones work.
            if path.ends_with("/issues/66/comments") && method == Method::POST && seen.lock().unwrap().iter().filter(|c| c.method == "POST" && c.path == call.path).count() <= 2 {
                return json_reply(StatusCode::BAD_GATEWAY, json!({"message": "Server Error"}));
            }
            if path.ends_with("/comments") && method == Method::POST {
                return json_reply(StatusCode::CREATED, json!({"id": 777, "html_url": "https://github.example/comment/777"}));
            }
            json_reply(StatusCode::NOT_FOUND, json!({"message": "Not Found"}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), calls)
}

struct App {
    router: Router,
    store: Arc<Store>,
    admin: String,
    maya: String,
    team: String,
    states: Vec<(String, String)>,
    token: String,
    maya_token: String,
    api: String,
    calls: Calls,
    secret: String,
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Team TNG with TNG-1 … TNG-4, a private team SEC with SEC-1, Maya (a member) whose GitHub
/// account `maya` (id 5001) is connected, and the mock GitHub API.
async fn app() -> App {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let maya = store.create_user("Maya Member", Some("maya@example.com"), "#654321").unwrap();
    tangent_server::auth::set_role(&store, &maya, "member").unwrap();
    let token = store.create_token(&admin, "test").unwrap();
    let maya_token = store.create_token(&maya, "test").unwrap();
    let (team, states) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    store.mutate(&admin, None, &[m("team_members", "tm-maya", "create", json!({"team_id": team, "user_id": maya}))]).unwrap();
    for n in 1..=4 {
        store.mutate(&admin, None, &[m("issues", &format!("i{n}"), "create", json!({"team_id": team, "title": format!("Issue {n}"), "description": format!("Details of issue {n}.")}))]).unwrap();
    }
    let (sec, _) = seed::create_team(&store, &admin, "SEC", "Security", "#f00").unwrap();
    store.mutate(&admin, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    store.mutate(&admin, None, &[m("issues", "s1", "create", json!({"team_id": sec, "title": "Rotate the signing key", "description": "Secret plan."}))]).unwrap();
    store.with_conn(|c| c.execute("INSERT INTO user_identities (id, user_id, provider, external_id, login, created_at) VALUES ('ident-1', ?1, 'github', '5001', 'maya', '2026-12-01T00:00:00.000Z')", [&maya])).unwrap();
    // The mock API is on loopback: these tests run as an operator who allows that.
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (api, calls) = mock_github().await;
    let mut config = Config::new("http://tangent.test");
    // The server-wide secret (TANGENT_GITHUB_WEBHOOK_SECRET) still works for github.com.
    config.github_webhook_secret = Some("whsec-github-com".into());
    let router = router_with(store.clone(), config);
    github_app::start(&store);
    App { router, store, admin, maya, team, states, token, maya_token, api, calls, secret: "whsec-github-com".into() }
}

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/github/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

fn pr(action: &str, number: i64, title: &str, body: &str, branch: &str, updated: &str) -> Value {
    let mut p = fixture("pull_request_opened");
    p["action"] = json!(action);
    p["number"] = json!(number);
    let pr = &mut p["pull_request"];
    pr["id"] = json!(990000 + number);
    pr["number"] = json!(number);
    pr["html_url"] = json!(format!("https://github.com/tangent-dev/tangent/pull/{number}"));
    pr["title"] = json!(title);
    pr["body"] = json!(body);
    pr["head"]["ref"] = json!(branch);
    pr["updated_at"] = json!(updated);
    p
}

impl App {
    async fn http(&self, method: &str, path: &str, body: Option<Value>, token: Option<&str>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", token.unwrap_or(&self.token)))
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.http(method, path, Some(body), None).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    /// Register the github.com app (pointed at the mock) with its webhook secret.
    async fn github_com(&self) -> Value {
        self.ok(
            "PUT",
            "/api/github/hosts",
            json!({"kind": "github", "app_id": APP_ID, "app_slug": "tangent-app", "private_key": key_pem(), "webhook_secret": self.secret, "client_id": "Iv1.client", "client_secret": "oauth-secret", "api_url": self.api}),
        )
        .await
    }

    async fn deliver_with(&self, secret: &str, event: &str, payload: &Value, extra: &[(&str, &str)]) -> (StatusCode, Value) {
        let body = serde_json::to_vec(payload).unwrap();
        let mut req = Request::post("/api/github/webhook").header("content-type", "application/json").header("x-github-event", event).header("x-hub-signature-256", sign(secret, &body));
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn deliver(&self, event: &str, payload: &Value) -> Value {
        let (s, v) = self.deliver_with(&self.secret, event, payload, &[]).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }

    fn issue(&self, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::ISSUES, id).unwrap().unwrap())
    }

    fn state(&self, name: &str) -> String {
        self.states.iter().find(|(n, _)| n == name).unwrap().1.clone()
    }

    fn state_name(&self, issue: &str) -> String {
        let sid = self.issue(issue)["state_id"].as_str().unwrap().to_string();
        self.states.iter().find(|(_, id)| *id == sid).map(|s| s.0.clone()).unwrap_or(sid)
    }

    fn calls(&self, method: &str, contains: &str) -> Vec<Call> {
        self.calls.lock().unwrap().iter().filter(|c| c.method == method && c.path.contains(contains)).cloned().collect()
    }

    fn clear_calls(&self) {
        self.calls.lock().unwrap().clear();
    }

    async fn dispatch(&self) -> usize {
        github_app::dispatch_pending(&self.store, "http://tangent.test").await
    }
}

/// GIT-04 / GIT-05: one app per host. github.com, an org on a ghe.com domain and a GitHub
/// Enterprise Server each get their own credentials, webhook secret and API base URL. Only
/// admins configure them, and the private key, webhook secret and OAuth secret never come back.
#[tokio::test]
async fn git04_git05_hosts_have_their_own_app_and_api_base() {
    let a = app().await;
    let (s, _) = a.http("PUT", "/api/github/hosts", Some(json!({"kind": "github", "app_id": APP_ID, "private_key": key_pem(), "webhook_secret": "x"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "members cannot configure GitHub apps");
    let com = a.github_com().await;
    assert_eq!(com["domain"], "github.com");
    assert_eq!(com["kind"], "github");
    assert_eq!(com["web_url"], "https://github.com");
    let ghe = a.ok("PUT", "/api/github/hosts", json!({"kind": "ghe_cloud", "domain": "acme.ghe.com", "app_id": "77", "app_slug": "tangent-acme", "private_key": key_pem(), "webhook_secret": "whsec-ghe"})).await;
    assert_eq!(ghe["api_url"], "https://api.acme.ghe.com");
    assert_eq!(ghe["web_url"], "https://acme.ghe.com");
    assert_eq!(ghe["add_org_url"], "https://acme.ghe.com/apps/tangent-acme/installations/new");
    let ghes = a.ok("PUT", "/api/github/hosts", json!({"kind": "ghes", "domain": "git.example.com", "app_id": "5", "app_slug": "tangent", "private_key": key_pem(), "webhook_secret": "whsec-ghes"})).await;
    assert_eq!(ghes["api_url"], "https://git.example.com/api/v3");
    assert_eq!(ghes["add_org_url"], "https://git.example.com/github-apps/tangent/installations/new");
    // Bad input is refused.
    for (body, why) in [
        (json!({"kind": "ghe_cloud", "domain": "acme.example.com", "app_id": "1", "private_key": key_pem(), "webhook_secret": "s"}), "ghe.com"),
        (json!({"kind": "ghes", "app_id": "1", "private_key": key_pem(), "webhook_secret": "s"}), "domain"),
        (json!({"kind": "github", "app_id": "1", "private_key": "not a key", "webhook_secret": "s"}), "private key"),
        (json!({"kind": "gitlab", "app_id": "1", "private_key": key_pem(), "webhook_secret": "s"}), "kind"),
    ] {
        let (s, v) = a.http("PUT", "/api/github/hosts", Some(body), None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(why), "{why}: {v}");
    }
    let (s, listing) = a.http("GET", "/api/github/app", None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::OK);
    let text = listing.to_string();
    for secret in ["BEGIN RSA PRIVATE KEY", "whsec-ghe", "whsec-ghes", "oauth-secret", "whsec-github-com"] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
    assert_eq!(listing["hosts"].as_array().unwrap().len(), 3);
    assert_eq!(listing["editable"], false);
    let ghes_row = listing["hosts"].as_array().unwrap().iter().find(|h| h["kind"] == "ghes").unwrap().clone();
    assert_eq!(ghes_row["features"], json!(["pull_requests", "status_rules"]), "GHES: webhook linking and status rules only");
    assert!(ghes_row["webhook_url"].as_str().unwrap().ends_with("/api/github/webhook"));
    // ghe.com and GHES deliveries are verified with their own secrets, and their installations
    // are recorded under their host.
    let mut inst = fixture("installation_created");
    inst["installation"]["id"] = json!(9100);
    inst["installation"]["account"]["login"] = json!("acme");
    let (s, v) = a.deliver_with("whsec-ghe", "installation", &inst, &[]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, _) = a.deliver_with("not-a-secret", "installation", &inst, &[]).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let host: String = a.store.with_conn(|c| c.query_row("SELECT host FROM github_installations WHERE installation_id = 9100", [], |r| r.get(0))).unwrap();
    assert_eq!(host, "acme.ghe.com");
    // Removing a host works for admins only.
    let id = ghe["id"].as_str().unwrap();
    let (s, _) = a.http("DELETE", &format!("/api/github/hosts/{id}"), None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = a.http("DELETE", &format!("/api/github/hosts/{id}"), None, None).await;
    assert_eq!(s, StatusCode::OK);
    let (_, listing) = a.http("GET", "/api/github/app", None, None).await;
    assert_eq!(listing["hosts"].as_array().unwrap().len(), 2);
    assert_eq!(listing["editable"], true);
}

/// The client signs an RS256 app JWT, trades it for an installation token at the host's API
/// base (GHES under `/api/v3`), sends GitHub's headers, and reuses the token until it expires.
#[tokio::test]
async fn app_jwt_mints_installation_tokens_at_the_configured_base() {
    let a = app().await;
    a.github_com().await;
    let host = github_app::host_by_domain(&a.store, "github.com").unwrap().unwrap();
    assert_eq!(host.api_url, a.api);
    let t1 = github_app::installation_token(&a.store, &host, 4100).await.unwrap();
    let t2 = github_app::installation_token(&a.store, &host, 4100).await.unwrap();
    assert_eq!(t1, "ghs_inst_4100");
    assert_eq!(t1, t2);
    let minted = a.calls("POST", "/access_tokens");
    assert_eq!(minted.len(), 1, "the token is cached: {minted:?}");
    assert_eq!(minted[0].path, "/app/installations/4100/access_tokens");
    assert_eq!(minted[0].accept, "application/vnd.github+json");
    assert_eq!(minted[0].api_version, "2022-11-28");
    // GHES: the same calls under /api/v3.
    a.ok(
        "PUT",
        "/api/github/hosts",
        json!({"kind": "ghes", "domain": "git.example.com", "app_id": APP_ID, "app_slug": "tangent", "private_key": key_pem(), "webhook_secret": "whsec-ghes", "api_url": format!("{}/api/v3", a.api)}),
    )
    .await;
    let ghes = github_app::host_by_domain(&a.store, "git.example.com").unwrap().unwrap();
    assert_eq!(github_app::installation_token(&a.store, &ghes, 55).await.unwrap(), "ghs_inst_55");
    assert_eq!(a.calls("POST", "/access_tokens").last().unwrap().path, "/api/v3/app/installations/55/access_tokens");
    // A wrong key is refused by GitHub and reported.
    let mut bad = ghes.clone();
    bad.app_id = "999".into();
    let e = github_app::installation_token(&a.store, &bad, 56).await.unwrap_err();
    assert!(e.contains("401"), "{e}");
}

/// GIT-33: once a PR or a commit links an issue, Tangent comments on it with the issue's
/// identifier, title and description; once per link. Private teams' issues get a comment
/// without title or description only when that is switched on. Linkbacks can be turned off.
#[tokio::test]
async fn git33_linkbacks_comment_on_prs_and_commits() {
    let a = app().await;
    a.github_com().await;
    a.deliver("installation", &fixture("installation_created")).await;
    let settings = a.ok("GET", "/api/github/settings", json!({})).await;
    assert_eq!(settings["linkbacks"], true, "on by default");
    assert_eq!(settings["linkbacks_private"], false);

    a.deliver("pull_request", &pr("opened", 21, "Fixes TNG-1: resume sync", "Also fixes SEC-1", "maya/tng-1-resume", "2026-12-09T10:00:00Z")).await;
    a.dispatch().await;
    let posted = a.calls("POST", "/issues/21/comments");
    assert_eq!(posted.len(), 1, "one linkback for TNG-1, none for private SEC-1: {posted:?}");
    let body = posted[0].body["body"].as_str().unwrap();
    assert!(body.contains("[TNG-1 Issue 1](http://tangent.test/issue/TNG-1)"), "{body}");
    assert!(body.contains("Details of issue 1."), "{body}");
    assert_eq!(posted[0].path, "/repos/tangent-dev/tangent/issues/21/comments");
    assert_eq!(posted[0].auth, "Bearer ghs_inst_4100");
    // A redelivery or a later event does not comment again.
    a.deliver("pull_request", &pr("edited", 21, "Fixes TNG-1: resume sync", "Also fixes SEC-1", "maya/tng-1-resume", "2026-12-09T10:05:00Z")).await;
    a.dispatch().await;
    assert_eq!(a.calls("POST", "/issues/21/comments").len(), 1);

    // Private teams: switched on, the comment names the issue without its title.
    a.ok("PUT", "/api/github/settings", json!({"linkbacks_private": true})).await;
    a.deliver("pull_request", &pr("opened", 22, "Rotate keys", "Fixes SEC-1", "maya/rotate", "2026-12-09T11:00:00Z")).await;
    a.dispatch().await;
    let posted = a.calls("POST", "/issues/22/comments");
    assert_eq!(posted.len(), 1);
    let body = posted[0].body["body"].as_str().unwrap();
    assert!(body.contains("[SEC-1](http://tangent.test/issue/SEC-1)"), "{body}");
    assert!(!body.contains("Rotate the signing key") && !body.contains("Secret plan"), "no title or description: {body}");

    // Commits get a commit comment.
    a.deliver("push", &fixture("push")).await;
    a.dispatch().await;
    let commits = a.calls("POST", "/commits/");
    assert!(!commits.is_empty(), "commit linkbacks");
    assert!(commits[0].path.starts_with("/repos/tangent-dev/tangent/commits/") && commits[0].path.ends_with("/comments"), "{:?}", commits[0]);

    // Off: no more comments.
    a.ok("PUT", "/api/github/settings", json!({"linkbacks": false})).await;
    a.deliver("pull_request", &pr("opened", 23, "Fixes TNG-3", "", "maya/x", "2026-12-09T12:00:00Z")).await;
    a.dispatch().await;
    assert!(a.calls("POST", "/issues/23/comments").is_empty());
    let (s, _) = a.http("PUT", "/api/github/settings", Some(json!({"linkbacks": true})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "admins only");
}

/// GIT-27: cancelling an issue (or marking it a duplicate) closes its open PRs linked as
/// closing or contributing, unless they serve another open issue. References, merged PRs,
/// completing an issue and the system's own cancellations close nothing.
#[tokio::test]
async fn git27_cancelling_closes_open_linked_prs() {
    let a = app().await;
    a.github_com().await;
    a.ok("PUT", "/api/github/settings", json!({"linkbacks": false})).await;
    a.deliver("installation", &fixture("installation_created")).await;
    a.deliver("pull_request", &pr("opened", 31, "Fixes TNG-1", "", "x/one", "2026-12-09T10:00:00Z")).await; // only TNG-1
    a.deliver("pull_request", &pr("opened", 32, "Part of TNG-1 and fixes TNG-2", "", "x/two", "2026-12-09T10:00:00Z")).await; // TNG-2 open too
    a.deliver("pull_request", &pr("opened", 33, "Some work", "Relates to TNG-1", "x/three", "2026-12-09T10:00:00Z")).await; // reference only
    a.dispatch().await;
    a.clear_calls();
    // Maya cancels TNG-1 from the app.
    a.store.mutate(&a.maya, None, &[m("issues", "i1", "update", json!({"state_id": a.state("Canceled")}))]).unwrap();
    a.dispatch().await;
    let closed = a.calls("PATCH", "/pulls/");
    assert_eq!(closed.len(), 1, "only #31 closes: {closed:?}");
    assert_eq!(closed[0].path, "/repos/tangent-dev/tangent/pulls/31");
    assert_eq!(closed[0].body, json!({"state": "closed"}));
    // Completing closes nothing.
    a.clear_calls();
    a.deliver("pull_request", &pr("opened", 34, "Fixes TNG-3", "", "x/four", "2026-12-09T10:00:00Z")).await;
    a.store.mutate(&a.maya, None, &[m("issues", "i3", "update", json!({"state_id": a.state("Done")}))]).unwrap();
    a.dispatch().await;
    assert!(a.calls("PATCH", "/pulls/").is_empty());
    // Marking TNG-2 a duplicate of TNG-4 (a relation, which moves it to Duplicate) closes #32,
    // whose other issue (TNG-1) is canceled now.
    a.store.mutate(&a.maya, None, &[m("issue_relations", "rel-1", "create", json!({"issue_id": "i2", "related_issue_id": "i4", "type": "duplicate"}))]).unwrap();
    assert_eq!(a.state_name("i2"), "Duplicate");
    a.dispatch().await;
    let closed = a.calls("PATCH", "/pulls/");
    assert_eq!(closed.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), ["/repos/tangent-dev/tangent/pulls/32"]);
    // A cancellation made by the system (no person) closes nothing.
    a.clear_calls();
    a.deliver("pull_request", &pr("opened", 35, "Fixes TNG-4", "", "x/five", "2026-12-09T10:00:00Z")).await;
    a.store.mutate_connector(tangent_server::github::GITHUB_USER_ID, "github", &[m("issues", "i4", "update", json!({"state_id": a.state("Canceled")}))]).unwrap();
    a.dispatch().await;
    assert!(a.calls("PATCH", "/pulls/").is_empty(), "automated cancellations leave PRs open");
}

/// GIT-03: a second organization's PRs link and move issues, but commit linking stays with
/// one organization (the first, until an admin picks another).
#[tokio::test]
async fn git03_more_orgs_link_prs_but_commits_follow_one_org() {
    let a = app().await;
    a.github_com().await;
    a.ok("PUT", "/api/github/settings", json!({"linkbacks": false})).await;
    a.deliver("installation", &fixture("installation_created")).await;
    let mut second = fixture("installation_created");
    second["installation"]["id"] = json!(4200);
    second["installation"]["account"]["login"] = json!("other-org");
    second["repositories"] = json!([{"id": 902, "name": "api", "full_name": "other-org/api", "private": true}]);
    a.deliver("installation", &second).await;
    let listing = a.ok("GET", "/api/github/app", json!({})).await;
    let installs = listing["installations"].as_array().unwrap();
    assert_eq!(installs.len(), 2);
    let commit_orgs: Vec<&str> = installs.iter().filter(|i| i["commit_linking"] == true).map(|i| i["account_login"].as_str().unwrap()).collect();
    assert_eq!(commit_orgs, ["tangent-dev"]);
    assert!(listing["hosts"][0]["add_org_url"].as_str().unwrap().ends_with("/apps/tangent-app/installations/new"));
    // A PR in the second org links TNG-2.
    let mut p = pr("opened", 41, "Fixes TNG-2", "", "x/y", "2026-12-09T10:00:00Z");
    p["installation"]["id"] = json!(4200);
    p["repository"]["full_name"] = json!("other-org/api");
    p["pull_request"]["html_url"] = json!("https://github.com/other-org/api/pull/41");
    let out = a.deliver("pull_request", &p).await;
    assert_eq!(out["linked"][0]["issue"], "TNG-2", "{out}");
    // Its commits do not link; the first org's do.
    let mut push = fixture("push");
    push["installation"]["id"] = json!(4200);
    push["repository"]["full_name"] = json!("other-org/api");
    let out = a.deliver("push", &push).await;
    assert!(out["ignored"].as_str().unwrap_or_default().contains("one organization"), "{out}");
    let out = a.deliver("push", &fixture("push")).await;
    assert!(!out["linked"].as_array().unwrap().is_empty(), "{out}");
    // The admin moves commit linking to the second org.
    a.ok("PUT", "/api/github/settings", json!({"commit_installation": 4200})).await;
    let out = a.deliver("push", &push).await;
    assert!(out["ignored"].is_null(), "{out}");
    let (s, v) = a.http("PUT", "/api/github/settings", Some(json!({"commit_installation": 12345})), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
}

/// GIT-05: a GitHub Enterprise Server app links PRs and runs status rules from its own signed
/// webhooks, but commits are not linked and nothing is posted back.
#[tokio::test]
async fn git05_enterprise_server_links_prs_only() {
    let a = app().await;
    a.ok(
        "PUT",
        "/api/github/hosts",
        json!({"kind": "ghes", "domain": "git.example.com", "app_id": APP_ID, "app_slug": "tangent", "private_key": key_pem(), "webhook_secret": "whsec-ghes", "api_url": format!("{}/api/v3", a.api)}),
    )
    .await;
    let team = a.team.clone();
    a.store.mutate(&a.admin, None, &[m("teams", &team, "update", json!({"github_pr_states": {"open": a.state("In Progress")}}))]).unwrap();
    let ent = [("x-github-enterprise-host", "git.example.com")];
    let mut inst = fixture("installation_created");
    inst["installation"]["id"] = json!(7);
    let (s, v) = a.deliver_with("whsec-ghes", "installation", &inst, &ent).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let mut p = pr("opened", 51, "Fixes TNG-1", "", "maya/tng-1", "2026-12-09T10:00:00Z");
    p["installation"]["id"] = json!(7);
    p["pull_request"]["html_url"] = json!("https://git.example.com/tangent-dev/tangent/pull/51");
    let (s, out) = a.deliver_with("whsec-ghes", "pull_request", &p, &ent).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["linked"][0]["issue"], "TNG-1");
    assert_eq!(a.state_name("i1"), "In Progress", "status rules apply");
    let mut push = fixture("push");
    push["installation"]["id"] = json!(7);
    let (_, out) = a.deliver_with("whsec-ghes", "push", &push, &ent).await;
    assert!(out["ignored"].as_str().unwrap().contains("Enterprise Server"), "{out}");
    a.dispatch().await;
    assert!(a.calls("POST", "/comments").is_empty(), "no linkbacks on GHES");
    assert!(a.calls("POST", "/access_tokens").is_empty(), "no outbound calls at all");
}

/// GIT-02: diffs and file contents are read only from repositories an admin opted in.
#[tokio::test]
async fn git02_code_access_is_opt_in_per_repository() {
    let a = app().await;
    a.github_com().await;
    a.deliver("installation", &fixture("installation_created")).await;
    let (s, v) = a.http("GET", "/api/github/code/diff?repo=tangent-dev/tangent&number=21", None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("Code access"), "{v}");
    assert!(a.calls("GET", "/pulls/").is_empty());
    let (s, _) = a.http("PUT", "/api/github/code-access", Some(json!({"repo": "tangent-dev/tangent", "enabled": true})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "admins only");
    let (s, v) = a.http("PUT", "/api/github/code-access", Some(json!({"repo": "nobody/else", "enabled": true})), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "only installed repositories: {v}");
    a.ok("PUT", "/api/github/code-access", json!({"repo": "tangent-dev/tangent", "enabled": true})).await;
    let listing = a.ok("GET", "/api/github/app", json!({})).await;
    assert_eq!(listing["installations"][0]["repositories"][0], json!({"full_name": "tangent-dev/tangent", "private": false, "code_access": true}));
    let (s, v) = a.http("GET", "/api/github/code/diff?repo=tangent-dev/tangent&number=21", None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["diff"].as_str().unwrap().contains("resume after sleep"));
    let call = a.calls("GET", "/pulls/21").pop().unwrap();
    assert_eq!(call.path, "/repos/tangent-dev/tangent/pulls/21");
    assert_eq!(call.accept, "application/vnd.github.diff");
    let (s, v) = a.http("GET", "/api/github/code/file?repo=tangent-dev/tangent&path=src/main.rs&ref=main", None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["content"], "fn main() {}\n");
    let call = a.calls("GET", "/contents/").pop().unwrap();
    assert_eq!(call.path, "/repos/tangent-dev/tangent/contents/src/main.rs");
    assert_eq!(call.query, "ref=main");
    assert_eq!(call.accept, "application/vnd.github.raw+json");
    let (s, _) = a.http("GET", "/api/github/code/file?repo=tangent-dev/tangent&path=../../etc&ref=main", None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "no path tricks");
    a.ok("PUT", "/api/github/code-access", json!({"repo": "tangent-dev/tangent", "enabled": false})).await;
    let (s, _) = a.http("GET", "/api/github/code/diff?repo=tangent-dev/tangent&number=21", None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

/// GIT-34: autolink guidance per team prefix, and an admin can create the rules on a repository
/// through the API (only the ones missing).
#[tokio::test]
async fn git34_autolinks_per_team_prefix() {
    let a = app().await;
    a.github_com().await;
    a.deliver("installation", &fixture("installation_created")).await;
    let listing = a.ok("GET", "/api/github/app", json!({})).await;
    let guide = listing["autolinks"].as_array().unwrap();
    assert!(guide.contains(&json!({"key_prefix": "TNG-", "url_template": "http://tangent.test/issue/TNG-<num>"})), "{listing}");
    assert!(guide.contains(&json!({"key_prefix": "SEC-", "url_template": "http://tangent.test/issue/SEC-<num>"})));
    let (s, _) = a.http("POST", "/api/github/autolinks", Some(json!({"repo": "tangent-dev/tangent"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let out = a.ok("POST", "/api/github/autolinks", json!({"repo": "tangent-dev/tangent"})).await;
    assert_eq!(out["created"], json!(["SEC-", "TNG-"]), "{out}");
    let posts = a.calls("POST", "/autolinks");
    assert_eq!(posts.len(), 2);
    assert_eq!(posts.iter().find(|c| c.body["key_prefix"] == "TNG-").unwrap().body, json!({"key_prefix": "TNG-", "url_template": "http://tangent.test/issue/TNG-<num>", "is_alphanumeric": false}));
    assert_eq!(a.calls("GET", "/autolinks")[0].path, "/repos/tangent-dev/tangent/autolinks");
}

/// GIT-13 / GIT-06: linking an unassigned issue makes the PR author (whose GitHub account is
/// connected) its assignee; an assigned issue keeps its assignee; an unknown author assigns
/// nobody.
#[tokio::test]
async fn git13_linking_an_unassigned_issue_assigns_the_author() {
    let a = app().await;
    a.store.mutate(&a.admin, None, &[m("issues", "i2", "update", json!({"assignee_id": a.admin}))]).unwrap();
    let out = a.deliver("pull_request", &pr("opened", 61, "Fixes TNG-1 and TNG-2", "", "maya/x", "2026-12-09T10:00:00Z")).await;
    assert_eq!(out["author_id"], json!(a.maya), "{out}");
    assert_eq!(a.issue("i1")["assignee_id"], json!(a.maya));
    assert_eq!(a.issue("i2")["assignee_id"], json!(a.admin), "an assignee stays");
    let mut stranger = pr("opened", 62, "Fixes TNG-3", "", "x/y", "2026-12-09T10:00:00Z");
    stranger["pull_request"]["user"] = json!({"login": "someone", "id": 9999});
    a.deliver("pull_request", &stranger).await;
    assert!(a.issue("i3")["assignee_id"].is_null());
    // A reference ("relates to") links without assigning.
    a.deliver("pull_request", &pr("opened", 63, "Cleanup", "Relates to TNG-4", "x/z", "2026-12-09T10:00:00Z")).await;
    assert!(a.issue("i4")["assignee_id"].is_null());
}

/// GIT-16: `TNG-NEW` in a PR description files a started issue in TNG owned by the PR's author
/// and links it (a keyword before it sets how), once; a PR that names an issue already files none.
#[tokio::test]
async fn git16_team_new_placeholder_files_a_started_issue() {
    let a = app().await;
    let out = a.deliver("pull_request", &pr("opened", 71, "Cache the bootstrap payload", "Fixes TNG-NEW\n\nCaches it for 5 minutes.", "maya/cache", "2026-12-09T10:00:00Z")).await;
    let created = out["linked"].as_array().unwrap().iter().find(|l| l["placeholder"] == true).unwrap_or_else(|| panic!("{out}")).clone();
    assert_eq!(created["link"], "closes");
    let id = created["created"].as_str().unwrap().to_string();
    let issue = a.issue(&id);
    assert_eq!(issue["title"], "Cache the bootstrap payload");
    assert_eq!(a.state_name(&id), "In Progress", "the team's first started status");
    assert_eq!(issue["assignee_id"], json!(a.maya));
    assert_eq!(issue["creator_id"], json!(a.maya), "filed as the author");
    assert_eq!(a.state_name(&id), "In Progress");
    assert_eq!(issue["source"], "github");
    // Redelivery and later events file no second issue.
    a.deliver("pull_request", &pr("edited", 71, "Cache the bootstrap payload", "Fixes TNG-NEW\n\nCaches it for 5 minutes.", "maya/cache", "2026-12-09T10:01:00Z")).await;
    let count: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issues WHERE title = 'Cache the bootstrap payload'", [], |r| r.get(0))).unwrap();
    assert_eq!(count, 1);
    // A PR that already names an issue files none; an unknown team key files none.
    a.deliver("pull_request", &pr("opened", 72, "Fixes TNG-2", "Also TNG-NEW", "x/a", "2026-12-09T10:00:00Z")).await;
    a.deliver("pull_request", &pr("opened", 73, "Odd", "NOPE-NEW", "x/b", "2026-12-09T10:00:00Z")).await;
    let total: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issues", [], |r| r.get(0))).unwrap();
    assert_eq!(total, 6, "4 TNG + 1 SEC + the one placeholder issue");
    // Without a keyword it links as a mention.
    let out = a.deliver("pull_request", &pr("opened", 74, "Docs", "TNG-NEW", "x/c", "2026-12-09T10:00:00Z")).await;
    assert_eq!(out["linked"][0]["link"], "mentions", "{out}");
}

/// GIT-17: with AI drafting switched on and a provider connected, a placeholder issue gets a
/// title, description, labels, project and milestone written from the PR.
#[tokio::test]
async fn git17_ai_drafts_placeholder_issues() {
    let a = app().await;
    // A label, a project with a milestone in TNG.
    a.store.mutate(&a.admin, None, &[m("labels", "lbl-perf", "create", json!({"name": "Performance", "color": "#f00", "team_id": a.team}))]).unwrap();
    a.store.mutate(&a.admin, None, &[m("projects", "prj-1", "create", json!({"name": "Sync speed", "team_ids": [a.team]}))]).unwrap();
    a.store.mutate(&a.admin, None, &[m("milestones", "ms-1", "create", json!({"project_id": "prj-1", "name": "Beta"}))]).unwrap();
    // A model that answers with a draft.
    let draft = json!({"title": "Cache bootstrap responses for five minutes", "description": "Bootstrap is slow on big workspaces; cache it.", "labels": ["Performance", "Nonexistent"], "project": "Sync speed", "milestone": "Beta"});
    let seen = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let reply = draft.to_string();
    let ai = Router::new().fallback(move |body: String| {
        let s2 = s2.clone();
        let reply = reply.clone();
        async move {
            s2.lock().unwrap().push(body);
            axum::Json(json!({"content": [{"type": "text", "text": reply}], "usage": {"input_tokens": 10, "output_tokens": 10}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, ai).await.unwrap() });
    a.ok("POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "sk-test", "base_url": format!("http://{addr}")})).await;
    // Off by default: the PR title is used.
    let out = a.deliver("pull_request", &pr("opened", 81, "Bootstrap cache", "TNG-NEW", "maya/a", "2026-12-09T10:00:00Z")).await;
    let id = out["linked"][0]["created"].as_str().unwrap().to_string();
    a.dispatch().await;
    assert_eq!(a.issue(&id)["title"], "Bootstrap cache");
    assert!(seen.lock().unwrap().is_empty());
    // On.
    let settings = a.ok("PUT", "/api/github/settings", json!({"ai_drafts": true})).await;
    assert_eq!(settings["ai_drafts"], true);
    let out = a.deliver("pull_request", &pr("opened", 82, "Bootstrap cache", "Fixes TNG-NEW\nAdds an LRU.", "maya/b", "2026-12-09T10:00:00Z")).await;
    let id = out["linked"][0]["created"].as_str().unwrap().to_string();
    a.dispatch().await;
    let drafted = a.issue(&id);
    assert_eq!(drafted["title"], "Cache bootstrap responses for five minutes");
    assert!(drafted["description"].as_str().unwrap().starts_with("Bootstrap is slow on big workspaces; cache it."), "{drafted}");
    assert_eq!(drafted["label_ids"], json!(["lbl-perf"]), "unknown labels are dropped");
    assert_eq!(drafted["project_id"], "prj-1");
    assert_eq!(drafted["milestone_id"], "ms-1");
    let prompt = seen.lock().unwrap().join("\n");
    assert!(prompt.contains("Adds an LRU") && prompt.contains("Performance") && prompt.contains("Sync speed"), "the PR and the team's options go to the model");
}

/// GIT-31: "assign to me when I move an issue to started" is applied by the server for every
/// client (the API, MCP, a PR opened as me), not only in the apps.
#[tokio::test]
async fn git31_assign_on_start_is_applied_by_the_server() {
    let a = app().await;
    // Off: moving TNG-1 to started assigns nobody.
    a.store.mutate(&a.maya, None, &[m("issues", "i1", "update", json!({"state_id": a.state("In Progress")}))]).unwrap();
    assert!(a.issue("i1")["assignee_id"].is_null());
    a.store.mutate(&a.maya, None, &[m("user_settings", "set-maya", "create", json!({"user_id": a.maya, "assign_on_start": true}))]).unwrap();
    a.store.mutate(&a.maya, None, &[m("issues", "i2", "update", json!({"state_id": a.state("In Progress")}))]).unwrap();
    assert_eq!(a.issue("i2")["assignee_id"], json!(a.maya));
    // Someone else's issue keeps its assignee; started → started changes nothing.
    a.store.mutate(&a.admin, None, &[m("issues", "i3", "update", json!({"assignee_id": a.admin}))]).unwrap();
    a.store.mutate(&a.maya, None, &[m("issues", "i3", "update", json!({"state_id": a.state("In Progress")}))]).unwrap();
    assert_eq!(a.issue("i3")["assignee_id"], json!(a.admin));
    a.store.mutate(&a.admin, None, &[m("issues", "i1", "update", json!({"state_id": a.state("Todo")}))]).unwrap();
    // A PR Maya opens moves TNG-1 to started with the team's rule and makes her the assignee.
    let team = a.team.clone();
    a.store.mutate(&a.admin, None, &[m("teams", &team, "update", json!({"github_pr_states": {"open": a.state("In Progress")}}))]).unwrap();
    a.deliver("pull_request", &pr("opened", 91, "Work on sync", "", "maya/tng-1-x", "2026-12-09T10:00:00Z")).await;
    assert_eq!(a.state_name("i1"), "In Progress");
    assert_eq!(a.issue("i1")["assignee_id"], json!(a.maya));
}

/// GIT-06: the github.com app's OAuth client lets members connect their GitHub account without
/// extra server configuration.
#[tokio::test]
async fn git06_the_apps_oauth_client_enables_account_linking() {
    let a = app().await;
    let (_, before) = a.http("GET", "/api/account/identities", None, Some(&a.maya_token)).await;
    assert_eq!(before["providers"][0]["available"], false, "{before}");
    assert_eq!(before["identities"][0]["login"], "maya");
    a.github_com().await;
    let (_, after) = a.http("GET", "/api/account/identities", None, Some(&a.maya_token)).await;
    assert_eq!(after["providers"][0]["available"], true, "{after}");
    let (s, start) = a.http("POST", "/api/account/identities/github", Some(json!({})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::OK, "{start}");
    assert!(start["url"].as_str().unwrap().contains("/account/identities/github/start"), "{start}");
}

// ---- Wave 10 fixes ---------------------------------------------------------------------------------

/// A linkback is recorded as posted only once GitHub took it; a failed POST is retried later,
/// with backoff, and never posted twice.
#[tokio::test]
async fn a_failed_linkback_is_retried_until_it_is_posted() {
    let a = app().await;
    a.github_com().await;
    a.deliver("installation", &fixture("installation_created")).await;
    a.deliver("pull_request", &pr("opened", 66, "Fixes TNG-1", "", "maya/x", "2026-12-09T10:00:00Z")).await;
    a.dispatch().await;
    assert_eq!(a.calls("POST", "/issues/66/comments").len(), 2, "the first try (and its quick retry) failed");
    let posted: Option<i64> = a.store.with_conn(|c| c.query_row("SELECT comment_id FROM github_linkbacks WHERE url LIKE '%/pull/66'", [], |r| r.get(0))).ok().flatten();
    assert_eq!(posted, None);
    // Not again at once (backoff); later, once more, and then never again.
    a.dispatch().await;
    assert_eq!(a.calls("POST", "/issues/66/comments").len(), 2);
    a.store.set_now(Some(a.store.now_ms() + 3_600_000));
    a.dispatch().await;
    assert_eq!(a.calls("POST", "/issues/66/comments").len(), 3);
    let posted: Option<i64> = a.store.with_conn(|c| c.query_row("SELECT comment_id FROM github_linkbacks WHERE url LIKE '%/pull/66'", [], |r| r.get(0))).ok().flatten();
    assert_eq!(posted, Some(777));
    a.store.set_now(Some(a.store.now_ms() + 7_200_000));
    a.dispatch().await;
    assert_eq!(a.calls("POST", "/issues/66/comments").len(), 3);
}

/// A failed AI draft is tried again later, a bounded number of times.
#[tokio::test]
async fn a_failed_ai_draft_is_retried() {
    let a = app().await;
    // The model is down until the test brings it back.
    let down = Arc::new(Mutex::new(true));
    let d2 = down.clone();
    let reply = json!({"title": "Cache bootstrap responses", "description": "Cache it."}).to_string();
    let ai = Router::new().fallback(move || {
        let d2 = d2.clone();
        let reply = reply.clone();
        async move {
            if *d2.lock().unwrap() {
                return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(json!({"error": {"message": "overloaded"}})));
            }
            (StatusCode::OK, axum::Json(json!({"content": [{"type": "text", "text": reply}], "usage": {"input_tokens": 10, "output_tokens": 10}})))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, ai).await.unwrap() });
    a.ok("POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "sk-test", "base_url": format!("http://{addr}")})).await;
    a.ok("PUT", "/api/github/settings", json!({"ai_drafts": true})).await;
    let out = a.deliver("pull_request", &pr("opened", 83, "Bootstrap cache", "Fixes TNG-NEW", "maya/c", "2026-12-09T10:00:00Z")).await;
    let id = out["linked"][0]["created"].as_str().unwrap().to_string();
    a.dispatch().await;
    assert_eq!(a.issue(&id)["title"], "Bootstrap cache", "the first try failed");
    *down.lock().unwrap() = false;
    a.store.set_now(Some(a.store.now_ms() + 3_600_000));
    a.dispatch().await;
    assert_eq!(a.issue(&id)["title"], "Cache bootstrap responses", "tried again");
}

/// GitHub's settings and repository lists are for members, not guests; members see public
/// repositories and the private ones the workspace opened to code access; admins see all.
#[tokio::test]
async fn repository_lists_are_for_members_and_hide_private_repositories() {
    let a = app().await;
    a.github_com().await;
    a.deliver("installation", &fixture("installation_created")).await;
    let mut second = fixture("installation_created");
    second["installation"]["id"] = json!(4200);
    second["installation"]["account"]["login"] = json!("other-org");
    second["repositories"] = json!([{"id": 902, "name": "api", "full_name": "other-org/api", "private": true}]);
    a.deliver("installation", &second).await;
    let guest = a.store.create_user("Gil Guest", Some("gil@example.com"), "#999").unwrap();
    tangent_server::auth::set_role(&a.store, &guest, "guest").unwrap();
    let gtok = a.store.create_token(&guest, "test").unwrap();
    for path in ["/api/github/app", "/api/github/settings"] {
        let (s, _) = a.http("GET", path, None, Some(&gtok)).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{path}");
    }
    let repos = |v: &Value| -> Vec<String> {
        v["installations"].as_array().unwrap().iter().flat_map(|i| i["repositories"].as_array().unwrap().iter().map(|r| r["full_name"].as_str().unwrap().to_string())).collect()
    };
    let (s, member) = a.http("GET", "/api/github/app", None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(repos(&member), ["tangent-dev/tangent"]);
    let admin = a.ok("GET", "/api/github/app", json!({})).await;
    assert_eq!(repos(&admin), ["tangent-dev/tangent", "other-org/api"]);
    // Synced installation rows don't name private repositories to members either.
    let synced = a.store.bootstrap_for(&a.maya).unwrap()["entities"]["github_installations"].to_string();
    assert!(synced.contains("tangent-dev/tangent") && !synced.contains("other-org/api"), "{synced}");
    assert!(a.store.bootstrap_for(&a.admin).unwrap()["entities"]["github_installations"].to_string().contains("other-org/api"));
    a.ok("PUT", "/api/github/code-access", json!({"repo": "other-org/api", "enabled": true})).await;
    let (_, member) = a.http("GET", "/api/github/app", None, Some(&a.maya_token)).await;
    assert_eq!(repos(&member), ["tangent-dev/tangent", "other-org/api"]);
}

/// An installation is one per host: the same installation id on github.com and on a ghe.com
/// domain are two installations.
#[tokio::test]
async fn installations_are_unique_per_host() {
    let a = app().await;
    a.github_com().await;
    a.ok("PUT", "/api/github/hosts", json!({"kind": "ghe_cloud", "domain": "acme.ghe.com", "app_id": "77", "app_slug": "tangent-acme", "private_key": key_pem(), "webhook_secret": "whsec-ghe"})).await;
    a.deliver("installation", &fixture("installation_created")).await;
    let mut ghe = fixture("installation_created");
    ghe["installation"]["account"]["login"] = json!("acme");
    let (s, v) = a.deliver_with("whsec-ghe", "installation", &ghe, &[]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let hosts: Vec<String> = a.store.with_conn(|c| c.prepare("SELECT host FROM github_installations WHERE installation_id = 4100 ORDER BY host")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()).unwrap();
    assert_eq!(hosts, ["acme.ghe.com", "github.com"]);
    let owners: Vec<String> = a.store.with_conn(|c| c.prepare("SELECT account_login FROM github_installations ORDER BY account_login")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()).unwrap();
    assert_eq!(owners, ["acme", "tangent-dev"], "neither overwrote the other");
}

/// Databases from before keep their installations, now keyed by (host, installation id), with the
/// github.com host filled in.
#[test]
fn installation_identity_migrates_to_host_and_id() {
    let dir = std::env::temp_dir().join(format!("tangent-gh-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    let path = path.to_str().unwrap();
    {
        let s = Store::open(path).unwrap();
        // The table as older servers made it: installation ids unique across hosts, no host.
        s.with_conn(|c| {
            c.execute_batch(
                "DROP TABLE github_installations;
                 CREATE TABLE github_installations (id TEXT PRIMARY KEY, installation_id INTEGER NOT NULL UNIQUE, account_login TEXT NOT NULL, account_type TEXT,
                   repository_selection TEXT NOT NULL DEFAULT 'selected', repositories TEXT NOT NULL DEFAULT '[]', suspended_at TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, host TEXT);
                 INSERT INTO github_installations (id, installation_id, account_login, created_at, updated_at) VALUES ('old', 4100, 'tangent-dev', '2026-01-01', '2026-01-01');",
            )
        })
        .unwrap();
    }
    let s = Store::open(path).unwrap();
    let host: String = s.with_conn(|c| c.query_row("SELECT host FROM github_installations WHERE id = 'old'", [], |r| r.get(0))).unwrap();
    assert_eq!(host, "github.com");
    s.with_conn(|c| c.execute("INSERT INTO github_installations (id, installation_id, account_login, created_at, updated_at, host) VALUES ('new', 4100, 'acme', 'x', 'x', 'acme.ghe.com')", [])).unwrap();
    let dup = s.with_conn(|c| c.execute("INSERT INTO github_installations (id, installation_id, account_login, created_at, updated_at, host) VALUES ('dup', 4100, 'x', 'x', 'x', 'github.com')", []));
    assert!(dup.is_err(), "one installation per (host, id)");
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Code access names the host with the repository; settings saved before name github.com.
#[tokio::test]
async fn code_access_names_the_host() {
    let a = app().await;
    a.github_com().await;
    a.deliver("installation", &fixture("installation_created")).await;
    let v = a.ok("PUT", "/api/github/code-access", json!({"repo": "tangent-dev/tangent", "enabled": true})).await;
    assert_eq!(v["code_access"], json!([{"host": "github.com", "repo": "tangent-dev/tangent"}]));
    // An older setting (a bare owner/name) reads as github.com.
    a.store.with_conn(|c| tangent_server::audit::set_setting(c, "github", Some(r#"{"code_access": ["tangent-dev/legacy"]}"#))).unwrap();
    let s = a.ok("GET", "/api/github/settings", json!({})).await;
    assert_eq!(s["code_access"], json!([{"host": "github.com", "repo": "tangent-dev/legacy"}]));
}

#[tokio::test]
async fn admin_can_refresh_local_installations_without_webhooks() {
    let a = app().await;
    a.github_com().await;
    let path = "/api/github/refresh";
    assert_eq!(a.http("POST", path, Some(json!({})), Some(&a.maya_token)).await.0, StatusCode::FORBIDDEN);
    for _ in 0..2 {
        assert_eq!(a.ok("POST", path, json!({})).await["installations"], 1);
    }
    let state = a.ok("GET", "/api/github/app", json!({})).await;
    assert_eq!(state["installations"].as_array().unwrap().len(), 1);
    assert_eq!(state["installations"][0]["repositories"][0]["full_name"], "test-org/selected");
    assert_eq!(a.http("POST", "/api/account/identities/github/setup", Some(json!({})), None).await.0, StatusCode::CONFLICT);
}
