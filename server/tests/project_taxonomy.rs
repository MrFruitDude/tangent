//! Project statuses (workspace set, team sets, remapping), project label groups and team labels,
//! and project dependencies (`store/project_taxonomy.rs`).

use serde_json::{Value, json};
use tangent_server::auth;
use tangent_server::store::{Mutation, Op};
use tangent_server::{Store, seed};

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{}", uuid::Uuid::new_v4()), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
    store.mutate(actor, None, &[mutation(entity, id, kind, data)]).map_err(|e| e.message)
}

fn rows_for(store: &Store, viewer: &str, entity: &str) -> Vec<Value> {
    store.bootstrap_for(viewer).unwrap()["entities"][entity].as_array().cloned().unwrap_or_default()
}

fn rows(store: &Store, entity: &str) -> Vec<Value> {
    store.bootstrap().unwrap()["entities"][entity].as_array().cloned().unwrap_or_default()
}

fn row(store: &Store, entity: &str, id: &str) -> Value {
    rows(store, entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
}

/// The id of the status named `name` in a set (`team` None: the workspace's).
fn status(store: &Store, team: Option<&str>, name: &str) -> String {
    rows(store, "project_statuses")
        .into_iter()
        .find(|r| r["name"] == name && r["team_id"].as_str() == team)
        .unwrap_or_else(|| panic!("no status {name} in {team:?}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Ada the admin, Mo a member of ENG, Pia a member of the private SEC; teams ENG, APP, SEC.
struct W {
    store: Store,
    ada: String,
    mo: String,
    pia: String,
    eng: String,
    app: String,
    sec: String,
}

fn setup() -> W {
    let store = Store::open_memory().unwrap();
    let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#111").unwrap();
    auth::set_role(&store, &ada, "admin").unwrap();
    let mo = store.create_user("Mo Member", Some("mo@example.com"), "#222").unwrap();
    auth::set_role(&store, &mo, "member").unwrap();
    let pia = store.create_user("Pia Private", Some("pia@example.com"), "#333").unwrap();
    auth::set_role(&store, &pia, "member").unwrap();
    let (eng, _) = seed::create_team(&store, &ada, "ENG", "Engineering", "#123").unwrap();
    let (app, _) = seed::create_team(&store, &ada, "APP", "Apps", "#321").unwrap();
    let (sec, _) = seed::create_team(&store, &ada, "SEC", "Secret", "#000").unwrap();
    one(&store, &ada, "teams", &sec, "update", json!({"private": true})).unwrap();
    for (team, user) in [(&eng, &mo), (&sec, &pia)] {
        one(&store, &ada, "team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user})).unwrap();
    }
    W { store, ada, mo, pia, eng, app, sec }
}

// MARK: statuses (PROJ-23, PROJ-24)

#[test]
fn the_workspace_has_six_statuses_admins_rename_describe_recolor_and_add() {
    let w = setup();
    let set: Vec<Value> = rows(&w.store, "project_statuses");
    let names: Vec<&str> = set.iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 6);
    for n in ["Backlog", "Planned", "In Progress", "Paused", "Completed", "Canceled"] {
        assert!(names.contains(&n), "{n} missing from {names:?}");
    }
    // A new project gets a status of its type from the workspace set.
    one(&w.store, &w.ada, "projects", "p1", "create", json!({"name": "One", "team_ids": [w.eng], "status": "started"})).unwrap();
    let in_progress = status(&w.store, None, "In Progress");
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], in_progress.as_str());

    // Admins rename, describe and recolor; members cannot.
    one(&w.store, &w.ada, "project_statuses", &in_progress, "update", json!({"name": "Building", "description": "Heads down", "color": "#00AA00"})).unwrap();
    let s = row(&w.store, "project_statuses", &in_progress);
    assert_eq!((s["name"].as_str(), s["description"].as_str(), s["color"].as_str()), (Some("Building"), Some("Heads down"), Some("#00AA00")));
    assert!(one(&w.store, &w.mo, "project_statuses", &in_progress, "update", json!({"name": "Mine"})).unwrap_err().contains("only admins"));
    // A second status of a type; names unique in the set; types fixed.
    one(&w.store, &w.ada, "project_statuses", "review", "create", json!({"name": "In review", "type": "started", "color": "#F00"})).unwrap();
    assert!(one(&w.store, &w.ada, "project_statuses", "dup", "create", json!({"name": "in review", "type": "started"})).unwrap_err().contains("already exists"));
    assert!(one(&w.store, &w.ada, "project_statuses", "bad", "create", json!({"name": "Odd", "type": "doing"})).unwrap_err().contains("type must be one of"));
    assert!(one(&w.store, &w.ada, "project_statuses", "review", "update", json!({"type": "paused"})).unwrap_err().contains("keeps its type"));

    // Picking a status sets the project's type with it.
    one(&w.store, &w.ada, "projects", "p1", "update", json!({"status_id": "review"})).unwrap();
    let p = row(&w.store, "projects", "p1");
    assert_eq!((p["status"].as_str(), p["status_id"].as_str()), (Some("started"), Some("review")));
    let done = status(&w.store, None, "Completed");
    one(&w.store, &w.ada, "projects", "p1", "update", json!({"status_id": done})).unwrap();
    let p = row(&w.store, "projects", "p1");
    assert_eq!(p["status"], "completed");
    assert!(p["completed_at"].is_string(), "closing through a custom status still stamps completed_at");
    assert!(one(&w.store, &w.ada, "projects", "p1", "update", json!({"status": "planned", "status_id": done})).unwrap_err().contains("disagree"));
}

#[test]
fn deleting_a_status_remaps_its_projects_and_each_type_keeps_one() {
    let w = setup();
    one(&w.store, &w.ada, "project_statuses", "review", "create", json!({"name": "In review", "type": "started"})).unwrap();
    one(&w.store, &w.ada, "projects", "p1", "create", json!({"name": "One", "team_ids": [w.eng], "status_id": "review"})).unwrap();
    let ops = one(&w.store, &w.ada, "project_statuses", "review", "delete", json!({})).unwrap();
    let in_progress = status(&w.store, None, "In Progress");
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], in_progress.as_str(), "moved to the other started status");
    assert!(ops.iter().any(|o| o.entity == "projects" && o.id == "p1"), "the remap is an op replicas receive");
    assert!(one(&w.store, &w.ada, "project_statuses", &in_progress, "delete", json!({})).unwrap_err().contains("at least one In Progress"));
}

