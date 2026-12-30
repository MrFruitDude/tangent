//! Initiatives (INIT-01..23), their projects and updates, and discussion threads on projects and
//! initiatives (PROJ-60). See `server/src/initiatives.rs`.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::{Mutation, Op};
use tangent_server::time::{DAY_MS, days_from_civil};
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const HOUR: i64 = 3_600_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Monday 2027-01-04 10:00 UTC.
fn t0() -> i64 {
    days_from_civil(2027, 1, 4) * DAY_MS + 10 * HOUR
}

/// Olga the owner, Adam an admin, Mia a member of TNG, Gus a guest of TNG, Pia a member of the
/// private team SEC.
struct W {
    store: Arc<Store>,
    router: Router,
    owner: String,
    adam: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
}

fn world() -> W {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(t0()));
    let user = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let owner = user("Olga Owner", "olga@example.com", "owner");
    let adam = user("Adam Admin", "adam@example.com", "admin");
    let mia = user("Mia Member", "mia@example.com", "member");
    let gus = user("Gus Guest", "gus@example.com", "guest");
    let pia = user("Pia Private", "pia@example.com", "member");
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, u) in [(&tng, &mia), (&tng, &gus), (&sec, &pia), (&tng, &adam)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": u}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &adam, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    W { store, router, owner, adam, mia, gus, pia, tng, sec, tok }
}

impl W {
    fn one(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map_err(|e| e.message)
    }

    fn rows(&self, viewer: Option<&str>, entity: &str) -> Vec<Value> {
        let b = match viewer {
            Some(v) => self.store.bootstrap_for(v).unwrap(),
            None => self.store.bootstrap().unwrap(),
        };
        b["entities"][entity].as_array().unwrap().clone()
    }

