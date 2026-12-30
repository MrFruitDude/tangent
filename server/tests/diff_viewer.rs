//! The pull request view's diff tab (`pr_changes.rs`, wave 24 `diff-viewer`): the unified diff,
//! commits and `.gitattributes` behind REV-09 / REV-22, commit ranges through GitHub's compare
//! API (REV-20), file bytes for rich previews (REV-35), and the code theme preferences
//! (REV-25 / REV-26). A local mock of GitHub records every request, so the tests assert the
//! exact outbound calls and which token made them.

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

const HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";
const BASE: &str = "0000000000000000000000000000000000000000";
const C1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const C2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const DIFF40: &str = "diff --git a/src/sync.rs b/src/sync.rs\nindex 1..2 100644\n--- a/src/sync.rs\n+++ b/src/sync.rs\n@@ -1,2 +1,2 @@\n-let a = 1;\n+let a = 2;\n same\n";
const DIFF_C2_C3: &str = "diff --git a/README.md b/README.md\nindex 3..4 100644\n--- a/README.md\n+++ b/README.md\n@@ -1 +1 @@\n-# Old\n+# New\n";
const ATTRS: &str = "tests/** review-test\ngenerated/** linguist-generated=true\n";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot-really-a-png";

/// 64 KB chunks the endless preview body has served.
static ENDLESS_SERVED: std::sync::LazyLock<Arc<std::sync::atomic::AtomicUsize>> = std::sync::LazyLock::new(|| Arc::new(std::sync::atomic::AtomicUsize::new(0)));

