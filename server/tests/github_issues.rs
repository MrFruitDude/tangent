//! GitHub Issues sync (`github_issues.rs`, GIT-35 to GIT-38): repositories mapped to teams one
//! way or two ways, the fields and the synced comment thread in both directions, no echo loops,
//! the banner, team moves, repository transfers and stopping by removing the attachment.
//!
//! Signed webhook fixtures go in through `POST /api/github/webhook`; everything Tangent sends
//! goes to a local mock of GitHub's REST API (installation tokens minted with the app's RS256
//! JWT), which records each call so the tests assert the exact requests, and that none follow
//! Tangent's own echoes.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tangent_server::compat::Config;
use tangent_server::github::sign;
use tangent_server::store::Mutation;
use tangent_server::{Store, github_app, github_issues, router_with, seed};
use tower::ServiceExt;

#[derive(Clone, Debug)]
struct Call {
    method: String,
    path: String,
    auth: String,
    body: Value,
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

/// A stand-in for GitHub's issues API. New issues get numbers from 100; a PATCH whose title
/// contains "REFUSE" is refused with 422, like a validation failure. While `down` is set, every
/// POST that creates an issue or a comment fails with 503, as in an outage.
async fn mock_github() -> (String, Calls, Arc<AtomicBool>) {
    let calls: Calls = Arc::new(Mutex::new(vec![]));
    let seen = calls.clone();
    let down = Arc::new(AtomicBool::new(false));
    let outage = down.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: String| {
        let seen = seen.clone();
        let outage = outage.clone();
        async move {
            let path = uri.path().to_string();
            let call = Call {
                method: method.to_string(),
                path: path.clone(),
                auth: headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string(),
                body: serde_json::from_str(&body).unwrap_or(Value::Null),
            };
            seen.lock().unwrap().push(call.clone());
            let reply = |s: StatusCode, v: Value| (s, [("content-type", "application/json")], v.to_string());
            if let Some(rest) = path.strip_prefix("/app/installations/") {
                let id = rest.trim_end_matches("/access_tokens");
                return reply(StatusCode::CREATED, json!({"token": format!("ghs_inst_{id}"), "expires_at": "2099-01-01T00:00:00Z"}));
            }
            if !call.auth.starts_with("Bearer ghs_inst_") {
                return reply(StatusCode::UNAUTHORIZED, json!({"message": "Bad credentials"}));
            }
            let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
            if method == Method::POST && outage.load(Ordering::SeqCst) && (path.ends_with("/issues") || path.ends_with("/comments")) {
                return reply(StatusCode::SERVICE_UNAVAILABLE, json!({"message": "Service Unavailable"}));
            }
            // /repos/{owner}/{repo}/issues
            if segs.len() == 4 && segs[3] == "issues" && method == Method::POST {
                let n = 100 + seen.lock().unwrap().iter().filter(|c| c.method == "POST" && c.path.ends_with("/issues")).count() as i64 - 1;
                let repo = format!("{}/{}", segs[1], segs[2]);
                return reply(StatusCode::CREATED, json!({"id": 4_000_000 + n, "number": n, "html_url": format!("https://github.com/{repo}/issues/{n}"), "state": "open"}));
            }
            if segs.len() == 5 && segs[3] == "issues" && method == Method::PATCH {
                if call.body["title"].as_str().is_some_and(|t| t.contains("REFUSE")) {
                    return reply(StatusCode::UNPROCESSABLE_ENTITY, json!({"message": "Validation Failed: title is too long"}));
                }
                return reply(StatusCode::OK, json!({"number": segs[4].parse::<i64>().unwrap_or(0)}));
            }
            if path.ends_with("/comments") && method == Method::POST {
                let n = seen.lock().unwrap().iter().filter(|c| c.method == "POST" && c.path.ends_with("/comments")).count() as i64;
                return reply(StatusCode::CREATED, json!({"id": 990_000 + n}));
            }
            if path.contains("/issues/comments/") {
                return if method == Method::DELETE { (StatusCode::NO_CONTENT, [("content-type", "application/json")], String::new()) } else { reply(StatusCode::OK, json!({"id": 1})) };
            }
            if path.ends_with("/sub_issues") || path.ends_with("/sub_issue") {
                return reply(StatusCode::CREATED, json!({"ok": true}));
            }
            reply(StatusCode::NOT_FOUND, json!({"message": "Not Found"}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), calls, down)
}

struct App {
    router: Router,
    store: Arc<Store>,
    admin: String,
    maya: String,
    team: String,
    ops: String,
    token: String,
    maya_token: String,
    api: String,
    calls: Calls,
    down: Arc<AtomicBool>,
}

const SECRET: &str = "whsec-github-com";

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/github/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

/// Teams TNG and OPS, Ada (owner, no GitHub account), Maya (member, GitHub `maya`), the
/// github.com app pointed at the mock, and installation 4100 on tangent-dev/tangent, /web and
/// /ops.
async fn app() -> App {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let maya = store.create_user("Maya Member", Some("maya@example.com"), "#654321").unwrap();
    tangent_server::auth::set_role(&store, &maya, "member").unwrap();
    let token = store.create_token(&admin, "test").unwrap();
    let maya_token = store.create_token(&maya, "test").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    let (ops, _) = seed::create_team(&store, &admin, "OPS", "Operations", "#111").unwrap();
    for t in [&team, &ops] {
        store.mutate(&admin, None, &[m("team_members", &format!("tm-maya-{t}"), "create", json!({"team_id": t, "user_id": maya}))]).unwrap();
    }
    store.with_conn(|c| c.execute("INSERT INTO user_identities (id, user_id, provider, external_id, login, created_at) VALUES ('ident-1', ?1, 'github', '5001', 'maya', '2026-12-01T00:00:00.000Z')", [&maya])).unwrap();
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (api, calls, down) = mock_github().await;
    let mut config = Config::new("http://tangent.test");
    config.github_webhook_secret = Some(SECRET.into());
    let router = router_with(store.clone(), config);
    github_app::start(&store);
    github_issues::start(&store);
    let a = App { router, store, admin, maya, team, ops, token, maya_token, api, calls, down };
    a.ok(
        "PUT",
        "/api/github/hosts",
        json!({"kind": "github", "app_id": "424242", "app_slug": "tangent-app", "private_key": key_pem(), "webhook_secret": SECRET, "api_url": a.api}),
    )
    .await;
    let mut inst = fixture("installation_created");
    inst["repositories"] = json!([
        {"id": 901, "name": "tangent", "full_name": "tangent-dev/tangent", "private": false},
        {"id": 902, "name": "web", "full_name": "tangent-dev/web", "private": false},
        {"id": 903, "name": "ops", "full_name": "tangent-dev/ops", "private": true}
    ]);
    a.deliver("installation", &inst).await;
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

    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.http(method, path, Some(body), None).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        v
    }

    async fn deliver(&self, event: &str, payload: &Value) -> Value {
        let body = serde_json::to_vec(payload).unwrap();
        let req = Request::post("/api/github/webhook").header("content-type", "application/json").header("x-github-event", event).header("x-hub-signature-256", sign(SECRET, &body)).body(Body::from(body)).unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        assert_eq!(status, StatusCode::OK, "{v}");
        v
    }

    async fn map(&self, repo: &str, team: &str, direction: &str) -> String {
        self.ok("POST", "/api/github/issue-sync/mappings", json!({"repo": repo, "team_id": team, "direction": direction})).await["id"].as_str().unwrap().to_string()
    }

    fn issue(&self, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::ISSUES, id).unwrap().unwrap())
    }