    fn row(&self, entity: &str, id: &str) -> Value {
        self.rows(None, entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
    }

    /// `user`'s notifications as (kind, initiative, initiative update, project, comment).
    fn inbox(&self, user: &str) -> Vec<(String, Value, Value, Value, Value)> {
        self.rows(Some(user), "notifications")
            .into_iter()
            .map(|n| (n["kind"].as_str().unwrap().to_string(), n["initiative_id"].clone(), n["initiative_update_id"].clone(), n["project_id"].clone(), n["comment_id"].clone()))
            .collect()
    }

    fn kinds(&self, user: &str) -> Vec<String> {
        let mut k: Vec<String> = self.inbox(user).into_iter().map(|n| n.0).collect();
        k.sort();
        k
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

    async fn enable(&self) {
        let (s, j) = self.http(&self.adam, "PUT", "/api/workspace/initiatives", Some(json!({"enabled": true}))).await;
        assert_eq!(s, StatusCode::OK, "{j}");
    }
}

// MARK: INIT-01 workspace switch, INIT-02 identifiers

#[tokio::test]
async fn initiatives_are_on_until_an_admin_turns_them_off() {
    let w = world();
    let (s, j) = w.http(&w.mia, "GET", "/api/workspace/initiatives", None).await;
    assert_eq!((s, j), (StatusCode::OK, json!({"enabled": true, "updates_by_anyone": false})));
    w.http(&w.adam, "PUT", "/api/workspace/initiatives", Some(json!({"enabled": false}))).await;
    let (s, j) = w.http(&w.mia, "GET", "/api/workspace/initiatives", None).await;
    assert_eq!((s, j), (StatusCode::OK, json!({"enabled": false, "updates_by_anyone": false})));
    let off = w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow"})).unwrap_err();
    assert!(off.contains("turned off"), "{off}");

    let (s, _) = w.http(&w.mia, "PUT", "/api/workspace/initiatives", Some(json!({"enabled": true}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "members cannot switch initiatives on");
    let (s, _) = w.http(&w.adam, "PUT", "/api/workspace/initiatives", Some(json!({"enabled": "yes"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    w.enable().await;
    let (_, j) = w.http(&w.mia, "GET", "/api/workspace/initiatives", None).await;
    assert_eq!(j, json!({"enabled": true, "updates_by_anyone": false}));
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow"})).unwrap();

    // Turning them off again keeps what exists but stops new ones.
    w.http(&w.adam, "PUT", "/api/workspace/initiatives", Some(json!({"enabled": false}))).await;
    assert!(w.one(&w.mia, "initiatives", "j", "create", json!({"name": "More"})).unwrap_err().contains("turned off"));
    assert_eq!(w.row("initiatives", "i")["name"], "Grow");
    // The switch is in the audit log.
    let n: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type = 'workspace.initiatives_changed'", [], |r| r.get(0))).unwrap();
    assert_eq!(n, 3);
}

#[tokio::test]
async fn each_initiative_gets_the_next_i_number_and_numbers_are_never_reused() {
    let w = world();
    w.enable().await;
    for id in ["a", "b", "c"] {
        w.one(&w.mia, "initiatives", id, "create", json!({"name": format!("Goal {id}")})).unwrap();
    }
    let ids: Vec<Value> = ["a", "b", "c"].iter().map(|id| w.row("initiatives", id)["identifier"].clone()).collect();
    assert_eq!(ids, vec![json!("I-1"), json!("I-2"), json!("I-3")]);
    assert_eq!(w.row("initiatives", "c")["number"], 3);
    let ro = w.one(&w.mia, "initiatives", "a", "update", json!({"identifier": "I-9"})).unwrap_err();
    assert!(ro.contains("read-only"), "{ro}");
    w.one(&w.mia, "initiatives", "c", "update", json!({"deleted_at":"now"})).unwrap();
    w.one(&w.mia, "initiatives", "c", "delete", json!({})).unwrap();
    w.one(&w.mia, "initiatives", "d", "create", json!({"name": "After a delete"})).unwrap();
    assert_eq!(w.row("initiatives", "d")["identifier"], "I-4", "the deleted I-3 is not handed out again");
    // Guests never see initiatives.
    assert!(w.rows(Some(&w.gus), "initiatives").is_empty());
    assert_eq!(w.rows(Some(&w.mia), "initiatives").len(), 3);
    assert!(w.one(&w.gus, "initiatives", "g", "create", json!({"name": "Guest goal"})).is_err());
}

// MARK: INIT-05 status, INIT-06 priority, INIT-08 owner, INIT-09 lead team, INIT-10 target date, INIT-04 parent

#[tokio::test]
async fn status_moves_through_five_states_and_properties_are_checked() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "  Grow revenue  "})).unwrap();
    let r = w.row("initiatives", "i");
    assert_eq!(r["name"], "Grow revenue");
    assert_eq!(r["status"], "planned", "a new initiative is planned");
    assert_eq!(r["owner_id"], w.mia, "the creator owns it unless someone else is named");
    assert_eq!(r["priority"], 0);
    assert_eq!(r["creator_id"], w.mia);

    let bad = w.one(&w.mia, "initiatives", "i", "update", json!({"status": "started"})).unwrap_err();
    assert!(bad.contains("proposed, planned, active, done, canceled"), "{bad}");
    w.one(&w.mia, "initiatives", "i", "update", json!({"status": "proposed"})).unwrap();
    w.store.set_now(Some(t0() + DAY_MS));
    w.one(&w.mia, "initiatives", "i", "update", json!({"status": "active"})).unwrap();
    let r = w.row("initiatives", "i");
    assert!(r["started_at"].as_str().unwrap().starts_with("2027-01-05"), "{r}");
    w.store.set_now(Some(t0() + 2 * DAY_MS));
    w.one(&w.mia, "initiatives", "i", "update", json!({"status": "done"})).unwrap();
    let r = w.row("initiatives", "i");
    assert!(r["completed_at"].as_str().unwrap().starts_with("2027-01-06"));
    assert!(r["started_at"].as_str().unwrap().starts_with("2027-01-05"), "started stays");
    w.one(&w.mia, "initiatives", "i", "update", json!({"status": "canceled"})).unwrap();
    let r = w.row("initiatives", "i");
    assert!(r["completed_at"].is_null() && r["canceled_at"].is_string(), "{r}");
    w.one(&w.mia, "initiatives", "i", "update", json!({"status": "active"})).unwrap();
    let r = w.row("initiatives", "i");
    assert!(r["completed_at"].is_null() && r["canceled_at"].is_null(), "reopening clears the close times");

    // Priority 0-4.
    w.one(&w.mia, "initiatives", "i", "update", json!({"priority": 1})).unwrap();
    assert!(w.one(&w.mia, "initiatives", "i", "update", json!({"priority": 7})).unwrap_err().contains("priority"));
    // Owner: a person, not a guest.
    w.one(&w.mia, "initiatives", "i", "update", json!({"owner_id": w.adam})).unwrap();
    assert_eq!(w.row("initiatives", "i")["owner_id"], w.adam);
    assert!(w.one(&w.mia, "initiatives", "i", "update", json!({"owner_id": w.gus})).unwrap_err().contains("guests"));
    assert!(w.one(&w.mia, "initiatives", "i", "update", json!({"owner_id": "nobody"})).unwrap_err().contains("does not exist"));
    // The new owner hears about it.
    assert!(w.kinds(&w.adam).contains(&"initiative_owner".to_string()));
    // Lead team.
    w.one(&w.mia, "initiatives", "i", "update", json!({"lead_team_id": w.tng})).unwrap();
    assert!(w.one(&w.mia, "initiatives", "i", "update", json!({"lead_team_id": "nope"})).unwrap_err().contains("does not exist"));
    // Target date: a day, or a quarter snapped to its last day; clearing clears the resolution.
    w.one(&w.mia, "initiatives", "i", "update", json!({"target_date": "2027-05-10", "target_date_resolution": "quarter"})).unwrap();
    let r = w.row("initiatives", "i");
    assert_eq!((r["target_date"].clone(), r["target_date_resolution"].clone()), (json!("2027-06-30"), json!("quarter")));
    assert!(w.one(&w.mia, "initiatives", "i", "update", json!({"target_date": "soon"})).unwrap_err().contains("YYYY-MM-DD"));
    w.one(&w.mia, "initiatives", "i", "update", json!({"target_date": null})).unwrap();
    assert!(w.row("initiatives", "i")["target_date_resolution"].is_null());
    // Parent: must exist, never itself or its own descendant.
    w.one(&w.mia, "initiatives", "p", "create", json!({"name": "Company goal"})).unwrap();
    w.one(&w.mia, "initiatives", "i", "update", json!({"parent_id": "p"})).unwrap();
    w.one(&w.mia, "initiatives", "k", "create", json!({"name": "Child", "parent_id": "i"})).unwrap();
    assert!(w.one(&w.mia, "initiatives", "p", "update", json!({"parent_id": "k"})).unwrap_err().contains("inside itself"));
    assert!(w.one(&w.mia, "initiatives", "p", "update", json!({"parent_id": "p"})).unwrap_err().contains("own parent"));
    assert!(w.one(&w.mia, "initiatives", "x", "create", json!({"name": "x", "parent_id": "ghost"})).unwrap_err().contains("does not exist"));
    // Deleting a parent leaves its children at the top.
    w.one(&w.mia, "initiatives", "p", "update", json!({"deleted_at":"now"})).unwrap();
    w.one(&w.mia, "initiatives", "p", "delete", json!({})).unwrap();
    assert!(w.row("initiatives", "i")["parent_id"].is_null());
    assert!(w.one(&w.mia, "initiatives", "e", "create", json!({"name": " "})).unwrap_err().contains("needs a name"));
}

// MARK: INIT-12 projects

#[tokio::test]
async fn projects_attach_to_initiatives_once_and_follow_their_visibility() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow"})).unwrap();
    w.one(&w.mia, "initiatives", "j", "create", json!({"name": "Other"})).unwrap();
    w.one(&w.mia, "projects", "p", "create", json!({"name": "P", "team_ids": [w.tng]})).unwrap();
    w.one(&w.pia, "projects", "s", "create", json!({"name": "Secret P", "team_ids": [w.sec]})).unwrap();
    w.one(&w.mia, "initiative_projects", "l1", "create", json!({"initiative_id": "i", "project_id": "p"})).unwrap();
    assert!(w.one(&w.mia, "initiative_projects", "l2", "create", json!({"initiative_id": "i", "project_id": "p"})).unwrap_err().contains("already"));
    // A project can be in several initiatives.
    w.one(&w.mia, "initiative_projects", "l3", "create", json!({"initiative_id": "j", "project_id": "p"})).unwrap();
    assert!(w.one(&w.mia, "initiative_projects", "l4", "create", json!({"initiative_id": "i", "project_id": "ghost"})).unwrap_err().contains("does not exist"));
    w.one(&w.mia, "projects", "q", "create", json!({"name": "Q", "team_ids": [w.tng]})).unwrap();
    assert!(w.one(&w.mia, "initiative_projects", "l1", "update", json!({"project_id": "q"})).unwrap_err().contains("cannot move"));
    // A private team's project, added by its member, stays hidden from outsiders.
    w.one(&w.pia, "initiative_projects", "l5", "create", json!({"initiative_id": "i", "project_id": "s"})).unwrap();
    let ids = |u: &str| -> Vec<String> { w.rows(Some(u), "initiative_projects").into_iter().filter(|r| r["initiative_id"] == "i").map(|r| r["project_id"].as_str().unwrap().to_string()).collect() };
    assert_eq!(ids(&w.mia), vec!["p".to_string()]);
    let mut pia = ids(&w.pia);
    pia.sort();
    assert_eq!(pia, vec!["p".to_string(), "s".to_string()]);
    assert!(w.one(&w.mia, "initiative_projects", "l6", "create", json!({"initiative_id": "j", "project_id": "s"})).is_err(), "outsiders cannot link a hidden project");
    // Removing a link; deleting the project (soft delete then purge) and the initiative cascade.
    w.one(&w.mia, "initiative_projects", "l3", "delete", json!({})).unwrap();
    w.one(&w.mia, "projects", "p", "update", json!({"deleted_at": "2027-01-04T10:00:00.000Z"})).unwrap();
    w.one(&w.mia, "projects", "p", "delete", json!({})).unwrap();
    assert!(w.row("initiative_projects", "l1").is_null());
    w.one(&w.mia, "initiatives", "i", "update", json!({"deleted_at":"now"})).unwrap();
    w.one(&w.mia, "initiatives", "i", "delete", json!({})).unwrap();
    assert!(w.row("initiative_projects", "l5").is_null());
}

// MARK: INIT-23 updates, INIT-15 health

#[tokio::test]
async fn only_the_owner_posts_updates_unless_the_workspace_lets_everyone() {
    let w = world();
    w.enable().await;
    w.one(&w.owner, "initiatives", "i", "create", json!({"name": "Grow", "owner_id": w.mia})).unwrap();
    let no = w.one(&w.adam, "initiative_updates", "u0", "create", json!({"initiative_id": "i", "body": "x"})).unwrap_err();
    assert!(no.contains("only the initiative's owner"), "even admins wait for the setting: {no}");
    w.one(&w.mia, "initiative_updates", "u1", "create", json!({"initiative_id": "i", "health": "at_risk", "body": "Hiring is slow."})).unwrap();
    let r = w.row("initiatives", "i");
    assert_eq!(r["health"], "at_risk", "the list's health column reads the latest update");
    assert_eq!(r["last_update_at"], w.row("initiative_updates", "u1")["created_at"]);
    assert!(w.one(&w.mia, "initiative_updates", "u2", "create", json!({"initiative_id": "i", "health": "great"})).unwrap_err().contains("health"));
    // Default health is on track; the newest update wins.
    w.store.set_now(Some(t0() + HOUR));
    w.one(&w.mia, "initiative_updates", "u2", "create", json!({"initiative_id": "i", "body": "Better."})).unwrap();
    assert_eq!(w.row("initiatives", "i")["health"], "on_track");
    // The creator hears about the owner's update.
    assert!(w.kinds(&w.owner).contains(&"initiative_update".to_string()));

    // Anyone in the workspace, once an admin allows it.
    let (s, _) = w.http(&w.adam, "PUT", "/api/workspace/initiatives", Some(json!({"updates_by_anyone": true}))).await;
    assert_eq!(s, StatusCode::OK);
    w.store.set_now(Some(t0() + 2 * HOUR));
    w.one(&w.adam, "initiative_updates", "u3", "create", json!({"initiative_id": "i", "health": "off_track", "body": "Budget cut."})).unwrap();
    assert_eq!(w.row("initiatives", "i")["health"], "off_track");
    assert!(w.kinds(&w.mia).contains(&"initiative_update".to_string()), "the owner hears about someone else's update");
    assert!(w.one(&w.gus, "initiative_updates", "ug", "create", json!({"initiative_id": "i"})).is_err(), "guests never post");

    // Only the author edits; the author or an admin deletes; the health falls back.
    assert!(w.one(&w.mia, "initiative_updates", "u3", "update", json!({"body": "x"})).unwrap_err().contains("only the author"));
    w.one(&w.adam, "initiative_updates", "u3", "update", json!({"health": "at_risk"})).unwrap();
    assert!(w.row("initiative_updates", "u3")["edited_at"].is_string());
    assert_eq!(w.row("initiatives", "i")["health"], "at_risk");
    assert!(w.one(&w.mia, "initiative_updates", "u3", "delete", json!({})).unwrap_err().contains("author or an admin"));
    w.one(&w.adam, "initiative_updates", "u3", "delete", json!({})).unwrap();
    assert_eq!(w.row("initiatives", "i")["health"], "on_track");
    w.one(&w.owner, "initiative_updates", "u2", "delete", json!({})).unwrap();
    w.one(&w.mia, "initiative_updates", "u1", "delete", json!({})).unwrap();
    let r = w.row("initiatives", "i");
    assert!(r["health"].is_null() && r["last_update_at"].is_null(), "no updates, no health: {r}");
}

#[tokio::test]
async fn initiative_updates_take_comments_and_reactions() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow"})).unwrap();
    w.one(&w.mia, "initiative_updates", "u", "create", json!({"initiative_id": "i", "body": "Week 1"})).unwrap();
    w.one(&w.adam, "comments", "c", "create", json!({"initiative_update_id": "u", "body": "Thanks"})).unwrap();
    w.one(&w.owner, "comments", "r", "create", json!({"initiative_update_id": "u", "body": "Agreed", "parent_id": "c"})).unwrap();
    assert!(w.inbox(&w.mia).iter().any(|n| n.0 == "initiative_update_comment" && n.2 == "u" && n.1 == "i"), "{:?}", w.inbox(&w.mia));
    w.one(&w.adam, "reactions", "x", "create", json!({"initiative_update_id": "u", "emoji": "🎉"})).unwrap();
    assert!(w.one(&w.adam, "reactions", "y", "create", json!({"initiative_update_id": "u", "emoji": "🎉"})).unwrap_err().contains("already"));
    // Guests see none of it.
    assert!(w.rows(Some(&w.gus), "comments").iter().all(|c| c["initiative_update_id"].is_null()));
    assert!(w.rows(Some(&w.gus), "reactions").is_empty());
    w.one(&w.mia, "initiative_updates", "u", "delete", json!({})).unwrap();
    assert!(w.row("comments", "c").is_null() && w.row("comments", "r").is_null() && w.row("reactions", "x").is_null());
    assert!(w.inbox(&w.mia).iter().all(|n| n.2.is_null()), "alerts about the update went with it");
}

// MARK: PROJ-60 discussions

#[tokio::test]
async fn project_and_initiative_discussions_thread_notify_and_resolve() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "projects", "p", "create", json!({"name": "P", "team_ids": [w.tng]})).unwrap();
    w.one(&w.adam, "project_subscriptions", "f", "create", json!({"project_id": "p"})).unwrap();
    // A thread on the project, beside (not inside) its updates.
    w.one(&w.owner, "comments", "t", "create", json!({"project_id": "p", "body": "Should we cut scope?"})).unwrap();
    let t = w.row("comments", "t");
    assert!(t["issue_id"].is_null() && t["project_update_id"].is_null() && t["resolved_at"].is_null());
    let mut followers: Vec<String> = [&w.mia, &w.adam].iter().filter(|u| w.kinds(u).contains(&"discussion_comment".to_string())).map(|u| u.to_string()).collect();
    followers.sort();
    let mut want = vec![w.mia.clone(), w.adam.clone()];
    want.sort();
    assert_eq!(followers, want, "the project's followers hear about a new thread");
    w.one(&w.mia, "comments", "r", "create", json!({"project_id": "p", "body": "Yes", "parent_id": "t"})).unwrap();
    assert!(w.inbox(&w.owner).iter().any(|n| n.0 == "discussion_comment" && n.4 == "r"), "the thread's author hears about the reply");
    // A new thread starts open: a create that tries to resolve it is refused (comments.rs).
    assert!(w.one(&w.mia, "comments", "x", "create", json!({"project_id": "p", "body": "x", "resolved_at": "2027-01-01T00:00:00.000Z"})).is_err(), "a new thread starts open");