#[derive(Clone, Debug)]
struct Call {
    method: String,
    path: String,
    query: String,
    auth: String,
    accept: String,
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

fn commit(sha: &str, parent: &str, message: &str) -> Value {
    json!({"sha": sha, "parents": [{"sha": parent}], "author": {"login": "lee"}, "commit": {"message": message, "author": {"name": "Lee", "date": "2026-12-08T10:00:00Z"}}})
}

async fn mock_github() -> (String, Calls) {
    let calls: Calls = Arc::new(Mutex::new(vec![]));
    let seen = calls.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap| {
        let seen = seen.clone();
        async move {
            let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let path = uri.path().to_string();
            let query = uri.query().unwrap_or_default().to_string();
            let call = Call { method: method.to_string(), path: path.clone(), query: query.clone(), auth: h("authorization"), accept: h("accept") };
            seen.lock().unwrap().push(call.clone());
            let ok = |s: StatusCode, v: Value| (s, [("content-type", "application/json")], v.to_string()).into_response();
            let text = |s: &str| (StatusCode::OK, [("content-type", "text/plain")], s.to_string()).into_response();
            if let Some(rest) = path.strip_prefix("/app/installations/") {
                return ok(StatusCode::CREATED, json!({"token": format!("ghs_inst_{}", rest.trim_end_matches("/access_tokens")), "expires_at": "2099-01-01T00:00:00Z"}));
            }
            if !(call.auth.starts_with("Bearer ghu_maya") || call.auth.starts_with("Bearer ghs_inst_")) {
                return ok(StatusCode::UNAUTHORIZED, json!({"message": "Bad credentials"}));
            }
            let diff = call.accept.contains("vnd.github.diff");
            let raw = call.accept.contains("vnd.github.raw");
            match (method.as_str(), path.strip_prefix("/repos/tangent-dev/tangent").unwrap_or(&path)) {
                // #42 changes 250 files: GitHub refuses the diff in one piece and lists the files in pages.
                ("GET", "/pulls/42") if diff => ok(StatusCode::NOT_ACCEPTABLE, json!({"message": "Sorry, the diff exceeded the maximum number of files (300)."})),
                ("GET", "/pulls/42") => ok(StatusCode::OK, json!({"number": 42, "head": {"sha": HEAD, "ref": "feat/big"}, "base": {"sha": BASE, "ref": "main"}, "additions": 250, "deletions": 0, "changed_files": 250})),
                ("GET", "/pulls/42/commits") => ok(StatusCode::OK, json!([commit(HEAD, BASE, "Everything")])),
                ("GET", "/pulls/42/files") => {
                    let page: usize = query.rsplit("page=").next().and_then(|p| p.parse().ok()).unwrap_or(1);
                    let mut files: Vec<Value> = ((page - 1) * 100..(page * 100).min(250)).map(|i| json!({"filename": format!("src/{i:03}.rs"), "status": "modified", "changes": 1, "patch": "@@ -1,1 +1,2 @@\n a\n+b"})).collect();
                    if page == 1 {
                        files[0] = json!({"filename": "src/new.rs", "status": "added", "changes": 1, "patch": "@@ -0,0 +1 @@\n+x"});
                        files[1] = json!({"filename": "b.rs", "previous_filename": "a.rs", "status": "renamed", "changes": 0});
                        files[2] = json!({"filename": "logo.png", "status": "modified", "changes": 0});
                        files[3] = json!({"filename": "src/old.rs", "status": "removed", "changes": 1, "patch": "@@ -1 +0,0 @@\n-x"});
                    }
                    ok(StatusCode::OK, Value::Array(files))
                }
                ("GET", "/pulls/40") | ("GET", "/pulls/41") if diff => text(DIFF40),
                ("GET", "/pulls/40") | ("GET", "/pulls/41") => ok(StatusCode::OK, json!({"number": 40, "head": {"sha": HEAD, "ref": "feat/x"}, "base": {"sha": BASE, "ref": "main"}, "additions": 3, "deletions": 1, "changed_files": 2})),
                ("GET", "/pulls/40/commits") | ("GET", "/pulls/41/commits") => ok(StatusCode::OK, json!([
                    commit(C1, BASE, "Sync: read the seq"),
                    commit(C2, C1, "Docs: describe resume\n\nLonger body."),
                    commit(HEAD, C2, "Tests: cover resume"),
                ])),
                ("GET", p) if diff && p == format!("/compare/{C1}...{HEAD}") => text(DIFF_C2_C3),
                ("GET", "/contents/.gitattributes") if raw && query.contains("ref=") => {
                    if seen.lock().unwrap().iter().any(|c| c.path.ends_with("/pulls/41")) { (StatusCode::NOT_FOUND, "{\"message\":\"Not Found\"}").into_response() } else { text(ATTRS) }
                }
                ("GET", "/contents/assets/logo%20mark.png") if raw && query == format!("ref={HEAD}") => (StatusCode::OK, [("content-type", "application/octet-stream")], PNG.to_vec()).into_response(),
                ("GET", "/contents/assets/huge.wav") if raw => (StatusCode::OK, vec![0u8; (10 << 20) + 1]).into_response(),
                ("GET", "/pulls/40/files") => ok(StatusCode::OK, json!([
                    {"filename": "src/sync.rs", "status": "modified"},
                    {"filename": "assets/logo mark.png", "previous_filename": "assets/old logo.png", "status": "renamed"},
                    {"filename": "assets/huge.wav", "status": "added"},
                    {"filename": "assets/endless.wav", "status": "added"},
                    {"filename": "assets/missing.png", "status": "added"},
                ])),
                // A body that never ends: only a reader that stops at its limit gets an answer.
                ("GET", "/contents/assets/endless.wav") if raw => {
                    let served = ENDLESS_SERVED.clone();
                    // Throttled (32 MB/s), so a reader that never stops can't fill memory fast.
                    let chunks = futures_util::stream::unfold((), move |()| {
                        let served = served.clone();
                        async move {
                            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                            served.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            Some((Ok::<_, std::io::Error>(axum::body::Bytes::from(vec![0u8; 64 << 10])), ()))
                        }
                    });
                    (StatusCode::OK, Body::from_stream(chunks)).into_response()
                }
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
    token: String,
    maya: String,
    maya_token: String,
    guest_token: String,
    calls: Calls,
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Ada (owner, no GitHub token: reads as the app), Maya (member with her own token), a guest;
/// the github.com app on the mock, tangent-dev installed, code access on for tangent-dev/tangent.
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
    let (api, calls) = mock_github().await;
    let mut config = Config::new("http://tangent.test");
    config.github_webhook_secret = Some("whsec".into());
    let router = router_with(store.clone(), config);
    github_app::start(&store);
    let a = App { router, store, token, maya, maya_token, guest_token, calls };
    a.ok("PUT", "/api/github/hosts", json!({"kind": "github", "app_id": "424242", "app_slug": "tangent-app", "private_key": key_pem(), "webhook_secret": "whsec", "client_id": "Iv1.client", "client_secret": "oauth-secret", "api_url": api})).await;
    let fixture: Value = serde_json::from_slice(&std::fs::read(format!("{}/tests/fixtures/github/installation_created.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
    let body = serde_json::to_vec(&fixture).unwrap();
    let req = Request::post("/api/github/webhook").header("content-type", "application/json").header("x-github-event", "installation").header("x-hub-signature-256", sign("whsec", &body)).body(Body::from(body)).unwrap();
    assert_eq!(a.router.clone().oneshot(req).await.unwrap().status(), StatusCode::OK);
    a.ok("PUT", "/api/github/code-access", json!({"repo": "tangent-dev/tangent", "enabled": true})).await;
    let (s, v) = a.json("POST", "/api/integrations/connections", Some(json!({"scope": "user", "provider": "github_user", "account": "github.com", "credentials": {"access_token": "ghu_maya", "login": "maya"}})), &a.maya_token).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    a.calls.lock().unwrap().clear();
    a
}

impl App {
    async fn send(&self, method: &str, path: &str, body: Option<Value>, token: &str) -> axum::response::Response {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        self.router.clone().oneshot(req).await.unwrap()
    }

    async fn json(&self, method: &str, path: &str, body: Option<Value>, token: &str) -> (StatusCode, Value) {
        let res = self.send(method, path, body, token).await;
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.json(method, path, Some(body), &self.token).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    /// GitHub calls since the last look, without the installation-token exchanges.
    fn take(&self) -> Vec<Call> {
        let mut c = self.calls.lock().unwrap();
        let out = c.iter().filter(|c| !c.path.contains("access_tokens")).cloned().collect();
        c.clear();
        out
    }
}

const CHANGES: &str = "/api/github/pr/tangent-dev/tangent/40/changes";

#[tokio::test]
async fn rev09_changes_read_the_diff_commits_and_gitattributes_as_the_person() {
    let a = app().await;
    let (s, v) = a.json("GET", CHANGES, None, &a.maya_token).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["diff"], DIFF40);
    assert_eq!(v["truncated"], false);
    assert_eq!(v["head_sha"], HEAD);
    assert_eq!(v["base_sha"], BASE);
    assert_eq!(v["gitattributes"], ATTRS, "REV-22: the repository's attributes at the head");
    assert_eq!(v["range"], Value::Null);
    let commits = v["commits"].as_array().unwrap();
    assert_eq!(commits.len(), 3);
    assert_eq!(commits[1]["message"], "Docs: describe resume");
    assert_eq!(commits[1]["body"], "Longer body.");
    assert_eq!(commits[1]["short"], "bbbbbbb");
    assert_eq!(commits[1]["parents"], json!([C1]));
    assert_eq!(commits[1]["author"]["login"], "lee");
    let calls = a.take();
    let keys: Vec<String> = calls.iter().map(|c| format!("{} {}?{}", c.method, c.path, c.query)).collect();
    assert!(keys.contains(&"GET /repos/tangent-dev/tangent/pulls/40?".to_string()), "{keys:?}");
    assert!(keys.contains(&"GET /repos/tangent-dev/tangent/pulls/40/commits?per_page=100".to_string()), "{keys:?}");
    assert!(keys.contains(&format!("GET /repos/tangent-dev/tangent/contents/.gitattributes?ref={HEAD}")), "{keys:?}");
    assert!(calls.iter().any(|c| c.path.ends_with("/pulls/40") && c.accept == "application/vnd.github.diff"), "the diff media type");
    assert!(calls.iter().all(|c| c.auth == "Bearer ghu_maya"), "read as Maya: {calls:?}");

    // Ada has no token: the same read as the app installation.
    let (s, _) = a.json("GET", CHANGES, None, &a.token).await;
    assert_eq!(s, StatusCode::OK);
    assert!(a.take().iter().all(|c| c.auth.starts_with("Bearer ghs_inst_")));
}

/// A pull request too large for one diff is put together from its files, in GitHub's order.
#[tokio::test]
async fn a_large_pull_request_shows_its_diff_file_by_file() {
    let a = app().await;
    let (s, v) = a.json("GET", "/api/github/pr/tangent-dev/tangent/42/changes", None, &a.maya_token).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let diff = v["diff"].as_str().unwrap();
    assert_eq!((diff.matches("diff --git ").count(), v["truncated"].as_bool()), (250, Some(false)));
    for part in [
        "diff --git a/src/new.rs b/src/new.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/new.rs\n@@ -0,0 +1 @@\n+x\n",
        "diff --git a/a.rs b/b.rs\nrename from a.rs\nrename to b.rs\ndiff --git a/logo.png b/logo.png\nBinary files a/logo.png and b/logo.png differ\n",
        "deleted file mode 100644\n--- a/src/old.rs\n+++ /dev/null\n",
    ] {
        assert!(diff.contains(part), "{part}");
    }
    assert!(diff.find("src/004.rs").unwrap() < diff.find("src/249.rs").unwrap());
    let rows = tangent_server::pr_detail::diff_rows(diff);
    assert_eq!(rows.iter().filter(|r| r["kind"] == "added").count(), 247);
}

#[tokio::test]
async fn rev22_a_repository_without_gitattributes_still_shows_its_diff() {
    let a = app().await;
    let (s, v) = a.json("GET", "/api/github/pr/tangent-dev/tangent/41/changes", None, &a.maya_token).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["gitattributes"], Value::Null);
    assert_eq!(v["diff"], DIFF40);
}

#[tokio::test]
async fn rev20_a_run_of_commits_is_read_through_the_compare_api() {
    let a = app().await;
    // C2..HEAD, sent last-first: the run is put in order and compared from C2's parent.
    let (s, v) = a.json("GET", &format!("{CHANGES}?from={HEAD}&to={C2}"), None, &a.maya_token).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["range"], json!({"from": C2, "to": HEAD, "base": C1}));
    assert_eq!(v["diff"], DIFF_C2_C3);
    let calls = a.take();
    assert!(calls.iter().any(|c| c.path == format!("/repos/tangent-dev/tangent/compare/{C1}...{HEAD}") && c.accept == "application/vnd.github.diff"), "{calls:?}");
    assert!(!calls.iter().any(|c| c.path.ends_with("/pulls/40") && c.accept.contains("diff")), "not the whole pull request's diff");
    // Short SHAs work too.
    let (s, v) = a.json("GET", &format!("{CHANGES}?from=bbbbbbb&to=ccccccc"), None, &a.maya_token).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["range"]["base"], C1);
    a.take();

    // Only this pull request's commits: no comparing arbitrary refs, and nothing sent to compare.
    let (s, v) = a.json("GET", &format!("{CHANGES}?from=dddddddddddddddddddddddddddddddddddddddd&to={HEAD}"), None, &a.maya_token).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v.to_string().contains("commits of this pull request"));
    let (s, _) = a.json("GET", &format!("{CHANGES}?from=main&to={HEAD}"), None, &a.maya_token).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = a.json("GET", &format!("{CHANGES}?from={C2}"), None, &a.maya_token).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(!a.take().iter().any(|c| c.path.contains("/compare/")));
}

#[tokio::test]
async fn rev09_guests_and_repositories_without_code_access_are_refused() {
    let a = app().await;
    let (s, _) = a.json("GET", CHANGES, None, &a.guest_token).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    a.ok("PUT", "/api/github/code-access", json!({"repo": "tangent-dev/tangent", "enabled": false})).await;
    // Maya disconnects GitHub: with her own sign-in GitHub would decide instead.
    a.store.with_conn(|c| c.execute("DELETE FROM integration_connections WHERE provider = 'github_user'", [])).unwrap();
    a.take();
    let (s, v) = a.json("GET", CHANGES, None, &a.maya_token).await;
    assert_eq!((s, &v["error"]["code"]), (StatusCode::FORBIDDEN, &json!("github_not_connected")), "{v}");
    let (s, _) = a.json("GET", "/api/github/pr/tangent-dev/tangent/40/blob?path=assets/logo.png&ref=cccccccccccccccccccccccccccccccccccccccc", None, &a.maya_token).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(a.take().is_empty(), "nothing goes to GitHub");
}

#[tokio::test]
async fn rev35_preview_bytes_are_served_as_downloads_with_a_known_type() {
    let a = app().await;
    let res = a.send("GET", &format!("/api/github/pr/tangent-dev/tangent/40/blob?path=assets/logo%20mark.png&ref={HEAD}"), None, &a.maya_token).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert_eq!(res.headers()["content-disposition"], "attachment");
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    assert_eq!(res.into_body().collect().await.unwrap().to_bytes().as_ref(), PNG);
    let calls = a.take();
    assert!(calls.iter().any(|c| c.path == "/repos/tangent-dev/tangent/contents/assets/logo%20mark.png" && c.accept == "application/vnd.github.raw+json" && c.auth == "Bearer ghu_maya"), "{calls:?}");

    let blob = |q: &str| format!("/api/github/pr/tangent-dev/tangent/40/blob?{q}");
    assert_eq!(a.send("GET", &blob(&format!("path=../secrets&ref={HEAD}")), None, &a.maya_token).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(a.send("GET", &blob("path=assets/logo.png&ref=main"), None, &a.maya_token).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(a.send("GET", &blob(&format!("path=assets/huge.wav&ref={HEAD}")), None, &a.maya_token).await.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(a.send("GET", &blob(&format!("path=assets/missing.png&ref={HEAD}")), None, &a.maya_token).await.status(), StatusCode::NOT_FOUND);
}

#[test]
fn rev25_code_theme_preferences_have_defaults_and_are_validated() {
    let store = Store::open_memory().unwrap();
    let max = store.create_user("Max", Some("max@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &max, "member").unwrap();
    let s = |kind: &str, data: Value| m("user_settings", "set-max", kind, data);
    let ops = store.mutate(&max, None, &[s("create", json!({}))]).unwrap();
    let row = ops.iter().find(|o| o.entity == "user_settings").unwrap().data.clone().unwrap();
    assert_eq!(row["code_light_theme"], "tangent");
    assert_eq!(row["code_dark_theme"], "tangent");
    assert_eq!(row["code_font_size"], "default");
    assert_eq!(row["code_line_spacing"], "default");
    assert_eq!(row["code_theme_background"], false);
    assert_eq!(row["code_diagonal_lines"], false);
    assert_eq!(row["diff_layout"], "unified");
    assert_eq!(row["diff_structural"], true);

    let ops = store
        .mutate(&max, None, &[s("update", json!({"code_light_theme": "quartz", "code_dark_theme": "colorblind", "code_font_size": "large", "code_line_spacing": "relaxed",
            "code_theme_background": true, "code_diagonal_lines": true, "diff_layout": "split", "diff_structural": false}))])
        .unwrap();
    let row = ops.iter().find(|o| o.entity == "user_settings").unwrap().data.clone().unwrap();
    assert_eq!(row["code_dark_theme"], "colorblind");
    assert_eq!(row["code_font_size"], "large");
    assert_eq!(row["diff_layout"], "split");
    assert_eq!(row["code_diagonal_lines"], true);

    let bad = |data: Value| store.mutate(&max, None, &[s("update", data)]).unwrap_err().message;
    assert!(bad(json!({"code_light_theme": "monokai"})).contains("code_light_theme must be one of"));
    assert!(bad(json!({"code_font_size": "huge"})).contains("code_font_size must be one of"));
    assert!(bad(json!({"code_line_spacing": "double"})).contains("code_line_spacing must be one of"));
    assert!(bad(json!({"diff_layout": "stacked"})).contains("diff_layout must be"));
    assert!(bad(json!({"code_diagonal_lines": null})).contains("cannot be empty"));
    // Still private: nobody else receives it.
    let ada = store.create_user("Ada", Some("ada@example.com"), "#654321").unwrap();
    tangent_server::auth::set_role(&store, &ada, "member").unwrap();
    assert!(store.bootstrap_for(&ada).unwrap()["entities"]["user_settings"].as_array().unwrap().is_empty());
    let _ = &max;
}

#[allow(dead_code)]
fn unused(a: &App) -> (&Arc<Store>, &String) {
    (&a.store, &a.maya)
}

/// Wave 24 fix: previews read only this pull request's commits and changed files, as the
/// changes endpoint reads only its commits; nothing else goes to GitHub.
#[tokio::test]
async fn rev35_previews_are_limited_to_the_pull_requests_commits_and_files() {
    let a = app().await;
    let blob = |q: &str| format!("/api/github/pr/tangent-dev/tangent/40/blob?{q}");
    // A commit that is not one of this pull request's.
    let (s, v) = a.json("GET", &blob("path=src/sync.rs&ref=dddddddddddddddddddddddddddddddddddddddd"), None, &a.maya_token).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v.to_string().contains("commit of this pull request"), "{v}");
    // A file it doesn't change.
    let (s, v) = a.json("GET", &blob(&format!("path=config/secrets.yml&ref={HEAD}")), None, &a.maya_token).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v.to_string().contains("file this pull request changes"), "{v}");
    assert!(!a.take().iter().any(|c| c.path.contains("/contents/")), "nothing read from GitHub's contents API");
    // Its own: a commit's parent (the before side), a short SHA, and a renamed file's old path.
    for q in [format!("path=src/sync.rs&ref={BASE}"), "path=src/sync.rs&ref=bbbbbbb".to_string(), format!("path=assets/old%20logo.png&ref={C1}")] {
        let (s, v) = a.json("GET", &blob(&q), None, &a.maya_token).await;
        assert_ne!(s, StatusCode::BAD_REQUEST, "{q}: {v}");
    }
    let calls = a.take();
    assert!(calls.iter().any(|c| c.path.ends_with("/contents/src/sync.rs") && c.query == format!("ref={C2}")), "the short SHA reads as the full one: {calls:?}");
}

/// Wave 24 fix: a body is read up to its limit and no further. GitHub's answer here never ends;
/// the preview is refused as too large as soon as the limit is passed.
#[tokio::test]
async fn rev35_bodies_are_read_only_up_to_their_limit() {
    let a = app().await;
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        a.send("GET", &format!("/api/github/pr/tangent-dev/tangent/40/blob?path=assets/endless.wav&ref={HEAD}"), None, &a.maya_token),
    )
    .await
    .expect("answered without reading the whole body");
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let served = ENDLESS_SERVED.load(std::sync::atomic::Ordering::SeqCst);
    assert!(served < 4 * (tangent_server::pr_changes::BLOB_MAX >> 16), "stopped near the limit, not at the end: {served} chunks");
}
