//! Reviews (reviews.rs): the `pull_requests` entity each person gets for the pull requests they
//! wrote, were asked to review (themselves or through a GitHub team) or joined; personal
//! reviews (a linked GitHub account and repositories with code access); snooze; review
//! notifications in the inbox and push; auto-ready drafts; reviewer suggestions by working
//! hours; and `/<owner>/<repo>/pull/<n>` on the server. GitHub is a local mock that records
//! every call (no real GitHub is contacted).

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::apns::Push;
use tangent_server::compat::Config;
use tangent_server::github::sign;
use tangent_server::notify_delivery::Dispatcher;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

const APP_ID: &str = "424242";
const SECRET: &str = "whsec-reviews";
/// 2026-12-09 15:00 UTC, a Wednesday.
const T0: i64 = 1_796_828_400_000;

#[derive(Clone, Debug)]
struct Call {
    method: String,
    path: String,
    query: String,
    auth: String,
    body: Value,
}
type Calls = Arc<Mutex<Vec<Call>>>;
/// GitHub's collaborator permissions, `owner/repo/login` → `read`, `write`, … (missing: 404).
type Perms = Arc<Mutex<std::collections::HashMap<String, String>>>;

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

fn gh_pr(number: i64, author: &str, draft: bool, private: bool, requested: &[&str], teams: &[&str]) -> Value {
    json!({
        "id": 770000 + number, "node_id": format!("PR_node{number}"), "number": number,
        "html_url": format!("https://github.com/tangent-dev/{}/pull/{number}", if private { "secret" } else { "tangent" }),
        "state": "open", "draft": draft, "merged": false, "merged_at": null, "closed_at": null,
        "created_at": "2026-12-08T10:00:00Z", "updated_at": "2026-12-09T09:00:00Z",
        "title": format!("Pull request {number}"), "body": "Speeds up the sync bootstrap.\n\nDetails follow.",
        "user": {"login": author, "id": 6000 + number, "avatar_url": null, "type": "User"},
        "head": {"ref": format!("{author}/work-{number}"), "sha": format!("sha{number}")},
        "base": {"ref": "main", "repo": {"private": private}},
        "requested_reviewers": requested.iter().map(|l| json!({"login": l})).collect::<Vec<_>>(),
        "requested_teams": teams.iter().map(|t| json!({"slug": t, "name": t})).collect::<Vec<_>>(),
        "labels": [{"name": "perf", "color": "f9d0c4"}],
        "additions": 120, "deletions": 30, "changed_files": 4,
    })
}