    // Anyone who can see it resolves it; the server stamps who and when; a reply cannot be resolved.
    w.one(&w.adam, "comments", "t", "update", json!({"resolved_at": "now"})).unwrap();
    let t = w.row("comments", "t");
    assert_eq!(t["resolved_by"], w.adam);
    assert_eq!(t["resolved_at"], "2027-01-04T10:00:00.000Z");
    assert_eq!(t["body"], "Should we cut scope?");
    assert!(w.one(&w.adam, "comments", "r", "update", json!({"resolved_at": "now"})).unwrap_err().contains("thread"));
    assert!(w.one(&w.adam, "comments", "t", "update", json!({"body": "edited"})).unwrap_err().contains("only the author"), "resolving is not editing");
    w.one(&w.mia, "comments", "t", "update", json!({"resolved_at": null})).unwrap();
    let t = w.row("comments", "t");
    assert!(t["resolved_at"].is_null() && t["resolved_by"].is_null(), "reopened");

    // A private team's project discussion stays inside the team.
    w.one(&w.pia, "projects", "s", "create", json!({"name": "S", "team_ids": [w.sec]})).unwrap();
    w.one(&w.pia, "comments", "st", "create", json!({"project_id": "s", "body": "Secret plans"})).unwrap();
    assert!(w.rows(Some(&w.mia), "comments").iter().all(|c| c["id"] != "st"));
    assert!(w.one(&w.mia, "comments", "st", "update", json!({"resolved_at": "now"})).is_err());
    assert!(w.one(&w.mia, "comments", "m", "create", json!({"project_id": "s", "body": "Let me in"})).is_err());

