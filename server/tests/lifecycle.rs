//! Issue lifecycle: moving issues between teams (new number, old identifiers kept as aliases,
//! status mapped, labels, project and cycle dropped when they don't apply), the trash with
//! restore and a 30-day purge, auto-close and auto-archive, and recurring issues.

use serde_json::{Value, json};
use tangent_server::store::{Mutation, Op};
use tangent_server::time::{DAY_MS, days_from_civil};
use tangent_server::{Store, lookup, seed};

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
    store.mutate(actor, None, &[mutation(entity, id, kind, data)]).map_err(|e| e.message)
}

fn rows(store: &Store, entity: &str) -> Vec<Value> {
    store.bootstrap().unwrap()["entities"][entity].as_array().cloned().unwrap_or_default()
}

fn row(store: &Store, entity: &str, id: &str) -> Value {
    rows(store, entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
}

fn state(states: &[(String, String)], name: &str) -> String {
    states.iter().find(|(n, _)| n == name).map(|(_, id)| id.clone()).unwrap()
}

fn day_ms(y: i64, m: i64, d: i64) -> i64 {
    days_from_civil(y, m, d) * DAY_MS
}

struct World {
    store: Store,
    admin: String,
    eng: String,
    app: String,
    eng_states: Vec<(String, String)>,
    app_states: Vec<(String, String)>,
}

fn world() -> World {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(day_ms(2027, 3, 1)));
    let admin = store.create_user("Admin", Some("admin@example.com"), "#000").unwrap();
    let (eng, eng_states) = seed::create_team(&store, &admin, "ENG", "Engineering", "#123").unwrap();
    let (app, app_states) = seed::create_team(&store, &admin, "APP", "Apps", "#321").unwrap();
    World { store, admin, eng, app, eng_states, app_states }
}

fn identifier_of(store: &Store, r: &str) -> Option<String> {
    store.with_conn(|c| lookup::issue(c, r).ok().map(|i| i["id"].as_str().unwrap().to_string()))
}

// MARK: moving between teams (ISS-16, ISS-17)

#[test]
fn moving_an_issue_renumbers_it_and_old_identifiers_keep_resolving() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    // Labels: a workspace label stays, a team label maps to the new team's label of the same
    // name, and a team label the new team has no match for is dropped.
    one(s, a, "labels", "bug", "create", json!({"name": "Bug"})).unwrap();
    one(s, a, "labels", "eng-backend", "create", json!({"name": "Backend", "team_id": w.eng})).unwrap();
    one(s, a, "labels", "app-backend", "create", json!({"name": "backend", "team_id": w.app})).unwrap();
    one(s, a, "labels", "eng-only", "create", json!({"name": "Infra", "team_id": w.eng})).unwrap();
    one(s, a, "projects", "p-eng", "create", json!({"name": "Engine", "team_ids": [w.eng]})).unwrap();
    one(s, a, "teams", &w.eng, "update", json!({"cycles_enabled": true})).unwrap();
    let cycle = rows(s, "cycles").into_iter().find(|c| c["team_id"] == w.eng.as_str()).unwrap()["id"].as_str().unwrap().to_string();
    one(s, a, "issues", "filler", "create", json!({"team_id": w.app, "title": "Already in Apps"})).unwrap();
    one(
        s,
        a,
        "issues",
        "i",
        "create",
        json!({"team_id": w.eng, "title": "Move me", "state_id": state(&w.eng_states, "In Review"),
               "label_ids": ["bug", "eng-backend", "eng-only"], "project_id": "p-eng", "cycle_id": cycle}),
    )
    .unwrap();
    assert_eq!(row(s, "issues", "i")["number"], 1);

    // (Later than the creation grace window, so history lists the move.)
    s.set_now(Some(day_ms(2027, 3, 1) + 10 * 60_000));
    let ops = one(s, a, "issues", "i", "update", json!({"team_id": w.app})).unwrap();
    let i = row(s, "issues", "i");
    assert_eq!(i["team_id"], w.app.as_str());
    assert_eq!(i["number"], 2, "the next number in the new team");
    assert_eq!(i["state_id"], state(&w.app_states, "In Review"), "the same-named status of the same type");
    assert_eq!(i["label_ids"], json!(["bug", "app-backend"]));
    assert!(i["project_id"].is_null(), "the project does not include the new team");
    assert!(i["cycle_id"].is_null(), "cycles belong to one team");
    assert_eq!(i["previous_identifiers"], json!(["ENG-1"]));
    assert!(ops.iter().any(|o| o.entity == "issues" && o.id == "i"), "clients hear about the move");
    let moved = tangent_server::history::entries_of(s, "i", a).unwrap();
    let team_change = moved.iter().find(|e| e.field.as_deref() == Some("team_id")).expect("history records the move");
    assert_eq!((team_change.from.clone(), team_change.to.clone()), (Some(json!(w.eng)), Some(json!(w.app))));

    // The old identifier, any case, and an old issue link still find it.
    assert_eq!(identifier_of(s, "ENG-1").as_deref(), Some("i"));
    assert_eq!(identifier_of(s, "eng-1").as_deref(), Some("i"));
    assert_eq!(identifier_of(s, "https://tangent.example/team/ENG/issue/ENG-1/move-me").as_deref(), Some("i"));
    assert_eq!(identifier_of(s, "APP-2").as_deref(), Some("i"));
    // A team key renamed later still reaches the alias.
    one(s, a, "teams", &w.eng, "update", json!({"key": "CORE"})).unwrap();
    assert_eq!(identifier_of(s, "ENG-1").as_deref(), Some("i"));
    assert_eq!(identifier_of(s, "CORE-1").as_deref(), Some("i"));
    // The old number is never handed out again.
    one(s, a, "issues", "next", "create", json!({"team_id": w.eng, "title": "Next"})).unwrap();
    assert_eq!(row(s, "issues", "next")["number"], 2);

    // Moving back (an undo) gives the issue its old number again.
    one(s, a, "issues", "i", "update", json!({"team_id": w.eng})).unwrap();
    let i = row(s, "issues", "i");
    assert_eq!(i["number"], 1);
    assert_eq!(i["previous_identifiers"], json!(["APP-2"]));
    assert_eq!(identifier_of(s, "APP-2").as_deref(), Some("i"));
    assert_eq!(identifier_of(s, "CORE-1").as_deref(), Some("i"));
}

