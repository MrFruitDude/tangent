//! Triage rules, triage responsibility and SLAs: the one rule engine in `store/rules.rs`.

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

fn ms(s: &str) -> i64 {
    s.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

struct Fx {
    s: Store,
    admin: String,
    maya: String,
    jonas: String,
    sam: String,
    eng: String,
    eng_states: Vec<(String, String)>,
    app: String,
    app_states: Vec<(String, String)>,
}

impl Fx {
    fn new() -> Self {
        let s = Store::open_memory().unwrap();
        // Wednesday 2026-12-09 10:00 UTC.
        s.set_now(Some(ms("2026-12-09T10:00:00Z")));
        let admin = s.create_user("Admin", Some("admin@t.test"), "#000").unwrap();
        let maya = s.create_user("Maya", Some("maya@t.test"), "#111").unwrap();
        let jonas = s.create_user("Jonas", Some("jonas@t.test"), "#222").unwrap();
        let sam = s.create_user("Sam", Some("sam@t.test"), "#333").unwrap();
        let (eng, eng_states) = seed::create_team(&s, &admin, "ENG", "Engineering", "#123").unwrap();
        let (app, app_states) = seed::create_team(&s, &admin, "APP", "Apps", "#456").unwrap();
        for (i, u) in [&maya, &jonas, &sam].iter().enumerate() {
            for t in [&eng, &app] {
                one(&s, &admin, "team_members", &format!("tm-{i}-{t}"), "create", json!({"team_id": t, "user_id": u})).unwrap();
            }
        }
        Fx { s, admin, maya, jonas, sam, eng, eng_states, app, app_states }
    }
    fn state(&self, team: &str, name: &str) -> String {
        let states = if team == self.eng { &self.eng_states } else { &self.app_states };
        states.iter().find(|(n, _)| n == name).unwrap().1.clone()
    }
    fn rule(&self, id: &str, team: &str, kind: &str, filters: Value, actions: Value) {
        one(&self.s, &self.admin, "rules", id, "create", json!({"team_id": team, "kind": kind, "name": id, "filters": filters, "actions": actions})).unwrap();
    }
    /// Files `id` into `team`'s triage as `actor`.
    fn file(&self, actor: &str, id: &str, team: &str, extra: Value) {
        let mut data = json!({"team_id": team, "title": id, "state_id": self.state(team, "Triage")});
        data.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        one(&self.s, actor, "issues", id, "create", data).unwrap();
    }
    fn issue(&self, id: &str) -> Value {
        row(&self.s, "issues", id)
    }
    fn label(&self, id: &str, name: &str) -> String {
        one(&self.s, &self.admin, "labels", id, "create", json!({"name": name})).unwrap();
        id.to_string()
    }
}

fn cond(field: &str, values: &[&str]) -> Value {
    json!({"field": field, "op": "in", "values": values})
}

#[test]
fn triage_rules_apply_in_order_the_first_wins_and_labels_add_up() {
    let f = Fx::new();
    let bug = f.label("l-bug", "Bug");
    let crash = f.label("l-crash", "Crash");
    let proj = "p1";
    one(&f.s, &f.admin, "projects", proj, "create", json!({"name": "Stability", "team_ids": [f.eng]})).unwrap();
    // 1: crashes become urgent, get the Crash label and go to Maya.
    f.rule("r1", &f.eng, "triage", json!({"match": "all", "conditions": [{"field": "title", "op": "contains", "values": ["crash"]}]}), json!({"priority": 1, "label_ids": [crash], "assignee_id": f.maya}));
    // 2: everything gets the Bug label and the Stability project; its priority loses to rule 1's.
    f.rule("r2", &f.eng, "triage", json!({"match": "all", "conditions": []}), json!({"priority": 3, "label_ids": [bug], "project_id": proj}));
    assert_eq!(row(&f.s, "rules", "r1")["position"], 1.0);
    assert_eq!(row(&f.s, "rules", "r2")["position"], 2.0);

    f.file(&f.sam, "Login crash on launch", &f.eng, json!({}));
    let i = f.issue("Login crash on launch");
    assert_eq!(i["priority"], 1, "the first rule's priority wins");
    assert_eq!(i["label_ids"], json!([crash, bug]), "labels add up in rule order");
    assert_eq!(i["assignee_id"], json!(f.maya));
    assert_eq!(i["project_id"], json!(proj));
    assert_eq!(i["state_id"], json!(f.state(&f.eng, "Triage")), "rules without a status action keep it in triage");

    // Only the second rule matches here.
    f.file(&f.sam, "Typo in settings", &f.eng, json!({}));
    let i = f.issue("Typo in settings");
    assert_eq!((i["priority"].clone(), i["label_ids"].clone()), (json!(3), json!([bug])));

    // Rules run on arrival only: an issue filed outside triage, or edited inside it, is left alone.
    one(&f.s, &f.sam, "issues", "direct", "create", json!({"team_id": f.eng, "title": "Crash direct", "state_id": f.state(&f.eng, "Todo")})).unwrap();
    assert_eq!(f.issue("direct")["priority"], 0);
    one(&f.s, &f.admin, "issues", "Typo in settings", "update", json!({"priority": 4})).unwrap();
    assert_eq!(f.issue("Typo in settings")["priority"], 4);
    // Moving an issue into triage is an arrival.
    one(&f.s, &f.admin, "issues", "direct", "update", json!({"state_id": f.state(&f.eng, "Triage")})).unwrap();
    assert_eq!(f.issue("direct")["priority"], 1);

    // A rule's changes are made by the Tangent system user, so history names the rule.
    let ops = one(&f.s, &f.sam, "issues", "audit", "create", json!({"team_id": f.eng, "title": "crash audit", "state_id": f.state(&f.eng, "Triage")})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "issues" && o.client_id.as_deref() == Some("triage-rule")), "the rule's write syncs as its own op");

    // A disabled rule does not run; a rule's actions are checked.
    one(&f.s, &f.admin, "rules", "r1", "update", json!({"enabled": false})).unwrap();
    f.file(&f.sam, "Another crash", &f.eng, json!({}));
    assert_eq!(f.issue("Another crash")["priority"], 3);
    let bad = |a: Value| one(&f.s, &f.admin, "rules", "bad", "create", json!({"team_id": f.eng, "kind": "triage", "actions": a})).unwrap_err();
    assert!(bad(json!({"mood": "happy"})).contains("unknown triage rule action"));
    assert!(bad(json!({"state_id": f.state(&f.app, "Todo")})).contains("status must belong"));
    assert!(bad(json!({"priority": 9})).contains("0-4"));
    let err = one(&f.s, &f.admin, "rules", "bad", "create", json!({"team_id": f.eng, "kind": "triage", "filters": {"conditions": [{"field": "mood", "op": "in"}]}})).unwrap_err();
    assert!(err.contains("invalid view filter"), "{err}");
    assert!(one(&f.s, &f.admin, "rules", "bad", "create", json!({"team_id": f.eng, "kind": "chores"})).unwrap_err().contains("triage or sla"));
}