    // Initiative threads: the owner hears about them; guests never see them.
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow", "owner_id": w.owner})).unwrap();
    w.one(&w.adam, "comments", "it", "create", json!({"initiative_id": "i", "body": "Which quarter?"})).unwrap();
    assert!(w.inbox(&w.owner).iter().any(|n| n.0 == "discussion_comment" && n.1 == "i"));
    assert!(w.rows(Some(&w.gus), "comments").iter().all(|c| c["id"] != "it"));
    assert!(w.rows(Some(&w.gus), "comments").iter().any(|c| c["id"] == "t"), "a guest of the project's team sees its threads");
    w.one(&w.owner, "comments", "it", "update", json!({"resolved_at": "now"})).unwrap();
    assert_eq!(w.row("comments", "it")["resolved_by"], w.owner);
    // Deleting the project or initiative takes its threads.
    w.one(&w.mia, "initiatives", "i", "update", json!({"deleted_at":"now"})).unwrap();
    w.one(&w.mia, "initiatives", "i", "delete", json!({})).unwrap();
    assert!(w.row("comments", "it").is_null());
    w.one(&w.mia, "projects", "p", "update", json!({"deleted_at": "2027-01-04T10:00:00.000Z"})).unwrap();
    w.one(&w.mia, "projects", "p", "delete", json!({})).unwrap();
    assert!(w.row("comments", "t").is_null() && w.row("comments", "r").is_null());
}

