//! Project properties: identifiers, lead team, priority, members, fuzzy dates, soft delete
//! with restore and purge, link labels, and turning a milestone into a project.

use serde_json::{Value, json};
use tangent_server::store::{Mutation, Op};
use tangent_server::time::{DAY_MS, days_from_civil};
use tangent_server::{Store, seed};

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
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

/// A store with two teams (ENG, APP).
fn setup() -> (Store, String, String, String) {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    let (eng, _) = seed::create_team(&store, &admin, "ENG", "Engineering", "#123").unwrap();
    let (app, _) = seed::create_team(&store, &admin, "APP", "Apps", "#321").unwrap();
    (store, admin, eng, app)
}

fn day_ms(y: i64, m: i64, d: i64) -> i64 {
    days_from_civil(y, m, d) * DAY_MS
}

// MARK: identifiers and lead team

#[test]
fn identifiers_number_projects_per_lead_team_once() {
    let (store, admin, eng, app) = setup();
    one(&store, &admin, "projects", "p1", "create", json!({"name": "One", "team_ids": [eng]})).unwrap();
    one(&store, &admin, "projects", "p2", "create", json!({"name": "Two", "team_ids": [eng, app]})).unwrap();
    one(&store, &admin, "projects", "p3", "create", json!({"name": "Three", "team_ids": [app]})).unwrap();
    // The fields the server fills in reach clients.
    let p1 = row(&store, "projects", "p1");
    assert_eq!(p1["identifier"], "P-ENG-1");
    assert_eq!(p1["creator_id"], admin.as_str());
    assert_eq!(p1["lead_team_id"], eng.as_str());
    assert_eq!(row(&store, "projects", "p2")["identifier"], "P-ENG-2", "the first team leads");
    assert_eq!(row(&store, "projects", "p3")["identifier"], "P-APP-1", "each team counts on its own");

    // Changing the lead team keeps the identifier; a deleted project's number is not reused.
    one(&store, &admin, "projects", "p2", "update", json!({"lead_team_id": app})).unwrap();
    assert_eq!(row(&store, "projects", "p2")["identifier"], "P-ENG-2");
    // A live project cannot be removed for good; it goes to Recently deleted first.
    assert!(one(&store, &admin, "projects", "p1", "delete", json!({})).unwrap_err().contains("Recently deleted"));
    one(&store, &admin, "projects", "p1", "update", json!({"deleted_at": "now"})).unwrap();
    one(&store, &admin, "projects", "p1", "delete", json!({})).unwrap();
    one(&store, &admin, "projects", "p4", "create", json!({"name": "Four", "team_ids": [eng]})).unwrap();
    assert_eq!(row(&store, "projects", "p4")["identifier"], "P-ENG-3");

    // A project without teams has no identifier until a team joins, here through an issue.
    one(&store, &admin, "projects", "p5", "create", json!({"name": "Loose"})).unwrap();
    assert!(row(&store, "projects", "p5")["identifier"].is_null());
    one(&store, &admin, "issues", "i1", "create", json!({"team_id": app, "title": "x", "project_id": "p5"})).unwrap();
    let p5 = row(&store, "projects", "p5");
    assert_eq!(p5["identifier"], "P-APP-2");
    assert_eq!(p5["lead_team_id"], app.as_str());
    // The identifier can't be set by a client.
    assert!(one(&store, &admin, "projects", "p5", "update", json!({"identifier": "P-X-9"})).is_err());
}