/// GitHub's REST and GraphQL APIs, for an installation on tangent-dev: two open pull requests in
/// tangent-dev/tangent, the `core` team (ada, bo), collaborator permissions (`perms`: ada writes
/// to tangent-dev/secret, maya has no access), reviews, check runs, review requests and
/// `markPullRequestReadyForReview`.
async fn mock_github(perms: Perms) -> (String, Calls) {
    let calls: Calls = Arc::new(Mutex::new(vec![]));
    let seen = calls.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri, h: HeaderMap, body: String| {
        let seen = seen.clone();
        let perms = perms.clone();
        async move {
            let path = uri.path().to_string();
            let body_json: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let auth = h.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            seen.lock().unwrap().push(Call { method: method.to_string(), path: path.clone(), query: uri.query().unwrap_or_default().to_string(), auth, body: body_json.clone() });
            if let Some(rest) = path.strip_prefix("/repos/").and_then(|p| p.strip_suffix("/permission")) {
                let key = rest.replace("/collaborators/", "/");
                return match perms.lock().unwrap().get(&key) {
                    Some(p) => (StatusCode::OK, [("content-type", "application/json")], json!({"permission": p}).to_string()),
                    None => (StatusCode::NOT_FOUND, [("content-type", "application/json")], json!({"message": "Not Found"}).to_string()),
                };
            }
            let ok = |v: Value| (StatusCode::OK, [("content-type", "application/json")], v.to_string());
            if path.starts_with("/app/installations/") {
                return (StatusCode::CREATED, [("content-type", "application/json")], json!({"token": "ghs_inst", "expires_at": "2099-01-01T00:00:00Z"}).to_string());
            }
            match (method.as_str(), path.as_str()) {
                ("GET", "/repos/tangent-dev/tangent/pulls") => ok(json!([gh_pr(41, "maya", false, false, &["ada-gh"], &[]), gh_pr(42, "bo", false, false, &[], &["core"])])),
                ("GET", "/repos/tangent-dev/tangent/pulls/41") => ok(gh_pr(41, "maya", false, false, &["ada-gh"], &[])),
                ("GET", "/repos/tangent-dev/tangent/pulls/42") => ok(gh_pr(42, "bo", false, false, &[], &["core"])),
                ("GET", "/repos/tangent-dev/tangent/pulls/41/reviews") => ok(json!([{"user": {"login": "bo"}, "state": "COMMENTED"}])),
                ("GET", p) if p.ends_with("/reviews") => ok(json!([])),
                ("GET", "/repos/tangent-dev/tangent/commits/sha41/check-runs") => ok(json!({"check_runs": [{"name": "build", "status": "completed", "conclusion": "success"}, {"name": "lint", "status": "completed", "conclusion": "failure"}]})),
                ("GET", p) if p.contains("/check-runs") => ok(json!({"check_runs": []})),
                ("GET", "/orgs/tangent-dev/teams/core/members") => ok(json!([{"login": "ada-gh"}, {"login": "bo"}])),
                ("POST", p) if p.ends_with("/requested_reviewers") => {
                    let mut pr = gh_pr(41, "maya", false, false, &["ada-gh"], &[]);
                    let mut list = pr["requested_reviewers"].as_array().unwrap().clone();
                    for l in body_json["reviewers"].as_array().into_iter().flatten() {
                        list.push(json!({"login": l}));
                    }
                    pr["requested_reviewers"] = Value::Array(list);
                    (StatusCode::CREATED, [("content-type", "application/json")], pr.to_string())
                }
                ("POST", "/graphql") => ok(json!({"data": {"markPullRequestReadyForReview": {"pullRequest": {"isDraft": false}}}})),
                _ => (StatusCode::NOT_FOUND, [("content-type", "application/json")], json!({"message": "Not Found"}).to_string()),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), calls)
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

struct App {
    router: Router,
    store: Arc<Store>,
    ada: String,
    maya: String,
    sam: String,
    ada_token: String,
    maya_token: String,
    calls: Calls,
    api: String,
    perms: Perms,
}

/// Ada (owner, GitHub `ada-gh`), Maya (member, GitHub `maya`) and Sam (member, no GitHub
/// account); team TNG with TNG-1; the github.com app pointed at the mock, installed on
/// tangent-dev (tangent public, secret private).
async fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &ada, "owner").unwrap();
    let maya = store.create_user("Maya Member", Some("maya@example.com"), "#654321").unwrap();
    tangent_server::auth::set_role(&store, &maya, "member").unwrap();
    let sam = store.create_user("Sam Member", Some("sam@example.com"), "#777777").unwrap();
    tangent_server::auth::set_role(&store, &sam, "member").unwrap();
    let ada_token = store.create_token(&ada, "test").unwrap();
    let maya_token = store.create_token(&maya, "test").unwrap();
    let (team, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    store.mutate(&ada, None, &[m("team_members", "tm-maya", "create", json!({"team_id": team, "user_id": maya}))]).unwrap();
    store.mutate(&ada, None, &[m("issues", "i1", "create", json!({"team_id": team, "title": "Speed up bootstrap"}))]).unwrap();
    store
        .with_conn(|c| {
            c.execute("INSERT INTO user_identities (id, user_id, provider, external_id, login, created_at) VALUES ('id-ada', ?1, 'github', '5000', 'ada-gh', '2026-12-01T00:00:00.000Z')", [&ada])?;
            c.execute("INSERT INTO user_identities (id, user_id, provider, external_id, login, created_at) VALUES ('id-maya', ?1, 'github', '5001', 'maya', '2026-12-01T00:00:00.000Z')", [&maya])
        })
        .unwrap();
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let perms: Perms = Arc::new(Mutex::new([("tangent-dev/secret/ada-gh".to_string(), "write".to_string())].into_iter().collect()));
    let (api, calls) = mock_github(perms.clone()).await;
    let router = router_with(store.clone(), Config::new("http://tangent.test"));
    let a = App { router, store, ada, maya, sam, ada_token, maya_token, calls, api, perms };
    a.ok("PUT", "/api/github/hosts", json!({"kind": "github", "app_id": APP_ID, "app_slug": "tangent-app", "private_key": key_pem(), "webhook_secret": SECRET, "api_url": a.api})).await;
    let inst = json!({"action": "created", "installation": {"id": 4100, "account": {"login": "tangent-dev", "type": "Organization"}, "repository_selection": "selected"},
        "repositories": [{"full_name": "tangent-dev/tangent", "private": false}, {"full_name": "tangent-dev/secret", "private": true}]});
    a.deliver("installation", &inst).await;
    a
}

impl App {
    async fn http(&self, method: &str, path: &str, body: Option<Value>, token: &str) -> (StatusCode, Value, HeaderMap) {
        let req = Request::builder().method(method).uri(path).header("content-type", "application/json").header("authorization", format!("Bearer {token}")).body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), headers)
    }

    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (s, v, _) = self.http(method, path, Some(body), &self.ada_token).await;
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
        assert_eq!(status, StatusCode::OK, "{event}: {v}");
        v
    }

    fn mutate(&self, user: &str, ms: &[Mutation]) -> Result<(), String> {
        self.store.mutate(user, Some("test"), ms).map(|_| ()).map_err(|e| e.message)
    }

    /// Turn personal reviews on (with extra settings) for `user`.
    fn enable(&self, user: &str, extra: Value) {
        let mut data = json!({"user_id": user, "enabled": true});
        for (k, v) in extra.as_object().unwrap() {
            data[k] = v.clone();
        }
        self.mutate(user, &[m("review_settings", &format!("rs-{user}"), "create", data)]).unwrap();
    }

    async fn code_access(&self, repo: &str) {
        self.ok("PUT", "/api/github/code-access", json!({"repo": repo, "enabled": true})).await;
    }

    fn rows(&self, user: &str) -> Vec<Value> {
        let all = self.store.with_conn(|c| tangent_server::store::read_all(c, &tangent_server::reviews::PULL_REQUESTS).unwrap());
        let mut mine: Vec<Value> = all.into_iter().filter(|r| r["user_id"] == user).collect();
        mine.sort_by_key(|r| r["number"].as_i64());
        mine
    }

    fn row(&self, user: &str, number: i64) -> Value {
        self.rows(user).into_iter().find(|r| r["number"] == number).unwrap_or_else(|| panic!("{user} has no row for #{number}: {:?}", self.rows(user)))
    }

    fn notes(&self, user: &str) -> Vec<Value> {
        let all = self.store.with_conn(|c| tangent_server::store::read_all(c, &tangent_server::schema::NOTIFICATIONS).unwrap());
        all.into_iter().filter(|n| n["user_id"] == user && n["kind"].as_str().is_some_and(|k| k.starts_with("pr_"))).collect()
    }

    fn calls(&self, method: &str, contains: &str) -> Vec<Call> {
        self.calls.lock().unwrap().iter().filter(|c| c.method == method && c.path.contains(contains)).cloned().collect()
    }

    /// GitHub changes `login`'s permission on `repo` (`None`: no access).
    fn set_perm(&self, repo: &str, login: &str, perm: Option<&str>) {
        let key = format!("{repo}/{login}");
        let mut p = self.perms.lock().unwrap();
        match perm {
            Some(v) => p.insert(key, v.to_string()),
            None => p.remove(&key),
        };
    }

    /// `user`'s GitHub user-to-server token, as linking their account through the app keeps it.
    async fn connect_user_token(&self, token: &str, access: &str, login: &str) {
        let (s, v, _) = self.http("POST", "/api/integrations/connections", Some(json!({"scope": "user", "provider": "github_user", "account": "github.com", "credentials": {"access_token": access, "login": login}})), token).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
    }

    async fn ops_for(&self, token: &str) -> Vec<Value> {
        let (_, v, _) = self.http("GET", "/api/ops?since=0&limit=5000", None, token).await;
        v["ops"].as_array().cloned().unwrap_or_default().into_iter().filter(|o| o["entity"] == "pull_requests").collect()
    }
}

