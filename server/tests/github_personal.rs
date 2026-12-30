//! GitHub with a person's own sign-in (account/github_token.rs, reviews/personal.rs,
//! pr_detail.rs): connecting with the Mac's GitHub CLI token on a server without a GitHub App,
//! webhooks or settings; Reviews filling by itself from every repository the person can see; the
//! pull request view reading and acting as them; and what each failure says. GitHub is a local
//! mock that records every call (no real GitHub is contacted).

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

/// 2026-12-29 15:00 UTC.
const T0: i64 = 1_798_556_400_000;
const TOKEN: &str = "gho_adas_own_token";

/// What GitHub holds, and how it behaves.
#[derive(Default)]
struct Gh {
    /// Pull requests by node id.
    prs: Vec<Value>,
    /// Node ids each search returns, by the qualifier that names it.
    asked: Vec<String>,
    authored: Vec<String>,
    reviewed: Vec<String>,
    finished: Vec<String>,
    /// Tokens it accepts.
    tokens: Vec<String>,
    scopes: String,
    /// Answers every call with this status and body.
    down: Option<(u16, String)>,
    /// `owner/repo` it hides from everyone.
    hidden: Vec<String>,
    /// Refuses a request that names more pull requests than this.
    most: usize,
    calls: Vec<(String, String, String, Value)>,
}
type Shared = Arc<Mutex<Gh>>;

fn pr(number: i64, repo: &str, author: &str) -> Value {
    json!({
        "id": format!("PR_{number}"), "number": number, "title": format!("Pull request {number}"), "url": format!("https://github.com/{repo}/pull/{number}"),
        "bodyText": "What changes.", "isDraft": false, "state": "OPEN", "createdAt": "2026-12-28T10:00:00Z", "updatedAt": "2026-12-29T09:00:00Z", "mergedAt": null, "closedAt": null,
        "additions": 120, "deletions": 30, "changedFiles": 4, "headRefName": format!("work-{number}"), "headRefOid": format!("sha{number}"), "baseRefName": "main",
        "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "reviewDecision": null, "isInMergeQueue": false,
        "repository": {"nameWithOwner": repo, "isPrivate": true}, "author": {"__typename": "User", "login": author, "databaseId": 100 + number, "avatarUrl": "https://avatars.test/1"},
        "labels": {"nodes": [{"name": "perf", "color": "f9d0c4"}]}, "reviewRequests": {"nodes": []}, "latestReviews": {"nodes": []}, "latestOpinionatedReviews": {"nodes": []},
        "comments": {"nodes": []}, "statusCheckRollup": {"state": "SUCCESS", "contexts": {"totalCount": 5}},
    })
}

fn asks(login: &str) -> Value {
    json!({"nodes": [{"requestedReviewer": {"__typename": "User", "login": login}}]})
}