#[test]
fn the_lead_team_is_always_one_of_the_projects_teams() {
    let (store, admin, eng, app) = setup();
    one(&store, &admin, "projects", "p", "create", json!({"name": "Shared", "team_ids": [eng]})).unwrap();
    // Naming another team as lead adds it.
    one(&store, &admin, "projects", "p", "update", json!({"lead_team_id": app})).unwrap();
    let p = row(&store, "projects", "p");
    assert_eq!(p["team_ids"], json!([eng, app]));
    assert_eq!(p["lead_team_id"], app.as_str());
    // When the lead team leaves, the first remaining team takes over; with no teams, none.
    one(&store, &admin, "projects", "p", "update", json!({"team_ids": [eng]})).unwrap();
    assert_eq!(row(&store, "projects", "p")["lead_team_id"], eng.as_str());
    one(&store, &admin, "projects", "p", "update", json!({"team_ids": []})).unwrap();
    assert!(row(&store, "projects", "p")["lead_team_id"].is_null());
    assert!(one(&store, &admin, "projects", "p", "update", json!({"lead_team_id": "nope"})).unwrap_err().contains("does not exist"));
}

// MARK: priority and members

#[test]
fn priority_and_members_are_validated() {
    let (store, admin, eng, _) = setup();
    let ana = store.create_user("Ana", None, "#111").unwrap();
    let bot = store.ensure_system_user("bot-user", "Bot", "#222").unwrap();
    one(&store, &admin, "projects", "p", "create", json!({"name": "P", "team_ids": [eng], "priority": 2})).unwrap();
    assert_eq!(row(&store, "projects", "p")["priority"], 2);
    for (data, msg) in [
        (json!({"priority": 5}), "priority"),
        (json!({"priority": "high"}), "priority"),
        (json!({"member_ids": ["nobody"]}), "does not exist"),
        (json!({"member_ids": [bot]}), "workspace members"),
        (json!({"member_ids": "x"}), "wrong type"),
    ] {
        let err = one(&store, &admin, "projects", "p", "update", data).unwrap_err();
        assert!(err.contains(msg), "{err} should mention {msg}");
    }
    // Duplicates collapse; null clears to an empty list and "no priority" (0).
    one(&store, &admin, "projects", "p", "update", json!({"member_ids": [ana, ana, admin], "priority": null})).unwrap();
    let p = row(&store, "projects", "p");
    assert_eq!(p["member_ids"], json!([ana, admin]));
    assert_eq!(p["priority"], 0);
    // Bulk: one batch sets several projects' priority.
    one(&store, &admin, "projects", "q", "create", json!({"name": "Q", "team_ids": [eng]})).unwrap();
    store
        .mutate(&admin, None, &[mutation("projects", "p", "update", json!({"priority": 1})), mutation("projects", "q", "update", json!({"priority": 1}))])
        .unwrap();
    assert_eq!(row(&store, "projects", "q")["priority"], 1);
    // Null empties the list.
    one(&store, &admin, "projects", "p", "update", json!({"member_ids": null})).unwrap();
    assert_eq!(row(&store, "projects", "p")["member_ids"], json!([]));
}

// MARK: fuzzy dates

