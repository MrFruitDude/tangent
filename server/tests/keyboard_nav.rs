//! Favorites of built-in team pages (NAV-02), favorite folders (NAV-03) and the workspace's
//! default home and welcome message for new members (NAV-14).

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::{Mutation, Op};
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
    store.mutate(actor, None, &[m(entity, id, kind, data)]).map_err(|e| e.message)
}

fn favorites(store: &Store, user: &str) -> Vec<Value> {
    store.bootstrap_for(user).unwrap()["entities"]["favorites"].as_array().unwrap().clone()
}

fn fav(store: &Store, user: &str, id: &str) -> Value {
    favorites(store, user).into_iter().find(|f| f["id"] == id).unwrap_or(Value::Null)
}

#[test]
fn team_pages_can_be_favorites_and_go_with_their_team() {
    let store = Store::open_memory().unwrap();
    let alice = store.create_user("Alice", None, "#000").unwrap();
    let (team, _) = seed::create_team(&store, &alice, "ENG", "Engineering", "#123").unwrap();
    for (i, page) in ["active", "backlog", "all", "board", "cycle-current", "cycle-upcoming"].iter().enumerate() {
        one(&store, &alice, "favorites", &format!("p{i}"), "create", json!({"kind": "page", "target_id": format!("team:{team}:{page}")})).unwrap();
    }
    for page in ["inbox", "mine", "projects", "views"] {
        one(&store, &alice, "favorites", &format!("w-{page}"), "create", json!({"kind": "page", "target_id": page})).unwrap();
    }
    for (target, msg) in [
        (format!("team:{team}:sideways"), "team page"),
        ("team:missing:active".to_string(), "does not exist"),
        ("nowhere".to_string(), "page"),
    ] {
        let err = one(&store, &alice, "favorites", "bad", "create", json!({"kind": "page", "target_id": target})).unwrap_err();
        assert!(err.contains(msg), "{err} should mention {msg}");
    }

    // A team with no issues can be deleted outright: its page favorites go with it.
    let (ops_team, _) = seed::create_team(&store, &alice, "OPS", "Operations", "#456").unwrap();
    one(&store, &alice, "favorites", "ops-active", "create", json!({"kind": "page", "target_id": format!("team:{ops_team}:active")})).unwrap();
    one(&store, &alice, "teams", &ops_team, "delete", json!({})).unwrap();
    assert!(fav(&store, &alice, "ops-active").is_null(), "the page favorite of a deleted team is gone");
    assert!(!fav(&store, &alice, "p0").is_null(), "other teams' page favorites stay");
}