#[test]
fn a_team_with_its_own_statuses_remaps_its_projects_on_and_off_and_on_lead_change() {
    let w = setup();
    let ws_paused = status(&w.store, None, "Paused");
    one(&w.store, &w.ada, "projects", "p1", "create", json!({"name": "Eng work", "team_ids": [w.eng], "status_id": ws_paused})).unwrap();
    one(&w.store, &w.ada, "projects", "p2", "create", json!({"name": "App work", "team_ids": [w.app], "status": "planned"})).unwrap();
    // A team status needs the team's own set first.
    assert!(one(&w.store, &w.ada, "project_statuses", "x", "create", json!({"team_id": w.eng, "name": "Spike", "type": "started"})).unwrap_err().contains("switch on"));

    // Switching it on copies the workspace set and moves ENG's projects to the copies.
    let ops = one(&w.store, &w.mo, "teams", &w.eng, "update", json!({"project_statuses_custom": true})).unwrap();
    let eng_paused = status(&w.store, Some(&w.eng), "Paused");
    assert_ne!(eng_paused, ws_paused);
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], eng_paused.as_str());
    assert!(ops.iter().any(|o| o.entity == "projects" && o.id == "p1"));
    assert_eq!(rows(&w.store, "project_statuses").iter().filter(|r| r["team_id"] == w.eng.as_str()).count(), 6);
    // APP still uses the workspace's.
    assert_eq!(row(&w.store, "projects", "p2")["status_id"], status(&w.store, None, "Planned").as_str());

    // The team orders and edits its own set; a workspace status is refused on its projects.
    one(&w.store, &w.mo, "project_statuses", "spike", "create", json!({"team_id": w.eng, "name": "Spike", "type": "started", "position": -1})).unwrap();
    one(&w.store, &w.mo, "project_statuses", &eng_paused, "update", json!({"name": "Parked", "position": 9})).unwrap();
    assert!(one(&w.store, &w.ada, "projects", "p1", "update", json!({"status_id": status(&w.store, None, "Planned")})).unwrap_err().contains("team's statuses"));
    // Picking a type picks the team's first status of it.
    one(&w.store, &w.ada, "projects", "p1", "update", json!({"status": "started"})).unwrap();
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], "spike");

    // Moving the project's lead to APP moves it into the workspace set.
    one(&w.store, &w.ada, "projects", "p1", "update", json!({"lead_team_id": w.app})).unwrap();
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], status(&w.store, None, "In Progress").as_str());
    one(&w.store, &w.ada, "projects", "p1", "update", json!({"lead_team_id": w.eng, "status_id": "spike"})).unwrap();
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], "spike");

    // Switching it off: projects go back to the workspace status of the same name and type,
    // else the first of the type, and the team's set is gone.
    one(&w.store, &w.ada, "projects", "p3", "create", json!({"name": "Parked", "team_ids": [w.eng], "status_id": eng_paused})).unwrap();
    one(&w.store, &w.mo, "teams", &w.eng, "update", json!({"project_statuses_custom": false})).unwrap();
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], status(&w.store, None, "In Progress").as_str());
    assert_eq!(row(&w.store, "projects", "p3")["status_id"], ws_paused.as_str());
    assert_eq!(rows(&w.store, "project_statuses").iter().filter(|r| r["team_id"] == w.eng.as_str()).count(), 0);

    // A private team's statuses reach only its members.
    one(&w.store, &w.ada, "teams", &w.sec, "update", json!({"project_statuses_custom": true})).unwrap();
    assert_eq!(rows_for(&w.store, &w.pia, "project_statuses").len(), 12);
    assert_eq!(rows_for(&w.store, &w.mo, "project_statuses").len(), 6);
}