#[test]
fn a_move_keeps_what_still_applies_and_maps_status_to_the_nearest_type() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    one(s, a, "projects", "shared", "create", json!({"name": "Shared", "team_ids": [w.eng, w.app]})).unwrap();
    // APP has no status named "In Progress": the first started status by position wins.
    one(s, a, "workflow_states", &state(&w.app_states, "In Progress"), "update", json!({"name": "Doing"})).unwrap();
    one(s, a, "issues", "i", "create", json!({"team_id": w.eng, "title": "Shared work", "project_id": "shared", "state_id": state(&w.eng_states, "In Progress")}))
        .unwrap();
    one(s, a, "issues", "j", "create", json!({"team_id": w.eng, "title": "Explicit"})).unwrap();
    // Several issues move in one batch (the bulk action), one with an explicit status.
    s.mutate(
        a,
        None,
        &[
            mutation("issues", "i", "update", json!({"team_id": w.app})),
            mutation("issues", "j", "update", json!({"team_id": w.app, "state_id": state(&w.app_states, "Done")})),
        ],
    )
    .unwrap();
    let i = row(s, "issues", "i");
    assert_eq!(i["project_id"], "shared", "the project includes the new team");
    assert_eq!(i["state_id"], state(&w.app_states, "In Progress"), "now named Doing");
    assert_eq!(row(s, "issues", "j")["state_id"], state(&w.app_states, "Done"));
    // A status of the old team is refused.
    let err = one(s, a, "issues", "j", "update", json!({"team_id": w.eng, "state_id": state(&w.app_states, "Todo")})).unwrap_err();
    assert!(err.contains("state does not belong"), "{err}");
}

// MARK: trash (ISS-19)

#[test]
fn trashed_issues_restore_and_are_purged_after_thirty_days() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let t0 = day_ms(2027, 3, 1);
    one(s, a, "issues", "i", "create", json!({"team_id": w.eng, "title": "Oops"})).unwrap();
    one(s, a, "comments", "c", "create", json!({"issue_id": "i", "body": "note"})).unwrap();
    // A create cannot start in the trash.
    one(s, a, "issues", "k", "create", json!({"team_id": w.eng, "title": "K", "trashed_at": "2027-01-01T00:00:00Z"})).unwrap();
    assert!(row(s, "issues", "k")["trashed_at"].is_null());

    // Trashing is an update the server stamps with its own time; trashing again keeps it.
    s.set_now(Some(t0 + DAY_MS));
    one(s, a, "issues", "i", "update", json!({"trashed_at": "1999-01-01T00:00:00Z"})).unwrap();
    assert_eq!(row(s, "issues", "i")["trashed_at"], "2027-03-02T00:00:00.000Z");
    s.set_now(Some(t0 + 2 * DAY_MS));
    one(s, a, "issues", "i", "update", json!({"trashed_at": "now"})).unwrap();
    assert_eq!(row(s, "issues", "i")["trashed_at"], "2027-03-02T00:00:00.000Z");
    // Restore (undo) clears it; trash again on day 3.
    one(s, a, "issues", "i", "update", json!({"trashed_at": null})).unwrap();
    assert!(row(s, "issues", "i")["trashed_at"].is_null());
    s.set_now(Some(t0 + 3 * DAY_MS));
    one(s, a, "issues", "i", "update", json!({"trashed_at": "now"})).unwrap();

    s.set_now(Some(t0 + 32 * DAY_MS));
    s.tick().unwrap();
    assert!(!row(s, "issues", "i").is_null(), "29 days later it is still recoverable");
    s.set_now(Some(t0 + 33 * DAY_MS));
    let ops = s.tick().unwrap();
    assert!(row(s, "issues", "i").is_null(), "purged after 30 days");
    assert!(row(s, "comments", "c").is_null(), "with its comments");
    assert!(ops.iter().any(|o| o.entity == "issues" && o.id == "i" && o.kind == "delete"), "clients hear about the purge");
    assert!(!row(s, "issues", "k").is_null(), "untouched issues stay");
}

// MARK: auto-close (ISS-20)

#[test]
fn auto_close_closes_idle_issues_logs_it_and_tells_subscribers() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let maya = s.create_user("Maya", Some("maya@example.com"), "#f0f").unwrap();
    let t0 = day_ms(2027, 3, 1);
    // Settings are checked: whole months from the allowed list, and a closed status of the team.
    assert!(one(s, a, "teams", &w.eng, "update", json!({"auto_close_months": 2})).unwrap_err().contains("auto_close_months"));
    let err = one(s, a, "teams", &w.eng, "update", json!({"auto_close_months": 3, "auto_close_state_id": state(&w.eng_states, "Todo")})).unwrap_err();
    assert!(err.contains("closed status"), "{err}");
    let err = one(s, a, "teams", &w.eng, "update", json!({"auto_close_state_id": state(&w.app_states, "Canceled")})).unwrap_err();
    assert!(err.contains("closed status"), "{err}");
    one(s, a, "teams", &w.eng, "update", json!({"auto_close_months": 3, "cycles_enabled": true})).unwrap();
    let running = rows(s, "cycles").into_iter().find(|c| c["team_id"] == w.eng.as_str() && c["number"] == 1).unwrap()["id"].as_str().unwrap().to_string();
    one(s, a, "projects", "active", "create", json!({"name": "Active", "team_ids": [w.eng], "status": "started"})).unwrap();

    one(s, a, "issues", "stale", "create", json!({"team_id": w.eng, "title": "Stale"})).unwrap();
    one(s, a, "issue_subscriptions", "sub", "create", json!({"issue_id": "stale", "user_id": maya})).unwrap();
    one(s, a, "issues", "in-cycle", "create", json!({"team_id": w.eng, "title": "Planned", "cycle_id": running})).unwrap();
    one(s, a, "issues", "in-project", "create", json!({"team_id": w.eng, "title": "Project work", "project_id": "active"})).unwrap();
    one(s, a, "issues", "due-later", "create", json!({"team_id": w.eng, "title": "Due later", "due_date": "2027-12-31"})).unwrap();
    one(s, a, "issues", "done", "create", json!({"team_id": w.eng, "title": "Done", "state_id": state(&w.eng_states, "Done")})).unwrap();
    one(s, a, "issues", "other-team", "create", json!({"team_id": w.app, "title": "Apps"})).unwrap();
    one(s, a, "issues", "talked", "create", json!({"team_id": w.eng, "title": "Has a fresh comment"})).unwrap();

    // Two months on: nothing is idle long enough. A comment keeps "talked" alive later on.
    s.set_now(Some(t0 + 60 * DAY_MS));
    s.tick().unwrap();
    one(s, a, "comments", "fresh", "create", json!({"issue_id": "talked", "body": "still relevant"})).unwrap();
    assert_eq!(row(s, "issues", "stale")["state_id"], state(&w.eng_states, "Todo"));

    // Three months and a day after the last change: closed into the first canceled status.
    s.set_now(Some(t0 + 91 * DAY_MS));
    let ops = s.tick().unwrap();
    let stale = row(s, "issues", "stale");
    assert_eq!(stale["state_id"], state(&w.eng_states, "Canceled"));
    assert!(stale["canceled_at"].is_string());
    for id in ["in-project", "due-later", "talked"] {
        assert_eq!(row(s, "issues", id)["state_id"], state(&w.eng_states, "Todo"), "{id} is left open");
    }
    assert_eq!(row(s, "issues", "done")["state_id"], state(&w.eng_states, "Done"));
    assert_eq!(row(s, "issues", "other-team")["state_id"], state(&w.app_states, "Todo"), "the other team has it off");
    // The cycle ended and rolled its issue over; it is in the running cycle now, so it stays open.
    assert_eq!(row(s, "issues", "in-cycle")["state_id"], state(&w.eng_states, "Todo"));

    // Logged in history under the server's own actor, and subscribers hear about it.
    let actor = ops.iter().find(|o| o.entity == "issues" && o.id == "stale").and_then(|o| o.actor_id.clone()).unwrap();
    assert_eq!(row(s, "users", &actor)["kind"], "system");
    assert_eq!(row(s, "users", &actor)["name"], "Tangent");
    let h = tangent_server::history::entries_of(s, "stale", a).unwrap();
    let last = h.last().unwrap();
    assert_eq!((last.field.as_deref(), last.actor_id.as_deref()), (Some("state_id"), Some(actor.as_str())));
    let alert = rows(s, "notifications").into_iter().find(|n| n["user_id"] == maya.as_str() && n["issue_id"] == "stale").expect("maya is told");
    assert_eq!(alert["kind"], "status");

    // A second tick at the same time changes nothing.
    assert!(s.tick().unwrap().iter().all(|o| o.entity != "issues"));
}

