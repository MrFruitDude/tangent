//! The GitHub connector, driven by signed fixture payloads (tests/fixtures/github/).

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::compat::Config;
use tangent_server::github::{GITHUB_USER_ID, sign};
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

struct App {
    router: Router,
    store: Arc<Store>,
    secret: String,
    admin: String,
    team: String,
    states: Vec<(String, String)>,
    token: String,
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// A workspace with team TNG and issues TNG-1 … TNG-4. A fresh secret per test.
fn app() -> App {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let token = store.create_token(&admin, "test").unwrap();
    let (team, states) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    for n in 1..=4 {
        store.mutate(&admin, None, &[m("issues", &format!("i{n}"), "create", json!({"team_id": team, "title": format!("Issue {n}")}))]).unwrap();
    }
    let secret = format!("test-{}", uuid::Uuid::new_v4());
    let mut config = Config::new("http://tangent.test");
    config.github_webhook_secret = Some(secret.clone());
    let store = Arc::new(store);
    App { router: router_with(store.clone(), config), store, secret, admin, team, states, token }
}

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/github/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

impl App {
    fn state(&self, name: &str) -> String {
        self.states.iter().find(|(n, _)| n == name).unwrap().1.clone()
    }

    fn issue(&self, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::ISSUES, id).unwrap().unwrap())
    }

    fn state_name(&self, issue: &str) -> String {
        let sid = self.issue(issue)["state_id"].as_str().unwrap().to_string();
        self.states.iter().find(|(_, id)| *id == sid).unwrap().0.clone()
    }

    fn attachments(&self, issue: &str) -> Vec<Value> {
        let boot = self.store.bootstrap().unwrap();
        boot["entities"]["attachments"].as_array().unwrap().iter().filter(|a| a["issue_id"] == issue).cloned().collect()
    }

    async fn post(&self, event: &str, body: &[u8], signature: Option<String>) -> (StatusCode, Value) {
        let mut req = Request::post("/api/github/webhook").header("content-type", "application/json").header("x-github-event", event);
        if let Some(s) = signature {
            req = req.header("x-hub-signature-256", s);
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body.to_vec())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// A request with the admin's token.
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

    async fn settings(&self, body: Value) -> Value {
        let (s, reply) = self.http("PUT", "/api/codehost/settings", Some(body), None).await;
        assert_eq!(s, StatusCode::OK, "{reply}");
        reply
    }

    fn rules(&self, rules: Value) {
        self.store.mutate(&self.admin, None, &[m("teams", &self.team, "update", json!({"github_pr_states": rules}))]).unwrap();
    }

    fn pr_meta(&self, issue: &str) -> Value {
        let a: Vec<Value> = self.attachments(issue).into_iter().filter(|a| a["kind"] == "pull_request").collect();
        assert_eq!(a.len(), 1, "{issue} has one PR attachment: {a:?}");
        a[0]["metadata"].clone()
    }

    /// Deliver a payload signed with the app's secret; it must succeed.
    async fn deliver(&self, event: &str, payload: &Value) -> Value {
        let body = serde_json::to_vec(payload).unwrap();
        let (status, reply) = self.post(event, &body, Some(sign(&self.secret, &body))).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        reply
    }
}