/// PROJ-24: a sub-team without its own set uses its parent's (or the nearest ancestor's with one),
/// else the workspace's; its projects follow when the parent switches its set on or off, when the
/// sub-team switches its own on (a copy of the parent's) and when it moves under another parent.
#[test]
fn a_sub_team_inherits_its_parents_project_statuses_and_projects_follow() {
    let w = setup();
    one(&w.store, &w.ada, "teams", "ios", "create", json!({"key": "IOS", "name": "iOS", "parent_team_id": w.app})).unwrap();
    one(&w.store, &w.ada, "projects", "p1", "create", json!({"name": "Phone", "team_ids": ["ios"], "status": "started"})).unwrap();
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], status(&w.store, None, "In Progress").as_str());

    // The parent switches its own set on: the sub-team's projects move with it.
    let ops = one(&w.store, &w.ada, "teams", &w.app, "update", json!({"project_statuses_custom": true})).unwrap();
    let app_started = status(&w.store, Some(&w.app), "In Progress");
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], app_started.as_str(), "inherited from APP");
    assert!(ops.iter().any(|o| o.entity == "projects" && o.id == "p1"));
    one(&w.store, &w.ada, "project_statuses", "qa", "create", json!({"team_id": w.app, "name": "QA", "type": "started", "position": -1})).unwrap();
    one(&w.store, &w.ada, "projects", "p1", "update", json!({"status_id": "qa"})).unwrap();
    // A workspace status is refused on the sub-team's projects; picking a type takes APP's first.
    assert!(one(&w.store, &w.ada, "projects", "p1", "update", json!({"status_id": status(&w.store, None, "Planned")})).unwrap_err().contains("team's statuses"));
    // The sub-team can't edit the inherited set as its own until it switches its own on.
    assert!(one(&w.store, &w.ada, "project_statuses", "x", "create", json!({"team_id": "ios", "name": "Spike", "type": "started"})).unwrap_err().contains("switch on"));

    // The sub-team switches its own set on: a copy of APP's (QA included), projects keep their names.
    one(&w.store, &w.ada, "teams", "ios", "update", json!({"project_statuses_custom": true})).unwrap();
    let ios_qa = status(&w.store, Some("ios"), "QA");
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], ios_qa.as_str());
    assert_eq!(rows(&w.store, "project_statuses").iter().filter(|r| r["team_id"] == "ios").count(), 7);
    // Off again: back to APP's QA.
    one(&w.store, &w.ada, "teams", "ios", "update", json!({"project_statuses_custom": false})).unwrap();
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], "qa");

    // Moving the sub-team under ENG (no own set) takes its projects to the workspace's set.
    one(&w.store, &w.ada, "teams", "ios", "update", json!({"parent_team_id": w.eng})).unwrap();
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], status(&w.store, None, "In Progress").as_str());
    // ENG switches its set on: two levels follow it.
    one(&w.store, &w.ada, "teams", "watch", "create", json!({"key": "WCH", "name": "Watch", "parent_team_id": "ios"})).unwrap();
    one(&w.store, &w.ada, "projects", "p2", "create", json!({"name": "Wrist", "team_ids": ["watch"], "status": "paused"})).unwrap();
    one(&w.store, &w.ada, "teams", &w.eng, "update", json!({"project_statuses_custom": true})).unwrap();
    assert_eq!(row(&w.store, "projects", "p1")["status_id"], status(&w.store, Some(&w.eng), "In Progress").as_str());
    assert_eq!(row(&w.store, "projects", "p2")["status_id"], status(&w.store, Some(&w.eng), "Paused").as_str(), "the nearest ancestor with a set");
    // APP switches off: its own projects go back to the workspace's, ENG's subtree is untouched.
    one(&w.store, &w.ada, "teams", &w.app, "update", json!({"project_statuses_custom": false})).unwrap();
    assert_eq!(row(&w.store, "projects", "p2")["status_id"], status(&w.store, Some(&w.eng), "Paused").as_str());
    one(&w.store, &w.ada, "teams", &w.eng, "update", json!({"project_statuses_custom": false})).unwrap();
    assert_eq!(row(&w.store, "projects", "p2")["status_id"], status(&w.store, None, "Paused").as_str());
}