// MARK: INIT-08 reminders to the owner

#[tokio::test]
async fn the_owner_of_an_active_initiative_is_reminded_once_per_due_time() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow", "status": "active", "owner_id": w.adam})).unwrap();
    w.one(&w.mia, "initiatives", "q", "create", json!({"name": "Later", "status": "planned"})).unwrap();
    // Weekly on Monday 09:00 UTC.
    let (s, _) = w.http(&w.adam, "PUT", "/api/workspace/update-reminders", Some(json!({"weeks": 1, "day": 1, "hour": 9}))).await;
    assert_eq!(s, StatusCode::OK);
    let reminders = |u: &str| w.inbox(u).into_iter().filter(|n| n.0 == "initiative_update_reminder").count();
    w.store.tick().unwrap();
    assert_eq!(reminders(&w.adam), 0, "a full period has not passed");
    w.store.set_now(Some(t0() + 7 * DAY_MS));
    w.store.tick().unwrap();
    assert_eq!(reminders(&w.adam), 0, "the first due time is the Monday after a full week");
    w.store.set_now(Some(t0() + 14 * DAY_MS));
    w.store.tick().unwrap();
    w.store.tick().unwrap();
    assert_eq!(reminders(&w.adam), 1, "once per due time");
    assert_eq!(reminders(&w.mia), 0, "only the owner; planned initiatives are not reminded");
    // An update resets the period.
    w.one(&w.adam, "initiative_updates", "u", "create", json!({"initiative_id": "i", "body": "On it"})).unwrap();
    w.store.set_now(Some(t0() + 21 * DAY_MS + 2 * HOUR));
    w.store.tick().unwrap();
    assert_eq!(reminders(&w.adam), 1);
    w.store.set_now(Some(t0() + 28 * DAY_MS));
    w.store.tick().unwrap();
    assert_eq!(reminders(&w.adam), 2);
}

