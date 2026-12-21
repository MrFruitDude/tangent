//! Guided reviews and agent coding-session review (wave 31 `agent-review`, `agent_review.rs`):
//! guides with the workspace switch and model setting (REV-15), reviewed files for the guide's
//! "Hide reviewed" (REV-16), commit signing keys and the signed-commits rule (REV-27), the live
//! diff of a coding run's working tree (REV-36) and the conflict files behind "Resolve conflicts"
//! (REV-38). GitHub and the model are local stubs that record every request; the coding run is
//! a stub session stream over a real git repository in a temporary folder.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::IntoResponse;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::github::sign;
use tangent_server::store::Mutation;
use tangent_server::{Store, github_app, router_full, seed};
use tower::ServiceExt;

const HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";
const BASE: &str = "0000000000000000000000000000000000000000";
const DIFF40: &str = "diff --git a/src/sync.rs b/src/sync.rs\nindex 1..2 100644\n--- a/src/sync.rs\n+++ b/src/sync.rs\n@@ -1,2 +1,2 @@\n-let a = 1;\n+let a = 2;\n same\n\
diff --git a/tests/sync_test.rs b/tests/sync_test.rs\nnew file mode 100644\n--- /dev/null\n+++ b/tests/sync_test.rs\n@@ -0,0 +1,2 @@\n+#[test]\n+fn resumes() {}\n\
diff --git a/Cargo.lock b/Cargo.lock\nindex 3..4 100644\n--- a/Cargo.lock\n+++ b/Cargo.lock\n@@ -1 +1 @@\n-v1\n+v2\n";
/// The same pull request after another push to src/sync.rs.
const DIFF40_PUSHED: &str = "diff --git a/src/sync.rs b/src/sync.rs\nindex 1..3 100644\n--- a/src/sync.rs\n+++ b/src/sync.rs\n@@ -1,2 +1,2 @@\n-let a = 1;\n+let a = 3;\n same\n\
diff --git a/tests/sync_test.rs b/tests/sync_test.rs\nnew file mode 100644\n--- /dev/null\n+++ b/tests/sync_test.rs\n@@ -0,0 +1,2 @@\n+#[test]\n+fn resumes() {}\n\
diff --git a/Cargo.lock b/Cargo.lock\nindex 3..4 100644\n--- a/Cargo.lock\n+++ b/Cargo.lock\n@@ -1 +1 @@\n-v1\n+v2\n";

#[derive(Clone, Debug)]
struct Call {
    #[allow(dead_code)]
    method: String,
    path: String,
    auth: String,
}

#[derive(Clone, Default)]
struct Mocks {
    github: Arc<Mutex<Vec<Call>>>,
    /// Every request body the stub model saw.
    model: Arc<Mutex<Vec<Value>>>,
    /// The pull request has been pushed to again (a new head and diff).
    pushed: Arc<AtomicBool>,
}

fn key_pem() -> String {
    static KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        for args in [&["genrsa", "-traditional", "2048"][..], &["genrsa", "2048"][..]] {
            if let Ok(out) = Command::new("openssl").args(args).stderr(std::process::Stdio::null()).output()
                && out.status.success()
            {
                return String::from_utf8(out.stdout).unwrap();
            }
        }
        panic!("these tests need openssl to make a test key")
    })
    .clone()
}

