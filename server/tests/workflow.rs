//! Workflow status configuration, the default status, the locked Duplicate status, estimates
//! and due dates (`store/workflow.rs`).

use serde_json::{Value, json};
use tangent_server::store::{Mutation, Op};
use tangent_server::{Store, seed};

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
    store.mutate(actor, None, &[mutation(entity, id, kind, data)]).map_err(|e| e.message)
}

fn setup() -> (Store, String, String, Vec<(String, String)>) {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    let (team, states) = seed::create_team(&store, &admin, "eng", "Engineering", "#123").unwrap();
    (store, admin, team, states)
}

fn state(states: &[(String, String)], name: &str) -> String {
    states.iter().find(|(n, _)| n == name).unwrap().1.clone()
}

fn row(store: &Store, entity: &str, id: &str) -> Value {
    store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null)
}

fn locked_states(store: &Store, team: &str) -> Vec<Value> {
    store.bootstrap().unwrap()["entities"]["workflow_states"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["team_id"] == team && s["locked"] == true)
        .cloned()
        .collect()
}

#[test]
fn new_issues_start_in_the_teams_default_status() {
    let (store, admin, team, states) = setup();
    // Without a setting: the first unstarted status.
    one(&store, &admin, "issues", "i1", "create", json!({"team_id": team, "title": "A"})).unwrap();
    assert_eq!(row(&store, "issues", "i1")["state_id"], state(&states, "Todo"));

    // Only a backlog or unstarted status of this team can be the default.
    let err = one(&store, &admin, "teams", &team, "update", json!({"default_state_id": state(&states, "In Progress")})).unwrap_err();
    assert!(err.contains("backlog or unstarted"), "{err}");
    let (other, other_states) = seed::create_team(&store, &admin, "ops", "Ops", "#456").unwrap();
    let err = one(&store, &admin, "teams", &team, "update", json!({"default_state_id": state(&other_states, "Backlog")})).unwrap_err();
    assert!(err.contains("status of this team"), "{err}");

    one(&store, &admin, "teams", &team, "update", json!({"default_state_id": state(&states, "Backlog")})).unwrap();
    one(&store, &admin, "issues", "i2", "create", json!({"team_id": team, "title": "B"})).unwrap();
    assert_eq!(row(&store, "issues", "i2")["state_id"], state(&states, "Backlog"));
    // An explicit status still wins, and other teams keep their own default.
    one(&store, &admin, "issues", "i3", "create", json!({"team_id": team, "title": "C", "state_id": state(&states, "In Progress")})).unwrap();
    assert_eq!(row(&store, "issues", "i3")["state_id"], state(&states, "In Progress"));
    one(&store, &admin, "issues", "i4", "create", json!({"team_id": other, "title": "D"})).unwrap();
    assert_eq!(row(&store, "issues", "i4")["state_id"], state(&other_states, "Todo"));

    // Deleting the default status clears the setting; new issues fall back to Todo.
    one(&store, &admin, "workflow_states", "icebox", "create", json!({"team_id": team, "name": "Icebox", "type": "backlog", "position": 1.5})).unwrap();
    one(&store, &admin, "teams", &team, "update", json!({"default_state_id": "icebox"})).unwrap();
    let ops = one(&store, &admin, "workflow_states", "icebox", "delete", json!({})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "teams" && o.data.as_ref().is_some_and(|d| d["default_state_id"].is_null())), "the team change is synced");
    assert!(row(&store, "teams", &team)["default_state_id"].is_null());
    one(&store, &admin, "issues", "i5", "create", json!({"team_id": team, "title": "E"})).unwrap();
    assert_eq!(row(&store, "issues", "i5")["state_id"], state(&states, "Todo"));
}

