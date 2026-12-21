//! Project updates (PROJ-49..58), project subscriptions (PROJ-33), and the generic comment,
//! reaction and notification targets they sit on (`targets.rs`, `project_updates.rs`).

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
/// private team SEC. Mia, Gus and Adam are outsiders of SEC.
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
    world_at(Store::open_memory().unwrap())
}

fn world_at(store: Store) -> W {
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

    /// Notifications of `user`, as (kind, issue, project, update) tuples.
    fn inbox(&self, user: &str) -> Vec<(String, Value, Value, Value)> {
        self.rows(Some(user), "notifications")
            .into_iter()
            .map(|n| (n["kind"].as_str().unwrap().to_string(), n["issue_id"].clone(), n["project_id"].clone(), n["project_update_id"].clone()))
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
}

fn states(w: &W, team: &str) -> std::collections::HashMap<String, String> {
    w.rows(None, "workflow_states").into_iter().filter(|s| s["team_id"] == team).map(|s| (s["type"].as_str().unwrap().to_string(), s["id"].as_str().unwrap().to_string())).collect()
}

// MARK: comments on any target, and the upgrade from issue-only comments

#[test]
fn comments_table_upgrades_without_losing_replies_follows_or_alerts() {
    let dir = std::env::temp_dir().join(format!("tangent-proj-updates-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tangent.db");
    let path = path.to_str().unwrap().to_string();
    let (owner, mia) = {
        let w = world_at(Store::open(&path).unwrap());
        w.one(&w.mia, "issues", "i1", "create", json!({"team_id": w.tng, "title": "Old issue"})).unwrap();
        w.one(&w.owner, "comments", "c1", "create", json!({"issue_id": "i1", "body": "Top"})).unwrap();
        w.one(&w.adam, "comments", "c2", "create", json!({"issue_id": "i1", "body": "Reply", "parent_id": "c1"})).unwrap();
        (w.owner.clone(), w.mia.clone())
    };
    // Make the database look like one from before comments were generic: `issue_id NOT NULL`.
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        let sql: String = c.query_row("SELECT sql FROM sqlite_master WHERE name = 'comments'", [], |r| r.get(0)).unwrap();
        let old = sql.replacen("CREATE TABLE comments", "CREATE TABLE comments_old", 1).replacen("issue_id TEXT REFERENCES", "issue_id TEXT NOT NULL REFERENCES", 1);
        c.execute_batch(&format!(
            "PRAGMA foreign_keys = OFF; {old}; INSERT INTO comments_old SELECT * FROM comments; DROP TABLE comments; ALTER TABLE comments_old RENAME TO comments; \
             CREATE INDEX comments_issue ON comments(issue_id);"
        ))
        .unwrap();
        let notnull: i64 = c.query_row("SELECT \"notnull\" FROM pragma_table_info('comments') WHERE name = 'issue_id'", [], |r| r.get(0)).unwrap();
        assert_eq!(notnull, 1, "the fixture is an old-style table");
    }
    let count = |c: &rusqlite::Connection, sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).unwrap() };
    let before = {
        let c = rusqlite::Connection::open(&path).unwrap();
        (count(&c, "SELECT COUNT(*) FROM comments"), count(&c, "SELECT COUNT(*) FROM thread_subscriptions"), count(&c, "SELECT COUNT(*) FROM notifications"))
    };
    assert_eq!(before.0, 2);
    assert!(before.1 >= 2 && before.2 >= 2, "the fixture has thread follows and alerts: {before:?}");

    // Opening upgrades the table; opening again changes nothing.
    for _ in 0..2 {
        let store = Store::open(&path).unwrap();
        drop(store);
        let c = rusqlite::Connection::open(&path).unwrap();
        let notnull: i64 = c.query_row("SELECT \"notnull\" FROM pragma_table_info('comments') WHERE name = 'issue_id'", [], |r| r.get(0)).unwrap();
        assert_eq!(notnull, 0);
        let after = (count(&c, "SELECT COUNT(*) FROM comments"), count(&c, "SELECT COUNT(*) FROM thread_subscriptions"), count(&c, "SELECT COUNT(*) FROM notifications"));
        assert_eq!(after, before, "replies, thread follows and alerts survive");
        assert_eq!(count(&c, "SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
    }

    // Cascades still work on the rebuilt table, and comments now take an update as target.
    let store = Store::open(&path).unwrap();
    store.set_now(Some(t0()));
    store.mutate(&owner, None, &[m("projects", "p", "create", json!({"name": "P"}))]).unwrap();
    store.mutate(&owner, None, &[m("project_updates", "u", "create", json!({"project_id": "p", "body": "Week 1"}))]).unwrap();
    store.mutate(&mia, None, &[m("comments", "c3", "create", json!({"project_update_id": "u", "body": "Nice"}))]).unwrap();
    store.mutate(&owner, None, &[m("comments", "c1", "delete", json!({}))]).unwrap();
    let c = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM comments WHERE issue_id = 'i1'"), 0, "the reply went with its thread");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM thread_subscriptions"), 0);
    store.mutate(&owner, None, &[m("issues", "i1", "delete", json!({}))]).unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM comments WHERE project_update_id = 'u'"), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_comment_has_exactly_one_target_and_keeps_it() {
    let w = world();
    w.one(&w.owner, "projects", "p", "create", json!({"name": "P", "team_ids": [w.tng]})).unwrap();
    w.one(&w.owner, "project_updates", "u", "create", json!({"project_id": "p"})).unwrap();
    w.one(&w.owner, "issues", "i", "create", json!({"team_id": w.tng, "title": "x"})).unwrap();
    let both = w.one(&w.mia, "comments", "c", "create", json!({"issue_id": "i", "project_update_id": "u", "body": "x"})).unwrap_err();
    assert!(both.contains("exactly one"), "{both}");
    assert!(w.one(&w.mia, "comments", "c", "create", json!({"body": "x"})).unwrap_err().contains("exactly one"));
    w.one(&w.mia, "comments", "c", "create", json!({"project_update_id": "u", "body": "Top"})).unwrap();
    w.one(&w.adam, "comments", "r", "create", json!({"project_update_id": "u", "body": "Reply", "parent_id": "c"})).unwrap();
    assert!(w.one(&w.owner, "comments", "rr", "create", json!({"project_update_id": "u", "body": "x", "parent_id": "r"})).unwrap_err().contains("top-level"));
    assert!(w.one(&w.owner, "comments", "x", "create", json!({"issue_id": "i", "body": "x", "parent_id": "c"})).unwrap_err().contains("another"));
    assert!(w.one(&w.mia, "comments", "c", "update", json!({"project_update_id": null, "issue_id": "i"})).is_err());
    assert!(w.one(&w.mia, "comments", "c", "update", json!({"project_update_id": "u2"})).unwrap_err().contains("cannot move"));
}