#[test]
fn an_any_of_condition_matches_one_of_several_values() {
    let f = Fx::new();
    let (a, b, c, d) = (f.label("la", "Acme"), f.label("lb", "Globex"), f.label("lc", "Initech"), f.label("ld", "Other"));
    // "Customer is any of Acme, Globex, Initech" → urgent.
    f.rule("vip", &f.eng, "triage", json!({"match": "all", "conditions": [cond("label", &[&a, &b, &c])]}), json!({"priority": 1}));
    // Either condition in an any-group: the reporter is Jonas, or the title says "outage".
    f.rule("any", &f.eng, "triage", json!({"match": "any", "conditions": [cond("creator", &[&f.jonas]), {"field": "title", "op": "contains", "values": ["outage"]}]}), json!({"assignee_id": f.sam}));
    f.file(&f.maya, "one", &f.eng, json!({"label_ids": [b]}));
    f.file(&f.maya, "two", &f.eng, json!({"label_ids": [d]}));
    f.file(&f.maya, "three", &f.eng, json!({"label_ids": [d, c]}));
    assert_eq!(f.issue("one")["priority"], 1);
    assert_eq!(f.issue("two")["priority"], 0);
    assert_eq!(f.issue("three")["priority"], 1);
    f.file(&f.jonas, "from jonas", &f.eng, json!({"assignee_id": null}));
    f.file(&f.maya, "partial outage", &f.eng, json!({}));
    f.file(&f.maya, "quiet", &f.eng, json!({}));
    assert_eq!(f.issue("from jonas")["assignee_id"], json!(f.sam));
    assert_eq!(f.issue("partial outage")["assignee_id"], json!(f.sam));
    assert_eq!(f.issue("quiet")["assignee_id"], Value::Null);
}