#[test]
fn fuzzy_dates_snap_to_their_period() {
    let (store, admin, eng, _) = setup();
    one(&store, &admin, "projects", "p", "create", json!({
        "name": "P", "team_ids": [eng],
        "start_date": "2027-05-10", "start_date_resolution": "quarter",
        "target_date": "2027-08-02", "target_date_resolution": "half",
    }))
    .unwrap();
    let p = row(&store, "projects", "p");
    assert_eq!(p["start_date"], "2027-04-01", "a start snaps to the first day of its quarter");
    assert_eq!(p["target_date"], "2027-12-31", "a target snaps to the last day of its half");

    // Changing only the resolution re-snaps the stored date.
    one(&store, &admin, "projects", "p", "update", json!({"target_date_resolution": "month"})).unwrap();
    assert_eq!(row(&store, "projects", "p")["target_date"], "2027-12-31");
    one(&store, &admin, "projects", "p", "update", json!({"target_date": "2028-02-03", "target_date_resolution": "month"})).unwrap();
    assert_eq!(row(&store, "projects", "p")["target_date"], "2028-02-29");
    one(&store, &admin, "projects", "p", "update", json!({"target_date": "2028-02-03", "target_date_resolution": "year"})).unwrap();
    assert_eq!(row(&store, "projects", "p")["target_date"], "2028-12-31");
    one(&store, &admin, "projects", "p", "update", json!({"target_date": "2028-02-03", "target_date_resolution": "day"})).unwrap();
    assert_eq!(row(&store, "projects", "p")["target_date"], "2028-02-03");

    // Bad resolutions are refused, and a snapped target still can't precede the start.
    let err = one(&store, &admin, "projects", "p", "update", json!({"target_date_resolution": "week"})).unwrap_err();
    assert!(err.contains("year, half, quarter, month, day"), "{err}");
    let err = one(&store, &admin, "projects", "p", "update", json!({"target_date": "2027-03-01", "target_date_resolution": "month"})).unwrap_err();
    assert!(err.contains("before"), "{err}");

    // Clearing a date clears its resolution.
    one(&store, &admin, "projects", "p", "update", json!({"start_date": null})).unwrap();
    let p = row(&store, "projects", "p");
    assert!(p["start_date"].is_null());
    assert!(p["start_date_resolution"].is_null());
    assert_eq!(p["target_date_resolution"], "day");
}

// MARK: soft delete

#[test]
fn deleted_projects_wait_thirty_days_then_go_for_good() {
    let (store, admin, eng, _) = setup();
    let t0 = day_ms(2027, 3, 1);
    store.set_now(Some(t0));
    one(&store, &admin, "projects", "p", "create", json!({"name": "Doomed", "team_ids": [eng]})).unwrap();
    one(&store, &admin, "milestones", "ms", "create", json!({"project_id": "p", "name": "Alpha"})).unwrap();
    one(&store, &admin, "project_links", "l", "create", json!({"project_id": "p", "url": "https://example.com/spec"})).unwrap();
    one(&store, &admin, "issues", "i", "create", json!({"team_id": eng, "title": "Work", "project_id": "p", "milestone_id": "ms"})).unwrap();

    // Deleting is an update that the server stamps with its own time; a second delete keeps it.
    store.set_now(Some(t0 + DAY_MS));
    one(&store, &admin, "projects", "p", "update", json!({"deleted_at": "1999-01-01T00:00:00Z"})).unwrap();
    let stamp = row(&store, "projects", "p")["deleted_at"].clone();
    assert_eq!(stamp, "2027-03-02T00:00:00.000Z");
    store.set_now(Some(t0 + 2 * DAY_MS));
    one(&store, &admin, "projects", "p", "update", json!({"deleted_at": "2027-03-03T00:00:00Z"})).unwrap();
    assert_eq!(row(&store, "projects", "p")["deleted_at"], stamp);
    // The issue keeps its project and milestone while the project waits; no new issue can join.
    assert_eq!(row(&store, "issues", "i")["project_id"], "p");
    let err = one(&store, &admin, "issues", "j", "create", json!({"team_id": eng, "title": "Late", "project_id": "p"})).unwrap_err();
    assert!(err.contains("restore it first"), "{err}");

    // Restore clears the stamp; delete again (day 3).
    one(&store, &admin, "projects", "p", "update", json!({"deleted_at": null})).unwrap();
    assert!(row(&store, "projects", "p")["deleted_at"].is_null());
    store.set_now(Some(t0 + 3 * DAY_MS));
    one(&store, &admin, "projects", "p", "update", json!({"deleted_at": "now"})).unwrap();

    // Day 3 + 29: still there. Day 3 + 30: purged with its milestones and links.
    store.set_now(Some(t0 + 32 * DAY_MS));
    store.tick().unwrap();
    assert!(!row(&store, "projects", "p").is_null(), "29 days later it is still in Recently deleted");
    store.set_now(Some(t0 + 33 * DAY_MS));
    let ops = store.tick().unwrap();
    assert!(row(&store, "projects", "p").is_null());
    assert!(row(&store, "milestones", "ms").is_null());
    assert!(row(&store, "project_links", "l").is_null());
    let i = row(&store, "issues", "i");
    assert!(i["project_id"].is_null() && i["milestone_id"].is_null(), "the issue stays, without project");
    assert!(ops.iter().any(|o| o.entity == "projects" && o.id == "p" && o.kind == "delete"), "clients hear about the purge");
    assert!(ops.iter().any(|o| o.entity == "issues" && o.id == "i"), "and about the issue's change");
}