// MARK: activity feed

#[tokio::test]
async fn the_activity_feed_lists_changes_projects_and_updates() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "projects", "p", "create", json!({"name": "P", "team_ids": [w.tng]})).unwrap();
    w.one(&w.pia, "projects", "s", "create", json!({"name": "S", "team_ids": [w.sec]})).unwrap();
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow"})).unwrap();
    w.store.set_now(Some(t0() + HOUR));
    w.one(&w.mia, "initiatives", "i", "update", json!({"status": "active", "target_date": "2027-03-31"})).unwrap();
    w.one(&w.mia, "initiative_projects", "l", "create", json!({"initiative_id": "i", "project_id": "p"})).unwrap();
    w.one(&w.pia, "initiative_projects", "ls", "create", json!({"initiative_id": "i", "project_id": "s"})).unwrap();
    w.store.set_now(Some(t0() + 2 * HOUR));
    w.one(&w.mia, "initiative_updates", "u", "create", json!({"initiative_id": "i", "health": "on_track"})).unwrap();
    w.store.set_now(Some(t0() + 3 * HOUR));
    w.one(&w.mia, "initiative_projects", "l", "delete", json!({})).unwrap();
    let (s, j) = w.http(&w.mia, "GET", "/api/initiatives/i/activity", None).await;
    assert_eq!(s, StatusCode::OK);
    let e = j["entries"].as_array().unwrap();
    let kinds: Vec<String> = e.iter().map(|x| format!("{}:{}", x["kind"].as_str().unwrap(), x["field"].as_str().or(x["action"].as_str()).unwrap_or(""))).collect();
    assert_eq!(kinds, vec!["created:", "changed:status", "changed:target_date", "project:added", "update:", "project:removed"], "{j}");
    assert!(e.iter().all(|x| x["project_id"] != "s"), "a hidden project's link is left out");
    let (s, j) = w.http(&w.pia, "GET", "/api/initiatives/i/activity", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(j["entries"].as_array().unwrap().iter().any(|x| x["project_id"] == "s"));
    let (s, _) = w.http(&w.gus, "GET", "/api/initiatives/i/activity", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "guests do not see initiatives");
}

// MARK: demo data

#[test]
fn the_demo_workspace_has_initiatives_on_with_projects_and_an_update() {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", Some("admin@example.com"), "#111").unwrap();
    auth::set_role(&store, &admin, "owner").unwrap();
    seed::demo(&store, &admin).unwrap();
    let b = store.bootstrap().unwrap();
    let inits = b["entities"]["initiatives"].as_array().unwrap();
    let mut statuses: Vec<&str> = inits.iter().map(|i| i["status"].as_str().unwrap()).collect();
    statuses.sort();
    assert_eq!(statuses, vec!["active", "done", "planned"]);
    assert!(!b["entities"]["initiative_projects"].as_array().unwrap().is_empty());
    assert_eq!(inits.iter().find(|i| i["status"] == "active").unwrap()["health"], "at_risk");
}

// MARK: GraphQL API and MCP

#[tokio::test]
async fn api_clients_read_initiatives_their_projects_and_updates() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "projects", "p", "create", json!({"name": "Public P", "team_ids": [w.tng]})).unwrap();
    w.one(&w.pia, "projects", "s", "create", json!({"name": "Secret P", "team_ids": [w.sec]})).unwrap();
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow", "status": "done", "priority": 2, "target_date": "2027-03-31"})).unwrap();
    w.one(&w.mia, "initiative_projects", "l", "create", json!({"initiative_id": "i", "project_id": "p"})).unwrap();
    w.one(&w.pia, "initiative_projects", "ls", "create", json!({"initiative_id": "i", "project_id": "s"})).unwrap();
    w.one(&w.mia, "initiative_updates", "u", "create", json!({"initiative_id": "i", "health": "at_risk", "body": "Slow"})).unwrap();

    let gql = |user: &str, q: &str| {
        let key = tangent_server::compat::create_personal_key(&w.store, user, "test").unwrap();
        let router = w.router.clone();
        let body = json!({"query": q}).to_string();
        async move {
            let req = Request::post("/graphql").header("content-type", "application/json").header("authorization", key).body(Body::from(body)).unwrap();
            let res = router.oneshot(req).await.unwrap();
            serde_json::from_slice::<Value>(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
        }
    };
    let q = "{ initiatives { nodes { id name slugId status priority targetDate health owner { name } projects { nodes { name } } lastUpdate { body health } } } }";
    let body = gql(&w.mia, q).await;
    assert!(body.get("errors").is_none(), "{body}");
    let i = &body["data"]["initiatives"]["nodes"][0];
    assert_eq!((i["slugId"].clone(), i["status"].clone(), i["health"].clone()), (json!("I-1"), json!("Completed"), json!("atRisk")));
    assert_eq!(i["owner"]["name"], "Mia Member");
    assert_eq!(i["projects"]["nodes"], json!([{"name": "Public P"}]), "a hidden project is left out");
    assert_eq!(i["lastUpdate"]["body"], "Slow");
    let body = gql(&w.pia, q).await;
    assert_eq!(body["data"]["initiatives"]["nodes"][0]["projects"]["nodes"].as_array().unwrap().len(), 2);
    let body = gql(&w.gus, q).await;
    assert_eq!(body["data"]["initiatives"]["nodes"], json!([]), "guests see no initiatives");
    let body = gql(&w.mia, r#"{ project(id: "p") { initiatives { nodes { name } } } }"#).await;
    assert_eq!(body["data"]["project"]["initiatives"]["nodes"], json!([{"name": "Grow"}]), "{body}");

    // MCP: list_initiatives.
    let key = tangent_server::compat::create_personal_key(&w.store, &w.mia, "mcp").unwrap();
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "list_initiatives", "arguments": {}}}).to_string();
    let req = Request::post("/mcp").header("content-type", "application/json").header("accept", "application/json, text/event-stream").header("authorization", format!("Bearer {key}")).body(Body::from(call)).unwrap();
    let res = w.router.clone().oneshot(req).await.unwrap();
    let body: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let items = &body["result"]["structuredContent"]["items"];
    assert_eq!(items[0]["identifier"], "I-1", "{body}");
    assert_eq!(items[0]["projects"].as_array().unwrap().len(), 1);
    assert_eq!(items[0]["health"], "at_risk");
}