/// GitHub (#40 clean, #42 conflicting with main) and the stub model on one local server.
async fn mock(m: Mocks) -> String {
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: String| {
        let m = m.clone();
        async move {
            let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let accept = headers.get("accept").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let path = uri.path().to_string();
            let ok = |s: StatusCode, v: Value| (s, [("content-type", "application/json")], v.to_string()).into_response();
            if path == "/v1/messages" {
                let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                m.model.lock().unwrap().push(v);
                // The stub model: a supporting section first (the server must reorder), the core
                // one, and a path the diff doesn't have (the server must drop it). Cargo.lock is
                // left out on purpose.
                let text = json!({"sections": [
                    {"title": "Cover resume with a test", "kind": "supporting", "explanation": "A regression test for **resume**.", "files": ["tests/sync_test.rs", "src/ghost.rs"]},
                    {"title": "Resume from the last seq", "kind": "core", "explanation": "The session keeps its place after sleep.", "files": ["src/sync.rs"]}
                ]})
                .to_string();
                return ok(StatusCode::OK, json!({"content": [{"type": "text", "text": text}], "usage": {"input_tokens": 900, "output_tokens": 150}}));
            }
            m.github.lock().unwrap().push(Call { method: method.to_string(), path: path.clone(), auth: auth.clone() });
            if let Some(rest) = path.strip_prefix("/app/installations/") {
                return ok(StatusCode::CREATED, json!({"token": format!("ghs_inst_{}", rest.trim_end_matches("/access_tokens")), "expires_at": "2099-01-01T00:00:00Z"}));
            }
            if !(auth.starts_with("Bearer ghu_maya") || auth.starts_with("Bearer ghs_inst_")) {
                return ok(StatusCode::UNAUTHORIZED, json!({"message": "Bad credentials"}));
            }
            let diff = accept.contains("vnd.github.diff");
            let pushed = m.pushed.load(Ordering::SeqCst);
            let head = if pushed { "dddddddddddddddddddddddddddddddddddddddd" } else { HEAD };
            match (method.as_str(), path.strip_prefix("/repos/tangent-dev/tangent").unwrap_or(&path)) {
                ("GET", "/pulls/40") if diff => (StatusCode::OK, if pushed { DIFF40_PUSHED } else { DIFF40 }).into_response(),
                ("GET", "/pulls/40") => ok(StatusCode::OK, json!({"number": 40, "title": "Sync: resume after sleep", "body": "Resumes from the last applied seq.", "head": {"sha": head, "ref": "feat/resume"}, "base": {"sha": BASE, "ref": "main"}, "mergeable": true, "mergeable_state": "clean", "html_url": "https://github.com/tangent-dev/tangent/pull/40"})),
                ("GET", "/pulls/40/files") => ok(StatusCode::OK, json!([{"filename": "src/sync.rs"}, {"filename": "tests/sync_test.rs"}, {"filename": "Cargo.lock"}])),
                ("GET", "/pulls/42") => ok(StatusCode::OK, json!({"number": 42, "title": "Rename the socket options", "head": {"sha": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee", "ref": "feat/options"}, "base": {"sha": BASE, "ref": "main"}, "mergeable": false, "mergeable_state": "dirty", "html_url": "https://github.com/tangent-dev/tangent/pull/42"})),
                ("GET", "/pulls/42/files") => ok(StatusCode::OK, json!([{"filename": "src/socket.rs"}, {"filename": "src/options.rs"}, {"filename": "README.md"}])),
                ("GET", "/compare/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee...main") => ok(StatusCode::OK, json!({"files": [{"filename": "src/options.rs"}, {"filename": "README.md"}, {"filename": "src/other.rs"}]})),
                _ => ok(StatusCode::NOT_FOUND, json!({"message": "Not Found"})),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Ada (owner, no GitHub token), Maya (member, her own token), Bo (member, no key), Gus (guest),
/// team TNG; the GitHub App on the mock with code access to tangent-dev/tangent; the stub model.
struct App {
    router: Router,
    store: Arc<Store>,
    mocks: Mocks,
    ada: String,
    maya: String,
    bo: String,
    tng: String,
    tok: std::collections::HashMap<String, String>,
    gus_tok: String,
}

async fn app() -> App {
    let store = Store::open_memory().unwrap();
    let user = |name: &str, role: &str| {
        let id = store.create_user(name, Some(&format!("{}@example.com", name.to_lowercase())), "#123").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let ada = user("Ada", "owner");
    let maya = user("Maya", "member");
    let bo = user("Bo", "member");
    let gus = user("Gus", "guest");
    let (tng, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    for u in [&maya, &bo] {
        store.mutate(&ada, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": tng, "user_id": u}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&ada, &maya, &bo] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let gus_tok = store.create_token(&gus, "native").unwrap();
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let mocks = Mocks::default();
    let base = mock(mocks.clone()).await;
    let mut config = Config::new("http://tangent.test");
    config.github_webhook_secret = Some("whsec".into());
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), config, AuthConfig::new(Some("http://tangent.test".into()), "http://tangent.test", mailer));
    github_app::start(&store);
    let a = App { router, store, mocks, ada, maya, bo, tng, tok, gus_tok };
    a.ok(&a.ada.clone(), "PUT", "/api/github/hosts", json!({"kind": "github", "app_id": "424242", "app_slug": "tangent-app", "private_key": key_pem(), "webhook_secret": "whsec", "client_id": "Iv1.client", "client_secret": "oauth-secret", "api_url": base})).await;
    let fixture: Value = serde_json::from_slice(&std::fs::read(format!("{}/tests/fixtures/github/installation_created.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
    let body = serde_json::to_vec(&fixture).unwrap();
    let req = Request::post("/api/github/webhook").header("content-type", "application/json").header("x-github-event", "installation").header("x-hub-signature-256", sign("whsec", &body)).body(Body::from(body)).unwrap();
    assert_eq!(a.router.clone().oneshot(req).await.unwrap().status(), StatusCode::OK);
    a.ok(&a.ada.clone(), "PUT", "/api/github/code-access", json!({"repo": "tangent-dev/tangent", "enabled": true})).await;
    a.ok(&a.maya.clone(), "POST", "/api/integrations/connections", json!({"scope": "user", "provider": "github_user", "account": "github.com", "credentials": {"access_token": "ghu_maya", "login": "maya"}})).await;
    a.ok(&a.ada.clone(), "POST", "/api/ai/providers", json!({"kind": "anthropic", "name": "Stub", "api_key": "sk-stub", "base_url": base})).await;
    a.mocks.github.lock().unwrap().clear();
    a
}

impl App {
    async fn raw(&self, method: &str, path: &str, auth: Option<&str>, content_type: &str, body: String, extra: &[(&str, &str)]) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", content_type);
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }
    async fn call(&self, bearer: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, _, text) = self.raw(method, path, Some(&format!("Bearer {bearer}")), "application/json", body.map(|b| b.to_string()).unwrap_or_default(), &[]).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.call(&self.tok[user], method, path, body).await
    }
    async fn ok(&self, user: &str, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(user, method, path, Some(body)).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }
    fn model_calls(&self) -> usize {
        self.mocks.model.lock().unwrap().len()
    }
}

const GUIDE: &str = "/api/github/pr/tangent-dev/tangent/40/guide";

#[tokio::test]
async fn rev15_guides_split_a_pull_request_into_sections_core_first_and_the_workspace_can_turn_them_off() {
    let a = app().await;
    let (s, v) = a.send(&a.maya, "GET", GUIDE, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], true);
    assert_eq!(v["head_sha"], HEAD);
    let titles: Vec<&str> = v["sections"].as_array().unwrap().iter().map(|s| s["title"].as_str().unwrap()).collect();
    assert_eq!(titles, vec!["Resume from the last seq", "Cover resume with a test", "Other changes"], "core first; files the model left out go last");
    assert_eq!(v["sections"][0]["kind"], "core");
    assert_eq!(v["sections"][0]["explanation"], "The session keeps its place after sleep.");
    assert_eq!(v["sections"][1]["files"], json!(["tests/sync_test.rs"]), "paths the diff doesn't have are dropped");
    assert_eq!(v["sections"][2]["files"], json!(["Cargo.lock"]));
    assert_eq!(v["files"].as_array().unwrap().iter().map(|f| f["category"].as_str().unwrap()).collect::<Vec<_>>(), vec!["implementation", "test", "generated"]);
    assert_eq!(v["model"], "claude-opus-5-5", "the workspace's model through Settings › AI");
    // What the model was sent: the guide instructions, the PR, the file list with categories, the diff.
    let sent = a.mocks.model.lock().unwrap()[0].clone();
    assert!(sent["system"].as_str().unwrap().contains("review guides"), "{sent}");
    let prompt = sent["messages"][0]["content"].as_str().unwrap();
    assert!(prompt.contains("Pull request: Sync: resume after sleep") && prompt.contains("- tests/sync_test.rs (test, +2 -0)") && prompt.contains("+let a = 2;"), "{prompt}");
    // Metered like every model call.
    let feature: String = a.store.with_conn(|c| c.query_row("SELECT feature FROM ai_sessions ORDER BY created_ms DESC LIMIT 1", [], |r| r.get(0))).unwrap();
    assert_eq!(feature, "pr_guide");

    // One guide per head: reading again makes no model call; a new push makes a new guide.
    let (_, again) = a.send(&a.ada, "GET", GUIDE, None).await;
    assert_eq!(again["sections"], v["sections"]);
    assert_eq!(a.model_calls(), 1);
    a.mocks.pushed.store(true, Ordering::SeqCst);
    let (_, pushed) = a.send(&a.maya, "GET", GUIDE, None).await;
    assert_eq!(pushed["head_sha"], "dddddddddddddddddddddddddddddddddddddddd");
    assert_eq!(a.model_calls(), 2);
    a.send(&a.maya, "GET", &format!("{GUIDE}?refresh=1"), None).await;
    assert_eq!(a.model_calls(), 3, "refresh asks again");

    // The model setting: a specific model, or back to the workspace's; unknown models refused.
    assert_eq!(a.send(&a.maya, "PUT", "/api/code-review/settings", Some(json!({"guide_model": "claude-haiku-5-5"}))).await.0, StatusCode::FORBIDDEN);
    let (s, set) = a.send(&a.ada, "PUT", "/api/code-review/settings", Some(json!({"guide_model": "claude-haiku-5-5"}))).await;
    assert_eq!(s, StatusCode::OK, "{set}");
    assert_eq!(a.send(&a.ada, "PUT", "/api/code-review/settings", Some(json!({"guide_model": "gpt-99"}))).await.0, StatusCode::BAD_REQUEST);
    let (_, g) = a.send(&a.maya, "GET", &format!("{GUIDE}?refresh=1"), None).await;
    assert_eq!(g["model"], "claude-haiku-5-5");
    assert_eq!(a.mocks.model.lock().unwrap().last().unwrap()["model"], "claude-haiku-5-5");

    // The workspace switch: off means no guide and no model call, for everyone.
    let (s, set) = a.send(&a.ada, "PUT", "/api/code-review/settings", Some(json!({"guides_enabled": false}))).await;
    assert_eq!((s, set["guides_enabled"].clone()), (StatusCode::OK, json!(false)));
    let (_, read) = a.send(&a.bo, "GET", "/api/code-review/settings", None).await;
    assert_eq!(read, json!({"guides_enabled": false, "guide_model": "claude-haiku-5-5", "require_signed_commits": false}));
    let before = a.model_calls();
    let (s, off) = a.send(&a.maya, "GET", &format!("{GUIDE}?refresh=1"), None).await;
    assert_eq!((s, off["enabled"].clone(), off.get("sections").is_none()), (StatusCode::OK, json!(false), true));
    assert_eq!(a.model_calls(), before);
    let kinds: Vec<String> = a.store.with_conn(|c| c.prepare("SELECT type FROM audit_events ORDER BY id")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()).unwrap();
    assert_eq!(kinds.iter().filter(|k| *k == "workspace.pr_guides_changed").count(), 2, "{kinds:?}");

    // Guests never see pull requests.
    assert_eq!(a.call(&a.gus_tok, "GET", GUIDE, None).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn rev15_a_guide_without_a_connected_model_says_how_to_connect_one() {
    let a = app().await;
    let id: String = a.store.with_conn(|c| c.query_row("SELECT id FROM ai_providers", [], |r| r.get(0))).unwrap();
    a.send(&a.ada, "DELETE", &format!("/api/ai/providers/{id}"), None).await;
    let (s, v) = a.send(&a.maya, "GET", GUIDE, None).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("Settings › AI"), "{v}");
}

#[tokio::test]
async fn rev16_reviewed_files_are_mine_and_reset_when_the_file_changes() {
    let a = app().await;
    let path = "/api/github/pr/tangent-dev/tangent/40/reviewed";
    let (s, v) = a.send(&a.maya, "PUT", path, Some(json!({"path": "src/sync.rs", "reviewed": true}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["reviewed"], json!(["src/sync.rs"]));
    a.send(&a.maya, "PUT", path, Some(json!({"path": "Cargo.lock", "reviewed": true}))).await;
    assert_eq!(a.send(&a.maya, "PUT", path, Some(json!({"path": "src/nope.rs", "reviewed": true}))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(a.send(&a.maya, "GET", GUIDE, None).await.1["reviewed"], json!(["Cargo.lock", "src/sync.rs"]), "the guide lists my reviewed files");
    assert_eq!(a.send(&a.bo, "GET", path, None).await.1["reviewed"], json!([]), "Bo's are his own");
    // Unmark one; then a push changes src/sync.rs: it is no longer reviewed, Cargo.lock still is.
    a.send(&a.maya, "PUT", path, Some(json!({"path": "src/sync.rs", "reviewed": true}))).await;
    a.mocks.pushed.store(true, Ordering::SeqCst);
    assert_eq!(a.send(&a.maya, "GET", path, None).await.1["reviewed"], json!(["Cargo.lock"]));
    let (_, v) = a.send(&a.maya, "PUT", path, Some(json!({"path": "Cargo.lock", "reviewed": false}))).await;
    assert_eq!(v["reviewed"], json!([]));
}

#[tokio::test]
async fn rev38_conflicts_list_the_files_both_sides_changed() {
    let a = app().await;
    let (s, v) = a.send(&a.maya, "GET", "/api/github/pr/tangent-dev/tangent/42/conflicts", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["conflicted"], true);
    assert_eq!(v["files"], json!(["src/options.rs", "README.md"]), "changed on the branch and on main since they split");
    assert_eq!((v["head"].clone(), v["base"].clone(), v["base_changed"].clone()), (json!("feat/options"), json!("main"), json!(3)));
    assert!(a.mocks.github.lock().unwrap().iter().any(|c| c.path.ends_with("/compare/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee...main") && c.auth == "Bearer ghu_maya"));
    // A clean pull request: nothing to resolve and no compare call.
    a.mocks.github.lock().unwrap().clear();
    let (_, v) = a.send(&a.maya, "GET", "/api/github/pr/tangent-dev/tangent/40/conflicts", None).await;
    assert_eq!((v["conflicted"].clone(), v["files"].clone()), (json!(false), json!([])));
    assert!(!a.mocks.github.lock().unwrap().iter().any(|c| c.path.contains("/compare/")));
    assert_eq!(a.call(&a.gus_tok, "GET", "/api/github/pr/tangent-dev/tangent/42/conflicts", None).await.0, StatusCode::FORBIDDEN);
}

// ---- coding sessions ---------------------------------------------------------------------------

const CALLBACK: &str = "https://vendor.example/oauth/callback";

fn input_value(html: &str, name: &str) -> Option<String> {
    let at = html.find(&format!("name=\"{name}\" value=\""))?;
    let rest = &html[at + name.len() + 15..];
    Some(rest[..rest.find('"')?].to_string())
}

/// Install "Coder" as an agent for TNG (consent page, actor=app). Returns (bot bearer, app user).
async fn install_coder(a: &App, name: &str) -> (String, String) {
    let (s, reg) = a.send(&a.ada, "POST", "/api/oauth/apps", Some(json!({"name": name, "redirectUris": [CALLBACK], "description": "Writes code", "developer": "Fixture Labs"}))).await;
    assert_eq!(s, StatusCode::OK, "{reg}");
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let secret = reg["clientSecret"].as_str().unwrap().to_string();
    let flow: Vec<(&str, String)> = vec![("client_id", cid.clone()), ("redirect_uri", CALLBACK.into()), ("response_type", "code".into()), ("scope", "read,write,app:assignable".into()), ("state", "s".into()), ("actor", "app".into())];
    let cookie = format!("tangent_oauth={}", a.tok[&a.ada]);
    let (_, _, html) = a.raw("GET", &format!("/oauth/authorize?{}", serde_urlencoded::to_string(&flow).unwrap()), None, "text/html", String::new(), &[("cookie", &cookie)]).await;
    let mut pairs = flow.clone();
    pairs.extend([("csrf", input_value(&html, "csrf").unwrap()), ("decision", "approve".into()), ("reach_mode", "some".into()), ("reach", a.tng.clone())]);
    let (s, h, body) = a.raw("POST", "/oauth/authorize", None, "application/x-www-form-urlencoded", serde_urlencoded::to_string(&pairs).unwrap(), &[("cookie", &cookie)]).await;
    assert!(s.is_redirection(), "{s} {body}");
    let loc = h["location"].to_str().unwrap();
    let code = serde_urlencoded::from_str::<Vec<(String, String)>>(loc.split_once('?').unwrap().1).unwrap().into_iter().find(|(k, _)| k == "code").unwrap().1;
    let form = serde_urlencoded::to_string([("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("client_secret", &secret), ("redirect_uri", CALLBACK)]).unwrap();
    let (_, _, t) = a.raw("POST", "/oauth/token", None, "application/x-www-form-urlencoded", form, &[]).await;
    let t: Value = serde_json::from_str(&t).unwrap();
    let bot = t["access_token"].as_str().unwrap().to_string();
    let user: String = a.store.with_conn(|c| c.query_row("SELECT actor_user_id FROM oauth_apps WHERE client_id = ?1", [&cid], |r| r.get(0))).unwrap();
    (bot, user)
}

/// `who` delegates a new TNG issue to the agent: its session works for `who`.
fn delegated_session(a: &App, who: &str, agent: &str, title: &str) -> String {
    let issue = uuid::Uuid::new_v4().to_string();
    a.store.mutate(who, None, &[m("issues", &issue, "create", json!({"team_id": a.tng, "title": title}))]).unwrap();
    a.store.mutate(who, None, &[m("issues", &issue, "update", json!({"delegate_id": agent}))]).unwrap();
    a.store.with_conn(|c| c.query_row("SELECT id FROM agent_sessions WHERE issue_id = ?1", [&issue], |r| r.get(0))).unwrap()
}

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").output().is_ok() || Command::new(tool).arg("-?").output().is_ok()
}

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(dir).args(args).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1").output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn repo() -> tempdir::TempDir {
    let d = tempdir::TempDir::new();
    git(d.path(), &["init", "-q", "-b", "main"]);
    git(d.path(), &["config", "user.name", "Coder"]);
    git(d.path(), &["config", "user.email", "coder@agents.example"]);
    std::fs::create_dir_all(d.path().join("src")).unwrap();
    std::fs::write(d.path().join("src/sync.rs"), "fn resume() {\n    full_bootstrap();\n}\n").unwrap();
    git(d.path(), &["add", "."]);
    git(d.path(), &["commit", "-q", "-m", "Base"]);
    d
}

/// A small temporary folder, removed when dropped.
mod tempdir {
    pub struct TempDir(std::path::PathBuf);
    impl TempDir {
        pub fn new() -> Self {
            let p = std::env::temp_dir().join(format!("tangent-agent-review-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        pub fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// What the coding run sends: its working tree against the base (committed and uncommitted,
/// untracked files included through intent-to-add), which paths are uncommitted, and its commits.
fn snapshot(dir: &std::path::Path, base: &str) -> Value {
    git(dir, &["add", "-N", "."]);
    let diff = git(dir, &["diff", base]);
    let status = git(dir, &["status", "--porcelain"]);
    let uncommitted: Vec<String> = status.lines().map(|l| l[3..].to_string()).collect();
    let shas = git(dir, &["rev-list", &format!("{base}..HEAD")]);
    let commits: Vec<Value> = shas.lines().map(|s| json!({"object": git(dir, &["cat-file", "commit", s])})).collect();
    json!({"diff": diff, "uncommitted": uncommitted, "base_sha": base, "head_sha": git(dir, &["rev-parse", "HEAD"]).trim(), "branch": "tng-1-resume", "commits": commits})
}

#[tokio::test]
async fn rev36_the_live_diff_follows_the_working_tree_including_uncommitted_follow_ups() {
    let a = app().await;
    let (bot, coder) = install_coder(&a, "Coder").await;
    let (other_bot, _) = install_coder(&a, "Other").await;
    let sid = delegated_session(&a, &a.maya, &coder, "Resume after sleep");
    let path = format!("/api/agent-sessions/{sid}/diff");
    // Before the run sends anything: an empty diff at revision 0.
    let (s, v) = a.send(&a.maya, "GET", &path, None).await;
    assert_eq!((s, v["revision"].clone(), v["diff"].clone()), (StatusCode::OK, json!(0), json!("")));
    assert_eq!(v["working"], true);

    let r = repo();
    let base = git(r.path(), &["rev-parse", "HEAD"]).trim().to_string();
    // The run edits a file and hasn't committed: the diff shows it, marked uncommitted.
    std::fs::write(r.path().join("src/sync.rs"), "fn resume() {\n    resume_from(last_seq());\n}\n").unwrap();
    let (s, put) = a.call(&bot, "PUT", &path, Some(snapshot(r.path(), &base))).await;
    assert_eq!((s, put["revision"].clone()), (StatusCode::OK, json!(1)), "{put}");
    let (_, v) = a.send(&a.maya, "GET", &path, None).await;
    assert_eq!(v["revision"], 1);
    assert!(v["diff"].as_str().unwrap().contains("+    resume_from(last_seq());"), "{v}");
    assert_eq!(v["uncommitted"], json!(["src/sync.rs"]));
    assert_eq!(v["branch"], "tng-1-resume");
    // A poll with nothing new is cheap.
    let (_, same) = a.send(&a.maya, "GET", &format!("{path}?since=1"), None).await;
    assert_eq!((same["changed"].clone(), same.get("diff").is_none()), (json!(false), true));

    // A follow-up prompt makes the run add a new file, still uncommitted: the next poll has both.
    std::fs::write(r.path().join("src/seq.rs"), "pub fn last_seq() -> u64 { 0 }\n").unwrap();
    let (_, put) = a.call(&bot, "PUT", &path, Some(snapshot(r.path(), &base))).await;
    assert_eq!(put["revision"], 2);
    let (_, v) = a.send(&a.bo, "GET", &format!("{path}?since=1"), None).await;
    assert_eq!(v["changed"], true);
    assert!(v["diff"].as_str().unwrap().contains("+pub fn last_seq() -> u64 { 0 }"));
    assert_eq!(v["uncommitted"], json!(["src/seq.rs", "src/sync.rs"]));
    // The same tree again is not a new revision.
    assert_eq!(a.call(&bot, "PUT", &path, Some(snapshot(r.path(), &base))).await.1["revision"], 2);

    // The run commits: nothing uncommitted, the commit listed with its SHA (checked).
    git(r.path(), &["add", "."]);
    git(r.path(), &["commit", "-q", "-m", "Resume from the last seq"]);
    let head = git(r.path(), &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(a.call(&bot, "PUT", &path, Some(snapshot(r.path(), &base))).await.1["revision"], 3);
    let (_, v) = a.send(&a.maya, "GET", &path, None).await;
    assert_eq!(v["uncommitted"], json!([]));
    assert_eq!(v["commits"][0]["sha"], json!(head));
    assert_eq!(v["commits"][0]["message"], "Resume from the last seq");
    assert_eq!((v["commits"][0]["signed"].clone(), v["commits"][0]["verified"].clone()), (json!(false), json!(false)));

    // Only the session's own agent writes; people outside the team and guests can't read.
    assert_eq!(a.call(&other_bot, "PUT", &path, Some(json!({"diff": ""}))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.send(&a.maya, "PUT", &path, Some(json!({"diff": ""}))).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(a.call(&a.gus_tok, "GET", &path, None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rev27_commits_are_signed_with_the_persons_key_and_the_workspace_can_require_it() {
    let a = app().await;
    let (bot, coder) = install_coder(&a, "Coder").await;
    let maya_session = delegated_session(&a, &a.maya, &coder, "Resume after sleep");
    let bo_session = delegated_session(&a, &a.bo, &coder, "Tidy the socket options");

    // No key yet, nothing required: the run may commit unsigned.
    let (_, st) = a.call(&bot, "GET", &format!("/api/agent-sessions/{maya_session}/commit-signing"), None).await;
    assert_eq!((st["required"].clone(), st["can_sign"].clone(), st["can_commit"].clone()), (json!(false), json!(false), json!(true)), "{st}");
    assert_eq!(a.send(&a.maya, "GET", "/api/account/signing-key", None).await.1, json!({"key": null}));

    // Maya makes her signing key: the public half is an OpenSSH line she adds to GitHub.
    let (s, k) = a.send(&a.maya, "POST", "/api/account/signing-key", None).await;
    assert_eq!(s, StatusCode::CREATED, "{k}");
    let public = k["key"]["public_key"].as_str().unwrap().to_string();
    assert!(public.starts_with("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5") && public.ends_with(" tangent-commit-signing"), "{public}");
    assert!(k["key"]["fingerprint"].as_str().unwrap().starts_with("SHA256:"));
    assert_eq!(a.send(&a.maya, "GET", "/api/account/signing-key", None).await.1["key"]["public_key"], json!(public));
    assert_eq!(a.send(&a.bo, "GET", "/api/account/signing-key", None).await.1["key"], Value::Null, "keys are personal");
    let sealed: String = a.store.with_conn(|c| c.query_row("SELECT sealed FROM commit_signing_keys", [], |r| r.get(0))).unwrap();
    assert!(sealed.starts_with("v1:"), "the private half is sealed at rest");

    // The run builds a commit and has Tangent sign it for Maya; git itself verifies it.
    let r = repo();
    let base = git(r.path(), &["rev-parse", "HEAD"]).trim().to_string();
    std::fs::write(r.path().join("src/sync.rs"), "fn resume() {\n    resume_from(last_seq());\n}\n").unwrap();
    git(r.path(), &["add", "."]);
    let tree = git(r.path(), &["write-tree"]).trim().to_string();
    let payload = format!("tree {tree}\nparent {base}\nauthor Coder <coder@agents.example> 1765400000 +0000\ncommitter Coder <coder@agents.example> 1765400000 +0000\n\nResume from the last seq\n");
    let (s, signed) = a.call(&bot, "POST", &format!("/api/agent-sessions/{maya_session}/sign"), Some(json!({"payload": payload}))).await;
    assert_eq!(s, StatusCode::OK, "{signed}");
    let sig = signed["signature"].as_str().unwrap();
    assert!(sig.starts_with("-----BEGIN SSH SIGNATURE-----"));
    let header: String = sig.trim_end().lines().enumerate().map(|(i, l)| if i == 0 { format!("gpgsig {l}\n") } else { format!(" {l}\n") }).collect();
    let object = payload.replacen("\n\n", &format!("\n{header}\n"), 1);
    let obj_path = r.path().join("commit.txt");
    std::fs::write(&obj_path, &object).unwrap();
    let sha = git(r.path(), &["hash-object", "-t", "commit", "-w", obj_path.to_str().unwrap()]).trim().to_string();
    git(r.path(), &["update-ref", "HEAD", &sha]);
    if have("ssh-keygen") {
        let signers = r.path().join("allowed_signers");
        std::fs::write(&signers, format!("maya@example.com namespaces=\"git\" {public}\n")).unwrap();
        let out = Command::new("git").current_dir(r.path()).args(["-c", "gpg.format=ssh", "-c", &format!("gpg.ssh.allowedSignersFile={}", signers.display()), "verify-commit", "HEAD"]).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(out.status.success() && said.contains("Good \"git\" signature for maya@example.com"), "git verify-commit: {said}");
    } else {
        eprintln!("ssh-keygen not found: git's own check skipped (the server's check below still runs)");
    }

    // The workspace requires signed commits (admins only; audited).
    assert_eq!(a.send(&a.maya, "PUT", "/api/code-review/settings", Some(json!({"require_signed_commits": true}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.ada, "PUT", "/api/code-review/settings", Some(json!({"require_signed_commits": true}))).await.1["require_signed_commits"], true);
    // Maya's session sends her signed commit: accepted, verified against her key.
    std::fs::remove_file(&obj_path).unwrap();
    let (s, v) = a.call(&bot, "PUT", &format!("/api/agent-sessions/{maya_session}/diff"), Some(snapshot(r.path(), &base))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, d) = a.send(&a.maya, "GET", &format!("/api/agent-sessions/{maya_session}/diff"), None).await;
    assert_eq!((d["commits"][0]["sha"].clone(), d["commits"][0]["verified"].clone()), (json!(sha), json!(true)), "{d}");
    assert_eq!(d["commit_signing"]["required"], true);

    // Bo has no key: his session can't commit for him. Signing is refused, unsigned commits too.
    let (_, st) = a.call(&bot, "GET", &format!("/api/agent-sessions/{bo_session}/commit-signing"), None).await;
    assert_eq!((st["required"].clone(), st["can_commit"].clone()), (json!(true), json!(false)));
    assert!(st["reason"].as_str().unwrap().contains("Bo has no commit signing key"), "{st}");
    let (s, e) = a.call(&bot, "POST", &format!("/api/agent-sessions/{bo_session}/sign"), Some(json!({"payload": payload}))).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    let r2 = repo();
    let base2 = git(r2.path(), &["rev-parse", "HEAD"]).trim().to_string();
    std::fs::write(r2.path().join("src/sync.rs"), "fn resume() {}\n").unwrap();
    git(r2.path(), &["commit", "-qam", "Unsigned"]);
    let (s, e) = a.call(&bot, "PUT", &format!("/api/agent-sessions/{bo_session}/diff"), Some(snapshot(r2.path(), &base2))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    let (_, d) = a.send(&a.bo, "GET", &format!("/api/agent-sessions/{bo_session}/diff"), None).await;
    assert!(d["refusal"].as_str().unwrap().contains("isn't signed with Bo's commit signing key"), "{d}");
    assert_eq!(d["revision"], 0, "the refused update was not shown");
    assert_eq!(d["commit_signing"]["can_commit"], false);
    // Maya's signature does not pass for Bo's session.
    let (s, _) = a.call(&bot, "PUT", &format!("/api/agent-sessions/{bo_session}/diff"), Some(snapshot(r.path(), &base))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);

    // Removing the key; the agent's token is the only way to sign.
    assert_eq!(a.send(&a.maya, "POST", &format!("/api/agent-sessions/{maya_session}/sign"), Some(json!({"payload": payload}))).await.0, StatusCode::UNAUTHORIZED);
    a.send(&a.maya, "DELETE", "/api/account/signing-key", None).await;
    assert_eq!(a.call(&bot, "POST", &format!("/api/agent-sessions/{maya_session}/sign"), Some(json!({"payload": payload}))).await.0, StatusCode::CONFLICT);
    let kinds: Vec<String> = a.store.with_conn(|c| c.prepare("SELECT type FROM audit_events ORDER BY id")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()).unwrap();
    for k in ["account.signing_key_created", "workspace.signed_commits_changed", "account.signing_key_removed"] {
        assert!(kinds.iter().any(|x| x == k), "{k} in {kinds:?}");
    }
}

// ---- wave 31 fixes: who an agent may sign for, and ended sessions -------------------------------

impl App {
    async fn gql(&self, bearer: &str, query: &str, variables: Value) -> Value {
        self.call(bearer, "POST", "/graphql", Some(json!({"query": query, "variables": variables}))).await.1
    }
}

/// A commit object the run asks Tangent to sign (tree and parent made up; it only has to parse).
fn commit_payload(message: &str) -> String {
    format!(
        "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nparent 1111111111111111111111111111111111111111\nauthor Coder <coder@agents.example> 1765400000 +0000\ncommitter Coder <coder@agents.example> 1765400000 +0000\n\n{message}\n"
    )
}

#[tokio::test]
async fn rev27_an_agent_session_made_on_a_persons_comment_cannot_sign_for_them() {
    let a = app().await;
    let (bot, coder) = install_coder(&a, "Coder").await;
    a.send(&a.maya, "POST", "/api/account/signing-key", None).await;
    // Maya writes a plain comment on an issue; she never delegates nor mentions the agent.
    let issue = uuid::Uuid::new_v4().to_string();
    a.store.mutate(&a.maya, None, &[m("issues", &issue, "create", json!({"team_id": a.tng, "title": "Socket options"}))]).unwrap();
    let comment = uuid::Uuid::new_v4().to_string();
    a.store.mutate(&a.maya, None, &[m("comments", &comment, "create", json!({"issue_id": issue, "body": "We should rename these."}))]).unwrap();
    // The agent opens its own session on her comment: it names her as the session's person…
    let d = a.gql(&bot, "mutation($i: AgentSessionCreateOnComment!) { agentSessionCreateOnComment(input: $i) { success agentSession { id creator { id } } } }", json!({"i": {"commentId": comment}})).await;
    let sid = d["data"]["agentSessionCreateOnComment"]["agentSession"]["id"].as_str().unwrap_or_else(|| panic!("{d}")).to_string();
    assert_eq!(d["data"]["agentSessionCreateOnComment"]["agentSession"]["creator"]["id"], json!(a.maya));
    let _ = coder;
    // …but she didn't start it, so Tangent signs nothing with her key.
    let (s, e) = a.call(&bot, "POST", &format!("/api/agent-sessions/{sid}/sign"), Some(json!({"payload": commit_payload("Rename")}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    assert!(e["error"]["message"].as_str().unwrap_or_default().contains("didn't start"), "{e}");
    let (_, st) = a.call(&bot, "GET", &format!("/api/agent-sessions/{sid}/commit-signing"), None).await;
    assert_eq!(st["can_sign"], false, "{st}");
}

#[tokio::test]
async fn rev27_only_commit_objects_on_open_sessions_are_signed() {
    let a = app().await;
    let (bot, coder) = install_coder(&a, "Coder").await;
    let (other_bot, _) = install_coder(&a, "Other").await;
    a.send(&a.maya, "POST", "/api/account/signing-key", None).await;
    let sid = delegated_session(&a, &a.maya, &coder, "Resume after sleep");
    let sign = format!("/api/agent-sessions/{sid}/sign");
    // Her delegated session signs a commit object.
    let (s, v) = a.call(&bot, "POST", &sign, Some(json!({"payload": commit_payload("Resume")}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // Anything that isn't a commit object is refused: free text, a tag, an already signed commit.
    for bad in [
        "please sign this".to_string(),
        "object 4b825dc642cb6eb9a060e54bf8d69288fbee4904\ntype commit\ntag v1\ntagger A <a@x> 1 +0000\n\nv1\n".to_string(),
        "tree nothex\nauthor A <a@x> 1 +0000\ncommitter A <a@x> 1 +0000\n\nx\n".to_string(),
        "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\ncommitter A <a@x> 1 +0000\n\nno author\n".to_string(),
        commit_payload("x").replacen("\n\n", "\ngpgsig -----BEGIN SSH SIGNATURE-----\n -----END SSH SIGNATURE-----\n\n", 1),
    ] {
        let (s, e) = a.call(&bot, "POST", &sign, Some(json!({"payload": bad}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad:?}: {e}");
    }
    // Another agent can't sign on this session.
    assert_eq!(a.call(&other_bot, "POST", &sign, Some(json!({"payload": commit_payload("x")}))).await.0, StatusCode::NOT_FOUND);
    // The agent answers: the session is complete. Signing and diff updates are refused…
    let d = a.gql(&bot, "mutation($i: AgentActivityCreateInput!) { agentActivityCreate(input: $i) { success } }", json!({"i": {"agentSessionId": sid, "content": {"type": "response", "body": "Done."}}})).await;
    assert_eq!(d["data"]["agentActivityCreate"]["success"], true, "{d}");
    let (s, e) = a.call(&bot, "POST", &sign, Some(json!({"payload": commit_payload("Late")}))).await;
    assert_eq!(s, StatusCode::CONFLICT, "complete: {e}");
    let (s, e) = a.call(&bot, "PUT", &format!("/api/agent-sessions/{sid}/diff"), Some(json!({"diff": "late"}))).await;
    assert_eq!(s, StatusCode::CONFLICT, "complete: {e}");
    // …until Maya prompts it again: open again, it may sign and send its diff.
    let (s, p) = a.send(&a.maya, "POST", &format!("/api/agent-sessions/{sid}/prompt"), Some(json!({"body": "One more thing"}))).await;
    assert!(s.is_success(), "{s} {p}");
    assert_eq!(a.call(&bot, "POST", &sign, Some(json!({"payload": commit_payload("Again")}))).await.0, StatusCode::OK);
    assert_eq!(a.call(&bot, "PUT", &format!("/api/agent-sessions/{sid}/diff"), Some(json!({"diff": "again"}))).await.0, StatusCode::OK);
    // Error, stale and dismissed sessions are ended too.
    for (status, dismissed) in [("error", false), ("stale", false), ("active", true)] {
        a.store
            .with_conn(|c| c.execute("UPDATE agent_sessions SET status = ?2, dismissed_at = CASE WHEN ?3 THEN '2026-12-11T00:00:00.000Z' END WHERE id = ?1", rusqlite::params![sid, status, dismissed]))
            .unwrap();
        let (s, e) = a.call(&bot, "POST", &sign, Some(json!({"payload": commit_payload("x")}))).await;
        assert_eq!(s, StatusCode::CONFLICT, "{status} dismissed={dismissed}: {e}");
        let (s, e) = a.call(&bot, "PUT", &format!("/api/agent-sessions/{sid}/diff"), Some(json!({"diff": format!("x{status}")}))).await;
        assert_eq!(s, StatusCode::CONFLICT, "{status} dismissed={dismissed}: {e}");
    }
}