#[test]
fn a_rule_moving_an_issue_runs_the_other_teams_rules_and_a_loop_stops() {
    let f = Fx::new();
    let ios = f.label("l-ios", "iOS");
    // ENG sends iOS reports to APP; APP's rules mark them high priority.
    f.rule("eng-ios", &f.eng, "triage", json!({"conditions": [cond("label", &[&ios])]}), json!({"team_id": f.app}));
    f.rule("app-high", &f.app, "triage", json!({"conditions": []}), json!({"priority": 2}));
    f.file(&f.maya, "ios crash", &f.eng, json!({"label_ids": [ios]}));
    let i = f.issue("ios crash");
    assert_eq!(i["team_id"], json!(f.app), "moved by ENG's rule");
    assert_eq!(i["state_id"], json!(f.state(&f.app, "Triage")), "lands in APP's triage");
    assert_eq!(i["priority"], 2, "APP's rules ran too");
    assert_eq!(i["number"], 1, "numbered in APP");

    // APP sends "backend" reports back to ENG: the chain stops instead of bouncing for ever.
    let backend = f.label("l-backend", "Backend");
    f.rule("app-back", &f.app, "triage", json!({"conditions": [cond("label", &[&backend])]}), json!({"team_id": f.eng, "priority": 4}));
    f.file(&f.maya, "loop", &f.eng, json!({"label_ids": [ios, backend]}));
    let i = f.issue("loop");
    assert_eq!(i["team_id"], json!(f.eng), "APP sent it back once; ENG's rules did not run again");
    assert_eq!(i["priority"], 2, "APP's first rule (priority 2) wins over its later one");
}

#[test]
fn round_robin_skips_suspended_away_and_departed_people() {
    let f = Fx::new();
    one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"triage_owner_ids": [f.maya, f.jonas, f.sam]})).unwrap();
    assert_eq!(row(&f.s, "teams", &f.eng)["triage_duty_mode"], "assign");
    let who = |id: &str| f.issue(id)["assignee_id"].clone();
    f.file(&f.admin, "t1", &f.eng, json!({}));
    f.file(&f.admin, "t2", &f.eng, json!({}));
    f.file(&f.admin, "t3", &f.eng, json!({}));
    f.file(&f.admin, "t4", &f.eng, json!({}));
    assert_eq!([who("t1"), who("t2"), who("t3"), who("t4")], [json!(f.maya), json!(f.jonas), json!(f.sam), json!(f.maya)]);
    assert_eq!(row(&f.s, "teams", &f.eng)["triage_rotation_last"], json!(f.maya));
    // The assignee hears about it like any assignee, from Tangent.
    let n = rows(&f.s, "notifications").into_iter().find(|n| n["issue_id"] == "t1" && n["user_id"] == json!(f.maya)).expect("maya notified");
    assert_eq!(n["kind"], "assigned");

    // Jonas is away until tomorrow (set on his own profile); Sam is suspended.
    one(&f.s, &f.jonas, "users", &f.jonas, "update", json!({"away_until": "2026-12-10T09:00:00Z"})).unwrap();
    f.s.with_conn(|c| c.execute("UPDATE users SET active = 0 WHERE id = ?1", [&f.sam])).unwrap();
    f.file(&f.admin, "t5", &f.eng, json!({}));
    f.file(&f.admin, "t6", &f.eng, json!({}));
    assert_eq!([who("t5"), who("t6")], [json!(f.maya), json!(f.maya)], "only Maya can take it");
    // Maya leaves the team (no access any more): nobody is left, so the issue stays unassigned.
    f.s.with_conn(|c| c.execute("DELETE FROM team_members WHERE team_id = ?1 AND user_id = ?2", [&f.eng, &f.maya])).unwrap();
    f.file(&f.admin, "t7", &f.eng, json!({}));
    assert_eq!(who("t7"), Value::Null);
    // Jonas is back after his away time ends.
    f.s.set_now(Some(ms("2026-12-10T09:30:00Z")));
    f.file(&f.admin, "t8", &f.eng, json!({}));
    assert_eq!(who("t8"), json!(f.jonas));
    // A triage rule that assigns someone wins over the duty.
    f.rule("own", &f.eng, "triage", json!({"conditions": []}), json!({"assignee_id": f.admin}));
    f.file(&f.maya, "t9", &f.eng, json!({}));
    assert_eq!(who("t9"), json!(f.admin));
}