// MARK: PROJ-49 updates and their permissions

#[test]
fn updates_have_health_and_only_their_author_edits_them() {
    let w = world();
    w.one(&w.mia, "projects", "p", "create", json!({"name": "Sync", "team_ids": [w.tng], "status": "started"})).unwrap();
    let ops = w.one(&w.mia, "project_updates", "u1", "create", json!({"project_id": "p", "body": "On track. ![shot](/api/files/f1)"})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "projects"), "the project carries the latest health");
    let u1 = w.row("project_updates", "u1");
    assert_eq!(u1["health"], "on_track", "health defaults to on track");
    assert_eq!(u1["user_id"], w.mia.as_str());
    assert!(u1["edited_at"].is_null());
    assert_eq!(w.row("projects", "p")["health"], "on_track");
    assert!(w.one(&w.mia, "project_updates", "bad", "create", json!({"project_id": "p", "health": "fine"})).unwrap_err().contains("health must be"));
    assert!(w.one(&w.mia, "project_updates", "u1", "update", json!({"user_id": w.owner})).unwrap_err().contains("read-only"));

    w.store.set_now(Some(t0() + HOUR));
    w.one(&w.mia, "project_updates", "u2", "create", json!({"project_id": "p", "health": "at_risk", "body": "Slipping"})).unwrap();
    assert_eq!(w.row("projects", "p")["health"], "at_risk");
    // Someone else, even the owner, cannot edit; the author can, and it shows as edited.
    assert!(w.one(&w.owner, "project_updates", "u2", "update", json!({"body": "x"})).unwrap_err().contains("only the author"));
    assert!(w.one(&w.adam, "project_updates", "u2", "update", json!({"health": "on_track"})).unwrap_err().contains("only the author"));
    w.store.set_now(Some(t0() + 2 * HOUR));
    w.one(&w.mia, "project_updates", "u2", "update", json!({"health": "off_track", "body": "Off track"})).unwrap();
    let u2 = w.row("project_updates", "u2");
    assert_eq!((u2["health"].as_str(), u2["body"].as_str()), (Some("off_track"), Some("Off track")));
    assert!(u2["edited_at"].is_string());
    assert_eq!(w.row("projects", "p")["health"], "off_track");
    assert!(w.one(&w.mia, "project_updates", "u2", "update", json!({"project_id": "q"})).unwrap_err().contains("cannot move"));
    // Only the author or an admin deletes; the project falls back to the update before.
    assert!(w.one(&w.gus, "project_updates", "u2", "delete", json!({})).unwrap_err().contains("only the author or an admin"));
    w.one(&w.adam, "project_updates", "u2", "delete", json!({})).unwrap();
    assert_eq!(w.row("projects", "p")["health"], "on_track");
    w.one(&w.mia, "project_updates", "u1", "delete", json!({})).unwrap();
    let p = w.row("projects", "p");
    assert!(p["health"].is_null() && p["last_update_at"].is_null());
    // Deleted projects take no updates.
    w.one(&w.mia, "projects", "p", "update", json!({"deleted_at": "now"})).unwrap();
    assert!(w.one(&w.mia, "project_updates", "u3", "create", json!({"project_id": "p"})).unwrap_err().contains("deleted"));
}

#[test]
fn updates_of_a_private_teams_project_stay_inside_it() {
    let w = world();
    w.one(&w.pia, "projects", "s", "create", json!({"name": "Secret plan", "team_ids": [w.sec]})).unwrap();
    w.one(&w.pia, "project_updates", "su", "create", json!({"project_id": "s", "body": "Classified"})).unwrap();
    w.one(&w.pia, "comments", "sc", "create", json!({"project_update_id": "su", "body": "Note"})).unwrap();
    w.one(&w.pia, "reactions", "sr", "create", json!({"project_update_id": "su", "emoji": "🔒"})).unwrap();
    for outsider in [&w.mia, &w.gus, &w.adam] {
        for entity in ["project_updates", "comments", "reactions", "project_subscriptions"] {
            assert!(w.rows(Some(outsider), entity).iter().all(|r| r["id"] != "su" && r["id"] != "sc" && r["id"] != "sr" && r["project_id"] != "s"), "{entity} leaked");
        }
        let seen = w.store.ops_for(0, 100_000, outsider).unwrap();
        assert!(!seen.iter().any(|o| ["su", "sc", "sr"].contains(&o.id.as_str())), "an op leaked to an outsider");
        assert!(w.one(outsider, "project_updates", "x", "create", json!({"project_id": "s"})).is_err());
        assert!(w.one(outsider, "comments", "x", "create", json!({"project_update_id": "su", "body": "x"})).is_err());
        assert!(w.one(outsider, "reactions", "x", "create", json!({"project_update_id": "su", "emoji": "👀"})).is_err());
    }
    assert!(w.rows(Some(&w.pia), "comments").iter().any(|r| r["id"] == "sc"));
}