#[test]
fn the_duplicate_status_is_locked_and_marking_a_duplicate_moves_the_issue() {
    let (store, admin, team, states) = setup();
    let dup = state(&states, "Duplicate");
    let locked = locked_states(&store, &team);
    assert_eq!(locked.len(), 1, "exactly one locked status per team");
    assert_eq!(locked[0]["id"], dup);
    assert_eq!(locked[0]["type"], "canceled");

    for (data, msg) in [(json!({"name": "Dupe"}), "reserved"), (json!({"type": "completed"}), "reserved")] {
        let err = one(&store, &admin, "workflow_states", &dup, "update", data).unwrap_err();
        assert!(err.contains(msg), "{err}");
    }
    assert!(one(&store, &admin, "workflow_states", &dup, "delete", json!({})).unwrap_err().contains("reserved"));
    assert!(one(&store, &admin, "workflow_states", &dup, "update", json!({"locked": false})).unwrap_err().contains("read-only"));
    // Colour, description and order stay editable.
    one(&store, &admin, "workflow_states", &dup, "update", json!({"color": "#E5484D", "description": "Same as another issue", "position": 6.5})).unwrap();
    let d = row(&store, "workflow_states", &dup);
    assert_eq!((d["color"].as_str(), d["description"].as_str(), d["locked"].as_bool()), (Some("#E5484D"), Some("Same as another issue"), Some(true)));

    // A team copied from another (its states sent in the same batch) has its Duplicate locked too.
    store
        .mutate(&admin, None, &[
            mutation("teams", "copy", "create", json!({"key": "CPY", "name": "Copy"})),
            mutation("workflow_states", "c-todo", "create", json!({"team_id": "copy", "name": "Todo", "type": "unstarted", "position": 0.0})),
            mutation("workflow_states", "c-dup", "create", json!({"team_id": "copy", "name": "Duplicate", "type": "canceled", "position": 1.0})),
        ])
        .unwrap();
    assert_eq!(locked_states(&store, "copy").iter().map(|s| s["id"].clone()).collect::<Vec<_>>(), [json!("c-dup")]);
    // A team created without a Duplicate status gets one.
    store
        .mutate(&admin, None, &[
            mutation("teams", "lean", "create", json!({"key": "LEAN", "name": "Lean"})),
            mutation("workflow_states", "l-todo", "create", json!({"team_id": "lean", "name": "Todo", "type": "unstarted"})),
        ])
        .unwrap();
    let lean = locked_states(&store, "lean");
    assert_eq!((lean.len(), lean[0]["name"].as_str(), lean[0]["type"].as_str()), (1, Some("Duplicate"), Some("canceled")));

    // Marking an issue as a duplicate of another moves it (not the original) to Duplicate.
    one(&store, &admin, "issues", "orig", "create", json!({"team_id": team, "title": "Original", "state_id": state(&states, "In Progress")})).unwrap();
    one(&store, &admin, "issues", "copy1", "create", json!({"team_id": team, "title": "Same thing", "state_id": state(&states, "Todo")})).unwrap();
    let ops = one(&store, &admin, "issue_relations", "r1", "create", json!({"issue_id": "copy1", "related_issue_id": "orig", "type": "duplicate"})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "issues" && o.id == "copy1"), "the move is synced");
    let moved = row(&store, "issues", "copy1");
    assert_eq!(moved["state_id"], dup);
    assert!(moved["canceled_at"].is_string(), "entering a canceled status sets canceled_at");
    assert_eq!(row(&store, "issues", "orig")["state_id"], state(&states, "In Progress"));
    // Other relations move nothing.
    one(&store, &admin, "issue_relations", "r2", "create", json!({"issue_id": "orig", "related_issue_id": "copy1", "type": "related"})).unwrap();
    assert_eq!(row(&store, "issues", "orig")["state_id"], state(&states, "In Progress"));
}