#[test]
fn alert_mode_notifies_everyone_on_duty_and_assigns_nobody() {
    let f = Fx::new();
    one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"triage_owner_ids": [f.maya, f.jonas], "triage_duty_mode": "alert"})).unwrap();
    f.file(&f.sam, "a1", &f.eng, json!({}));
    assert_eq!(f.issue("a1")["assignee_id"], Value::Null);
    let mut alerted: Vec<String> =
        rows(&f.s, "notifications").into_iter().filter(|n| n["issue_id"] == "a1" && n["kind"] == "triage_duty").map(|n| n["user_id"].as_str().unwrap().to_string()).collect();
    alerted.sort();
    let mut want = vec![f.maya.clone(), f.jonas.clone()];
    want.sort();
    assert_eq!(alerted, want);
    assert!(one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"triage_duty_mode": "shout"})).unwrap_err().contains("assign or alert"));
}

#[test]
fn a_custom_schedule_through_the_api_sets_who_is_on_duty() {
    let f = Fx::new();
    one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"triage_owner_ids": [f.maya]})).unwrap();
    // Jonas this morning, Sam this afternoon (the clock says 10:00).
    one(&f.s, &f.admin, "triage_shifts", "s1", "create", json!({"team_id": f.eng, "user_id": f.jonas, "starts_at": "2026-12-09T06:00:00Z", "ends_at": "2026-12-09T12:00:00Z"})).unwrap();
    one(&f.s, &f.admin, "triage_shifts", "s2", "create", json!({"team_id": f.eng, "user_id": f.sam, "starts_at": "2026-12-09T12:00:00+00:00", "ends_at": "2026-12-09T18:00:00Z"})).unwrap();
    assert_eq!(row(&f.s, "triage_shifts", "s2")["starts_at"], "2026-12-09T12:00:00.000Z", "times are normalized");
    f.file(&f.admin, "morning", &f.eng, json!({}));
    assert_eq!(f.issue("morning")["assignee_id"], json!(f.jonas));
    f.s.set_now(Some(ms("2026-12-09T13:00:00Z")));
    f.file(&f.admin, "afternoon", &f.eng, json!({}));
    assert_eq!(f.issue("afternoon")["assignee_id"], json!(f.sam));
    // No shift covers the evening: the team's list applies.
    f.s.set_now(Some(ms("2026-12-09T20:00:00Z")));
    f.file(&f.admin, "evening", &f.eng, json!({}));
    assert_eq!(f.issue("evening")["assignee_id"], json!(f.maya));
    // Checks: a shift ends after it starts, and only team members take one.
    let outsider = f.s.create_user("Out", Some("out@t.test"), "#999").unwrap();
    let err = one(&f.s, &f.admin, "triage_shifts", "s3", "create", json!({"team_id": f.eng, "user_id": f.maya, "starts_at": "2026-12-09T12:00:00Z", "ends_at": "2026-12-09T11:00:00Z"})).unwrap_err();
    assert!(err.contains("end after"), "{err}");
    let err = one(&f.s, &f.admin, "triage_shifts", "s3", "create", json!({"team_id": f.eng, "user_id": outsider, "starts_at": "2026-12-09T12:00:00Z", "ends_at": "2026-12-09T13:00:00Z"})).unwrap_err();
    assert!(err.contains("active members"), "{err}");
}