    fn q<T: rusqlite::types::FromSql>(&self, sql: &str, p: &[&dyn rusqlite::ToSql]) -> T {
        self.store.with_conn(|c| c.query_row(sql, p, |r| r.get(0))).unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    fn issue_for(&self, gh_id: i64) -> String {
        self.q("SELECT issue_id FROM github_issue_links WHERE gh_id = ?1", &[&gh_id])
    }

    fn state_type(&self, issue: &str) -> String {
        self.q("SELECT s.type FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.id = ?1", &[&issue])
    }

    fn label_names(&self, issue: &str) -> Vec<String> {
        let row = self.issue(issue);
        let mut v: Vec<String> = row["label_ids"].as_array().unwrap().iter().map(|id| self.q("SELECT name FROM labels WHERE id = ?1", &[&id.as_str().unwrap()])).collect();
        v.sort();
        v
    }

    /// Tangent's writes to GitHub (no token mints).
    fn writes(&self) -> Vec<Call> {
        self.calls.lock().unwrap().iter().filter(|c| !c.path.starts_with("/app/")).cloned().collect()
    }

    fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }

    async fn dispatch(&self) -> usize {
        github_issues::dispatch_pending(&self.store).await
    }

    fn mutate(&self, actor: &str, muts: &[Mutation]) -> Result<(), String> {
        self.store.mutate(actor, None, muts).map(|_| ()).map_err(|e| e.message)
    }
}

fn opened(id: i64, number: i64, repo: &str, title: &str) -> Value {
    let mut p = fixture("issues_opened");
    p["issue"]["id"] = json!(id);
    p["issue"]["number"] = json!(number);
    p["issue"]["title"] = json!(title);
    p["issue"]["html_url"] = json!(format!("https://github.com/{repo}/issues/{number}"));
    p["repository"]["full_name"] = json!(repo);
    p
}

fn edited(base: &Value, sender: &str, sender_type: &str, f: impl FnOnce(&mut Value)) -> Value {
    let mut p = base.clone();
    p["action"] = json!("edited");
    p["sender"] = json!({"login": sender, "type": sender_type});
    f(&mut p["issue"]);
    p
}