async fn mock_github(gh: Shared) -> String {
    let app = Router::new().fallback(move |method: Method, uri: Uri, h: HeaderMap, body: String| {
        let gh = gh.clone();
        async move {
            let mut g = gh.lock().unwrap();
            let path = uri.path().to_string();
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let auth = h.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().trim_start_matches("Bearer ").to_string();
            g.calls.push((method.to_string(), path.clone(), auth.clone(), body.clone()));
            let scopes = g.scopes.clone();
            let answer = move |s: u16, v: Value| (StatusCode::from_u16(s).unwrap(), [("content-type", "application/json".to_string()), ("x-oauth-scopes", scopes.clone())], v.to_string());
            if let Some((status, text)) = &g.down {
                return (StatusCode::from_u16(*status).unwrap(), [("content-type", "text/html".to_string()), ("x-oauth-scopes", String::new())], text.clone());
            }
            if !g.tokens.contains(&auth) {
                return answer(401, json!({"message": "Bad credentials"}));
            }
            if path == "/user" {
                return answer(200, json!({"login": "ada-gh", "id": 5000}));
            }
            if path == "/graphql" {
                let (q, vars) = (body["query"].as_str().unwrap_or_default().to_string(), &body["variables"]);
                if q.contains("search(") {
                    let what = vars["q"].as_str().unwrap();
                    let list = if what.contains("review-requested:@me") { &g.asked } else if what.contains("reviewed-by:@me") { &g.reviewed } else if what.contains("is:closed") { &g.finished } else { &g.authored };
                    return answer(200, json!({"data": {"search": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": list.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()}}}));
                }
                if let Some(ids) = vars["ids"].as_array() {
                    if g.most > 0 && ids.len() > g.most {
                        return (StatusCode::BAD_GATEWAY, [("content-type", "text/html".to_string()), ("x-oauth-scopes", String::new())], "<html>".into());
                    }
                    let mut errors = vec![];
                    let nodes: Vec<Value> = ids
                        .iter()
                        .enumerate()
                        .map(|(i, id)| match g.prs.iter().find(|p| p["id"] == *id && !g.hidden.iter().any(|h| p["repository"]["nameWithOwner"] == h.as_str())) {
                            Some(p) if q.contains("contexts(first: 100)") => {
                                json!({"id": id, "statusCheckRollup": {"contexts": {"nodes": [{"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS"}, {"__typename": "CheckRun", "name": "lint", "status": "COMPLETED", "conclusion": if p["statusCheckRollup"]["state"] == "FAILURE" { "FAILURE" } else { "SUCCESS" }}]}}})
                            }
                            Some(p) => p.clone(),
                            None => {
                                errors.push(json!({"type": "NOT_FOUND", "path": ["nodes", i], "message": "Could not resolve to a node"}));
                                Value::Null
                            }
                        })
                        .collect();
                    return answer(200, json!({"data": {"nodes": nodes}, "errors": errors}));
                }
                let found = g.prs.iter().find(|p| p["number"] == vars["number"]).cloned().unwrap_or(Value::Null);
                if q.contains("mergeCommitAllowed") {
                    return answer(200, json!({"data": {"repository": {"mergeCommitAllowed": true, "squashMergeAllowed": true, "rebaseMergeAllowed": false, "viewerDefaultMergeMethod": "SQUASH",
                        "pullRequest": {"state": found["state"], "isDraft": false, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "reviewDecision": found["reviewDecision"], "viewerCanMergeAsAdmin": false, "baseRefName": "main", "headRefOid": found["headRefOid"], "commits": {"nodes": []}}}}}));
                }
                return answer(200, json!({"data": {"repository": {"pullRequest": found}}}));
            }
            // REST: /repos/{owner}/{repo}/…
            let parts: Vec<&str> = path.trim_start_matches("/repos/").splitn(3, '/').collect();
            let repo = parts[..2].join("/");
            let rest = parts.get(2).copied().unwrap_or_default().to_string();
            if g.hidden.contains(&repo) {
                return answer(404, json!({"message": "Not Found"}));
            }
            let number: i64 = rest.split('/').nth(1).and_then(|n| n.parse().ok()).unwrap_or_default();
            let at = g.prs.iter().position(|p| p["number"] == number);
            match (method.as_str(), rest.split('/').nth(2)) {
                ("GET", None) if rest.starts_with("pulls/") => match at {
                    Some(i) => {
                        let p = &g.prs[i];
                        answer(200, json!({"number": number, "title": p["title"], "html_url": p["url"], "state": "open", "user": {"login": p["author"]["login"]}, "head": {"ref": p["headRefName"], "sha": p["headRefOid"]}, "base": {"ref": "main"}, "labels": [], "requested_reviewers": []}))
                    }
                    None => answer(404, json!({"message": "Not Found"})),
                },
                ("POST", Some("reviews")) => {
                    let p = &mut g.prs[at.unwrap()];
                    p["reviewRequests"] = json!({"nodes": []});
                    p["reviewDecision"] = json!("APPROVED");
                    let said = json!({"nodes": [{"state": "APPROVED", "author": {"__typename": "User", "login": "ada-gh"}}]});
                    p["latestReviews"] = said.clone();
                    p["latestOpinionatedReviews"] = said;
                    answer(200, json!({"id": 9, "state": "APPROVED", "body": "", "user": {"login": "ada-gh"}}))
                }
                ("POST", Some("comments")) => answer(201, json!({"id": 11, "body": body["body"], "user": {"login": "ada-gh"}, "created_at": "2026-12-29T10:00:00Z"})),
                ("PUT", Some("merge")) => {
                    let p = &mut g.prs[at.unwrap()];
                    p["state"] = json!("MERGED");
                    p["mergedAt"] = json!("2026-12-29T10:00:00Z");
                    answer(200, json!({"merged": true, "sha": "merged"}))
                }
                _ => answer(200, json!([])),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

struct App {
    router: Router,
    store: Arc<Store>,
    gh: Shared,
    ada: String,
    max: String,
    ada_token: String,
    max_token: String,
}

/// Ada (owner) and Max (member) on a server nobody set up for GitHub: no app, no variables.
/// GitHub has #1 waiting on Ada, #2 through her team, #3 she wrote and #4 she reviewed before.
async fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    store.set_allow_private_outbound(true);
    let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &ada, "owner").unwrap();
    let max = store.create_user("Max Member", Some("max@example.com"), "#654321").unwrap();
    tangent_server::auth::set_role(&store, &max, "member").unwrap();
    let ada_token = store.create_token(&ada, "test").unwrap();
    let max_token = store.create_token(&max, "test").unwrap();
    let (team, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    let issue: Mutation = serde_json::from_value(json!({"entity": "issues", "id": "i1", "kind": "create", "data": {"team_id": team, "title": "Speed up bootstrap"}})).unwrap();
    store.mutate(&ada, None, &[issue]).unwrap();

    let mut one = pr(1, "acme/api", "bo");
    one["reviewRequests"] = asks("ada-gh");
    one["reviewDecision"] = json!("REVIEW_REQUIRED");
    one["mergeStateStatus"] = json!("BLOCKED");
    let mut two = pr(2, "acme/web", "bo");
    two["reviewRequests"] = json!({"nodes": [{"requestedReviewer": {"__typename": "Team", "slug": "core", "name": "Core"}}]});
    let mut three = pr(3, "ada-gh/side", "ada-gh");
    three["title"] = json!("TNG-1: Speed up bootstrap");
    three["mergeable"] = json!("CONFLICTING");
    three["statusCheckRollup"] = json!({"state": "FAILURE", "contexts": {"totalCount": 2}});
    let mut four = pr(4, "acme/api", "bo");
    four["latestReviews"] = json!({"nodes": [{"state": "APPROVED", "author": {"__typename": "User", "login": "ada-gh"}}]});
    let gh = Arc::new(Mutex::new(Gh {
        prs: vec![one, two, three, four],
        asked: vec!["PR_1".into(), "PR_2".into()],
        authored: vec!["PR_3".into()],
        reviewed: vec!["PR_4".into()],
        tokens: vec![TOKEN.into()],
        scopes: "gist, read:org, repo".into(),
        ..Default::default()
    }));
    store.set_github_api(&mock_github(gh.clone()).await);
    let store = Arc::new(store);
    App { router: router_with(store.clone(), Config::new("http://tangent.test")), store, gh, ada, max, ada_token, max_token }
}

impl App {
    async fn http(&self, method: &str, path: &str, body: Value, token: &str) -> (StatusCode, Value) {
        let req = Request::builder().method(method).uri(path).header("content-type", "application/json").header("authorization", format!("Bearer {token}")).body(Body::from(body.to_string())).unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn ada(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.http(method, path, body, &self.ada_token).await
    }

    /// Connect as the app does, then wait for the lists.
    async fn connect(&self) {
        let (s, v) = self.ada("POST", "/api/account/identities/github/token", json!({"token": TOKEN, "via": "gh"})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        self.until("the first read", |a| a.state()["sync"]["at"].is_string()).await;
    }

    fn state(&self) -> Value {
        let (at, code): (Option<i64>, Option<String>) =
            self.store.with_conn(|c| c.query_row("SELECT synced_ms, code FROM github_personal_sync WHERE user_id = ?1", [&self.ada], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap_or((None, None));
        json!({"sync": {"at": at.map(|a| a.to_string()), "code": code}})
    }

    async fn until(&self, what: &str, done: impl Fn(&App) -> bool) {
        for _ in 0..200 {
            if done(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{what} did not happen: {:?}", self.rows(&self.ada));
    }

    /// The next read, five minutes on.
    async fn read_again(&self) -> Value {
        let now: i64 = self.store.with_conn(|c| c.query_row("SELECT COALESCE(MAX(tried_ms), 0) FROM github_personal_sync", [], |r| r.get(0))).unwrap();
        self.store.set_now(Some(now.max(T0) + 5 * 60_000));
        let (s, v) = self.ada("POST", "/api/reviews/refresh?mine=1", json!({})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }

    fn rows(&self, user: &str) -> Vec<Value> {
        let all = self.store.with_conn(|c| tangent_server::store::read_all(c, &tangent_server::reviews::PULL_REQUESTS).unwrap());
        let mut mine: Vec<Value> = all.into_iter().filter(|r| r["user_id"] == user).collect();
        mine.sort_by_key(|r| r["number"].as_i64());
        mine
    }

    fn numbers(&self, user: &str) -> Vec<i64> {
        self.rows(user).iter().filter_map(|r| r["number"].as_i64()).collect()
    }

    fn row(&self, number: i64) -> Value {
        self.rows(&self.ada).into_iter().find(|r| r["number"] == number).unwrap_or_else(|| panic!("no row for #{number}"))
    }

    fn notes(&self) -> Vec<Value> {
        let all = self.store.with_conn(|c| tangent_server::store::read_all(c, &tangent_server::schema::NOTIFICATIONS).unwrap());
        all.into_iter().filter(|n| n["user_id"] == self.ada.as_str() && n["kind"].as_str().is_some_and(|k| k.starts_with("pr_"))).collect()
    }

    fn edit(&self, number: i64, f: impl FnOnce(&mut Value)) {
        let mut g = self.gh.lock().unwrap();
        f(g.prs.iter_mut().find(|p| p["number"] == number).unwrap());
    }
}

fn message(v: &Value) -> &str {
    v["error"]["message"].as_str().unwrap_or_default()
}

/// Not connected: Reviews says what is missing, and a pull request says where to connect. None
/// of it asks GitHub anything.
#[tokio::test]
async fn not_connected_says_what_to_do() {
    let a = app().await;
    let (_, v) = a.ada("GET", "/api/reviews/setup", json!(null)).await;
    assert_eq!((&v["ready"], &v["missing"], &v["github_login"]), (&json!(false), &json!(["github_account"]), &json!(null)));
    let (s, v) = a.ada("GET", "/api/github/pr/acme/api/1", json!(null)).await;
    assert_eq!((s, message(&v), &v["error"]["code"]), (StatusCode::FORBIDDEN, "Connect GitHub in Settings to open pull requests in acme/api.", &json!("github_not_connected")));
    let (s, _) = a.ada("POST", "/api/reviews/refresh", json!({})).await;
    assert_eq!(s, StatusCode::OK);
    let (_, v) = a.ada("GET", "/api/account/identities", json!(null)).await;
    assert_eq!(v["providers"][0]["token"], true, "this server takes the Mac's own sign-in");
    assert!(a.gh.lock().unwrap().calls.is_empty());
}

/// One request connects, turns Reviews on and fills both tabs from every repository, with the
/// token sealed and never sent back. Nobody else gets the rows.
#[tokio::test]
async fn connecting_fills_reviews_by_itself() {
    let a = app().await;
    a.connect().await;
    assert_eq!(a.numbers(&a.ada), [1, 2, 3, 4]);
    assert!(a.rows(&a.max).is_empty());
    let one = a.row(1);
    assert_eq!((&one["requested"], &one["authored"], &one["repo"], &one["author_login"]), (&json!(true), &json!(false), &json!("acme/api"), &json!("bo")));
    assert_eq!((&one["review_decision"], &one["merge_state"], &one["additions"], &one["deletions"]), (&json!("review_required"), &json!("blocked"), &json!(120), &json!(30)));
    assert_eq!(one["checks"], json!({"state": "success", "failing": [], "total": 5}));
    let two = a.row(2);
    assert_eq!((&two["requested"], &two["team_requested"], &two["team_requests"][0]["mine"]), (&json!(false), &json!(true), &json!(true)));
    let three = a.row(3);
    assert_eq!((&three["authored"], &three["merge_state"], &three["issue_ids"]), (&json!(true), &json!("conflicts"), &json!(["i1"])));
    assert_eq!(three["checks"], json!({"state": "failure", "failing": ["lint"], "total": 2}));
    assert_eq!((&a.row(4)["participant"], &a.row(4)["my_review"]), (&json!(true), &json!("approved")));
    assert!(a.notes().is_empty(), "the first read announces nothing");

    let (_, v) = a.ada("GET", "/api/reviews/setup", json!(null)).await;
    assert_eq!((&v["ready"], &v["enabled"], &v["signed_in"], &v["github_login"], &v["via"]), (&json!(true), &json!(true), &json!(true), &json!("ada-gh"), &json!("gh")));
    let (_, list) = a.ada("GET", "/api/account/identities", json!(null)).await;
    assert_eq!(list["identities"][0]["status"], "connected");
    let (_, connections) = a.ada("GET", "/api/integrations/connections", json!(null)).await;
    let sealed: String = a.store.with_conn(|c| c.query_row("SELECT credentials FROM integration_connections WHERE provider = 'github_user'", [], |r| r.get(0))).unwrap();
    let audit: String = a.store.with_conn(|c| c.query_row("SELECT COALESCE(group_concat(data), '') FROM audit_events", [], |r| r.get(0))).unwrap();
    assert!(audit.contains("ada-gh"));
    for (what, text) in [("setup", v.to_string()), ("identities", list.to_string()), ("connections", connections.to_string()), ("database", sealed), ("audit log", audit)] {
        assert!(!text.contains(TOKEN), "{what} has the token");
    }

    // Disconnecting takes the rows and the token away at once.
    let id = list["identities"][0]["id"].as_str().unwrap();
    let (s, _) = a.ada("DELETE", &format!("/api/account/identities/{id}"), json!(null)).await;
    assert_eq!(s, StatusCode::OK);
    assert!(a.rows(&a.ada).is_empty());
    let left: i64 = a.store.with_conn(|c| c.query_row("SELECT (SELECT COUNT(*) FROM integration_connections) + (SELECT COUNT(*) FROM github_personal_prs)", [], |r| r.get(0))).unwrap();
    assert_eq!(left, 0);
}

/// A token GitHub refuses, one that can't read pull requests, someone else's account and an
/// unreachable GitHub each say what to do, and connect nothing.
#[tokio::test]
async fn a_bad_sign_in_connects_nothing() {
    let a = app().await;
    let path = "/api/account/identities/github/token";
    let (s, v) = a.ada("POST", path, json!({"token": "gho_old", "via": "gh"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(message(&v).contains("gh auth login"), "{v}");
    let (_, v) = a.ada("POST", path, json!({"token": "ghp_old", "via": "token"})).await;
    assert!(message(&v).contains("Create a new one"), "{v}");
    let (s, _) = a.ada("POST", path, json!({"token": "two words"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    a.gh.lock().unwrap().scopes = "gist".into();
    let (s, v) = a.ada("POST", path, json!({"token": TOKEN, "via": "gh"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(message(&v).contains("gh auth refresh -s repo"), "{v}");
    a.gh.lock().unwrap().down = Some((503, "<html>".into()));
    let (s, v) = a.ada("POST", path, json!({"token": TOKEN})).await;
    assert_eq!((s, message(&v).contains("couldn’t reach GitHub")), (StatusCode::BAD_GATEWAY, true), "{v}");
    let (_, v) = a.ada("GET", "/api/account/identities", json!(null)).await;
    assert_eq!(v["identities"], json!([]));

    {
        let mut g = a.gh.lock().unwrap();
        g.down = None;
        g.scopes = "repo".into();
    }
    a.connect().await;
    let (s, v) = a.http("POST", path, json!({"token": TOKEN}), &a.max_token).await;
    assert_eq!((s, message(&v).contains("already connected to someone else")), (StatusCode::CONFLICT, true), "{v}");
    assert_eq!(a.numbers(&a.ada), [1, 2, 3, 4]);
}

/// Without webhooks a later read still notices: a new request and a verdict reach the inbox once,
/// a merged pull request leaves the open ones, and one that lost its repository goes.
#[tokio::test]
async fn later_reads_follow_what_changed() {
    let a = app().await;
    a.connect().await;
    a.edit(3, |p| {
        let said = json!({"nodes": [{"state": "CHANGES_REQUESTED", "author": {"__typename": "User", "login": "bo"}}]});
        p["latestReviews"] = said.clone();
        p["latestOpinionatedReviews"] = said;
        p["reviewDecision"] = json!("CHANGES_REQUESTED");
        p["comments"] = json!({"nodes": [{"createdAt": "2026-12-29T14:00:00Z", "bodyText": "Have a look", "author": {"__typename": "User", "login": "bo"}}]});
    });
    a.edit(2, |p| p["state"] = json!("MERGED"));
    {
        let mut g = a.gh.lock().unwrap();
        let mut five = pr(5, "acme/new", "bo");
        five["reviewRequests"] = asks("ada-gh");
        g.prs.push(five);
        g.asked = vec!["PR_1".into(), "PR_5".into()];
        g.reviewed = vec![];
        g.hidden = vec!["acme/api".into()];
        g.asked.retain(|id| id != "PR_1");
    }
    let v = a.read_again().await;
    assert_eq!(v["sync"]["code"], json!(null));
    assert_eq!(a.numbers(&a.ada), [3, 5], "acme/api is closed to Ada now, and #2 merged without her");
    assert_eq!(a.row(3)["review_decision"], "changes_requested");
    let mut kinds: Vec<String> = a.notes().iter().map(|n| n["kind"].as_str().unwrap().to_string()).collect();
    kinds.sort();
    assert_eq!(kinds, ["pr_comment", "pr_review", "pr_review_requested"]);
    a.read_again().await;
    assert_eq!(a.notes().len(), 3, "nothing is announced twice");
}

/// A sign-in GitHub stops accepting keeps the list, says so everywhere, and stops asking until
/// the person signs in again.
#[tokio::test]
async fn an_expired_sign_in_keeps_the_list_and_asks_to_reconnect() {
    let a = app().await;
    a.connect().await;
    a.gh.lock().unwrap().tokens = vec!["gho_new".into()];
    let v = a.read_again().await;
    assert_eq!((&v["missing"], &v["ready"], &v["sync"]["code"]), (&json!(["sign_in"]), &json!(false), &json!("sign_in")));
    assert_eq!(v["sync"]["message"], "GitHub no longer accepts your sign-in. Reconnect GitHub to go on.");
    assert_eq!(a.numbers(&a.ada), [1, 2, 3, 4], "what was read stays readable");
    let (_, list) = a.ada("GET", "/api/account/identities", json!(null)).await;
    assert_eq!(list["identities"][0]["status"], "reconnect");
    let (s, v) = a.ada("GET", "/api/github/pr/acme/api/1", json!(null)).await;
    assert_eq!((s, &v["error"]["code"]), (StatusCode::FORBIDDEN, &json!("github_sign_in")), "{v}");
    assert!(message(&v).contains("Reconnect GitHub"));

    let (s, v) = a.ada("POST", "/api/account/identities/github/token", json!({"token": "gho_new", "via": "gh"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    a.until("the read after reconnecting", |a| a.state()["sync"]["at"].is_string()).await;
    assert_eq!(a.numbers(&a.ada), [1, 2, 3, 4]);
    let (_, v) = a.ada("GET", "/api/reviews/setup", json!(null)).await;
    assert_eq!(v["ready"], true);
}

/// The pull request view works with this sign-in alone: it opens, comments, approves and merges
/// as the person, and the list follows each time.
#[tokio::test]
async fn the_pull_request_view_reads_and_acts_as_me() {
    let a = app().await;
    a.connect().await;
    let base = "/api/github/pr/acme/api/1";
    let (s, v) = a.ada("GET", base, json!(null)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((&v["title"], &v["acting_as"]), (&json!("Pull request 1"), &json!({"mode": "user", "login": "ada-gh"})));
    assert_eq!((&v["can"]["review"], &v["can"]["merge"], &v["merge"]["ready"]), (&json!(true), &json!(true), &json!(true)));
    let (s, v) = a.ada("POST", &format!("{base}/comments"), json!({"body": "Looks right"})).await;
    assert_eq!((s, &v["body"]), (StatusCode::CREATED, &json!("Looks right")), "posted as Ada, without a line naming the app");
    let (s, v) = a.ada("POST", &format!("{base}/reviews"), json!({"event": "approve"})).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    a.until("the approval on the list", |a| a.row(1)["my_review"] == "approved" && a.row(1)["requested"] == false).await;
    let (s, v) = a.ada("PUT", &format!("{base}/merge"), json!({"method": "squash"})).await;
    assert_eq!((s, &v["merged"]), (StatusCode::OK, &json!(true)), "{v}");
    a.until("the merge on the list", |a| a.row(1)["state"] == "merged").await;
    assert!(a.gh.lock().unwrap().calls.iter().all(|c| c.2 == TOKEN), "every call is Ada's own");
    // The guide would send the code to the workspace's AI: only where an admin allowed that.
    let (_, v) = a.ada("GET", &format!("{base}/guide"), json!(null)).await;
    assert_eq!(v["enabled"], false);
}

/// A repository GitHub hides says whose access is missing, never a bare status; so does a GitHub
/// that is down, limiting or behind single sign-on.
#[tokio::test]
async fn no_access_says_who_to_ask() {
    let a = app().await;
    a.connect().await;
    a.gh.lock().unwrap().hidden = vec!["acme/api".into()];
    let get = || a.ada("GET", "/api/github/pr/acme/api/1", json!(null));
    let (s, v) = get().await;
    assert_eq!((s, &v["error"]["code"]), (StatusCode::NOT_FOUND, &json!("github_no_access")));
    assert_eq!(message(&v), "GitHub doesn’t show this to @ada-gh. Ask acme for access to acme/api, or connect another GitHub account.");
    for (status, body, code) in [
        (403, r#"{"message": "Resource protected by organization SAML enforcement."}"#, "github_sso"),
        (403, r#"{"message": "API rate limit exceeded for user ID 1."}"#, "github_rate_limited"),
        (502, "<html>", "github_offline"),
    ] {
        a.gh.lock().unwrap().down = Some((status, body.into()));
        let (_, v) = get().await;
        assert_eq!(v["error"]["code"], code, "{v}");
        assert!(!message(&v).contains(&status.to_string()), "{v}");
    }
    let v = a.read_again().await;
    assert_eq!(v["sync"]["code"], "offline");
    assert_eq!(a.numbers(&a.ada), [1, 2, 3, 4], "a GitHub that is down empties nothing");
}

/// An agent on GitHub (Copilot) writes pull requests for a person: GitHub counts them as theirs,
/// though the author is the bot, and so does the list, also after a later look at one of them.
#[tokio::test]
async fn what_an_agent_wrote_for_me_is_mine() {
    let a = app().await;
    {
        let mut six = pr(6, "ada-gh/side", "copilot-swe-agent");
        six["author"]["__typename"] = json!("Bot");
        let mut g = a.gh.lock().unwrap();
        g.prs.push(six);
        g.authored.push("PR_6".into());
    }
    a.connect().await;
    let mine = |a: &App| (a.row(6)["authored"].clone(), a.row(6)["author_login"].clone(), a.row(6)["author_bot"].clone());
    assert_eq!(mine(&a), (json!(true), json!("copilot-swe-agent[bot]"), json!(true)));
    let (s, v) = a.ada("PUT", "/api/github/pr/ada-gh/side/6/merge", json!({"method": "squash"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    a.until("the merge on the list", |a| a.row(6)["state"] == "merged").await;
    a.read_again().await;
    assert_eq!(mine(&a).0, true);
}

/// GitHub gives up on a request for too many full rows: the read halves it and still ends whole.
#[tokio::test]
async fn a_large_read_is_split_until_github_answers() {
    let a = app().await;
    {
        let mut g = a.gh.lock().unwrap();
        g.most = 6;
        for n in 10..40 {
            g.prs.push(pr(n, "ada-gh/side", "ada-gh"));
            g.authored.push(format!("PR_{n}"));
        }
    }
    a.connect().await;
    a.until("all rows", |a| a.rows(&a.ada).len() == 34).await;
}