#[test]
fn sla_rules_attach_and_remove_deadlines_first_match_wins() {
    let f = Fx::new();
    one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"sla_enabled": true})).unwrap();
    // Turning SLAs on adds the defaults: Urgent 24 hours, High 1 week.
    let mut sla: Vec<Value> = rows(&f.s, "rules").into_iter().filter(|r| r["team_id"] == json!(f.eng) && r["kind"] == "sla").collect();
    sla.sort_by(|a, b| a["position"].as_f64().partial_cmp(&b["position"].as_f64()).unwrap());
    assert_eq!(sla.len(), 2);
    assert_eq!(sla[0]["actions"], json!({"sla": {"value": 24, "unit": "hours"}}));
    assert_eq!(sla[1]["actions"], json!({"sla": {"value": 1, "unit": "weeks"}}));
    let todo = f.state(&f.eng, "Todo");
    one(&f.s, &f.maya, "issues", "u1", "create", json!({"team_id": f.eng, "title": "urgent", "priority": 1, "state_id": todo})).unwrap();
    let i = f.issue("u1");
    assert_eq!(i["sla_started_at"], "2026-12-09T10:00:00.000Z");
    assert_eq!(i["sla_breaches_at"], "2026-12-10T10:00:00.000Z");
    assert_eq!(i["sla_medium_risk_at"], "2026-12-09T22:00:00.000Z");
    assert_eq!(i["sla_high_risk_at"], "2026-12-10T04:00:00.000Z");
    assert_eq!(i["sla_rule_id"], sla[0]["id"]);
    // Lowered to High a few hours later: the week counts from when the SLA started.
    f.s.set_now(Some(ms("2026-12-09T14:00:00Z")));
    one(&f.s, &f.maya, "issues", "u1", "update", json!({"priority": 2})).unwrap();
    assert_eq!(f.issue("u1")["sla_breaches_at"], "2026-12-16T10:00:00.000Z");
    // No rule matches any more: the rule's SLA is removed.
    one(&f.s, &f.maya, "issues", "u1", "update", json!({"priority": 3})).unwrap();
    let i = f.issue("u1");
    assert_eq!((i["sla_breaches_at"].clone(), i["sla_rule_id"].clone()), (Value::Null, Value::Null));

    // A rule placed first that removes the SLA for a label wins over the priority rules.
    let ignore = f.label("l-ignore", "No SLA");
    one(&f.s, &f.admin, "rules", "rm", "create", json!({"team_id": f.eng, "kind": "sla", "position": 0, "filters": {"conditions": [cond("label", &[&ignore])]}, "actions": {"sla": "remove"}})).unwrap();
    one(&f.s, &f.maya, "issues", "u2", "create", json!({"team_id": f.eng, "title": "urgent but ignored", "priority": 1, "state_id": todo, "label_ids": [ignore]})).unwrap();
    assert_eq!(f.issue("u2")["sla_breaches_at"], Value::Null);
    // Custom durations: 3 business days, counted over the team's work week.
    one(&f.s, &f.admin, "rules", "bd", "create", json!({"team_id": f.eng, "kind": "sla", "position": 0.5, "filters": {"conditions": [cond("priority", &["3"])]}, "actions": {"sla": {"value": 3, "unit": "business_days"}}})).unwrap();
    // Friday 2026-12-11 15:00 UTC: three business days end on Wednesday 15:00 (Mon-Fri)…
    f.s.set_now(Some(ms("2026-12-11T15:00:00Z")));
    one(&f.s, &f.maya, "issues", "m1", "create", json!({"team_id": f.eng, "title": "medium", "priority": 3, "state_id": todo})).unwrap();
    assert_eq!(f.issue("m1")["sla_breaches_at"], "2026-12-16T15:00:00.000Z");
    // …and on Tuesday midnight with a Sunday-Thursday week (the clock starts Sunday).
    one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"sla_work_week": "sun_thu"})).unwrap();
    one(&f.s, &f.maya, "issues", "m2", "create", json!({"team_id": f.eng, "title": "medium 2", "priority": 3, "state_id": todo})).unwrap();
    assert_eq!(f.issue("m2")["sla_breaches_at"], "2026-12-16T00:00:00.000Z");
    assert!(one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"sla_work_week": "tue_sat"})).unwrap_err().contains("mon_fri or sun_thu"));
    let err = one(&f.s, &f.admin, "rules", "bad", "create", json!({"team_id": f.eng, "kind": "sla", "actions": {"sla": {"value": 2, "unit": "fortnights"}}})).unwrap_err();
    assert!(err.contains("unit"), "{err}");

    // A finished issue keeps its SLA (achieved or failed is read from completed_at).
    one(&f.s, &f.maya, "issues", "m1", "update", json!({"state_id": f.state(&f.eng, "Done"), "priority": 4})).unwrap();
    assert_eq!(f.issue("m1")["sla_breaches_at"], "2026-12-16T15:00:00.000Z");
    // A team without SLAs on attaches nothing.
    one(&f.s, &f.maya, "issues", "a1", "create", json!({"team_id": f.app, "title": "app urgent", "priority": 1, "state_id": f.state(&f.app, "Todo")})).unwrap();
    assert_eq!(f.issue("a1")["sla_breaches_at"], Value::Null);
}