#[tokio::test]
async fn files_in_an_update_are_downloadable_by_people_who_see_the_project() {
    let w = world();
    let dir = std::env::temp_dir().join(format!("tangent-update-files-{}", uuid::Uuid::new_v4().simple()));
    w.store.set_files_dir(Some(dir.clone()));
    let req = Request::builder()
        .method("POST")
        .uri("/api/files")
        .header("authorization", format!("Bearer {}", w.tok[&w.pia]))
        .header("content-type", "text/plain")
        .header("x-filename", "notes.txt")
        .body(Body::from("release notes"))
        .unwrap();
    let res = w.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let file: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let url = file["url"].as_str().unwrap().to_string();
    w.one(&w.pia, "projects", "s", "create", json!({"name": "Secret", "team_ids": [w.sec]})).unwrap();
    w.one(&w.pia, "projects", "pub", "create", json!({"name": "Public", "team_ids": [w.tng]})).unwrap();
    // A draft (used nowhere) is the uploader's alone.
    assert_eq!(w.http(&w.mia, "GET", &url, None).await.0, StatusCode::NOT_FOUND);
    w.one(&w.pia, "project_updates", "u", "create", json!({"project_id": "s", "body": format!("[notes.txt]({url})")})).unwrap();
    assert_eq!(w.http(&w.mia, "GET", &url, None).await.0, StatusCode::NOT_FOUND, "an outsider of the private team");
    // In a public project's update, a member of that team can open it.
    w.one(&w.pia, "project_updates", "u2", "create", json!({"project_id": "pub", "body": format!("[notes.txt]({url})")})).unwrap();
    let req = Request::builder().uri(&url).header("authorization", format!("Bearer {}", w.tok[&w.mia])).body(Body::empty()).unwrap();
    let res = w.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(&res.into_body().collect().await.unwrap().to_bytes()[..], b"release notes");
    let _ = std::fs::remove_dir_all(dir);
}

// MARK: PROJ-33 following a project

#[test]
fn followers_hear_about_new_issues_description_edits_closure_and_updates() {
    let w = world();
    let tng_states = states(&w, &w.tng);
    // A project across the public team and the private one, led by Mia.
    w.one(&w.owner, "projects", "p", "create", json!({"name": "Launch", "team_ids": [w.tng, w.sec], "lead_id": w.mia, "status": "started"})).unwrap();
    let followers = |w: &W| -> Vec<String> {
        let mut f: Vec<String> = w.rows(None, "project_subscriptions").into_iter().filter(|s| s["project_id"] == "p").map(|s| s["user_id"].as_str().unwrap().to_string()).collect();
        f.sort();
        f
    };
    let mut expect = vec![w.owner.clone(), w.mia.clone()];
    expect.sort();
    assert_eq!(followers(&w), expect, "the creator and the lead follow");
    // Gus (a guest of TNG) follows by hand; members added follow automatically.
    w.one(&w.gus, "project_subscriptions", "gs", "create", json!({"project_id": "p"})).unwrap();
    w.one(&w.owner, "projects", "p", "update", json!({"member_ids": [w.adam]})).unwrap();
    assert!(followers(&w).contains(&w.adam));
    assert!(w.one(&w.gus, "project_subscriptions", "gs2", "create", json!({"project_id": "p"})).unwrap_err().contains("already exists"));

    // A new issue in the project, in the public team: every follower hears, the creator doesn't.
    w.one(&w.owner, "issues", "i1", "create", json!({"team_id": w.tng, "title": "Pricing page", "project_id": "p"})).unwrap();
    for u in [&w.mia, &w.gus, &w.adam] {
        assert!(w.inbox(u).iter().any(|n| n.0 == "project_issue" && n.1 == "i1" && n.2 == "p"), "{u} heard about the issue");
    }
    assert!(w.kinds(&w.owner).is_empty(), "your own actions never notify you");
    // An issue in the private team: only followers who can see it hear about it.
    w.one(&w.pia, "issues", "i2", "create", json!({"team_id": w.sec, "title": "Secret pricing", "project_id": "p"})).unwrap();
    for u in [&w.mia, &w.gus, &w.adam] {
        assert!(!w.inbox(u).iter().any(|n| n.1 == "i2"), "{u} must not hear about a private issue");
    }
    assert!(w.inbox(&w.owner).iter().any(|n| n.0 == "project_issue" && n.1 == "i2"), "the owner sees every team");
    // An existing issue moved into the project counts too; an edit that keeps it there doesn't.
    w.one(&w.owner, "issues", "i3", "create", json!({"team_id": w.tng, "title": "Docs"})).unwrap();
    w.one(&w.owner, "issues", "i3", "update", json!({"project_id": "p"})).unwrap();
    w.one(&w.owner, "issues", "i3", "update", json!({"title": "Docs page"})).unwrap();
    assert_eq!(w.inbox(&w.mia).iter().filter(|n| n.1 == "i3").count(), 1);

    // Description edits: one unread alert per editor while typing.
    w.one(&w.owner, "projects", "p", "update", json!({"description": "Ship it"})).unwrap();
    w.one(&w.owner, "projects", "p", "update", json!({"description": "Ship it in March"})).unwrap();
    assert_eq!(w.kinds(&w.mia).iter().filter(|k| *k == "project_description").count(), 1);
    // Closing the project.
    w.one(&w.owner, "projects", "p", "update", json!({"status": "completed"})).unwrap();
    assert!(w.inbox(&w.gus).iter().any(|n| n.0 == "project_closed" && n.2 == "p"));
    // A new update.
    w.one(&w.adam, "project_updates", "u", "create", json!({"project_id": "p", "health": "at_risk", "body": "Late"})).unwrap();
    for u in [&w.mia, &w.gus, &w.owner] {
        assert!(w.inbox(u).iter().any(|n| n.0 == "project_update" && n.3 == "u" && n.2 == "p"), "{u} heard about the update");
    }
    // Unfollowing stops it.
    w.one(&w.gus, "project_subscriptions", "gs", "delete", json!({})).unwrap();
    let before = w.inbox(&w.gus).len();
    w.one(&w.owner, "issues", "i4", "create", json!({"team_id": w.tng, "title": "More", "project_id": "p", "state_id": tng_states["backlog"]})).unwrap();
    assert_eq!(w.inbox(&w.gus).len(), before);
}

