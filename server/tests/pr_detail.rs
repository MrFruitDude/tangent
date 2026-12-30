//! The PR view's proxy endpoints (`pr_detail.rs`, wave 13 `pr-detail`): activity, checks,
//! inline threads, reactions, verdicts, merging with the bypass confirm, the merge method
//! preference, GitHub labels, stacks, agent attribution, risk scores and metadata blocks.
//! Every call goes to a local mock of GitHub's REST and GraphQL APIs that records each request,
//! so the tests assert the exact outbound calls and which token (the person's user-to-server
//! token or the app installation's) made them.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::IntoResponse;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::compat::Config;
use tangent_server::github::sign;
use tangent_server::store::Mutation;
use tangent_server::{Store, github_app, router_with, seed};
use tower::ServiceExt;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

#[derive(Clone, Debug)]
struct Call {
    method: String,
    path: String,
    query: String,
    auth: String,
    accept: String,
    api_version: String,
    body: Value,
    form: String,
}

/// What the mock's GraphQL answers: the merge state, whether the viewer may bypass, the
/// repository's merge methods.
#[derive(Clone)]
struct Gh {
    merge_state: &'static str,
    admin: bool,
    squash: bool,
    merge: bool,
    rebase: bool,
    default_method: &'static str,
    /// The repository has more than one page of labels.
    many_labels: bool,
    /// #20 … #22 are a GitHub-native stack (REV-18): each carries `stack`, and merging goes
    /// through the asynchronous merge, which merges every open pull request below.
    native: bool,
}

type Calls = Arc<Mutex<Vec<Call>>>;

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

fn user(login: &str) -> Value {
    json!({"login": login, "avatar_url": format!("https://avatars.example/{login}"), "type": if login.ends_with("[bot]") { "Bot" } else { "User" }})
}

fn pr_json(number: i64, head: &str, base: &str, state: &str) -> Value {
    json!({"number": number, "title": format!("Sync step {number}"), "state": state, "draft": false, "merged_at": null,
           "html_url": format!("https://github.com/tangent-dev/tangent/pull/{number}"), "head": {"ref": head, "sha": HEAD}, "base": {"ref": base}})
}

const RISK: &str = r#"<!-- tangent:extension {"version":1,"plugins":[{"plugin":"riskScore","level":2,"sha":"0123456789abcdef0123456789abcdef01234567","explanations":["Touches the sync loop"],"areas":[{"name":"Docs","level":1},{"name":"Sync engine","level":3,"explanation":"Resume logic changed"},{"name":"Auth","level":3}]}]} -->"#;

/// #30's patch for server/src/sync.rs: old lines 40-43, new lines 40-44.
const PATCH30: &str = "@@ -40,4 +40,5 @@\n fn a() {\n-    old();\n+    new();\n+    more();\n }\n ";

/// #30's whole diff: a rename without changes, a mode change, a binary file, then a text hunk.
const DIFF30: &str = "diff --git a/docs/old-name.md b/docs/new-name.md\nsimilarity index 100%\nrename from docs/old-name.md\nrename to docs/new-name.md\ndiff --git a/scripts/run.sh b/scripts/run.sh\nold mode 100644\nnew mode 100755\ndiff --git a/assets/logo.png b/assets/logo.png\nindex 1111111..2222222 100644\nBinary files a/assets/logo.png and b/assets/logo.png differ\ndiff --git a/server/src/sync.rs b/server/src/sync.rs\nindex 3333333..4444444 100644\n--- a/server/src/sync.rs\n+++ b/server/src/sync.rs\n@@ -40,4 +40,5 @@\n fn a() {\n-    old();\n+    new();\n+    more();\n }\n \n\\ No newline at end of file\n";

