//! Issue relations, milestones, project links and labels, favorites and reply threads.

use serde_json::{Value, json};
use tangent_server::store::{Mutation, Op};
use tangent_server::{Store, schema, seed};

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
    store.mutate(actor, None, &[mutation(entity, id, kind, data)]).map_err(|e| e.message)
}

fn setup() -> (Store, String, String) {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "eng", "Engineering", "#123").unwrap();
    (store, admin, team)
}

fn rows(store: &Store, entity: &str) -> Vec<Value> {
    store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().clone()
}

fn row(store: &Store, entity: &str, id: &str) -> Value {
    rows(store, entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
}

fn issue(store: &Store, actor: &str, team: &str, id: &str) {
    one(store, actor, "issues", id, "create", json!({"team_id": team, "title": id})).unwrap();
}

fn mention(user: &str) -> String {
    format!("[@Someone](tangent://user/{user}) have a look")
}

/// Notifications for `user`, as (kind, comment_id).
fn inbox(store: &Store, user: &str) -> Vec<(String, String)> {
    store.bootstrap_for(user).unwrap()["entities"]["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| (n["kind"].as_str().unwrap().to_string(), n["comment_id"].as_str().unwrap_or_default().to_string()))
        .collect()
}

fn delete_ops(ops: &[Op], entity: &str) -> Vec<String> {
    ops.iter().filter(|o| o.entity == entity && o.kind == "delete").map(|o| o.id.clone()).collect()
}

// MARK: relations

#[test]
fn relations_validate_and_cascade_with_either_issue() {
    let (store, admin, team) = setup();
    for id in ["a", "b", "c"] {
        issue(&store, &admin, &team, id);
    }
    let ops = one(&store, &admin, "issue_relations", "r1", "create", json!({"issue_id": "a", "related_issue_id": "b", "type": "blocks"})).unwrap();
    assert_eq!(ops[0].data.as_ref().unwrap()["creator_id"], admin.as_str(), "the server sets the creator");

    for (data, msg) in [
        (json!({"issue_id": "a", "related_issue_id": "a", "type": "related"}), "itself"),
        (json!({"issue_id": "a", "related_issue_id": "b", "type": "blocks"}), "already"),
        (json!({"issue_id": "a", "related_issue_id": "b", "type": "parent"}), "relation type"),
        (json!({"issue_id": "a", "related_issue_id": "nope", "type": "related"}), "does not exist"),
    ] {
        let err = one(&store, &admin, "issue_relations", "rx", "create", data).unwrap_err();
        assert!(err.contains(msg), "{err} should mention {msg}");
    }
    // The reverse "blocks" is a different relation; "related" is the same both ways.
    one(&store, &admin, "issue_relations", "r2", "create", json!({"issue_id": "b", "related_issue_id": "a", "type": "blocks"})).unwrap();
    one(&store, &admin, "issue_relations", "r3", "create", json!({"issue_id": "a", "related_issue_id": "c", "type": "related"})).unwrap();
    let err = one(&store, &admin, "issue_relations", "r4", "create", json!({"issue_id": "c", "related_issue_id": "a", "type": "related"})).unwrap_err();
    assert!(err.contains("already"), "{err}");
    one(&store, &admin, "issue_relations", "r5", "create", json!({"issue_id": "c", "related_issue_id": "b", "type": "duplicate"})).unwrap();
    assert!(one(&store, &admin, "issue_relations", "r5", "update", json!({"type": "related"})).unwrap_err().contains("cannot be changed"));

    // Deleting "a" removes relations where it is either side; "c duplicates b" stays.
    let ops = one(&store, &admin, "issues", "a", "delete", json!({})).unwrap();
    let mut gone = delete_ops(&ops, "issue_relations");
    gone.sort();
    assert_eq!(gone, ["r1", "r2", "r3"]);
    assert_eq!(rows(&store, "issue_relations").len(), 1);
    one(&store, &admin, "issue_relations", "r5", "delete", json!({})).unwrap();
    assert!(rows(&store, "issue_relations").is_empty());
}

// MARK: milestones

#[test]
fn milestones_belong_to_the_issue_project_and_clear_when_it_changes() {
    let (store, admin, team) = setup();
    one(&store, &admin, "projects", "p1", "create", json!({"name": "One"})).unwrap();
    one(&store, &admin, "projects", "p2", "create", json!({"name": "Two"})).unwrap();
    one(&store, &admin, "milestones", "m1", "create", json!({"project_id": "p1", "name": "Alpha", "target_date": "2027-01-31"})).unwrap();
    one(&store, &admin, "milestones", "m2", "create", json!({"project_id": "p1", "name": "Beta"})).unwrap();
    one(&store, &admin, "milestones", "m3", "create", json!({"project_id": "p2", "name": "Other"})).unwrap();
    let (m1, m2) = (row(&store, "milestones", "m1"), row(&store, "milestones", "m2"));
    assert!(m2["sort_order"].as_f64() > m1["sort_order"].as_f64(), "new milestones go last in their project");
    assert!(m2["description"].is_null() && m2["target_date"].is_null());
    assert!(one(&store, &admin, "milestones", "mx", "create", json!({"project_id": "p1", "name": "X", "target_date": "soon"})).unwrap_err().contains("YYYY-MM-DD"));
    assert!(one(&store, &admin, "milestones", "m1", "update", json!({"project_id": "p2"})).unwrap_err().contains("cannot move"));

    // Milestone without project, or from another project, is refused.
    let err = one(&store, &admin, "issues", "i1", "create", json!({"team_id": team, "title": "I", "milestone_id": "m1"})).unwrap_err();
    assert!(err.contains("needs a project"), "{err}");
    let err = one(&store, &admin, "issues", "i1", "create", json!({"team_id": team, "title": "I", "project_id": "p2", "milestone_id": "m1"})).unwrap_err();
    assert!(err.contains("another project"), "{err}");
    one(&store, &admin, "issues", "i1", "create", json!({"team_id": team, "title": "I", "project_id": "p1", "milestone_id": "m1"})).unwrap();
    assert!(one(&store, &admin, "issues", "i1", "update", json!({"milestone_id": "m3"})).unwrap_err().contains("another project"));
    one(&store, &admin, "issues", "i1", "update", json!({"milestone_id": "m2"})).unwrap();

    // Moving the issue to another project clears the milestone in the same op.
    let ops = one(&store, &admin, "issues", "i1", "update", json!({"project_id": "p2"})).unwrap();
    let op = ops.iter().find(|o| o.entity == "issues" && o.id == "i1").unwrap();
    assert_eq!(op.data.as_ref().unwrap()["project_id"], "p2");
    assert!(op.data.as_ref().unwrap()["milestone_id"].is_null());
    // Moving to a project and a milestone of it together works.
    one(&store, &admin, "issues", "i1", "update", json!({"project_id": "p1", "milestone_id": "m1"})).unwrap();
    one(&store, &admin, "issues", "i1", "update", json!({"title": "Renamed"})).unwrap();
    assert_eq!(row(&store, "issues", "i1")["milestone_id"], "m1", "unrelated edits keep the milestone");
    one(&store, &admin, "issues", "i1", "update", json!({"project_id": null})).unwrap();
    assert!(row(&store, "issues", "i1")["milestone_id"].is_null(), "clearing the project clears the milestone");

    // Deleting a milestone clears it on issues; deleting a project removes its milestones.
    one(&store, &admin, "issues", "i1", "update", json!({"project_id": "p1", "milestone_id": "m1"})).unwrap();
    let ops = one(&store, &admin, "milestones", "m1", "delete", json!({})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "issues" && o.data.as_ref().unwrap()["milestone_id"].is_null()));
    one(&store, &admin, "issues", "i1", "update", json!({"milestone_id": "m2"})).unwrap();
    one(&store, &admin, "projects", "p1", "update", json!({"deleted_at": "now"})).unwrap();
    let ops = one(&store, &admin, "projects", "p1", "delete", json!({})).unwrap();
    assert_eq!(delete_ops(&ops, "milestones"), ["m2"]);
    let i1 = row(&store, "issues", "i1");
    assert!(i1["milestone_id"].is_null() && i1["project_id"].is_null());
}

// MARK: project links and labels

#[test]
fn project_links_labels_and_icon() {
    let (store, admin, _) = setup();
    one(&store, &admin, "project_labels", "pl1", "create", json!({"name": "Platform", "color": "#123456"})).unwrap();
    one(&store, &admin, "project_labels", "pl2", "create", json!({"name": "Client"})).unwrap();
    assert!(one(&store, &admin, "project_labels", "pl3", "create", json!({"name": "  "})).unwrap_err().contains("blank"));

    one(&store, &admin, "projects", "p1", "create", json!({"name": "One", "icon": "🚀", "label_ids": ["pl1", "pl2", "pl1"]})).unwrap();
    let p = row(&store, "projects", "p1");
    assert_eq!(p["icon"], "🚀");
    assert_eq!(p["label_ids"], json!(["pl1", "pl2"]), "deduplicated");
    assert!(one(&store, &admin, "projects", "p1", "update", json!({"label_ids": ["nope"]})).unwrap_err().contains("does not exist"));
    one(&store, &admin, "projects", "p1", "update", json!({"icon": "arrow.triangle.2.circlepath"})).unwrap();
    assert_eq!(row(&store, "projects", "p1")["icon"], "arrow.triangle.2.circlepath");
    one(&store, &admin, "projects", "p2", "create", json!({"name": "Two"})).unwrap();
    assert_eq!(row(&store, "projects", "p2")["label_ids"], json!([]), "defaults to an empty list");

    // Deleting a project label removes it from projects, recorded as an op.
    let ops = one(&store, &admin, "project_labels", "pl1", "delete", json!({})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "projects" && o.id == "p1" && o.data.as_ref().unwrap()["label_ids"] == json!(["pl2"])));
    assert_eq!(row(&store, "projects", "p1")["label_ids"], json!(["pl2"]));

    one(&store, &admin, "project_links", "l1", "create", json!({"project_id": "p1", "label": "Spec", "url": "https://example.com/spec"})).unwrap();
    one(&store, &admin, "project_links", "l2", "create", json!({"project_id": "p1", "url": "https://example.com/figma"})).unwrap();
    let l2 = row(&store, "project_links", "l2");
    assert_eq!(l2["label"], "https://example.com/figma", "a link without a label shows its URL");
    assert!(l2["sort_order"].as_f64() > row(&store, "project_links", "l1")["sort_order"].as_f64());
    assert!(one(&store, &admin, "project_links", "l3", "create", json!({"project_id": "p1", "url": "not a url"})).unwrap_err().contains("absolute URL"));
    assert!(one(&store, &admin, "project_links", "l3", "create", json!({"project_id": "nope", "url": "https://x.y"})).unwrap_err().contains("project"));
    one(&store, &admin, "project_links", "l1", "update", json!({"label": "Protocol spec"})).unwrap();
    one(&store, &admin, "projects", "p1", "update", json!({"deleted_at": "now"})).unwrap();
    let ops = one(&store, &admin, "projects", "p1", "delete", json!({})).unwrap();
    let mut gone = delete_ops(&ops, "project_links");
    gone.sort();
    assert_eq!(gone, ["l1", "l2"]);
}