// MARK: label groups and team labels (PROJ-26, PROJ-27)

#[test]
fn label_groups_are_single_or_multi_choice_and_never_applied_themselves() {
    let w = setup();
    let ada = &w.ada;
    one(&w.store, ada, "project_labels", "size", "create", json!({"name": "Size", "is_group": true, "exclusive": true})).unwrap();
    one(&w.store, ada, "project_labels", "s", "create", json!({"name": "Small", "parent_id": "size"})).unwrap();
    one(&w.store, ada, "project_labels", "l", "create", json!({"name": "Large", "parent_id": "size"})).unwrap();
    // New groups are single-choice unless they say otherwise.
    one(&w.store, ada, "project_labels", "area", "create", json!({"name": "Area", "is_group": true, "exclusive": false})).unwrap();
    one(&w.store, ada, "project_labels", "kind", "create", json!({"name": "Kind", "is_group": true})).unwrap();
    assert_eq!(row(&w.store, "project_labels", "kind")["exclusive"], true);
    one(&w.store, ada, "project_labels", "web", "create", json!({"name": "Web", "parent_id": "area"})).unwrap();
    one(&w.store, ada, "project_labels", "ios", "create", json!({"name": "iOS", "parent_id": "area"})).unwrap();
    one(&w.store, ada, "projects", "p", "create", json!({"name": "P", "team_ids": [w.eng]})).unwrap();

    // Multi-choice: both; single-choice: one.
    one(&w.store, ada, "projects", "p", "update", json!({"label_ids": ["web", "ios", "s"]})).unwrap();
    let err = one(&w.store, ada, "projects", "p", "update", json!({"label_ids": ["web", "s", "l"]})).unwrap_err();
    assert!(err.contains("allows one label per project"), "{err}");
    assert!(one(&w.store, ada, "projects", "p", "update", json!({"label_ids": ["size"]})).unwrap_err().contains("is a label group"));
    // No nesting, groups only exclusive, parent must be a group.
    assert!(one(&w.store, ada, "project_labels", "g2", "create", json!({"name": "Inner", "is_group": true, "parent_id": "area"})).unwrap_err().contains("nested"));
    assert!(one(&w.store, ada, "project_labels", "x", "create", json!({"name": "X", "exclusive": true})).unwrap_err().contains("only a label group"));
    assert!(one(&w.store, ada, "project_labels", "y", "create", json!({"name": "Y", "parent_id": "web"})).unwrap_err().contains("not a label group"));
    // Turning Area single-choice is refused while a project carries two of its labels.
    assert!(one(&w.store, ada, "project_labels", "area", "update", json!({"exclusive": true})).unwrap_err().contains("more than one label"));
    one(&w.store, ada, "projects", "p", "update", json!({"label_ids": ["web", "s"]})).unwrap();
    one(&w.store, ada, "project_labels", "area", "update", json!({"exclusive": true})).unwrap();
    // A label carried by projects can't become a group; deleting a group ungroups its labels.
    assert!(one(&w.store, ada, "project_labels", "web", "update", json!({"is_group": true, "parent_id": null})).unwrap_err().contains("carry this label"));
    one(&w.store, ada, "project_labels", "size", "delete", json!({})).unwrap();
    assert!(row(&w.store, "project_labels", "s")["parent_id"].is_null());
    assert_eq!(row(&w.store, "projects", "p")["label_ids"], json!(["web", "s"]));
}

