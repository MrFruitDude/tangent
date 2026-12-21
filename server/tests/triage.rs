//! The triage queue (`store/triage.rs`): the team setting, routing new issues into triage,
//! accept and decline, duplicate-and-merge, and snoozing.

use serde_json::{Value, json};
use tangent_server::store::{Mutation, Op};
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

fn state_of(store: &Store, issue: &str) -> (String, String) {
    let s = row(store, "workflow_states", row(store, "issues", issue)["state_id"].as_str().unwrap());
    (s["name"].as_str().unwrap().to_string(), s["type"].as_str().unwrap().to_string())
}

struct Fixture {
    store: Store,
    admin: String,
    team: String,
    states: Vec<(String, String)>,
}

impl Fixture {
    fn new() -> Self {
        let store = Store::open_memory().unwrap();
        let admin = store.create_user("Admin", Some("admin@t.test"), "#000").unwrap();
        let (team, states) = seed::create_team(&store, &admin, "eng", "Engineering", "#123").unwrap();
        Fixture { store, admin, team, states }
    }
    fn state(&self, name: &str) -> String {
        self.states.iter().find(|(n, _)| n == name).unwrap().1.clone()
    }
    fn issue(&self, actor: &str, id: &str, extra: Value) -> Result<Vec<Op>, String> {
        let mut data = json!({"team_id": self.team, "title": id});
        data.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        one(&self.store, actor, "issues", id, "create", data)
    }
}

#[test]
fn the_triage_setting_adds_and_removes_the_triage_status() {
    let f = Fixture::new();
    let s = &f.store;
    // The default workflow includes Triage, and the flag says so.
    assert_eq!(row(s, "teams", &f.team)["triage_enabled"], true);
    f.issue(&f.admin, "t1", json!({"state_id": f.state("Triage")})).unwrap();

    // Off: what is still in triage moves to the default status, and the triage status goes.
    let ops = one(s, &f.admin, "teams", &f.team, "update", json!({"triage_enabled": false})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "workflow_states" && o.kind == "delete"), "the status removal syncs");
    assert_eq!(row(s, "teams", &f.team)["triage_enabled"], false);
    assert_eq!(state_of(s, "t1"), ("Todo".into(), "unstarted".into()));
    assert!(rows(s, "workflow_states").iter().all(|w| !(w["team_id"] == f.team && w["type"] == "triage")));
    // Only the setting adds a triage status.
    let err = one(s, &f.admin, "workflow_states", "tri2", "create", json!({"team_id": f.team, "name": "Inbox", "type": "triage"})).unwrap_err();
    assert!(err.contains("turn on triage"), "{err}");
    let err = one(s, &f.admin, "workflow_states", &f.state("Backlog"), "update", json!({"type": "triage"})).unwrap_err();
    assert!(err.contains("turn on triage"), "{err}");

    // On again: a fresh Triage status at the top of the workflow.
    one(s, &f.admin, "teams", &f.team, "update", json!({"triage_enabled": true})).unwrap();
    let tri: Vec<Value> = rows(s, "workflow_states").into_iter().filter(|w| w["team_id"] == f.team && w["type"] == "triage").collect();
    assert_eq!(tri.len(), 1);
    assert_eq!(tri[0]["name"], "Triage");
    let min = rows(s, "workflow_states").iter().filter(|w| w["team_id"] == f.team).map(|w| w["position"].as_f64().unwrap()).fold(f64::MAX, f64::min);
    assert_eq!(tri[0]["position"].as_f64().unwrap(), min, "first in the workflow");
    // Switching it on twice changes nothing.
    one(s, &f.admin, "teams", &f.team, "update", json!({"triage_enabled": true})).unwrap();
    assert_eq!(rows(s, "workflow_states").iter().filter(|w| w["team_id"] == f.team && w["type"] == "triage").count(), 1);

    // A team made without statuses gets the default workflow; asking for triage off leaves it out.
    one(s, &f.admin, "teams", "ops", "create", json!({"key": "OPS", "name": "Ops"})).unwrap();
    assert_eq!(row(s, "teams", "ops")["triage_enabled"], true);
    one(s, &f.admin, "teams", "qa", "create", json!({"key": "QA", "name": "QA", "triage_enabled": false})).unwrap();
    assert_eq!(row(s, "teams", "qa")["triage_enabled"], false);
    assert!(rows(s, "workflow_states").iter().all(|w| !(w["team_id"] == "qa" && w["type"] == "triage")));
    assert!(rows(s, "workflow_states").iter().any(|w| w["team_id"] == "qa" && w["type"] == "unstarted"));
}