// MARK: auto-archive (ISS-21)

#[test]
fn auto_archive_waits_for_the_family_but_allows_active_projects_and_tells_the_creator() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let maya = s.create_user("Maya", Some("maya@example.com"), "#f0f").unwrap();
    let t0 = day_ms(2027, 3, 1);
    let done = state(&w.eng_states, "Done");
    assert!(one(s, a, "teams", &w.eng, "update", json!({"auto_archive_months": 4})).unwrap_err().contains("auto_archive_months"));
    one(s, a, "teams", &w.eng, "update", json!({"auto_archive_months": 1})).unwrap();
    one(s, a, "projects", "open", "create", json!({"name": "Open project", "team_ids": [w.eng], "status": "started"})).unwrap();

    one(s, &maya, "issues", "solo", "create", json!({"team_id": w.eng, "title": "Solo", "state_id": done})).unwrap();
    one(s, a, "issues", "parent", "create", json!({"team_id": w.eng, "title": "Parent", "state_id": done})).unwrap();
    one(s, a, "issues", "child-open", "create", json!({"team_id": w.eng, "title": "Child", "parent_id": "parent"})).unwrap();
    one(s, a, "issues", "in-project", "create", json!({"team_id": w.eng, "title": "Project", "state_id": done, "project_id": "open"})).unwrap();
    one(s, a, "issues", "open", "create", json!({"team_id": w.eng, "title": "Still open"})).unwrap();
    // Adding the open child reopened nothing: the parent stays done.
    assert_eq!(row(s, "issues", "parent")["state_id"], done);

    s.set_now(Some(t0 + 29 * DAY_MS));
    s.tick().unwrap();
    assert!(row(s, "issues", "solo")["archived_at"].is_null(), "not a month yet");

    s.set_now(Some(t0 + 31 * DAY_MS));
    s.tick().unwrap();
    assert!(row(s, "issues", "solo")["archived_at"].is_string(), "closed and idle for a month");
    assert!(row(s, "issues", "parent")["archived_at"].is_null(), "waits for its open sub-issue");
    assert!(row(s, "issues", "in-project")["archived_at"].is_string(), "a project can still be active");
    assert!(row(s, "issues", "open")["archived_at"].is_null());
    let told = rows(s, "notifications").into_iter().find(|n| n["user_id"] == maya.as_str() && n["issue_id"] == "solo").expect("the creator is told");
    assert_eq!(told["kind"], "auto_archived");
    // Archived issues are still found by identifier and search.
    assert_eq!(identifier_of(s, "ENG-1").as_deref(), Some("solo"));

    // The child closes and the project completes; a month later, the family archives together.
    one(s, a, "issues", "child-open", "update", json!({"state_id": done})).unwrap();
    one(s, a, "projects", "open", "update", json!({"status": "completed"})).unwrap();
    s.set_now(Some(t0 + 62 * DAY_MS));
    s.tick().unwrap();
    for id in ["parent", "child-open", "in-project"] {
        assert!(row(s, "issues", id)["archived_at"].is_string(), "{id} archived");
    }
}

#[test]
fn auto_archive_waits_for_the_cycle_to_finish() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let t0 = day_ms(2027, 3, 1);
    one(s, a, "teams", &w.eng, "update", json!({"auto_archive_months": 1, "cycles_enabled": true, "cycle_duration_weeks": 8})).unwrap();
    let running = rows(s, "cycles").into_iter().find(|c| c["team_id"] == w.eng.as_str() && c["number"] == 1).unwrap();
    one(s, a, "issues", "i", "create", json!({"team_id": w.eng, "title": "In cycle", "state_id": state(&w.eng_states, "Done"), "cycle_id": running["id"]})).unwrap();
    s.set_now(Some(t0 + 40 * DAY_MS));
    s.tick().unwrap();
    assert!(row(s, "issues", "i")["archived_at"].is_null(), "the cycle is still running");
    s.set_now(Some(t0 + 70 * DAY_MS));
    s.tick().unwrap();
    assert!(row(s, "issues", "i")["archived_at"].is_null(), "the cycle finished less than a month ago");
    s.set_now(Some(t0 + 101 * DAY_MS));
    s.tick().unwrap();
    assert!(row(s, "issues", "i")["archived_at"].is_string(), "the cycle finished a full period ago");
}

// MARK: recurring issues (ISS-06, CYC-24)