#[test]
fn team_labels_belong_to_their_teams_projects_and_follow_team_visibility() {
    let w = setup();
    let ada = &w.ada;
    one(&w.store, ada, "project_labels", "eng-mobile", "create", json!({"name": "Mobile", "team_id": w.eng})).unwrap();
    // Another team may have its own "Mobile" (clients merge them by name); the same team may not.
    one(&w.store, ada, "project_labels", "app-mobile", "create", json!({"name": "Mobile", "team_id": w.app})).unwrap();
    assert!(one(&w.store, ada, "project_labels", "eng-mobile2", "create", json!({"name": "mobile", "team_id": w.eng})).unwrap_err().contains("already has"));
    one(&w.store, ada, "project_labels", "sec-label", "create", json!({"name": "Classified", "team_id": w.sec})).unwrap();
    // A group and its labels share a scope.
    one(&w.store, ada, "project_labels", "ws-group", "create", json!({"name": "Theme", "is_group": true})).unwrap();
    assert!(one(&w.store, ada, "project_labels", "z", "create", json!({"name": "Z", "parent_id": "ws-group", "team_id": w.eng})).unwrap_err().contains("same team"));

    one(&w.store, ada, "projects", "p", "create", json!({"name": "P", "team_ids": [w.eng]})).unwrap();
    one(&w.store, ada, "projects", "p", "update", json!({"label_ids": ["eng-mobile"]})).unwrap();
    assert!(one(&w.store, ada, "projects", "p", "update", json!({"label_ids": ["eng-mobile", "app-mobile"]})).unwrap_err().contains("isn't in"));
    // Adding APP makes APP's labels available; leaving ENG drops ENG's.
    one(&w.store, ada, "project_labels", "eng-infra", "create", json!({"name": "Infra", "team_id": w.eng})).unwrap();
    one(&w.store, ada, "projects", "p", "update", json!({"team_ids": [w.eng, w.app], "label_ids": ["eng-mobile", "app-mobile", "eng-infra"]})).unwrap();
    one(&w.store, ada, "projects", "p", "update", json!({"team_ids": [w.app]})).unwrap();
    assert_eq!(row(&w.store, "projects", "p")["label_ids"], json!(["app-mobile"]));
    // When the remaining team has a label of the same name, it stays applied in its place.
    one(&w.store, ada, "projects", "q", "create", json!({"name": "Q", "team_ids": [w.eng, w.app], "label_ids": ["eng-mobile"]})).unwrap();
    one(&w.store, ada, "projects", "q", "update", json!({"team_ids": [w.app]})).unwrap();
    assert_eq!(row(&w.store, "projects", "q")["label_ids"], json!(["app-mobile"]));

    // The private team's label reaches only its members; outsiders cannot write it.
    let seen = |u: &str| rows_for(&w.store, u, "project_labels").iter().any(|r| r["id"] == "sec-label");
    assert!(seen(&w.pia));
    assert!(!seen(&w.mo));
    assert!(one(&w.store, &w.mo, "project_labels", "sec-label", "update", json!({"name": "Open"})).is_err());
    assert!(one(&w.store, &w.mo, "project_labels", "sec2", "create", json!({"name": "Mine", "team_id": w.sec})).is_err());
    // Labels never move between the workspace and a team.
    assert!(one(&w.store, ada, "project_labels", "eng-mobile", "update", json!({"team_id": null})).unwrap_err().contains("cannot move"));
}

