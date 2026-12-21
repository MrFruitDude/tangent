//! GitLab (GIT-39..43) and Origin (GIT-44) on the shared code-host engine (`codehost.rs`).
//! Webhooks are fixtures shaped after GitLab's and Origin's documented payloads; every outbound
//! call goes to a local mock of GitLab's REST API (checks `PRIVATE-TOKEN`) or Origin's API
//! (verifies the app's EdDSA JWT, serves its webhook signing keys), which record each request.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use base64::Engine;
use http_body_util::BodyExt;
use ring::signature::KeyPair;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, codehost_out, router_with, seed};
use tower::ServiceExt;

const TOKEN: &str = "glpat-full";
const READ_TOKEN: &str = "glpat-read";
const OLD_TOKEN: &str = "glpat-old";
const APP_ID: &str = "app_01tangent";

#[derive(Clone, Debug)]
struct Call {
    method: String,
    path: String,
    auth: String,
    body: Value,
}

type Calls = Arc<Mutex<Vec<Call>>>;

/// What the mock GitLab answers for merge request !7: reviewers, approvals, the merge request.
#[derive(Clone)]
struct MrState(Arc<Mutex<Value>>);

impl MrState {
    fn set(&self, key: &str, v: Value) {
        self.0.lock().unwrap()[key] = v;
    }
}

fn ed25519() -> (Vec<u8>, Vec<u8>) {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    (pkcs8.as_ref().to_vec(), pair.public_key().as_ref().to_vec())
}

fn pem(der: &[u8]) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(der);
    let lines: Vec<String> = b64.as_bytes().chunks(64).map(|c| String::from_utf8(c.to_vec()).unwrap()).collect();
    format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", lines.join("\n"))
}