#[test]
fn deleting_an_issue_label_removes_it_from_issues() {
    let (store, admin, team) = setup();
    one(&store, &admin, "labels", "bug", "create", json!({"name": "Bug"})).unwrap();
    one(&store, &admin, "labels", "ux", "create", json!({"name": "UX"})).unwrap();
    one(&store, &admin, "issues", "i1", "create", json!({"team_id": team, "title": "I", "label_ids": ["bug", "ux"]})).unwrap();
    let ops = one(&store, &admin, "labels", "bug", "delete", json!({})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "issues" && o.id == "i1"));
    assert_eq!(row(&store, "issues", "i1")["label_ids"], json!(["ux"]));
}

// MARK: favorites

#[test]
fn favorites_are_private_unique_and_follow_their_target() {
    let (store, alice, team) = setup();
    let bob = store.create_user("Bob", None, "#111").unwrap();
    issue(&store, &alice, &team, "i1");
    let ops = one(&store, &alice, "favorites", "f1", "create", json!({"kind": "issue", "target_id": "i1"})).unwrap();
    assert_eq!(ops[0].data.as_ref().unwrap()["user_id"], alice.as_str(), "user_id defaults to the caller");
    one(&store, &alice, "favorites", "f2", "create", json!({"kind": "page", "target_id": "inbox", "user_id": alice})).unwrap();
    one(&store, &bob, "favorites", "fb", "create", json!({"kind": "issue", "target_id": "i1"})).unwrap();

    for (data, msg) in [
        (json!({"kind": "issue", "target_id": "i1"}), "already a favorite"),
        (json!({"kind": "issue", "target_id": "missing"}), "does not exist"),
        (json!({"kind": "doc", "target_id": "x"}), "favorite kind"),
        (json!({"kind": "page", "target_id": "mine", "user_id": bob}), "your own"),
    ] {
        let err = one(&store, &alice, "favorites", "fx", "create", data).unwrap_err();
        assert!(err.contains(msg), "{err} should mention {msg}");
    }

    // Private: Bob sees only his own, in bootstrap and in the op log.
    let mine: Vec<String> =
        store.bootstrap_for(&bob).unwrap()["entities"]["favorites"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(mine, ["fb"]);
    let seen: Vec<String> = store.ops_for(0, 1000, &bob).unwrap().into_iter().filter(|o| o.entity == "favorites").map(|o| o.id).collect();
    assert_eq!(seen, ["fb"]);

    // Other people's favorites behave as if they did not exist.
    assert!(one(&store, &bob, "favorites", "f1", "update", json!({"sort_order": 9.0})).unwrap_err().contains("does not exist"));
    assert!(one(&store, &bob, "favorites", "f1", "delete", json!({})).unwrap_err().contains("does not exist"));
    one(&store, &alice, "favorites", "f1", "update", json!({"sort_order": 9.0})).unwrap();
    assert!(one(&store, &alice, "favorites", "f1", "update", json!({"target_id": "other"})).unwrap_err().contains("cannot change"));

    // Deleting the issue drops both users' favorites of it; each delete goes only to its owner.
    let ops = one(&store, &alice, "issues", "i1", "delete", json!({})).unwrap();
    let mut gone = delete_ops(&ops, "favorites");
    gone.sort();
    assert_eq!(gone, ["f1", "fb"]);
    let bob_sees: Vec<String> = store.ops_for(0, 1000, &bob).unwrap().into_iter().filter(|o| o.entity == "favorites" && o.kind == "delete").map(|o| o.id).collect();
    assert_eq!(bob_sees, ["fb"]);
    assert_eq!(rows(&store, "favorites").len(), 1, "the page favorite stays");

    // A private view of someone else cannot be a favorite.
    one(&store, &bob, "views", "v1", "create", json!({"name": "Mine"})).unwrap();
    assert!(one(&store, &alice, "favorites", "fv", "create", json!({"kind": "view", "target_id": "v1"})).unwrap_err().contains("does not exist"));
    one(&store, &bob, "favorites", "fv", "create", json!({"kind": "view", "target_id": "v1"})).unwrap();
}

// MARK: threads

#[test]
fn replies_are_one_level_on_the_same_issue_and_delete_with_their_root() {
    let (store, admin, team) = setup();
    issue(&store, &admin, &team, "i1");
    issue(&store, &admin, &team, "i2");
    one(&store, &admin, "comments", "root", "create", json!({"issue_id": "i1", "body": "Root"})).unwrap();
    one(&store, &admin, "comments", "r1", "create", json!({"issue_id": "i1", "body": "Reply", "parent_id": "root"})).unwrap();
    one(&store, &admin, "comments", "r2", "create", json!({"issue_id": "i1", "body": "Reply 2", "parent_id": "root"})).unwrap();
    for (data, msg) in [
        (json!({"issue_id": "i1", "body": "x", "parent_id": "r1"}), "top-level"),
        (json!({"issue_id": "i2", "body": "x", "parent_id": "root"}), "another issue"),
        (json!({"issue_id": "i1", "body": "x", "parent_id": "nope"}), "does not exist"),
    ] {
        let err = one(&store, &admin, "comments", "cx", "create", data).unwrap_err();
        assert!(err.contains(msg), "{err} should mention {msg}");
    }
    assert!(one(&store, &admin, "comments", "r1", "update", json!({"parent_id": null})).unwrap_err().contains("threads"));
    one(&store, &admin, "comments", "r1", "update", json!({"body": "Edited", "parent_id": "root"})).unwrap();

    let ops = one(&store, &admin, "comments", "root", "delete", json!({})).unwrap();
    let gone = delete_ops(&ops, "comments");
    assert_eq!(gone.len(), 3, "root and both replies, each deleted once: {gone:?}");
    assert!(rows(&store, "thread_subscriptions").is_empty(), "thread subscriptions go with the thread");

    // Deleting the issue deletes every comment exactly once, replies included.
    one(&store, &admin, "comments", "root2", "create", json!({"issue_id": "i2", "body": "Root"})).unwrap();
    one(&store, &admin, "comments", "r3", "create", json!({"issue_id": "i2", "body": "Reply", "parent_id": "root2"})).unwrap();
    let ops = one(&store, &admin, "issues", "i2", "delete", json!({})).unwrap();
    let mut gone = delete_ops(&ops, "comments");
    gone.sort();
    assert_eq!(gone, ["r3", "root2"]);
}

#[test]
fn thread_following_and_reply_notifications() {
    let (store, author, team) = setup();
    let follower = store.create_user("Follower", None, "#111").unwrap(); // follows the issue
    let replier = store.create_user("Replier", None, "#222").unwrap();
    let outsider = store.create_user("Outsider", None, "#333").unwrap();
    let both = store.create_user("Both", None, "#444").unwrap(); // follows issue and thread
    issue(&store, &author, &team, "i1");
    for u in [&follower, &both] {
        one(&store, u, "issue_subscriptions", &format!("s-{u}"), "create", json!({"issue_id": "i1"})).unwrap();
    }

    // A top-level comment: its author follows the thread.
    one(&store, &author, "comments", "root", "create", json!({"issue_id": "i1", "body": "Root"})).unwrap();
    let thread_of = |u: &str| -> Vec<String> {
        store.bootstrap_for(u).unwrap()["entities"]["thread_subscriptions"].as_array().unwrap().iter().map(|t| t["comment_id"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(thread_of(&author), ["root"]);
    one(&store, &both, "thread_subscriptions", "ts-both", "create", json!({"comment_id": "root"})).unwrap();
    assert!(one(&store, &both, "thread_subscriptions", "ts-2", "create", json!({"comment_id": "root"})).unwrap_err().contains("already"));
    assert!(one(&store, &both, "thread_subscriptions", "ts-3", "create", json!({"comment_id": "root", "user_id": outsider})).unwrap_err().contains("your own"));

    // A reply that mentions the outsider (who follows nothing).
    let before = |u: &str| inbox(&store, u).len();
    let (n_follower, n_both, n_author) = (before(&follower), before(&both), before(&author));
    let ops = one(&store, &replier, "comments", "r1", "create", json!({"issue_id": "i1", "parent_id": "root", "body": mention(&outsider)})).unwrap();
    // The outsider: a mention, a thread subscription, no issue subscription.
    assert_eq!(inbox(&store, &outsider), [("mention".to_string(), "r1".to_string())]);
    assert_eq!(thread_of(&outsider), ["root"]);
    assert!(!rows(&store, "issue_subscriptions").iter().any(|s| s["user_id"] == outsider.as_str()));
    // The replier now follows the thread and is not notified about their own reply.
    assert_eq!(thread_of(&replier), ["root"]);
    assert!(inbox(&store, &replier).is_empty());
    // Issue follower, thread author and someone following both: exactly one notification each.
    assert_eq!(inbox(&store, &follower).len(), n_follower + 1);
    assert_eq!(inbox(&store, &author).len(), n_author + 1);
    assert_eq!(inbox(&store, &both).len(), n_both + 1, "following issue and thread still means one notification");
    // Notifications carry the reply and its thread.
    let n = ops.iter().find(|o| o.entity == "notifications" && o.data.as_ref().unwrap()["user_id"] == follower.as_str()).unwrap();
    let d = n.data.as_ref().unwrap();
    assert_eq!((d["kind"].as_str(), d["comment_id"].as_str()), (Some("comment"), Some("r1")));
    assert_eq!(d["data"]["thread_id"], "root");

    // A mention in a reply of someone who already follows the issue adds no thread subscription.
    one(&store, &replier, "comments", "r2", "create", json!({"issue_id": "i1", "parent_id": "root", "body": mention(&follower)})).unwrap();
    assert!(thread_of(&follower).is_empty());
    assert_eq!(inbox(&store, &follower).last().unwrap(), &("mention".to_string(), "r2".to_string()), "a mention, not also a comment notification");

    // A mention in a top-level comment still subscribes to the whole issue.
    let late = store.create_user("Late", None, "#555").unwrap();
    one(&store, &author, "comments", "c2", "create", json!({"issue_id": "i1", "body": mention(&late)})).unwrap();
    assert!(rows(&store, "issue_subscriptions").iter().any(|s| s["user_id"] == late.as_str()));

    // Unfollowing the thread stops reply notifications; thread subscriptions are private.
    let ts = store.bootstrap_for(&outsider).unwrap()["entities"]["thread_subscriptions"][0]["id"].as_str().unwrap().to_string();
    assert!(one(&store, &author, "thread_subscriptions", &ts, "delete", json!({})).unwrap_err().contains("does not exist"));
    one(&store, &outsider, "thread_subscriptions", &ts, "delete", json!({})).unwrap();
    let n_outsider = inbox(&store, &outsider).len();
    one(&store, &replier, "comments", "r3", "create", json!({"issue_id": "i1", "parent_id": "root", "body": "More"})).unwrap();
    assert_eq!(inbox(&store, &outsider).len(), n_outsider);
    assert!(store.ops_for(0, 5000, &follower).unwrap().iter().all(|o| o.entity != "thread_subscriptions" || o.audience.as_deref() == Some(follower.as_str())));
    // Following a reply means following its thread.
    one(&store, &outsider, "thread_subscriptions", "ts-o", "create", json!({"comment_id": "r3"})).unwrap();
    assert_eq!(row(&store, "thread_subscriptions", "ts-o")["comment_id"], "root");
}

// MARK: schema

#[test]
fn new_entities_are_synced_and_old_databases_gain_the_new_columns() {
    // A database with the original table shapes: open it with the plain migrations first.
    let dir = std::env::temp_dir().join(format!("tangent-structure-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(schema::MIGRATIONS).unwrap();
    }
    let store = Store::open(path.to_str().unwrap()).unwrap();
    let cols = |table: &str| -> Vec<String> {
        store.with_conn(|c| {
            let mut s = c.prepare(&format!("SELECT name FROM pragma_table_info('{table}')")).unwrap();
            s.query_map([], |r| r.get(0)).unwrap().collect::<Result<Vec<String>, _>>().unwrap()
        })
    };
    assert!(cols("issues").contains(&"milestone_id".to_string()));
    assert!(cols("comments").contains(&"parent_id".to_string()));
    assert!(cols("projects").contains(&"label_ids".to_string()));
    let admin = store.create_user("Admin", None, "#000").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "eng", "Engineering", "#123").unwrap();
    one(&store, &admin, "projects", "p1", "create", json!({"name": "P"})).unwrap();
    one(&store, &admin, "milestones", "m1", "create", json!({"project_id": "p1", "name": "M"})).unwrap();
    one(&store, &admin, "issues", "i1", "create", json!({"team_id": team, "title": "I", "project_id": "p1", "milestone_id": "m1"})).unwrap();
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);

    // Every new entity is in bootstrap, and the demo seed fills them.
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    seed::demo(&store, &admin).unwrap();
    let boot = store.bootstrap_for(&admin).unwrap();
    let e = &boot["entities"];
    assert_eq!(e["milestones"].as_array().unwrap().len(), 2);
    assert_eq!(e["project_links"].as_array().unwrap().len(), 1);
    assert_eq!(e["project_labels"].as_array().unwrap().len(), 2);
    assert_eq!(e["issue_relations"][0]["type"], "blocks");
    assert!(e["comments"].as_array().unwrap().iter().any(|c| c["parent_id"].is_string()), "a demo reply");
    assert!(e["issues"].as_array().unwrap().iter().any(|i| i["milestone_id"].is_string()));
    assert!(e["projects"].as_array().unwrap().iter().all(|p| p["icon"].is_string() && p["label_ids"].is_array()));
    assert!(e["favorites"].is_array() && e["thread_subscriptions"].is_array());
}

#[test]
fn only_authors_edit_and_only_authors_or_admins_delete_comments() {
    let (store, admin, team) = setup();
    tangent_server::auth::set_role(&store, &admin, "admin").unwrap();
    let author = store.create_user("Author", None, "#111").unwrap();
    let other = store.create_user("Other", None, "#222").unwrap();
    tangent_server::auth::set_role(&store, &other, "member").unwrap();
    issue(&store, &author, &team, "i1");
    one(&store, &author, "comments", "c1", "create", json!({"issue_id": "i1", "body": "First"})).unwrap();
    one(&store, &author, "comments", "c2", "create", json!({"issue_id": "i1", "body": "Second"})).unwrap();

    // Editing: the author only.
    assert!(one(&store, &other, "comments", "c1", "update", json!({"body": "Hijacked"})).unwrap_err().contains("only the author"));
    one(&store, &author, "comments", "c1", "update", json!({"body": "First, revised"})).unwrap();
    let c1 = rows(&store, "comments").into_iter().find(|c| c["id"] == "c1").unwrap();
    assert_eq!(c1["body"], "First, revised");
    assert!(c1["updated_at"].as_str().is_some());

    // Deleting: the author, or an admin; not another member.
    assert!(one(&store, &other, "comments", "c1", "delete", json!({})).unwrap_err().contains("author or an admin"));
    one(&store, &author, "comments", "c1", "delete", json!({})).unwrap();
    one(&store, &admin, "comments", "c2", "delete", json!({})).unwrap();
    assert!(rows(&store, "comments").is_empty());

    // Cascades are not blocked: an author deletes their thread with someone else's reply in it,
    // and a member deletes an issue that carries other people's comments.
    one(&store, &author, "comments", "t1", "create", json!({"issue_id": "i1", "body": "Thread"})).unwrap();
    one(&store, &other, "comments", "t1r", "create", json!({"issue_id": "i1", "parent_id": "t1", "body": "Reply"})).unwrap();
    one(&store, &author, "comments", "t1", "delete", json!({})).unwrap();
    assert!(rows(&store, "comments").is_empty(), "the reply went with its thread");
    issue(&store, &author, &team, "i2");
    one(&store, &author, "comments", "c3", "create", json!({"issue_id": "i2", "body": "On i2"})).unwrap();
    one(&store, &other, "issues", "i2", "delete", json!({})).unwrap();
    assert!(rows(&store, "comments").is_empty(), "the issue's comments went with it");
}