#[test]
fn the_sla_starts_when_triage_is_left_unless_it_starts_at_creation() {
    let f = Fx::new();
    one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"sla_enabled": true})).unwrap();
    f.file(&f.sam, "t1", &f.eng, json!({"priority": 1}));
    assert_eq!(f.issue("t1")["sla_breaches_at"], Value::Null, "no SLA while in triage");
    f.s.set_now(Some(ms("2026-12-09T12:00:00Z")));
    one(&f.s, &f.admin, "issues", "t1", "update", json!({"state_id": f.state(&f.eng, "Todo")})).unwrap();
    let i = f.issue("t1");
    assert_eq!((i["sla_started_at"].clone(), i["sla_breaches_at"].clone()), (json!("2026-12-09T12:00:00.000Z"), json!("2026-12-10T12:00:00.000Z")));

    // TRI-18: start at creation, even in triage.
    one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"sla_start_at_creation": true})).unwrap();
    f.file(&f.sam, "t2", &f.eng, json!({"priority": 1}));
    assert_eq!(f.issue("t2")["sla_breaches_at"], "2026-12-10T12:00:00.000Z");
    f.s.set_now(Some(ms("2026-12-09T18:00:00Z")));
    one(&f.s, &f.admin, "issues", "t2", "update", json!({"state_id": f.state(&f.eng, "Todo")})).unwrap();
    assert_eq!(f.issue("t2")["sla_started_at"], "2026-12-09T12:00:00.000Z", "still counted from creation");
}

#[test]
fn a_manual_sla_replaces_the_due_date_and_rules_leave_it_alone() {
    let f = Fx::new();
    one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"sla_enabled": true})).unwrap();
    let todo = f.state(&f.eng, "Todo");
    one(&f.s, &f.maya, "issues", "x", "create", json!({"team_id": f.eng, "title": "x", "state_id": todo, "due_date": "2026-12-20"})).unwrap();
    one(&f.s, &f.maya, "issues", "x", "update", json!({"sla_breaches_at": "2026-12-11T10:00:00Z"})).unwrap();
    let i = f.issue("x");
    assert_eq!(i["due_date"], Value::Null, "the SLA replaces the due date");
    assert_eq!(i["sla_rule_id"], "manual");
    assert_eq!(i["sla_started_at"], "2026-12-09T10:00:00.000Z");
    assert_eq!(i["sla_medium_risk_at"], "2026-12-10T10:00:00.000Z");
    // Rules leave a hand-set SLA alone, even when one matches.
    one(&f.s, &f.maya, "issues", "x", "update", json!({"priority": 1})).unwrap();
    assert_eq!(f.issue("x")["sla_breaches_at"], "2026-12-11T10:00:00.000Z");
    // A due date replaces the SLA, and rules do not put one back.
    one(&f.s, &f.maya, "issues", "x", "update", json!({"due_date": "2026-12-24"})).unwrap();
    let i = f.issue("x");
    assert_eq!((i["sla_breaches_at"].clone(), i["sla_rule_id"].clone(), i["due_date"].clone()), (Value::Null, json!("none"), json!("2026-12-24")));
    // Both at once, or a deadline in the past, is refused.
    let err = one(&f.s, &f.maya, "issues", "x", "update", json!({"sla_breaches_at": "2026-12-11T10:00:00Z", "due_date": "2026-12-30"})).unwrap_err();
    assert!(err.contains("not both"), "{err}");
    assert!(one(&f.s, &f.maya, "issues", "x", "update", json!({"sla_breaches_at": "2026-12-01T10:00:00Z"})).unwrap_err().contains("future"));
    // The SLA fields the server works out are read-only.
    assert!(one(&f.s, &f.maya, "issues", "x", "update", json!({"sla_rule_id": "r"})).unwrap_err().contains("read-only"));
    // Removing it by hand.
    one(&f.s, &f.maya, "issues", "x", "update", json!({"sla_breaches_at": "2026-12-12T10:00:00Z"})).unwrap();
    one(&f.s, &f.maya, "issues", "x", "update", json!({"sla_breaches_at": null})).unwrap();
    assert_eq!(f.issue("x")["sla_breaches_at"], Value::Null);
    let _ = (&f.jonas, &f.sam);
}

#[test]
fn auto_close_leaves_issues_with_an_sla_alone() {
    let f = Fx::new();
    one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"auto_close_months": 1})).unwrap();
    let todo = f.state(&f.eng, "Todo");
    one(&f.s, &f.maya, "issues", "idle", "create", json!({"team_id": f.eng, "title": "idle", "state_id": todo})).unwrap();
    one(&f.s, &f.maya, "issues", "watched", "create", json!({"team_id": f.eng, "title": "watched", "state_id": todo})).unwrap();
    one(&f.s, &f.maya, "issues", "watched", "update", json!({"sla_breaches_at": "2026-12-12T10:00:00Z"})).unwrap();
    // Forty days later, both are idle; only the one without an SLA is closed.
    f.s.set_now(Some(ms("2027-01-18T10:00:00Z")));
    f.s.tick().unwrap();
    let ty = |id: &str| row(&f.s, "workflow_states", f.issue(id)["state_id"].as_str().unwrap())["type"].clone();
    assert_eq!(ty("idle"), "canceled");
    assert_eq!(ty("watched"), "unstarted");
}