#[tokio::test]
async fn rejects_unsigned_and_wrongly_signed_deliveries() {
    let app = app();
    let body = serde_json::to_vec(&fixture("pull_request_opened")).unwrap();
    assert_eq!(app.post("pull_request", &body, None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.post("pull_request", &body, Some(sign("wrong-secret", &body))).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.post("pull_request", &body, Some("sha256=00".into())).await.0, StatusCode::UNAUTHORIZED);
    // A body changed after signing fails too.
    let sig = sign(&app.secret, &body);
    let mut tampered = body.clone();
    tampered.push(b' ');
    assert_eq!(app.post("pull_request", &tampered, Some(sig)).await.0, StatusCode::UNAUTHORIZED);
    assert!(app.attachments("i1").is_empty(), "nothing was applied");

    let ping = br#"{"zen":"Small steps, signed bodies.","hook_id":1}"#;
    let (status, _) = app.post("ping", ping, Some(sign(&app.secret, ping))).await;
    assert_eq!(status, StatusCode::OK);

    // Without a configured secret every delivery is refused.
    let unconfigured = router_with(app.store.clone(), Config::new("http://tangent.test"));
    let req = Request::post("/api/github/webhook").header("x-github-event", "ping").header("x-hub-signature-256", sign("", ping)).body(Body::from(ping.to_vec())).unwrap();
    assert_eq!(unconfigured.oneshot(req).await.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn records_installations_and_their_repositories() {
    let app = app();
    app.deliver("installation", &fixture("installation_created")).await;
    assert_eq!(app.store.user(GITHUB_USER_ID).unwrap()["kind"], "system", "the actor of installation ops exists");
    let rows = || app.store.bootstrap().unwrap()["entities"]["github_installations"].as_array().unwrap().clone();
    let inst = rows();
    assert_eq!(inst.len(), 1);
    assert_eq!(inst[0]["installation_id"], 4100);
    assert_eq!(inst[0]["account_login"], "tangent-dev");
    assert_eq!(inst[0]["repository_selection"], "selected");
    assert_eq!(inst[0]["repositories"], json!([{"id": 901, "full_name": "tangent-dev/tangent", "private": false}]));

    app.deliver("installation_repositories", &fixture("installation_repositories_changed")).await;
    let inst = rows();
    assert_eq!(inst.len(), 1, "same installation updated, not duplicated");
    assert_eq!(inst[0]["repositories"], json!([{"id": 902, "full_name": "tangent-dev/website", "private": true}]));

    // Switching to "all repositories" is recorded as such.
    let mut all = fixture("installation_repositories_changed");
    all["repository_selection"] = json!("all");
    all["repositories_removed"] = json!([]);
    app.deliver("installation_repositories", &all).await;
    assert_eq!(rows()[0]["repository_selection"], "all");

    // Clients can read installations but not write them.
    let id = inst[0]["id"].as_str().unwrap();
    for (kind, data) in [("update", json!({})), ("delete", json!({})), ("create", json!({}))] {
        let target = if kind == "create" { "new-inst" } else { id };
        let err = app.store.mutate(&app.admin, None, &[m("github_installations", target, kind, data)]).unwrap_err();
        assert!(err.message.contains("GitHub connector"), "{}", err.message);
    }

    app.deliver("installation", &fixture("installation_deleted")).await;
    assert!(rows().is_empty());
}

#[tokio::test]
async fn links_pull_requests_and_applies_team_status_rules() {
    let app = app();
    // Map open -> In Progress and review requested -> In Review; leave ready_to_merge empty
    // and merged on its default.
    let rules = json!({"open": app.state("In Progress"), "review_requested": app.state("In Review"), "ready_to_merge": null});
    app.store.mutate(&app.admin, None, &[m("teams", &app.team, "update", json!({"github_pr_states": rules}))]).unwrap();

    // Opened: branch mentions TNG-1, the body closes TNG-2, and TNG-3 is only named in prose.
    let reply = app.deliver("pull_request", &fixture("pull_request_opened")).await;
    assert_eq!(reply["state"], "open");
    let a1 = app.attachments("i1");
    let a2 = app.attachments("i2");
    assert_eq!((a1.len(), a2.len()), (1, 1));
    assert!(app.attachments("i3").is_empty(), "a plain mention in the body does not link");
    assert_eq!(a1[0]["kind"], "pull_request");
    assert_eq!(a1[0]["url"], "https://github.com/tangent-dev/tangent/pull/7");
    assert_eq!(a1[0]["title"], "Speed up sync bootstrap");
    assert_eq!(a1[0]["creator_id"], GITHUB_USER_ID);
    let meta = &a1[0]["metadata"];
    assert_eq!((meta["repo"].as_str(), meta["number"].as_i64(), meta["state"].as_str(), meta["author"].as_str()), (Some("tangent-dev/tangent"), Some(7), Some("open"), Some("maya")));
    assert_eq!(meta["link"], "mentions");
    assert_eq!(a2[0]["metadata"]["link"], "closes");
    assert_eq!(app.state_name("i1"), "In Progress", "pre-merge rules move every linked issue");
    assert_eq!(app.state_name("i2"), "In Progress");
    assert_eq!(app.state_name("i3"), "Todo");

    // The same event again changes nothing.
    let before = app.store.ops_since(0, 100_000).unwrap().len();
    app.deliver("pull_request", &fixture("pull_request_opened")).await;
    assert_eq!(app.store.ops_since(0, 100_000).unwrap().len(), before, "redelivery is a no-op");

    app.deliver("pull_request", &fixture("pull_request_review_requested")).await;
    assert_eq!(app.attachments("i1").len(), 1, "the attachment is updated, not duplicated");
    assert_eq!(app.attachments("i1")[0]["metadata"]["state"], "review_requested");
    assert_eq!(app.state_name("i1"), "In Review");
    assert_eq!(app.state_name("i2"), "In Review");

    app.deliver("pull_request_review", &fixture("pull_request_review_approved")).await;
    assert_eq!(app.attachments("i2")[0]["metadata"]["state"], "approved");
    assert_eq!(app.state_name("i2"), "In Review", "ready_to_merge is set to do nothing");

    // A push after approval keeps the PR approved.
    let mut pushed = fixture("pull_request_opened");
    pushed["action"] = json!("synchronize");
    pushed["pull_request"]["updated_at"] = json!("2026-12-01T11:30:00Z");
    app.deliver("pull_request", &pushed).await;
    assert_eq!(app.attachments("i2")[0]["metadata"]["state"], "approved");

    let reply = app.deliver("pull_request", &fixture("pull_request_merged")).await;
    assert_eq!(reply["state"], "merged");
    assert_eq!(app.attachments("i1")[0]["metadata"]["state"], "merged");
    assert_eq!(app.state_name("i2"), "Done", "a closing link completes the issue on merge (default rule)");
    assert!(app.issue("i2")["completed_at"].is_string());
    assert_eq!(app.state_name("i1"), "In Review", "a plain link does not complete on merge");

    // Redelivering an older event does not roll the attachment back.
    let reply = app.deliver("pull_request", &fixture("pull_request_review_requested")).await;
    assert!(reply["ignored"].is_string(), "{reply}");
    assert_eq!(app.attachments("i1")[0]["metadata"]["state"], "merged");

    // Every change was made by the GitHub system user, which never gets subscribed or notified.
    let ops = app.store.ops_since(0, 100_000).unwrap();
    assert!(ops.iter().filter(|o| o.client_id.as_deref() == Some("github")).all(|o| o.actor_id.as_deref() == Some(GITHUB_USER_ID)));
    let boot = app.store.bootstrap().unwrap();
    assert!(boot["entities"]["issue_subscriptions"].as_array().unwrap().iter().all(|s| s["user_id"] != GITHUB_USER_ID));
    assert!(boot["entities"]["notifications"].as_array().unwrap().iter().all(|n| n["user_id"] != GITHUB_USER_ID));
    // The admin, subscribed as creator, heard about the status changes from GitHub.
    assert!(boot["entities"]["notifications"].as_array().unwrap().iter().any(|n| n["user_id"] == app.admin && n["actor_id"] == GITHUB_USER_ID));
}

#[tokio::test]
async fn never_moves_completed_or_canceled_issues_back() {
    let app = app();
    let rules = json!({"open": app.state("In Progress"), "review_requested": app.state("In Review")});
    app.store
        .mutate(&app.admin, None, &[
            m("teams", &app.team, "update", json!({"github_pr_states": rules})),
            m("issues", "i1", "update", json!({"state_id": app.state("Canceled")})),
            m("issues", "i2", "update", json!({"state_id": app.state("Done")})),
        ])
        .unwrap();
    app.deliver("pull_request", &fixture("pull_request_opened")).await;
    app.deliver("pull_request", &fixture("pull_request_review_requested")).await;
    assert_eq!(app.state_name("i1"), "Canceled");
    assert_eq!(app.state_name("i2"), "Done");
    assert_eq!(app.attachments("i1").len(), 1, "still linked");

    // Explicit "do nothing" for merged leaves closing links alone too.
    app.store.mutate(&app.admin, None, &[m("issues", "i2", "update", json!({"state_id": app.state("Todo")}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("teams", &app.team, "update", json!({"github_pr_states": {"merged": null}}))]).unwrap();
    app.deliver("pull_request", &fixture("pull_request_merged")).await;
    assert_eq!(app.state_name("i2"), "Todo");
}

#[tokio::test]
async fn validates_team_pr_rules() {
    let app = app();
    let (other, other_states) = seed::create_team(&app.store, &app.admin, "APP", "Apps", "#111").unwrap();
    let foreign = other_states[0].1.clone();
    for (rules, msg) in [
        (json!({"shipped": null}), "keys must be"),
        (json!({"open": foreign}), "workflow state of this team"),
        (json!({"open": 5}), "state id or null"),
        (json!(["open"]), "must be an object"),
    ] {
        let e = app.store.mutate(&app.admin, None, &[m("teams", &app.team, "update", json!({"github_pr_states": rules}))]).unwrap_err();
        assert!(e.message.contains(msg), "{} should mention {msg}", e.message);
    }
    app.store.mutate(&app.admin, None, &[m("teams", &other, "update", json!({"github_pr_states": {"open": foreign}}))]).unwrap();
}

#[tokio::test]
async fn old_team_keys_still_link() {
    let app = app();
    app.store.mutate(&app.admin, None, &[m("teams", &app.team, "update", json!({"key": "CORE"}))]).unwrap();
    // The fixture still says tng-1 and TNG-2.
    let reply = app.deliver("pull_request", &fixture("pull_request_opened")).await;
    let linked: Vec<&str> = reply["linked"].as_array().unwrap().iter().map(|l| l["issue"].as_str().unwrap()).collect();
    assert_eq!(linked, ["CORE-2", "CORE-1"]);
    assert_eq!(app.attachments("i1").len(), 1);
}

#[tokio::test]
async fn the_github_user_cannot_sign_in_or_be_assigned() {
    let app = app();
    app.deliver("pull_request", &fixture("pull_request_opened")).await;
    let user = app.store.user(GITHUB_USER_ID).unwrap();
    assert_eq!(user["kind"], "system");
    assert!(user["email"].is_null());
    assert_eq!(app.store.user_count(), 1, "not a member");
    let token = app.store.create_token(GITHUB_USER_ID, "should not work").unwrap();
    assert_eq!(app.store.authenticate(&token), None);
    // No client can assign it or make it follow an issue.
    let e = app.store.mutate(&app.admin, None, &[m("issues", "i3", "update", json!({"assignee_id": GITHUB_USER_ID}))]).unwrap_err();
    assert!(e.message.contains("member"), "{}", e.message);
    let e = app.store.mutate(&app.admin, None, &[m("issues", "new", "create", json!({"team_id": app.team, "title": "x", "assignee_id": GITHUB_USER_ID}))]).unwrap_err();
    assert!(e.message.contains("member"), "{}", e.message);
    let e = app.store.mutate(&app.admin, None, &[m("issue_subscriptions", "s1", "create", json!({"issue_id": "i3", "user_id": GITHUB_USER_ID}))]).unwrap_err();
    assert!(e.message.contains("members"), "{}", e.message);
    // The GraphQL API leaves it out of the member list.
    let key = tangent_server::compat::create_personal_key(&app.store, &app.admin, "t").unwrap();
    let req = Request::post("/graphql")
        .header("content-type", "application/json")
        .header("authorization", key)
        .body(Body::from(json!({"query": "{ users { nodes { id name } } }"}).to_string()))
        .unwrap();
    let res = app.router.clone().oneshot(req).await.unwrap();
    let body: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let ids: Vec<&str> = body["data"]["users"]["nodes"].as_array().unwrap().iter().map(|u| u["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [app.admin.as_str()]);
}

// ---- linking rules (codehost.rs), one test per feature ---------------------------------

/// A `pull_request` payload built from the opened fixture.
fn pr(action: &str, number: i64, title: &str, body: &str, branch: &str, base: &str, updated: &str) -> Value {
    let mut p = fixture("pull_request_opened");
    p["action"] = json!(action);
    p["number"] = json!(number);
    let pr = &mut p["pull_request"];
    pr["id"] = json!(880000 + number);
    pr["number"] = json!(number);
    pr["html_url"] = json!(format!("https://github.com/tangent-dev/tangent/pull/{number}"));
    pr["title"] = json!(title);
    pr["body"] = json!(body);
    pr["head"]["ref"] = json!(branch);
    pr["base"]["ref"] = json!(base);
    pr["updated_at"] = json!(updated);
    p
}

fn merge(p: &mut Value, at: &str) {
    p["action"] = json!("closed");
    p["pull_request"]["state"] = json!("closed");
    p["pull_request"]["merged"] = json!(true);
    p["pull_request"]["merged_at"] = json!(at);
    p["pull_request"]["closed_at"] = json!(at);
    p["pull_request"]["updated_at"] = json!(at);
}

fn request_review(p: &mut Value, at: &str) {
    p["action"] = json!("review_requested");
    p["pull_request"]["requested_reviewers"] = json!([{"login": "sam", "id": 5002, "avatar_url": "https://avatars.example.com/u/5002"}]);
    p["pull_request"]["updated_at"] = json!(at);
}

/// GIT-11: contributing keywords link and follow pre-merge rules but never complete; reference
/// keywords link with no status change at all.
#[tokio::test]
async fn git11_contributing_and_reference_keywords() {
    let app = app();
    app.rules(json!({"open": app.state("In Progress"), "review_requested": app.state("In Review")}));
    let mut p = pr("opened", 9, "Faster cold start", "Part of TNG-1.\n\nRelates to TNG-3, refs TNG-4.", "maya/cold-start", "main", "2026-12-01T09:00:00Z");
    app.deliver("pull_request", &p).await;
    assert_eq!(app.pr_meta("i1")["link"], "contributes");
    assert_eq!(app.pr_meta("i3")["link"], "references");
    assert_eq!(app.pr_meta("i4")["link"], "references");
    assert_eq!(app.state_name("i1"), "In Progress", "a contributing link follows the open rule");
    assert_eq!((app.state_name("i3"), app.state_name("i4")), ("Todo".into(), "Todo".into()), "references never move");
    request_review(&mut p, "2026-12-01T10:00:00Z");
    app.deliver("pull_request", &p).await;
    assert_eq!(app.state_name("i1"), "In Review");
    assert_eq!(app.state_name("i3"), "Todo");
    merge(&mut p, "2026-12-01T12:00:00Z");
    app.deliver("pull_request", &p).await;
    assert_eq!(app.pr_meta("i1")["state"], "merged");
    assert_eq!(app.state_name("i1"), "In Review", "contributing never completes on merge");
    assert_eq!(app.state_name("i3"), "Todo");
}

/// GIT-12: skip/ignore before a key blocks linking and automation, even when the branch carries
/// the key; adding it later removes the link.
#[tokio::test]
async fn git12_skip_keyword_blocks_linking() {
    let app = app();
    app.rules(json!({"open": app.state("In Progress")}));
    let mut p = pr("opened", 10, "Sync tweaks", "Fixes TNG-2\n\nskip TNG-1", "maya/tng-1-sync", "main", "2026-12-01T09:00:00Z");
    let reply = app.deliver("pull_request", &p).await;
    assert!(app.attachments("i1").is_empty(), "skipped although the branch names it: {reply}");
    assert_eq!(app.state_name("i1"), "Todo");
    assert_eq!(app.pr_meta("i2")["link"], "closes");
    // ignore works the same, and removes a link made before.
    p["action"] = json!("edited");
    p["pull_request"]["body"] = json!("ignore TNG-2. Done in TNG-3's PR.");
    p["pull_request"]["updated_at"] = json!("2026-12-01T09:30:00Z");
    let reply = app.deliver("pull_request", &p).await;
    assert_eq!(reply["unlinked"], 1, "{reply}");
    assert!(app.attachments("i2").is_empty());
    merge(&mut p, "2026-12-01T12:00:00Z");
    app.deliver("pull_request", &p).await;
    assert_eq!(app.state_name("i2"), "In Progress", "no automation once ignored");
}

/// GIT-14: one PR names several issues; an issue with several PRs advances only when the last
/// of them does.
#[tokio::test]
async fn git14_many_to_many_advances_with_the_last_pr() {
    let app = app();
    app.rules(json!({"open": app.state("In Progress"), "review_requested": app.state("In Review")}));
    let mut a = pr("opened", 11, "Resume fixes", "Fixes TNG-1, TNG-2", "maya/resume", "main", "2026-12-01T09:00:00Z");
    let mut b = pr("opened", 12, "Resume tests", "Closes TNG-2", "sam/resume-tests", "main", "2026-12-01T09:05:00Z");
    app.deliver("pull_request", &a).await;
    app.deliver("pull_request", &b).await;
    assert_eq!(app.attachments("i1").len(), 1);
    assert_eq!(app.attachments("i2").len(), 2, "two PRs on one issue");
    request_review(&mut a, "2026-12-01T10:00:00Z");
    app.deliver("pull_request", &a).await;
    assert_eq!(app.state_name("i1"), "In Review", "only PR #11 on TNG-1");
    assert_eq!(app.state_name("i2"), "In Progress", "PR #12 is still open");
    request_review(&mut b, "2026-12-01T10:05:00Z");
    app.deliver("pull_request", &b).await;
    assert_eq!(app.state_name("i2"), "In Review");
    merge(&mut a, "2026-12-01T12:00:00Z");
    app.deliver("pull_request", &a).await;
    assert_eq!(app.state_name("i1"), "Done");
    assert_eq!(app.state_name("i2"), "In Review", "PR #12 has not merged yet");
    merge(&mut b, "2026-12-01T13:00:00Z");
    app.deliver("pull_request", &b).await;
    assert_eq!(app.state_name("i2"), "Done", "the last PR merged");
}

/// GIT-15: keywords in commit messages link commits from a push; started on push, done when a
/// closing commit lands on the default branch.
#[tokio::test]
async fn git15_push_links_commits() {
    let app = app();
    let push = fixture("push");
    let reply = app.deliver("push", &push).await;
    let commits = |i: &str| app.attachments(i).into_iter().filter(|a| a["kind"] == "commit").collect::<Vec<_>>();
    assert_eq!(commits("i2").len(), 1, "{reply}");
    let c = &commits("i2")[0];
    assert_eq!(c["title"], "Fixes TNG-2: drop the double fetch on resume");
    assert_eq!(c["subtitle"], "tangent-dev/tangent b2c3d4e");
    assert_eq!(c["metadata"]["link"], "closes");
    assert_eq!(c["metadata"]["on_default"], false);
    assert_eq!(commits("i3")[0]["metadata"]["link"], "contributes");
    assert_eq!(commits("i4")[0]["metadata"]["link"], "references");
    assert!(commits("i1").is_empty(), "skip TNG-1");
    assert_eq!(app.state_name("i2"), "In Progress", "started on push");
    assert_eq!(app.state_name("i3"), "In Progress");
    assert_eq!(app.state_name("i4"), "Todo", "a reference does not move");
    // The same commits land on main.
    let mut main = push.clone();
    main["ref"] = json!("refs/heads/main");
    app.deliver("push", &main).await;
    assert_eq!(commits("i2").len(), 1, "same commit, same attachment");
    assert_eq!(commits("i2")[0]["metadata"]["on_default"], true);
    assert_eq!(app.state_name("i2"), "Done", "closing commit on the default branch");
    assert_eq!(app.state_name("i3"), "In Progress", "contributing never completes");
    assert_eq!(app.store.user(GITHUB_USER_ID).unwrap()["kind"], "system");
}

/// GIT-18: a PR naming no issue is matched to similar issue titles: a confident match links,
/// weaker ones are suggestions people accept or dismiss.
#[tokio::test]
async fn git18_suggests_and_auto_links_similar_issues() {
    let app = app();
    app.rules(json!({"open": app.state("In Progress")}));
    app.store
        .mutate(&app.admin, None, &[
            m("issues", "i5", "create", json!({"team_id": app.team, "title": "Sync bootstrap is slow on large workspaces"})),
            m("issues", "i6", "create", json!({"team_id": app.team, "title": "Speed up the search index"})),
        ])
        .unwrap();
    let auto = pr("opened", 13, "Speed up sync bootstrap for large workspaces", "", "maya/perf", "main", "2026-12-01T09:00:00Z");
    let reply = app.deliver("pull_request", &auto).await;
    assert_eq!(reply["linked"], json!([]), "off by default");
    let s = app.settings(json!({"auto_link": true})).await;
    assert_eq!(s["auto_link"], true);
    let mut auto2 = auto.clone();
    auto2["pull_request"]["updated_at"] = json!("2026-12-01T09:01:00Z");
    app.deliver("pull_request", &auto2).await;
    let meta = app.pr_meta("i5");
    assert_eq!((meta["link"].as_str(), meta["matched"].as_str()), (Some("mentions"), Some("auto")), "{meta}");
    assert!(meta["match_score"].as_f64().unwrap() >= 0.75);
    assert_eq!(app.state_name("i5"), "In Progress", "an auto link acts like a mention");

    let weak = pr("opened", 14, "Search speed improvements", "", "sam/search", "main", "2026-12-01T09:10:00Z");
    app.deliver("pull_request", &weak).await;
    let meta = app.pr_meta("i6");
    assert_eq!(meta["link"], "suggested", "{meta}");
    assert_eq!(app.state_name("i6"), "Todo", "a suggestion does not move the issue");
    // Accepting turns it into a link that follows the rules from the next event on.
    let a6 = app.attachments("i6")[0]["id"].as_str().unwrap().to_string();
    let mut accepted = meta.clone();
    accepted["link"] = json!("mentions");
    app.store.mutate(&app.admin, None, &[m("attachments", &a6, "update", json!({"metadata": accepted}))]).unwrap();
    let mut weak2 = weak.clone();
    weak2["action"] = json!("synchronize");
    weak2["pull_request"]["updated_at"] = json!("2026-12-01T09:20:00Z");
    app.deliver("pull_request", &weak2).await;
    assert_eq!(app.pr_meta("i6")["link"], "mentions");
    assert_eq!(app.state_name("i6"), "In Progress");
    // A dismissed suggestion stays dismissed.
    let other = pr("opened", 15, "Search tweaks", "", "lee/search", "main", "2026-12-01T09:30:00Z");
    app.deliver("pull_request", &other).await;
    let sug: Vec<Value> = app.attachments("i6").into_iter().filter(|a| a["url"].as_str().unwrap().ends_with("/15")).collect();
    assert_eq!(sug[0]["metadata"]["link"], "suggested");
    let mut dismissed = sug[0]["metadata"].clone();
    dismissed["link"] = json!("dismissed");
    app.store.mutate(&app.admin, None, &[m("attachments", sug[0]["id"].as_str().unwrap(), "update", json!({"metadata": dismissed}))]).unwrap();
    let mut other2 = other.clone();
    other2["pull_request"]["updated_at"] = json!("2026-12-01T09:40:00Z");
    app.deliver("pull_request", &other2).await;
    let sug: Vec<Value> = app.attachments("i6").into_iter().filter(|a| a["url"].as_str().unwrap().ends_with("/15")).collect();
    assert_eq!(sug[0]["metadata"]["link"], "dismissed");
    // Only admins change the setting.
    let member = app.store.create_user("Mo Member", Some("mo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&app.store, &member, "member").unwrap();
    let tok = app.store.create_token(&member, "t").unwrap();
    let (s, _) = app.http("PUT", "/api/codehost/settings", Some(json!({"auto_link": false})), Some(&tok)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

/// A stub model on a local port: answers every call with the next of `replies` (the last one
/// repeats), recording each request body.
async fn stub_model(replies: Vec<String>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let s2 = seen.clone();
    let ai = Router::new().fallback(move |body: String| {
        let s2 = s2.clone();
        let replies = replies.clone();
        async move {
            let n = { let mut g = s2.lock().unwrap(); g.push(body); g.len() };
            let text = replies.get(n - 1).or(replies.last()).cloned().unwrap_or_default();
            axum::Json(json!({"content": [{"type": "text", "text": text}], "usage": {"input_tokens": 10, "output_tokens": 10}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, ai).await.unwrap() });
    (format!("http://{addr}"), seen)
}

/// GIT-18 with a model: a PR that shares no words with an issue is matched by meaning through
/// the workspace's AI provider (a confident answer links, a weaker one is a suggestion); when the
/// model fails or answers nonsense, the word-overlap suggestions stay.
#[tokio::test]
async fn git18_semantic_matches_through_the_ai_provider_and_fall_back_to_words() {
    let app = app();
    app.store.set_allow_private_outbound(true);
    app.rules(json!({"open": app.state("In Progress")}));
    app.store
        .mutate(&app.admin, None, &[
            m("issues", "i5", "create", json!({"team_id": app.team, "title": "Sync bootstrap is slow on large workspaces"})),
            m("issues", "i6", "create", json!({"team_id": app.team, "title": "Speed up the search index"})),
            m("issues", "i7", "create", json!({"team_id": app.team, "title": "Crash when pasting images"})),
        ])
        .unwrap();
    app.settings(json!({"auto_link": true})).await;
    // A system integration can write explicit links, but an unlinked PR must
    // never cause an unrelated private team's title to leave the workspace.
    let (private, _) = seed::create_team(&app.store, &app.admin, "SEC", "Private", "#222").unwrap();
    app.store.mutate(&app.admin, None, &[
        m("teams", &private, "update", json!({"private": true})),
        m("issues", "hidden", "create", json!({"team_id": private, "title": "Confidential release schedule"})),
    ]).unwrap();
    assert!(app.store.with_conn(|c| tangent_server::codehost::similar_issues(c, "Confidential release schedule")).unwrap().is_empty());
    // Without a provider: words only, and nothing is queued for a model.
    let p20 = pr("opened", 20, "Make first launch faster for big teams", "", "maya/launch", "main", "2026-12-01T09:00:00Z");
    app.deliver("pull_request", &p20).await;
    assert!(app.attachments("i5").is_empty(), "no shared words, no suggestion");
    assert_eq!(tangent_server::codehost::run_semantic_matches(&app.store).await, 0);

    let (model, seen) = stub_model(vec![
        r#"{"matches": [{"issue": "TNG-5", "confidence": 0.92}, {"issue": "TNG-7", "confidence": 0.2}]}"#.into(),
        r#"{"matches": [{"issue": "TNG-7", "confidence": 0.55}]}"#.into(),
        "I could not decide.".into(),
    ])
    .await;
    let (s, out) = app.http("POST", "/api/ai/providers", Some(json!({"kind": "anthropic", "api_key": "sk-test", "base_url": model})), None).await;
    assert!(s.is_success(), "{out}");

    // A confident semantic match links like a mention and moves the issue.
    let mut p20b = p20.clone();
    p20b["action"] = json!("edited");
    p20b["pull_request"]["updated_at"] = json!("2026-12-01T09:01:00Z");
    app.deliver("pull_request", &p20b).await;
    assert_eq!(tangent_server::codehost::run_semantic_matches(&app.store).await, 1);
    let prompt = seen.lock().unwrap()[0].clone();
    assert!(prompt.contains("Make first launch faster for big teams") && prompt.contains("TNG-5") && prompt.contains("Sync bootstrap is slow on large workspaces"), "{prompt}");
    assert!(!prompt.contains("SEC-1") && !prompt.contains("Confidential release schedule"));
    let meta = app.pr_meta("i5");
    assert_eq!((meta["link"].as_str(), meta["matched"].as_str(), meta["matched_by"].as_str()), (Some("mentions"), Some("auto"), Some("semantic")), "{meta}");
    assert_eq!(app.state_name("i5"), "In Progress");
    assert!(app.attachments("i7").is_empty(), "a low-confidence answer is dropped");
    // Run again: nothing left to match.
    assert_eq!(tangent_server::codehost::run_semantic_matches(&app.store).await, 0);

    // A weaker semantic match is a suggestion that replaces the word-overlap one.
    let p21 = pr("opened", 21, "Search speed improvements for pasted images", "", "sam/search", "main", "2026-12-01T09:10:00Z");
    app.deliver("pull_request", &p21).await;
    let lexical: Vec<Value> = app.attachments("i6").into_iter().filter(|a| a["url"].as_str().unwrap().ends_with("/21")).collect();
    assert_eq!(lexical[0]["metadata"]["link"], "suggested", "words first, at once");
    assert_eq!(lexical[0]["metadata"]["matched_by"], "words");
    assert_eq!(tangent_server::codehost::run_semantic_matches(&app.store).await, 1);
    let meta = app.pr_meta("i7");
    assert_eq!((meta["link"].as_str(), meta["matched_by"].as_str()), (Some("suggested"), Some("semantic")), "{meta}");
    assert_eq!(app.state_name("i7"), "Todo", "a suggestion does not move the issue");
    assert!(app.attachments("i6").iter().all(|a| !a["url"].as_str().unwrap().ends_with("/21")), "the word suggestion gave way");

    // The model answers nonsense: the word-overlap suggestion stays.
    let p22 = pr("opened", 22, "Search tweaks", "", "lee/search", "main", "2026-12-01T09:20:00Z");
    app.deliver("pull_request", &p22).await;
    assert_eq!(tangent_server::codehost::run_semantic_matches(&app.store).await, 1);
    let kept: Vec<Value> = app.attachments("i6").into_iter().filter(|a| a["url"].as_str().unwrap().ends_with("/22")).collect();
    assert_eq!((kept[0]["metadata"]["link"].as_str(), kept[0]["metadata"]["matched_by"].as_str()), (Some("suggested"), Some("words")));

    // Revoking automatic matching must also stop disclosures from already queued work.
    let p23 = pr("opened", 23, "Faster queries", "", "sam/faster", "main", "2026-12-01T09:30:00Z");
    app.deliver("pull_request", &p23).await;
    let before = seen.lock().unwrap().len();
    app.settings(json!({"auto_link": false})).await;
    assert_eq!(tangent_server::codehost::run_semantic_matches(&app.store).await, 1);
    assert_eq!(seen.lock().unwrap().len(), before);
    assert!(app.attachments("hidden").is_empty());
}

/// GIT-19: with the setting on, a PR that merges with no issue files one, completed and linked
/// as closing it.
#[tokio::test]
async fn git19_auto_creates_an_issue_for_an_unlinked_merged_pr() {
    let app = app();
    let mut p = pr("opened", 16, "Tidy CI cache keys", "Shaves a minute off CI.", "maya/ci", "main", "2026-12-01T09:00:00Z");
    merge(&mut p, "2026-12-01T12:00:00Z");
    app.deliver("pull_request", &p).await;
    let count = || app.store.bootstrap().unwrap()["entities"]["issues"].as_array().unwrap().len();
    assert_eq!(count(), 4, "off by default");
    let (s, _) = app.http("PUT", "/api/codehost/settings", Some(json!({"auto_create_team_id": "nope"})), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    app.settings(json!({"auto_create_team_id": app.team})).await;
    p["pull_request"]["updated_at"] = json!("2026-12-01T12:00:01Z");
    let reply = app.deliver("pull_request", &p).await;
    assert_eq!(count(), 5, "{reply}");
    let issues = app.store.bootstrap().unwrap()["entities"]["issues"].as_array().unwrap().clone();
    let created = issues.iter().find(|i| i["title"] == "Tidy CI cache keys").unwrap();
    let id = created["id"].as_str().unwrap();
    assert_eq!(app.state_name(id), "Done");
    assert_eq!(created["source"], "github");
    assert!(created["description"].as_str().unwrap().contains("https://github.com/tangent-dev/tangent/pull/16"));
    let meta = app.pr_meta(id);
    assert_eq!((meta["link"].as_str(), meta["state"].as_str(), meta["auto_created"].as_bool()), (Some("closes"), Some("merged"), Some(true)));
    // Redelivery does not file a second one.
    p["pull_request"]["updated_at"] = json!("2026-12-01T12:00:02Z");
    app.deliver("pull_request", &p).await;
    assert_eq!(count(), 5);
}

/// GIT-22: reviewers with their review state; team requests show as teams.
#[tokio::test]
async fn git22_records_reviewers_and_review_state() {
    let app = app();
    let mut req = fixture("pull_request_review_requested");
    req["pull_request"]["requested_reviewers"] = json!([
        {"login": "sam", "id": 5002, "avatar_url": "https://avatars.example.com/u/5002"},
        {"login": "lee", "id": 5003, "avatar_url": "https://avatars.example.com/u/5003"}
    ]);
    req["pull_request"]["requested_teams"] = json!([{"slug": "core", "name": "Core"}]);
    app.deliver("pull_request", &req).await;
    let reviewers = |i: &str| app.pr_meta(i)["reviewers"].as_array().unwrap().iter().map(|r| format!("{}:{}:{}", r["login"].as_str().unwrap(), r["state"].as_str().unwrap(), r["team"])).collect::<Vec<_>>();
    assert_eq!(reviewers("i2"), ["sam:requested:false", "lee:requested:false", "core:requested:true"]);
    assert_eq!(app.pr_meta("i2")["reviewers"][0]["avatar_url"], "https://avatars.example.com/u/5002");
    assert_eq!(app.pr_meta("i2")["state"], "review_requested");

    // Lee asks for changes (GitHub drops him from the requested list once he has reviewed).
    let mut changes = fixture("pull_request_review_changes_requested");
    changes["pull_request"]["requested_reviewers"] = json!([{"login": "sam", "id": 5002, "avatar_url": "https://avatars.example.com/u/5002"}]);
    changes["pull_request"]["requested_teams"] = json!([{"slug": "core", "name": "Core"}]);
    app.deliver("pull_request_review", &changes).await;
    assert_eq!(reviewers("i2"), ["sam:requested:false", "lee:changes_requested:false", "core:requested:true"], "a reviewer keeps their place");
    assert_eq!(app.pr_meta("i2")["state"], "changes_requested");

    // Sam comments, then approves; Lee approves too.
    let mut comment = fixture("pull_request_review_approved");
    comment["review"]["state"] = json!("commented");
    comment["review"]["user"]["avatar_url"] = json!("https://avatars.example.com/u/5002");
    comment["pull_request"]["updated_at"] = json!("2026-12-01T10:40:00Z");
    app.deliver("pull_request_review", &comment).await;
    assert_eq!(reviewers("i2").iter().find(|r| r.starts_with("sam:")).unwrap().as_str(), "sam:commented:false");
    let mut approve = fixture("pull_request_review_approved");
    approve["pull_request"]["updated_at"] = json!("2026-12-01T10:50:00Z");
    app.deliver("pull_request_review", &approve).await;
    assert_eq!(reviewers("i2").iter().find(|r| r.starts_with("sam:")).unwrap().as_str(), "sam:approved:false");
    assert_eq!(app.pr_meta("i2")["state"], "changes_requested", "Lee still wants changes");
    let mut lee_ok = fixture("pull_request_review_changes_requested");
    lee_ok["review"]["state"] = json!("approved");
    lee_ok["pull_request"]["updated_at"] = json!("2026-12-01T11:00:00Z");
    app.deliver("pull_request_review", &lee_ok).await;
    assert_eq!(app.pr_meta("i2")["state"], "approved");
    // A later comment does not undo an approval.
    let mut c2 = comment.clone();
    c2["pull_request"]["updated_at"] = json!("2026-12-01T11:10:00Z");
    app.deliver("pull_request_review", &c2).await;
    assert_eq!(reviewers("i2").iter().find(|r| r.starts_with("sam:")).unwrap().as_str(), "sam:approved:false");
}

/// GIT-23: preview URLs from deployments and deploy bots show on the PR attachment.
#[tokio::test]
async fn git23_deploy_previews_from_deployments_and_bots() {
    let app = app();
    app.deliver("pull_request", &fixture("pull_request_opened")).await;
    app.deliver("deployment_status", &fixture("deployment_status_success")).await;
    let previews = || app.pr_meta("i2")["previews"].as_array().cloned().unwrap_or_default();
    assert_eq!(previews().len(), 1);
    assert_eq!(previews()[0]["url"], "https://tangent-git-maya-tng-1-sync-bootstrap.vercel.app");
    assert_eq!(previews()[0]["provider"], "vercel");
    assert_eq!(previews()[0]["label"], "Preview");
    assert_eq!(app.pr_meta("i1")["previews"], app.pr_meta("i2")["previews"], "every linked issue shows it");
    app.deliver("issue_comment", &fixture("issue_comment_preview_bot")).await;
    let urls: Vec<String> = previews().iter().map(|p| format!("{}|{}", p["provider"].as_str().unwrap(), p["url"].as_str().unwrap())).collect();
    assert_eq!(urls, ["vercel|https://tangent-git-maya-tng-1-sync-bootstrap.vercel.app", "netlify|https://deploy-preview-7--tangent-docs.netlify.app"]);
    // A failed deployment and a person's bare link add nothing.
    let mut failed = fixture("deployment_status_success");
    failed["deployment_status"]["state"] = json!("failure");
    failed["deployment_status"]["environment_url"] = json!("https://other.vercel.app");
    app.deliver("deployment_status", &failed).await;
    let mut person = fixture("issue_comment_preview_bot");
    person["comment"]["user"] = json!({"login": "maya", "type": "User"});
    person["comment"]["body"] = json!("try https://mine.pages.dev");
    app.deliver("issue_comment", &person).await;
    assert_eq!(previews().len(), 2);
    // Later events for the PR keep the previews.
    app.deliver("pull_request", &fixture("pull_request_review_requested")).await;
    assert_eq!(previews().len(), 2);
}

/// GIT-24: Markdown links labelled "...Preview" count too (any host); previews nobody refreshed
/// for 30 days disappear.
#[tokio::test]
async fn git24_custom_preview_links_and_expiry() {
    let app = app();
    app.store.set_now(Some(1_796_000_000_000)); // 2026-11-30
    let mut p = fixture("pull_request_opened");
    p["pull_request"]["body"] = json!("Fixes TNG-2.\n\n[Storybook Preview](https://storybook.example.com/pr-7) · [Design doc](https://docs.example.com/x)");
    app.deliver("pull_request", &p).await;
    let previews = || app.pr_meta("i2")["previews"].as_array().cloned().unwrap_or_default();
    assert_eq!(previews().len(), 1);
    assert_eq!((previews()[0]["label"].as_str(), previews()[0]["provider"].as_str()), (Some("Storybook Preview"), Some("custom")));
    let mut comment = fixture("issue_comment_preview_bot");
    comment["comment"]["user"] = json!({"login": "maya", "type": "User"});
    comment["comment"]["body"] = json!("Also the [Docs Preview](https://docs-pr-7.example.dev)");
    app.deliver("issue_comment", &comment).await;
    assert_eq!(previews().len(), 2, "several previews");
    // 31 days later, a deployment refreshes only the Vercel one: the two idle ones expire.
    app.store.set_now(Some(1_796_000_000_000 + 31 * 86_400_000));
    app.deliver("deployment_status", &fixture("deployment_status_success")).await;
    let urls: Vec<String> = previews().iter().map(|p| p["url"].as_str().unwrap().to_string()).collect();
    assert_eq!(urls, ["https://tangent-git-maya-tng-1-sync-bootstrap.vercel.app"]);
}

/// GIT-26: approved PRs move to the ready-to-merge status only once checks pass, and only when
/// the review-requested rule is set.
#[tokio::test]
async fn git26_ready_for_merge_waits_for_checks() {
    let app = app();
    app.store.mutate(&app.admin, None, &[m("workflow_states", "ready", "create", json!({"team_id": app.team, "name": "Ready to merge", "type": "started", "color": "#2F9E6E", "position": 4.5}))]).unwrap();
    app.rules(json!({"review_requested": app.state("In Review"), "ready_to_merge": "ready"}));
    app.deliver("pull_request", &fixture("pull_request_review_requested")).await;
    let mut pending = fixture("check_suite_completed");
    pending["action"] = json!("requested");
    pending["check_suite"]["status"] = json!("queued");
    pending["check_suite"]["conclusion"] = json!(null);
    app.deliver("check_suite", &pending).await;
    assert_eq!(app.pr_meta("i2")["checks"], "pending");
    app.deliver("pull_request_review", &fixture("pull_request_review_approved")).await;
    assert_eq!(app.pr_meta("i2")["state"], "approved");
    assert_eq!(app.state_name("i2"), "In Review", "checks still running");
    app.deliver("check_suite", &fixture("check_suite_completed")).await;
    assert_eq!(app.pr_meta("i2")["checks"], "success");
    let ready = app.issue("i2")["state_id"].as_str().unwrap().to_string();
    assert_eq!(ready, "ready", "approved and checks pass");
    // Failing checks hold it back in review.
    let mut failed = fixture("check_suite_completed");
    failed["check_suite"]["conclusion"] = json!("failure");
    app.deliver("check_suite", &failed).await;
    assert_eq!(app.state_name("i2"), "In Review");
    // Without the review-requested rule nothing moves to ready.
    app.rules(json!({"ready_to_merge": "ready"}));
    app.store.mutate(&app.admin, None, &[m("issues", "i2", "update", json!({"state_id": app.state("In Progress")}))]).unwrap();
    app.deliver("check_suite", &fixture("check_suite_completed")).await;
    assert_eq!(app.state_name("i2"), "In Progress");
}

/// GIT-28: a closed PR carrying the merge-queue label counts as merged.
#[tokio::test]
async fn git28_merge_queue_label_counts_as_merged() {
    let app = app();
    let mut p = fixture("pull_request_opened");
    p["action"] = json!("closed");
    p["pull_request"]["state"] = json!("closed");
    p["pull_request"]["closed_at"] = json!("2026-12-01T12:00:00Z");
    p["pull_request"]["updated_at"] = json!("2026-12-01T12:00:00Z");
    app.deliver("pull_request", &p).await;
    assert_eq!(app.pr_meta("i2")["state"], "closed");
    assert_eq!(app.state_name("i2"), "Todo", "closed without merging");
    p["pull_request"]["labels"] = json!([{"name": "tangent-merged"}]);
    p["pull_request"]["updated_at"] = json!("2026-12-01T12:01:00Z");
    app.deliver("pull_request", &p).await;
    let meta = app.pr_meta("i2");
    assert_eq!((meta["state"].as_str(), meta["merged_by_queue"].as_bool()), (Some("merged"), Some(true)));
    assert_eq!(app.state_name("i2"), "Done");
    // The label is a workspace setting.
    let s = app.settings(json!({"merge_label": "queue:merged"})).await;
    assert_eq!(s["merge_label"], "queue:merged");
    let mut q = pr("opened", 20, "Queue me", "Fixes TNG-3", "x", "main", "2026-12-01T09:00:00Z");
    q["action"] = json!("closed");
    q["pull_request"]["state"] = json!("closed");
    q["pull_request"]["labels"] = json!([{"name": "queue:merged"}]);
    app.deliver("pull_request", &q).await;
    assert_eq!(app.state_name("i3"), "Done");
    // A queue merge is a merge for automations too.
    app.settings(json!({"automation_repos": ["*"]})).await;
    let mut r = pr("opened", 25, "Queue me too", "Fixes TNG-4", "y", "main", "2026-12-01T09:00:00Z");
    r["action"] = json!("closed");
    r["pull_request"]["state"] = json!("closed");
    r["pull_request"]["labels"] = json!([{"name": "queue:merged"}]);
    app.deliver("pull_request", &r).await;
    let (_, body) = app.http("GET", "/api/codehost/events", None, None).await;
    assert_eq!(body["events"][0]["event"], "pull_request.merged");
}

/// GIT-29: per-target-branch overrides, regex allowed, including "no action".
#[tokio::test]
async fn git29_target_branch_rules() {
    let app = app();
    app.rules(json!({
        "open": app.state("In Progress"),
        "branches": [
            {"pattern": "staging", "states": {"merged": app.state("In Review")}},
            {"pattern": "release/.*", "states": {"open": null}}
        ]
    }));
    let mut s = pr("opened", 21, "Stage it", "Fixes TNG-1", "maya/x", "staging", "2026-12-01T09:00:00Z");
    app.deliver("pull_request", &s).await;
    assert_eq!(app.state_name("i1"), "In Progress", "no override for open: the team rule");
    merge(&mut s, "2026-12-01T12:00:00Z");
    app.deliver("pull_request", &s).await;
    assert_eq!(app.state_name("i1"), "In Review", "merged into staging goes to QA, not Done");
    app.deliver("pull_request", &pr("opened", 22, "Release fix", "Fixes TNG-2", "maya/y", "release/1.4", "2026-12-01T09:00:00Z")).await;
    assert_eq!(app.state_name("i2"), "Todo", "no action for release branches");
    app.deliver("pull_request", &pr("opened", 23, "Main fix", "Fixes TNG-3", "maya/z", "main", "2026-12-01T09:00:00Z")).await;
    assert_eq!(app.state_name("i3"), "In Progress");
    let mut main = pr("opened", 24, "Merge to main", "Fixes TNG-4", "maya/w", "main", "2026-12-01T09:00:00Z");
    merge(&mut main, "2026-12-01T12:00:00Z");
    app.deliver("pull_request", &main).await;
    assert_eq!(app.state_name("i4"), "Done");
    // Rules are checked: valid regex, known stages, this team's states.
    let (other, other_states) = seed::create_team(&app.store, &app.admin, "APP", "Apps", "#111").unwrap();
    let _ = other;
    for (rules, msg) in [
        (json!({"branches": [{"pattern": "(", "states": {}}]}), "not a valid regular expression"),
        (json!({"branches": [{"pattern": "x", "states": {"shipped": null}}]}), "stages must be among"),
        (json!({"branches": [{"pattern": "x", "states": {"open": other_states[0].1}}]}), "workflow state of this team"),
        (json!({"branches": [{"states": {}}]}), "needs a pattern"),
        (json!({"branches": "x"}), "must be a list"),
    ] {
        let e = app.store.mutate(&app.admin, None, &[m("teams", &app.team, "update", json!({"github_pr_states": rules}))]).unwrap_err();
        assert!(e.message.contains(msg), "{} should mention {msg}", e.message);
    }
}

/// GIT-32: PR activity in repositories an admin allows is kept for automations, label changes
/// included (the automation engine itself is not built yet).
#[tokio::test]
async fn git32_pr_events_are_recorded_for_allowed_repos() {
    let app = app();
    app.deliver("pull_request", &fixture("pull_request_opened")).await;
    let (s, body) = app.http("GET", "/api/codehost/events", None, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body["events"], json!([]), "no repository allowed yet");
    app.settings(json!({"automation_repos": ["tangent-dev/tangent"]})).await;
    let mut labeled = fixture("pull_request_review_requested");
    labeled["action"] = json!("labeled");
    labeled["label"] = json!({"name": "needs-qa"});
    labeled["pull_request"]["labels"] = json!([{"name": "needs-qa"}]);
    app.deliver("pull_request", &labeled).await;
    app.deliver("pull_request_review", &fixture("pull_request_review_approved")).await;
    app.deliver("pull_request", &fixture("pull_request_merged")).await;
    let mut elsewhere = fixture("pull_request_opened");
    elsewhere["repository"]["full_name"] = json!("tangent-dev/website");
    elsewhere["pull_request"]["html_url"] = json!("https://github.com/tangent-dev/website/pull/7");
    app.deliver("pull_request", &elsewhere).await;
    let (_, body) = app.http("GET", "/api/codehost/events", None, None).await;
    let events: Vec<String> = body["events"].as_array().unwrap().iter().map(|e| e["event"].as_str().unwrap().to_string()).collect();
    assert_eq!(events, ["pull_request.labeled", "pull_request.labeled.label", "review.approved", "pull_request.merged"]);
    let label = body["events"].as_array().unwrap().iter().find(|e| e["event"] == "pull_request.labeled.label").unwrap();
    assert_eq!(label["data"]["label"], "needs-qa");
    let merged = body["events"].as_array().unwrap().iter().find(|e| e["event"] == "pull_request.merged").unwrap();
    assert_eq!(merged["issue_ids"].as_array().unwrap().len(), 2);
    let after = body["events"][1]["id"].as_i64().unwrap();
    let (_, body) = app.http("GET", &format!("/api/codehost/events?after={after}"), None, None).await;
    assert_eq!(body["events"].as_array().unwrap().len(), 2);
    let member = app.store.create_user("Mo Member", Some("mo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&app.store, &member, "member").unwrap();
    let tok = app.store.create_token(&member, "t").unwrap();
    assert_eq!(app.http("GET", "/api/codehost/events", None, Some(&tok)).await.0, StatusCode::FORBIDDEN);
}

fn suite(id: i64, app: &str, sha: &str, status: &str, conclusion: Option<&str>) -> Value {
    let mut p = fixture("check_suite_completed");
    p["check_suite"]["id"] = json!(id);
    p["check_suite"]["app"] = json!({"slug": app});
    p["check_suite"]["head_sha"] = json!(sha);
    p["check_suite"]["status"] = json!(status);
    p["check_suite"]["conclusion"] = json!(conclusion);
    p["check_suite"]["pull_requests"][0]["head"]["sha"] = json!(sha);
    p
}

/// A `check_run` event as an app with Checks read receives it (`created` while queued or in
/// progress, `completed` at the end).
fn run(suite_id: i64, app: &str, name: &str, sha: &str, status: &str, conclusion: Option<&str>) -> Value {
    let s = suite(suite_id, app, sha, "in_progress", None);
    json!({
        "action": if status == "completed" { "completed" } else { "created" },
        "check_run": {
            "id": suite_id * 10 + name.len() as i64,
            "name": name,
            "head_sha": sha,
            "status": status,
            "conclusion": conclusion,
            "app": {"slug": app},
            "check_suite": s["check_suite"],
            "pull_requests": s["check_suite"]["pull_requests"],
        },
        "repository": s["repository"],
        "installation": s["installation"],
    })
}

/// GIT-26 with several suites: each suite and run counts (any failure fails, anything running
/// is pending, success only when all pass), and a new push starts the checks over.
#[tokio::test]
async fn git26_checks_track_every_suite_of_the_current_head() {
    let app = app();
    app.deliver("pull_request", &fixture("pull_request_review_requested")).await;
    let checks = || app.pr_meta("i2")["checks"].clone();
    // Two suites: CI and a linter. A run starting makes the PR pending.
    app.deliver("check_run", &run(1, "github-actions", "test", "a1b2c3d", "in_progress", None)).await;
    assert_eq!(checks(), "pending");
    app.deliver("check_run", &run(2, "lint-bot", "lint", "a1b2c3d", "queued", None)).await;
    app.deliver("check_suite", &suite(1, "github-actions", "a1b2c3d", "completed", Some("success"))).await;
    assert_eq!(checks(), "pending", "the linter is still running");
    app.deliver("check_suite", &suite(2, "lint-bot", "a1b2c3d", "completed", Some("failure"))).await;
    assert_eq!(checks(), "failure", "one failing suite fails the PR");
    // The last suite to report is not the answer: CI reporting success again keeps the failure.
    app.deliver("check_suite", &suite(1, "github-actions", "a1b2c3d", "completed", Some("success"))).await;
    assert_eq!(checks(), "failure");
    // The linter re-runs: pending, then everything passes.
    app.deliver("check_run", &run(2, "lint-bot", "lint", "a1b2c3d", "in_progress", None)).await;
    assert_eq!(checks(), "pending");
    app.deliver("check_run", &run(2, "lint-bot", "lint", "a1b2c3d", "completed", Some("success"))).await;
    app.deliver("check_suite", &suite(2, "lint-bot", "a1b2c3d", "completed", Some("success"))).await;
    assert_eq!(checks(), "success");

    // A new push (synchronize): the old checks and mergeability no longer apply.
    let mut sync = fixture("pull_request_review_requested");
    sync["action"] = json!("synchronize");
    sync["pull_request"]["head"]["sha"] = json!("e5f6a7b");
    sync["pull_request"]["mergeable_state"] = json!("unknown");
    sync["pull_request"]["updated_at"] = json!("2026-12-01T11:00:00Z");
    app.deliver("pull_request", &sync).await;
    let meta = app.pr_meta("i2");
    assert!(meta["checks"].is_null(), "{meta}");
    assert!(meta["mergeable_state"].is_null());
    assert_eq!(meta["head_sha"], "e5f6a7b");
    // A late result for the old commit is ignored; the new commit's run is pending.
    app.deliver("check_suite", &suite(2, "lint-bot", "a1b2c3d", "completed", Some("success"))).await;
    assert!(app.pr_meta("i2")["checks"].is_null());
    app.deliver("check_run", &run(3, "github-actions", "test", "e5f6a7b", "queued", None)).await;
    assert_eq!(checks(), "pending");
}

fn deployment(env: &str, url: &str, sha: &str, at: &str) -> Value {
    let mut d = fixture("deployment_status_success");
    d["deployment_status"]["environment"] = json!(env);
    d["deployment"]["environment"] = json!(env);
    d["deployment_status"]["environment_url"] = json!(url);
    d["deployment_status"]["created_at"] = json!(at);
    d["deployment"]["sha"] = json!(sha);
    d
}

/// GIT-23: only non-production environments are previews, and a merged PR's head commit
/// deploying after the merge is the code shipping, not a preview.
#[tokio::test]
async fn git23_production_and_post_merge_deployments_are_not_previews() {
    let app = app();
    app.deliver("pull_request", &fixture("pull_request_opened")).await;
    let urls = || app.pr_meta("i2")["previews"].as_array().cloned().unwrap_or_default().iter().map(|p| p["url"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    for env in ["Production", "production", "prod", "Live", "prod-eu"] {
        app.deliver("deployment_status", &deployment(env, &format!("https://{}.example.com", env.to_lowercase()), "a1b2c3d", "2026-12-01T09:30:00Z")).await;
    }
    let mut flagged = deployment("us-east", "https://us-east.example.com", "a1b2c3d", "2026-12-01T09:30:00Z");
    flagged["deployment"]["production_environment"] = json!(true);
    app.deliver("deployment_status", &flagged).await;
    assert!(urls().is_empty(), "production deployments are not previews: {:?}", urls());
    app.deliver("deployment_status", &deployment("Staging", "https://staging.example.com", "a1b2c3d", "2026-12-01T09:31:00Z")).await;
    app.deliver("deployment_status", &deployment("Production – preview", "https://pr-7.example.com", "a1b2c3d", "2026-12-01T09:32:00Z")).await;
    app.deliver("deployment_status", &deployment("pr-7", "https://pr-7-review.example.com", "a1b2c3d", "2026-12-01T09:33:00Z")).await;
    assert_eq!(urls(), ["https://staging.example.com", "https://pr-7.example.com", "https://pr-7-review.example.com"]);

    // Merged at 12:00: a deployment of the head commit after that is ignored.
    let mut merged = fixture("pull_request_opened");
    merge(&mut merged, "2026-12-01T12:00:00Z");
    app.deliver("pull_request", &merged).await;
    app.deliver("deployment_status", &deployment("Preview", "https://after-merge.vercel.app", "a1b2c3d", "2026-12-01T12:05:00Z")).await;
    assert_eq!(urls().len(), 3, "{:?}", urls());
}

/// GIT-19: a merged PR that names only an issue to skip files nothing, and deliveries racing
/// each other file one issue, not two.
#[tokio::test]
async fn git19_auto_create_respects_skip_and_files_once_under_races() {
    let app = app();
    app.settings(json!({"auto_create_team_id": app.team})).await;
    let count = || app.store.bootstrap().unwrap()["entities"]["issues"].as_array().unwrap().len();
    let mut p = pr("opened", 30, "Rename the cache flag", "skip TNG-3", "maya/cache", "main", "2026-12-01T09:00:00Z");
    merge(&mut p, "2026-12-01T12:00:00Z");
    app.deliver("pull_request", &p).await;
    assert_eq!(count(), 4, "the author said which issue to skip; nothing is filed");

    // Eight deliveries of one merged PR at once, through the host-independent entry point.
    let store = app.store.clone();
    let handles: Vec<_> = (0..8)
        .map(|n| {
            let store = store.clone();
            std::thread::spawn(move || {
                let pr = tangent_server::codehost::PullRequest {
                    provider: "github".into(),
                    actor: GITHUB_USER_ID.into(),
                    author_id: None,
                    url: "https://github.com/tangent-dev/tangent/pull/31".into(),
                    repo: "tangent-dev/tangent".into(),
                    number: 31,
                    title: "Bump the CI image".into(),
                    body: String::new(),
                    branch: "ci/image".into(),
                    base: "main".into(),
                    author: None,
                    updated_at: format!("2026-12-01T12:00:0{n}Z"),
                    event: "pull_request.merged".into(),
                    semantic: None,
                };
                let build = |_: Option<&serde_json::Map<String, Value>>| {
                    let mut m = serde_json::Map::new();
                    for (k, v) in [("provider", json!("github")), ("repo", json!("tangent-dev/tangent")), ("number", json!(31)), ("state", json!("merged"))] {
                        m.insert(k.into(), v);
                    }
                    m
                };
                tangent_server::codehost::apply_pull_request(&store, &pr, &build).unwrap();
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let issues = app.store.bootstrap().unwrap()["entities"]["issues"].as_array().unwrap().clone();
    assert_eq!(issues.iter().filter(|i| i["title"] == "Bump the CI image").count(), 1, "one issue for one pull request");
}

/// GIT-32: automation events are kept for 90 days; the tick prunes older ones.
#[tokio::test]
async fn git32_old_automation_events_are_pruned() {
    let app = app();
    app.settings(json!({"automation_repos": ["*"]})).await;
    let day = 86_400_000_i64;
    let t0 = 1_796_000_000_000_i64; // 2026-11-30
    app.store.set_now(Some(t0));
    app.deliver("pull_request", &pr("opened", 40, "Old work", "Fixes TNG-1", "a", "main", "2026-11-30T09:00:00Z")).await;
    app.store.set_now(Some(t0 + 60 * day));
    app.deliver("pull_request", &pr("opened", 41, "Newer work", "Fixes TNG-2", "b", "main", "2027-01-29T09:00:00Z")).await;
    let numbers = || app.store.with_conn(|c| tangent_server::codehost::events(c, 0, 100)).unwrap().iter().map(|e| e["number"].as_i64().unwrap()).collect::<Vec<_>>();
    app.store.tick().unwrap();
    assert_eq!(numbers(), [40, 41], "both are younger than 90 days");
    app.store.set_now(Some(t0 + (tangent_server::codehost::EVENT_RETENTION_DAYS + 1) * day));
    app.store.tick().unwrap();
    assert_eq!(numbers(), [41], "the 91-day-old event is gone");
}