fn pr_event(action: &str, pr: Value) -> Value {
    let private = pr["base"]["repo"]["private"].as_bool().unwrap_or(false);
    json!({"action": action, "number": pr["number"], "pull_request": pr, "installation": {"id": 4100}, "sender": {"login": "maya"},
           "repository": {"full_name": if private { "tangent-dev/secret" } else { "tangent-dev/tangent" }, "private": private}})
}

/// REV-02: personal reviews need a connected GitHub account; rows come only for people who
/// turned it on, from repositories with code access, and are private to their owner.
#[tokio::test]
async fn rev02_personal_reviews_need_a_linked_account_and_code_access() {
    let a = app().await;
    let err = a.mutate(&a.sam, &[m("review_settings", "rs-sam", "create", json!({"user_id": a.sam, "enabled": true}))]).unwrap_err();
    assert!(err.contains("Connect your GitHub account"), "{err}");
    let (s, setup, _) = a.http("GET", "/api/reviews/setup", None, &a.maya_token).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(setup["github_login"], "maya");
    assert_eq!(setup["missing"], json!(["code_access"]));
    a.enable(&a.maya, json!({}));
    // Ada has not switched it on yet; no repository has code access.
    let opened = pr_event("opened", gh_pr(7, "maya", false, false, &["ada-gh"], &[]));
    let out = a.deliver("pull_request", &opened).await;
    assert_eq!(out["reviews"]["pull_request"], "github.com/tangent-dev/tangent#7", "{out}");
    assert!(a.rows(&a.maya).is_empty(), "no code access: no rows");
    a.code_access("tangent-dev/tangent").await;
    a.deliver("pull_request", &pr_event("edited", gh_pr(7, "maya", false, false, &["ada-gh"], &[]))).await;
    let mine = a.row(&a.maya, 7);
    assert_eq!(mine["authored"], true);
    assert_eq!(mine["title"], "Pull request 7");
    assert_eq!(mine["preview"], "Speeds up the sync bootstrap.\n\nDetails follow.");
    assert_eq!(mine["labels"], json!([{"name": "perf", "color": "f9d0c4"}]));
    assert_eq!((mine["additions"].as_i64(), mine["deletions"].as_i64(), mine["changed_files"].as_i64()), (Some(120), Some(30), Some(4)));
    assert_eq!(mine["reviewers"], json!([{"login": "ada-gh", "user_id": a.ada, "state": "requested"}]));
    assert!(a.rows(&a.ada).is_empty(), "Ada has not turned personal reviews on");
    a.enable(&a.ada, json!({}));
    let hers = a.row(&a.ada, 7);
    assert_eq!((hers["requested"].as_bool(), hers["authored"].as_bool()), (Some(true), Some(false)));
    // Each person's rows reach only them.
    let maya_ops = a.ops_for(&a.maya_token).await;
    assert!(!maya_ops.is_empty() && maya_ops.iter().all(|o| o["data"].is_null() || o["data"]["user_id"] == a.maya.as_str()), "{maya_ops:?}");
    let ada_ops = a.ops_for(&a.ada_token).await;
    assert!(ada_ops.iter().all(|o| o["data"].is_null() || o["data"]["user_id"] == a.ada.as_str()));
    // Clients cannot make or delete pull requests, nor touch someone else's.
    assert!(a.mutate(&a.maya, &[m("pull_requests", "x", "create", json!({}))]).unwrap_err().contains("come from GitHub"));
    let ada_row = hers["id"].as_str().unwrap();
    assert!(a.mutate(&a.maya, &[m("pull_requests", ada_row, "update", json!({"snooze_mode": "comment"}))]).is_err());
    assert!(a.mutate(&a.ada, &[m("pull_requests", ada_row, "update", json!({"title": "x"}))]).unwrap_err().contains("read-only"));
    // Turning it off clears the list; disconnecting GitHub does too.
    a.mutate(&a.ada, &[m("review_settings", &format!("rs-{}", a.ada), "update", json!({"enabled": false}))]).unwrap();
    assert!(a.rows(&a.ada).is_empty());
    a.store.with_conn(|c| c.execute("DELETE FROM user_identities WHERE user_id = ?1", [&a.maya])).unwrap();
    a.deliver("pull_request", &pr_event("synchronize", gh_pr(7, "maya", false, false, &["ada-gh"], &[]))).await;
    assert!(a.rows(&a.maya).is_empty(), "no linked GitHub account: no rows");
}

/// REV-02 privacy: a private repository's pull requests reach only people whose GitHub account
/// can read it (GitHub's collaborator permission, asked through the app client).
#[tokio::test]
async fn rev02_private_repositories_only_for_people_with_access() {
    let a = app().await;
    a.code_access("tangent-dev/secret").await;
    a.enable(&a.ada, json!({}));
    a.enable(&a.maya, json!({}));
    // Bo's PR asks both Ada and Maya.
    a.deliver("pull_request", &pr_event("opened", gh_pr(9, "bo", false, true, &["ada-gh", "maya"], &[]))).await;
    assert!(a.rows(&a.ada).is_empty() && a.rows(&a.maya).is_empty(), "nobody sees a private PR before GitHub says they may");
    tangent_server::reviews::run_pending(&a.store).await;
    assert_eq!(a.calls("GET", "/collaborators/").len(), 2, "one permission check per person");
    assert_eq!(a.row(&a.ada, 9)["private"], true);
    assert!(a.rows(&a.maya).is_empty(), "Maya's GitHub account cannot read tangent-dev/secret");
}