#[test]
fn recurring_issues_spawn_on_their_cadence_into_the_cycle_covering_the_due_date() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let t0 = day_ms(2027, 3, 1); // a Monday
    one(s, a, "teams", &w.eng, "update", json!({"cycles_enabled": true, "upcoming_cycle_count": 3})).unwrap();
    one(s, a, "labels", "chore", "create", json!({"name": "Chore", "team_id": w.eng})).unwrap();
    // Bad cadences are refused.
    let bad = one(s, a, "recurring_issues", "r0", "create", json!({"team_id": w.eng, "title": "x", "starts_on": "2027-03-02", "unit": "fortnight"}));
    assert!(bad.unwrap_err().contains("unit"));
    let bad = one(s, a, "recurring_issues", "r0", "create", json!({"team_id": w.eng, "title": "x", "starts_on": "soon"}));
    assert!(bad.unwrap_err().contains("starts_on"));

    one(
        s,
        a,
        "recurring_issues",
        "r",
        "create",
        json!({"team_id": w.eng, "title": "Weekly report", "description": "Send it", "priority": 3, "label_ids": ["chore"],
               "assignee_id": a, "starts_on": "2027-03-03", "every": 1, "unit": "week", "due_in_days": 16}),
    )
    .unwrap();
    let r = row(s, "recurring_issues", "r");
    assert_eq!(r["next_on"], "2027-03-03");
    assert_eq!(r["creator_id"], a);

    // Not yet: the first date is Wednesday.
    s.set_now(Some(t0 + DAY_MS));
    s.tick().unwrap();
    assert!(rows(s, "issues").is_empty());

    s.set_now(Some(t0 + 2 * DAY_MS + 3_600_000));
    s.tick().unwrap();
    let made: Vec<Value> = rows(s, "issues").into_iter().filter(|i| i["recurring_id"] == "r").collect();
    assert_eq!(made.len(), 1);
    let first = &made[0];
    assert_eq!(first["title"], "Weekly report");
    assert_eq!(first["description"], "Send it");
    assert_eq!(first["priority"], 3);
    assert_eq!(first["label_ids"], json!(["chore"]));
    assert_eq!(first["assignee_id"], a);
    assert_eq!(first["creator_id"], a);
    assert_eq!(first["due_date"], "2027-03-19");
    // Cycles are two weeks from Monday 1 March: the 19th falls in cycle 2.
    let cycle2 = rows(s, "cycles").into_iter().find(|c| c["team_id"] == w.eng.as_str() && c["number"] == 2).unwrap();
    assert_eq!(first["cycle_id"], cycle2["id"], "the cycle that covers the due date");
    let r = row(s, "recurring_issues", "r");
    assert_eq!(r["next_on"], "2027-03-10");
    assert_eq!(r["last_issue_id"], first["id"]);

    // The same day again: nothing new. A week later: the next one.
    s.tick().unwrap();
    assert_eq!(rows(s, "issues").len(), 1);
    s.set_now(Some(t0 + 9 * DAY_MS));
    s.tick().unwrap();
    assert_eq!(rows(s, "issues").len(), 2);

    // Paused: nothing. Resumed after a long pause: one issue, not a backlog of them.
    one(s, a, "recurring_issues", "r", "update", json!({"paused": true})).unwrap();
    s.set_now(Some(t0 + 30 * DAY_MS));
    s.tick().unwrap();
    assert_eq!(rows(s, "issues").len(), 2);
    one(s, a, "recurring_issues", "r", "update", json!({"paused": false})).unwrap();
    s.tick().unwrap();
    assert_eq!(rows(s, "issues").len(), 3);
    assert_eq!(row(s, "recurring_issues", "r")["next_on"], "2027-04-07", "the next date after today, on the same weekday");
}

#[test]
fn an_issue_converted_to_recurring_is_the_first_instance_and_months_keep_their_day() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    one(s, a, "issues", "src", "create", json!({"team_id": w.eng, "title": "Pay invoices", "priority": 2})).unwrap();
    one(
        s,
        a,
        "recurring_issues",
        "m",
        "create",
        json!({"team_id": w.eng, "title": "Pay invoices", "priority": 2, "starts_on": "2027-01-31", "every": 1, "unit": "month", "source_issue_id": "src"}),
    )
    .unwrap();
    assert_eq!(row(s, "issues", "src")["recurring_id"], "m", "the converted issue is part of the series");
    // Starting in the past: the next date is the first one from today on (2027-03-01 is today),
    // and the 31st clamps to the month's last day without drifting.
    assert_eq!(row(s, "recurring_issues", "m")["next_on"], "2027-03-31");
    s.set_now(Some(day_ms(2027, 3, 31)));
    s.tick().unwrap();
    assert_eq!(row(s, "recurring_issues", "m")["next_on"], "2027-04-30");
    s.set_now(Some(day_ms(2027, 4, 30)));
    s.tick().unwrap();
    assert_eq!(row(s, "recurring_issues", "m")["next_on"], "2027-05-31");
    assert_eq!(rows(s, "issues").into_iter().filter(|i| i["recurring_id"] == "m").count(), 3);
    // Deleting the series leaves its issues.
    one(s, a, "recurring_issues", "m", "delete", json!({})).unwrap();
    assert_eq!(rows(s, "issues").len(), 3);
}

// MARK: history (ISS-03, ISS-12)

#[test]
fn changes_right_after_creating_count_as_creation_and_description_versions_restore() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let t0 = day_ms(2027, 3, 1);
    one(s, a, "teams", &w.eng, "update", json!({"verbose_history": true})).unwrap();
    one(s, a, "issues", "i", "create", json!({"team_id": w.eng, "title": "Draft", "description": "v1"})).unwrap();
    // Within the grace window: part of creating it.
    s.set_now(Some(t0 + 60_000));
    one(s, a, "issues", "i", "update", json!({"priority": 2, "title": "Better title"})).unwrap();
    // After it: history.
    s.set_now(Some(t0 + 10 * 60_000));
    one(s, a, "issues", "i", "update", json!({"priority": 1})).unwrap();
    let h = tangent_server::history::entries_of(s, "i", a).unwrap();
    let kinds: Vec<(String, Option<String>)> = h.iter().map(|e| (e.kind.to_string(), e.field.clone())).collect();
    assert_eq!(kinds, vec![("created".to_string(), None), ("changed".to_string(), Some("priority".to_string()))]);
    assert_eq!(h[1].from, Some(json!(2)), "the change is measured from the issue as created");

    // Description versions: typing bursts merge; another person's edit is its own version.
    let maya = s.create_user("Maya", None, "#f0f").unwrap();
    s.set_now(Some(t0 + 20 * 60_000));
    one(s, a, "issues", "i", "update", json!({"description": "v2 dra"})).unwrap();
    s.set_now(Some(t0 + 20 * 60_000 + 5_000));
    one(s, a, "issues", "i", "update", json!({"description": "v2 draft"})).unwrap();
    s.set_now(Some(t0 + 40 * 60_000));
    one(s, &maya, "issues", "i", "update", json!({"description": "v3 by Maya"})).unwrap();
    let versions = tangent_server::history::description_versions_of(s, "i", a).unwrap();
    let texts: Vec<&str> = versions.iter().map(|v| v.description.as_str()).collect();
    assert_eq!(texts, vec!["v3 by Maya", "v2 draft", "v1"], "newest first");
    assert_eq!(versions[0].actor_id.as_deref(), Some(maya.as_str()));
    assert!(versions[0].current && !versions[1].current);
    // Restoring is an ordinary update, and becomes the newest version.
    s.set_now(Some(t0 + 50 * 60_000));
    one(s, a, "issues", "i", "update", json!({"description": versions[2].description})).unwrap();
    assert_eq!(row(s, "issues", "i")["description"], "v1");
    let versions = tangent_server::history::description_versions_of(s, "i", a).unwrap();
    assert_eq!(versions.len(), 4);
    assert_eq!(versions[0].description, "v1");
}