#[test]
fn only_people_who_see_a_project_follow_it_or_hear_about_it() {
    let w = world();
    w.one(&w.pia, "projects", "s", "create", json!({"name": "Secret", "team_ids": [w.sec]})).unwrap();
    // Nobody can make an outsider follow, the owner included; naming them lead doesn't either.
    assert!(w.one(&w.mia, "project_subscriptions", "x", "create", json!({"project_id": "s"})).is_err());
    assert!(w.one(&w.owner, "project_subscriptions", "x", "create", json!({"project_id": "s", "user_id": w.mia})).unwrap_err().contains("cannot see"));
    w.one(&w.pia, "projects", "s", "update", json!({"lead_id": w.mia, "member_ids": [w.gus]})).unwrap();
    let subs: Vec<Value> = w.rows(None, "project_subscriptions").into_iter().filter(|s| s["project_id"] == "s").collect();
    assert!(subs.iter().all(|s| s["user_id"] != w.mia.as_str() && s["user_id"] != w.gus.as_str()), "{subs:?}");
    w.one(&w.pia, "project_updates", "u", "create", json!({"project_id": "s", "body": format!("cc [@Mia](tangent://user/{})", w.mia)})).unwrap();
    w.one(&w.pia, "projects", "s", "update", json!({"status": "canceled", "description": "Dropped"})).unwrap();
    assert!(w.inbox(&w.mia).is_empty() && w.inbox(&w.gus).is_empty(), "outsiders hear nothing, not even a mention");
}

// MARK: PROJ-52 comments on updates

#[test]
fn comments_on_an_update_thread_and_notify_its_author_and_participants() {
    let w = world();
    w.one(&w.mia, "projects", "p", "create", json!({"name": "P", "team_ids": [w.tng]})).unwrap();
    w.one(&w.mia, "project_updates", "u", "create", json!({"project_id": "p", "body": "Week 1"})).unwrap();
    w.one(&w.owner, "comments", "c1", "create", json!({"project_update_id": "u", "body": "Looks good"})).unwrap();
    assert!(w.inbox(&w.mia).iter().any(|n| n.0 == "update_comment" && n.3 == "u" && n.2 == "p"), "the author hears");
    w.one(&w.adam, "comments", "c2", "create", json!({"project_update_id": "u", "body": format!("Agreed, [@Gus](tangent://user/{})", w.gus), "parent_id": "c1"})).unwrap();
    assert_eq!(w.kinds(&w.mia).iter().filter(|k| *k == "update_comment").count(), 2);
    assert!(w.kinds(&w.owner).contains(&"update_comment".to_string()), "an earlier commenter hears");
    assert_eq!(w.kinds(&w.gus), vec!["update_mention".to_string()], "a mention, once");
    let reply = w.rows(Some(&w.mia), "notifications").into_iter().find(|n| n["comment_id"] == "c2").unwrap();
    assert_eq!(reply["data"]["thread_id"], "c1", "a reply names its thread");
    // Only the author edits a comment; deleting the update takes comments and alerts with it.
    assert!(w.one(&w.mia, "comments", "c1", "update", json!({"body": "x"})).unwrap_err().contains("only the author"));
    w.one(&w.owner, "reactions", "r", "create", json!({"comment_id": "c1", "emoji": "👍"})).unwrap();
    w.one(&w.mia, "project_updates", "u", "delete", json!({})).unwrap();
    assert!(w.rows(None, "comments").is_empty() && w.rows(None, "reactions").is_empty());
    assert!(w.rows(None, "notifications").iter().all(|n| n["project_update_id"].is_null()));
}

// MARK: PROJ-53 reactions (the generic table ISS-31 reuses)