/// INIT-03: nesting stops at five levels, counting the levels a moved initiative brings with it.
#[tokio::test]
async fn initiative_nesting_counts_the_moved_initiatives_own_levels() {
    let w = world();
    w.enable().await;
    // A chain of five: a1 > a2 > a3 > a4 > a5 is allowed; a sixth level is not.
    w.one(&w.mia, "initiatives", "a1", "create", json!({"name": "a1"})).unwrap();
    for i in 2..=5 {
        w.one(&w.mia, "initiatives", &format!("a{i}"), "create", json!({"name": format!("a{i}"), "parent_id": format!("a{}", i - 1)})).unwrap();
    }
    let err = w.one(&w.mia, "initiatives", "a6", "create", json!({"name": "a6", "parent_id": "a5"})).unwrap_err();
    assert!(err.contains("5 levels"), "{err}");
    // b1 > b2 > b3 (three levels) under a2 would make 2 + 3 = 5: fine; under a3, six: refused.
    w.one(&w.mia, "initiatives", "b1", "create", json!({"name": "b1"})).unwrap();
    w.one(&w.mia, "initiatives", "b2", "create", json!({"name": "b2", "parent_id": "b1"})).unwrap();
    w.one(&w.mia, "initiatives", "b3", "create", json!({"name": "b3", "parent_id": "b2"})).unwrap();
    let err = w.one(&w.mia, "initiatives", "b1", "update", json!({"parent_id": "a3"})).unwrap_err();
    assert!(err.contains("5 levels"), "the subtree's own depth counts: {err}");
    assert!(w.row("initiatives", "b1")["parent_id"].is_null());
    w.one(&w.mia, "initiatives", "b1", "update", json!({"parent_id": "a2"})).unwrap();
}

/// VIEW-09: a saved view on an initiative is seen like the initiative (never by guests), lists
/// the issues of its projects (sub-initiatives' included), and goes with the initiative.
#[tokio::test]
async fn views_can_live_on_an_initiative() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow"})).unwrap();
    w.one(&w.mia, "initiatives", "sub", "create", json!({"name": "Grow more", "parent_id": "i"})).unwrap();
    w.one(&w.mia, "projects", "p", "create", json!({"name": "P", "team_ids": [w.tng]})).unwrap();
    w.one(&w.mia, "initiative_projects", "l", "create", json!({"initiative_id": "sub", "project_id": "p"})).unwrap();
    w.one(&w.mia, "views", "v", "create", json!({"name": "Grow issues", "initiative_id": "i", "shared": true})).unwrap();
    assert!(w.rows(Some(&w.adam), "views").iter().any(|v| v["id"] == "v" && v["initiative_id"] == "i"));
    assert!(w.rows(Some(&w.gus), "views").iter().all(|v| v["id"] != "v"), "guests never see initiatives or their views");
    for (data, why) in [
        (json!({"name": "x", "initiative_id": "ghost"}), "does not exist"),
        (json!({"name": "x", "initiative_id": "i", "team_id": w.tng}), "initiative alone"),
        (json!({"name": "x", "initiative_id": "i", "pinned": true}), ""),
    ] {
        let e = w.one(&w.mia, "views", "bad", "create", data.clone()).unwrap_err();
        assert!(e.contains(why), "{data}: {e}");
    }
    // Following it: an issue that joins one of the initiative's projects enters the view.
    w.one(&w.adam, "view_subscriptions", "follow", "create", json!({"view_id": "v"})).unwrap();
    w.one(&w.mia, "issues", "x", "create", json!({"team_id": w.tng, "title": "Outside"})).unwrap();
    assert!(w.kinds(&w.adam).iter().all(|k| k != "view_entered"));
    w.one(&w.mia, "issues", "x", "update", json!({"project_id": "p"})).unwrap();
    assert!(w.kinds(&w.adam).iter().any(|k| k == "view_entered"), "{:?}", w.kinds(&w.adam));
    // Deleting the initiative removes its views.
    w.one(&w.mia, "initiatives", "i", "update", json!({"deleted_at":"now"})).unwrap();
    w.one(&w.mia, "initiatives", "i", "delete", json!({})).unwrap();
    assert!(w.row("views", "v").is_null());
}