// MARK: dependencies (PROJ-29)

#[test]
fn dependencies_refuse_self_links_duplicates_and_loops() {
    let w = setup();
    let ada = &w.ada;
    for p in ["a", "b", "c"] {
        one(&w.store, ada, "projects", p, "create", json!({"name": p.to_uppercase(), "team_ids": [w.eng]})).unwrap();
    }
    one(&w.store, ada, "project_relations", "ab", "create", json!({"project_id": "a", "related_project_id": "b"})).unwrap();
    let r = row(&w.store, "project_relations", "ab");
    assert_eq!((r["type"].as_str(), r["creator_id"].as_str()), (Some("blocks"), Some(ada.as_str())));
    one(&w.store, ada, "project_relations", "bc", "create", json!({"project_id": "b", "related_project_id": "c", "type": "blocks"})).unwrap();
    assert!(one(&w.store, ada, "project_relations", "aa", "create", json!({"project_id": "a", "related_project_id": "a"})).unwrap_err().contains("itself"));
    assert!(one(&w.store, ada, "project_relations", "ba", "create", json!({"project_id": "b", "related_project_id": "a"})).unwrap_err().contains("already depend"));
    assert!(one(&w.store, ada, "project_relations", "ca", "create", json!({"project_id": "c", "related_project_id": "a"})).unwrap_err().contains("loop"));
    assert!(one(&w.store, ada, "project_relations", "ax", "create", json!({"project_id": "a", "related_project_id": "missing"})).unwrap_err().contains("does not exist"));
    assert!(one(&w.store, ada, "project_relations", "ab2", "create", json!({"project_id": "a", "related_project_id": "c", "type": "related"})).unwrap_err().contains("blocks"));
    assert!(one(&w.store, ada, "project_relations", "ab", "update", json!({"related_project_id": "c"})).unwrap_err().contains("cannot be changed"));

    // Removing a project for good removes its dependencies with it.
    one(&w.store, ada, "projects", "b", "update", json!({"deleted_at": "now"})).unwrap();
    assert!(one(&w.store, ada, "project_relations", "bx", "create", json!({"project_id": "a", "related_project_id": "b"})).unwrap_err().contains("Recently deleted"));
    let ops = one(&w.store, ada, "projects", "b", "delete", json!({})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "project_relations" && o.id == "ab" && o.kind == "delete"));
    assert!(rows(&w.store, "project_relations").is_empty());
}

#[test]
fn a_dependency_shows_only_to_people_who_see_both_projects() {
    let w = setup();
    one(&w.store, &w.ada, "projects", "open", "create", json!({"name": "Open", "team_ids": [w.eng]})).unwrap();
    one(&w.store, &w.ada, "projects", "secret", "create", json!({"name": "Secret", "team_ids": [w.sec]})).unwrap();
    one(&w.store, &w.ada, "project_relations", "r", "create", json!({"project_id": "secret", "related_project_id": "open"})).unwrap();
    assert_eq!(rows_for(&w.store, &w.ada, "project_relations").len(), 1);
    assert!(rows_for(&w.store, &w.mo, "project_relations").is_empty());
    assert_eq!(rows_for(&w.store, &w.pia, "project_relations").len(), 1, "Pia sees the private team and the public one");
}

// MARK: dependency filters (PROJ-32)