// MARK: private teams and the HTTP API

#[test]
fn a_move_into_a_private_team_removes_the_issue_from_outsiders_replicas() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let maya = s.create_user("Maya", Some("maya@example.com"), "#f0f").unwrap();
    one(s, a, "teams", &w.app, "update", json!({"private": true})).unwrap();
    one(s, a, "issues", "i", "create", json!({"team_id": w.eng, "title": "Secret soon"})).unwrap();
    let ops = one(s, a, "issues", "i", "update", json!({"team_id": w.app})).unwrap();
    let gone = ops.iter().find(|o| o.entity == "issues" && o.id == "i" && o.kind == "delete").expect("an op removes it");
    assert!(gone.visible_to(&maya), "maya, outside the private team, drops it");
    assert!(!gone.visible_to(a), "members keep it");
    // Search no longer finds it for her, and the trash hides issues from search for everyone.
    one(s, a, "issues", "t", "create", json!({"team_id": w.eng, "title": "Trashed zebra"})).unwrap();
    let found = |q: &str, who: &str| {
        s.with_conn(|c| {
            let access = tangent_server::access::Access::for_user(c, who).unwrap();
            tangent_server::search::find(c, &access, q, "", &[], tangent_server::search::Options { comments: false }).unwrap().len()
        })
    };
    assert_eq!(found("zebra", a), 1);
    one(s, a, "issues", "t", "update", json!({"trashed_at": "now"})).unwrap();
    assert_eq!(found("zebra", a), 0);
    assert_eq!(found("secret", &maya), 0);
}

#[tokio::test]
async fn description_versions_over_http() {
    use std::sync::Arc;
    let w = world();
    let token = w.store.create_token(&w.admin, "test").unwrap();
    one(&w.store, &w.admin, "issues", "i", "create", json!({"team_id": w.eng, "title": "T", "description": "first"})).unwrap();
    w.store.set_now(Some(day_ms(2027, 3, 2)));
    one(&w.store, &w.admin, "issues", "i", "update", json!({"description": "second"})).unwrap();
    let store = Arc::new(w.store);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, tangent_server::api::router(store.clone())).into_future());
    let get = |path: String, auth: bool| {
        let token = token.clone();
        async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
            let auth = if auth { format!("Authorization: Bearer {token}\r\n") } else { String::new() };
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n{auth}Connection: close\r\n\r\n").as_bytes()).await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            let status: u16 = out.split(' ').nth(1).unwrap().parse().unwrap();
            (status, out.split("\r\n\r\n").nth(1).unwrap_or_default().to_string())
        }
    };
    let (status, body) = get("/api/issues/i/description-versions".into(), true).await;
    assert_eq!(status, 200, "{body}");
    let body = body.lines().find(|l| l.starts_with('{')).unwrap_or(&body).to_string();
    let v: Value = serde_json::from_str(&body).unwrap();
    let texts: Vec<&str> = v["versions"].as_array().unwrap().iter().map(|v| v["description"].as_str().unwrap()).collect();
    assert_eq!(texts, vec!["second", "first"]);
    assert_eq!(get("/api/issues/nope/description-versions".into(), true).await.0, 404);
    assert_eq!(get("/api/issues/i/description-versions".into(), false).await.0, 401);
}

// MARK: the trash everywhere on the server (ISS-19)