/// ISS-31: reactions on initiative updates follow the same rules as on issues, comments and
/// project updates: one per person and emoji, only people who see it (never guests), removed
/// only by whoever reacted, and gone with the update.
#[tokio::test]
async fn reactions_on_initiative_updates() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow"})).unwrap();
    w.one(&w.mia, "initiative_updates", "u", "create", json!({"initiative_id": "i", "body": "On track"})).unwrap();
    w.one(&w.adam, "reactions", "r1", "create", json!({"initiative_update_id": "u", "emoji": "🎉"})).unwrap();
    let e = w.one(&w.adam, "reactions", "r2", "create", json!({"initiative_update_id": "u", "emoji": "🎉"})).unwrap_err();
    assert!(e.contains("already reacted"), "{e}");
    w.one(&w.mia, "reactions", "r3", "create", json!({"initiative_update_id": "u", "emoji": "🎉"})).unwrap();
    assert!(w.one(&w.gus, "reactions", "g", "create", json!({"initiative_update_id": "u", "emoji": "👀"})).is_err(), "guests cannot see initiatives");
    assert!(w.rows(Some(&w.gus), "reactions").iter().all(|r| r["initiative_update_id"].is_null()));
    assert!(w.rows(Some(&w.pia), "reactions").iter().any(|r| r["id"] == "r1"));
    let e = w.one(&w.adam, "reactions", "both", "create", json!({"initiative_update_id": "u", "comment_id": "c", "emoji": "👀"})).unwrap_err();
    assert!(e.contains("exactly one"), "{e}");
    assert!(w.one(&w.mia, "reactions", "r1", "delete", json!({})).unwrap_err().contains("only the person who reacted"));
    w.one(&w.adam, "reactions", "r1", "delete", json!({})).unwrap();
    w.one(&w.mia, "initiative_updates", "u", "delete", json!({})).unwrap();
    assert!(w.row("reactions", "r3").is_null(), "gone with the update");
}

#[tokio::test]
async fn initiative_recovery_keeps_access_and_links_until_the_exact_retention_boundary() {
    let w = world();
    w.enable().await;
    let write = |data| w.one(&w.pia, "initiatives", "i", "update", data);
    w.one(&w.pia, "initiatives", "i", "create", json!({"name":"Grow","lead_team_id":w.sec})).unwrap();
    w.one(&w.pia, "initiatives", "child", "create", json!({"name":"Child","parent_id":"i","lead_team_id":w.sec})).unwrap();
    w.one(&w.pia, "projects", "s", "create", json!({"name":"Private","team_ids":[w.sec]})).unwrap();
    w.one(&w.pia, "initiative_projects", "l", "create", json!({"initiative_id":"i","project_id":"s"})).unwrap();
    assert!(w.one(&w.pia, "initiatives", "i", "delete", json!({})).is_err());
    write(json!({"deleted_at":"bogus"})).unwrap();
    let deleted = w.row("initiatives", "i");
    assert_eq!(deleted["deleted_at"], tangent_server::time::format_ts(t0()));
    assert_eq!(deleted["archived_at"], deleted["deleted_at"]);
    assert!(w.rows(Some(&w.mia), "initiatives").is_empty());
    assert!(w.one(&w.mia, "initiatives", "i", "update", json!({"archived_at":null})).is_err());
    assert!(write(json!({"name":"No"})).is_err());
    assert!(write(json!({"name":"No","deleted_at":null})).is_err());
    assert!(w.one(&w.pia, "initiative_projects", "l", "delete", json!({})).is_err());
    write(json!({"archived_at":null})).unwrap();
    assert!(w.row("initiatives", "i")["deleted_at"].is_null());
    assert_eq!(w.row("initiatives", "child")["parent_id"], "i");
    assert_eq!(w.row("initiative_projects", "l")["project_id"], "s");
    write(json!({"deleted_at":"now"})).unwrap();
    w.store.set_now(Some(t0() + 30 * DAY_MS - 1));
    write(json!({"deleted_at":"now"})).unwrap();
    w.store.tick().unwrap();
    assert_eq!(w.row("initiatives", "i")["deleted_at"], deleted["deleted_at"]);
    w.store.set_now(Some(t0() + 30 * DAY_MS));
    assert!(write(json!({"archived_at":null})).is_err());
    w.store.tick().unwrap();
    assert!(w.row("initiatives", "i").is_null());
    assert!(w.row("initiative_projects", "l").is_null());
    assert!(w.row("initiatives", "child")["parent_id"].is_null());
    assert_eq!(w.row("projects", "s")["name"], "Private");
}