#[test]
fn a_project_view_filters_on_dependencies_and_notices_a_violation() {
    let w = setup();
    let ada = &w.ada;
    one(&w.store, ada, "projects", "api", "create", json!({"name": "API", "team_ids": [w.eng], "start_date": "2027-01-04", "target_date": "2027-01-29"})).unwrap();
    one(&w.store, ada, "projects", "app", "create", json!({"name": "App", "team_ids": [w.eng], "start_date": "2027-02-01", "target_date": "2027-02-26"})).unwrap();
    one(&w.store, ada, "project_relations", "r", "create", json!({"project_id": "api", "related_project_id": "app"})).unwrap();
    // The field and its values are accepted on a saved project view.
    let violated = json!({"match": "all", "conditions": [{"field": "dependency", "op": "in", "values": ["violated"]}]});
    one(&w.store, &w.mo, "views", "pv", "create", json!({"name": "Violated", "kind": "projects", "shared": true, "filters": violated})).unwrap();
    one(&w.store, &w.mo, "view_subscriptions", "mo-pv", "create", json!({"view_id": "pv"})).unwrap();
    // API slips past App's start: the dependency is violated and API enters the view.
    one(&w.store, ada, "projects", "api", "update", json!({"target_date": "2027-02-10"})).unwrap();
    let alerts: Vec<Value> = rows_for(&w.store, &w.mo, "notifications");
    assert!(alerts.iter().any(|n| n["kind"] == "project_view_entered" && n["project_id"] == "api"), "{alerts:?}");
}

// MARK: issues by their project's labels (PROJ-28)

#[test]
fn issue_filters_narrow_by_the_labels_of_their_project_and_project_views_group_by_label() {
    use tangent_server::viewfilter::{Snapshot, ViewFilter};
    let w = setup();
    let ada = &w.ada;
    one(&w.store, ada, "project_labels", "infra", "create", json!({"name": "Infra"})).unwrap();
    one(&w.store, ada, "projects", "p1", "create", json!({"name": "P1", "team_ids": [w.eng], "label_ids": ["infra"]})).unwrap();
    one(&w.store, ada, "projects", "p2", "create", json!({"name": "P2", "team_ids": [w.eng]})).unwrap();
    one(&w.store, ada, "issues", "i1", "create", json!({"team_id": w.eng, "title": "In infra", "project_id": "p1"})).unwrap();
    one(&w.store, ada, "issues", "i2", "create", json!({"team_id": w.eng, "title": "Elsewhere", "project_id": "p2"})).unwrap();
    one(&w.store, ada, "issues", "i3", "create", json!({"team_id": w.eng, "title": "No project"})).unwrap();
    let snap = Snapshot::from_entities(&w.store.bootstrap().unwrap()["entities"], None);
    let tz = jiff::tz::TimeZone::UTC;
    let f = ViewFilter::parse(&json!({"conditions": [{"field": "projectLabel", "op": "in", "values": ["infra"]}]})).unwrap();
    assert_eq!(snap.matching(&f, 0, &tz), vec!["i1".to_string()]);
    let none = ViewFilter::parse(&json!({"conditions": [{"field": "projectLabel", "op": "empty"}]})).unwrap();
    assert_eq!(snap.matching(&none, 0, &tz), vec!["i2".to_string(), "i3".to_string()]);
    // A shared issue view can save it; project views group by label or by one label group.
    one(&w.store, ada, "views", "iv", "create", json!({"name": "Infra work", "shared": true, "filters": {"conditions": [{"field": "projectLabel", "op": "in", "values": ["infra"]}]}})).unwrap();
    one(&w.store, ada, "views", "pv", "create", json!({"name": "By label", "kind": "projects", "display": {"grouping": "label"}})).unwrap();
    one(&w.store, ada, "views", "pv2", "create", json!({"name": "By size", "kind": "projects", "display": {"grouping": "labelGroup", "groupLabelGroupId": "infra", "labelGroupColumns": ["infra"]}})).unwrap();
}

// MARK: dependency alerts (wave 11 fixes)

fn alerts_about(store: &Store, user: &str, project: &str) -> Vec<String> {
    rows_for(store, user, "notifications").into_iter().filter(|n| n["project_id"] == project).map(|n| n["kind"].as_str().unwrap_or_default().to_string()).collect()
}