#[test]
fn reactions_are_one_per_person_target_and_emoji() {
    let w = world();
    w.one(&w.mia, "projects", "p", "create", json!({"name": "P", "team_ids": [w.tng]})).unwrap();
    w.one(&w.mia, "project_updates", "u", "create", json!({"project_id": "p"})).unwrap();
    w.one(&w.mia, "issues", "i", "create", json!({"team_id": w.tng, "title": "x"})).unwrap();
    w.one(&w.mia, "comments", "c", "create", json!({"issue_id": "i", "body": "x"})).unwrap();
    w.one(&w.owner, "reactions", "r1", "create", json!({"project_update_id": "u", "emoji": "👍"})).unwrap();
    assert!(w.one(&w.owner, "reactions", "r2", "create", json!({"project_update_id": "u", "emoji": "👍"})).unwrap_err().contains("already reacted"));
    w.one(&w.owner, "reactions", "r3", "create", json!({"project_update_id": "u", "emoji": "🎉"})).unwrap();
    w.one(&w.adam, "reactions", "r4", "create", json!({"project_update_id": "u", "emoji": "👍"})).unwrap();
    w.one(&w.owner, "reactions", "r5", "create", json!({"issue_id": "i", "emoji": "👍🏽"})).unwrap();
    w.one(&w.owner, "reactions", "r6", "create", json!({"comment_id": "c", "emoji": "❤️"})).unwrap();
    // A :shortcode: reaction names one of the workspace's custom emoji (comments.rs, ISS-32).
    w.store
        .with_conn(|c| {
            c.execute_batch(
                "INSERT INTO files (id, sha256, size, content_type, filename, created_at) VALUES ('f', 'x', 1, 'image/png', 'shipit.png', '2027-01-01T00:00:00.000Z');
                 INSERT INTO custom_emoji (id, name, file_id, created_at) VALUES ('e', 'shipit', 'f', '2027-01-01T00:00:00.000Z');",
            )
        })
        .unwrap();
    w.one(&w.owner, "reactions", "r7", "create", json!({"comment_id": "c", "emoji": ":shipit:"})).unwrap();
    for (data, why) in [
        (json!({"issue_id": "i", "comment_id": "c", "emoji": "👍"}), "exactly one"),
        (json!({"emoji": "👍"}), "exactly one"),
        (json!({"issue_id": "i", "emoji": "thumbsup"}), "one emoji"),
        (json!({"issue_id": "i", "emoji": "👍 👍"}), "one emoji"),
    ] {
        assert!(w.one(&w.owner, "reactions", "bad", "create", data).unwrap_err().contains(why), "{why}");
    }
    let r1 = w.row("reactions", "r1");
    assert_eq!((r1["user_id"].as_str(), r1["emoji"].as_str()), (Some(w.owner.as_str()), Some("👍")));
    assert!(w.one(&w.owner, "reactions", "r1", "update", json!({"emoji": "🎉"})).unwrap_err().contains("cannot be changed"));
    assert!(w.one(&w.mia, "reactions", "r1", "delete", json!({})).unwrap_err().contains("only the person"));
    w.one(&w.owner, "reactions", "r1", "delete", json!({})).unwrap();
    // The database itself refuses a duplicate even if validation were skipped.
    let dup = w.store.with_conn(|c| {
        c.execute("INSERT INTO reactions (id, emoji, user_id, project_update_id, created_at) VALUES ('d1', '🎉', ?1, 'u', 'x')", [&w.owner])
    });
    assert!(dup.is_err(), "the partial unique index holds");
    // Reactions go with their target.
    w.one(&w.mia, "comments", "c", "delete", json!({})).unwrap();
    assert!(w.row("reactions", "r6").is_null() && w.row("reactions", "r7").is_null());
    w.one(&w.mia, "issues", "i", "delete", json!({})).unwrap();
    assert!(w.row("reactions", "r5").is_null());
}

// MARK: PROJ-51 automatic progress summary