#[test]
fn integrations_non_members_and_the_triage_view_route_into_triage() {
    let f = Fixture::new();
    let s = &f.store;
    let sam = s.create_user("Sam", Some("sam@t.test"), "#111").unwrap();
    // A member's issue starts in the default status.
    f.issue(&f.admin, "member", json!({})).unwrap();
    assert_eq!(state_of(s, "member").1, "unstarted");
    // Made inside the triage view: the app names the triage status.
    f.issue(&f.admin, "view", json!({"state_id": f.state("Triage")})).unwrap();
    assert_eq!(state_of(s, "view").1, "triage");
    // Someone outside the team: triage.
    f.issue(&sam, "outsider", json!({})).unwrap();
    assert_eq!(state_of(s, "outsider").1, "triage");
    // An integration (the inbound system actor, an inbound source): triage.
    s.ensure_system_user(tangent_server::inbound::INBOUND_USER_ID, "Inbound", "#888").unwrap();
    f.issue(tangent_server::inbound::INBOUND_USER_ID, "inbound", json!({"source": "inbound"})).unwrap();
    assert_eq!(state_of(s, "inbound").1, "triage");
    assert_eq!(row(s, "issues", "inbound")["source"], "inbound");
    // A template that sets a status overrides triage (the status it names wins).
    f.issue(&sam, "templated", json!({"state_id": f.state("Backlog")})).unwrap();
    assert_eq!(state_of(s, "templated").1, "backlog");
    // Joining the team: Sam's issues start in the default status again.
    one(s, &f.admin, "team_members", "sam-eng", "create", json!({"team_id": f.team, "user_id": sam})).unwrap();
    f.issue(&sam, "joined", json!({})).unwrap();
    assert_eq!(state_of(s, "joined").1, "unstarted");
    // Triage off: nobody's issues are routed.
    one(s, &f.admin, "teams", &f.team, "update", json!({"triage_enabled": false})).unwrap();
    f.issue(tangent_server::inbound::INBOUND_USER_ID, "inbound2", json!({"source": "inbound"})).unwrap();
    assert_eq!(state_of(s, "inbound2").1, "unstarted");
}

#[test]
fn accept_and_decline_with_comments_and_the_priority_requirement() {
    let f = Fixture::new();
    let s = &f.store;
    for id in ["a", "b", "c"] {
        f.issue(&f.admin, id, json!({"state_id": f.state("Triage")})).unwrap();
    }
    one(s, &f.admin, "teams", &f.team, "update", json!({"default_state_id": f.state("Backlog")})).unwrap();
    // Accept: to the team's default status, with a comment in the same batch.
    s.mutate(
        &f.admin,
        None,
        &[
            mutation("issues", "a", "update", json!({"state_id": f.state("Backlog")})),
            mutation("comments", "a-c", "create", json!({"issue_id": "a", "body": "Looks valid, taking it."})),
        ],
    )
    .unwrap();
    assert_eq!(state_of(s, "a").0, "Backlog");
    assert_eq!(row(s, "comments", "a-c")["issue_id"], "a");

    // The team requires a priority before an issue leaves triage.
    one(s, &f.admin, "teams", &f.team, "update", json!({"triage_require_priority": true})).unwrap();
    assert_eq!(row(s, "teams", &f.team)["triage_require_priority"], true);
    let err = one(s, &f.admin, "issues", "b", "update", json!({"state_id": f.state("Backlog")})).unwrap_err();
    assert!(err.contains("requires a priority"), "{err}");
    assert_eq!(state_of(s, "b").1, "triage", "refused writes change nothing");
    one(s, &f.admin, "issues", "b", "update", json!({"state_id": f.state("Backlog"), "priority": 2})).unwrap();
    assert_eq!(state_of(s, "b").0, "Backlog");

    // Decline: a canceled status, allowed without a priority, with an explanatory comment.
    s.mutate(
        &f.admin,
        None,
        &[
            mutation("issues", "c", "update", json!({"state_id": f.state("Canceled")})),
            mutation("comments", "c-c", "create", json!({"issue_id": "c", "body": "Works as intended."})),
        ],
    )
    .unwrap();
    assert_eq!(state_of(s, "c"), ("Canceled".into(), "canceled".into()));
    assert!(!row(s, "issues", "c")["canceled_at"].is_null());
}