#[test]
fn status_deletes_keep_one_per_category_and_need_their_issues_moved() {
    let (store, admin, team, states) = setup();
    let err = one(&store, &admin, "workflow_states", &state(&states, "Todo"), "delete", json!({})).unwrap_err();
    assert!(err.contains("at least one status"), "{err}");
    let review = state(&states, "In Review");
    one(&store, &admin, "issues", "i1", "create", json!({"team_id": team, "title": "A", "state_id": review})).unwrap();
    let err = one(&store, &admin, "workflow_states", &review, "delete", json!({})).unwrap_err();
    assert!(err.contains("move them first"), "{err}");
    // The client moves the issues and deletes in one batch.
    store
        .mutate(&admin, None, &[
            mutation("issues", "i1", "update", json!({"state_id": state(&states, "In Progress")})),
            mutation("workflow_states", &review, "delete", json!({})),
        ])
        .unwrap();
    assert!(row(&store, "workflow_states", &review).is_null());
    // Renames need a name; descriptions are free text; statuses stay in their team.
    assert!(one(&store, &admin, "workflow_states", &state(&states, "Todo"), "update", json!({"name": "  "})).unwrap_err().contains("needs a name"));
    one(&store, &admin, "workflow_states", &state(&states, "Todo"), "update", json!({"description": "Ready to pick up"})).unwrap();
    assert_eq!(row(&store, "workflow_states", &state(&states, "Todo"))["description"], "Ready to pick up");
    let (other, _) = seed::create_team(&store, &admin, "ops", "Ops", "#456").unwrap();
    assert!(one(&store, &admin, "workflow_states", &state(&states, "Todo"), "update", json!({"team_id": other})).unwrap_err().contains("another team"));
    // Recategorising the only status of a category would empty it.
    let err = one(&store, &admin, "workflow_states", &state(&states, "Todo"), "update", json!({"type": "started"})).unwrap_err();
    assert!(err.contains("at least one status"), "{err}");
    // A category with two statuses (Canceled and Duplicate) can give one away.
    one(&store, &admin, "workflow_states", &state(&states, "Canceled"), "update", json!({"type": "completed"})).unwrap();
    assert_eq!(row(&store, "workflow_states", &state(&states, "Canceled"))["type"], "completed");
}

#[test]
fn estimates_follow_the_teams_scale() {
    let (store, admin, team, _) = setup();
    one(&store, &admin, "issues", "i", "create", json!({"team_id": team, "title": "A"})).unwrap();
    let set = |v: Value| one(&store, &admin, "issues", "i", "update", json!({"estimate": v}));
    assert!(set(json!(3)).unwrap_err().contains("turned off"), "estimates are opt-in");
    assert!(one(&store, &admin, "issues", "i2", "create", json!({"team_id": team, "title": "B", "estimate": 2})).unwrap_err().contains("turned off"));

    assert!(one(&store, &admin, "teams", &team, "update", json!({"estimates_enabled": true, "estimate_scale": "huge"})).unwrap_err().contains("estimate_scale"));
    one(&store, &admin, "teams", &team, "update", json!({"estimates_enabled": true})).unwrap();
    let t = row(&store, "teams", &team);
    assert_eq!((t["estimate_scale"].as_str(), t["estimates_enabled"].as_bool()), (Some("fibonacci"), Some(true)), "Fibonacci by default");
    set(json!(5)).unwrap();
    assert_eq!(row(&store, "issues", "i")["estimate"], 5);
    let err = set(json!(4)).unwrap_err();
    assert!(err.contains("1, 2, 3, 5, 8"), "{err}");
    assert!(set(json!(0)).unwrap_err().contains("one of"), "zero needs the explicit option");
    assert!(set(json!(13)).unwrap_err().contains("one of"), "13 needs the extended range");
    assert!(set(json!("five")).unwrap_err().contains("wrong type"));
    set(Value::Null).unwrap();
    assert!(row(&store, "issues", "i")["estimate"].is_null(), "an estimate can be cleared");

    one(&store, &admin, "teams", &team, "update", json!({"estimate_extended": true, "estimate_allow_zero": true})).unwrap();
    set(json!(0)).unwrap();
    set(json!(21)).unwrap();

    one(&store, &admin, "teams", &team, "update", json!({"estimate_scale": "exponential", "estimate_extended": false, "estimate_allow_zero": false})).unwrap();
    set(json!(16)).unwrap();
    assert!(set(json!(3)).unwrap_err().contains("1, 2, 4, 8, 16"));
    one(&store, &admin, "teams", &team, "update", json!({"estimate_scale": "linear"})).unwrap();
    set(json!(4)).unwrap();
    assert!(set(json!(8)).unwrap_err().contains("1, 2, 3, 4, 5"));
    // T-shirt sizes are stored as the points they stand for (XS 1, S 2, M 3, L 5, XL 8).
    one(&store, &admin, "teams", &team, "update", json!({"estimate_scale": "tshirt", "estimate_blank_as_one": true})).unwrap();
    set(json!(8)).unwrap();
    assert!(set(json!(4)).unwrap_err().contains("one of"));
    assert_eq!(row(&store, "teams", &team)["estimate_blank_as_one"], true);

    // Turning estimates off keeps stored values but refuses new ones.
    one(&store, &admin, "teams", &team, "update", json!({"estimates_enabled": false})).unwrap();
    assert_eq!(row(&store, "issues", "i")["estimate"], 8);
    assert!(set(json!(2)).unwrap_err().contains("turned off"));
    set(Value::Null).unwrap();
}