#[test]
fn each_update_summarises_progress_delay_lead_and_milestones_since_the_last() {
    let w = world();
    let st = states(&w, &w.tng);
    w.one(&w.owner, "projects", "p", "create", json!({"name": "P", "team_ids": [w.tng], "lead_id": w.mia, "target_date": "2027-03-01", "status": "started"})).unwrap();
    w.one(&w.owner, "milestones", "m1", "create", json!({"project_id": "p", "name": "Alpha", "target_date": "2027-02-01"})).unwrap();
    for (i, state) in ["completed", "unstarted", "unstarted", "started"].iter().enumerate() {
        w.one(&w.owner, "issues", &format!("i{i}"), "create", json!({"team_id": w.tng, "title": "x", "project_id": "p", "state_id": st[*state], "milestone_id": if i < 2 { json!("m1") } else { Value::Null }})).unwrap();
    }
    w.one(&w.owner, "issues", "cx", "create", json!({"team_id": w.tng, "title": "dropped", "project_id": "p", "state_id": st["canceled"]})).unwrap();
    w.one(&w.mia, "project_updates", "u1", "create", json!({"project_id": "p", "body": "Start"})).unwrap();
    let u1 = w.row("project_updates", "u1");
    assert_eq!(u1["snapshot"]["progress"], json!({"total": 4, "completed": 1, "started": 1, "percent": 25}), "canceled issues are out of scope");
    assert_eq!(u1["diff"]["since"], Value::Null);
    assert_eq!(u1["diff"]["progress"]["to"], 25);
    assert!(u1["diff"].get("milestones").is_none() && u1["diff"].get("target_date").is_none(), "the first update has progress only");

    // Two weeks later: more done, the target slips 14 days, a new lead, milestones change.
    w.store.set_now(Some(t0() + 14 * DAY_MS));
    w.one(&w.owner, "issues", "i1", "update", json!({"state_id": st["completed"]})).unwrap();
    w.one(&w.owner, "issues", "i4", "create", json!({"team_id": w.tng, "title": "new scope", "project_id": "p"})).unwrap();
    w.one(&w.owner, "projects", "p", "update", json!({"target_date": "2027-03-15", "lead_id": w.adam})).unwrap();
    w.one(&w.owner, "milestones", "m1", "update", json!({"name": "Alpha 1", "target_date": "2027-02-08"})).unwrap();
    w.one(&w.owner, "milestones", "m2", "create", json!({"project_id": "p", "name": "Beta"})).unwrap();
    w.one(&w.adam, "project_updates", "u2", "create", json!({"project_id": "p", "health": "at_risk"})).unwrap();
    let d = w.row("project_updates", "u2")["diff"].clone();
    assert_eq!(d["since"], u1["created_at"]);
    assert_eq!(d["progress"], json!({"from": 25, "to": 40, "completed": {"from": 1, "to": 2}, "scope": {"from": 4, "to": 5}}));
    assert_eq!(d["target_date"], json!({"from": "2027-03-01", "to": "2027-03-15", "delay_days": 14}));
    assert_eq!(d["lead"], json!({"from": w.mia, "to": w.adam}));
    let changes: Vec<(String, String)> = d["milestones"].as_array().unwrap().iter().map(|c| (c["name"].as_str().unwrap().into(), c["change"].as_str().unwrap().into())).collect();
    assert_eq!(
        changes,
        vec![("Alpha 1".into(), "renamed".into()), ("Alpha 1".into(), "target_date".into()), ("Alpha 1".into(), "completed".into()), ("Beta".into(), "added".into())]
    );
    // Removing a milestone shows up in the next one; editing an update never recomputes it.
    w.one(&w.owner, "milestones", "m2", "delete", json!({})).unwrap();
    w.one(&w.adam, "project_updates", "u3", "create", json!({"project_id": "p"})).unwrap();
    assert_eq!(w.row("project_updates", "u3")["diff"]["milestones"], json!([{"id": "m2", "name": "Beta", "change": "removed"}]));
    w.one(&w.adam, "project_updates", "u2", "update", json!({"body": "edited"})).unwrap();
    assert_eq!(w.row("project_updates", "u2")["diff"], d);
}

// MARK: PROJ-50 activity feed