/// A trashed issue is gone for the cycle code (no rollover, no auto-add, no progress), for
/// project progress, for parent auto-close and for notifications, until it is restored.
#[test]
fn trashed_issues_leave_cycles_progress_and_notifications() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let maya = s.create_user("Maya", Some("maya@example.com"), "#f0f").unwrap();
    let t0 = day_ms(2027, 3, 1);
    one(s, a, "teams", &w.eng, "update", json!({"cycles_enabled": true, "cycle_duration_weeks": 1})).unwrap();
    let cycles = || {
        let mut c: Vec<Value> = rows(s, "cycles").into_iter().filter(|c| c["team_id"] == w.eng.as_str()).collect();
        c.sort_by_key(|c| c["number"].as_i64());
        c
    };
    let (c1, c2) = (cycles()[0]["id"].as_str().unwrap().to_string(), cycles()[1]["id"].as_str().unwrap().to_string());
    one(s, a, "projects", "p", "create", json!({"name": "P", "team_ids": [w.eng]})).unwrap();
    let todo = state(&w.eng_states, "Todo");
    for id in ["kept", "trashed"] {
        one(s, a, "issues", id, "create", json!({"team_id": w.eng, "title": id, "cycle_id": c1, "project_id": "p", "state_id": todo})).unwrap();
    }
    one(s, a, "issue_subscriptions", "sub", "create", json!({"issue_id": "trashed", "user_id": maya})).unwrap();
    one(s, a, "issues", "trashed", "update", json!({"trashed_at": "now"})).unwrap();

    // Progress: the cycle's snapshot and the project's counts leave it out.
    s.set_now(Some(t0 + DAY_MS));
    s.tick().unwrap();
    let snap = rows(s, "cycle_snapshots").into_iter().filter(|r| r["cycle_id"] == c1.as_str()).max_by_key(|r| r["day"].as_str().unwrap().to_string()).unwrap();
    assert_eq!(snap["scope"], 1.0, "{snap}");
    let progress = s.with_conn(|c| tangent_server::project_updates::snapshot(c, "p")).unwrap();
    assert_eq!(progress["progress"]["total"], 1, "{progress}");

    // News about it reaches nobody while it is in the trash.
    one(s, a, "comments", "late", "create", json!({"issue_id": "trashed", "body": "anyone?"})).unwrap();
    assert!(rows(s, "notifications").iter().all(|n| n["issue_id"] != "trashed"), "no notification about a trashed issue");

    // Auto-add of started issues skips it.
    one(s, a, "issues", "started-trashed", "create", json!({"team_id": w.eng, "title": "started", "state_id": state(&w.eng_states, "In Progress")})).unwrap();
    one(s, a, "issues", "started-trashed", "update", json!({"cycle_id": null})).unwrap();
    one(s, a, "issues", "started-trashed", "update", json!({"trashed_at": "now"})).unwrap();
    one(s, a, "teams", &w.eng, "update", json!({"cycle_auto_add_started": true, "cycle_auto_add_existing": "cycle"})).unwrap();
    assert!(row(s, "issues", "started-trashed")["cycle_id"].is_null(), "a trashed started issue is not auto-added");

    // Rollover: the open issue moves to the next cycle, the trashed one stays where it was.
    s.set_now(Some(t0 + 8 * DAY_MS));
    s.tick().unwrap();
    assert_eq!(row(s, "issues", "kept")["cycle_id"], c2.as_str());
    assert_eq!(row(s, "issues", "trashed")["cycle_id"], c1.as_str(), "a trashed issue does not roll over");

    // A parent whose only open sub-issue is in the trash closes with the rest.
    one(s, a, "teams", &w.eng, "update", json!({"auto_close_parent": true})).unwrap();
    one(s, a, "issues", "parent", "create", json!({"team_id": w.eng, "title": "parent"})).unwrap();
    one(s, a, "issues", "done-child", "create", json!({"team_id": w.eng, "title": "a", "parent_id": "parent"})).unwrap();
    one(s, a, "issues", "trashed-child", "create", json!({"team_id": w.eng, "title": "b", "parent_id": "parent"})).unwrap();
    one(s, a, "issues", "trashed-child", "update", json!({"trashed_at": "now"})).unwrap();
    one(s, a, "issues", "done-child", "update", json!({"state_id": state(&w.eng_states, "Done")})).unwrap();
    assert_eq!(row(s, "issues", "parent")["state_id"], state(&w.eng_states, "Done"), "the trashed child does not hold the parent open");
}

/// ISS-03: only the creator's property edits fold into "created". A team move, trash and
/// restore, archive, and closing the issue stay their own entries even within the window.
#[test]
fn the_creation_grace_window_keeps_moves_trash_archive_and_closing() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let t0 = day_ms(2027, 3, 1);
    let at = |secs: i64| s.set_now(Some(t0 + secs * 1000));
    let fields = |id: &str| -> Vec<Option<String>> { tangent_server::history::entries_of(s, id, a).unwrap().iter().map(|e| e.field.clone()).collect() };

    one(s, a, "issues", "moved", "create", json!({"team_id": w.eng, "title": "Moved"})).unwrap();
    at(20);
    one(s, a, "issues", "moved", "update", json!({"priority": 2})).unwrap();
    at(40);
    one(s, a, "issues", "moved", "update", json!({"team_id": w.app})).unwrap();
    let f = fields("moved");
    assert_eq!(f[0], None, "created, with the priority folded in: {f:?}");
    assert!(f.contains(&Some("team_id".into())), "the move is its own entry: {f:?}");
    assert!(!f.contains(&Some("priority".into())), "{f:?}");

    at(0);
    one(s, a, "issues", "trashed", "create", json!({"team_id": w.eng, "title": "Trashed"})).unwrap();
    at(10);
    one(s, a, "issues", "trashed", "update", json!({"trashed_at": "now"})).unwrap();
    at(20);
    one(s, a, "issues", "trashed", "update", json!({"trashed_at": null})).unwrap();
    assert_eq!(fields("trashed"), vec![None, Some("trashed_at".into()), Some("trashed_at".into())], "trash and restore are history");

    at(0);
    one(s, a, "issues", "archived", "create", json!({"team_id": w.eng, "title": "Archived"})).unwrap();
    at(10);
    one(s, a, "issues", "archived", "update", json!({"archived_at": "2027-03-01T00:00:10Z"})).unwrap();
    assert_eq!(fields("archived"), vec![None, Some("archived_at".into())]);

    at(0);
    one(s, a, "issues", "closed", "create", json!({"team_id": w.eng, "title": "Closed"})).unwrap();
    at(10);
    one(s, a, "issues", "closed", "update", json!({"title": "Closed fast"})).unwrap();
    at(20);
    one(s, a, "issues", "closed", "update", json!({"state_id": state(&w.eng_states, "Canceled")})).unwrap();
    assert_eq!(fields("closed"), vec![None, Some("state_id".into())], "closing is history; the title edit before it folds");
    // A move between open statuses is a property edit and still folds.
    at(0);
    one(s, a, "issues", "started", "create", json!({"team_id": w.eng, "title": "Started"})).unwrap();
    at(10);
    one(s, a, "issues", "started", "update", json!({"state_id": state(&w.eng_states, "In Progress")})).unwrap();
    assert_eq!(fields("started"), vec![None]);
}

/// ISS-16: sub-issues in the old team move with their parent (recursively, one batch, same
/// mapping); sub-issues already in another team stay.
#[test]
fn moving_an_issue_takes_its_sub_issues_along() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let (ops_team, _) = seed::create_team(s, a, "OPS", "Ops", "#111").unwrap();
    one(s, a, "issues", "parent", "create", json!({"team_id": w.eng, "title": "Parent"})).unwrap();
    one(s, a, "issues", "child", "create", json!({"team_id": w.eng, "title": "Child", "parent_id": "parent", "state_id": state(&w.eng_states, "In Progress")})).unwrap();
    one(s, a, "issues", "grandchild", "create", json!({"team_id": w.eng, "title": "Grandchild", "parent_id": "child"})).unwrap();
    one(s, a, "issues", "elsewhere", "create", json!({"team_id": ops_team, "title": "Other team's sub-issue", "parent_id": "parent"})).unwrap();
    let ops = one(s, a, "issues", "parent", "update", json!({"team_id": w.app})).unwrap();
    for id in ["parent", "child", "grandchild"] {
        let r = row(s, "issues", id);
        assert_eq!(r["team_id"], w.app.as_str(), "{id} moved");
        assert!(r["previous_identifiers"].as_array().unwrap().iter().any(|p| p.as_str().unwrap().starts_with("ENG-")), "{id} keeps its old identifier");
        assert!(ops.iter().any(|o| o.entity == "issues" && o.id == id), "{id} in the same batch");
    }
    assert_eq!(row(s, "issues", "child")["state_id"], state(&w.app_states, "In Progress"), "status mapped like the parent's");
    assert_eq!(row(s, "issues", "child")["parent_id"], "parent");
    assert_eq!(row(s, "issues", "elsewhere")["team_id"], ops_team.as_str(), "a sub-issue in a third team stays");
    assert_eq!(identifier_of(s, "ENG-3").as_deref(), Some("grandchild"));
}