#[test]
fn dependency_alerts_never_count_dependencies_the_follower_cannot_see() {
    let w = setup();
    one(&w.store, &w.ada, "projects", "open", "create", json!({"name": "Open", "team_ids": [w.eng]})).unwrap();
    one(&w.store, &w.ada, "projects", "secret", "create", json!({"name": "Secret", "team_ids": [w.sec]})).unwrap();
    let blocked = json!({"match": "all", "conditions": [{"field": "dependency", "op": "in", "values": ["blockedBy"]}]});
    one(&w.store, &w.mo, "views", "pv", "create", json!({"name": "Blocked", "kind": "projects", "shared": true, "filters": blocked})).unwrap();
    one(&w.store, &w.mo, "view_subscriptions", "mo-pv", "create", json!({"view_id": "pv"})).unwrap();
    // A private project blocks Open: Mo can't see that dependency, so Open is not "blocked" for him.
    one(&w.store, &w.ada, "project_relations", "r", "create", json!({"project_id": "secret", "related_project_id": "open"})).unwrap();
    one(&w.store, &w.ada, "projects", "open", "update", json!({"name": "Open, renamed"})).unwrap();
    assert!(alerts_about(&w.store, &w.mo, "open").is_empty(), "{:?}", alerts_about(&w.store, &w.mo, "open"));
}

#[test]
fn a_slipping_blocker_puts_the_blocked_project_into_a_violated_view_too() {
    let w = setup();
    let ada = &w.ada;
    one(&w.store, ada, "projects", "api", "create", json!({"name": "API", "team_ids": [w.eng], "start_date": "2027-01-04", "target_date": "2027-01-29"})).unwrap();
    one(&w.store, ada, "projects", "app", "create", json!({"name": "App", "team_ids": [w.eng], "start_date": "2027-02-01", "target_date": "2027-02-26"})).unwrap();
    one(&w.store, ada, "project_relations", "r", "create", json!({"project_id": "api", "related_project_id": "app"})).unwrap();
    let violated = json!({"match": "all", "conditions": [{"field": "dependency", "op": "in", "values": ["violated"]}]});
    one(&w.store, &w.mo, "views", "pv", "create", json!({"name": "Violated", "kind": "projects", "shared": true, "filters": violated})).unwrap();
    one(&w.store, &w.mo, "view_subscriptions", "mo-pv", "create", json!({"view_id": "pv"})).unwrap();
    one(&w.store, ada, "projects", "api", "update", json!({"target_date": "2027-02-10"})).unwrap();
    assert_eq!(alerts_about(&w.store, &w.mo, "app"), ["project_view_entered"], "the blocked project is violated too");
    assert_eq!(alerts_about(&w.store, &w.mo, "api"), ["project_view_entered"]);
}

#[test]
fn adding_or_removing_a_dependency_puts_both_projects_into_matching_views() {
    let w = setup();
    let ada = &w.ada;
    for p in ["a", "b"] {
        one(&w.store, ada, "projects", p, "create", json!({"name": p.to_uppercase(), "team_ids": [w.eng]})).unwrap();
    }
    let with = json!({"match": "all", "conditions": [{"field": "dependency", "op": "in", "values": ["any"]}]});
    let without = json!({"match": "all", "conditions": [{"field": "dependency", "op": "empty", "values": []}]});
    one(&w.store, &w.mo, "views", "with", "create", json!({"name": "With dependencies", "kind": "projects", "shared": true, "filters": with})).unwrap();
    one(&w.store, &w.mo, "view_subscriptions", "mo-with", "create", json!({"view_id": "with"})).unwrap();
    one(&w.store, ada, "project_relations", "ab", "create", json!({"project_id": "a", "related_project_id": "b"})).unwrap();
    assert_eq!(alerts_about(&w.store, &w.mo, "a"), ["project_view_entered"]);
    assert_eq!(alerts_about(&w.store, &w.mo, "b"), ["project_view_entered"]);
    one(&w.store, &w.mo, "views", "without", "create", json!({"name": "Free", "kind": "projects", "shared": true, "filters": without})).unwrap();
    one(&w.store, &w.mo, "view_subscriptions", "mo-without", "create", json!({"view_id": "without"})).unwrap();
    one(&w.store, ada, "project_relations", "ab", "delete", json!({})).unwrap();
    assert_eq!(alerts_about(&w.store, &w.mo, "a").len(), 2, "{:?}", alerts_about(&w.store, &w.mo, "a"));
    assert_eq!(alerts_about(&w.store, &w.mo, "b").len(), 2);
}