// ---- Wave 10 fixes: rules act within their author's access; SLAs follow the team and rules -------

/// A rule's team, project, labels and assignee are checked against what its author can see when it
/// is saved: what they can't see reads exactly like what doesn't exist.
#[test]
fn a_rule_only_names_what_its_author_can_see() {
    let f = Fx::new();
    let (sec, _) = seed::create_team(&f.s, &f.admin, "SEC", "Secret", "#f00").unwrap();
    one(&f.s, &f.admin, "teams", &sec, "update", json!({"private": true})).unwrap();
    one(&f.s, &f.admin, "labels", "l-sec", "create", json!({"name": "Embargo", "team_id": sec})).unwrap();
    one(&f.s, &f.admin, "projects", "p-sec", "create", json!({"name": "Hidden", "team_ids": [sec]})).unwrap();
    let refused = |actions: Value| one(&f.s, &f.maya, "rules", "r", "create", json!({"team_id": f.eng, "kind": "triage", "actions": actions})).unwrap_err();
    assert_eq!(refused(json!({"team_id": sec})), refused(json!({"team_id": "no-such-team"})));
    assert_eq!(refused(json!({"project_id": "p-sec"})), refused(json!({"project_id": "no-such-project"})));
    assert_eq!(refused(json!({"label_ids": ["l-sec"]})), refused(json!({"label_ids": ["no-such-label"]})));
    // An assignee must be someone who can see the team the issue lands in.
    let guest = f.s.create_user("Gina Guest", Some("gina@t.test"), "#999").unwrap();
    tangent_server::auth::set_role(&f.s, &guest, "guest").unwrap();
    assert!(refused(json!({"assignee_id": guest})).contains("assignee"));
    // The admin, who is in SEC, may name them.
    one(&f.s, &f.admin, "rules", "ok", "create", json!({"team_id": f.eng, "kind": "triage", "actions": {"project_id": "p-sec", "label_ids": ["l-sec"], "team_id": sec}})).unwrap();
}

/// At run time each action is checked against the author's current access: what they can no longer
/// do is skipped, the rest applies, and the issue's history says why.
#[test]
fn rules_skip_what_their_author_can_no_longer_do_and_say_why() {
    let f = Fx::new();
    one(&f.s, &f.maya, "rules", "mv", "create", json!({"team_id": f.eng, "kind": "triage", "name": "To apps", "actions": {"team_id": f.app, "priority": 2}})).unwrap();
    // APP turns private and Maya leaves it.
    one(&f.s, &f.admin, "teams", &f.app, "update", json!({"private": true})).unwrap();
    one(&f.s, &f.admin, "team_members", &format!("tm-0-{}", f.app), "delete", json!({})).unwrap();
    f.file(&f.sam, "report", &f.eng, json!({}));
    let i = f.issue("report");
    assert_eq!(i["team_id"], json!(f.eng), "Maya can't move issues into APP any more");
    assert_eq!(i["priority"], 2, "the rest of her rule still applies");
    let entries = serde_json::to_value(tangent_server::history::entries_of(&f.s, "report", &f.admin).unwrap()).unwrap();
    let skipped = entries.as_array().unwrap().iter().find(|e| e["kind"] == "rule_skipped").cloned().unwrap_or(Value::Null);
    assert_eq!((skipped["field"].as_str(), skipped["to"]["rule_id"].as_str()), (Some("team_id"), Some("mv")), "{entries}");
    assert!(skipped["to"]["reason"].as_str().is_some_and(|r| !r.is_empty()), "{skipped}");
}