#[test]
fn duplicate_and_merge_moves_attachments_and_cancels_the_copy() {
    let f = Fixture::new();
    let s = &f.store;
    f.issue(&f.admin, "canon", json!({})).unwrap();
    f.issue(&f.admin, "copy", json!({"state_id": f.state("Triage")})).unwrap();
    one(s, &f.admin, "attachments", "l1", "create", json!({"issue_id": "copy", "kind": "link", "url": "https://support.test/t/1", "title": "Ticket 1"})).unwrap();
    one(s, &f.admin, "attachments", "l2", "create", json!({"issue_id": "copy", "kind": "link", "url": "https://support.test/t/2", "title": "Ticket 2"})).unwrap();

    assert!(one(s, &f.admin, "issues", "copy", "update", json!({"merge_into": "copy"})).unwrap_err().contains("itself"));
    assert!(one(s, &f.admin, "issues", "copy", "update", json!({"merge_into": "nope"})).unwrap_err().contains("does not exist"));
    assert!(one(s, &f.admin, "issues", "copy", "update", json!({"merge_into": "canon", "title": "x"})).unwrap_err().contains("on its own"));
    assert!(f.issue(&f.admin, "new", json!({"merge_into": "canon"})).unwrap_err().contains("cannot be used on create"));

    let ops = one(s, &f.admin, "issues", "copy", "update", json!({"merge_into": "canon"})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "attachments" && o.id == "l1"), "attachment moves sync");
    // The copy is canceled (the Duplicate status), linked as a duplicate of the canonical issue.
    assert_eq!(state_of(s, "copy"), ("Duplicate".into(), "canceled".into()));
    assert!(!row(s, "issues", "copy")["canceled_at"].is_null());
    assert!(rows(s, "issue_relations").iter().any(|r| r["issue_id"] == "copy" && r["related_issue_id"] == "canon" && r["type"] == "duplicate"));
    // Its attachments now sit on the canonical issue.
    assert_eq!(row(s, "attachments", "l1")["issue_id"], "canon");
    assert_eq!(row(s, "attachments", "l2")["issue_id"], "canon");
    assert!(row(s, "issues", "copy").get("merge_into").is_none(), "a command, not a column");
}

/// TRI-05: customer requests on the copy move to the canonical issue with its attachments,
/// and the moves sync. A request already on the canonical issue stays where it is.
#[test]
fn duplicate_and_merge_moves_customer_requests_to_the_canonical_issue() {
    let f = Fixture::new();
    let s = &f.store;
    f.issue(&f.admin, "canon", json!({})).unwrap();
    f.issue(&f.admin, "copy", json!({"state_id": f.state("Triage")})).unwrap();
    tangent_server::auth::set_role(s, &f.admin, "owner").unwrap();
    one(s, &f.admin, "customer_settings", "customers", "update", json!({"enabled": true})).unwrap();
    one(s, &f.admin, "customers", "acme", "create", json!({"name": "Acme"})).unwrap();
    one(s, &f.admin, "customers", "globex", "create", json!({"name": "Globex"})).unwrap();
    one(s, &f.admin, "customer_requests", "r1", "create", json!({"customer_id": "acme", "issue_id": "copy", "body": "Crashes for us too"})).unwrap();
    one(s, &f.admin, "customer_requests", "r2", "create", json!({"customer_id": "globex", "issue_id": "copy", "body": "Blocking our rollout", "important": true})).unwrap();
    one(s, &f.admin, "customer_requests", "r0", "create", json!({"customer_id": "acme", "issue_id": "canon", "body": "First report"})).unwrap();

    let ops = one(s, &f.admin, "issues", "copy", "update", json!({"merge_into": "canon"})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "customer_requests" && o.id == "r1"), "request moves sync");
    assert!(ops.iter().any(|o| o.entity == "customer_requests" && o.id == "r2"));
    for id in ["r0", "r1", "r2"] {
        assert_eq!(row(s, "customer_requests", id)["issue_id"], "canon", "{id} sits on the canonical issue");
    }
    assert_eq!(row(s, "customer_requests", "r2")["important"], true, "the request keeps its body and flag");
    assert_eq!(row(s, "customer_requests", "r2")["body"], "Blocking our rollout");
    assert!(rows(s, "customer_requests").iter().all(|r| r["issue_id"] != "copy"), "nothing is left on the copy");
    assert_eq!(state_of(s, "copy"), ("Duplicate".into(), "canceled".into()));
}