/// The mock: GitLab under `/api/v4`, Origin under `/v1/origin`.
async fn mock(mr: MrState, app_public: Vec<u8>, origin_public: Vec<u8>) -> (String, Calls) {
    let calls: Calls = Arc::new(Mutex::new(vec![]));
    let seen = calls.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: String| {
        let seen = seen.clone();
        let mr = mr.clone();
        let app_public = app_public.clone();
        let origin_public = origin_public.clone();
        async move {
            let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let path = uri.path().to_string();
            let auth = if path.starts_with("/api/v4") { h("private-token") } else { h("authorization") };
            seen.lock().unwrap().push(Call { method: method.to_string(), path: path.clone(), auth: auth.clone(), body: serde_json::from_str(&body).unwrap_or(Value::Null) });
            let reply = |s: StatusCode, v: Value| (s, [("content-type", "application/json")], v.to_string());
            if let Some(rest) = path.strip_prefix("/api/v4") {
                if ![TOKEN, READ_TOKEN, OLD_TOKEN].contains(&auth.as_str()) {
                    return reply(StatusCode::UNAUTHORIZED, json!({"message": "401 Unauthorized"}));
                }
                let state = mr.0.lock().unwrap().clone();
                // A slow GitLab: each merge request read takes `delay_ms`.
                if let Some(ms) = state["delay_ms"].as_u64().filter(|_| rest.starts_with("/projects/4100/merge_requests/")) {
                    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                }
                return match (method.as_str(), rest) {
                    ("GET", "/user") => reply(StatusCode::OK, json!({"id": 900, "username": "tangent-bot", "name": "Tangent Bot"})),
                    ("GET", "/version") => reply(StatusCode::OK, json!({"version": if auth == OLD_TOKEN { "15.5.3-ee" } else { "16.11.2-ee" }})),
                    ("GET", "/personal_access_tokens/self") => reply(StatusCode::OK, json!({"id": 1, "scopes": if auth == READ_TOKEN { json!(["read_api"]) } else { json!(["api"]) }})),
                    ("GET", "/projects/4100/merge_requests/7/reviewers") => reply(StatusCode::OK, state["reviewers"].clone()),
                    ("GET", "/projects/4100/merge_requests/7/approvals") => reply(StatusCode::OK, state["approvals"].clone()),
                    ("GET", "/projects/4100/merge_requests/7") => reply(StatusCode::OK, state["mr"].clone()),
                    ("GET", p) if p.starts_with("/projects/4100/merge_requests/") => reply(StatusCode::OK, json!({})),
                    ("POST", p) if p.ends_with("/notes") => reply(StatusCode::CREATED, json!({"id": 5001})),
                    ("PUT", p) if p.ends_with("/integrations/custom-issue-tracker") || p.ends_with("/integrations/youtrack") => reply(StatusCode::OK, json!({"active": true})),
                    _ => reply(StatusCode::NOT_FOUND, json!({"message": "404 Not Found"})),
                };
            }
            if let Some(rest) = path.strip_prefix("/v1/origin") {
                let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
                if rest == "/keys" {
                    return reply(StatusCode::OK, json!({"keys": [{"kty": "OKP", "crv": "Ed25519", "use": "sig", "alg": "EdDSA", "kid": "origin-key", "x": b64.encode(&origin_public)}]}));
                }
                let bearer = auth.strip_prefix("Bearer ").unwrap_or_default().to_string();
                if rest == "/app" || rest.ends_with("/access_tokens") {
                    let parts: Vec<&str> = bearer.split('.').collect();
                    let ok = parts.len() == 3 && {
                        let header: Value = serde_json::from_slice(&b64.decode(parts[0]).unwrap_or_default()).unwrap_or(Value::Null);
                        let claims: Value = serde_json::from_slice(&b64.decode(parts[1]).unwrap_or_default()).unwrap_or(Value::Null);
                        let sig = b64.decode(parts[2]).unwrap_or_default();
                        let key = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &app_public);
                        header["alg"] == "EdDSA"
                            && header["kid"] == APP_ID
                            && claims["iss"] == APP_ID
                            && claims["aud"] == "origin-apps"
                            && claims["exp"].as_i64().unwrap_or(0) - claims["iat"].as_i64().unwrap_or(0) <= 900
                            && key.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig).is_ok()
                    };
                    if !ok {
                        return reply(StatusCode::UNAUTHORIZED, json!({"code": "unauthenticated"}));
                    }
                    return if rest == "/app" {
                        reply(StatusCode::OK, json!({"id": APP_ID, "displayName": "Tangent"}))
                    } else {
                        reply(StatusCode::OK, json!({"token": "oit_installation_token", "expiresAt": "2099-01-01T00:00:00Z"}))
                    };
                }
                if bearer != "oit_installation_token" {
                    return reply(StatusCode::UNAUTHORIZED, json!({"code": "unauthenticated"}));
                }
                if method == Method::POST && rest.ends_with("/comments") {
                    return reply(StatusCode::OK, json!({"id": "cmt_01"}));
                }
            }
            reply(StatusCode::NOT_FOUND, json!({}))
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
    maya_token: String,
    token: String,
    base: String,
    calls: Calls,
    mr: MrState,
    app_key: String,
    origin_key: Vec<u8>,
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn fixture(dir: &str, name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{dir}/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

/// Team TNG with TNG-1 … TNG-6, a private team SEC with SEC-1, Maya (maya@example.com, a
/// member), and the mocks.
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
    for n in 1..=6 {
        store.mutate(&admin, None, &[m("issues", &format!("i{n}"), "create", json!({"team_id": team, "title": format!("Issue {n}"), "description": format!("Details of issue {n}.")}))]).unwrap();
    }
    let (sec, _) = seed::create_team(&store, &admin, "SEC", "Security", "#f00").unwrap();
    store.mutate(&admin, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    store.mutate(&admin, None, &[m("issues", "s1", "create", json!({"team_id": sec, "title": "Rotate the signing key", "description": "Secret plan."}))]).unwrap();
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let mr = MrState(Arc::new(Mutex::new(json!({"reviewers": [], "approvals": {"approved": false, "approvals_required": 1, "approvals_left": 1, "approved_by": []}, "mr": {"state": "opened", "draft": false, "detailed_merge_status": "not_approved"}}))));
    let (app_der, app_public) = ed25519();
    let (origin_der, origin_public) = ed25519();
    let (base, calls) = mock(mr.clone(), app_public, origin_public).await;
    let router = router_with(store.clone(), Config::new("http://tangent.test"));
    codehost_out::start(&store);
    App { router, store, admin, maya, team, states, maya_token, token, base, calls, mr, app_key: pem(&app_der), origin_key: origin_der }
}

impl App {
    async fn http_with(&self, method: &str, path: &str, body: Option<Value>, token: Option<&str>, headers: &[(&str, &str)]) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn http(&self, method: &str, path: &str, body: Option<Value>, token: Option<&str>) -> (StatusCode, Value) {
        self.http_with(method, path, body, Some(token.unwrap_or(&self.token)), &[]).await
    }

    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.http(method, path, Some(body), None).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    async fn connect(&self, token: &str) -> Value {
        self.ok("PUT", "/api/gitlab/connection", json!({"base_url": self.base, "token": token, "webhook_secret": "gl-secret"})).await
    }

    async fn deliver_with(&self, secret: &str, event: &str, payload: &Value) -> (StatusCode, Value) {
        self.http_with("POST", "/api/gitlab/webhook", Some(payload.clone()), None, &[("x-gitlab-token", secret), ("x-gitlab-event", event)]).await
    }

    /// Deliver, then wait until the delivery is applied and return what applying it gave.
    async fn deliver(&self, payload: &Value) -> Value {
        let id = self.enqueue(payload).await;
        tangent_server::gitlab::drain(&self.store).await;
        tangent_server::gitlab::delivery_result(&self.store, id).expect("the delivery is applied")
    }

    /// Deliver and return the recorded delivery's id, without waiting for it to be applied.
    async fn enqueue(&self, payload: &Value) -> i64 {
        let event = match payload["object_kind"].as_str().unwrap() {
            "merge_request" => "Merge Request Hook",
            "pipeline" => "Pipeline Hook",
            "note" => "Note Hook",
            _ => "Push Hook",
        };
        let (s, v) = self.deliver_with("gl-secret", event, payload).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["queued"], true, "{v}");
        v["delivery"].as_i64().unwrap()
    }

    fn issue(&self, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::ISSUES, id).unwrap().unwrap())
    }

    fn state(&self, name: &str) -> String {
        self.states.iter().find(|(n, _)| n == name).map(|s| s.1.clone()).unwrap_or_else(|| name.to_string())
    }

    fn state_name(&self, issue: &str) -> String {
        let sid = self.issue(issue)["state_id"].as_str().unwrap().to_string();
        self.store.with_conn(|c| c.query_row("SELECT name FROM workflow_states WHERE id = ?1", [&sid], |r| r.get::<_, String>(0))).unwrap()
    }

    fn rules(&self, rules: Value) {
        self.store.mutate(&self.admin, None, &[m("teams", &self.team, "update", json!({"github_pr_states": rules}))]).unwrap();
    }

    fn links(&self, issue: &str) -> Vec<Value> {
        self.store.with_conn(|c| tangent_server::compat::db::rows(c, &tangent_server::schema::ATTACHMENTS, "WHERE issue_id = ?1 AND kind = 'pull_request'", [issue])).unwrap().into_iter().map(|a| a["metadata"].clone()).collect()
    }

    fn calls(&self, method: &str, contains: &str) -> Vec<Call> {
        self.calls.lock().unwrap().iter().filter(|c| c.method == method && c.path.contains(contains)).cloned().collect()
    }

    async fn dispatch(&self) -> usize {
        codehost_out::dispatch_pending(&self.store, "http://tangent.test").await
    }

    fn audit_count(&self, event: &str) -> i64 {
        self.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type = ?1", [event], |r| r.get(0))).unwrap()
    }
}

fn mr(action: &str, title: &str, description: &str, branch: &str, updated: &str) -> Value {
    let mut p = fixture("gitlab", "merge_request");
    let a = &mut p["object_attributes"];
    a["action"] = json!(action);
    a["title"] = json!(title);
    a["description"] = json!(description);
    a["source_branch"] = json!(branch);
    a["updated_at"] = json!(updated);
    p
}