#[test]
fn favorites_file_into_folders_that_belong_to_their_owner() {
    let store = Store::open_memory().unwrap();
    let alice = store.create_user("Alice", None, "#000").unwrap();
    let bob = store.create_user("Bob", None, "#111").unwrap();
    let (team, _) = seed::create_team(&store, &alice, "ENG", "Engineering", "#123").unwrap();
    one(&store, &alice, "issues", "i1", "create", json!({"team_id": team, "title": "One"})).unwrap();
    one(&store, &alice, "favorites", "f-issue", "create", json!({"kind": "issue", "target_id": "i1"})).unwrap();
    one(&store, &alice, "favorites", "f-team", "create", json!({"kind": "team", "target_id": team})).unwrap();

    // A folder is a favorite of kind "folder" with a name; its target is its own id.
    let err = one(&store, &alice, "favorites", "folder1", "create", json!({"kind": "folder", "target_id": "folder1"})).unwrap_err();
    assert!(err.contains("name"), "{err}");
    let err = one(&store, &alice, "favorites", "folder1", "create", json!({"kind": "folder", "target_id": "elsewhere", "name": "Sprint"})).unwrap_err();
    assert!(err.contains("own id"), "{err}");
    one(&store, &alice, "favorites", "folder1", "create", json!({"kind": "folder", "target_id": "folder1", "name": "Sprint"})).unwrap();
    one(&store, &bob, "favorites", "bob-folder", "create", json!({"kind": "folder", "target_id": "bob-folder", "name": "Bob's"})).unwrap();
    assert!(one(&store, &alice, "favorites", "folder1", "update", json!({"name": "  "})).unwrap_err().contains("name"));
    one(&store, &alice, "favorites", "folder1", "update", json!({"name": "This sprint"})).unwrap();
    assert_eq!(fav(&store, &alice, "folder1")["name"], "This sprint");

    // Drag in: folder_id points at one of my own folders, never a non-folder or someone else's.
    for (target, msg) in [("f-team", "not a folder"), ("bob-folder", "not a folder"), ("nope", "not a folder")] {
        let err = one(&store, &alice, "favorites", "f-issue", "update", json!({"folder_id": target})).unwrap_err();
        assert!(err.contains(msg), "{err} should mention {msg}");
    }
    one(&store, &alice, "favorites", "f-issue", "update", json!({"folder_id": "folder1", "sort_order": 1.0})).unwrap();
    assert_eq!(fav(&store, &alice, "f-issue")["folder_id"], "folder1");
    // Folders do not nest.
    one(&store, &alice, "favorites", "folder2", "create", json!({"kind": "folder", "target_id": "folder2", "name": "Later"})).unwrap();
    assert!(one(&store, &alice, "favorites", "folder2", "update", json!({"folder_id": "folder1"})).unwrap_err().contains("folders cannot"));
    // Created straight into a folder works too.
    one(&store, &alice, "favorites", "f-page", "create", json!({"kind": "page", "target_id": "inbox", "folder_id": "folder1"})).unwrap();
    // Drag out.
    one(&store, &alice, "favorites", "f-page", "update", json!({"folder_id": null})).unwrap();
    assert!(fav(&store, &alice, "f-page")["folder_id"].is_null());

    // Deleting a folder keeps what was in it, back at the top level.
    let ops = one(&store, &alice, "favorites", "folder1", "delete", json!({})).unwrap();
    assert!(ops.iter().any(|o| o.id == "f-issue" && o.kind == "upsert"), "the unfiled favorite is an op: {ops:?}");
    assert!(fav(&store, &alice, "folder1").is_null());
    assert!(fav(&store, &alice, "f-issue")["folder_id"].is_null(), "the issue favorite stays, unfiled");
}

struct W {
    store: Arc<Store>,
    router: Router,
    tok: std::collections::HashMap<String, String>,
}

impl W {
    fn new() -> (W, String, String, String) {
        let store = Store::open_memory().unwrap();
        store.set_now(Some(1_800_000_000_000));
        let user = |name: &str, email: &str, role: &str| {
            let id = store.create_user(name, Some(email), "#111").unwrap();
            auth::set_role(&store, &id, role).unwrap();
            id
        };
        let owner = user("Olga Owner", "olga@example.com", "owner");
        let mia = user("Mia Member", "mia@example.com", "member");
        let (team, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
        let mut tok = std::collections::HashMap::new();
        for u in [&owner, &mia] {
            tok.insert(u.clone(), store.create_token(u, "native").unwrap());
        }
        let store = Arc::new(store);
        let (mailer, _) = Mailer::capture();
        let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
        (W { store, router, tok }, owner, mia, team)
    }

    fn add(&mut self, name: &str, email: &str) -> String {
        let id = self.store.create_user(name, Some(email), "#222").unwrap();
        auth::set_role(&self.store, &id, "member").unwrap();
        self.tok.insert(id.clone(), self.store.create_token(&id, "native").unwrap());
        id
    }

    async fn http(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.tok[user]))
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
}