/// A move into a private team clears an assignee who is not a member (history shows it)
/// instead of refusing; naming that assignee in the move is still refused.
#[test]
fn moving_into_a_private_team_clears_an_outside_assignee() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let maya = s.create_user("Maya", Some("maya@example.com"), "#f0f").unwrap();
    one(s, a, "teams", &w.app, "update", json!({"private": true})).unwrap();
    one(s, a, "issues", "i", "create", json!({"team_id": w.eng, "title": "Assigned", "assignee_id": maya})).unwrap();
    one(s, a, "issues", "sub", "create", json!({"team_id": w.eng, "title": "Sub", "assignee_id": maya, "parent_id": "i"})).unwrap();
    let err = one(s, a, "issues", "i", "update", json!({"team_id": w.app, "assignee_id": maya})).unwrap_err();
    assert!(err.contains("only be assigned to its members"), "{err}");
    s.set_now(Some(day_ms(2027, 3, 2)));
    one(s, a, "issues", "i", "update", json!({"team_id": w.app})).unwrap();
    for id in ["i", "sub"] {
        let r = row(s, "issues", id);
        assert_eq!(r["team_id"], w.app.as_str());
        assert!(r["assignee_id"].is_null(), "{id}: the outside assignee is cleared");
    }
    let h = tangent_server::history::entries_of(s, "i", a).unwrap();
    let cleared = h.iter().find(|e| e.field.as_deref() == Some("assignee_id")).expect("history records the cleared assignee");
    assert_eq!((cleared.from.clone(), cleared.to.clone()), (Some(json!(maya)), Some(Value::Null)));
    assert!(h.iter().any(|e| e.field.as_deref() == Some("team_id")));
}

/// ISS-20: auto-close never closes an idle issue still waiting in triage.
#[test]
fn auto_close_leaves_triage_alone() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let t0 = day_ms(2027, 3, 1);
    one(s, a, "teams", &w.eng, "update", json!({"auto_close_months": 1, "triage_enabled": true})).unwrap();
    one(s, a, "issues", "waiting", "create", json!({"team_id": w.eng, "title": "Waiting", "state_id": state(&w.eng_states, "Triage")})).unwrap();
    one(s, a, "issues", "idle", "create", json!({"team_id": w.eng, "title": "Idle"})).unwrap();
    s.set_now(Some(t0 + 40 * DAY_MS));
    s.tick().unwrap();
    assert_eq!(row(s, "issues", "idle")["state_id"], state(&w.eng_states, "Canceled"));
    assert_eq!(row(s, "issues", "waiting")["state_id"], state(&w.eng_states, "Triage"), "triage is not auto-closed");
}

// MARK: auto-archive is always on

#[test]
fn auto_archive_is_always_on_six_months_by_default_and_auto_close_stays_optional() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    // New teams archive closed issues after six months.
    assert_eq!(row(s, "teams", &w.eng)["auto_archive_months"], 6);
    // Off is not a choice any more; the periods are 1, 3, 6, 9 and 12 months.
    let err = one(s, a, "teams", &w.eng, "update", json!({"auto_archive_months": 0})).unwrap_err();
    assert!(err.contains("auto_archive_months must be one of 1, 3, 6, 9, 12"), "{err}");
    assert!(one(s, a, "teams", &w.eng, "update", json!({"auto_archive_months": null})).is_err());
    one(s, a, "teams", &w.eng, "update", json!({"auto_archive_months": 3})).unwrap();
    assert_eq!(row(s, "teams", &w.eng)["auto_archive_months"], 3);
    // Auto-close stays optional: 0 or null turns it off.
    one(s, a, "teams", &w.eng, "update", json!({"auto_close_months": 9})).unwrap();
    one(s, a, "teams", &w.eng, "update", json!({"auto_close_months": null})).unwrap();
    assert_eq!(row(s, "teams", &w.eng)["auto_close_months"], 0);
    one(s, a, "teams", &w.eng, "update", json!({"auto_close_months": 0})).unwrap();

    // A closed issue in a team that never touched the setting is archived after six months.
    let done = state(&w.app_states, "Done");
    one(s, a, "issues", "old", "create", json!({"team_id": w.app, "title": "Old", "state_id": done})).unwrap();
    s.set_now(Some(day_ms(2027, 3, 1) + 179 * DAY_MS));
    s.tick().unwrap();
    assert!(row(s, "issues", "old")["archived_at"].is_null(), "not six months yet");
    s.set_now(Some(day_ms(2027, 3, 1) + 181 * DAY_MS));
    s.tick().unwrap();
    assert!(row(s, "issues", "old")["archived_at"].is_string(), "archived after six months by default");
}

#[test]
fn teams_that_had_auto_archive_off_get_six_months_once_on_upgrade() {
    let path = std::env::temp_dir().join(format!("tangent-auto-archive-{}.db", uuid::Uuid::new_v4()));
    let path = path.to_str().unwrap().to_string();
    let (eng, app) = {
        let store = Store::open(&path).unwrap();
        let admin = store.create_user("Admin", Some("admin@example.com"), "#000").unwrap();
        let (eng, _) = seed::create_team(&store, &admin, "ENG", "Engineering", "#123").unwrap();
        let (app, _) = seed::create_team(&store, &admin, "APP", "Apps", "#321").unwrap();
        // A database from before: one team had auto-archive off, one had picked 12 months, and
        // the upgrade has not run yet.
        store
            .with_conn(|c| {
                c.execute("UPDATE teams SET auto_archive_months = 0 WHERE id = ?1", [&eng])?;
                c.execute("UPDATE teams SET auto_archive_months = 12 WHERE id = ?1", [&app])?;
                c.execute("DELETE FROM applied_upgrades WHERE name = 'auto_archive_always_on'", [])
            })
            .unwrap();
        (eng, app)
    };
    let store = Store::open(&path).unwrap();
    assert_eq!(row(&store, "teams", &eng)["auto_archive_months"], 6, "off becomes the default six months");
    assert_eq!(row(&store, "teams", &app)["auto_archive_months"], 12, "a chosen period stays");
    // The upgrade runs once: it never touches the column again.
    store.with_conn(|c| c.execute("UPDATE teams SET auto_archive_months = 0 WHERE id = ?1", [&eng])).unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!(row(&store, "teams", &eng)["auto_archive_months"], 0);
    let _ = std::fs::remove_file(&path);
}

