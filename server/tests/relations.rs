//! Relations and the sub-issue tree (`relations.rs`): references become related links,
//! resolved blockers turn into related links, the parent/child status sync team settings, and
//! what a new sub-issue inherits from its parent.

use serde_json::{Value, json};
use tangent_server::store::relations::{IssueRef, issue_refs};
use tangent_server::store::{Mutation, Op};
use tangent_server::{Store, auth, schema, seed};

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
    store.mutate(actor, None, &[mutation(entity, id, kind, data)]).map_err(|e| e.message)
}

fn rows(store: &Store, entity: &str) -> Vec<Value> {
    store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().clone()
}

fn row(store: &Store, entity: &str, id: &str) -> Value {
    rows(store, entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
}

/// Team ENG with the default workflow: (store, admin, team, state id by name).
fn setup() -> (Store, String, String, impl Fn(&str) -> String) {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    let (team, states) = seed::create_team(&store, &admin, "ENG", "Engineering", "#123").unwrap();
    let state = move |name: &str| states.iter().find(|(n, _)| n == name).unwrap().1.clone();
    (store, admin, team, state)
}

fn issue(store: &Store, actor: &str, team: &str, id: &str, extra: Value) {
    let mut data = json!({"team_id": team, "title": id});
    for (k, v) in extra.as_object().unwrap() {
        data[k] = v.clone();
    }
    one(store, actor, "issues", id, "create", data).unwrap();
}

/// Relations as (from, to, type), sorted.
fn relations(store: &Store) -> Vec<(String, String, String)> {
    let mut out: Vec<_> = rows(store, "issue_relations")
        .iter()
        .map(|r| (r["issue_id"].as_str().unwrap().to_string(), r["related_issue_id"].as_str().unwrap().to_string(), r["type"].as_str().unwrap().to_string()))
        .collect();
    out.sort();
    out
}

fn rel(a: &str, b: &str, ty: &str) -> (String, String, String) {
    (a.into(), b.into(), ty.into())
}

fn state_of(store: &Store, issue: &str) -> String {
    row(store, "issues", issue)["state_id"].as_str().unwrap().to_string()
}

// MARK: references (EDIT-21, PROP-18)

#[test]
fn issue_references_are_found_outside_code() {
    let refs = issue_refs(
        "Fixes ENG-12 and (ENG-3), see [the spec](https://t.example/issue/ENG-4) and tangent://issue/ENG-5.\n\
         Not these: eng-6, XENG-7x, ENG-, MY_ENG-8, `ENG-9`, ENG-10a\n\
         ```\nENG-11\n```\n\
         Again ENG-12, by id tangent://issue/0b9d3c1e-aaaa and a key with digits A1-2.",
    );
    let id = |k: &str, n: i64| IssueRef::Identifier(k.into(), n);
    let mut want = vec![id("ENG", 12), id("ENG", 3), id("ENG", 4), id("ENG", 5), IssueRef::Id("0b9d3c1e-aaaa".into()), id("A1", 2)];
    let mut got = refs.clone();
    let key = |r: &IssueRef| format!("{r:?}");
    got.sort_by_key(key);
    want.sort_by_key(key);
    assert_eq!(got, want, "each reference once; nothing in code, lower case or inside a longer word");
    assert_eq!(refs.len(), 6);
}

#[test]
fn mentions_in_descriptions_and_comments_record_related_links() {
    let (store, admin, team, _) = setup();
    for id in ["a", "b", "c", "d"] {
        issue(&store, &admin, &team, id, json!({})); // ENG-1 … ENG-4
    }
    // A new issue that mentions two others (one in code, which does not count) and itself.
    issue(&store, &admin, &team, "x", json!({"description": "Follows ENG-1, see `ENG-2`; this is ENG-5"}));
    assert_eq!(relations(&store), vec![rel("x", "a", "related")]);
    let r = &rows(&store, "issue_relations")[0];
    assert_eq!(r["creator_id"], admin.as_str(), "the writer is the creator");

    // Editing the description: only references the edit adds count.
    one(&store, &admin, "issues", "x", "update", json!({"description": "Follows ENG-1 and ENG-2"})).unwrap();
    assert_eq!(relations(&store), vec![rel("x", "a", "related"), rel("x", "b", "related")]);

    // Someone removes the auto link; an unrelated edit does not bring it back.
    let ab = rows(&store, "issue_relations").into_iter().find(|r| r["related_issue_id"] == "b").unwrap();
    one(&store, &admin, "issue_relations", ab["id"].as_str().unwrap(), "delete", json!({})).unwrap();
    one(&store, &admin, "issues", "x", "update", json!({"description": "Follows ENG-1 and ENG-2 (typo fixed)"})).unwrap();
    assert_eq!(relations(&store), vec![rel("x", "a", "related")]);

    // A comment, by link and by id; issues already linked any way are left alone.
    one(&store, &admin, "issue_relations", "blk", "create", json!({"issue_id": "c", "related_issue_id": "x", "type": "blocks"})).unwrap();
    one(&store, &admin, "comments", "c1", "create", json!({"issue_id": "x", "body": "Blocked by ENG-3, also [this](tangent://issue/d)"})).unwrap();
    assert_eq!(relations(&store), vec![rel("c", "x", "blocks"), rel("x", "a", "related"), rel("x", "d", "related")]);
    // Editing the comment to add another reference links it too.
    one(&store, &admin, "comments", "c1", "update", json!({"body": "Blocked by ENG-3, also [this](tangent://issue/d) and ENG-2"})).unwrap();
    assert!(relations(&store).contains(&rel("x", "b", "related")));

    // A former team key still resolves.
    one(&store, &admin, "teams", &team, "update", json!({"key": "CORE"})).unwrap();
    issue(&store, &admin, &team, "y", json!({"description": "Old key: ENG-4; unknown: ENG-99, NOPE-1"}));
    assert!(relations(&store).contains(&rel("y", "d", "related")));
    assert_eq!(relations(&store).iter().filter(|r| r.0 == "y").count(), 1);
}

#[test]
fn links_to_private_issues_stay_with_people_who_see_both() {
    let store = Store::open_memory().unwrap();
    let owner = store.create_user("Owner", None, "#000").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let member = store.create_user("Mia", None, "#111").unwrap(); // in PUB, not in SEC
    let guest = store.create_user("Gus", None, "#222").unwrap();
    auth::set_role(&store, &guest, "guest").unwrap();
    let (public, _) = seed::create_team(&store, &owner, "PUB", "Public", "#000").unwrap();
    let (secret, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    one(&store, &owner, "teams", &secret, "update", json!({"private": true})).unwrap();
    for (i, user) in [&member, &guest].into_iter().enumerate() {
        one(&store, &owner, "team_members", &format!("tm{i}"), "create", json!({"team_id": public, "user_id": user})).unwrap();
    }
    issue(&store, &owner, &secret, "s", json!({})); // SEC-1
    issue(&store, &owner, &public, "p", json!({})); // PUB-1
    let seq = store.ops_since(0, 100_000).unwrap().last().unwrap().seq;

    // The owner sees both teams: the mention links them.
    one(&store, &owner, "comments", "c1", "create", json!({"issue_id": "p", "body": "Root cause is SEC-1"})).unwrap();
    assert_eq!(relations(&store), vec![rel("p", "s", "related")]);
    for viewer in [&member, &guest] {
        let boot = store.bootstrap_for(viewer).unwrap();
        assert_eq!(boot["entities"]["issue_relations"].as_array().unwrap().len(), 0, "the link stays hidden from people who don't see SEC");
        let ops = store.ops_for(seq, 1000, viewer).unwrap();
        assert!(ops.iter().all(|o| o.entity != "issue_relations"), "and never reaches them as an op");
        assert!(ops.iter().any(|o| o.entity == "comments"), "while the comment itself does");
    }
    assert_eq!(store.bootstrap_for(&owner).unwrap()["entities"]["issue_relations"].as_array().unwrap().len(), 1);

    // Someone outside SEC who mentions SEC-1 links nothing, and cannot link it by hand either.
    one(&store, &member, "comments", "c2", "create", json!({"issue_id": "p", "body": "Is SEC-1 related? tangent://issue/s"})).unwrap();
    issue(&store, &member, &public, "q", json!({"description": "Like SEC-1"}));
    assert_eq!(relations(&store), vec![rel("p", "s", "related")]);
    let err = one(&store, &member, "issue_relations", "r9", "create", json!({"issue_id": "q", "related_issue_id": "s", "type": "related"})).unwrap_err();
    assert!(err.contains("access") || err.contains("does not exist"), "{err}");
    assert_eq!(relations(&store), vec![rel("p", "s", "related")]);
    // Same-team links still show to the team's guest.
    one(&store, &member, "issue_relations", "r10", "create", json!({"issue_id": "q", "related_issue_id": "p", "type": "blocks"})).unwrap();
    assert_eq!(store.bootstrap_for(&guest).unwrap()["entities"]["issue_relations"].as_array().unwrap().len(), 1);
}

// MARK: resolved blockers (PROP-19)

#[test]
fn a_resolved_blocker_becomes_a_related_link() {
    let (store, admin, team, state) = setup();
    for id in ["a", "b", "c", "d", "e", "f", "g"] {
        issue(&store, &admin, &team, id, json!({}));
    }
    one(&store, &admin, "issue_relations", "ab", "create", json!({"issue_id": "a", "related_issue_id": "b", "type": "blocks"})).unwrap();
    one(&store, &admin, "issue_relations", "ba", "create", json!({"issue_id": "b", "related_issue_id": "c", "type": "blocks"})).unwrap();
    // Moving to a started status changes nothing; completing turns the link into "related".
    one(&store, &admin, "issues", "a", "update", json!({"state_id": state("In Progress")})).unwrap();
    assert_eq!(row(&store, "issue_relations", "ab")["type"], "blocks");
    let ops = one(&store, &admin, "issues", "a", "update", json!({"state_id": state("Done")})).unwrap();
    assert_eq!(row(&store, "issue_relations", "ab")["type"], "related", "same relation, now related");
    assert!(ops.iter().any(|o| o.entity == "issue_relations" && o.id == "ab" && o.data.as_ref().unwrap()["type"] == "related"), "synced as an op");
    assert_eq!(row(&store, "issue_relations", "ba")["type"], "blocks", "relations the issue does not start stay");

    // Canceling resolves too; a pair that is already related loses the blocks link instead.
    one(&store, &admin, "issue_relations", "cd", "create", json!({"issue_id": "c", "related_issue_id": "d", "type": "blocks"})).unwrap();
    one(&store, &admin, "issue_relations", "dc", "create", json!({"issue_id": "d", "related_issue_id": "c", "type": "related"})).unwrap();
    one(&store, &admin, "issues", "c", "update", json!({"state_id": state("Canceled")})).unwrap();
    assert!(row(&store, "issue_relations", "cd").is_null());
    assert_eq!(row(&store, "issue_relations", "dc")["type"], "related");

    // Marking a blocker as a duplicate moves it to Duplicate, which resolves it as well.
    one(&store, &admin, "issue_relations", "ef", "create", json!({"issue_id": "e", "related_issue_id": "f", "type": "blocks"})).unwrap();
    one(&store, &admin, "issue_relations", "eg", "create", json!({"issue_id": "e", "related_issue_id": "g", "type": "duplicate"})).unwrap();
    assert_eq!(state_of(&store, "e"), state("Duplicate"));
    assert_eq!(row(&store, "issue_relations", "ef")["type"], "related");
    assert_eq!(row(&store, "issue_relations", "eg")["type"], "duplicate");

    // Reopening does not bring the block back.
    one(&store, &admin, "issues", "a", "update", json!({"state_id": state("Todo")})).unwrap();
    assert_eq!(row(&store, "issue_relations", "ab")["type"], "related");
}

// MARK: parent/child status sync (PROP-34)

#[test]
fn team_settings_close_parents_and_children() {
    let (store, admin, team, state) = setup();
    let tree = |p: &str, kids: &[&str]| {
        issue(&store, &admin, &team, p, json!({}));
        for k in kids {
            issue(&store, &admin, &team, k, json!({"parent_id": p}));
        }
    };
    tree("p", &["p1", "p2"]);
    // Both settings are off by default: nothing moves.
    assert_eq!(row(&store, "teams", &team)["auto_close_parent"], false);
    one(&store, &admin, "issues", "p1", "update", json!({"state_id": state("Done")})).unwrap();
    one(&store, &admin, "issues", "p2", "update", json!({"state_id": state("Done")})).unwrap();
    assert_eq!(state_of(&store, "p"), state("Todo"));

    one(&store, &admin, "teams", &team, "update", json!({"auto_close_parent": true})).unwrap();
    tree("q", &["q1", "q2", "q3"]);
    one(&store, &admin, "issues", "q1", "update", json!({"state_id": state("Done")})).unwrap();
    one(&store, &admin, "issues", "q2", "update", json!({"state_id": state("Canceled")})).unwrap();
    assert_eq!(state_of(&store, "q"), state("Todo"), "q3 is still open");
    let ops = one(&store, &admin, "issues", "q3", "update", json!({"state_id": state("Done")})).unwrap();
    assert_eq!(state_of(&store, "q"), state("Done"), "the last child finishing closes the parent");
    assert!(row(&store, "issues", "q")["completed_at"].is_string());
    assert!(ops.iter().any(|o| o.entity == "issues" && o.id == "q" && o.mutation_id.as_deref() == Some("m-q3")), "in the same batch");
    // All children canceled: the parent is canceled (never the reserved Duplicate status).
    tree("r", &["r1"]);
    one(&store, &admin, "issues", "r1", "update", json!({"state_id": state("Canceled")})).unwrap();
    assert_eq!(state_of(&store, "r"), state("Canceled"));
    // Through two levels: a grandchild closing closes its parent, which closes the grandparent.
    tree("g", &["g1"]);
    issue(&store, &admin, &team, "g11", json!({"parent_id": "g1"}));
    one(&store, &admin, "issues", "g11", "update", json!({"state_id": state("Done")})).unwrap();
    assert_eq!((state_of(&store, "g1"), state_of(&store, "g")), (state("Done"), state("Done")));

    one(&store, &admin, "teams", &team, "update", json!({"auto_close_parent": false, "auto_close_children": true})).unwrap();
    tree("s", &["s1", "s2", "s3"]);
    issue(&store, &admin, &team, "s11", json!({"parent_id": "s1"}));
    one(&store, &admin, "issues", "s2", "update", json!({"state_id": state("Canceled")})).unwrap();
    one(&store, &admin, "issues", "s3", "update", json!({"state_id": state("In Progress")})).unwrap();
    one(&store, &admin, "issues", "s", "update", json!({"state_id": state("Done")})).unwrap();
    assert_eq!(state_of(&store, "s1"), state("Done"));
    assert_eq!(state_of(&store, "s11"), state("Done"), "down the whole tree");
    assert_eq!(state_of(&store, "s2"), state("Canceled"), "closed children keep their status");
    assert_eq!(state_of(&store, "s3"), state("Done"));
    // Canceling a parent cancels its open children; so does marking it a duplicate.
    tree("t", &["t1"]);
    one(&store, &admin, "issues", "t", "update", json!({"state_id": state("Canceled")})).unwrap();
    assert_eq!(state_of(&store, "t1"), state("Canceled"));
    tree("u", &["u1"]);
    one(&store, &admin, "issue_relations", "ud", "create", json!({"issue_id": "u", "related_issue_id": "t", "type": "duplicate"})).unwrap();
    assert_eq!((state_of(&store, "u"), state_of(&store, "u1")), (state("Duplicate"), state("Canceled")));

    // Both on: closing one child of two does not close its sibling through the parent.
    one(&store, &admin, "teams", &team, "update", json!({"auto_close_parent": true})).unwrap();
    tree("v", &["v1", "v2"]);
    one(&store, &admin, "issues", "v1", "update", json!({"state_id": state("Done")})).unwrap();
    assert_eq!((state_of(&store, "v"), state_of(&store, "v2")), (state("Todo"), state("Todo")));
    one(&store, &admin, "issues", "v2", "update", json!({"state_id": state("Done")})).unwrap();
    assert_eq!(state_of(&store, "v"), state("Done"));
}

// MARK: inherited properties (PROP-32)

#[test]
fn new_sub_issues_inherit_from_their_parent_but_not_labels() {
    let (store, admin, team, _) = setup();
    let other = store.create_user("Other", None, "#111").unwrap();
    one(&store, &admin, "teams", &team, "update", json!({"cycles_enabled": true})).unwrap();
    let cycle = rows(&store, "cycles").into_iter().find(|c| c["team_id"] == team.as_str()).unwrap()["id"].as_str().unwrap().to_string();
    one(&store, &admin, "projects", "proj", "create", json!({"name": "Launch", "team_ids": [team]})).unwrap();
    one(&store, &admin, "labels", "bug", "create", json!({"name": "Bug", "team_id": team})).unwrap();
    issue(&store, &admin, &team, "parent", json!({"priority": 2, "project_id": "proj", "cycle_id": cycle, "assignee_id": admin, "label_ids": ["bug"]}));

    // Only team, title and parent: the rest comes from the parent, labels excepted.
    issue(&store, &admin, &team, "kid", json!({"parent_id": "parent"}));
    let kid = row(&store, "issues", "kid");
    assert_eq!((kid["priority"].clone(), kid["project_id"].clone(), kid["cycle_id"].clone()), (json!(2), json!("proj"), json!(cycle)));
    assert_eq!(kid["assignee_id"], admin.as_str(), "the parent is mine, so is the child");
    assert_eq!(kid["label_ids"], json!([]), "labels are never copied");

    // Someone else creating a sub-issue: not assigned to the parent's owner.
    issue(&store, &other, &team, "kid2", json!({"parent_id": "parent"}));
    assert!(row(&store, "issues", "kid2")["assignee_id"].is_null());
    assert_eq!(row(&store, "issues", "kid2")["priority"], 2);

    // What the creator sends wins, including an explicit "none".
    issue(&store, &admin, &team, "kid3", json!({"parent_id": "parent", "priority": 0, "project_id": null, "cycle_id": null, "assignee_id": null}));
    let kid3 = row(&store, "issues", "kid3");
    assert_eq!(kid3["priority"], 0);
    assert!(kid3["project_id"].is_null() && kid3["cycle_id"].is_null() && kid3["assignee_id"].is_null());

    // A child in another team keeps the project but not the parent's team cycle.
    let (ops_team, _) = seed::create_team(&store, &admin, "OPS", "Ops", "#456").unwrap();
    issue(&store, &admin, &ops_team, "kid4", json!({"parent_id": "parent"}));
    let kid4 = row(&store, "issues", "kid4");
    assert_eq!(kid4["project_id"], "proj");
    assert!(kid4["cycle_id"].is_null(), "cycles belong to one team");
}

// MARK: upgrade

#[test]
fn older_databases_gain_the_sync_settings_switched_off() {
    let dir = std::env::temp_dir().join(format!("tangent-relations-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.db");
    {
        // The original table shapes, with a team and a blocked issue already in them.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(schema::MIGRATIONS).unwrap();
        conn.execute_batch(
            "INSERT INTO users (id, name, color, created_at) VALUES ('u', 'Admin', '#000', '2026-01-01T00:00:00.000Z');
             INSERT INTO teams (id, key, name, created_at) VALUES ('t', 'OLD', 'Old', '2026-01-01T00:00:00.000Z');
             INSERT INTO workflow_states (id, team_id, name, type, position) VALUES ('todo', 't', 'Todo', 'unstarted', 0), ('done', 't', 'Done', 'completed', 1);",
        )
        .unwrap();
    }
    let store = Store::open(path.to_str().unwrap()).unwrap();
    let team = row(&store, "teams", "t");
    assert_eq!((team["auto_close_parent"].clone(), team["auto_close_children"].clone()), (json!(false), json!(false)));
    // The old team works with the new rules.
    one(&store, "u", "issues", "a", "create", json!({"team_id": "t", "title": "a"})).unwrap();
    one(&store, "u", "issues", "b", "create", json!({"team_id": "t", "title": "b", "description": "after OLD-1"})).unwrap();
    assert_eq!(relations(&store), vec![rel("b", "a", "related")]);
    one(&store, "u", "teams", "t", "update", json!({"auto_close_parent": true})).unwrap();
    one(&store, "u", "issues", "c", "create", json!({"team_id": "t", "title": "c", "parent_id": "a"})).unwrap();
    one(&store, "u", "issues", "c", "update", json!({"state_id": "done"})).unwrap();
    assert_eq!(row(&store, "issues", "a")["state_id"], "done");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

// MARK: client batches the server must accept (PROP-33, PROP-35, PROP-36)

#[test]
fn promote_duplicate_and_reparent_batches_apply_in_one_go() {
    let (store, admin, team, state) = setup();
    one(&store, &admin, "teams", &team, "update", json!({"auto_close_parent": true})).unwrap();
    issue(&store, &admin, &team, "par", json!({"priority": 2, "description": "The plan"}));
    issue(&store, &admin, &team, "c1", json!({"parent_id": "par"}));
    issue(&store, &admin, &team, "g1", json!({"parent_id": "c1"}));

    // Duplicate with children (what the app sends): explicit values, the copy of a child under
    // the parent's copy, created in the same batch.
    let dup = |id: &str, parent: Option<&str>| {
        let mut d = json!({"team_id": team, "title": id, "state_id": state("Todo"), "priority": 2, "label_ids": [],
                           "assignee_id": null, "project_id": null, "cycle_id": null});
        if let Some(p) = parent {
            d["parent_id"] = json!(p);
        }
        mutation("issues", &format!("copy-{id}"), "create", d)
    };
    store.mutate(&admin, None, &[dup("par", None), dup("c1", Some("copy-par")), dup("g1", Some("copy-c1"))]).unwrap();
    assert_eq!(row(&store, "issues", "copy-g1")["parent_id"], "copy-c1");

    // Promote: a project and every issue of the tree flat in it, one batch.
    let ops = store
        .mutate(
            &admin,
            None,
            &[
                mutation("projects", "proj", "create", json!({"name": "par", "description": "The plan", "team_ids": [team], "status": "planned", "priority": 2})),
                mutation("issues", "par", "update", json!({"project_id": "proj", "parent_id": null, "milestone_id": null})),
                mutation("issues", "c1", "update", json!({"project_id": "proj", "parent_id": null, "milestone_id": null})),
                mutation("issues", "g1", "update", json!({"project_id": "proj", "parent_id": null, "milestone_id": null})),
            ],
        )
        .unwrap();
    for id in ["par", "c1", "g1"] {
        let i = row(&store, "issues", id);
        assert_eq!((i["project_id"].clone(), i["parent_id"].clone()), (json!("proj"), Value::Null), "{id} is a flat project issue");
    }
    assert!(ops.iter().any(|o| o.entity == "projects" && o.id == "proj"));
    // Flat now: closing the former child no longer closes the former parent.
    one(&store, &admin, "issues", "c1", "update", json!({"state_id": state("Done")})).unwrap();
    assert_eq!(state_of(&store, "par"), state("Todo"));

    // Bulk attach under a parent, then detach.
    store
        .mutate(&admin, None, &[mutation("issues", "c1", "update", json!({"parent_id": "par"})), mutation("issues", "g1", "update", json!({"parent_id": "par"}))])
        .unwrap();
    assert_eq!(rows(&store, "issues").iter().filter(|i| i["parent_id"] == "par").count(), 2);
    one(&store, &admin, "issues", "g1", "update", json!({"state_id": state("Done")})).unwrap();
    assert_eq!(state_of(&store, "par"), state("Done"), "both attached children done closes the parent");
    let err = one(&store, &admin, "issues", "par", "update", json!({"parent_id": "g1"})).unwrap_err();
    assert!(err.contains("loop"), "{err}");
    // Detach: a standalone issue again, no longer counted under the parent.
    one(&store, &admin, "issues", "g1", "update", json!({"parent_id": null})).unwrap();
    assert!(row(&store, "issues", "g1")["parent_id"].is_null());
    assert_eq!(rows(&store, "issues").iter().filter(|i| i["parent_id"] == "par").count(), 1);
}

// MARK: wave 3 fixes

/// Notifications of `kind` a user has about `issue`.
fn notes(store: &Store, user: &str, kind: &str, issue: &str) -> usize {
    store.bootstrap_for(user).unwrap()["entities"]["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["kind"] == kind && n["issue_id"] == issue)
        .count()
}

#[test]
fn issues_the_server_closes_notify_their_subscribers() {
    let (store, admin, team, state) = setup();
    let watcher = store.create_user("Wes", None, "#111").unwrap();
    one(&store, &admin, "teams", &team, "update", json!({"auto_close_parent": true, "auto_close_children": true})).unwrap();
    // Wes creates the issues, so he follows them; Admin does the closing.
    issue(&store, &watcher, &team, "p", json!({}));
    issue(&store, &watcher, &team, "k", json!({"parent_id": "p"}));
    one(&store, &admin, "issues", "k", "update", json!({"state_id": state("Done")})).unwrap();
    assert_eq!(state_of(&store, "p"), state("Done"));
    assert_eq!(notes(&store, &watcher, "status", "p"), 1, "the parent closed by the server notifies its follower");

    issue(&store, &watcher, &team, "q", json!({}));
    issue(&store, &watcher, &team, "q1", json!({"parent_id": "q"}));
    issue(&store, &watcher, &team, "q2", json!({"parent_id": "q"}));
    one(&store, &admin, "issues", "q", "update", json!({"state_id": state("Canceled")})).unwrap();
    assert_eq!((state_of(&store, "q1"), state_of(&store, "q2")), (state("Canceled"), state("Canceled")));
    assert_eq!(notes(&store, &watcher, "status", "q1"), 1, "children closed with their parent notify too");
    assert_eq!(notes(&store, &watcher, "status", "q2"), 1);
    assert_eq!(notes(&store, &admin, "status", "q1"), 0, "never the person acting");
}

#[test]
fn the_parent_is_checked_again_when_its_children_change() {
    let (store, admin, team, state) = setup();
    let tree = |p: &str, kids: &[(&str, &str)]| {
        issue(&store, &admin, &team, p, json!({}));
        for (k, s) in kids {
            issue(&store, &admin, &team, k, json!({"parent_id": p, "state_id": state(s)}));
        }
    };
    // Switch off: nothing moves however the tree changes.
    tree("o", &[("o1", "Done"), ("o2", "Todo")]);
    one(&store, &admin, "issues", "o2", "update", json!({"parent_id": null})).unwrap();
    assert_eq!(state_of(&store, "o"), state("Todo"));

    one(&store, &admin, "teams", &team, "update", json!({"auto_close_parent": true})).unwrap();
    // Detaching the last open child leaves only finished ones: the parent closes.
    tree("a", &[("a1", "Done"), ("a2", "Todo")]);
    let ops = one(&store, &admin, "issues", "a2", "update", json!({"parent_id": null})).unwrap();
    assert_eq!(state_of(&store, "a"), state("Done"));
    assert!(ops.iter().any(|o| o.entity == "issues" && o.id == "a" && o.mutation_id.as_deref() == Some("m-a2")), "in the same batch");

    // Re-parenting the open child elsewhere: the old parent closes, the new one stays open.
    tree("b", &[("b1", "Canceled"), ("b2", "Todo")]);
    tree("c", &[("c1", "Done")]);
    one(&store, &admin, "issues", "b2", "update", json!({"parent_id": "c"})).unwrap();
    assert_eq!(state_of(&store, "b"), state("Canceled"), "only canceled children left: canceled");
    assert_eq!(state_of(&store, "c"), state("Todo"), "c now has an open child");

    // Deleting the last open child.
    tree("d", &[("d1", "Done"), ("d2", "Todo")]);
    one(&store, &admin, "issues", "d2", "delete", json!({})).unwrap();
    assert_eq!(state_of(&store, "d"), state("Done"));

    // Attaching a finished issue to a parent whose children are all finished (or that has none).
    tree("e", &[]);
    issue(&store, &admin, &team, "x", json!({"state_id": state("Done")}));
    one(&store, &admin, "issues", "x", "update", json!({"parent_id": "e"})).unwrap();
    assert_eq!(state_of(&store, "e"), state("Done"));

    // A bulk attach of a finished and an open issue, in one batch, leaves the parent open,
    // whatever the order.
    tree("f", &[]);
    issue(&store, &admin, &team, "y", json!({"state_id": state("Done")}));
    issue(&store, &admin, &team, "z", json!({}));
    store
        .mutate(&admin, None, &[mutation("issues", "y", "update", json!({"parent_id": "f"})), mutation("issues", "z", "update", json!({"parent_id": "f"}))])
        .unwrap();
    assert_eq!(state_of(&store, "f"), state("Todo"));

    // A new finished sub-issue (a copied tree, say) does not close its parent by itself.
    tree("h", &[("h1", "Done")]);
    assert_eq!(state_of(&store, "h"), state("Todo"));

    // A parent left with no children stays as it is.
    tree("g", &[("g1", "Todo")]);
    one(&store, &admin, "issues", "g1", "update", json!({"parent_id": null})).unwrap();
    assert_eq!(state_of(&store, "g"), state("Todo"));
}

#[test]
fn standard_names_with_numbers_are_not_issue_references() {
    assert_eq!(issue_refs("UTF-8, SHA-256, ISO-8601, CVE-2024-1234, RFC-9110, MD-5, AES-128 and X-1"), vec![IssueRef::Identifier("X".into(), 1)]);
    // An explicit link always counts.
    assert_eq!(issue_refs("tangent://issue/SHA-256"), vec![IssueRef::Identifier("SHA".into(), 256)]);
}

/// PROP-18: a hyphenated term whose prefix happens to be a team key (`ES-6 compliance` with a
/// team keyed ES) links only when that issue exists in that team, and never from code or URLs.
#[test]
fn hyphenated_terms_link_only_to_issues_that_exist_and_never_from_code_or_urls() {
    let (store, admin, team, _) = setup();
    let (es, _) = seed::create_team(&store, &admin, "ES", "Enterprise sales", "#456").unwrap();
    issue(&store, &admin, &es, "es1", json!({})); // ES-1; there is no ES-6
    issue(&store, &admin, &es, "es2", json!({})); // ES-2
    issue(&store, &admin, &es, "es3", json!({})); // ES-3

    // `ES-6 compliance`: no ES-6 exists, so only the real ES-1 links.
    issue(&store, &admin, &team, "n", json!({"description": "ES-6 compliance is due; tracked in ES-1."}));
    assert_eq!(relations(&store), vec![rel("n", "es1", "related")]);

    // Inside a URL (bare, autolinked or a Markdown link's address) an existing issue's identifier
    // is part of an address, not a mention. Code never counts.
    issue(&store, &admin, &team, "u", json!({"description": "Spec: https://standards.example/ES-2 and <https://w.example/ES-2>, \
        [the draft](https://docs.example/drafts/ES-2), www.example.org/ES-2, `ES-3`\n```\nES-3\n```"}));
    assert!(relations(&store).iter().all(|r| r.0 != "u"), "{:?}", relations(&store));
    assert_eq!(
        issue_refs("see https://standards.example/ES-2, [x](https://docs.example/ES-2) and http://a.example/p?id=ES-2"),
        vec![]
    );
    assert_eq!(issue_refs("Überprüfung: ES-2 → https://ä.example/ES-3 ✓ ES-1"), vec![IssueRef::Identifier("ES".into(), 2), IssueRef::Identifier("ES".into(), 1)]);
    // The link text of a Markdown link is still text; an issue URL (`/issue/ES-2`) still counts.
    assert_eq!(issue_refs("[ES-2](https://docs.example/x)"), vec![IssueRef::Identifier("ES".into(), 2)]);
    assert_eq!(issue_refs("fixed in https://tangent.example/issue/ES-3."), vec![IssueRef::Identifier("ES".into(), 3)]);
    issue(&store, &admin, &team, "v", json!({"description": "Moved to https://tangent.example/issue/ES-3"}));
    assert_eq!(relations(&store).iter().filter(|r| r.0 == "v").collect::<Vec<_>>(), vec![&rel("v", "es3", "related")]);
    // A previous key still resolves, but only to an issue that exists.
    one(&store, &admin, "teams", &es, "update", json!({"key": "ENT"})).unwrap();
    issue(&store, &admin, &team, "w", json!({"description": "ES-2 and ES-6 compliance"}));
    assert_eq!(relations(&store).iter().filter(|r| r.0 == "w").collect::<Vec<_>>(), vec![&rel("w", "es2", "related")]);
}

#[test]
fn older_cross_team_relation_ops_are_scoped_to_people_who_see_both() {
    let dir = std::env::temp_dir().join(format!("tangent-relations-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.db");
    let (public, member, guest, owner);
    {
        let store = Store::open(path.to_str().unwrap()).unwrap();
        owner = store.create_user("Owner", None, "#000").unwrap();
        auth::set_role(&store, &owner, "owner").unwrap();
        member = store.create_user("Mia", None, "#111").unwrap();
        guest = store.create_user("Gus", None, "#222").unwrap();
        auth::set_role(&store, &guest, "guest").unwrap();
        let (p, _) = seed::create_team(&store, &owner, "PUB", "Public", "#000").unwrap();
        let (secret, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
        public = p;
        one(&store, &owner, "teams", &secret, "update", json!({"private": true})).unwrap();
        for (i, user) in [&member, &guest].into_iter().enumerate() {
            one(&store, &owner, "team_members", &format!("tm{i}"), "create", json!({"team_id": public, "user_id": user})).unwrap();
        }
        issue(&store, &owner, &public, "p", json!({}));
        issue(&store, &owner, &secret, "s", json!({}));
        // The public issue starts the relation; then it is removed again (a delete op).
        one(&store, &owner, "issue_relations", "r1", "create", json!({"issue_id": "p", "related_issue_id": "s", "type": "blocks"})).unwrap();
        one(&store, &owner, "issue_relations", "r2", "create", json!({"issue_id": "p", "related_issue_id": "s", "type": "related"})).unwrap();
        one(&store, &owner, "issue_relations", "r2", "delete", json!({})).unwrap();
    }
    {
        // What a database written before the AllOf scope holds: the issue's team only.
        let conn = rusqlite::Connection::open(&path).unwrap();
        let old = serde_json::to_string(&vec![public.clone()]).unwrap();
        let n = conn.execute("UPDATE ops SET scope = ?1 WHERE entity = 'issue_relations'", [&old]).unwrap();
        // A database from before this upgrade has not recorded it as applied.
        conn.execute("DELETE FROM applied_upgrades WHERE name = 'rescope_relation_ops'", []).unwrap();
        assert_eq!(n, 3);
    }
    let relation_ops = |store: &Store, viewer: &str| store.ops_for(0, 100_000, viewer).unwrap().into_iter().filter(|o| o.entity == "issue_relations").count();
    let store = Store::open(path.to_str().unwrap()).unwrap();
    for viewer in [&member, &guest] {
        assert_eq!(relation_ops(&store, viewer), 0, "older relation ops to a private issue never reach someone outside its team");
    }
    assert_eq!(relation_ops(&store, &owner), 3, "someone who sees both still gets them");
    drop(store);
    // Opening again changes nothing.
    let store = Store::open(path.to_str().unwrap()).unwrap();
    assert_eq!(relation_ops(&store, &member), 0);
    assert_eq!(relation_ops(&store, &owner), 3);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

// MARK: personal settings that follow the person (PROP-37)

#[test]
fn sub_issue_list_settings_are_private_to_their_owner_and_sync() {
    let store = Store::open_memory().unwrap();
    let owner = store.create_user("Owner", None, "#000").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let mia = store.create_user("Mia", None, "#111").unwrap();
    let guest = store.create_user("Gus", None, "#222").unwrap();
    auth::set_role(&store, &guest, "guest").unwrap();
    let mine = |user: &str| store.bootstrap_for(user).unwrap()["entities"]["user_preferences"].as_array().unwrap().clone();
    let value = json!({"hideFinished": false, "order": "priority", "fields": ["identifier", "priority"]});

    let ops = one(&store, &mia, "user_preferences", "mia-sub", "create", json!({"key": "sub_issue_list", "value": value})).unwrap();
    assert!(ops.iter().all(|o| o.entity != "user_preferences" || o.audience.as_deref() == Some(mia.as_str())), "only Mia's devices get it");
    let rows = mine(&mia);
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0]["user_id"].clone(), rows[0]["value"].clone()), (json!(mia), value));
    for other in [&owner, &guest] {
        assert!(mine(other).is_empty(), "nobody else sees it, admins included");
        assert!(store.ops_for(0, 10_000, other).unwrap().iter().all(|o| o.entity != "user_preferences"));
    }
    // One row per key; nobody writes or removes someone else's.
    assert!(one(&store, &mia, "user_preferences", "mia-2", "create", json!({"key": "sub_issue_list", "value": {}})).unwrap_err().contains("already"));
    assert!(one(&store, &owner, "user_preferences", "o-1", "create", json!({"key": "x", "value": {}, "user_id": mia})).unwrap_err().contains("own"));
    assert!(one(&store, &owner, "user_preferences", "mia-sub", "update", json!({"value": {}})).unwrap_err().contains("does not exist"));
    assert!(one(&store, &owner, "user_preferences", "mia-sub", "delete", json!({})).unwrap_err().contains("does not exist"));
    assert!(one(&store, &mia, "user_preferences", "mia-sub", "update", json!({"key": "other"})).unwrap_err().contains("cannot change"));
    // Mia changes it from another device: the update syncs to her.
    let since = store.ops_since(0, 100_000).unwrap().last().unwrap().seq;
    one(&store, &mia, "user_preferences", "mia-sub", "update", json!({"value": {"hideFinished": true}})).unwrap();
    assert_eq!(mine(&mia)[0]["value"], json!({"hideFinished": true}));
    assert_eq!(store.ops_for(since, 100, &mia).unwrap().iter().filter(|o| o.entity == "user_preferences").count(), 1);
    // A guest keeps their own settings too.
    one(&store, &guest, "user_preferences", "g-sub", "create", json!({"key": "sub_issue_list", "value": {}})).unwrap();
    assert_eq!(mine(&guest).len(), 1);
    assert_eq!(mine(&mia).len(), 1);
}

#[test]
fn older_databases_gain_the_preferences_table() {
    let dir = std::env::temp_dir().join(format!("tangent-prefs-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.db");
    let user = {
        let store = Store::open(path.to_str().unwrap()).unwrap();
        store.create_user("Ann", None, "#000").unwrap()
    };
    rusqlite::Connection::open(&path).unwrap().execute_batch("DROP TABLE user_preferences;").unwrap();
    let store = Store::open(path.to_str().unwrap()).unwrap();
    one(&store, &user, "user_preferences", "p", "create", json!({"key": "sub_issue_list", "value": {"order": "status"}})).unwrap();
    assert_eq!(store.bootstrap_for(&user).unwrap()["entities"]["user_preferences"][0]["value"]["order"], "status");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// PROP-31: turning a list into sub-issues writes their mentions into the parent's text. A
/// parent and its own sub-issues are already linked by the tree, so those mentions (either way)
/// add no `related` link; a mention of any other issue still does.
#[test]
fn mentions_between_a_parent_and_its_sub_issues_add_no_related_link() {
    let (store, admin, team, _) = setup();
    issue(&store, &admin, &team, "p", json!({})); // ENG-1
    issue(&store, &admin, &team, "k1", json!({"parent_id": "p"})); // ENG-2
    issue(&store, &admin, &team, "k2", json!({"parent_id": "p"})); // ENG-3
    issue(&store, &admin, &team, "o", json!({})); // ENG-4
    one(&store, &admin, "issues", "p", "update", json!({"description": "- [ENG-2 a](tangent://issue/ENG-2)\n- ENG-3\nSee ENG-4"})).unwrap();
    assert_eq!(relations(&store), vec![rel("p", "o", "related")]);
    one(&store, &admin, "comments", "c1", "create", json!({"issue_id": "k1", "body": "Part of ENG-1"})).unwrap();
    assert_eq!(relations(&store), vec![rel("p", "o", "related")], "a child mentioning its parent adds nothing either");
}