#[tokio::test]
async fn admins_set_the_home_and_welcome_new_members_see_once() {
    let (mut w, owner, mia, team) = W::new();
    // Nothing set: no default home and nothing to show.
    let (s, body) = w.http(&mia, "GET", "/api/workspace/home", None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body["default_home"].is_null(), "{body}");
    assert_eq!(body["editable"], false);
    assert!(body["welcome"].is_null(), "{body}");

    // Only admins change it, and only to a place that exists.
    let (s, _) = w.http(&mia, "PUT", "/api/workspace/home", Some(json!({"default_home": "inbox"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    for bad in [json!({"default_home": "team:nope"}), json!({"default_home": "somewhere"}), json!({"welcome_message": "x".repeat(2001)})] {
        let (s, body) = w.http(&owner, "PUT", "/api/workspace/home", Some(bad.clone())).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad} → {body}");
    }
    let (s, body) = w.http(&owner, "PUT", "/api/workspace/home", Some(json!({"default_home": format!("team:{team}"), "welcome_message": "Welcome aboard! Start in **Tangent**."}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["default_home"], format!("team:{team}"));
    assert_eq!(body["editable"], true);

    // People who were here before it was set are not new members: no welcome for them.
    let (_, body) = w.http(&mia, "GET", "/api/workspace/home", None).await;
    assert_eq!(body["default_home"], format!("team:{team}"));
    assert!(body["welcome"].is_null(), "an existing member sees no welcome: {body}");

    // Someone who joins afterwards lands on the default home with the welcome, once.
    w.store.set_now(Some(1_800_000_100_000));
    let nina = w.add("Nina New", "nina@example.com");
    let (_, body) = w.http(&nina, "GET", "/api/workspace/home", None).await;
    assert_eq!(body["welcome"]["message"], "Welcome aboard! Start in **Tangent**.", "{body}");
    assert_eq!(body["welcome"]["home"], format!("team:{team}"));
    let (s, _) = w.http(&nina, "POST", "/api/workspace/home/seen", None).await;
    assert_eq!(s, StatusCode::OK);
    let (_, body) = w.http(&nina, "GET", "/api/workspace/home", None).await;
    assert!(body["welcome"].is_null(), "seen once: {body}");

    // Clearing the welcome message leaves the home; the change is in the audit log.
    let (s, body) = w.http(&owner, "PUT", "/api/workspace/home", Some(json!({"welcome_message": null}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body["welcome_message"].is_null());
    assert_eq!(body["default_home"], format!("team:{team}"));
    let (_, audit) = w.http(&owner, "GET", "/api/audit", None).await;
    assert!(audit.to_string().contains("workspace.home_changed"), "{audit}");
}

/// NAV-14: a project or view home must be open to every member (not in a private team, not
/// deleted, a view shared and visible to all).
#[tokio::test]
async fn the_default_home_must_be_open_to_every_member() {
    let (w, owner, _mia, team) = W::new();
    let (secret, _) = seed::create_team(&w.store, &owner, "SEC", "Secret", "#000").unwrap();
    one(&w.store, &owner, "teams", &secret, "update", json!({"private": true})).unwrap();
    one(&w.store, &owner, "projects", "open", "create", json!({"name": "Open", "team_ids": [team]})).unwrap();
    one(&w.store, &owner, "projects", "hidden", "create", json!({"name": "Hidden", "team_ids": [secret]})).unwrap();
    one(&w.store, &owner, "projects", "gone", "create", json!({"name": "Gone", "team_ids": [team]})).unwrap();
    one(&w.store, &owner, "projects", "gone", "update", json!({"deleted_at": "now"})).unwrap();
    one(&w.store, &owner, "views", "v-open", "create", json!({"name": "Open view", "team_id": team, "shared": true})).unwrap();
    one(&w.store, &owner, "views", "v-hidden", "create", json!({"name": "Secret view", "team_id": secret, "shared": true})).unwrap();
    one(&w.store, &owner, "views", "v-mine", "create", json!({"name": "Mine", "team_id": team})).unwrap();
    for bad in ["project:hidden", "project:gone", "view:v-hidden", "view:v-mine", &format!("team:{secret}")] {
        let (s, body) = w.http(&owner, "PUT", "/api/workspace/home", Some(json!({"default_home": bad}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad} → {body}");
    }
    for good in ["project:open", "view:v-open"] {
        let (s, body) = w.http(&owner, "PUT", "/api/workspace/home", Some(json!({"default_home": good}))).await;
        assert_eq!(s, StatusCode::OK, "{good} → {body}");
    }
}

/// NAV-14: a welcome message cleared and later set again is a new welcome: people who joined in
/// between, or who saw the old one, are not new members of it; people who join after are.
#[tokio::test]
async fn a_welcome_set_again_after_clearing_starts_a_new_welcome() {
    let (mut w, owner, _mia, _team) = W::new();
    let (s, _) = w.http(&owner, "PUT", "/api/workspace/home", Some(json!({"welcome_message": "Hello"}))).await;
    assert_eq!(s, StatusCode::OK);
    w.store.set_now(Some(1_800_000_100_000));
    let (s, _) = w.http(&owner, "PUT", "/api/workspace/home", Some(json!({"welcome_message": null}))).await;
    assert_eq!(s, StatusCode::OK);
    w.store.set_now(Some(1_800_000_200_000));
    let between = w.add("Bea Between", "bea@example.com");
    w.store.set_now(Some(1_800_000_300_000));
    let (s, _) = w.http(&owner, "PUT", "/api/workspace/home", Some(json!({"welcome_message": "Hello again"}))).await;
    assert_eq!(s, StatusCode::OK);
    let (_, body) = w.http(&between, "GET", "/api/workspace/home", None).await;
    assert!(body["welcome"].is_null(), "joined before the new welcome: {body}");
    w.store.set_now(Some(1_800_000_400_000));
    let later = w.add("Leo Later", "leo@example.com");
    let (_, body) = w.http(&later, "GET", "/api/workspace/home", None).await;
    assert_eq!(body["welcome"]["message"], "Hello again", "{body}");
}

/// Deleting a team removes its page favorites by exact prefix: an id holding `%` or `_` does
/// not take another team's page favorites with it.
#[test]
fn deleting_a_team_with_a_wildcard_in_its_id_keeps_other_teams_page_favorites() {
    let store = Store::open_memory().unwrap();
    let alice = store.create_user("Alice", None, "#000").unwrap();
    one(&store, &alice, "teams", "a%", "create", json!({"key": "PCT", "name": "Percent"})).unwrap();
    one(&store, &alice, "teams", "a_", "create", json!({"key": "UND", "name": "Underscore"})).unwrap();
    one(&store, &alice, "teams", "abc", "create", json!({"key": "ABC", "name": "Letters"})).unwrap();
    one(&store, &alice, "favorites", "abc-active", "create", json!({"kind": "page", "target_id": "team:abc:active"})).unwrap();
    one(&store, &alice, "favorites", "pct-active", "create", json!({"kind": "page", "target_id": "team:a%:active"})).unwrap();
    one(&store, &alice, "teams", "a%", "delete", json!({})).unwrap();
    one(&store, &alice, "teams", "a_", "delete", json!({})).unwrap();
    assert!(fav(&store, &alice, "pct-active").is_null(), "the deleted team's own page favorite goes");
    assert!(!fav(&store, &alice, "abc-active").is_null(), "another team's page favorite stays");
}

/// NAV-01: documents, initiatives, dashboards, releases and pull requests can be favorites too,
/// but only ones the person sees; deleting the target drops the favorite.
#[test]
fn documents_initiatives_dashboards_releases_and_pull_requests_can_be_favorites() {
    let store = Store::open_memory().unwrap();
    let alice = store.create_user("Alice", Some("alice@example.com"), "#000").unwrap();
    auth::set_role(&store, &alice, "admin").unwrap();
    let bob = store.create_user("Bob", Some("bob@example.com"), "#111").unwrap();
    auth::set_role(&store, &bob, "member").unwrap();
    let (team, _) = seed::create_team(&store, &alice, "ENG", "Engineering", "#123").unwrap();
    one(&store, &alice, "team_members", "tm-bob", "create", json!({"team_id": team, "user_id": bob})).unwrap();

    // A workspace page and Alice's private page.
    one(&store, &alice, "documents", "doc-ws", "create", json!({"title": "Handbook", "workspace": true})).unwrap();
    one(&store, &alice, "documents", "doc-mine", "create", json!({"title": "Scratch"})).unwrap();
    // A shared dashboard and Alice's personal one.
    one(&store, &alice, "dashboards", "dash-team", "create", json!({"name": "Delivery", "team_id": team})).unwrap();
    one(&store, &alice, "dashboards", "dash-mine", "create", json!({"name": "Mine", "personal": true})).unwrap();
    // An initiative (initiatives are switched on first).
    store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    one(&store, &alice, "initiatives", "init-1", "create", json!({"name": "Grow"})).unwrap();
    // A release in a pipeline.
    one(&store, &alice, "release_pipelines", "pipe-1", "create", json!({"name": "Web", "type": "scheduled"})).unwrap();
    one(&store, &alice, "releases", "rel-1", "create", json!({"pipeline_id": "pipe-1", "name": "1.0"})).unwrap();
    // A pull request in Bob's review list (they come from the code host, so it is inserted).
    store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO pull_requests (id, user_id, pr_key, host, repo, number, title, state, created_at, updated_at) VALUES ('pr-1', ?1, 'github.com/acme/web#7', 'github.com', 'acme/web', 7, 'Fix login', 'open', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                [&bob],
            )
        })
        .unwrap();

    for (id, kind, target) in [
        ("f-doc", "document", "doc-ws"),
        ("f-init", "initiative", "init-1"),
        ("f-dash", "dashboard", "dash-team"),
        ("f-rel", "release", "rel-1"),
        ("f-pr", "pull_request", "pr-1"),
    ] {
        one(&store, &bob, "favorites", id, "create", json!({"kind": kind, "target_id": target})).unwrap_or_else(|e| panic!("{kind}: {e}"));
    }
    let kinds: Vec<String> = favorites(&store, &bob).iter().map(|f| f["kind"].as_str().unwrap().to_string()).collect();
    for k in ["document", "initiative", "dashboard", "release", "pull_request"] {
        assert!(kinds.contains(&k.to_string()), "{k} in {kinds:?}");
    }

    // What Bob cannot see, he cannot favorite.
    let e = one(&store, &bob, "favorites", "f-x1", "create", json!({"kind": "document", "target_id": "doc-mine"})).unwrap_err();
    assert!(e.contains("does not exist"), "{e}");
    let e = one(&store, &bob, "favorites", "f-x2", "create", json!({"kind": "dashboard", "target_id": "dash-mine"})).unwrap_err();
    assert!(e.contains("does not exist"), "{e}");
    let e = one(&store, &alice, "favorites", "f-x3", "create", json!({"kind": "pull_request", "target_id": "pr-1"})).unwrap_err();
    assert!(e.contains("does not exist"), "another person's pull request: {e}");
    let e = one(&store, &bob, "favorites", "f-x4", "create", json!({"kind": "document", "target_id": "nope"})).unwrap_err();
    assert!(e.contains("does not exist"), "{e}");

    // Deleting the target drops the favorite.
    one(&store, &alice, "documents", "doc-ws", "delete", json!({})).unwrap();
    assert!(fav(&store, &bob, "f-doc").is_null(), "a deleted page's favorite goes");
    one(&store, &alice, "dashboards", "dash-team", "delete", json!({})).unwrap();
    assert!(fav(&store, &bob, "f-dash").is_null(), "a deleted dashboard's favorite goes");
    one(&store, &alice, "initiatives", "init-1", "update", json!({"deleted_at":"now"})).unwrap();
    one(&store, &alice, "initiatives", "init-1", "delete", json!({})).unwrap();
    assert!(fav(&store, &bob, "f-init").is_null(), "a deleted initiative's favorite goes");
    assert!(!fav(&store, &bob, "f-rel").is_null(), "the release favorite stays");
}

/// Wave 28 fix: when Reviews drops a person's pull request row (the pull request is gone from
/// GitHub's records, or they no longer qualify), their favorite of it goes too.
#[test]
fn a_pruned_pull_request_takes_its_favorite_along() {
    let store = Store::open_memory().unwrap();
    let alice = store.create_user("Alice", Some("alice@example.com"), "#000").unwrap();
    auth::set_role(&store, &alice, "admin").unwrap();
    let bob = store.create_user("Bob", Some("bob@example.com"), "#111").unwrap();
    auth::set_role(&store, &bob, "member").unwrap();
    // A row for a pull request GitHub no longer reports: the next projection prunes it.
    store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO pull_requests (id, user_id, pr_key, host, repo, number, title, state, created_at, updated_at) VALUES ('pr-1', ?1, 'github.com/acme/web#7', 'github.com', 'acme/web', 7, 'Fix login', 'open', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                [&bob],
            )
        })
        .unwrap();
    one(&store, &bob, "favorites", "f-pr", "create", json!({"kind": "pull_request", "target_id": "pr-1"})).unwrap();
    // Changing a review setting that decides who sees what projects every pull request again.
    one(&store, &bob, "review_settings", "rs-bob", "create", json!({"enabled": false, "team_requests": true})).unwrap();
    one(&store, &bob, "review_settings", "rs-bob", "update", json!({"team_requests": false})).unwrap();
    let rows: i64 = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM pull_requests WHERE id = 'pr-1'", [], |r| r.get(0))).unwrap();
    assert_eq!(rows, 0, "the pull request row was pruned");
    assert!(fav(&store, &bob, "f-pr").is_null(), "its favorite goes with it");
}