#[test]
fn a_create_cannot_start_deleted() {
    let (store, admin, eng, _) = setup();
    one(&store, &admin, "projects", "p", "create", json!({"name": "P", "team_ids": [eng], "deleted_at": "2027-01-01T00:00:00Z"})).unwrap();
    assert!(row(&store, "projects", "p")["deleted_at"].is_null());
    // Whatever time a client sends, the server stamps its own.
    store.set_now(Some(day_ms(2027, 1, 2)));
    one(&store, &admin, "projects", "p", "update", json!({"deleted_at": "2020-01-01T00:00:00Z"})).unwrap();
    assert_eq!(row(&store, "projects", "p")["deleted_at"], "2027-01-02T00:00:00.000Z");
}

// MARK: links

#[test]
fn link_labels_can_be_edited_and_cleared() {
    let (store, admin, eng, _) = setup();
    one(&store, &admin, "projects", "p", "create", json!({"name": "P", "team_ids": [eng]})).unwrap();
    one(&store, &admin, "project_links", "l", "create", json!({"project_id": "p", "url": "https://example.com/a", "label": "Spec"})).unwrap();
    one(&store, &admin, "project_links", "l", "update", json!({"label": "Spec v2"})).unwrap();
    assert_eq!(row(&store, "project_links", "l")["label"], "Spec v2");
    one(&store, &admin, "project_links", "l", "update", json!({"label": null})).unwrap();
    let l = row(&store, "project_links", "l");
    assert_eq!(l["label"], "https://example.com/a", "a cleared label falls back to the URL");
    assert_eq!(l["url"], "https://example.com/a");
}

// MARK: milestone → project

#[test]
fn a_milestone_becomes_a_project_in_one_batch() {
    let (store, admin, eng, app) = setup();
    let lead = store.create_user("Lead", None, "#111").unwrap();
    one(&store, &admin, "projects", "big", "create", json!({"name": "Big", "team_ids": [eng, app], "lead_id": lead, "priority": 2})).unwrap();
    one(&store, &admin, "milestones", "ms", "create", json!({"project_id": "big", "name": "Phase 2", "description": "Later work", "target_date": "2027-06-30"})).unwrap();
    one(&store, &admin, "issues", "a", "create", json!({"team_id": eng, "title": "a", "project_id": "big", "milestone_id": "ms"})).unwrap();
    one(&store, &admin, "issues", "b", "create", json!({"team_id": app, "title": "b", "project_id": "big", "milestone_id": "ms"})).unwrap();
    one(&store, &admin, "issues", "c", "create", json!({"team_id": eng, "title": "c", "project_id": "big"})).unwrap();

    // What the client sends for "Convert to project": the new project with the milestone's
    // name, description and target and the parent's lead, teams and priority; its issues;
    // then the milestone goes.
    store
        .mutate(&admin, None, &[
            mutation("projects", "new", "create", json!({
                "name": "Phase 2", "description": "Later work", "target_date": "2027-06-30", "status": "planned",
                "lead_id": lead, "team_ids": [eng, app], "lead_team_id": eng, "priority": 2,
            })),
            mutation("issues", "a", "update", json!({"project_id": "new", "milestone_id": null})),
            mutation("issues", "b", "update", json!({"project_id": "new", "milestone_id": null})),
            mutation("milestones", "ms", "delete", json!({})),
        ])
        .unwrap();
    let p = row(&store, "projects", "new");
    assert_eq!((p["name"].clone(), p["target_date"].clone(), p["priority"].clone()), (json!("Phase 2"), json!("2027-06-30"), json!(2)));
    assert_eq!(p["identifier"], "P-ENG-2");
    assert_eq!(row(&store, "issues", "a")["project_id"], "new");
    assert_eq!(row(&store, "issues", "b")["project_id"], "new");
    assert_eq!(row(&store, "issues", "c")["project_id"], "big", "issues outside the milestone stay");
    assert!(row(&store, "milestones", "ms").is_null());

    // A batch that fails part-way changes nothing.
    one(&store, &admin, "milestones", "ms2", "create", json!({"project_id": "big", "name": "Phase 3"})).unwrap();
    let err = store
        .mutate(&admin, None, &[
            mutation("projects", "bad", "create", json!({"name": "Phase 3", "team_ids": [eng]})),
            mutation("issues", "c", "update", json!({"project_id": "bad", "milestone_id": "ms"})),
            mutation("milestones", "ms2", "delete", json!({})),
        ])
        .unwrap_err();
    assert!(!err.message.is_empty());
    assert!(row(&store, "projects", "bad").is_null());
    assert!(!row(&store, "milestones", "ms2").is_null());
}