/// GIT-39: a GitLab connection with an access token and a group or project webhook's secret,
/// for gitlab.com or a self-hosted 15.6+ instance.
#[tokio::test]
async fn git39_connects_gitlab_with_a_token_and_webhook_secret() {
    let a = app().await;
    let (s, _) = a.http("PUT", "/api/gitlab/connection", Some(json!({"base_url": a.base, "token": TOKEN})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "members cannot connect GitLab");
    // Bad input: an address with a path, a rejected token, an instance older than 15.6.
    for (body, why) in [
        (json!({"base_url": format!("{}/group", a.base), "token": TOKEN}), "without a path"),
        (json!({"base_url": a.base, "token": "nope"}), "did not accept the token"),
        (json!({"base_url": a.base, "token": OLD_TOKEN}), "15.6 or later"),
    ] {
        let (s, v) = a.http("PUT", "/api/gitlab/connection", Some(body), None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(why), "{why}: {v}");
    }
    // A read-only token connects, without linkbacks.
    let read = a.connect(READ_TOKEN).await;
    assert_eq!(read["can_write"], false);
    assert_eq!(read["scopes"], json!(["read_api"]));
    let full = a.connect(TOKEN).await;
    assert_eq!(full["username"], "tangent-bot", "linkbacks post as the token's owner");
    assert_eq!(full["version"], "16.11.2-ee");
    assert_eq!(full["can_write"], true);
    assert_eq!(full["webhook_url"], "http://tangent.test/api/gitlab/webhook");
    assert_eq!(a.audit_count("integration.gitlab_connected"), 2);
    let me = a.calls("GET", "/api/v4/user");
    assert!(me.iter().all(|c| !c.auth.is_empty()), "the token goes in PRIVATE-TOKEN");
    // One instance per workspace.
    let (s, v) = a.http("PUT", "/api/gitlab/connection", Some(json!({"base_url": "https://gitlab.com", "token": TOKEN})), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    // Members see the connection, never the token or the secret; admins see the secret.
    let (s, member_view) = a.http("GET", "/api/gitlab", None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::OK);
    let text = member_view.to_string();
    assert!(!text.contains(TOKEN) && !text.contains("gl-secret"), "{text}");
    assert_eq!(member_view["connection"]["domain"], "127.0.0.1");
    assert_eq!(member_view["triggers"], json!(["Push events", "Comments", "Merge request events", "Pipeline events"]));
    assert_eq!(member_view["min_version"], "15.6");
    let admin_view = a.ok("GET", "/api/gitlab", Value::Null).await;
    assert_eq!(admin_view["connection"]["webhook_secret"], "gl-secret");
    assert!(!admin_view.to_string().contains(TOKEN));
    // The webhook checks the secret token (a group webhook and a project webhook send the same).
    let payload = mr("open", "Resume sync after sleep", "", "maya/tng-1-resume-sync", "2026-12-01T10:00:00Z");
    let (s, _) = a.deliver_with("wrong", "Merge Request Hook", &payload).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = a.http_with("POST", "/api/gitlab/webhook", Some(payload.clone()), None, &[]).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let out = a.deliver(&payload).await;
    assert_eq!(out["linked"][0]["issue"], "TNG-1", "{out}");
    // The connection's id is reserved: a client can't write as it.
    assert!(tangent_server::store::reserved_client_id("gitlab") && tangent_server::store::reserved_client_id("origin"));
    // Disconnecting removes it; the webhook is then refused.
    a.ok("DELETE", "/api/gitlab/connection", Value::Null).await;
    let (s, _) = a.deliver_with("gl-secret", "Merge Request Hook", &payload).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(a.audit_count("integration.gitlab_disconnected"), 1);
}

/// GIT-40: merge requests link by the branch, the title, or keywords in the description;
/// commit messages and comments are not parsed.
#[tokio::test]
async fn git40_links_merge_requests_by_branch_title_or_description() {
    let a = app().await;
    a.connect(TOKEN).await;
    // Branch.
    let out = a.deliver(&mr("open", "Resume sync after sleep", "", "maya/tng-1-resume-sync", "2026-12-01T10:00:00Z")).await;
    assert_eq!(out["linked"], json!([{"issue": "TNG-1", "link": "mentions", "moved_to": null, "score": null, "assigned": null}]));
    // Title, then description keywords on the same merge request (editing links it).
    let out = a.deliver(&mr("update", "TNG-2 Resume sync after sleep", "Fixes TNG-3, part of TNG-5 and relates to TNG-6", "maya/tng-1-resume-sync", "2026-12-01T10:01:00Z")).await;
    let links: Vec<(String, String)> = out["linked"].as_array().unwrap().iter().map(|l| (l["issue"].as_str().unwrap().to_string(), l["link"].as_str().unwrap().to_string())).collect();
    for want in [("TNG-3", "closes"), ("TNG-5", "contributes"), ("TNG-1", "mentions"), ("TNG-2", "mentions"), ("TNG-6", "references")] {
        assert!(links.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} in {links:?}");
    }
    let meta = &a.links("i3")[0];
    assert_eq!(meta["provider"], "gitlab");
    assert_eq!(meta["repo"], "tangent-dev/tangent");
    assert_eq!(meta["number"], 7);
    assert_eq!(meta["project_id"], 4100);
    let subtitle: String = a.store.with_conn(|c| c.query_row("SELECT subtitle FROM attachments WHERE issue_id = 'i3' AND kind = 'pull_request'", [], |r| r.get(0))).unwrap();
    assert_eq!(subtitle, "tangent-dev/tangent !7", "GitLab writes merge requests as !7");
    // Comments never link (here "Fixes TNG-4" in a note), but a bot's preview link is kept.
    let note = a.deliver(&fixture("gitlab", "note")).await;
    assert_eq!(note["previews"], 1, "{note}");
    assert!(a.links("i4").is_empty(), "comments are not parsed for links");
    assert_eq!(a.links("i3")[0]["previews"][0]["provider"], "vercel");
    // Commit messages never link.
    let push = a.deliver(&fixture("gitlab", "push")).await;
    assert_eq!(push["ignored"], "GitLab: commit messages are not parsed for links");
    let commits: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM attachments WHERE kind = 'commit'", [], |r| r.get(0))).unwrap();
    assert_eq!(commits, 0);
    // "skip" keeps an issue unlinked even when the branch names it.
    let mut other = mr("open", "Logging", "skip TNG-4", "lee/tng-4-logging", "2026-12-01T11:00:00Z");
    other["object_attributes"]["iid"] = json!(8);
    other["object_attributes"]["url"] = json!("https://gitlab.com/tangent-dev/tangent/-/merge_requests/8");
    let out = a.deliver(&other).await;
    assert_eq!(out["linked"], json!([]));
}

/// GIT-41: per-team merge request rules; ready for merge comes from the merge request pipeline
/// and the required approvals.
#[tokio::test]
async fn git41_status_rules_with_pipelines_and_approvals() {
    let a = app().await;
    a.connect(TOKEN).await;
    a.store.mutate(&a.admin, None, &[m("workflow_states", "ready", "create", json!({"team_id": a.team, "name": "Ready to merge", "type": "started", "color": "#2F9E6E", "position": 4.5}))]).unwrap();
    a.rules(json!({"draft": a.state("Todo"), "open": a.state("In Progress"), "review_requested": a.state("In Review"), "ready_to_merge": "ready"}));
    let branch = "maya/tng-1-resume-sync";
    // A draft, then opened.
    a.mr.set("mr", json!({"state": "opened", "draft": true, "detailed_merge_status": "draft_status"}));
    a.deliver(&mr("open", "Draft: Resume sync", "", branch, "2026-12-01T10:00:00Z")).await;
    assert_eq!(a.state_name("i1"), "Todo");
    a.mr.set("mr", json!({"state": "opened", "draft": false, "detailed_merge_status": "not_approved"}));
    a.deliver(&mr("update", "Resume sync", "", branch, "2026-12-01T10:01:00Z")).await;
    assert_eq!(a.state_name("i1"), "In Progress");
    // A reviewer is requested.
    a.mr.set("reviewers", json!([{"user": {"username": "lee", "avatar_url": null}, "state": "unreviewed", "created_at": "2026-12-01T10:02:00Z"}]));
    a.deliver(&mr("update", "Resume sync", "", branch, "2026-12-01T10:02:00Z")).await;
    assert_eq!(a.state_name("i1"), "In Review");
    // Approved, but the merge request pipeline is still running: not ready yet.
    a.mr.set("reviewers", json!([{"user": {"username": "lee", "avatar_url": null}, "state": "approved", "created_at": "2026-12-01T10:02:00Z"}]));
    a.mr.set("approvals", json!({"approved": true, "approvals_required": 1, "approvals_left": 0, "approved_by": [{"user": {"username": "lee", "avatar_url": null}}]}));
    a.mr.set("mr", json!({"state": "opened", "draft": false, "detailed_merge_status": "ci_still_running", "head_pipeline": {"status": "running"}}));
    let mut approval = mr("approved", "Resume sync", "", branch, "2026-12-01T10:03:00Z");
    approval["user"] = json!({"username": "lee", "avatar_url": null});
    a.deliver(&approval).await;
    assert_eq!(a.links("i1")[0]["state"], "approved");
    assert_eq!(a.links("i1")[0]["checks"], "pending");
    assert_eq!(a.state_name("i1"), "In Review", "approved with a running pipeline stays in review");
    // The pipeline passes and GitLab reports it mergeable: ready to merge.
    a.mr.set("mr", json!({"state": "opened", "draft": false, "detailed_merge_status": "mergeable", "head_pipeline": {"status": "success"}}));
    let out = a.deliver(&fixture("gitlab", "pipeline")).await;
    assert_eq!(out["checks"], "success", "{out}");
    assert_eq!(a.state_name("i1"), "Ready to merge");
    assert!(!a.calls("GET", "/projects/4100/merge_requests/7").is_empty(), "mergeability is read after the pipeline");
    // A failing pipeline sends it back to review.
    a.mr.set("mr", json!({"state": "opened", "draft": false, "detailed_merge_status": "ci_must_pass", "head_pipeline": {"status": "failed"}}));
    let mut failed = fixture("gitlab", "pipeline");
    failed["object_attributes"]["status"] = json!("failed");
    a.deliver(&failed).await;
    assert_eq!(a.state_name("i1"), "In Review");
    // A branch pipeline (not a merge request pipeline) changes nothing.
    let mut branch_pipeline = fixture("gitlab", "pipeline");
    branch_pipeline["object_attributes"]["source"] = json!("push");
    branch_pipeline["object_attributes"]["ref"] = json!("maya/tng-1-resume-sync");
    let out = a.deliver(&branch_pipeline).await;
    assert_eq!(out["ignored"], "not a merge request pipeline");
    // Merged: the team's first completed status.
    a.mr.set("mr", json!({"state": "merged", "draft": false, "detailed_merge_status": "not_open"}));
    let mut merged = mr("merge", "Resume sync", "Fixes TNG-1", branch, "2026-12-01T10:09:00Z");
    merged["object_attributes"]["state"] = json!("merged");
    a.deliver(&merged).await;
    assert_eq!(a.state_name("i1"), "Done");
    // Target-branch overrides apply to GitLab too: a merge into staging goes to In Review.
    a.rules(json!({"branches": [{"pattern": "staging", "states": {"merged": a.state("In Review")}}]}));
    a.mr.set("mr", json!({"state": "merged", "draft": false}));
    let mut staging = mr("merge", "Logging", "Fixes TNG-2", "lee/logging", "2026-12-01T12:00:00Z");
    staging["object_attributes"]["iid"] = json!(9);
    staging["object_attributes"]["url"] = json!("https://gitlab.com/tangent-dev/tangent/-/merge_requests/9");
    staging["object_attributes"]["target_branch"] = json!("staging");
    staging["object_attributes"]["state"] = json!("merged");
    a.deliver(&staging).await;
    assert_eq!(a.state_name("i2"), "In Review");
    // The external merge-queue label counts as merged.
    let mut queued = mr("close", "Queue", "Fixes TNG-3", "q/tng-3", "2026-12-01T13:00:00Z");
    queued["object_attributes"]["iid"] = json!(10);
    queued["object_attributes"]["url"] = json!("https://gitlab.com/tangent-dev/tangent/-/merge_requests/10");
    queued["object_attributes"]["state"] = json!("closed");
    queued["labels"] = json!([{"title": "tangent-merged"}]);
    a.mr.set("mr", Value::Null);
    a.deliver(&queued).await;
    assert_eq!(a.links("i3")[0]["state"], "merged");
    assert_eq!(a.state_name("i3"), "Done");
}

/// GIT-42: linkbacks posted as the token's owner (write scope needed); the attachment holds the
/// three latest reviewers with their states.
#[tokio::test]
async fn git42_linkbacks_and_the_three_latest_reviewers() {
    let a = app().await;
    a.connect(TOKEN).await;
    a.mr.set(
        "reviewers",
        json!([
            {"user": {"username": "ines", "avatar_url": "https://gitlab.example/ines.png"}, "state": "unreviewed", "created_at": "2026-12-01T09:00:00Z"},
            {"user": {"username": "lee", "avatar_url": null}, "state": "requested_changes", "created_at": "2026-12-01T09:10:00Z"},
            {"user": {"username": "sam", "avatar_url": null}, "state": "reviewed", "created_at": "2026-12-01T09:20:00Z"},
            {"user": {"username": "kai", "avatar_url": null}, "state": "approved", "created_at": "2026-12-01T09:30:00Z"}
        ]),
    );
    a.deliver(&mr("open", "Resume sync", "Fixes TNG-1 and SEC-1", "maya/tng-1-resume-sync", "2026-12-01T10:00:00Z")).await;
    let meta = &a.links("i1")[0];
    let reviewers: Vec<(String, String)> = meta["reviewers"].as_array().unwrap().iter().map(|r| (r["login"].as_str().unwrap().into(), r["state"].as_str().unwrap().into())).collect();
    assert_eq!(reviewers, [("kai".into(), "approved".into()), ("sam".into(), "commented".into()), ("lee".into(), "changes_requested".into())], "the three most recent, with states");
    // Linkbacks: once, as the token's owner; the private team's issue gets none.
    assert_eq!(a.dispatch().await, 1);
    let posts = a.calls("POST", "/notes");
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].path, "/api/v4/projects/4100/merge_requests/7/notes");
    assert_eq!(posts[0].auth, TOKEN);
    assert_eq!(posts[0].body["body"], "[TNG-1 Issue 1](http://tangent.test/issue/TNG-1)\n\n> Details of issue 1.");
    a.deliver(&mr("update", "Resume sync", "Fixes TNG-1 and SEC-1", "maya/tng-1-resume-sync", "2026-12-01T10:01:00Z")).await;
    assert_eq!(a.dispatch().await, 0, "never twice");
    // Members can't change the switches; with private teams allowed, SEC-1's comment has the key only.
    let (s, _) = a.http("PUT", "/api/gitlab/settings", Some(json!({"linkbacks_private": true})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    a.ok("PUT", "/api/gitlab/settings", json!({"linkbacks_private": true})).await;
    let mut other = mr("open", "Rotate", "Fixes SEC-1", "x/sec", "2026-12-01T11:00:00Z");
    other["object_attributes"]["iid"] = json!(11);
    other["object_attributes"]["url"] = json!("https://gitlab.com/tangent-dev/tangent/-/merge_requests/11");
    a.deliver(&other).await;
    a.dispatch().await;
    let posts = a.calls("POST", "/merge_requests/11/notes");
    assert_eq!(posts.len(), 1);
    let body = posts[0].body["body"].as_str().unwrap();
    assert!(body.starts_with("[SEC-1](http://tangent.test/issue/SEC-1)") && !body.contains("Rotate the signing key"), "{body}");
    // Switched off: nothing. A read-only token posts nothing either.
    a.ok("PUT", "/api/gitlab/settings", json!({"linkbacks": false})).await;
    let mut third = mr("open", "Third", "Fixes TNG-2", "x/tng-2", "2026-12-01T12:00:00Z");
    third["object_attributes"]["iid"] = json!(12);
    third["object_attributes"]["url"] = json!("https://gitlab.com/tangent-dev/tangent/-/merge_requests/12");
    a.deliver(&third).await;
    assert_eq!(a.dispatch().await, 0);
    a.ok("PUT", "/api/gitlab/settings", json!({"linkbacks": true})).await;
    a.connect(READ_TOKEN).await;
    let mut fourth = mr("open", "Fourth", "Fixes TNG-3", "x/tng-3", "2026-12-01T13:00:00Z");
    fourth["object_attributes"]["iid"] = json!(13);
    fourth["object_attributes"]["url"] = json!("https://gitlab.com/tangent-dev/tangent/-/merge_requests/13");
    a.deliver(&fourth).await;
    assert_eq!(a.dispatch().await, 0);
    assert!(a.calls("POST", "/merge_requests/13/notes").is_empty(), "read_api: no linkbacks");
    assert_eq!(a.audit_count("integration.gitlab_settings_changed"), 3);
}

/// GitLab's YouTrack issue tracker reference pattern (`Integrations::Base::Youtrack`):
/// `\b(?<!-)[A-Za-z][A-Za-z0-9_]*-\d+\b`, the whole match going in place of `:id`.
fn gitlab_youtrack_refs(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let starts = b[i].is_ascii_alphabetic() && (i == 0 || (!word(b[i - 1]) && b[i - 1] != b'-'));
        if starts {
            let mut j = i;
            while j < b.len() && word(b[j]) {
                j += 1;
            }
            // The word must be followed by "-" and digits, then a word boundary.
            if j < b.len() && b[j] == b'-' {
                let mut k = j + 1;
                while k < b.len() && b[k].is_ascii_digit() {
                    k += 1;
                }
                if k > j + 1 && (k == b.len() || !word(b[k])) {
                    out.push(text[i..k].to_string());
                    i = k;
                    continue;
                }
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    out
}

/// GIT-43: GitLab links issue keys to Tangent through its YouTrack issue tracker integration,
/// which keeps the whole key, so every team's keys link to the right issue. (Its custom issue
/// tracker drops the prefix: `TNG-3` and `DES-3` would both go to `/issue/3`.)
#[tokio::test]
async fn git43_autolinks_keep_every_teams_key() {
    let a = app().await;
    let (s, _) = a.http("POST", "/api/gitlab/autolinks", Some(json!({"project": "tangent-dev/tangent"})), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "connect first");
    a.connect(TOKEN).await;
    let view = a.ok("GET", "/api/gitlab", Value::Null).await;
    assert_eq!(view["autolinks"], json!({"integration": "youtrack", "project_url": "http://tangent.test", "issues_url": "http://tangent.test/issue/:id"}));
    let (s, _) = a.http("POST", "/api/gitlab/autolinks", Some(json!({"project": "tangent-dev/tangent"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    for bad in ["../etc", "a/../b", "one", "a b/c"] {
        let (s, _) = a.http("POST", "/api/gitlab/autolinks", Some(json!({"project": bad})), None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }
    let out = a.ok("POST", "/api/gitlab/autolinks", json!({"project": "tangent-dev/sub.group/tangent"})).await;
    assert_eq!(out["project"], "tangent-dev/sub.group/tangent");
    assert!(a.calls("PUT", "custom-issue-tracker").is_empty(), "the custom issue tracker drops the team key");
    let put = a.calls("PUT", "/integrations/youtrack");
    assert_eq!(put.len(), 1);
    assert_eq!(put[0].path, "/api/v4/projects/tangent-dev%2Fsub.group%2Ftangent/integrations/youtrack", "the project path is percent-encoded");
    assert_eq!(put[0].body, json!({"project_url": "http://tangent.test", "issues_url": "http://tangent.test/issue/:id"}));
    assert_eq!(a.audit_count("integration.gitlab_autolinks"), 1);
    // What GitLab renders from those values: each key, whichever team, opens its own issue.
    let (des, _) = seed::create_team(&a.store, &a.admin, "DES", "Design", "#0af").unwrap();
    a.store.mutate(&a.admin, None, &[m("issues", "d1", "create", json!({"team_id": des, "title": "Icons"}))]).unwrap();
    let text = "Fixes TNG-3 and DES-1, see PRJ-A-41 (not a key)";
    let refs = gitlab_youtrack_refs(text);
    assert_eq!(refs, ["TNG-3", "DES-1"]);
    let issues_url = put[0].body["issues_url"].as_str().unwrap().to_string();
    for key in refs {
        let href = issues_url.replace(":id", &key);
        let path = href.strip_prefix("http://tangent.test").unwrap().to_string();
        let res = a.router.clone().oneshot(Request::get(path.as_str()).body(Body::empty()).unwrap()).await.unwrap();
        assert!(res.status().is_redirection(), "{path}");
        assert_eq!(res.headers()["location"], format!("tangent://issue/{key}").as_str(), "{path}");
    }
}

/// Wave 25 fix: the webhook answers before GitLab is read. A slow GitLab (each merge request read
/// takes 1.5 s, three reads per event) no longer holds the answer; the state ends up the same,
/// and deliveries still apply in the order they arrived.
#[tokio::test]
async fn gitlab_webhook_answers_before_reading_gitlab() {
    let a = app().await;
    a.connect(TOKEN).await;
    a.rules(json!({"open": a.state("In Progress"), "review_requested": a.state("In Review")}));
    a.mr.set("delay_ms", json!(1500));
    a.mr.set("reviewers", json!([{"user": {"username": "lee", "avatar_url": null}, "state": "unreviewed", "created_at": "2026-12-01T10:02:00Z"}]));
    let started = std::time::Instant::now();
    let first = a.enqueue(&mr("open", "Resume sync", "", "maya/tng-1-resume-sync", "2026-12-01T10:00:00Z")).await;
    // The same delivery twice (GitLab's retry, same Idempotency-Key) is recorded once.
    let payload = mr("update", "Resume sync", "", "maya/tng-1-resume-sync", "2026-12-01T10:05:00Z");
    for _ in 0..2 {
        let (s, _) = a.http_with("POST", "/api/gitlab/webhook", Some(payload.clone()), None, &[("x-gitlab-token", "gl-secret"), ("idempotency-key", "retry-1")]).await;
        assert_eq!(s, StatusCode::OK);
    }
    let mut merged = mr("merge", "Resume sync", "Fixes TNG-1", "maya/tng-1-resume-sync", "2026-12-01T10:09:00Z");
    merged["object_attributes"]["state"] = json!("merged");
    let second = a.enqueue(&merged).await;
    let answered = started.elapsed();
    assert!(answered < std::time::Duration::from_millis(1000), "four deliveries answered in {answered:?}, before GitLab was read");
    assert!(tangent_server::gitlab::delivery_result(&a.store, first).is_none(), "applied afterwards");
    // By the time GitLab is read, the merge request is merged.
    a.mr.set("mr", json!({"state": "merged", "draft": false, "detailed_merge_status": "not_open"}));
    tangent_server::gitlab::drain(&a.store).await;
    let opened = tangent_server::gitlab::delivery_result(&a.store, first).unwrap();
    assert_eq!(opened["linked"][0]["issue"], "TNG-1", "{opened}");
    assert!(tangent_server::gitlab::delivery_result(&a.store, second).is_some());
    let recorded: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM gitlab_deliveries", [], |r| r.get(0))).unwrap();
    assert_eq!(recorded, 3, "the retry is recorded once");
    // The token's reads were made, in the background, and the result is what it was before.
    assert_eq!(a.links("i1")[0]["reviewers"][0]["login"], "lee");
    assert_eq!(a.links("i1")[0]["state"], "merged", "the merge applied after the open");
    assert_eq!(a.state_name("i1"), "Done");
    assert!(!a.calls("GET", "/projects/4100/merge_requests/7/reviewers").is_empty());
}

/// Wave 25 fix: deploy previews from bots only, by GitLab's bot flag or its bot usernames; a
/// person whose username contains "bot" is not a bot.
#[test]
fn gitlab_bots_are_gitlabs_bot_accounts() {
    use tangent_server::gitlab::is_bot;
    for person in ["abbott", "robotics", "bottle", "talbot", "project_bot", "project_12_botany", "group__bot", "service_account_"] {
        assert!(!is_bot(&json!({"username": person})), "{person} is a person");
    }
    assert!(!is_bot(&json!({"username": "abbott", "bot": false})));
    for bot in ["project_4100_bot", "project_4100_bot_9f2a3c1d", "group_12_bot_ab12cd", "service_account_group_12_ab12", "service_account_a1b2"] {
        assert!(is_bot(&json!({"username": bot})), "{bot} is a bot");
    }
    assert!(is_bot(&json!({"username": "preview-deployer", "bot": true})), "GitLab's flag");
}

#[tokio::test]
async fn gitlab_previews_from_a_person_named_like_a_bot_are_not_trusted() {
    let a = app().await;
    a.connect(TOKEN).await;
    a.deliver(&mr("open", "Resume sync", "Fixes TNG-1", "maya/tng-1-resume-sync", "2026-12-01T10:00:00Z")).await;
    let mut note = fixture("gitlab", "note");
    note["user"] = json!({"id": 78, "name": "Sam Abbott", "username": "abbott", "avatar_url": null});
    let out = a.deliver(&note).await;
    assert_eq!(out["previews"], 0, "a bare link from a person is not a preview: {out}");
    note["user"] = json!({"id": 79, "name": "Deployer", "username": "project_4100_bot_9f2a3c", "avatar_url": null});
    let out = a.deliver(&note).await;
    assert_eq!(out["previews"], 1, "{out}");
}

// ---- Origin ------------------------------------------------------------------------------------

impl App {
    async fn enable_origin(&self) -> Value {
        self.ok("PUT", "/api/origin/connection", json!({"app_id": APP_ID, "private_key": self.app_key, "api_url": format!("{}/v1/origin", self.base)})).await
    }

    fn signed(&self, id: &str, ts: i64, body: &[u8]) -> String {
        let pair = ring::signature::Ed25519KeyPair::from_pkcs8(&self.origin_key).unwrap();
        let digest = tangent_server::origin::signed_digest(id, &ts.to_string(), body);
        format!("v1ed,{}", base64::engine::general_purpose::STANDARD.encode(pair.sign(digest.as_bytes()).as_ref()))
    }

    async fn origin(&self, id: &str, event: &str, payload: Value) -> (StatusCode, Value) {
        let envelope = json!({"deliveryId": id, "appId": APP_ID, "installationId": "i_01acme", "event": {"id": format!("evt_{id}"), "type": event, "eventTime": "2026-12-01T10:00:00Z", "payload": payload}});
        self.origin_envelope(id, event, envelope).await
    }

    async fn origin_envelope(&self, id: &str, event: &str, envelope: Value) -> (StatusCode, Value) {
        let body = envelope.to_string();
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let sig = self.signed(id, ts, body.as_bytes());
        let req = Request::post("/api/origin/webhook")
            .header("content-type", "application/json")
            .header("webhook-id", id)
            .header("webhook-timestamp", ts.to_string())
            .header("webhook-signature", sig)
            .header("webhook-event-type", event)
            .body(Body::from(body))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
}

fn origin_pr(title: &str, body: &str, head: &str, extra: Value) -> Value {
    let mut p = fixture("origin", "pull_request");
    p["pullRequest"]["title"] = json!(title);
    p["pullRequest"]["body"] = json!(body);
    p["pullRequest"]["head"]["ref"] = json!(head);
    if let Value::Object(o) = extra {
        for (k, v) in o {
            p["pullRequest"][k] = v;
        }
    }
    p
}

/// GIT-44: Origin, enabled by an admin: pull requests link by branch, title or keyword, get
/// linkbacks, and follow the teams' status rules.
#[tokio::test]
async fn git44_origin_links_pull_requests_with_linkbacks_and_rules() {
    let a = app().await;
    let (s, _) = a.origin("whd_0", "pull_request.created", origin_pr("x", "", "y", json!({}))).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "off until an admin enables it");
    let (s, _) = a.http("PUT", "/api/origin/connection", Some(json!({"app_id": APP_ID, "private_key": a.app_key, "api_url": format!("{}/v1/origin", a.base)})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "members cannot enable Origin");
    let (s, v) = a.http("PUT", "/api/origin/connection", Some(json!({"app_id": APP_ID, "private_key": "not a key", "api_url": format!("{}/v1/origin", a.base)})), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (other_der, _) = ed25519();
    let (s, v) = a.http("PUT", "/api/origin/connection", Some(json!({"app_id": APP_ID, "private_key": pem(&other_der), "api_url": format!("{}/v1/origin", a.base)})), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a key Origin doesn't know is refused: {v}");
    let enabled = a.enable_origin().await;
    assert_eq!(enabled["app_id"], APP_ID);
    assert_eq!(enabled["webhook_url"], "http://tangent.test/api/origin/webhook");
    let view = a.ok("GET", "/api/origin", Value::Null).await;
    assert!(!view.to_string().contains("PRIVATE KEY"));
    assert!(view["events"].as_array().unwrap().contains(&json!("pull_request.review.submitted")));
    assert_eq!(a.audit_count("integration.origin_enabled"), 1);
    a.store.mutate(&a.admin, None, &[m("workflow_states", "ready", "create", json!({"team_id": a.team, "name": "Ready to merge", "type": "started", "color": "#2F9E6E", "position": 4.5}))]).unwrap();
    a.rules(json!({"open": a.state("In Progress"), "review_requested": a.state("In Review"), "ready_to_merge": "ready"}));
    // A bad signature and a stale timestamp are refused.
    let body = b"{}";
    let req = Request::post("/api/origin/webhook").header("webhook-id", "whd_x").header("webhook-timestamp", "1000").header("webhook-signature", a.signed("whd_x", 1000, body)).body(Body::from(&body[..])).unwrap();
    assert_eq!(a.router.clone().oneshot(req).await.unwrap().status(), StatusCode::UNAUTHORIZED, "stale");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let req = Request::post("/api/origin/webhook").header("webhook-id", "whd_y").header("webhook-timestamp", now.to_string()).header("webhook-signature", a.signed("whd_other", now, body)).body(Body::from(&body[..])).unwrap();
    assert_eq!(a.router.clone().oneshot(req).await.unwrap().status(), StatusCode::UNAUTHORIZED, "signed for another delivery");
    // Branch: links TNG-1, and the author's email makes Maya the assignee.
    let (s, out) = a.origin("whd_1", "pull_request.created", origin_pr("Resume sync", "", "maya/tng-1-resume", json!({}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["linked"][0]["issue"], "TNG-1");
    assert_eq!(a.state_name("i1"), "In Progress");
    assert_eq!(a.issue("i1")["assignee_id"], json!(a.maya));
    let meta = &a.links("i1")[0];
    assert_eq!(meta["provider"], "origin");
    assert_eq!(meta["repo"], "acme/rocket");
    assert_eq!(meta["number"], 17);
    let subtitle: String = a.store.with_conn(|c| c.query_row("SELECT subtitle FROM attachments WHERE issue_id = 'i1' AND kind = 'pull_request'", [], |r| r.get(0))).unwrap();
    assert_eq!(subtitle, "acme/rocket #17");
    // The same delivery again is applied once.
    let (_, again) = a.origin("whd_1", "pull_request.created", origin_pr("Resume sync", "", "maya/tng-1-resume", json!({}))).await;
    assert_eq!(again["ignored"], "delivery already applied");
    // Title and keyword (editing the description links an existing pull request).
    let (_, out) = a.origin("whd_2", "pull_request.metadata.updated", origin_pr("TNG-2 Resume sync", "Fixes TNG-3", "maya/tng-1-resume", json!({"updatedAt": "2026-08-02T15:00:00Z"}))).await;
    let issues: Vec<&str> = out["linked"].as_array().unwrap().iter().map(|l| l["issue"].as_str().unwrap()).collect();
    assert!(issues.contains(&"TNG-2") && issues.contains(&"TNG-3"), "{out}");
    // Reviewer requested → In Review; approved; a passing check run → ready to merge.
    let reviewer = json!({"pullRequest": {"id": "pr_1", "number": "17", "repository": {"id": "repo_1", "name": "rocket", "owner": {"slug": "acme", "id": "ns_1", "type": "team"}}}, "reviewer": {"user": {"id": "user_lee", "email": "lee@acme.dev", "handle": "lee"}}, "createdAt": "2026-08-02T15:01:00Z"});
    a.origin("whd_3", "pull_request.reviewer.added", reviewer).await;
    assert_eq!(a.state_name("i1"), "In Review");
    let review = json!({"pullRequest": {"id": "pr_1", "number": "17", "repository": {"id": "repo_1", "name": "rocket", "owner": {"slug": "acme", "id": "ns_1", "type": "team"}}}, "review": {"id": "rev_1", "author": {"user": {"id": "user_lee", "email": "lee@acme.dev", "handle": "lee"}}, "verdict": "approve", "submittedAt": "2026-08-02T15:02:00Z"}});
    a.origin("whd_4", "pull_request.review.submitted", review).await;
    assert_eq!(a.links("i1")[0]["reviewers"], json!([{"login": "lee", "avatar_url": null, "team": false, "state": "approved"}]));
    let mut running = fixture("origin", "check_run");
    running["checkRun"]["status"] = json!("in_progress");
    running["checkRun"]["conclusion"] = Value::Null;
    a.origin("whd_5", "repository.check_run.updated", running).await;
    assert_eq!(a.state_name("i1"), "In Review", "approved with a running check stays in review");
    a.origin("whd_6", "repository.check_run.completed", fixture("origin", "check_run")).await;
    assert_eq!(a.links("i1")[0]["checks"], "success");
    assert_eq!(a.state_name("i1"), "Ready to merge");
    // Merged: TNG-3 (closing) completes.
    let (_, out) = a.origin("whd_7", "pull_request.merged", origin_pr("TNG-2 Resume sync", "Fixes TNG-3", "maya/tng-1-resume", json!({"state": "closed", "merged": true, "mergedAt": "2026-08-02T16:00:00Z", "updatedAt": "2026-08-02T16:00:00Z"}))).await;
    assert_eq!(out["state"], "merged", "{out}");
    assert_eq!(a.state_name("i3"), "Done");
    // Linkbacks: one comment per linked issue, as the installation.
    let posted = a.dispatch().await;
    assert_eq!(posted, 3, "TNG-1, TNG-2 and TNG-3");
    let posts = a.calls("POST", "/comments");
    assert!(posts.iter().all(|p| p.path == "/v1/origin/repos/acme/rocket/pulls/17/comments" && p.auth == "Bearer oit_installation_token"), "{posts:?}");
    assert!(posts.iter().any(|p| p.body["body"] == "[TNG-3 Issue 3](http://tangent.test/issue/TNG-3)\n\n> Details of issue 3."));
    assert_eq!(a.calls("POST", "/access_tokens").len(), 1, "the installation token is cached");
    assert_eq!(a.dispatch().await, 0);
    // Writes carry the connector's own id.
    let client: String = a.store.with_conn(|c| c.query_row("SELECT client_id FROM ops WHERE entity = 'attachments' AND json_extract(data, '$.metadata.provider') = 'origin' ORDER BY seq LIMIT 1", [], |r| r.get(0))).unwrap();
    assert_eq!(client, "origin");
    // Turned off by an admin: deliveries are refused again.
    a.ok("DELETE", "/api/origin/connection", Value::Null).await;
    let (s, _) = a.origin("whd_8", "pull_request.created", origin_pr("x", "", "y", json!({}))).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
}

/// Wave 25 fix: an Origin delivery must name this app (`appId`); one without it, or for another
/// app, is refused even when its signature is good.
#[tokio::test]
async fn origin_deliveries_must_name_the_app() {
    let a = app().await;
    a.enable_origin().await;
    let payload = origin_pr("Resume sync", "", "maya/tng-1-resume", json!({}));
    let event = |app: Option<&str>| {
        let mut e = json!({"deliveryId": "x", "installationId": "i_01acme", "event": {"id": "evt_x", "type": "pull_request.created", "eventTime": "2026-12-01T10:00:00Z", "payload": payload.clone()}});
        if let Some(app) = app {
            e["appId"] = json!(app);
        }
        e
    };
    let (s, v) = a.origin_envelope("whd_noapp", "pull_request.created", event(None)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "no appId: {v}");
    let (s, v) = a.origin_envelope("whd_other", "pull_request.created", event(Some("app_someone_else"))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "another app: {v}");
    assert!(a.links("i1").is_empty());
    let (s, v) = a.origin_envelope("whd_ours", "pull_request.created", event(Some(APP_ID))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["linked"][0]["issue"], "TNG-1");
}