#[test]
fn due_dates_are_plain_dates() {
    let (store, admin, team, _) = setup();
    let err = one(&store, &admin, "issues", "i", "create", json!({"team_id": team, "title": "A", "due_date": "next friday"})).unwrap_err();
    assert!(err.contains("due_date"), "{err}");
    one(&store, &admin, "issues", "i", "create", json!({"team_id": team, "title": "A", "due_date": "2026-12-11"})).unwrap();
    assert_eq!(row(&store, "issues", "i")["due_date"], "2026-12-11");
    assert!(one(&store, &admin, "issues", "i", "update", json!({"due_date": "2026-13-01"})).unwrap_err().contains("due_date"));
    one(&store, &admin, "issues", "i", "update", json!({"due_date": "2027-01-04"})).unwrap();
    assert_eq!(row(&store, "issues", "i")["due_date"], "2027-01-04");
    one(&store, &admin, "issues", "i", "update", json!({"due_date": null})).unwrap();
    assert!(row(&store, "issues", "i")["due_date"].is_null(), "a due date can be cleared");
}

#[test]
fn opening_an_older_database_locks_or_adds_the_duplicate_status_once() {
    let dir = std::env::temp_dir().join(format!("tangent-workflow-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.db");
    let path = path.to_str().unwrap();
    let _ = std::fs::remove_file(path);
    let (a, b) = {
        let store = Store::open(path).unwrap();
        let admin = store.create_user("Admin", None, "#000").unwrap();
        let (a, _) = seed::create_team(&store, &admin, "AAA", "A", "#111").unwrap();
        let (b, _) = seed::create_team(&store, &admin, "BBB", "B", "#222").unwrap();
        // As a server from before the lock: A's Duplicate is an ordinary status, B has none.
        store.with_conn(|c| {
            c.execute("UPDATE workflow_states SET locked = 0", []).unwrap();
            c.execute("DELETE FROM workflow_states WHERE team_id = ?1 AND name = 'Duplicate'", [&b]).unwrap();
        });
        (a, b)
    };
    for _ in 0..2 {
        let store = Store::open(path).unwrap();
        let (la, lb) = (locked_states(&store, &a), locked_states(&store, &b));
        assert_eq!((la.len(), lb.len()), (1, 1), "one locked status per team, however often the database opens");
        let names = |t: &str| {
            store.bootstrap().unwrap()["entities"]["workflow_states"].as_array().unwrap().iter().filter(|s| s["team_id"] == t && s["name"] == "Duplicate").count()
        };
        assert_eq!((names(&a), names(&b)), (1, 1), "A's existing status was locked, not duplicated");
        let ops = store.ops_since(0, 10_000).unwrap();
        assert!(ops.iter().any(|o| o.entity == "workflow_states" && o.id == lb[0]["id"].as_str().unwrap()), "replicas hear about the change");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