/// Rules apply in order, each on its own: one that can't apply is skipped (and recorded) without
/// undoing the others.
#[test]
fn one_rule_that_cannot_apply_does_not_undo_the_others() {
    let f = Fx::new();
    one(&f.s, &f.admin, "labels", "l-eng", "create", json!({"name": "Backend", "team_id": f.eng})).unwrap();
    f.rule("first", &f.eng, "triage", json!({"conditions": []}), json!({"team_id": f.app}));
    // ENG's own label can't go on an issue that is in APP by now.
    f.rule("second", &f.eng, "triage", json!({"conditions": []}), json!({"label_ids": ["l-eng"], "priority": 3}));
    f.file(&f.sam, "mixed", &f.eng, json!({}));
    let i = f.issue("mixed");
    assert_eq!(i["team_id"], json!(f.app), "the first rule applied");
    assert_eq!((i["label_ids"].clone(), i["priority"].clone()), (json!([]), json!(0)), "the second rule is skipped as a whole");
    let entries = serde_json::to_value(tangent_server::history::entries_of(&f.s, "mixed", &f.admin).unwrap()).unwrap();
    assert!(entries.as_array().unwrap().iter().any(|e| e["kind"] == "rule_skipped" && e["to"]["rule_id"] == "second"), "{entries}");
}

/// SLAs follow the team and its rules: moving into a team without SLAs, turning SLAs off, and
/// editing or deleting an SLA rule clear or recompute the deadlines, as ops.
#[test]
fn slas_follow_the_team_and_its_rules() {
    let f = Fx::new();
    one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"sla_enabled": true})).unwrap();
    let todo = f.state(&f.eng, "Todo");
    one(&f.s, &f.maya, "issues", "u1", "create", json!({"team_id": f.eng, "title": "u1", "priority": 1, "state_id": todo})).unwrap();
    assert_eq!(f.issue("u1")["sla_breaches_at"], "2026-12-10T10:00:00.000Z");
    // Moved into APP, which has no SLAs: its SLA goes.
    one(&f.s, &f.maya, "issues", "u1", "update", json!({"team_id": f.app, "state_id": f.state(&f.app, "Todo")})).unwrap();
    let i = f.issue("u1");
    assert_eq!((i["sla_breaches_at"].clone(), i["sla_rule_id"].clone()), (Value::Null, Value::Null), "{i}");
    // An SLA rule edited: deadlines are worked out again; deleted: removed.
    one(&f.s, &f.maya, "issues", "u2", "create", json!({"team_id": f.eng, "title": "u2", "priority": 1, "state_id": todo})).unwrap();
    let urgent = f.issue("u2")["sla_rule_id"].as_str().unwrap().to_string();
    one(&f.s, &f.admin, "rules", &urgent, "update", json!({"actions": {"sla": {"value": 48, "unit": "hours"}}})).unwrap();
    assert_eq!(f.issue("u2")["sla_breaches_at"], "2026-12-11T10:00:00.000Z");
    one(&f.s, &f.admin, "rules", &urgent, "delete", json!({})).unwrap();
    assert_eq!(f.issue("u2")["sla_breaches_at"], Value::Null);
    // Turning SLAs off clears the rest, and replicas hear about it.
    one(&f.s, &f.maya, "issues", "u3", "create", json!({"team_id": f.eng, "title": "u3", "priority": 2, "state_id": todo})).unwrap();
    assert!(f.issue("u3")["sla_breaches_at"].is_string());
    let ops = one(&f.s, &f.admin, "teams", &f.eng, "update", json!({"sla_enabled": false})).unwrap();
    assert_eq!(f.issue("u3")["sla_breaches_at"], Value::Null);
    assert!(ops.iter().any(|o| o.entity == "issues" && o.id == "u3" && o.data.as_ref().is_some_and(|d| d["sla_breaches_at"].is_null())), "{ops:?}");
}

/// `away_until` is a timestamp: stored in the server's format, anything else refused.
#[test]
fn away_until_takes_a_timestamp_and_nothing_else() {
    let f = Fx::new();
    for bad in [json!("next tuesday"), json!("2026-12-10"), json!(42)] {
        let err = one(&f.s, &f.jonas, "users", &f.jonas, "update", json!({"away_until": bad})).unwrap_err();
        assert!(err.contains("away_until"), "{bad}: {err}");
    }
    one(&f.s, &f.jonas, "users", &f.jonas, "update", json!({"away_until": "2026-12-10T10:00:00+01:00"})).unwrap();
    assert_eq!(row(&f.s, "users", &f.jonas)["away_until"], "2026-12-10T09:00:00.000Z");
    one(&f.s, &f.jonas, "users", &f.jonas, "update", json!({"away_until": null})).unwrap();
    assert_eq!(row(&f.s, "users", &f.jonas)["away_until"], Value::Null);
}