#[tokio::test]
async fn the_activity_feed_lists_updates_dates_members_and_milestones() {
    let w = world();
    w.one(&w.owner, "projects", "p", "create", json!({"name": "P", "team_ids": [w.tng]})).unwrap();
    w.store.set_now(Some(t0() + HOUR));
    w.one(&w.owner, "projects", "p", "update", json!({"target_date": "2027-04-01", "start_date": "2027-01-04"})).unwrap();
    w.store.set_now(Some(t0() + 2 * HOUR));
    w.one(&w.mia, "projects", "p", "update", json!({"member_ids": [w.mia, w.adam], "lead_id": w.mia})).unwrap();
    w.store.set_now(Some(t0() + 3 * HOUR));
    w.one(&w.owner, "milestones", "m", "create", json!({"project_id": "p", "name": "Alpha"})).unwrap();
    w.store.set_now(Some(t0() + 4 * HOUR));
    w.one(&w.owner, "milestones", "m", "update", json!({"name": "Alpha 1", "target_date": "2027-02-01"})).unwrap();
    w.store.set_now(Some(t0() + 5 * HOUR));
    w.one(&w.mia, "project_updates", "u", "create", json!({"project_id": "p", "health": "at_risk"})).unwrap();
    w.store.set_now(Some(t0() + 6 * HOUR));
    w.one(&w.owner, "milestones", "m", "delete", json!({})).unwrap();
    w.one(&w.owner, "issues", "i", "create", json!({"team_id": w.tng, "title": "noise"})).unwrap();

    let (s, body) = w.http(&w.gus, "GET", "/api/projects/p/activity", None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let e = body["entries"].as_array().unwrap();
    let line = |e: &Value| -> String {
        match e["kind"].as_str().unwrap() {
            "changed" => format!("changed {}", e["field"].as_str().unwrap()),
            "milestone" => format!("milestone {} {}", e["action"].as_str().unwrap(), e["name"].as_str().unwrap()),
            "update" => format!("update {}", e["health"].as_str().unwrap()),
            k => k.to_string(),
        }
    };
    let lines: Vec<String> = e.iter().map(line).collect();
    assert_eq!(
        lines,
        vec![
            "created",
            "changed start_date",
            "changed target_date",
            "changed lead_id",
            "changed member_ids",
            "milestone added Alpha",
            "milestone renamed Alpha 1",
            "milestone target_date Alpha 1",
            "update at_risk",
            "milestone removed Alpha 1",
        ],
        "{e:#?}"
    );
    let members = e.iter().find(|x| x["field"] == "member_ids").unwrap();
    assert_eq!((members["from"].clone(), members["actor_id"].clone()), (json!([]), json!(w.mia)));
    assert_eq!(e.iter().find(|x| x["field"] == "target_date").unwrap()["to"], "2027-04-01");

    // A private team's project does not exist for outsiders.
    w.one(&w.pia, "projects", "s", "create", json!({"name": "S", "team_ids": [w.sec]})).unwrap();
    assert_eq!(w.http(&w.pia, "GET", "/api/projects/s/activity", None).await.0, StatusCode::OK);
    for u in [&w.mia, &w.gus, &w.adam] {
        assert_eq!(w.http(u, "GET", "/api/projects/s/activity", None).await.0, StatusCode::NOT_FOUND);
    }
}

// MARK: PROJ-55..57 reminders, the per-project schedule and staleness

#[tokio::test]
async fn reminders_follow_the_workspace_cadence_nudge_once_and_mark_staleness() {
    let w = world();
    // Only admins set the cadence; everyone reads it. The default is never.
    let (s, b) = w.http(&w.mia, "GET", "/api/workspace/update-reminders", None).await;
    assert_eq!((s, b["weeks"].as_i64()), (StatusCode::OK, Some(0)));
    assert_eq!(w.http(&w.mia, "PUT", "/api/workspace/update-reminders", Some(json!({"weeks": 1, "day": 5, "hour": 9}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.http(&w.adam, "PUT", "/api/workspace/update-reminders", Some(json!({"weeks": 9}))).await.0, StatusCode::BAD_REQUEST);

    // Created Monday 2027-01-04 10:00, started, led by Mia; a planned project with a lead too.
    w.one(&w.owner, "projects", "p", "create", json!({"name": "Live", "team_ids": [w.tng], "lead_id": w.mia, "status": "started"})).unwrap();
    w.one(&w.owner, "projects", "q", "create", json!({"name": "Later", "team_ids": [w.tng], "lead_id": w.mia, "status": "planned"})).unwrap();
    assert!(w.store.tick().unwrap().iter().all(|o| o.entity != "notifications"), "no schedule, no reminders");
    assert!(w.row("projects", "p")["update_staleness"].is_null());

    let (s, b) = w.http(&w.adam, "PUT", "/api/workspace/update-reminders", Some(json!({"weeks": 1, "day": 5, "hour": 9}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(w.row("projects", "p")["update_staleness"], "current", "staleness follows the new cadence at once");
    let reminders = |w: &W| w.rows(Some(&w.mia), "notifications").into_iter().filter(|n| n["kind"] == "update_reminder").collect::<Vec<_>>();
    // A full week after creation, the first Friday 09:00 is 2027-01-15.
    let friday = days_from_civil(2027, 1, 15) * DAY_MS + 9 * HOUR;
    w.store.set_now(Some(friday - 1));
    w.store.tick().unwrap();
    assert!(reminders(&w).is_empty());
    w.store.set_now(Some(friday));
    w.store.tick().unwrap();
    let r = reminders(&w);
    assert_eq!(r.len(), 1);
    assert_eq!((r[0]["project_id"].as_str(), r[0]["data"]["follow_up"].as_bool(), r[0]["actor_id"].is_null()), (Some("p"), Some(false), true));
    assert_eq!(w.row("projects", "p")["update_staleness"], "overdue");
    assert!(w.store.tick().unwrap().is_empty(), "a second tick at the same time changes nothing");
    // A day later, one nudge; then nothing more for that due date.
    w.store.set_now(Some(friday + DAY_MS));
    w.store.tick().unwrap();
    let r = reminders(&w);
    assert_eq!(r.len(), 2);
    assert!(r.iter().any(|n| n["data"]["follow_up"] == true));
    w.store.set_now(Some(friday + 2 * DAY_MS));
    assert!(w.store.tick().unwrap().is_empty());
    // After the grace period the health turns to "missing".
    w.store.set_now(Some(friday + 3 * DAY_MS));
    w.store.tick().unwrap();
    assert_eq!(w.row("projects", "p")["update_staleness"], "missing");
    assert!(w.rows(Some(&w.mia), "notifications").iter().all(|n| n["project_id"] != "q"), "planned projects are not reminded");

    // Posting an update clears it at once, and the next reminder waits a full period.
    w.one(&w.mia, "project_updates", "u", "create", json!({"project_id": "p"})).unwrap();
    assert_eq!(w.row("projects", "p")["update_staleness"], "current");
    w.store.set_now(Some(friday + 7 * DAY_MS));
    w.store.tick().unwrap();
    assert_eq!(reminders(&w).len(), 2, "the update covered this week");
    w.store.set_now(Some(friday + 14 * DAY_MS));
    w.store.tick().unwrap();
    assert_eq!(reminders(&w).len(), 3);

    // PROJ-56: a project can opt out, or keep its own cadence.
    w.one(&w.owner, "projects", "p", "update", json!({"update_schedule": {"weeks": 0}})).unwrap();
    assert!(w.row("projects", "p")["update_staleness"].is_null());
    w.store.set_now(Some(friday + 28 * DAY_MS));
    w.store.tick().unwrap();
    assert_eq!(reminders(&w).len(), 3, "never means never");
    assert!(w.one(&w.owner, "projects", "p", "update", json!({"update_schedule": {"weeks": 1, "day": 9}})).unwrap_err().contains("day must be"));
    w.one(&w.owner, "projects", "p", "update", json!({"update_schedule": {"weeks": 2, "day": 1, "hour": 8}})).unwrap();
    assert_eq!(w.row("projects", "p")["update_schedule"], json!({"weeks": 2, "day": 1, "hour": 8}));
    w.store.tick().unwrap();
    let r = reminders(&w);
    assert_eq!(r.len(), 4, "its own cadence is overdue at once");
    let due = r.iter().map(|n| n["data"]["due_at"].as_str().unwrap().to_string()).max().unwrap();
    let due_ms = tangent_server::time::parse_ts(&due).unwrap();
    assert_eq!(tangent_server::time::weekday(due_ms.div_euclid(DAY_MS)), 1, "on Mondays");
    assert_eq!(due_ms.rem_euclid(DAY_MS), 8 * HOUR, "at 08:00");
    // Back to the workspace's.
    w.one(&w.owner, "projects", "p", "update", json!({"update_schedule": null})).unwrap();
    assert!(w.row("projects", "p")["update_schedule"].is_null());
    // The change is in the audit log.
    let audited: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type = 'workspace.update_reminders_changed'", [], |r| r.get(0))).unwrap();
    assert_eq!(audited, 1);
    let _ = (&w.pia, &w.sec);
}

// MARK: the GraphQL API keeps working with comments that are not on an issue

#[tokio::test]
async fn api_key_clients_list_update_comments_with_no_issue_and_never_a_private_one() {
    let w = world();
    w.one(&w.mia, "projects", "p", "create", json!({"name": "Public", "team_ids": [w.tng]})).unwrap();
    w.one(&w.mia, "project_updates", "u", "create", json!({"project_id": "p", "body": "Week 1"})).unwrap();
    w.one(&w.owner, "comments", "c-upd", "create", json!({"project_update_id": "u", "body": "On an update"})).unwrap();
    w.one(&w.mia, "issues", "i", "create", json!({"team_id": w.tng, "title": "x"})).unwrap();
    w.one(&w.mia, "comments", "c-iss", "create", json!({"issue_id": "i", "body": "On an issue"})).unwrap();
    w.one(&w.pia, "projects", "s", "create", json!({"name": "Secret", "team_ids": [w.sec]})).unwrap();
    w.one(&w.pia, "project_updates", "su", "create", json!({"project_id": "s"})).unwrap();
    w.one(&w.pia, "comments", "c-sec", "create", json!({"project_update_id": "su", "body": "Classified"})).unwrap();

    let gql = |user: &str| {
        let key = tangent_server::compat::create_personal_key(&w.store, user, "test").unwrap();
        let router = w.router.clone();
        async move {
            let body = json!({"query": "{ comments { nodes { id body issueId issue { id } url } } }"}).to_string();
            let req = Request::post("/graphql").header("content-type", "application/json").header("authorization", key).body(Body::from(body)).unwrap();
            let res = router.oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            serde_json::from_slice::<Value>(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
        }
    };
    let body = gql(&w.mia).await;
    assert!(body.get("errors").is_none(), "{body}");
    let nodes = body["data"]["comments"]["nodes"].as_array().unwrap().clone();
    let upd = nodes.iter().find(|n| n["id"] == "c-upd").expect("the update comment is listed");
    assert!(upd["issue"].is_null() && upd["issueId"].is_null(), "no issue, and no error: {upd}");
    assert!(upd["url"].as_str().is_some_and(|u| u.ends_with("#comment-c-upd")));
    assert_eq!(nodes.iter().find(|n| n["id"] == "c-iss").unwrap()["issue"]["id"], "i");
    for outsider in [&w.mia, &w.gus] {
        let body = gql(outsider).await;
        assert!(!body["data"]["comments"]["nodes"].as_array().unwrap().iter().any(|n| n["id"] == "c-sec"), "a private update's comment leaked");
    }
    let body = gql(&w.pia).await;
    assert!(body["data"]["comments"]["nodes"].as_array().unwrap().iter().any(|n| n["id"] == "c-sec"));
}

// MARK: PROJ-58 latest update date

/// The project row carries when its most recent update was posted, which the latest-update
/// filter reads: it moves with each new update, is not touched by an edit, and falls back to
/// the update before (or none) when the newest is deleted. Reactions and comments on an update
/// do not count as updates.
#[test]
fn the_project_row_carries_its_latest_update_date() {
    let w = world();
    w.one(&w.mia, "projects", "p", "create", json!({"name": "Sync", "team_ids": [w.tng], "status": "started"})).unwrap();
    assert!(w.row("projects", "p")["last_update_at"].is_null(), "never updated");
    w.store.set_now(Some(t0()));
    w.one(&w.mia, "project_updates", "u1", "create", json!({"project_id": "p", "body": "One"})).unwrap();
    let first = w.row("project_updates", "u1")["created_at"].clone();
    assert_eq!(w.row("projects", "p")["last_update_at"], first);

    w.store.set_now(Some(t0() + 10 * DAY_MS));
    w.one(&w.mia, "project_updates", "u2", "create", json!({"project_id": "p", "health": "at_risk", "body": "Two"})).unwrap();
    let second = w.row("project_updates", "u2")["created_at"].clone();
    assert_ne!(first, second);
    assert_eq!(w.row("projects", "p")["last_update_at"], second, "the newest update's time");

    w.store.set_now(Some(t0() + 12 * DAY_MS));
    w.one(&w.mia, "project_updates", "u1", "update", json!({"body": "One, edited"})).unwrap();
    w.one(&w.adam, "reactions", "r", "create", json!({"project_update_id": "u1", "emoji": "👍"})).unwrap();
    w.one(&w.adam, "comments", "c", "create", json!({"project_update_id": "u1", "body": "Nice"})).unwrap();
    assert_eq!(w.row("projects", "p")["last_update_at"], second, "edits, reactions and comments are not new updates");

    w.one(&w.mia, "project_updates", "u2", "delete", json!({})).unwrap();
    assert_eq!(w.row("projects", "p")["last_update_at"], first, "back to the update before");
    w.one(&w.mia, "project_updates", "u1", "delete", json!({})).unwrap();
    assert!(w.row("projects", "p")["last_update_at"].is_null());
}