#[test]
fn snooze_hides_until_a_time_or_new_activity() {
    let f = Fixture::new();
    let s = &f.store;
    let t0 = tangent_server::time::parse_ts("2026-12-08T09:00:00Z").unwrap();
    s.set_now(Some(t0));
    f.issue(&f.admin, "q", json!({"state_id": f.state("Triage")})).unwrap();
    f.issue(&f.admin, "todo", json!({})).unwrap();
    let hour = |h: i64| tangent_server::time::format_ts(t0 + h * 3_600_000);

    assert!(one(s, &f.admin, "issues", "todo", "update", json!({"snoozed_until": hour(1)})).unwrap_err().contains("only issues in triage"));
    assert!(one(s, &f.admin, "issues", "q", "update", json!({"snoozed_until": hour(-1)})).unwrap_err().contains("in the future"));
    assert!(f.issue(&f.admin, "z", json!({"snoozed_until": hour(1)})).unwrap_err().contains("after it is created"));

    // Snoozed: the time and who did it.
    one(s, &f.admin, "issues", "q", "update", json!({"snoozed_until": hour(4)})).unwrap();
    assert_eq!(row(s, "issues", "q")["snoozed_until"], hour(4));
    assert_eq!(row(s, "issues", "q")["snoozed_by"], f.admin.as_str());
    // A comment is new activity: it wakes the issue.
    one(s, &f.admin, "comments", "c1", "create", json!({"issue_id": "q", "body": "Can you send logs?"})).unwrap();
    assert!(row(s, "issues", "q")["snoozed_until"].is_null());
    assert!(row(s, "issues", "q")["snoozed_by"].is_null());
    // So is any other change to the issue.
    one(s, &f.admin, "issues", "q", "update", json!({"snoozed_until": hour(4)})).unwrap();
    one(s, &f.admin, "issues", "q", "update", json!({"title": "Crash on launch (logs attached)"})).unwrap();
    assert!(row(s, "issues", "q")["snoozed_until"].is_null());
    // And a new attachment.
    one(s, &f.admin, "issues", "q", "update", json!({"snoozed_until": hour(4)})).unwrap();
    one(s, &f.admin, "attachments", "a1", "create", json!({"issue_id": "q", "kind": "link", "url": "https://logs.test/1"})).unwrap();
    assert!(row(s, "issues", "q")["snoozed_until"].is_null());

    // Otherwise it wakes when its time comes: the server's tick clears it, and the op syncs.
    one(s, &f.admin, "issues", "q", "update", json!({"snoozed_until": hour(4)})).unwrap();
    s.set_now(Some(t0 + 3 * 3_600_000));
    assert!(s.tick().unwrap().iter().all(|o| o.id != "q"), "not yet");
    assert_eq!(row(s, "issues", "q")["snoozed_until"], hour(4));
    s.set_now(Some(t0 + 4 * 3_600_000));
    let ops = s.tick().unwrap();
    assert!(ops.iter().any(|o| o.entity == "issues" && o.id == "q" && o.data.as_ref().is_some_and(|d| d["snoozed_until"].is_null())));
    assert!(row(s, "issues", "q")["snoozed_until"].is_null());

    // Leaving triage clears a snooze too.
    one(s, &f.admin, "issues", "q", "update", json!({"snoozed_until": hour(8)})).unwrap();
    one(s, &f.admin, "issues", "q", "update", json!({"state_id": f.state("Todo")})).unwrap();
    assert!(row(s, "issues", "q")["snoozed_until"].is_null());
}