/// REV-01 / REV-05 / REV-06: the backfill (through the GitHub App client) fills the list for
/// repositories with code access: authored, requested, through a team, and joined; with
/// reviews, failing checks, size and labels. Team requests are kept per person.
#[tokio::test]
async fn rev01_backfill_fills_each_list_with_checks_teams_and_reviews() {
    let a = app().await;
    a.code_access("tangent-dev/tangent").await;
    a.enable(&a.ada, json!({}));
    a.enable(&a.maya, json!({}));
    let (s, out, _) = a.http("POST", "/api/reviews/refresh", None, &a.maya_token).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(a.calls("GET", "/repos/tangent-dev/tangent/pulls").iter().filter(|c| c.path.ends_with("/pulls")).count(), 1);
    assert!(a.calls("GET", "/repos/tangent-dev/tangent/pulls").iter().any(|c| c.query.contains("state=open")));
    assert_eq!(a.calls("GET", "/orgs/tangent-dev/teams/core/members").len(), 1);
    let maya41 = a.row(&a.maya, 41);
    assert_eq!(maya41["authored"], true);
    assert_eq!(maya41["checks"], json!({"state": "failure", "failing": ["lint"], "total": 2}));
    assert_eq!(maya41["reviewers"], json!([{"login": "ada-gh", "user_id": a.ada, "state": "requested"}, {"login": "bo", "user_id": null, "state": "commented"}]));
    assert!(a.rows(&a.maya).iter().all(|r| r["number"] != 42), "Maya is not in core");
    let ada41 = a.row(&a.ada, 41);
    assert_eq!(ada41["requested"], true);
    let ada42 = a.row(&a.ada, 42);
    assert_eq!((ada42["requested"].as_bool(), ada42["team_requested"].as_bool()), (Some(false), Some(true)));
    assert_eq!(ada42["team_requests"], json!([{"slug": "core", "name": "core", "mine": true}]));
    // Asking for reviewers goes to GitHub as Maya (the author) and shows at once.
    a.connect_user_token(&a.maya_token, "ghu_maya", "maya").await;
    let (s, v, _) = a.http("POST", &format!("/api/reviews/{}/reviewers", maya41["id"].as_str().unwrap()), Some(json!({"logins": ["bo"]})), &a.maya_token).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let call = a.calls("POST", "/requested_reviewers").pop().unwrap();
    assert_eq!(call.path, "/repos/tangent-dev/tangent/pulls/41/requested_reviewers");
    assert_eq!(call.body, json!({"reviewers": ["bo"]}));
    assert_eq!(call.auth, "Bearer ghu_maya");
    assert!(a.row(&a.maya, 41)["reviewers"].as_array().unwrap().iter().any(|r| r["login"] == "bo" && r["state"] == "requested"));
    // Someone else's row is not reachable.
    let (s, _, _) = a.http("POST", &format!("/api/reviews/{}/reviewers", ada41["id"].as_str().unwrap()), Some(json!({"logins": ["bo"]})), &a.maya_token).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// REV-07: snooze for a time (the tick wakes it), until someone else comments, or until review
/// is requested from me again.
#[tokio::test]
async fn rev07_snooze_by_time_comment_or_rerequest() {
    let a = app().await;
    a.code_access("tangent-dev/tangent").await;
    a.enable(&a.ada, json!({}));
    a.deliver("pull_request", &pr_event("opened", gh_pr(7, "maya", false, false, &["ada-gh"], &[]))).await;
    let id = a.row(&a.ada, 7)["id"].as_str().unwrap().to_string();
    let snooze = |data: Value| a.mutate(&a.ada, &[m("pull_requests", &id, "update", data)]);
    assert!(snooze(json!({"snooze_mode": "forever"})).unwrap_err().contains("snooze_mode"));
    assert!(snooze(json!({"snooze_mode": "time"})).unwrap_err().contains("snoozed_until"));
    // A time.
    snooze(json!({"snooze_mode": "time", "snoozed_until": "2026-12-09T16:00:00Z"})).unwrap();
    assert_eq!(a.row(&a.ada, 7)["snoozed_until"], "2026-12-09T16:00:00.000Z");
    a.store.tick().unwrap();
    assert_eq!(a.row(&a.ada, 7)["snooze_mode"], "time", "not yet");
    a.store.set_now(Some(T0 + 61 * 60_000));
    a.store.tick().unwrap();
    assert!(a.row(&a.ada, 7)["snooze_mode"].is_null(), "back after the hour");
    // Until someone comments: Ada's own comment does not wake it, Bo's does.
    snooze(json!({"snooze_mode": "comment"})).unwrap();
    let comment = |login: &str| json!({"action": "created", "issue": {"number": 7, "pull_request": {"url": "x"}, "title": "Pull request 7"},
        "comment": {"user": {"login": login, "type": "User"}, "body": "Looks good", "created_at": "2026-12-09T16:10:00Z"},
        "repository": {"full_name": "tangent-dev/tangent", "private": false}, "installation": {"id": 4100}, "sender": {"login": login}});
    a.deliver("issue_comment", &comment("ada-gh")).await;
    assert_eq!(a.row(&a.ada, 7)["snooze_mode"], "comment");
    let out = a.deliver("issue_comment", &comment("bo")).await;
    assert_eq!(out["reviews"]["woke"], 1, "{out}");
    assert!(a.row(&a.ada, 7)["snooze_mode"].is_null());
    assert_eq!(a.row(&a.ada, 7)["last_comment_at"], "2026-12-09T16:10:00Z");
    // Until review is requested again: a request for someone else does not wake it.
    snooze(json!({"snooze_mode": "rerequest"})).unwrap();
    let mut other = pr_event("review_requested", gh_pr(7, "maya", false, false, &["ada-gh", "bo"], &[]));
    other["requested_reviewer"] = json!({"login": "bo"});
    a.deliver("pull_request", &other).await;
    assert_eq!(a.row(&a.ada, 7)["snooze_mode"], "rerequest");
    let mut again = pr_event("review_requested", gh_pr(7, "maya", false, false, &["ada-gh", "bo"], &[]));
    again["requested_reviewer"] = json!({"login": "ada-gh"});
    a.deliver("pull_request", &again).await;
    assert!(a.row(&a.ada, 7)["snooze_mode"].is_null());
    // Clearing it by hand works too.
    snooze(json!({"snooze_mode": "comment"})).unwrap();
    snooze(json!({"snooze_mode": null})).unwrap();
    assert!(a.row(&a.ada, 7)["snoozed_at"].is_null());
}

/// REV-23: review notifications reach the inbox by each person's settings (comments all, no
/// bots or none; personal and team requests; checks; the merge queue) and go out as pushes.
#[tokio::test]
async fn rev23_review_notifications_follow_settings_and_push() {
    let a = app().await;
    a.code_access("tangent-dev/tangent").await;
    a.enable(&a.ada, json!({"notify_comments": "no_bots"}));
    a.enable(&a.maya, json!({}));
    assert!(a.mutate(&a.maya, &[m("review_settings", &format!("rs-{}", a.maya), "update", json!({"notify_comments": "loud"}))]).is_err());
    a.store.with_conn(|c| c.execute("INSERT INTO github_team_members (host, org, slug, login) VALUES ('github.com', 'tangent-dev', 'core', 'ada-gh')", [])).unwrap();
    // A personal request for Ada.
    let mut req = pr_event("review_requested", gh_pr(7, "maya", false, false, &["ada-gh"], &[]));
    req["requested_reviewer"] = json!({"login": "ada-gh"});
    a.deliver("pull_request", &req).await;
    let n = a.notes(&a.ada);
    assert_eq!(n.len(), 1);
    assert_eq!(n[0]["kind"], "pr_review_requested");
    assert_eq!(n[0]["data"]["repo"], "tangent-dev/tangent");
    assert_eq!(n[0]["data"]["actor"], "maya");
    // A team request through core.
    let mut team = pr_event("review_requested", gh_pr(8, "maya", false, false, &[], &["core"]));
    team["requested_team"] = json!({"slug": "core"});
    a.deliver("pull_request", &team).await;
    assert!(a.notes(&a.ada).iter().any(|n| n["kind"] == "pr_team_review_requested" && n["data"]["team"] == "core"));
    // Comments: a bot's skips Ada (no bots), a person's reaches Ada and Maya (the author).
    let comment = |login: &str, kind: &str| json!({"action": "created", "issue": {"number": 7, "pull_request": {"url": "x"}},
        "comment": {"user": {"login": login, "type": kind}, "body": "Deploy preview ready", "created_at": "2026-12-09T15:05:00Z"},
        "repository": {"full_name": "tangent-dev/tangent", "private": false}, "installation": {"id": 4100}});
    a.deliver("issue_comment", &comment("vercel[bot]", "Bot")).await;
    assert_eq!(a.notes(&a.ada).iter().filter(|n| n["kind"] == "pr_comment").count(), 0, "no bots");
    assert_eq!(a.notes(&a.maya).iter().filter(|n| n["kind"] == "pr_comment").count(), 1, "Maya takes all comments");
    a.deliver("issue_comment", &comment("bo", "User")).await;
    assert_eq!(a.notes(&a.ada).iter().filter(|n| n["kind"] == "pr_comment").count(), 1);
    // A review on Maya's PR.
    a.deliver("pull_request_review", &json!({"action": "submitted", "review": {"user": {"login": "ada-gh"}, "state": "APPROVED", "body": "Ship it"},
        "pull_request": gh_pr(7, "maya", false, false, &[], &[]), "repository": {"full_name": "tangent-dev/tangent", "private": false}, "installation": {"id": 4100}})).await;
    let review = a.notes(&a.maya).into_iter().find(|n| n["kind"] == "pr_review").unwrap();
    assert_eq!(review["data"]["review"], "approved");
    assert_eq!(a.row(&a.ada, 7)["my_review"], "approved");
    // Checks failing on the head commit, once.
    let check = |name: &str, conclusion: &str| json!({"action": "completed", "check_run": {"name": name, "status": "completed", "conclusion": conclusion, "head_sha": "sha7", "pull_requests": [{"number": 7}]},
        "repository": {"full_name": "tangent-dev/tangent", "private": false}, "installation": {"id": 4100}});
    a.deliver("check_run", &check("build", "success")).await;
    a.deliver("check_run", &check("lint", "failure")).await;
    a.deliver("check_run", &check("test", "failure")).await;
    let checks: Vec<Value> = a.notes(&a.maya).into_iter().filter(|n| n["kind"] == "pr_checks").collect();
    assert_eq!(checks.len(), 1, "one alert when checks start failing");
    assert_eq!(checks[0]["data"]["failing"], json!(["lint"]));
    assert_eq!(a.row(&a.maya, 7)["checks"]["failing"], json!(["lint", "test"]));
    // A check of the next commit arrives before the commit does. It is not lost, or the green one
    // after it would look like everything passed.
    let at = |mut check: Value, sha: &str| {
        check["check_run"]["head_sha"] = json!(sha);
        check
    };
    a.deliver("check_run", &at(check("lint", "failure"), "sha8")).await;
    assert_eq!(a.row(&a.maya, 7)["checks"]["failing"], json!(["lint", "test"]), "still about the old commit");
    let mut pushed = gh_pr(7, "maya", false, false, &[], &[]);
    pushed["head"]["sha"] = json!("sha8");
    a.deliver("pull_request", &pr_event("synchronize", pushed.clone())).await;
    assert_eq!(a.notes(&a.maya).iter().filter(|n| n["kind"] == "pr_checks").count(), 2, "Maya hears about the new commit too");
    a.deliver("check_run", &at(check("build", "success"), "sha8")).await;
    let row = a.row(&a.maya, 7);
    assert_eq!((&row["checks"]["state"], &row["checks"]["failing"], &row["checks"]["total"]), (&json!("failure"), &json!(["lint"]), &json!(2)));
    // The merge queue.
    a.deliver("pull_request", &pr_event("enqueued", gh_pr(7, "maya", false, false, &[], &[]))).await;
    assert!(a.notes(&a.maya).iter().any(|n| n["kind"] == "pr_queue" && n["data"]["queue"] == "added"));
    assert_eq!(a.row(&a.maya, 7)["queued"], true);
    // Settings off: nothing.
    a.mutate(&a.maya, &[m("review_settings", &format!("rs-{}", a.maya), "update", json!({"notify_comments": "none", "notify_queue": false}))]).unwrap();
    let before = a.notes(&a.maya).len();
    a.deliver("issue_comment", &comment("bo", "User")).await;
    a.deliver("pull_request", &pr_event("dequeued", gh_pr(7, "maya", false, false, &[], &[]))).await;
    assert_eq!(a.notes(&a.maya).len(), before);
    // Push: the "reviews" group, worded from the pull request, linking to its server address.
    assert_eq!(tangent_server::notify_channels::category_of("pr_comment"), "reviews");
    a.store.with_conn(|c| c.execute("INSERT INTO push_devices (id, user_id, token, created_at) VALUES ('d1', ?1, 'phone-ada', '2026-12-01T00:00:00.000Z')", [&a.ada])).unwrap();
    let (push, sent) = Push::capture(&[]);
    let d = Dispatcher { store: a.store.clone(), mailer: Arc::new(tangent_server::auth::Mailer::from_settings(None, None, None).unwrap()), push: Arc::new(push), public_url: "http://tangent.test".into() };
    a.store.with_conn(|c| tangent_server::compat::db::meta_set(c, "notify_delivery_since", "2026-12-09T00:00:00.000Z")).unwrap();
    d.run_once().await;
    let sent = sent.lock().unwrap().clone();
    let first = sent.iter().find(|s| s.payload["aps"]["alert"]["body"] == "maya asked for your review").unwrap_or_else(|| panic!("{sent:?}"));
    assert_eq!(first.payload["aps"]["alert"]["title"], "tangent-dev/tangent#7 Pull request 7");
    assert_eq!(first.payload["url"], "http://tangent.test/tangent-dev/tangent/pull/7");
}

/// REV-24: with auto-ready on, my draft goes ready once review is requested or an approval lands
/// (GitHub GraphQL `markPullRequestReadyForReview`); with it off, nothing is called.
#[tokio::test]
async fn rev24_auto_ready_marks_my_drafts_ready() {
    let a = app().await;
    a.code_access("tangent-dev/tangent").await;
    a.enable(&a.maya, json!({}));
    let mut req = pr_event("review_requested", gh_pr(11, "maya", true, false, &["ada-gh"], &[]));
    req["requested_reviewer"] = json!({"login": "ada-gh"});
    a.deliver("pull_request", &req).await;
    tangent_server::reviews::run_pending(&a.store).await;
    assert!(a.calls("POST", "/graphql").is_empty(), "auto-ready is off");
    assert_eq!(a.row(&a.maya, 11)["draft"], true);
    a.mutate(&a.maya, &[m("review_settings", &format!("rs-{}", a.maya), "update", json!({"auto_ready": true}))]).unwrap();
    let out = a.deliver("pull_request", &req).await;
    assert_eq!(out["reviews"]["auto_ready"], true, "{out}");
    tangent_server::reviews::run_pending(&a.store).await;
    let call = a.calls("POST", "/graphql").pop().expect("GraphQL call");
    assert!(call.body["query"].as_str().unwrap().contains("markPullRequestReadyForReview"));
    assert_eq!(call.body["variables"]["id"], "PR_node11");
    assert_eq!(a.row(&a.maya, 11)["draft"], false);
    // Someone else's draft is never touched.
    a.deliver("pull_request", &{
        let mut e = pr_event("review_requested", gh_pr(12, "bo", true, false, &["maya"], &[]));
        e["requested_reviewer"] = json!({"login": "maya"});
        e
    })
    .await;
    tangent_server::reviews::run_pending(&a.store).await;
    assert_eq!(a.calls("POST", "/graphql").len(), 1);
    // An approval on a draft also triggers it.
    a.deliver("pull_request", &pr_event("converted_to_draft", gh_pr(11, "maya", true, false, &[], &[]))).await;
    a.deliver("pull_request_review", &json!({"action": "submitted", "review": {"user": {"login": "ada-gh"}, "state": "APPROVED"},
        "pull_request": gh_pr(11, "maya", true, false, &[], &[]), "repository": {"full_name": "tangent-dev/tangent", "private": false}, "installation": {"id": 4100}})).await;
    tangent_server::reviews::run_pending(&a.store).await;
    assert_eq!(a.calls("POST", "/graphql").len(), 2);
}

/// REV-39: reviewer suggestions put people inside their working hours (their notification
/// schedule, in their own time zone) first.
#[tokio::test]
async fn rev39_reviewer_suggestions_rank_people_in_working_hours_first() {
    let a = app().await;
    a.code_access("tangent-dev/tangent").await;
    a.enable(&a.maya, json!({}));
    let bo = a.store.create_user("Bo Builder", Some("bo@example.com"), "#999999").unwrap();
    tangent_server::auth::set_role(&a.store, &bo, "member").unwrap();
    a.store.with_conn(|c| c.execute("INSERT INTO user_identities (id, user_id, provider, external_id, login, created_at) VALUES ('id-bo', ?1, 'github', '5002', 'bo', '2026-12-01T00:00:00.000Z')", [&bo])).unwrap();
    // 15:00 UTC: Ada works 09:00-17:00 in Berlin (16:00 there: in), Bo 09:00-17:00 in Los Angeles (07:00: out).
    let prefs = |user: &str, tz: &str| {
        a.mutate(user, &[m("user_preferences", &format!("np-{user}"), "create", json!({"user_id": user, "key": "notification_channels",
            "value": {"schedule": {"enabled": true, "days": [1, 2, 3, 4, 5], "start": "09:00", "end": "17:00", "timezone": tz}}}))]).unwrap();
    };
    prefs(&bo, "America/Los_Angeles");
    prefs(&a.ada, "Europe/Berlin");
    a.deliver("pull_request", &pr_event("opened", gh_pr(7, "maya", false, false, &[], &[]))).await;
    let id = a.row(&a.maya, 7)["id"].as_str().unwrap().to_string();
    let (s, v, _) = a.http("GET", &format!("/api/reviews/{id}/reviewers"), None, &a.maya_token).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let list = v["candidates"].as_array().unwrap();
    let names: Vec<&str> = list.iter().map(|c| c["login"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["ada-gh", "bo"], "the author is left out; Ada (working) before Bo (outside hours)");
    assert_eq!((list[0]["working_now"].as_bool(), list[0]["local_time"].as_str()), (Some(true), Some("16:00")));
    assert_eq!((list[1]["working_now"].as_bool(), list[1]["local_time"].as_str()), (Some(false), Some("07:00")));
    // Three hours later Bo is in, Ada is out.
    a.store.set_now(Some(T0 + 3 * 3_600_000));
    let (_, v, _) = a.http("GET", &format!("/api/reviews/{id}/reviewers"), None, &a.maya_token).await;
    let names: Vec<&str> = v["candidates"].as_array().unwrap().iter().map(|c| c["login"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["bo", "ada-gh"]);
}

/// REV-21: swapping GitHub's host for the server's opens the pull request in the app.
#[tokio::test]
async fn rev21_pull_request_addresses_open_in_the_app() {
    let a = app().await;
    let (s, _, h) = a.http("GET", "/tangent-dev/tangent/pull/41", None, "").await;
    assert_eq!(s, StatusCode::FOUND);
    assert_eq!(h["location"], "tangent://review/tangent-dev/tangent/41");
    for bad in ["/tangent-dev/tangent/pull/abc", "/..%2F/tangent/pull/1", "/a/b%20c/pull/1"] {
        let (s, _, _) = a.http("GET", bad, None, "").await;
        assert_ne!(s, StatusCode::FOUND, "{bad}");
    }
    // Other routes still work.
    let (s, _, h) = a.http("GET", "/issue/TNG-1", None, "").await;
    assert_eq!((s, h["location"].to_str().unwrap()), (StatusCode::FOUND, "tangent://issue/TNG-1"));
}

// ---- wave 13 verifier fixes ---------------------------------------------------------------

/// The `github_repo_access` cache expires: an allowed answer counts for an hour (checked again
/// ten minutes before), a denied one for ten minutes. Someone GitHub removed from a private
/// repository loses its pull requests once their answer expires, or at once when a `member`
/// webhook says so; someone added back gets them after the next check.
#[tokio::test]
async fn private_repo_access_expires_and_follows_github() {
    let a = app().await;
    a.code_access("tangent-dev/secret").await;
    a.enable(&a.ada, json!({}));
    a.deliver("pull_request", &pr_event("opened", gh_pr(9, "bo", false, true, &["ada-gh"], &[]))).await;
    tangent_server::reviews::run_pending(&a.store).await;
    let id = a.row(&a.ada, 9)["id"].as_str().unwrap().to_string();
    // GitHub removes Ada from tangent-dev/secret; no webhook reaches Tangent.
    a.set_perm("tangent-dev/secret", "ada-gh", None);
    a.store.set_now(Some(T0 + 30 * 60_000));
    a.store.tick().unwrap();
    tangent_server::reviews::run_pending(&a.store).await;
    assert_eq!(a.rows(&a.ada).len(), 1, "a 30-minute-old answer still counts");
    // An hour after the check, the answer expires: the row goes (an op deletes it for Ada).
    a.store.set_now(Some(T0 + 61 * 60_000));
    a.store.tick().unwrap();
    assert!(a.rows(&a.ada).is_empty(), "an expired answer hides the private pull request");
    let ops = a.ops_for(&a.ada_token).await;
    assert!(ops.iter().any(|o| o["id"] == id.as_str() && o["data"].is_null()), "Ada's client is told to remove the row: {ops:?}");
    // Checked again: GitHub says no, so it stays hidden.
    let checks_before = a.calls("GET", "/collaborators/ada-gh/permission").len();
    tangent_server::reviews::run_pending(&a.store).await;
    assert_eq!(a.calls("GET", "/collaborators/ada-gh/permission").len(), checks_before + 1);
    assert!(a.rows(&a.ada).is_empty());
    // Added back: the denial counts for ten minutes, then the next check brings the row back.
    a.set_perm("tangent-dev/secret", "ada-gh", Some("read"));
    a.store.set_now(Some(T0 + 65 * 60_000));
    a.store.tick().unwrap();
    tangent_server::reviews::run_pending(&a.store).await;
    assert!(a.rows(&a.ada).is_empty(), "a five-minute-old denial still counts");
    a.store.set_now(Some(T0 + 72 * 60_000));
    a.store.tick().unwrap();
    tangent_server::reviews::run_pending(&a.store).await;
    assert_eq!(a.rows(&a.ada).len(), 1, "after ten minutes the denial is checked again");
    // While access lasts, the answer is renewed before it expires: no gap.
    a.store.set_now(Some(T0 + 72 * 60_000 + 51 * 60_000));
    a.store.tick().unwrap();
    tangent_server::reviews::run_pending(&a.store).await;
    a.store.set_now(Some(T0 + 72 * 60_000 + 62 * 60_000));
    a.store.tick().unwrap();
    assert_eq!(a.rows(&a.ada).len(), 1, "renewed ten minutes before it expired");
    // A `member` webhook (removed) drops Ada's answer at once.
    a.set_perm("tangent-dev/secret", "ada-gh", None);
    let out = a.deliver("member", &json!({"action": "removed", "member": {"login": "ada-gh"}, "repository": {"full_name": "tangent-dev/secret", "private": true, "owner": {"login": "tangent-dev"}}, "installation": {"id": 4100}})).await;
    assert_eq!(out["reviews"]["access"]["dropped"], 1, "{out}");
    assert!(a.rows(&a.ada).is_empty(), "removed on GitHub: hidden at once");
    tangent_server::reviews::run_pending(&a.store).await;
    assert!(a.rows(&a.ada).is_empty());
    // A `membership` webhook (added to a team) checks again at once.
    a.set_perm("tangent-dev/secret", "ada-gh", Some("read"));
    a.store.set_now(Some(T0 + 72 * 60_000 + 64 * 60_000));
    a.deliver("membership", &json!({"action": "added", "scope": "team", "member": {"login": "ada-gh"}, "team": {"slug": "core"}, "organization": {"login": "tangent-dev"}, "installation": {"id": 4100}})).await;
    tangent_server::reviews::run_pending(&a.store).await;
    assert_eq!(a.rows(&a.ada).len(), 1, "added on GitHub: back after the check");
}

/// Requesting reviewers acts as the person, with their own GitHub token, and only when GitHub
/// would let them (the author, or write access); never with the app's token for them.
#[tokio::test]
async fn requesting_reviewers_acts_as_the_person() {
    let a = app().await;
    a.code_access("tangent-dev/tangent").await;
    a.enable(&a.ada, json!({}));
    a.enable(&a.maya, json!({}));
    a.deliver("pull_request", &pr_event("opened", gh_pr(41, "maya", false, false, &["ada-gh"], &[]))).await;
    let ada41 = a.row(&a.ada, 41)["id"].as_str().unwrap().to_string();
    let maya41 = a.row(&a.maya, 41)["id"].as_str().unwrap().to_string();
    let a = &a;
    let ask = |id: &str, token: &str| {
        let path = format!("/api/reviews/{id}/reviewers");
        let token = token.to_string();
        async move { a.http("POST", &path, Some(json!({"logins": ["bo"]})), &token).await }
    };
    // No connected account: refused, pointing at where the link lives. GitHub is not asked.
    let (s, v, _) = ask(&maya41, &a.maya_token).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("Settings › Account › Connected accounts"), "{v}");
    assert!(a.calls("POST", "/requested_reviewers").is_empty(), "the app never asks on someone's behalf");
    // The author, with her own token: asked as Maya.
    a.connect_user_token(&a.maya_token, "ghu_maya", "maya").await;
    let (s, v, _) = ask(&maya41, &a.maya_token).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(a.calls("POST", "/requested_reviewers").pop().unwrap().auth, "Bearer ghu_maya");
    // Ada, a requested reviewer with read access only: GitHub wouldn't let her.
    a.connect_user_token(&a.ada_token, "ghu_ada", "ada-gh").await;
    a.set_perm("tangent-dev/tangent", "ada-gh", Some("read"));
    let (s, v, _) = ask(&ada41, &a.ada_token).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("write access"), "{v}");
    assert_eq!(a.calls("POST", "/requested_reviewers").len(), 1);
    // With write access she may, as herself.
    a.set_perm("tangent-dev/tangent", "ada-gh", Some("write"));
    let (s, v, _) = ask(&ada41, &a.ada_token).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(a.calls("POST", "/requested_reviewers").pop().unwrap().auth, "Bearer ghu_ada");
    assert!(a.calls("POST", "/requested_reviewers").iter().all(|c| !c.auth.contains("ghs_")), "never the app's token");
    // The personal reviews switch names the same place.
    let err = a.mutate(&a.sam, &[m("review_settings", "rs-sam", "create", json!({"user_id": a.sam, "enabled": true}))]).unwrap_err();
    assert!(err.contains("Settings › Account › Connected accounts"), "{err}");
}

/// Reviewer suggestions on a private repository: everyone with a linked GitHub account who can
/// read it, checked through GitHub even when they haven't turned personal reviews on.
#[tokio::test]
async fn private_repo_suggestions_include_people_without_personal_reviews() {
    let a = app().await;
    a.code_access("tangent-dev/secret").await;
    a.enable(&a.ada, json!({}));
    let bo = a.store.create_user("Bo Builder", Some("bo@example.com"), "#999999").unwrap();
    tangent_server::auth::set_role(&a.store, &bo, "member").unwrap();
    a.store.with_conn(|c| c.execute("INSERT INTO user_identities (id, user_id, provider, external_id, login, created_at) VALUES ('id-bo', ?1, 'github', '5002', 'bo', '2026-12-01T00:00:00.000Z')", [&bo])).unwrap();
    a.set_perm("tangent-dev/secret", "bo", Some("read"));
    a.deliver("pull_request", &pr_event("opened", gh_pr(9, "zed", false, true, &["ada-gh"], &[]))).await;
    tangent_server::reviews::run_pending(&a.store).await;
    let id = a.row(&a.ada, 9)["id"].as_str().unwrap().to_string();
    let (s, v, _) = a.http("GET", &format!("/api/reviews/{id}/reviewers"), None, &a.ada_token).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let names: Vec<&str> = v["candidates"].as_array().unwrap().iter().map(|c| c["login"].as_str().unwrap()).collect();
    assert!(names.contains(&"bo"), "Bo reads tangent-dev/secret though he never turned personal reviews on: {names:?}");
    assert!(!names.contains(&"maya"), "Maya can't read it: {names:?}");
    assert_eq!(a.calls("GET", "/collaborators/bo/permission").len(), 1);
    // The answer is cached: asking again doesn't call GitHub again.
    a.http("GET", &format!("/api/reviews/{id}/reviewers"), None, &a.ada_token).await;
    assert_eq!(a.calls("GET", "/collaborators/bo/permission").len(), 1);
}

/// When the Reviews part of a webhook fails after the primary handler committed, the delivery
/// still succeeds (GitHub won't redeliver and rerun the primary handler); the failure is queued
/// and the background jobs apply it once the cause is gone.
#[tokio::test]
async fn a_failing_reviews_projection_does_not_fail_the_delivery() {
    let a = app().await;
    a.code_access("tangent-dev/tangent").await;
    a.enable(&a.maya, json!({}));
    // An injected failure in the projection's first write.
    a.store.with_conn(|c| c.execute_batch("CREATE TRIGGER fail_reviews BEFORE INSERT ON github_pull_requests BEGIN SELECT RAISE(ABORT, 'injected projection failure'); END;")).unwrap();
    let out = a.deliver("pull_request", &pr_event("opened", gh_pr(7, "maya", false, false, &["ada-gh"], &[]))).await;
    assert_eq!(out["reviews"]["retry"], true, "{out}");
    assert!(out["reviews"]["error"].as_str().unwrap().contains("injected"), "{out}");
    assert!(a.rows(&a.maya).is_empty());
    // Still failing: the job stays queued with its error.
    tangent_server::reviews::run_pending(&a.store).await;
    assert!(a.rows(&a.maya).is_empty());
    a.store.with_conn(|c| c.execute_batch("DROP TRIGGER fail_reviews; UPDATE review_jobs SET not_before = 0;")).unwrap();
    tangent_server::reviews::run_pending(&a.store).await;
    assert_eq!(a.row(&a.maya, 7)["authored"], true, "the queued delivery applied");
}