/// GIT-35: issues opened in mapped repositories get synced copies in the chosen team, and
/// several repositories may feed one team one way. Only admins map; a repository maps to one
/// team; repositories the app isn't installed on are refused. Existing issues, unmapped
/// repositories and pull requests don't sync, and a one-way team sends nothing to GitHub.
#[tokio::test]
async fn git35_one_way_repos_feed_a_team() {
    let a = app().await;
    // Who may manage integrations is a workspace permission; here admins only.
    a.ok("PUT", "/api/workspace/permissions", json!({"manage_integrations": "admin"})).await;
    let (s, _) = a.http("POST", "/api/github/issue-sync/mappings", Some(json!({"repo": "tangent-dev/tangent", "team_id": a.team, "direction": "one_way"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "members can't map repositories");
    a.map("tangent-dev/tangent", &a.team, "one_way").await;
    a.map("tangent-dev/web", &a.team, "one_way").await;
    for (body, why) in [
        (json!({"repo": "tangent-dev/tangent", "team_id": a.ops, "direction": "one_way"}), "already syncs"),
        (json!({"repo": "someone/else", "team_id": a.ops, "direction": "one_way"}), "isn't installed"),
        (json!({"repo": "tangent-dev/ops", "team_id": a.ops, "direction": "sideways"}), "direction"),
    ] {
        let (s, v) = a.http("POST", "/api/github/issue-sync/mappings", Some(body), None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(why), "{why}: {v}");
    }
    let listing = a.ok("GET", "/api/github/issue-sync", json!(null)).await;
    assert_eq!(listing["mappings"].as_array().unwrap().len(), 2, "{listing}");
    assert_eq!(listing["repos"].as_array().unwrap().len(), 3);

    // An issue opened in each mapped repository arrives in TNG.
    let out = a.deliver("issues", &opened(3000101, 41, "tangent-dev/tangent", "Crash when the laptop wakes from sleep")).await;
    assert!(out["issue_sync"].as_str().unwrap().contains("created"), "{out}");
    a.deliver("issues", &opened(3000201, 5, "tangent-dev/web", "Docs typo")).await;
    let i1 = a.issue_for(3000101);
    let i2 = a.issue_for(3000201);
    assert_eq!(a.issue(&i1)["team_id"], a.team);
    assert_eq!(a.issue(&i2)["team_id"], a.team);
    let row = a.issue(&i1);
    assert_eq!(row["title"], "Crash when the laptop wakes from sleep");
    assert_eq!(row["description"], "Steps: close the lid, open it again.");
    assert_eq!(row["priority"], 2, "the priority label becomes the priority");
    assert_eq!(row["assignee_id"], a.maya, "GitHub's assignee maps through the connected account");
    assert_eq!(row["source"], "github");
    assert_eq!(row["created_as"]["name"], "octo-reporter", "an author without an account shows by login");
    assert_eq!(a.label_names(&i1), vec!["bug"], "priority labels are not labels; missing labels are made");
    // The attachment (an external link) and the synced thread.
    let (src, ext, url): (String, String, String) = a.store.with_conn(|c| c.query_row("SELECT source, external_id, url FROM attachments WHERE issue_id = ?1", [&i1], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))).unwrap();
    assert_eq!((src.as_str(), ext.as_str(), url.as_str()), ("github", "tangent-dev/tangent#41", "https://github.com/tangent-dev/tangent/issues/41"));
    let thread: String = a.q("SELECT thread_id FROM github_issue_links WHERE issue_id = ?1", &[&i1]);
    assert_eq!(a.q::<String>("SELECT user_id FROM comments WHERE id = ?1", &[&thread]), tangent_server::github::GITHUB_USER_ID);

    // A redelivery creates nothing new; unmapped repositories, pull requests and edits of
    // issues opened before the mapping are ignored.
    a.deliver("issues", &opened(3000101, 41, "tangent-dev/tangent", "Crash when the laptop wakes from sleep")).await;
    assert_eq!(a.q::<i64>("SELECT COUNT(*) FROM github_issue_links", &[]), 2);
    let out = a.deliver("issues", &opened(3000301, 9, "tangent-dev/ops", "Elsewhere")).await;
    assert_eq!(out["ignored"], "the repository isn't synced");
    let mut pr = opened(3000401, 10, "tangent-dev/tangent", "A PR");
    pr["issue"]["pull_request"] = json!({"url": "x"});
    assert_eq!(a.deliver("issues", &pr).await["ignored"], "a pull request");
    let old = edited(&opened(2999999, 3, "tangent-dev/tangent", "Old"), "maya", "User", |_| {});
    assert_eq!(a.deliver("issues", &old).await["ignored"], "not a synced issue");

    // One-way: an issue created in TNG stays in Tangent.
    a.clear();
    a.mutate(&a.admin, &[m("issues", "local-1", "create", json!({"team_id": a.team, "title": "Only here"}))]).unwrap();
    a.dispatch().await;
    assert!(a.writes().is_empty(), "{:?}", a.writes());
}

/// GIT-36: one repository per team syncs two ways. New issues in the team are created in it,
/// with their title, body, labels, priority label and assignee; a second two-way repository is
/// refused; the two-way repository can be changed later.
#[tokio::test]
async fn git36_two_way_creates_both_ways_and_the_repo_can_change() {
    let a = app().await;
    let id = a.map("tangent-dev/tangent", &a.team, "two_way").await;
    let (s, v) = a.http("POST", "/api/github/issue-sync/mappings", Some(json!({"repo": "tangent-dev/web", "team_id": a.team, "direction": "two_way"})), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("one two-way repository"), "{v}");
    a.map("tangent-dev/web", &a.team, "one_way").await;

    // GitHub -> Tangent still works on the two-way repository.
    a.deliver("issues", &opened(3000101, 41, "tangent-dev/tangent", "From GitHub")).await;
    let from_gh = a.issue_for(3000101);
    a.clear();
    a.dispatch().await;
    assert!(a.writes().is_empty(), "a synced copy is not sent back: {:?}", a.writes());

    // Tangent -> GitHub.
    let bug: String = a.q("SELECT id FROM labels WHERE name = 'bug'", &[]);
    a.mutate(&a.admin, &[m("issues", "t-1", "create", json!({"team_id": a.team, "title": "Made in Tangent", "description": "Body text", "priority": 1, "label_ids": [bug], "assignee_id": a.maya}))]).unwrap();
    assert_eq!(a.dispatch().await, 1);
    let w = a.writes();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!((w[0].method.as_str(), w[0].path.as_str()), ("POST", "/repos/tangent-dev/tangent/issues"));
    assert_eq!(w[0].auth, "Bearer ghs_inst_4100");
    assert_eq!(w[0].body, json!({"title": "Made in Tangent", "body": "Body text", "labels": ["bug", "priority: urgent"], "assignees": ["maya"]}));
    let n: i64 = a.q("SELECT number FROM github_issue_links WHERE issue_id = 't-1'", &[]);
    assert_eq!(n, 100);
    assert_eq!(a.q::<String>("SELECT url FROM attachments WHERE issue_id = 't-1' AND source = 'github'", &[]), "https://github.com/tangent-dev/tangent/issues/100");
    assert!(a.q::<Option<String>>("SELECT thread_id FROM github_issue_links WHERE issue_id = 't-1'", &[]).is_some());
    // Nothing more to send: the poster doesn't echo its own link, attachment or thread.
    a.clear();
    a.dispatch().await;
    assert!(a.writes().is_empty(), "{:?}", a.writes());
    let _ = from_gh;

    // Move two-way sync to another repository (Edit link): new issues go there.
    let (s, v) = a.http("PUT", &format!("/api/github/issue-sync/mappings/{id}"), Some(json!({"repo": "tangent-dev/web"})), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "web already feeds a team: {v}");
    let web: String = a.q("SELECT id FROM github_issue_repos WHERE repo = 'tangent-dev/web'", &[]);
    a.ok("DELETE", &format!("/api/github/issue-sync/mappings/{web}"), json!(null)).await;
    let out = a.ok("PUT", &format!("/api/github/issue-sync/mappings/{id}"), json!({"repo": "tangent-dev/web"})).await;
    assert_eq!(out["mappings"][0]["repo"], "tangent-dev/web");
    assert_eq!(out["mappings"][0]["direction"], "two_way");
    a.mutate(&a.admin, &[m("issues", "t-2", "create", json!({"team_id": a.team, "title": "After the move"}))]).unwrap();
    a.dispatch().await;
    assert_eq!(a.writes().iter().filter(|c| c.method == "POST").map(|c| c.path.clone()).collect::<Vec<_>>(), vec!["/repos/tangent-dev/web/issues"]);
    // The audit log records each change.
    assert!(a.q::<i64>("SELECT COUNT(*) FROM audit_events WHERE type = 'integration.github_issue_sync_changed'", &[]) >= 4);
}

/// GIT-37: title, body, status, assignee, labels, priority and the sub-issue tree sync both
/// ways, and only the synced thread's comments cross over. GitHub's echoes of Tangent's own
/// writes (from the app's bot, or equal to the values last seen) write nothing and send nothing.
#[tokio::test]
async fn git37_fields_and_thread_sync_both_ways_without_echo() {
    let a = app().await;
    a.map("tangent-dev/tangent", &a.team, "one_way").await;
    let base = opened(3000101, 41, "tangent-dev/tangent", "Crash when the laptop wakes from sleep");
    a.deliver("issues", &base).await;
    let i = a.issue_for(3000101);

    // GitHub -> Tangent: title, body, closed as completed, labels (priority low), unassigned.
    let gh_edit = edited(&base, "octo-reporter", "User", |is| {
        is["title"] = json!("Crash on wake");
        is["body"] = json!("New body");
        is["state"] = json!("closed");
        is["state_reason"] = json!("completed");
        is["labels"] = json!([{"name": "bug"}, {"name": "regression"}, {"name": "priority: low"}]);
        is["assignees"] = json!([]);
    });
    let out = a.deliver("issues", &gh_edit).await;
    assert!(out["issue_sync"].as_str().unwrap().contains("updated"), "{out}");
    let row = a.issue(&i);
    assert_eq!(row["title"], "Crash on wake");
    assert_eq!(row["description"], "New body");
    assert_eq!(a.state_type(&i), "completed");
    assert_eq!(row["priority"], 4);
    assert!(row["assignee_id"].is_null());
    assert_eq!(a.label_names(&i), vec!["bug", "regression"]);
    a.clear();
    a.dispatch().await;
    assert!(a.writes().is_empty(), "GitHub's change is not sent back: {:?}", a.writes());
    // Reopened, then closed as not planned.
    let reopen = edited(&gh_edit, "octo-reporter", "User", |is| {
        is["state"] = json!("open");
        is["state_reason"] = json!("reopened");
    });
    a.deliver("issues", &reopen).await;
    assert_eq!(a.state_type(&i), "unstarted");
    let not_planned = edited(&reopen, "octo-reporter", "User", |is| {
        is["state"] = json!("closed");
        is["state_reason"] = json!("not_planned");
    });
    a.deliver("issues", &not_planned).await;
    assert_eq!(a.state_type(&i), "canceled");

    // Tangent -> GitHub, edits flow both ways even for one-way repositories.
    a.deliver("issues", &edited(&not_planned, "octo-reporter", "User", |is| {
        is["state"] = json!("open");
        is["state_reason"] = json!("reopened");
    }))
    .await;
    a.clear();
    let done: String = a.q("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'completed' LIMIT 1", &[&a.team]);
    a.mutate(&a.maya, &[m("issues", &i, "update", json!({"title": "Crash on wake (macOS 15)", "priority": 2, "assignee_id": a.maya, "state_id": done}))]).unwrap();
    a.dispatch().await;
    let w = a.writes();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!((w[0].method.as_str(), w[0].path.as_str()), ("PATCH", "/repos/tangent-dev/tangent/issues/41"));
    assert_eq!(
        w[0].body,
        json!({"title": "Crash on wake (macOS 15)", "labels": ["bug", "priority: high", "regression"], "assignees": ["maya"], "state": "closed", "state_reason": "completed"})
    );
    // GitHub's echo of that edit: from the app's bot it is skipped outright; from a person with
    // the same values it changes nothing; either way nothing goes back.
    let echo = edited(&base, "tangent-app[bot]", "Bot", |is| {
        is["title"] = json!("Crash on wake (macOS 15)");
        is["body"] = json!("New body");
        is["state"] = json!("closed");
        is["state_reason"] = json!("completed");
        is["labels"] = json!([{"name": "bug"}, {"name": "priority: high"}, {"name": "regression"}]);
        is["assignees"] = json!([{"login": "maya"}]);
    });
    assert_eq!(a.deliver("issues", &echo).await["ignored"], "Tangent's own change");
    let mut same = echo.clone();
    same["sender"] = json!({"login": "maya", "type": "User"});
    assert!(a.deliver("issues", &same).await["issue_sync"].as_str().unwrap().contains("nothing changed"));
    let ops_before: i64 = a.q("SELECT COUNT(*) FROM ops WHERE entity = 'issues' AND entity_id = ?1", &[&i]);
    a.clear();
    a.dispatch().await;
    assert!(a.writes().is_empty(), "no echo loop: {:?}", a.writes());
    assert_eq!(a.q::<i64>("SELECT COUNT(*) FROM ops WHERE entity = 'issues' AND entity_id = ?1", &[&i]), ops_before);
    // A GitHub assignee without a connected account stays on GitHub: Tangent doesn't clear it.
    a.deliver("issues", &edited(&same, "octo-reporter", "User", |is| is["assignees"] = json!([{"login": "stranger"}]))).await;
    a.clear();
    a.mutate(&a.maya, &[m("issues", &i, "update", json!({"title": "Crash on wake (macOS 15.1)"}))]).unwrap();
    a.dispatch().await;
    assert_eq!(a.writes()[0].body, json!({"title": "Crash on wake (macOS 15.1)"}));

    // The sub-issue tree: a second synced issue becomes a sub-issue on GitHub, and GitHub's
    // sub-issue events set the parent in Tangent.
    a.deliver("issues", &opened(3000102, 42, "tangent-dev/tangent", "Log the wake event")).await;
    let child = a.issue_for(3000102);
    a.deliver("sub_issues", &fixture("sub_issues_parent_added")).await;
    assert_eq!(a.issue(&child)["parent_id"], i);
    a.clear();
    a.dispatch().await;
    assert!(a.writes().is_empty(), "{:?}", a.writes());
    a.mutate(&a.maya, &[m("issues", &child, "update", json!({"parent_id": null}))]).unwrap();
    a.dispatch().await;
    let w = a.writes();
    assert_eq!((w[0].method.as_str(), w[0].path.as_str()), ("DELETE", "/repos/tangent-dev/tangent/issues/41/sub_issue"));
    assert_eq!(w[0].body, json!({"sub_issue_id": 3000102}));
    a.clear();
    a.mutate(&a.maya, &[m("issues", &child, "update", json!({"parent_id": i}))]).unwrap();
    a.dispatch().await;
    let w = a.writes();
    assert_eq!((w[0].method.as_str(), w[0].path.as_str()), ("POST", "/repos/tangent-dev/tangent/issues/41/sub_issues"));
    assert_eq!(w[0].body, json!({"sub_issue_id": 3000102, "replace_parent": true}));
    // A parent that isn't synced: the child has no parent on GitHub, and nothing is sent.
    a.mutate(&a.admin, &[m("issues", "loose", "create", json!({"team_id": a.team, "title": "Not synced"}))]).unwrap();
    a.dispatch().await;
    a.clear();
    a.mutate(&a.maya, &[m("issues", &child, "update", json!({"parent_id": "loose"}))]).unwrap();
    a.dispatch().await;
    assert_eq!(a.writes().iter().map(|c| c.path.clone()).collect::<Vec<_>>(), vec!["/repos/tangent-dev/tangent/issues/41/sub_issue"]);

    // Comments: only the synced thread crosses over.
    let thread: String = a.q("SELECT thread_id FROM github_issue_links WHERE issue_id = ?1", &[&i]);
    a.deliver("issue_comment", &fixture("issue_comment_created")).await;
    let (reply_id, parent, body): (String, String, String) = a.store.with_conn(|c| c.query_row("SELECT id, parent_id, body FROM comments WHERE issue_id = ?1 AND parent_id IS NOT NULL", [&i], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))).unwrap();
    assert_eq!((parent.as_str(), body.as_str()), (thread.as_str(), "Still happens on the latest build."));
    assert_eq!(a.q::<String>("SELECT json_extract(created_as, '$.name') FROM comments WHERE id = ?1", &[&reply_id]), "octo-reporter");
    a.clear();
    a.dispatch().await;
    assert!(a.writes().is_empty(), "an arrived comment is not posted back: {:?}", a.writes());
    // A reply in the thread posts to GitHub with its author's name; a top-level comment doesn't.
    a.mutate(&a.maya, &[m("comments", "c-thread", "create", json!({"issue_id": i, "parent_id": thread, "body": "Fixed in 1.4"}))]).unwrap();
    a.mutate(&a.maya, &[m("comments", "c-private", "create", json!({"issue_id": i, "body": "Internal note"}))]).unwrap();
    a.dispatch().await;
    let w = a.writes();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!((w[0].method.as_str(), w[0].path.as_str()), ("POST", "/repos/tangent-dev/tangent/issues/41/comments"));
    assert_eq!(w[0].body, json!({"body": "**Maya Member** (from Tangent):\n\nFixed in 1.4"}));
    // GitHub's echo of that reply (from the bot) adds nothing.
    let mut echo_c = fixture("issue_comment_created");
    echo_c["comment"] = json!({"id": 990001, "body": "**Maya Member** (from Tangent):\n\nFixed in 1.4", "user": {"login": "tangent-app[bot]", "type": "Bot"}});
    echo_c["sender"] = json!({"login": "tangent-app[bot]", "type": "Bot"});
    a.deliver("issue_comment", &echo_c).await;
    assert_eq!(a.q::<i64>("SELECT COUNT(*) FROM comments WHERE issue_id = ?1", &[&i]), 4, "thread root, GitHub reply, Maya's reply, private note");
    // Edits and deletes follow.
    a.clear();
    a.mutate(&a.maya, &[m("comments", "c-thread", "update", json!({"body": "Fixed in 1.4.1"}))]).unwrap();
    a.dispatch().await;
    assert_eq!(a.writes()[0].method, "PATCH");
    assert!(a.writes()[0].path.starts_with("/repos/tangent-dev/tangent/issues/comments/"));
    a.clear();
    a.mutate(&a.maya, &[m("comments", "c-thread", "delete", json!({}))]).unwrap();
    a.dispatch().await;
    assert_eq!(a.writes()[0].method, "DELETE");
    let mut gh_edit_c = fixture("issue_comment_created");
    gh_edit_c["action"] = json!("edited");
    gh_edit_c["comment"]["body"] = json!("Still happens on 1.4.1.");
    a.deliver("issue_comment", &gh_edit_c).await;
    assert_eq!(a.q::<String>("SELECT body FROM comments WHERE id = ?1", &[&reply_id]), "Still happens on 1.4.1.");
    gh_edit_c["action"] = json!("deleted");
    a.deliver("issue_comment", &gh_edit_c).await;
    assert_eq!(a.q::<i64>("SELECT COUNT(*) FROM comments WHERE id = ?1", &[&reply_id]), 0);
    // Replying in the thread needs a connected GitHub account.
    let e = a.mutate(&a.admin, &[m("comments", "c-ada", "create", json!({"issue_id": i, "parent_id": thread, "body": "Hi"}))]).unwrap_err();
    assert!(e.contains("Connect your GitHub account"), "{e}");
    a.mutate(&a.admin, &[m("comments", "c-ada2", "create", json!({"issue_id": i, "body": "Top level is fine"}))]).unwrap();
}

/// GIT-38: the banner shows the sync state and errors; a synced issue moved to another team
/// keeps syncing; a GitHub issue transferred to another synced repository follows, with its
/// team; removing the GitHub attachment stops the sync.
#[tokio::test]
async fn git38_banner_moves_transfers_and_detaching() {
    let a = app().await;
    a.map("tangent-dev/tangent", &a.team, "one_way").await;
    a.map("tangent-dev/ops", &a.ops, "one_way").await;
    let base = opened(3000101, 41, "tangent-dev/tangent", "Crash when the laptop wakes from sleep");
    a.deliver("issues", &base).await;
    let i = a.issue_for(3000101);
    let banner = a.ok("GET", &format!("/api/github/issue-sync/issues/{i}"), json!(null)).await;
    assert_eq!(banner["linked"], true);
    assert_eq!(banner["state"], "synced");
    assert_eq!(banner["repo"], "tangent-dev/tangent");
    assert_eq!(banner["number"], 41);
    assert_eq!(banner["url"], "https://github.com/tangent-dev/tangent/issues/41");
    assert_eq!(banner["account_linked"], false, "Ada has no GitHub account");
    let (_, maya_banner) = a.http("GET", &format!("/api/github/issue-sync/issues/{i}"), None, Some(&a.maya_token)).await;
    assert_eq!(maya_banner["account_linked"], true);
    a.mutate(&a.admin, &[m("issues", "plain", "create", json!({"team_id": a.team, "title": "Plain"}))]).unwrap();
    assert_eq!(a.ok("GET", "/api/github/issue-sync/issues/plain", json!(null)).await["linked"], false);

    // A refusal shows on the banner; the next good write clears it.
    a.dispatch().await;
    a.mutate(&a.admin, &[m("issues", &i, "update", json!({"title": "REFUSE this title"}))]).unwrap();
    a.dispatch().await;
    let banner = a.ok("GET", &format!("/api/github/issue-sync/issues/{i}"), json!(null)).await;
    assert_eq!(banner["state"], "error");
    assert_eq!(banner["error"], "GitHub refused the last change: Validation Failed: title is too long", "{banner}");
    a.mutate(&a.admin, &[m("issues", &i, "update", json!({"title": "Crash on wake"}))]).unwrap();
    a.dispatch().await;
    assert_eq!(a.ok("GET", &format!("/api/github/issue-sync/issues/{i}"), json!(null)).await["state"], "synced");
    // Refused again, then set back to what GitHub still holds: nothing to send, and the two
    // sides agree, so the banner clears.
    a.mutate(&a.admin, &[m("issues", &i, "update", json!({"title": "REFUSE again"}))]).unwrap();
    a.dispatch().await;
    assert_eq!(a.ok("GET", &format!("/api/github/issue-sync/issues/{i}"), json!(null)).await["state"], "error");
    a.clear();
    a.mutate(&a.admin, &[m("issues", &i, "update", json!({"title": "Crash on wake"}))]).unwrap();
    a.dispatch().await;
    assert!(a.writes().is_empty(), "{:?}", a.writes());
    assert_eq!(a.ok("GET", &format!("/api/github/issue-sync/issues/{i}"), json!(null)).await["state"], "synced");

    // Moved to OPS in Tangent: still synced with tangent-dev/tangent#41.
    a.mutate(&a.admin, &[m("issues", &i, "update", json!({"team_id": a.ops}))]).unwrap();
    a.clear();
    a.mutate(&a.admin, &[m("issues", &i, "update", json!({"title": "Crash on wake, moved"}))]).unwrap();
    a.dispatch().await;
    assert_eq!(a.writes().iter().map(|c| c.path.clone()).collect::<Vec<_>>(), vec!["/repos/tangent-dev/tangent/issues/41"]);
    a.deliver("issues", &edited(&base, "octo-reporter", "User", |is| is["body"] = json!("Edited on GitHub after the move"))).await;
    assert_eq!(a.issue(&i)["description"], "Edited on GitHub after the move");
    // Back to TNG, then the GitHub issue is transferred to tangent-dev/ops (mapped to OPS): the
    // link, the attachment and the team follow.
    a.mutate(&a.admin, &[m("issues", &i, "update", json!({"team_id": a.team}))]).unwrap();
    let out = a.deliver("issues", &fixture("issues_transferred")).await;
    assert!(out["issue_sync"].as_str().unwrap().contains("tangent-dev/ops#7"), "{out}");
    assert_eq!(a.issue(&i)["team_id"], a.ops);
    assert_eq!(a.q::<String>("SELECT url FROM attachments WHERE issue_id = ?1 AND source = 'github'", &[&i]), "https://github.com/tangent-dev/ops/issues/7");
    a.clear();
    a.mutate(&a.admin, &[m("issues", &i, "update", json!({"title": "After the transfer"}))]).unwrap();
    a.dispatch().await;
    assert_eq!(a.writes().iter().map(|c| c.path.clone()).collect::<Vec<_>>(), vec!["/repos/tangent-dev/ops/issues/7"]);

    // Removing the GitHub attachment stops the sync, both ways.
    let att: String = a.q("SELECT id FROM attachments WHERE issue_id = ?1 AND source = 'github'", &[&i]);
    a.mutate(&a.admin, &[m("attachments", &att, "delete", json!({}))]).unwrap();
    a.dispatch().await;
    assert_eq!(a.ok("GET", &format!("/api/github/issue-sync/issues/{i}"), json!(null)).await["linked"], false);
    a.clear();
    a.mutate(&a.admin, &[m("issues", &i, "update", json!({"title": "Not sent"}))]).unwrap();
    a.dispatch().await;
    assert!(a.writes().is_empty());
    let mut later = edited(&base, "octo-reporter", "User", |is| is["title"] = json!("Ignored now"));
    later["issue"]["id"] = json!(3000999);
    assert_eq!(a.deliver("issues", &later).await["ignored"], "not a synced issue");
    assert_eq!(a.issue(&i)["title"], "Not sent");
}

// ---- wave 29 fixes ---------------------------------------------------------------------------------

/// A private team: only Ada (owner) is in it, so Maya (a member who may manage integrations)
/// cannot see it.
fn private_team(a: &App) -> String {
    let (sec, _) = seed::create_team(&a.store, &a.admin, "SEC", "Secret Lab", "#222").unwrap();
    a.mutate(&a.admin, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    sec
}

/// Linking a repository to a team, or changing or removing a link, needs the caller to see the
/// team (as for intake addresses, inbound tokens and Jira): a member can't make a private team
/// sync with a public repository. The overview lists only the links of teams the viewer sees.
#[tokio::test]
async fn links_need_a_team_the_caller_can_see_and_the_overview_hides_others() {
    let a = app().await;
    let sec = private_team(&a);
    let sec_link = a.map("tangent-dev/ops", &sec, "one_way").await;

    // Maya cannot link a repository to the private team.
    let (s, v) = a.http("POST", "/api/github/issue-sync/mappings", Some(json!({"repo": "tangent-dev/web", "team_id": sec, "direction": "two_way"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(a.q::<i64>("SELECT COUNT(*) FROM github_issue_repos WHERE repo = 'tangent-dev/web'", &[]), 0, "no mapping is created");
    // Nor change or remove the private team's link.
    let (s, _) = a.http("PUT", &format!("/api/github/issue-sync/mappings/{sec_link}"), Some(json!({"direction": "two_way"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = a.http("PUT", &format!("/api/github/issue-sync/mappings/{sec_link}"), Some(json!({"repo": "tangent-dev/web"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(a.q::<String>("SELECT repo || ' ' || direction FROM github_issue_repos WHERE id = ?1", &[&sec_link]), "tangent-dev/ops one_way");
    let (s, _) = a.http("DELETE", &format!("/api/github/issue-sync/mappings/{sec_link}"), None, Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(a.q::<i64>("SELECT COUNT(*) FROM github_issue_repos WHERE id = ?1", &[&sec_link]), 1);

    // Her own team still links, and her overview never names the private team.
    let (s, v) = a.http("POST", "/api/github/issue-sync/mappings", Some(json!({"repo": "tangent-dev/web", "team_id": a.team, "direction": "one_way"})), Some(&a.maya_token)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    for out in [v, a.http("GET", "/api/github/issue-sync", None, Some(&a.maya_token)).await.1] {
        let repos: Vec<&str> = out["mappings"].as_array().unwrap().iter().map(|m| m["repo"].as_str().unwrap()).collect();
        assert_eq!(repos, vec!["tangent-dev/web"], "{out}");
        assert!(!out.to_string().contains("Secret Lab") && !out.to_string().contains(&sec), "{out}");
    }
    // Ada sees both.
    let out = a.ok("GET", "/api/github/issue-sync", json!(null)).await;
    assert_eq!(out["mappings"].as_array().unwrap().len(), 2, "{out}");
}

/// A create or a thread reply that GitHub refuses (an outage) is not lost: it is tried again on
/// a later run, after a backoff, with the issue's or the reply's current text, and posted once.
/// After six failed tries Tangent stops and says so on the banner.
#[tokio::test]
async fn failed_creates_and_replies_are_retried_with_backoff_and_posted_once() {
    let a = app().await;
    let t0 = 1_796_000_000_000_i64;
    a.store.set_now(Some(t0));
    a.map("tangent-dev/tangent", &a.team, "two_way").await;
    let posts = |a: &App, suffix: &str| a.writes().iter().filter(|c| c.method == "POST" && c.path.ends_with(suffix)).count();

    // GitHub is down when the issue is made.
    a.down.store(true, Ordering::SeqCst);
    a.mutate(&a.admin, &[m("issues", "t-1", "create", json!({"team_id": a.team, "title": "Made during an outage"}))]).unwrap();
    assert_eq!(a.dispatch().await, 0);
    assert!(posts(&a, "/issues") >= 1);
    let banner = a.ok("GET", "/api/github/issue-sync/issues/t-1", json!(null)).await;
    assert_eq!(banner["state"], "error", "{banner}");
    assert!(banner["error"].as_str().unwrap().contains("couldn't be created"), "{banner}");
    // Edited while it waits; GitHub is back, but the backoff hasn't passed: nothing yet.
    a.mutate(&a.admin, &[m("issues", "t-1", "update", json!({"title": "Made during an outage, edited"}))]).unwrap();
    a.down.store(false, Ordering::SeqCst);
    a.clear();
    a.dispatch().await;
    assert!(a.writes().is_empty(), "no retry before the backoff: {:?}", a.writes());
    // A minute later it is created, once, with the current title.
    a.store.set_now(Some(t0 + 61_000));
    assert!(a.dispatch().await >= 1);
    let w = a.writes();
    assert_eq!(w.iter().filter(|c| c.method == "POST").count(), 1, "{w:?}");
    assert_eq!(w[0].path, "/repos/tangent-dev/tangent/issues");
    assert_eq!(w[0].body["title"], "Made during an outage, edited");
    assert_eq!(a.q::<i64>("SELECT number FROM github_issue_links WHERE issue_id = 't-1'", &[]), 100);
    assert_eq!(a.ok("GET", "/api/github/issue-sync/issues/t-1", json!(null)).await["state"], "synced");
    a.clear();
    a.store.set_now(Some(t0 + 3_600_000));
    a.dispatch().await;
    assert!(a.writes().is_empty(), "never posted twice: {:?}", a.writes());

    // A thread reply during an outage, edited before it gets through.
    let thread: String = a.q("SELECT thread_id FROM github_issue_links WHERE issue_id = 't-1'", &[]);
    a.down.store(true, Ordering::SeqCst);
    a.mutate(&a.maya, &[m("comments", "c-1", "create", json!({"issue_id": "t-1", "parent_id": thread, "body": "Looking into it"}))]).unwrap();
    a.dispatch().await;
    assert!(a.q::<Option<i64>>("SELECT gh_comment_id FROM github_issue_comments WHERE comment_id = 'c-1'", &[]).is_none());
    a.mutate(&a.maya, &[m("comments", "c-1", "update", json!({"body": "Looking into it now"}))]).unwrap();
    a.down.store(false, Ordering::SeqCst);
    a.clear();
    a.dispatch().await;
    assert!(a.writes().is_empty(), "the edit waits for the post: {:?}", a.writes());
    a.store.set_now(Some(t0 + 3_600_000 + 61_000));
    a.dispatch().await;
    let w = a.writes();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!((w[0].method.as_str(), w[0].path.as_str()), ("POST", "/repos/tangent-dev/tangent/issues/100/comments"));
    assert_eq!(w[0].body, json!({"body": "**Maya Member** (from Tangent):\n\nLooking into it now"}));
    assert!(a.q::<Option<i64>>("SELECT gh_comment_id FROM github_issue_comments WHERE comment_id = 'c-1'", &[]).is_some());
    a.clear();
    a.store.set_now(Some(t0 + 7_200_000));
    a.dispatch().await;
    assert!(a.writes().is_empty(), "the reply is posted once: {:?}", a.writes());

    // A long outage: six tries with growing gaps, then Tangent stops.
    a.down.store(true, Ordering::SeqCst);
    a.clear();
    let mut now = t0 + 10_000_000;
    a.store.set_now(Some(now));
    a.mutate(&a.admin, &[m("issues", "t-2", "create", json!({"team_id": a.team, "title": "Never reaches GitHub"}))]).unwrap();
    let mut tries = vec![];
    for _ in 0..40 {
        a.dispatch().await;
        tries.push(a.q::<i64>("SELECT attempts FROM github_issue_links WHERE issue_id = 't-2'", &[]));
        now += 60_000;
        a.store.set_now(Some(now));
    }
    assert_eq!(*tries.last().unwrap(), 6, "{tries:?}");
    assert_eq!(&tries[..4], &[1, 2, 2, 3], "one minute, then two: {tries:?}");
    let banner = a.ok("GET", "/api/github/issue-sync/issues/t-2", json!(null)).await;
    assert!(banner["error"].as_str().unwrap().contains("stopped trying"), "{banner}");
    a.down.store(false, Ordering::SeqCst);
    a.clear();
    a.store.set_now(Some(now + 86_400_000));
    a.dispatch().await;
    assert!(a.writes().is_empty(), "no more tries: {:?}", a.writes());
}

/// Comments that arrive from GitHub belong to GitHub: in Tangent they are
/// read-only, so nobody rewrites or deletes the author's GitHub comment through the app's bot.
/// Edits and deletes on GitHub still follow. A display name's `@handle` doesn't ping on GitHub.
#[tokio::test]
async fn github_comments_are_read_only_in_tangent_and_names_do_not_ping() {
    let a = app().await;
    a.map("tangent-dev/tangent", &a.team, "one_way").await;
    a.deliver("issues", &opened(3000101, 41, "tangent-dev/tangent", "Crash on wake")).await;
    let i = a.issue_for(3000101);
    let thread: String = a.q("SELECT thread_id FROM github_issue_links WHERE issue_id = ?1", &[&i]);
    // From someone without a Tangent account, and from Maya's own GitHub account.
    a.deliver("issue_comment", &fixture("issue_comment_created")).await;
    let mut from_maya = fixture("issue_comment_created");
    from_maya["comment"] = json!({"id": 880002, "body": "I can reproduce it.", "user": {"login": "maya", "type": "User"}});
    from_maya["sender"] = json!({"login": "maya", "type": "User"});
    a.deliver("issue_comment", &from_maya).await;
    let stranger: String = a.q("SELECT id FROM comments WHERE parent_id = ?1 AND body = 'Still happens on the latest build.'", &[&thread]);
    let mine: String = a.q("SELECT id FROM comments WHERE parent_id = ?1 AND body = 'I can reproduce it.'", &[&thread]);
    assert_eq!(a.q::<String>("SELECT user_id FROM comments WHERE id = ?1", &[&mine]), a.maya);
    a.dispatch().await;
    a.clear();

    let e = a.mutate(&a.maya, &[m("comments", &mine, "update", json!({"body": "Rewritten in Tangent"}))]).unwrap_err();
    assert!(e.contains("came from GitHub"), "{e}");
    let e = a.mutate(&a.maya, &[m("comments", &mine, "delete", json!({}))]).unwrap_err();
    assert!(e.contains("came from GitHub"), "{e}");
    let e = a.mutate(&a.admin, &[m("comments", &stranger, "delete", json!({}))]).unwrap_err();
    assert!(e.contains("came from GitHub"), "{e}");
    a.dispatch().await;
    assert!(a.writes().is_empty(), "nothing reaches GitHub: {:?}", a.writes());
    assert_eq!(a.q::<String>("SELECT body FROM comments WHERE id = ?1", &[&mine]), "I can reproduce it.");
    // GitHub's own edit still follows.
    let mut edit = from_maya.clone();
    edit["action"] = json!("edited");
    edit["comment"]["body"] = json!("I can reproduce it on 1.4.");
    a.deliver("issue_comment", &edit).await;
    assert_eq!(a.q::<String>("SELECT body FROM comments WHERE id = ?1", &[&mine]), "I can reproduce it on 1.4.");
    // Maya's own Tangent reply stays hers to edit.
    a.mutate(&a.maya, &[m("comments", "c-own", "create", json!({"issue_id": i, "parent_id": thread, "body": "Fix coming"}))]).unwrap();
    a.dispatch().await;
    a.clear();
    a.mutate(&a.maya, &[m("comments", "c-own", "update", json!({"body": "Fix coming in 1.5"}))]).unwrap();
    a.dispatch().await;
    assert_eq!(a.writes().iter().map(|c| c.method.clone()).collect::<Vec<_>>(), vec!["PATCH"]);

    // A display name with an @handle is signed without pinging anyone.
    let ops = a.store.create_user("Ops @octocat", Some("ops@example.com"), "#777777").unwrap();
    tangent_server::auth::set_role(&a.store, &ops, "member").unwrap();
    a.mutate(&a.admin, &[m("team_members", "tm-ops", "create", json!({"team_id": a.team, "user_id": ops}))]).unwrap();
    a.store.with_conn(|c| c.execute("INSERT INTO user_identities (id, user_id, provider, external_id, login, created_at) VALUES ('ident-ops', ?1, 'github', '5002', 'opsbot', '2026-12-01T00:00:00.000Z')", [&ops])).unwrap();
    a.clear();
    a.mutate(&ops, &[m("comments", "c-ops", "create", json!({"issue_id": i, "parent_id": thread, "body": "On it"}))]).unwrap();
    a.dispatch().await;
    let body = a.writes()[0].body["body"].as_str().unwrap().to_string();
    assert!(!body.contains("@octocat"), "{body:?}");
    assert_eq!(body, "**Ops @\u{200d}octocat** (from Tangent):\n\nOn it");
}

/// GIT-06: logins can be renamed and reused. GitHub's numeric ID remains stable.
#[tokio::test]
async fn git06_renames_keep_attribution_and_reused_logins_do_not_inherit_it() {
    let a = app().await;
    a.map("tangent-dev/tangent", &a.team, "one_way").await;
    let renamed = json!({"login":"maya-new","id":5001,"type":"User"});
    let recycled = json!({"login":"maya","id":6008,"type":"User"});
    let mut p = fixture("issues_opened");
    p["issue"]["assignees"] = json!([renamed]);
    p["issue"]["user"] = renamed.clone();
    p["sender"] = renamed.clone();
    a.deliver("issues", &p).await;
    let i = a.issue_for(3000101);
    assert_eq!(a.issue(&i)["assignee_id"], a.maya);
    assert_eq!(a.issue(&i)["creator_id"], a.maya);
    assert_eq!(a.q::<String>("SELECT login FROM user_identities WHERE user_id = ?1", &[&a.maya]), "maya-new");
    a.dispatch().await;
    assert!(a.writes().is_empty(), "a rename must not assign the old login: {:?}", a.writes());
    for (n, person, expected) in [(1, &renamed, a.maya.as_str()), (2, &recycled, tangent_server::github::GITHUB_USER_ID)] {
        let mut comment = fixture("issue_comment_created");
        comment["comment"]["id"] = json!(880010 + n);
        comment["comment"]["body"] = json!(format!("Reply {n}"));
        comment["comment"]["user"] = person.clone();
        comment["sender"] = person.clone();
        a.deliver("issue_comment", &comment).await;
        assert_eq!(a.q::<String>("SELECT user_id FROM comments WHERE body = ?1", &[&format!("Reply {n}")]), expected);
    }
    p["action"] = json!("edited");
    p["issue"]["assignees"] = json!([]);
    a.deliver("issues", &p).await;
    assert!(a.issue(&i)["assignee_id"].is_null());
    p["issue"]["assignees"] = json!([recycled]);
    a.deliver("issues", &p).await;
    assert!(a.issue(&i)["assignee_id"].is_null());
    p["issue"]["assignees"] = json!([renamed]);
    a.deliver("issues", &p).await;
    assert_eq!(a.issue(&i)["assignee_id"], a.maya);
}