#[test]
fn projects_from_before_identifiers_get_one_on_upgrade() {
    let path = std::env::temp_dir().join(format!("tangent-projects-{}.db", uuid::Uuid::new_v4()));
    let path = path.to_str().unwrap().to_string();
    let (eng, app) = {
        let store = Store::open(&path).unwrap();
        let admin = store.create_user("Admin", None, "#000").unwrap();
        let (eng, _) = seed::create_team(&store, &admin, "ENG", "Engineering", "#123").unwrap();
        let (app, _) = seed::create_team(&store, &admin, "APP", "Apps", "#321").unwrap();
        for (id, teams, at) in [("old1", json!([eng]), "2025-01-01T00:00:00.000Z"), ("old2", json!([app, eng]), "2025-02-01T00:00:00.000Z"), ("old3", json!([eng]), "2025-03-01T00:00:00.000Z"), ("none", json!([]), "2025-04-01T00:00:00.000Z")] {
            one(&store, &admin, "projects", id, "create", json!({"name": id, "team_ids": teams})).unwrap();
            // As an older server wrote it: no identifier, no lead team.
            store.with_conn(|c| c.execute("UPDATE projects SET identifier = NULL, lead_team_id = NULL, created_at = ?2 WHERE id = ?1", [id, at])).unwrap();
        }
        store.with_conn(|c| c.execute("UPDATE teams SET project_seq = 0", [])).unwrap();
        (eng, app)
    };
    let store = Store::open(&path).unwrap();
    assert_eq!(row(&store, "projects", "old1")["identifier"], "P-ENG-1");
    assert_eq!(row(&store, "projects", "old2")["identifier"], "P-APP-1");
    assert_eq!(row(&store, "projects", "old2")["lead_team_id"], app.as_str());
    assert_eq!(row(&store, "projects", "old3")["identifier"], "P-ENG-2", "numbered in creation order");
    assert_eq!(row(&store, "projects", "old3")["lead_team_id"], eng.as_str());
    assert!(row(&store, "projects", "none")["identifier"].is_null(), "a project without teams waits for one");
    // Reopening changes nothing, and the next new project continues the sequence.
    drop(store);
    let store = Store::open(&path).unwrap();
    let admin = store.bootstrap().unwrap()["entities"]["users"].as_array().unwrap()[0]["id"].as_str().unwrap().to_string();
    one(&store, &admin, "projects", "new", "create", json!({"name": "new", "team_ids": [eng]})).unwrap();
    assert_eq!(row(&store, "projects", "new")["identifier"], "P-ENG-3");
    drop(store);
    let _ = std::fs::remove_file(&path);
}