// MARK: projects get a real archived state

#[test]
fn closed_projects_auto_archive_after_the_lead_teams_period_and_come_back() {
    let w = world();
    let (s, a) = (&w.store, w.admin.as_str());
    let maya = s.create_user("Maya", Some("maya@example.com"), "#f0f").unwrap();
    let t0 = day_ms(2027, 3, 1);
    one(s, a, "teams", &w.eng, "update", json!({"auto_archive_months": 1})).unwrap();
    one(s, a, "projects", "done", "create", json!({"name": "Done", "team_ids": [w.eng], "lead_id": maya, "status": "completed"})).unwrap();
    one(s, a, "projects", "dropped", "create", json!({"name": "Dropped", "team_ids": [w.eng], "status": "canceled"})).unwrap();
    one(s, a, "projects", "running", "create", json!({"name": "Running", "team_ids": [w.eng], "status": "started"})).unwrap();
    one(s, a, "projects", "teamless", "create", json!({"name": "Teamless", "status": "completed"})).unwrap();
    one(s, a, "projects", "binned", "create", json!({"name": "Binned", "team_ids": [w.eng], "status": "completed"})).unwrap();
    one(s, a, "projects", "binned", "update", json!({"deleted_at": "2027-03-01T00:00:00Z"})).unwrap();
    one(s, a, "projects", "waiting", "create", json!({"name":"Waiting", "team_ids":[w.eng], "status":"completed"})).unwrap();
    one(s, a, "issues", "holding", "create", json!({"team_id":w.eng, "title":"Follow-up", "project_id":"waiting"})).unwrap();
    // There is no manual archive: only the server archives.
    let err = one(s, a, "projects", "running", "update", json!({"archived_at": "2027-03-01T00:00:00Z"})).unwrap_err();
    assert!(err.contains("archived automatically"), "{err}");
    assert!(one(s, a, "projects", "running", "update", json!({"auto_archived_at": "2027-03-01T00:00:00Z"})).is_err());

    s.set_now(Some(t0 + 29 * DAY_MS));
    s.tick().unwrap();
    assert!(row(s, "projects", "done")["archived_at"].is_null(), "not a month yet");

    s.set_now(Some(t0 + 31 * DAY_MS));
    s.tick().unwrap();
    for id in ["done", "dropped"] {
        let p = row(s, "projects", id);
        assert!(p["archived_at"].is_string(), "{id} archived after the lead team's month");
        assert_eq!(p["archived_at"], p["auto_archived_at"], "{id} was archived automatically");
    }
    assert!(row(s, "projects", "running")["archived_at"].is_null(), "open projects stay");
    assert!(row(s, "projects", "teamless")["archived_at"].is_null(), "no lead team: six months");
    assert!(row(s, "projects", "binned")["archived_at"].is_null(), "deleted projects stay in the trash");
    assert!(row(s, "projects", "waiting")["archived_at"].is_null(), "open work prevents archiving");
    one(s, a, "issues", "holding", "update", json!({"state_id":state(&w.eng_states,"Done")})).unwrap();
    // The lead hears about it, as an issue's creator does.
    let told = rows(s, "notifications").into_iter().find(|n| n["user_id"] == maya.as_str() && n["project_id"] == "done").expect("the lead is told");
    assert_eq!(told["kind"], "project_auto_archived");
    assert_eq!(told["data"]["months"], 1);
    assert_eq!(told["actor_id"], "system-tangent");
    // A second tick changes nothing.
    assert!(s.tick().unwrap().iter().all(|o| o.entity != "projects"));

    s.set_now(Some(t0 + 181 * DAY_MS));
    s.tick().unwrap();
    assert!(row(s, "projects", "waiting")["archived_at"].is_string(), "all work eligible");
    assert!(row(s, "projects", "teamless")["archived_at"].is_string(), "six months without a lead team");

    // Status changes, mixed restores and related writes all require an explicit restore first.
    for data in [json!({"status":"started"}), json!({"name":"Oops","archived_at":null}), json!({"description":"Oops"})] {
        assert!(one(s, a, "projects", "dropped", "update", data).unwrap_err().contains("Restore"));
    }
    assert!(one(s, a, "milestones", "blocked", "create", json!({"project_id":"dropped","name":"Oops"})).unwrap_err().contains("Restore"));
    one(s, a, "projects", "dropped", "update", json!({"archived_at":null})).unwrap();
    one(s, a, "milestones", "blocked", "create", json!({"project_id":"dropped","name":"Released"})).unwrap();
    one(s, a, "projects", "done", "update", json!({"archived_at": null})).unwrap();
    let p = row(s, "projects", "done");
    assert!(p["archived_at"].is_null() && p["auto_archived_at"].is_null());
    one(s, a, "projects", "dropped", "update", json!({"status": "started"})).unwrap();
    let p = row(s, "projects", "dropped");
    assert!(p["archived_at"].is_null() && p["auto_archived_at"].is_null(), "reopened");
    // Restored but still completed: a full period of quiet passes before it is archived again.
    s.tick().unwrap();
    assert!(row(s, "projects", "done")["archived_at"].is_null(), "a restore starts the period again");
    s.set_now(Some(t0 + 212 * DAY_MS));
    s.tick().unwrap();
    assert!(row(s, "projects", "done")["archived_at"].is_string(), "archived again a month after the restore");
}

#[test]
fn archived_issues_require_a_separate_restore_before_editing() {
    let w = world();
    let (s, a) = (&w.store, &w.admin);
    one(s, a, "issues", "i", "create", json!({"title": "Original", "team_id": w.eng})).unwrap();
    let change = |data| one(s, a, "issues", "i", "update", data);
    change(json!({"archived_at": "2027-03-01T00:00:00.000Z"})).unwrap();
    for data in [json!({"title":"New"}), json!({"archived_at":null, "title":"New"}), json!({"trashed_at":"now", "title":"New"})] {
        assert!(change(data).unwrap_err().contains("Unarchive"));
    }
    change(json!({"trashed_at":"now"})).unwrap();
    change(json!({"trashed_at":null})).unwrap();
    assert_eq!(row(s, "issues", "i")["title"], "Original");
    assert!(row(s, "issues", "i")["archived_at"].is_string());
    change(json!({"archived_at":null})).unwrap();
    change(json!({"title":"New"})).unwrap();
    assert_eq!(row(s, "issues", "i")["title"], "New");
}