/// Mia is a member of the public team; SEC is private and she is not in it.
fn with_private_team(f: &Fixture) -> (String, String) {
    let s = &f.store;
    let mia = s.create_user("Mia", Some("mia@t.test"), "#222").unwrap();
    tangent_server::auth::set_role(s, &mia, "member").unwrap();
    one(s, &f.admin, "team_members", "mia-eng", "create", json!({"team_id": f.team, "user_id": mia})).unwrap();
    let (sec, _) = seed::create_team(s, &f.admin, "sec", "Secret", "#000").unwrap();
    one(s, &f.admin, "teams", &sec, "update", json!({"private": true})).unwrap();
    one(s, &f.admin, "issues", "secret", "create", json!({"team_id": sec, "title": "Secret"})).unwrap();
    (mia, sec)
}

#[test]
fn merging_into_an_issue_you_cannot_see_reads_like_merging_into_nothing() {
    let f = Fixture::new();
    let s = &f.store;
    let (mia, _) = with_private_team(&f);
    f.issue(&mia, "copy", json!({"state_id": f.state("Triage")})).unwrap();

    let hidden = one(s, &mia, "issues", "copy", "update", json!({"merge_into": "secret"})).unwrap_err();
    let missing = one(s, &mia, "issues", "copy", "update", json!({"merge_into": "nope"})).unwrap_err();
    assert_eq!(hidden.replace("secret", "<id>"), missing.replace("nope", "<id>"), "the same answer for hidden and missing");
    assert_eq!(state_of(s, "copy").1, "triage");
    // Someone who sees both issues merges as before.
    one(s, &f.admin, "issues", "copy", "update", json!({"merge_into": "secret"})).unwrap();
    assert_eq!(state_of(s, "copy").0, "Duplicate");
}

#[test]
fn merging_along_an_existing_duplicate_link_still_checks_both_issues() {
    let f = Fixture::new();
    let s = &f.store;
    let (mia, _) = with_private_team(&f);
    f.issue(&mia, "copy", json!({"state_id": f.state("Triage")})).unwrap();
    one(s, &mia, "attachments", "att", "create", json!({"issue_id": "copy", "kind": "link", "url": "https://support.test/t/9"})).unwrap();
    // An admin linked the copy to the private issue, then sent it back to triage.
    one(s, &f.admin, "issue_relations", "rel", "create", json!({"issue_id": "copy", "related_issue_id": "secret", "type": "duplicate"})).unwrap();
    one(s, &f.admin, "issues", "copy", "update", json!({"state_id": f.state("Triage")})).unwrap();

    // Mia cannot see the private issue: nothing moves into it.
    let err = one(s, &mia, "issues", "copy", "update", json!({"merge_into": "secret"})).unwrap_err();
    assert!(err.contains("does not exist"), "{err}");
    assert_eq!(row(s, "attachments", "att")["issue_id"], "copy");
    assert_eq!(state_of(s, "copy").1, "triage");
}

#[test]
fn leaving_triage_by_a_server_move_clears_the_snooze() {
    let f = Fixture::new();
    let s = &f.store;
    let t0 = tangent_server::time::parse_ts("2026-12-08T09:00:00Z").unwrap();
    s.set_now(Some(t0));
    f.issue(&f.admin, "canon", json!({})).unwrap();
    f.issue(&f.admin, "q", json!({"state_id": f.state("Triage")})).unwrap();
    one(s, &f.admin, "issues", "q", "update", json!({"snoozed_until": tangent_server::time::format_ts(t0 + 3_600_000)})).unwrap();

    // Marking it a duplicate moves it to Duplicate on the server side (`move_to_duplicate`).
    let ops = one(s, &f.admin, "issue_relations", "rel", "create", json!({"issue_id": "q", "related_issue_id": "canon", "type": "duplicate"})).unwrap();
    assert_eq!(state_of(s, "q").0, "Duplicate");
    assert!(row(s, "issues", "q")["snoozed_until"].is_null(), "the snooze is cleared");
    assert!(row(s, "issues", "q")["snoozed_by"].is_null());
    let last = ops.iter().rev().find(|o| o.entity == "issues" && o.id == "q").expect("the move syncs");
    assert!(last.data.as_ref().unwrap()["snoozed_until"].is_null(), "and replicas hear it");
}