async fn mock_github(gh: Arc<Mutex<Gh>>) -> (String, Calls) {
    let calls: Calls = Arc::new(Mutex::new(vec![]));
    let seen = calls.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: String| {
        let seen = seen.clone();
        let gh = gh.lock().unwrap().clone();
        async move {
            let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let path = uri.path().to_string();
            let query = uri.query().unwrap_or_default().to_string();
            let call = Call {
                method: method.to_string(),
                path: path.clone(),
                query: query.clone(),
                auth: h("authorization"),
                accept: h("accept"),
                api_version: h("x-github-api-version"),
                body: serde_json::from_str(&body).unwrap_or(Value::Null),
                form: body.clone(),
            };
            seen.lock().unwrap().push(call.clone());
            let ok = |s: StatusCode, v: Value| (s, [("content-type", "application/json")], v.to_string()).into_response();
            // A page of a paged list: `Link: rel="next"` while pages remain (GitHub's paging).
            let base = format!("http://{}", h("host"));
            let page_no: usize = query.split('&').find_map(|kv| kv.strip_prefix("page=")).and_then(|p| p.parse().ok()).unwrap_or(1);
            let paged = |items: Vec<Value>, pages: usize| {
                let mut res = ok(StatusCode::OK, Value::Array(items));
                if page_no < pages {
                    let next = format!("<{base}{path}?per_page=100&page={}>; rel=\"next\", <{base}{path}?per_page=100&page={pages}>; rel=\"last\"", page_no + 1);
                    res.headers_mut().insert("link", next.parse().unwrap());
                }
                res
            };
            if let Some(rest) = path.strip_prefix("/app/installations/") {
                return ok(StatusCode::CREATED, json!({"token": format!("ghs_inst_{}", rest.trim_end_matches("/access_tokens")), "expires_at": "2099-01-01T00:00:00Z"}));
            }
            if path == "/login/oauth/access_token" {
                return ok(StatusCode::OK, json!({"access_token": "ghu_maya_2", "refresh_token": "ghr_maya_2", "expires_in": 28800, "refresh_token_expires_in": 15897600}));
            }
            let me = if call.auth.starts_with("Bearer ghu_maya") { "maya" } else if call.auth.starts_with("Bearer ghs_inst_") { "tangent-app[bot]" } else { return ok(StatusCode::UNAUTHORIZED, json!({"message": "Bad credentials"})) };
            let r = "/repos/tangent-dev/tangent";
            if path == "/graphql" {
                let q = call.body["query"].as_str().unwrap_or_default();
                if q.contains("mergeStateStatus") {
                    return ok(StatusCode::OK, json!({"data": {"repository": {
                        "mergeCommitAllowed": gh.merge, "squashMergeAllowed": gh.squash, "rebaseMergeAllowed": gh.rebase, "viewerDefaultMergeMethod": gh.default_method,
                        "pullRequest": {"state": "OPEN", "isDraft": false, "mergeable": "MERGEABLE", "mergeStateStatus": gh.merge_state, "reviewDecision": "CHANGES_REQUESTED",
                            "viewerCanMergeAsAdmin": gh.admin && me == "maya", "baseRefName": "feat/sync-1", "headRefOid": HEAD,
                            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "FAILURE", "contexts": {"nodes": [
                                {"__typename": "CheckRun", "name": "ci/test", "status": "COMPLETED", "conclusion": "FAILURE", "detailsUrl": "https://ci.example/1", "isRequired": true},
                                {"__typename": "CheckRun", "name": "ci/lint", "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": "https://ci.example/2", "isRequired": true},
                                {"__typename": "StatusContext", "context": "deploy/preview", "state": "PENDING", "targetUrl": "https://preview.example", "isRequired": false}
                            ]}}}}]}}}}}));
                }
                if q.contains("reviewThreads") {
                    return ok(StatusCode::OK, json!({"data": {"repository": {"pullRequest": {
                        "history": {"totalCount": 1, "nodes": [{"commit": {"oid": HEAD, "messageHeadline": "Resume after sleep", "committedDate": "2026-12-08T09:10:00Z", "url": "https://github.com/k/1", "author": {"name": "Lee", "user": {"login": "lee", "avatarUrl": null}}}}]},
                        "reviewThreads": {"nodes": [{"isResolved": true, "comments": {"nodes": [{"databaseId": 501}]}}]}}}}}));
                }
                if q.contains("pullRequests(states: OPEN") {
                    let open = |number: i64, head: &str, base: &str, fork: bool| json!({"number": number, "title": format!("Sync step {number}"), "isDraft": false, "isCrossRepository": fork, "headRefName": head, "baseRefName": base, "url": format!("https://github.com/tangent-dev/tangent/pull/{number}")});
                    // #40 and #41 are releases between the long-lived branches, both ways; #42 is a
                    // fork's branch with the same name as the one #22 is based on.
                    return ok(StatusCode::OK, json!({"data": {"repository": {"defaultBranchRef": {"name": "main"}, "pullRequests": {"nodes": [
                        open(42, "feat/other", "feat/sync-2", true), open(40, "develop", "main", false), open(41, "main", "develop", false),
                        open(22, "feat/sync-3", "feat/sync-2", false), open(21, "feat/sync-2", "feat/sync-1", false), open(20, "feat/sync-1", "main", false),
                        open(43, "feat/loop-a", "feat/loop-b", false), open(44, "feat/loop-b", "feat/loop-a", false), open(45, "feat/solo", "develop", false)
                    ]}}}}));
                }
                if q.contains("p20: pullRequest") {
                    return ok(StatusCode::OK, json!({"data": {"repository": {
                        "p20": {"reviewDecision": "APPROVED", "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]}},
                        "p21": {"reviewDecision": "CHANGES_REQUESTED", "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "FAILURE"}}}]}},
                        "p22": {"reviewDecision": "REVIEW_REQUIRED", "commits": {"nodes": [{"commit": {"statusCheckRollup": null}}]}}}}}));
                }
                return ok(StatusCode::OK, json!({"errors": [{"message": "unknown query"}]}));
            }
            // #30: a busy pull request. 1,200 conversation comments in 12 pages, 120 reviews in
            // 2, 105 review threads in 2; its changed files and its diff.
            let n30 = |start: usize, count: usize| (start..start + count).collect::<Vec<usize>>();
            match (method.as_str(), path.strip_prefix(r).unwrap_or(&path)) {
                ("GET", "/pulls/30") if call.accept.contains("diff") => return (StatusCode::OK, [("content-type", "text/plain")], DIFF30.to_string()).into_response(),
                ("GET", "/pulls/30") => {
                    let mut p = pr_json(30, "feat/busy", "main", "open");
                    p["user"] = user("lee");
                    return ok(StatusCode::OK, p);
                }
                ("GET", "/issues/30/comments") => {
                    let items = n30((page_no - 1) * 100, 100).into_iter().map(|i| json!({"id": 100_000 + i, "user": user("kim"), "body": format!("comment {i}"), "created_at": format!("2026-12-08T10:{:02}:{:02}Z", i / 60 % 60, i % 60), "reactions": {}})).collect();
                    return paged(items, 12);
                }
                ("GET", "/pulls/30/reviews") => {
                    let count = if page_no == 1 { 100 } else { 20 };
                    let items = n30((page_no - 1) * 100, count).into_iter().map(|i| json!({"id": 200_000 + i, "user": user("ana"), "state": "APPROVED", "body": "", "submitted_at": "2026-12-08T13:00:00Z"})).collect();
                    return paged(items, 2);
                }
                ("GET", "/pulls/30/comments") => {
                    let count = if page_no == 1 { 100 } else { 5 };
                    let items = n30((page_no - 1) * 100, count).into_iter().map(|i| json!({"id": 300_000 + i, "user": user("kim"), "body": "nit", "path": "server/src/sync.rs", "line": 41, "side": "RIGHT", "position": 2, "created_at": "2026-12-08T10:30:00Z", "reactions": {}})).collect();
                    return paged(items, 2);
                }
                ("GET", "/labels") if gh.many_labels => {
                    let count = if page_no == 1 { 100 } else { 30 };
                    let items = n30((page_no - 1) * 100, count).into_iter().map(|i| json!({"name": format!("label-{i}"), "color": "ededed", "description": null})).collect();
                    return paged(items, 2);
                }
                ("GET", "/pulls/30/files") => {
                    return ok(StatusCode::OK, json!([
                        {"filename": "server/src/sync.rs", "status": "modified", "changes": 3, "patch": PATCH30},
                        {"filename": "assets/logo.png", "status": "modified", "changes": 0},
                        {"filename": "docs/new-name.md", "previous_filename": "docs/old-name.md", "status": "renamed", "changes": 0}
                    ]));
                }
                ("GET", "/pulls/43") => return ok(StatusCode::OK, pr_json(43, "feat/loop-a", "feat/loop-b", "open")),
                ("GET", "/pulls/45") => return ok(StatusCode::OK, pr_json(45, "feat/solo", "develop", "open")),
                ("POST", "/pulls/30/comments") => return ok(StatusCode::CREATED, json!({"id": 3001, "body": call.body["body"], "user": user(me), "created_at": "2026-12-09T12:00:00Z", "reactions": {}})),
                // Reactions on a comment: kim's and maya's +1 on 301; none on 502.
                ("GET", p) if p.ends_with("/issues/comments/301/reactions") => {
                    let all = vec![json!({"id": 91, "content": "+1", "user": user("kim")}), json!({"id": 92, "content": "+1", "user": user("maya")}), json!({"id": 93, "content": "heart", "user": user("maya")})];
                    let want = query.split('&').find_map(|kv| kv.strip_prefix("content=")).map(|c| c.replace("%2B", "+"));
                    return ok(StatusCode::OK, Value::Array(all.into_iter().filter(|r| want.as_deref().is_none_or(|w| r["content"] == w)).collect()));
                }
                ("GET", p) if p.ends_with("/reactions") => return ok(StatusCode::OK, json!([])),
                ("DELETE", p) if p.contains("/reactions/") => return (StatusCode::NO_CONTENT, [("content-type", "application/json")], String::new()).into_response(),
                _ => {}
            }
            let created = |id: i64| json!({"id": id, "body": call.body["body"], "user": user(me), "created_at": "2026-12-09T12:00:00Z", "html_url": format!("https://github.com/c/{id}"), "reactions": {}});
            match (method.as_str(), path.strip_prefix(r).unwrap_or(&path)) {
                ("GET", "/pulls/21") => {
                    let mut p = pr_json(21, "feat/sync-2", "feat/sync-1", "open");
                    p["user"] = user("lee");
                    p["body"] = json!(format!("Resume after sleep.\n\n{RISK}"));
                    p["labels"] = json!([{"name": "bug", "color": "d73a4a"}]);
                    p["additions"] = json!(42);
                    p["deletions"] = json!(7);
                    p["changed_files"] = json!(3);
                    p["created_at"] = json!("2026-12-08T09:00:00Z");
                    p["updated_at"] = json!("2026-12-08T09:30:00Z");
                    p["requested_reviewers"] = json!([user("maya")]);
                    if gh.native {
                        p["stack"] = json!({"id": 7, "number": 7, "position": 2, "size": 3, "base": {"ref": "main", "sha": "b0b0"}});
                    }
                    ok(StatusCode::OK, p)
                }
                ("GET", "/issues/21/comments") => ok(StatusCode::OK, json!([
                    {"id": 301, "user": user("kim"), "body": "Can we keep the old path behind a flag?", "created_at": "2026-12-08T10:00:00Z", "html_url": "https://github.com/c/301", "reactions": {"+1": 2, "heart": 0, "total_count": 2}},
                    {"id": 302, "user": user("lee"), "body": "Added the flag.\n<!-- tangent:extension {\"version\":1,\"plugins\":[{\"plugin\":\"onBehalfOf\",\"agent\":\"claude\",\"model\":\"claude-opus-5-5\"}]} -->", "created_at": "2026-12-08T11:00:00Z", "html_url": "https://github.com/c/302", "reactions": {}},
                    {"id": 303, "user": user("risk-bot[bot]"), "body": "<!-- linear:extension {\"version\":1,\"plugins\":[{\"plugin\":\"riskScore\",\"level\":4,\"sha\":\"ffffffffffffffffffffffffffffffffffffffff\"}]} -->", "created_at": "2026-12-08T12:00:00Z", "html_url": "https://github.com/c/303", "reactions": {}}
                ])),
                ("GET", "/pulls/21/reviews") => ok(StatusCode::OK, json!([
                    {"id": 9001, "user": user("kim"), "state": "CHANGES_REQUESTED", "body": "One thing in the resume path.", "submitted_at": "2026-12-08T10:30:00Z", "html_url": "https://github.com/r/9001"},
                    {"id": 9002, "user": user("kim"), "state": "COMMENTED", "body": "", "submitted_at": "2026-12-08T11:30:00Z", "html_url": "https://github.com/r/9002"},
                    {"id": 9003, "user": user("ana"), "state": "PENDING", "body": "draft", "submitted_at": null},
                    {"id": 9004, "user": user("ana"), "state": "APPROVED", "body": "", "submitted_at": "2026-12-08T13:00:00Z", "html_url": "https://github.com/r/9004"}
                ])),
                ("GET", "/pulls/21/comments") => ok(StatusCode::OK, json!([
                    {"id": 501, "pull_request_review_id": 9001, "user": user("kim"), "body": "This resumes before the socket is open.", "path": "server/src/sync.rs", "line": 42, "side": "RIGHT", "position": 5, "diff_hunk": "@@ -40,3 +40,5 @@\n+        self.socket.resume(since);", "commit_id": HEAD, "created_at": "2026-12-08T10:30:00Z", "html_url": "https://github.com/c/501", "reactions": {"eyes": 1}},
                    {"id": 502, "pull_request_review_id": 9002, "in_reply_to_id": 501, "user": user("lee"), "body": "Moved it after connect.", "path": "server/src/sync.rs", "line": 42, "side": "RIGHT", "position": 5, "commit_id": HEAD, "created_at": "2026-12-08T11:30:00Z", "html_url": "https://github.com/c/502", "reactions": {}}
                ])),
                ("GET", "/labels") => ok(StatusCode::OK, json!([{"name": "bug", "color": "d73a4a", "description": "Something is broken"}, {"name": "perf", "color": "0e8a16", "description": null}, {"name": "needs review", "color": "fbca04", "description": null}])),
                ("GET", "/stacks/7") => ok(StatusCode::OK, json!({"number":7, "pull_requests":[
                    pr_json(20, "feat/sync-1", "main", "open"), pr_json(21, "feat/sync-2", "feat/sync-1", "open"), pr_json(22, "feat/sync-3", "feat/sync-2", "open")
                ]})),
                ("PUT", "/pulls/21/merge-async") => ok(StatusCode::ACCEPTED, json!({"status": "pending", "details": {"message": "Merge requested", "uuid": "9b1f0c2e-merge", "merge_method": call.body["merge_method"], "merge_action": "default", "expected_head_sha": HEAD, "bypass_rules": call.body["bypass_rules"]}})),
                ("GET", "/pulls/21/merge-async/9b1f0c2e-merge") => ok(StatusCode::OK, json!({"status": "merged", "details": {"message": "Merged", "sha": "cafe1234"}})),
                ("POST", "/issues/21/comments") => ok(StatusCode::CREATED, created(310)),
                ("POST", "/pulls/21/comments/501/replies") => ok(StatusCode::CREATED, created(510)),
                ("POST", "/pulls/21/comments") => ok(StatusCode::CREATED, created(511)),
                ("POST", p) if p.ends_with("/reactions") => ok(StatusCode::CREATED, json!({"id": 77, "content": call.body["content"], "user": user(me)})),
                ("POST", "/pulls/21/reviews") => ok(StatusCode::OK, json!({"id": 9100, "state": match call.body["event"].as_str() { Some("APPROVE") => "APPROVED", Some("REQUEST_CHANGES") => "CHANGES_REQUESTED", _ => "COMMENTED" }, "body": call.body["body"], "user": user(me)})),
                ("PUT", "/pulls/21/merge") => ok(StatusCode::OK, json!({"merged": true, "sha": "feedface", "message": "Pull Request successfully merged"})),
                ("POST", "/issues/21/labels") => ok(StatusCode::OK, json!([{"name": "bug", "color": "d73a4a"}, {"name": "perf", "color": "0e8a16"}])),
                ("DELETE", "/issues/21/labels/bug") => ok(StatusCode::OK, json!([{"name": "perf", "color": "0e8a16"}])),
                _ => ok(StatusCode::NOT_FOUND, json!({"message": "Not Found"})),
            }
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
    maya: String,
    token: String,
    maya_token: String,
    guest_token: String,
    calls: Calls,
    gh: Arc<Mutex<Gh>>,
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

const PR: &str = "/api/github/pr/tangent-dev/tangent/21";

/// Ada (owner, no GitHub account connected: Tangent acts as the app for her), Maya (a member
/// whose user-to-server token is connected), a guest, the github.com app on the mock with
/// tangent-dev installed and code access on for tangent-dev/tangent.
async fn app() -> App {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let maya = store.create_user("Maya Member", Some("maya@example.com"), "#654321").unwrap();
    tangent_server::auth::set_role(&store, &maya, "member").unwrap();
    let guest = store.create_user("Gus Guest", Some("gus@example.com"), "#999999").unwrap();
    tangent_server::auth::set_role(&store, &guest, "guest").unwrap();
    let token = store.create_token(&admin, "test").unwrap();
    let maya_token = store.create_token(&maya, "test").unwrap();
    let guest_token = store.create_token(&guest, "test").unwrap();
    seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let gh = Arc::new(Mutex::new(Gh { merge_state: "BLOCKED", admin: true, squash: true, merge: true, rebase: false, default_method: "MERGE", many_labels: false, native: false }));
    let (api, calls) = mock_github(gh.clone()).await;
    let mut config = Config::new("http://tangent.test");
    config.github_webhook_secret = Some("whsec".into());
    let router = router_with(store.clone(), config);
    github_app::start(&store);
    let a = App { router, store, maya, token, maya_token, guest_token, calls, gh };
    a.ok("PUT", "/api/github/hosts", json!({"kind": "github", "app_id": "424242", "app_slug": "tangent-app", "private_key": key_pem(), "webhook_secret": "whsec", "client_id": "Iv1.client", "client_secret": "oauth-secret", "api_url": api}), None).await;
    let fixture: Value = serde_json::from_slice(&std::fs::read(format!("{}/tests/fixtures/github/installation_created.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
    let body = serde_json::to_vec(&fixture).unwrap();
    let req = Request::post("/api/github/webhook").header("content-type", "application/json").header("x-github-event", "installation").header("x-hub-signature-256", sign("whsec", &body)).body(Body::from(body)).unwrap();
    assert_eq!(a.router.clone().oneshot(req).await.unwrap().status(), StatusCode::OK);
    a.ok("PUT", "/api/github/code-access", json!({"repo": "tangent-dev/tangent", "enabled": true}), None).await;
    // Maya's user-to-server token, as linking her GitHub account through the app keeps it.
    let (s, v) = a.http("POST", "/api/integrations/connections", Some(json!({"scope": "user", "provider": "github_user", "account": "github.com", "credentials": {"access_token": "ghu_maya", "login": "maya"}})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert!(!v.to_string().contains("ghu_maya"), "the token never comes back: {v}");
    a.clear();
    a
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

    async fn ok(&self, method: &str, path: &str, body: Value, token: Option<&str>) -> Value {
        let (s, v) = self.http(method, path, Some(body), token).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    async fn maya(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.http(method, path, Some(body), Some(&self.maya_token)).await
    }

    fn calls(&self, method: &str, contains: &str) -> Vec<Call> {
        self.calls.lock().unwrap().iter().filter(|c| c.method == method && format!("{}?{}", c.path, c.query).contains(contains)).cloned().collect()
    }

    fn writes(&self) -> Vec<Call> {
        self.calls.lock().unwrap().iter().filter(|c| c.method != "GET" && c.path != "/graphql" && !c.path.contains("access_tokens")).cloned().collect()
    }

    fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }
}

/// REV-08 / REV-18 / REV-32 / REV-33 / REV-34: one read gives the conversation (comments and
/// reviews in time order, threads with replies and reactions), overall and per-check status,
/// the inferred stack with each member's review and check state, agent attribution, and the
/// risk score from the description's metadata block. It reads as Maya through her own token.
#[tokio::test]
async fn rev08_detail_reads_activity_checks_stack_and_metadata() {
    let a = app().await;
    let (s, v) = a.maya("GET", PR, json!(null)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["title"], "Sync step 21");
    assert_eq!(v["acting_as"], json!({"mode": "user", "login": "maya"}));
    assert_eq!(v["can"]["review"], true);
    // Outbound REST, as Maya, with GitHub's headers.
    let pr = a.calls("GET", "/repos/tangent-dev/tangent/pulls/21?").pop().unwrap();
    assert_eq!(pr.auth, "Bearer ghu_maya");
    assert_eq!(pr.accept, "application/vnd.github+json");
    assert_eq!(pr.api_version, "2022-11-28");
    for p in ["/issues/21/comments", "/pulls/21/reviews", "/pulls/21/comments", "/repos/tangent-dev/tangent/labels"] {
        assert_eq!(a.calls("GET", p).len(), 1, "{p}");
    }
    // Outbound GraphQL: readiness, the timeline and the open pull requests at once, then the stack's members.
    let gql = a.calls("POST", "/graphql");
    assert_eq!(gql.len(), 4);
    let ready = gql.iter().find(|c| c.body["query"].as_str().unwrap().contains("mergeStateStatus")).unwrap();
    assert_eq!(ready.body["variables"], json!({"owner": "tangent-dev", "name": "tangent", "number": 21}));
    assert!(gql[3].body["query"].as_str().unwrap().contains("p20: pullRequest(number: 20)"));
    assert!(gql.iter().all(|c| c.auth == "Bearer ghu_maya"));
    assert_eq!(v["history"][0], json!({"sha": HEAD, "title": "Resume after sleep", "at": "2026-12-08T09:10:00Z", "url": "https://github.com/k/1", "author": {"login": "lee", "avatar_url": null}}));
    assert_eq!((v["threads"][0]["resolved"].as_bool(), v["partial"].as_bool()), (Some(true), Some(false)));
    // The activity: comments and submitted reviews in time order; the draft review and the empty
    // review that only carries a reply are not separate entries.
    let kinds: Vec<(String, String)> = v["activity"].as_array().unwrap().iter().map(|e| (e["kind"].as_str().unwrap().into(), e["id"].to_string())).collect();
    assert_eq!(kinds, [("comment", "301"), ("review", "9001"), ("comment", "302"), ("comment", "303"), ("review", "9004")].map(|(k, i)| (k.to_string(), i.to_string())));
    let review = &v["activity"][1];
    assert_eq!(review["state"], "CHANGES_REQUESTED");
    assert_eq!(review["threads"], json!([501]));
    assert_eq!(v["activity"][0]["reactions"], json!({"+1": 2}));
    // REV-32: the agent that wrote 302 for lee; REV-34: 303 holds only a block and is hidden.
    assert_eq!(v["activity"][2]["on_behalf_of"], json!({"agent": "claude", "raw_agent": "claude", "model": "claude-opus-5-5"}));
    assert_eq!(v["activity"][2]["hidden"], false);
    assert_eq!(v["activity"][3]["hidden"], true);
    // REV-10: the thread on a code line, with its reply and reactions.
    let th = &v["threads"][0];
    assert_eq!((th["id"].as_i64(), th["path"].as_str(), th["line"].as_i64(), th["side"].as_str()), (Some(501), Some("server/src/sync.rs"), Some(42), Some("RIGHT")));
    assert_eq!(th["comments"].as_array().unwrap().len(), 2);
    assert_eq!(th["comments"][1]["body"], "Moved it after connect.");
    assert_eq!(th["comments"][0]["reactions"], json!({"eyes": 1}));
    assert!(th["diff_hunk"].as_str().unwrap().contains("socket.resume"));
    // Checks: overall failure, each check with whether it is required.
    assert_eq!(v["checks"]["state"], "failure");
    assert_eq!((v["checks"]["passed"].as_i64(), v["checks"]["failed"].as_i64(), v["checks"]["pending"].as_i64()), (Some(1), Some(1), Some(1)));
    assert_eq!(v["checks"]["items"][0], json!({"name": "ci/test", "state": "failure", "required": true, "url": "https://ci.example/1"}));
    // REV-18: #20 (into main) ← #21 (me) ← #22, with each one's review and checks.
    let stack = &v["stack"];
    assert_eq!(stack["position"], 1);
    assert_eq!(stack["items"].as_array().unwrap().iter().map(|i| i["number"].as_i64().unwrap()).collect::<Vec<_>>(), [20, 21, 22]);
    assert_eq!(stack["items"][1]["current"], true);
    assert_eq!((stack["items"][0]["review"].as_str(), stack["items"][0]["checks"].as_str()), (Some("APPROVED"), Some("success")));
    assert_eq!(stack["items"][2]["checks"], "none");
    assert!(a.calls("GET", "/pulls?").is_empty(), "the chain comes from one list, not a call per member");
    // REV-33: the description's score for this head; 303's score is for another revision.
    let risk = &v["risk"];
    assert_eq!(risk["level"], 3, "raised to the highest area");
    assert_eq!(risk["title"], "High risk");
    assert_eq!(risk["explanations"], json!(["Touches the sync loop"]));
    assert_eq!(risk["areas"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Sync engine", "Auth", "Docs"]);
    assert_eq!(risk["reporter"]["login"], "lee");
    assert_eq!(v["labels"], json!([{"name": "bug", "color": "d73a4a"}]));
    assert_eq!(v["repo_labels"].as_array().unwrap().len(), 3);
}

/// Without a connected account Tangent reads as the app installation; guests get nothing; and
/// with code access off only people with their own GitHub sign-in read on, as themselves.
#[tokio::test]
async fn rev08_reads_as_the_app_and_respects_access() {
    let a = app().await;
    let v = a.ok("GET", PR, json!(null), None).await;
    assert_eq!(v["acting_as"]["mode"], "app");
    assert_eq!(v["can"], json!({"comment": true, "review": false, "merge": false, "react": false, "labels": false}));
    assert_eq!(v["merge"]["can_bypass"], false, "bypassing is the person's right, not the app's");
    assert!(a.calls("GET", "/pulls/21?").iter().all(|c| c.auth == "Bearer ghs_inst_4100"));
    let (s, _) = a.http("GET", PR, None, Some(&a.guest_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    a.ok("PUT", "/api/github/code-access", json!({"repo": "tangent-dev/tangent", "enabled": false}), None).await;
    a.clear();
    let (s, v) = a.http("GET", PR, None, None).await;
    assert_eq!((s, &v["error"]["code"]), (StatusCode::FORBIDDEN, &json!("github_not_connected")), "{v}");
    assert!(a.calls.lock().unwrap().is_empty(), "no call to GitHub");
    let (s, v) = a.maya("GET", PR, json!(null)).await;
    assert_eq!((s, &v["acting_as"]["mode"]), (StatusCode::OK, &json!("user")), "{v}");
    assert!(a.calls.lock().unwrap().iter().all(|c| c.auth == "Bearer ghu_maya"), "GitHub decides what Maya sees");
    // What GitHub doesn't show her says so.
    let (s, v) = a.maya("GET", "/api/github/pr/nobody/else/1", json!(null)).await;
    assert_eq!((s, &v["error"]["code"]), (StatusCode::NOT_FOUND, &json!("github_no_access")), "{v}");
}

/// REV-10: new threads on a diff line, replies and emoji reactions are written to GitHub as
/// Maya. Ada, without a connected account, can still reply: the app posts it with her name.
#[tokio::test]
async fn rev10_inline_threads_replies_and_reactions_are_mirrored() {
    let a = app().await;
    let (s, v) = a.maya("POST", &format!("{PR}/review-comments"), json!({"body": "Should this retry?", "path": "server/src/sync.rs", "line": 44})).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let post = a.calls("POST", "/pulls/21/comments").into_iter().find(|c| !c.path.contains("replies")).unwrap();
    assert_eq!(post.body, json!({"body": "Should this retry?", "commit_id": HEAD, "path": "server/src/sync.rs", "line": 44, "side": "RIGHT"}));
    assert_eq!(post.auth, "Bearer ghu_maya");
    let (s, _) = a.maya("POST", &format!("{PR}/review-comments"), json!({"body": "Agreed.", "in_reply_to": 501})).await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(a.calls("POST", "/pulls/21/comments/501/replies")[0].body, json!({"body": "Agreed."}));
    let (s, _) = a.maya("POST", &format!("{PR}/reactions"), json!({"comment_id": 502, "kind": "review_comment", "content": "heart"})).await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(a.calls("POST", "/repos/tangent-dev/tangent/pulls/comments/502/reactions")[0].body, json!({"content": "heart"}));
    let (s, _) = a.maya("POST", &format!("{PR}/reactions"), json!({"comment_id": 301, "kind": "comment", "content": "+1"})).await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(a.calls("POST", "/repos/tangent-dev/tangent/issues/comments/301/reactions").len(), 1);
    let (s, _) = a.maya("POST", &format!("{PR}/reactions"), json!({"comment_id": 301, "kind": "comment", "content": "party"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = a.maya("POST", &format!("{PR}/review-comments"), json!({"body": "x", "path": "../etc/passwd", "line": 1})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // A conversation comment too.
    let (s, _) = a.maya("POST", &format!("{PR}/comments"), json!({"body": "Thanks!"})).await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(a.calls("POST", "/issues/21/comments")[0].body, json!({"body": "Thanks!"}));
    // Ada: the app replies for her, named; it does not react for her.
    a.clear();
    a.ok("POST", &format!("{PR}/review-comments"), json!({"body": "Looks right.", "in_reply_to": 501}), None).await;
    let reply = a.calls("POST", "/replies").pop().unwrap();
    assert_eq!(reply.auth, "Bearer ghs_inst_4100");
    assert_eq!(reply.body["body"], "Looks right.\n\n_— Ada Admin (via Tangent)_");
    let (s, v) = a.http("POST", &format!("{PR}/reactions"), Some(json!({"comment_id": 502, "kind": "review_comment", "content": "heart"})), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("Connect GitHub in Settings"));
    assert!(a.calls("POST", "/reactions").is_empty());
}

/// REV-11: approve, request changes and comment reviews go to GitHub as Maya's verdicts.
#[tokio::test]
async fn rev11_review_verdicts_are_submitted_as_the_person() {
    let a = app().await;
    let (s, v) = a.maya("POST", &format!("{PR}/reviews"), json!({"event": "approve"})).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["state"], "APPROVED");
    let (s, _) = a.maya("POST", &format!("{PR}/reviews"), json!({"event": "request_changes"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "changes need a reason");
    a.maya("POST", &format!("{PR}/reviews"), json!({"event": "request_changes", "body": "Please add a test."})).await;
    a.maya("POST", &format!("{PR}/reviews"), json!({"event": "comment", "body": "Nice cleanup."})).await;
    let bodies: Vec<Value> = a.calls("POST", "/pulls/21/reviews").iter().map(|c| c.body.clone()).collect();
    assert_eq!(bodies, [json!({"event": "APPROVE"}), json!({"event": "REQUEST_CHANGES", "body": "Please add a test."}), json!({"event": "COMMENT", "body": "Nice cleanup."})]);
    assert!(a.calls("POST", "/pulls/21/reviews").iter().all(|c| c.auth == "Bearer ghu_maya"));
    let (s, _) = a.http("POST", &format!("{PR}/reviews"), Some(json!({"event": "approve"})), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "the app never approves for someone");
    assert_eq!(a.calls("POST", "/pulls/21/reviews").len(), 3);
    let audit: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type = 'github.pr_review'", [], |r| r.get(0))).unwrap();
    assert_eq!(audit, 3);
}

/// The stack never comes back to a pull request it holds (two that point at each other), and a
/// pull request into `develop` is not stacked on the release from `develop` to `main`.
#[tokio::test]
async fn an_inferred_stack_ends_at_long_lived_branches_and_never_loops() {
    let a = app().await;
    let (_, v) = a.maya("GET", "/api/github/pr/tangent-dev/tangent/45", json!(null)).await;
    assert_eq!((v["number"].as_i64(), &v["stack"]), (Some(45), &Value::Null), "{v}");
    let (_, v) = a.maya("GET", "/api/github/pr/tangent-dev/tangent/43", json!(null)).await;
    assert_eq!(v["stack"]["items"].as_array().unwrap().iter().map(|i| i["number"].as_i64().unwrap()).collect::<Vec<_>>(), [44, 43]);
}

/// `part=summary`: one call to GitHub gives a page with nothing yet its title, description and
/// size; what it hasn't read says so instead of reading as "no checks" or "can't merge".
#[tokio::test]
async fn the_summary_part_takes_one_call() {
    let a = app().await;
    let (s, v) = a.maya("GET", &format!("{PR}?part=summary"), json!(null)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["partial"].as_bool(), v["title"].as_str(), v["additions"].as_i64()), (Some(true), Some("Sync step 21"), Some(42)));
    assert!(v["body"].as_str().unwrap().starts_with("Resume after sleep."));
    assert_eq!(a.calls.lock().unwrap().len(), 1);
}

/// Images of a private pull request go through Tangent: signed in only, GitHub's addresses only.
#[tokio::test]
async fn media_is_only_read_from_github() {
    let a = app().await;
    let path = format!("{PR}/media?url=https%3A%2F%2Fexample.com%2Fa.png");
    assert_eq!(a.maya("GET", &path, json!(null)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(a.http("GET", &path, None, Some("nobody")).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(a.http("GET", &path, None, Some(&a.guest_token)).await.0, StatusCode::FORBIDDEN);
    assert!(a.calls.lock().unwrap().is_empty());
}

/// REV-18: a GitHub-native stack reads as native with its size; merging a pull request in it
/// goes through GitHub's asynchronous merge, which also merges every open pull request below
/// it (here #20), says how many it affects, and is followed until GitHub reports it merged.
/// An inferred chain still merges each pull request on its own.
#[tokio::test]
async fn rev18_native_stacks_merge_downward_in_one_action() {
    let a = app().await;
    a.gh.lock().unwrap().merge_state = "CLEAN";
    let v = a.maya("GET", PR, json!(null)).await.1;
    assert_eq!((v["stack"]["kind"].as_str(), v["stack"]["merge_affects"].as_i64()), (Some("inferred"), None), "{}", v["stack"]);
    a.gh.lock().unwrap().native = true;
    let v = a.maya("GET", PR, json!(null)).await.1;
    let stack = &v["stack"];
    assert_eq!(stack["kind"], "native", "{stack}");
    assert_eq!(stack["size"], 3);
    assert_eq!(stack["merge_affects"], 2, "#21 and the open #20 below it");
    assert_eq!(stack["merge_numbers"], json!([20, 21]));

    a.clear();
    for request in [json!({"method": "squash"}), json!({"method": "squash", "merge_numbers": [21]})] {
        let (s, _) = a.maya("PUT", &format!("{PR}/merge"), request).await;
        assert_eq!(s, StatusCode::CONFLICT);
    }
    assert!(a.calls("PUT", "/pulls/21/merge-async").is_empty());
    let (s, out) = a.maya("PUT", &format!("{PR}/merge"), json!({"method": "squash", "merge_numbers": [20,21]})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{out}");
    assert_eq!((out["async"].as_bool(), out["status"].as_str(), out["uuid"].as_str(), out["affects"].as_i64()), (Some(true), Some("pending"), Some("9b1f0c2e-merge"), Some(2)), "{out}");
    assert!(a.calls("PUT", "/pulls/21/merge?").is_empty() && a.calls("PUT", "/pulls/21/merge-async").len() == 1, "the synchronous merge does not take stacks");
    let put = a.calls("PUT", "/pulls/21/merge-async").pop().unwrap();
    assert_eq!(put.body, json!({"merge_method": "squash", "sha": HEAD, "merge_action": "default", "bypass_rules": false}));
    assert_eq!(put.auth, "Bearer ghu_maya");
    // Following GitHub's progress.
    let (s, p) = a.maya("GET", &format!("{PR}/merge-async/9b1f0c2e-merge"), json!(null)).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!((p["status"].as_str(), p["sha"].as_str(), p["done"].as_bool()), (Some("merged"), Some("cafe1234"), Some(true)), "{p}");
    let audit: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type = 'github.pr_merge_requested' AND json_extract(data, '$.stack') = 2", [], |r| r.get(0))).unwrap();
    assert_eq!(audit, 1);
}

/// REV-12: a ready pull request merges at once; a blocked one answers with the unmet
/// requirements and, for someone GitHub lets bypass, needs a second confirmed call.
#[tokio::test]
async fn rev12_merge_lists_unmet_checks_before_a_bypass() {
    let a = app().await;
    let (s, v) = a.maya("PUT", &format!("{PR}/merge"), json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["can_bypass"], true);
    assert_eq!(v["unmet"], json!(["Required check ci/test failed", "Changes were requested"]));
    assert!(a.calls("PUT", "/merge").is_empty(), "nothing merged before the confirm");
    let (s, v) = a.maya("PUT", &format!("{PR}/merge"), json!({"bypass": true})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["bypassed"], true);
    let put = a.calls("PUT", "/repos/tangent-dev/tangent/pulls/21/merge").pop().unwrap();
    assert_eq!(put.body, json!({"merge_method": "squash", "sha": HEAD}));
    assert_eq!(put.auth, "Bearer ghu_maya");
    // Someone GitHub does not let bypass cannot, even asking.
    a.gh.lock().unwrap().admin = false;
    a.clear();
    let (s, v) = a.maya("PUT", &format!("{PR}/merge"), json!({"bypass": true})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(v["can_bypass"], false);
    assert!(a.calls("PUT", "/merge").is_empty());
    // Conflicts cannot be bypassed.
    a.gh.lock().unwrap().admin = true;
    a.gh.lock().unwrap().merge_state = "DIRTY";
    let (s, v) = a.maya("PUT", &format!("{PR}/merge"), json!({"bypass": true})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(v["unmet"], json!(["The branch has conflicts with feat/sync-1"]));
    // Clean: merges straight away.
    a.gh.lock().unwrap().merge_state = "CLEAN";
    let (s, v) = a.maya("PUT", &format!("{PR}/merge"), json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["bypassed"], false);
    let detail = a.maya("GET", PR, json!(null)).await.1;
    assert_eq!(detail["merge"]["ready"], true);
    // The app never merges for someone.
    let (s, _) = a.http("PUT", &format!("{PR}/merge"), Some(json!({})), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

/// REV-13: my merge method preference (squash by default), within what the repository allows.
#[tokio::test]
async fn rev13_merge_method_preference_is_bounded_by_the_repository() {
    let a = app().await;
    a.gh.lock().unwrap().merge_state = "CLEAN";
    let v = a.maya("GET", PR, json!(null)).await.1;
    assert_eq!((v["merge"]["preference"].as_str(), v["merge"]["default"].as_str()), (Some("squash"), Some("squash")));
    assert_eq!(v["merge"]["allowed"], json!(["squash", "merge"]));
    // Rebase is off in this repository: GitHub's default for me (merge) is used instead.
    a.store.mutate(&a.maya, None, &[m("user_settings", "set-maya", "create", json!({"merge_method": "rebase"}))]).unwrap();
    let v = a.maya("GET", PR, json!(null)).await.1;
    assert_eq!((v["merge"]["preference"].as_str(), v["merge"]["default"].as_str()), (Some("rebase"), Some("merge")));
    a.maya("PUT", &format!("{PR}/merge"), json!({})).await;
    assert_eq!(a.calls("PUT", "/merge").pop().unwrap().body["merge_method"], "merge");
    let (s, v) = a.maya("PUT", &format!("{PR}/merge"), json!({"method": "rebase"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("does not allow rebase"));
    // Ask each time: no default, and merging needs a choice.
    a.store.mutate(&a.maya, None, &[m("user_settings", "set-maya", "update", json!({"merge_method": "ask"}))]).unwrap();
    let v = a.maya("GET", PR, json!(null)).await.1;
    assert_eq!(v["merge"]["default"], Value::Null);
    let (s, v) = a.maya("PUT", &format!("{PR}/merge"), json!({})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("choose how to merge"));
    a.maya("PUT", &format!("{PR}/merge"), json!({"method": "squash"})).await;
    assert_eq!(a.calls("PUT", "/merge").pop().unwrap().body["merge_method"], "squash");
    assert!(a.store.mutate(&a.maya, None, &[m("user_settings", "set-maya", "update", json!({"merge_method": "fast-forward"}))]).is_err());
}

/// REV-14: GitHub labels are applied and stripped as Maya.
#[tokio::test]
async fn rev14_github_labels_are_applied_and_stripped() {
    let a = app().await;
    let (s, v) = a.maya("PUT", &format!("{PR}/labels"), json!({"add": ["perf"], "remove": ["bug"]})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["labels"], json!([{"name": "perf", "color": "0e8a16"}]));
    assert_eq!(a.calls("POST", "/repos/tangent-dev/tangent/issues/21/labels")[0].body, json!({"labels": ["perf"]}));
    assert_eq!(a.calls("DELETE", "/repos/tangent-dev/tangent/issues/21/labels/bug").len(), 1);
    let (s, _) = a.http("PUT", &format!("{PR}/labels"), Some(json!({"add": ["perf"]})), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = a.maya("PUT", &format!("{PR}/labels"), json!({})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(a.writes().len(), 2);
}

/// An expired user-to-server token is refreshed with the app's OAuth client before use.
#[tokio::test]
async fn expired_user_tokens_are_refreshed() {
    let a = app().await;
    let (s, _) = a
        .http("POST", "/api/integrations/connections", Some(json!({"scope": "user", "provider": "github_user", "account": "github.com", "credentials": {"access_token": "ghu_maya_old", "refresh_token": "ghr_maya", "expires_at": 1, "login": "maya"}})), Some(&a.maya_token))
        .await;
    assert_eq!(s, StatusCode::CREATED);
    a.clear();
    a.maya("GET", PR, json!(null)).await;
    let refresh = a.calls("POST", "/login/oauth/access_token").pop().expect("refreshed");
    assert!(refresh.form.contains("grant_type=refresh_token") && refresh.form.contains("refresh_token=ghr_maya") && refresh.form.contains("client_id=Iv1.client"), "{}", refresh.form);
    assert!(a.calls("GET", "/pulls/21?").iter().all(|c| c.auth == "Bearer ghu_maya_2"));
    a.clear();
    a.maya("GET", PR, json!(null)).await;
    assert!(a.calls("POST", "/login/oauth/access_token").is_empty(), "the new token is kept");
}

// ---- wave 13 verifier fixes ---------------------------------------------------------------

/// A busy pull request shows everything: comments, reviews, review comments and the
/// repository's labels follow GitHub's paging (`Link: rel="next"`), up to 1,000 items each.
#[tokio::test]
async fn busy_pull_requests_read_every_page() {
    let a = app().await;
    a.gh.lock().unwrap().many_labels = true;
    let (s, v) = a.maya("GET", "/api/github/pr/tangent-dev/tangent/30", Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let activity = v["activity"].as_array().unwrap();
    let comments = activity.iter().filter(|e| e["kind"] == "comment").count();
    let reviews = activity.iter().filter(|e| e["kind"] == "review").count();
    assert_eq!(comments, 1000, "1,200 comments, capped at 1,000");
    assert_eq!(reviews, 120, "both pages of reviews");
    assert_eq!(v["threads"].as_array().unwrap().len(), 105, "both pages of review comments");
    assert_eq!(v["repo_labels"].as_array().unwrap().len(), 130, "both pages of labels");
    // Ten pages of comments read (the cap), each page asked for once, as Maya.
    let pages: Vec<Call> = a.calls("GET", "/issues/30/comments");
    assert_eq!(pages.len(), 10);
    assert!(pages.iter().all(|c| c.auth == "Bearer ghu_maya"));
    assert!(pages.iter().skip(1).enumerate().all(|(i, c)| c.query.contains(&format!("page={}", i + 2))), "{pages:?}");
}

/// Taking back my own reaction: found by its content among the comment's reactions and deleted
/// as me; asking again (none left) answers `removed: false`; without my own account, 403.
#[tokio::test]
async fn reactions_can_be_removed_as_the_person() {
    let a = app().await;
    let (s, v) = a.maya("DELETE", &format!("{PR}/reactions"), json!({"comment_id": 301, "kind": "comment", "content": "+1"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["removed"].as_bool(), v["id"].as_i64()), (Some(true), Some(92)), "Maya's +1, not Kim's: {v}");
    let del = a.calls("DELETE", "/reactions/").pop().unwrap();
    assert_eq!(del.path, "/repos/tangent-dev/tangent/issues/comments/301/reactions/92");
    assert_eq!(del.auth, "Bearer ghu_maya");
    // Nothing of mine on 502: nothing deleted.
    let (s, v) = a.maya("DELETE", &format!("{PR}/reactions"), json!({"comment_id": 502, "kind": "review_comment", "content": "heart"})).await;
    assert_eq!((s, v["removed"].as_bool()), (StatusCode::OK, Some(false)), "{v}");
    assert_eq!(a.calls("DELETE", "/reactions/").len(), 1);
    // By id, as the add returned it.
    let (s, v) = a.maya("DELETE", &format!("{PR}/reactions"), json!({"comment_id": 502, "kind": "review_comment", "reaction_id": 77})).await;
    assert_eq!((s, v["removed"].as_bool()), (StatusCode::OK, Some(true)), "{v}");
    assert_eq!(a.calls("DELETE", "/reactions/").pop().unwrap().path, "/repos/tangent-dev/tangent/pulls/comments/502/reactions/77");
    // Ada has no connected account: refused, pointing at Settings.
    let (s, v) = a.http("DELETE", &format!("{PR}/reactions"), Some(json!({"comment_id": 301, "kind": "comment", "content": "+1"})), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("Connect GitHub in Settings"), "{v}");
    assert_eq!(a.calls("DELETE", "/reactions/").len(), 2);
}

/// Diff rows: the diff endpoint also returns parsed rows in which file headers (rename, mode,
/// binary, index) are never commentable, and a new thread on a line outside the diff, a binary
/// file or a renamed-only file is refused clearly before GitHub is asked.
#[tokio::test]
async fn diff_header_lines_are_not_commentable() {
    let a = app().await;
    let (s, v) = a.http("GET", "/api/github/code/diff?repo=tangent-dev/tangent&number=30", None, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let rows = v["rows"].as_array().unwrap_or_else(|| panic!("no rows: {v}"));
    let by_text = |t: &str| rows.iter().find(|r| r["text"].as_str().is_some_and(|x| x.starts_with(t))).unwrap_or_else(|| panic!("no row {t}: {rows:?}")).clone();
    for header in ["similarity index", "rename from", "rename to", "old mode", "new mode", "Binary files", "index 3333333", "--- a/", "+++ b/", "\\ No newline"] {
        let r = by_text(header);
        assert_eq!(r["commentable"], false, "{header}: {r}");
        assert!(r["line"].is_null(), "{header}: {r}");
    }
    assert_eq!(by_text("rename to")["path"], "docs/new-name.md");
    assert_eq!(by_text("Binary files")["kind"], "header");
    let added = by_text("+    new();");
    assert_eq!((added["kind"].as_str(), added["line"].as_i64(), added["side"].as_str(), added["commentable"].as_bool()), (Some("added"), Some(41), Some("RIGHT"), Some(true)));
    let removed = by_text("-    old();");
    assert_eq!((removed["line"].as_i64(), removed["side"].as_str()), (Some(41), Some("LEFT")));
    assert_eq!(by_text(" }")["new_line"], 43);
    // Threads: on a diff line, fine; elsewhere, a clear 422 and nothing posted.
    let pr30 = "/api/github/pr/tangent-dev/tangent/30/review-comments";
    let (s, v) = a.maya("POST", pr30, json!({"body": "ok", "path": "server/src/sync.rs", "line": 41})).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (s, v) = a.maya("POST", pr30, json!({"body": "ok", "path": "server/src/sync.rs", "line": 41, "side": "LEFT"})).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    for (path, line, says) in [("server/src/sync.rs", 45, "isn't part of the diff"), ("assets/logo.png", 1, "binary"), ("docs/new-name.md", 1, "only renamed"), ("README.md", 1, "isn't changed")] {
        let (s, v) = a.maya("POST", pr30, json!({"body": "x", "path": path, "line": line})).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(says), "{path}: {v}");
    }
    assert_eq!(a.calls("POST", "/pulls/30/comments").len(), 2, "only the two lines in the diff were posted");
}
