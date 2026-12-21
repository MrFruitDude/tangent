//! Cycle scheduling, rescheduling, auto-add, late credit, progress snapshots and the calendar
//! feed (`cycles.rs`, `calendar.rs`), all on an injected clock.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::{Mutation, Op};
use tangent_server::time::{DAY_MS, days_from_civil, format_ts, parse_ts};
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const H: i64 = 3_600_000;

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
    store.mutate(actor, None, &[mutation(entity, id, kind, data)]).map_err(|e| e.message)
}

fn day(y: i64, m: i64, d: i64) -> i64 {
    days_from_civil(y, m, d) * DAY_MS
}

/// Monday 2026-12-07, 10:00 UTC.
fn monday() -> i64 {
    day(2026, 12, 7) + 10 * H
}

fn setup(now: i64) -> (Store, String, String, Vec<(String, String)>) {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(now));
    let admin = store.create_user("Admin", None, "#000").unwrap();
    let (team, states) = seed::create_team(&store, &admin, "ENG", "Engineering", "#123").unwrap();
    (store, admin, team, states)
}

fn state(states: &[(String, String)], name: &str) -> String {
    states.iter().find(|(n, _)| n == name).unwrap().1.clone()
}

fn rows(store: &Store, entity: &str) -> Vec<Value> {
    store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().clone()
}

fn row(store: &Store, entity: &str, id: &str) -> Value {
    rows(store, entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
}

fn cycles(store: &Store, team: &str) -> Vec<Value> {
    let mut c: Vec<Value> = rows(store, "cycles").into_iter().filter(|c| c["team_id"] == team).collect();
    c.sort_by_key(|c| c["number"].as_i64());
    c
}

fn at(v: &Value, k: &str) -> i64 {
    parse_ts(v[k].as_str().unwrap()).unwrap()
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

fn snapshots(store: &Store, cycle: &str) -> Vec<Value> {
    let mut s: Vec<Value> = rows(store, "cycle_snapshots").into_iter().filter(|s| s["cycle_id"] == cycle).collect();
    s.sort_by(|a, b| a["day"].as_str().cmp(&b["day"].as_str()));
    s
}

fn enable(store: &Store, admin: &str, team: &str, extra: Value) {
    let mut data = json!({"cycles_enabled": true, "cycle_duration_weeks": 1, "upcoming_cycle_count": 2, "cycle_start_day": 1});
    for (k, v) in extra.as_object().unwrap() {
        data[k] = v.clone();
    }
    one(store, admin, "teams", team, "update", data).unwrap();
}

// MARK: CYC-05 time zone boundaries

#[test]
fn boundaries_are_midnight_in_the_team_time_zone_across_dst() {
    // Monday 2027-03-08 12:00 UTC; New York leaves standard time on Sunday 2027-03-14.
    let (store, admin, ny, _) = setup(day(2027, 3, 8) + 12 * H);
    enable(&store, &admin, &ny, json!({"timezone": "America/New_York"}));
    let c = cycles(&store, &ny);
    assert_eq!(c[0]["starts_at"], "2027-03-08T05:00:00.000Z", "midnight EST");
    assert_eq!(c[0]["ends_at"], "2027-03-15T04:00:00.000Z", "the next Monday's midnight is EDT");
    assert_eq!(c[1]["starts_at"], c[0]["ends_at"]);
    assert_eq!(at(&c[0], "ends_at") - at(&c[0], "starts_at"), 7 * DAY_MS - H, "a week of calendar days, not 168 hours");
    assert_eq!(c[2]["starts_at"], "2027-03-22T04:00:00.000Z");
    assert!(store.tick().unwrap().is_empty());

    // The same instant is Sunday night in UTC but already Monday in Zurich.
    let (store, admin, utc, _) = setup(day(2026, 12, 6) + 23 * H + 30 * 60_000);
    let (zrh, _) = seed::create_team(&store, &admin, "ZRH", "Zurich", "#456").unwrap();
    let (mars, _) = seed::create_team(&store, &admin, "MRS", "Mars", "#789").unwrap();
    enable(&store, &admin, &utc, json!({}));
    enable(&store, &admin, &zrh, json!({"timezone": "Europe/Zurich"}));
    enable(&store, &admin, &mars, json!({"timezone": "Mars/Olympus_Mons"}));
    assert_eq!(cycles(&store, &utc)[0]["starts_at"], "2026-11-30T00:00:00.000Z", "UTC: still the week that began Nov 30");
    assert_eq!(cycles(&store, &zrh)[0]["starts_at"], "2026-12-06T23:00:00.000Z", "Zurich: Monday Dec 7 has begun");
    assert_eq!(cycles(&store, &mars)[0]["starts_at"], "2026-11-30T00:00:00.000Z", "an unknown zone falls back to UTC");
    store.tick().unwrap();

    // Changing the zone moves the cycles that have not started to the new midnight.
    one(&store, &admin, "teams", &utc, "update", json!({"timezone": "Asia/Tokyo"})).unwrap();
    let c = cycles(&store, &utc);
    assert_eq!(c[0]["starts_at"], "2026-11-30T00:00:00.000Z", "the running cycle keeps its dates");
    assert_eq!(c[1]["starts_at"], "2026-12-06T15:00:00.000Z", "upcoming: midnight in Tokyo");
}

// MARK: CYC-04, CYC-05, CYC-07 settings

#[test]
fn first_start_date_ranges_and_the_upcoming_cap() {
    let (store, admin, team, _) = setup(monday());
    // Wednesday Dec 23 is not a Monday: the first cycle starts the Monday after.
    enable(&store, &admin, &team, json!({"cycle_first_start": "2026-12-23", "cycle_duration_weeks": 2, "upcoming_cycle_count": 15}));
    let c = cycles(&store, &team);
    assert_eq!(c.len(), 15, "fifteen upcoming cycles and none running before the first start date");
    assert_eq!(c[0]["starts_at"], "2026-12-28T00:00:00.000Z");
    assert!(c.iter().all(|c| at(c, "starts_at") > monday()));
    for w in c.windows(2) {
        assert_eq!(w[0]["ends_at"], w[1]["starts_at"], "a fixed cadence");
        assert_eq!(at(&w[0], "ends_at") - at(&w[0], "starts_at"), 14 * DAY_MS);
    }
    assert!(store.tick().unwrap().is_empty(), "idempotent");

    for (field, bad, good) in [("cycle_duration_weeks", 9, 8), ("cycle_duration_weeks", 0, 1), ("cycle_cooldown_weeks", 5, 4), ("upcoming_cycle_count", 16, 15), ("upcoming_cycle_count", 0, 1)] {
        let err = one(&store, &admin, "teams", &team, "update", json!({ field: bad })).unwrap_err();
        assert!(err.contains(field), "{err}");
        one(&store, &admin, "teams", &team, "update", json!({ field: good })).unwrap();
    }
    let err = one(&store, &admin, "teams", &team, "update", json!({"cycle_first_start": "next week"})).unwrap_err();
    assert!(err.contains("cycle_first_start"), "{err}");

    // Clearing the first start date with cycles on: a cycle runs from the most recent start day.
    one(&store, &admin, "teams", &team, "update", json!({"cycle_first_start": null, "cycle_duration_weeks": 1, "cycle_cooldown_weeks": 0, "upcoming_cycle_count": 2})).unwrap();
    let c = cycles(&store, &team);
    assert_eq!(c[0]["starts_at"], "2026-12-07T00:00:00.000Z", "the upcoming cycles were re-timed: the first now runs this week");
    assert_eq!(c.iter().filter(|c| at(c, "starts_at") > monday()).count(), 2);
}

#[test]
fn changing_timing_retimes_upcoming_cycles_in_place() {
    let (store, admin, team, _) = setup(monday());
    enable(&store, &admin, &team, json!({}));
    let c = cycles(&store, &team);
    let (c1, c2, c3) = (id(&c[0]), id(&c[1]), id(&c[2]));
    one(&store, &admin, "issues", "planned", "create", json!({"team_id": team, "title": "Planned", "cycle_id": c2})).unwrap();

    one(&store, &admin, "teams", &team, "update", json!({"cycle_duration_weeks": 2})).unwrap();
    assert_eq!(row(&store, "cycles", &c1)["ends_at"], "2026-12-14T00:00:00.000Z", "the running cycle is left alone");
    assert_eq!(row(&store, "cycles", &c2)["starts_at"], "2026-12-14T00:00:00.000Z");
    assert_eq!(row(&store, "cycles", &c2)["ends_at"], "2026-12-28T00:00:00.000Z", "same row, new length");
    assert_eq!(row(&store, "cycles", &c3)["ends_at"], "2027-01-11T00:00:00.000Z");
    assert_eq!(row(&store, "issues", "planned")["cycle_id"], c2.as_str(), "issues stay in their cycle");

    // A new start day leaves a short gap before the next cycle (an adjusted cooldown).
    one(&store, &admin, "teams", &team, "update", json!({"cycle_start_day": 3})).unwrap();
    assert_eq!(row(&store, "cycles", &c2)["starts_at"], "2026-12-16T00:00:00.000Z", "the first Wednesday after the running cycle");
    one(&store, &admin, "teams", &team, "update", json!({"cycle_cooldown_weeks": 1})).unwrap();
    assert_eq!(row(&store, "cycles", &c2)["starts_at"], "2026-12-23T00:00:00.000Z", "a week's cooldown, then Wednesday");
    assert_eq!(row(&store, "cycles", &c3)["starts_at"], "2027-01-13T00:00:00.000Z");

    // Fewer upcoming cycles: empty ones go, one holding issues stays.
    one(&store, &admin, "teams", &team, "update", json!({"upcoming_cycle_count": 1, "cycle_duration_weeks": 1})).unwrap();
    assert!(row(&store, "cycles", &c3).is_null());
    assert!(!row(&store, "cycles", &c2).is_null());
}

// MARK: CYC-06 cooldown

#[test]
fn cooldowns_separate_cycles_and_hold_no_issues() {
    let (store, admin, team, states) = setup(monday());
    enable(&store, &admin, &team, json!({"cycle_cooldown_weeks": 1}));
    let c = cycles(&store, &team);
    assert_eq!(c[1]["starts_at"], "2026-12-21T00:00:00.000Z", "one week of cycle, one week of cooldown");
    assert_eq!(at(&c[1], "starts_at") - at(&c[0], "ends_at"), 7 * DAY_MS);
    let (c1, c2) = (id(&c[0]), id(&c[1]));
    one(&store, &admin, "issues", "doing", "create", json!({"team_id": team, "title": "Doing", "cycle_id": c1, "state_id": state(&states, "In Progress")})).unwrap();

    // In the cooldown no cycle is running; unfinished work already waits in the next cycle.
    store.set_now(Some(monday() + 8 * DAY_MS));
    store.tick().unwrap();
    let now = monday() + 8 * DAY_MS;
    assert!(cycles(&store, &team).iter().all(|c| !(c["completed_at"].is_null() && at(c, "starts_at") <= now && now < at(c, "ends_at"))));
    assert_eq!(row(&store, "issues", "doing")["cycle_id"], c2.as_str());
    assert!(at(&row(&store, "cycles", &c2), "starts_at") > now);

    // A cooldown is not a cycle, so nothing can be put in it: work started during the cooldown
    // (with auto-add on) is planned into the next cycle, and no issue's cycle covers the cooldown.
    one(&store, &admin, "teams", &team, "update", json!({"cycle_auto_add_started": true})).unwrap();
    one(&store, &admin, "issues", "fresh", "create", json!({"team_id": team, "title": "Fresh", "state_id": state(&states, "Todo")})).unwrap();
    one(&store, &admin, "issues", "fresh", "update", json!({"state_id": state(&states, "In Progress")})).unwrap();
    assert_eq!(row(&store, "issues", "fresh")["cycle_id"], c2.as_str(), "started in the cooldown: joins the next cycle");
    let all = cycles(&store, &team);
    for i in rows(&store, "issues").iter().filter(|i| i["team_id"] == team.as_str()) {
        if let Some(cid) = i["cycle_id"].as_str() {
            let c = all.iter().find(|c| c["id"] == cid).unwrap();
            assert!(!(at(c, "starts_at") <= now && now < at(c, "ends_at")), "no issue sits in a cycle covering the cooldown");
        }
    }
}

// MARK: CYC-08 turning cycles off

#[test]
fn turning_cycles_off_closes_the_running_cycle_and_keeps_history() {
    let (store, admin, team, states) = setup(monday());
    enable(&store, &admin, &team, json!({}));
    let c1 = id(&cycles(&store, &team)[0]);
    one(&store, &admin, "issues", "old", "create", json!({"team_id": team, "title": "Old", "cycle_id": c1, "state_id": state(&states, "Done")})).unwrap();
    store.set_now(Some(monday() + 8 * DAY_MS));
    store.tick().unwrap();
    let c = cycles(&store, &team);
    let (c2, c3, c4) = (id(&c[1]), id(&c[2]), id(&c[3]));
    for (iid, cycle, st) in [("open", &c2, "In Progress"), ("done", &c2, "Done"), ("later", &c3, "Todo")] {
        one(&store, &admin, "issues", iid, "create", json!({"team_id": team, "title": iid, "cycle_id": cycle, "state_id": state(&states, st)})).unwrap();
    }

    let off = monday() + 9 * DAY_MS;
    store.set_now(Some(off));
    one(&store, &admin, "teams", &team, "update", json!({"cycles_enabled": false})).unwrap();
    let closed = row(&store, "cycles", &c2);
    assert!(closed["completed_at"].is_string(), "the running cycle closes");
    assert_eq!(at(&closed, "ends_at"), off, "it ends now");
    assert!(row(&store, "issues", "open")["cycle_id"].is_null(), "its unfinished issues leave it");
    assert_eq!(row(&store, "issues", "done")["cycle_id"], c2.as_str(), "finished work stays as history");
    assert!(row(&store, "cycles", &c3).is_null() && row(&store, "cycles", &c4).is_null(), "future cycles are deleted");
    assert!(row(&store, "issues", "later")["cycle_id"].is_null());
    assert!(row(&store, "cycles", &c1)["completed_at"].is_string(), "past cycles are kept");
    assert_eq!(row(&store, "issues", "old")["cycle_id"], c1.as_str());
    let frozen = snapshots(&store, &c2);
    let last = frozen.last().unwrap();
    assert_eq!((last["scope"].as_f64(), last["completed"].as_f64()), (Some(2.0), Some(1.0)), "progress frozen before the open issue left");
    assert!(store.tick().unwrap().is_empty(), "nothing is generated while cycles are off");

    // Turning them on again realigns to the start day instead of continuing from Tuesday.
    store.set_now(Some(monday() + 10 * DAY_MS));
    one(&store, &admin, "teams", &team, "update", json!({"cycles_enabled": true})).unwrap();
    let c = cycles(&store, &team);
    let fresh: Vec<&Value> = c.iter().filter(|c| c["completed_at"].is_null()).collect();
    assert_eq!(fresh[0]["starts_at"], "2026-12-14T00:00:00.000Z");
    assert_eq!(fresh[0]["number"], 3, "numbering continues after the kept history");
}

// MARK: CYC-09 rescheduling

#[test]
fn rescheduling_a_future_cycle_shifts_later_ones() {
    let (store, admin, team, _) = setup(monday());
    enable(&store, &admin, &team, json!({"cycle_duration_weeks": 2, "upcoming_cycle_count": 3}));
    let c = cycles(&store, &team);
    let (c1, c2, c3, c4) = (id(&c[0]), id(&c[1]), id(&c[2]), id(&c[3]));
    assert_eq!(c[1]["ends_at"], "2027-01-04T00:00:00.000Z");

    // A later end: the cycles after it move by the same three days.
    one(&store, &admin, "cycles", &c2, "update", json!({"ends_at": "2027-01-07"})).unwrap();
    assert_eq!(row(&store, "cycles", &c2)["ends_at"], "2027-01-07T00:00:00.000Z", "a date means midnight in the team's zone");
    assert_eq!(row(&store, "cycles", &c3)["starts_at"], "2027-01-07T00:00:00.000Z");
    assert_eq!(row(&store, "cycles", &c4)["ends_at"], "2027-02-04T00:00:00.000Z");

    // A later start leaves a gap: the team is paused between cycles 2 and 3.
    one(&store, &admin, "cycles", &c3, "update", json!({"starts_at": "2027-01-11"})).unwrap();
    assert_eq!(row(&store, "cycles", &c3)["starts_at"], "2027-01-11T00:00:00.000Z");
    assert_eq!(row(&store, "cycles", &c3)["ends_at"], "2027-01-21T00:00:00.000Z", "its end stays");
    assert_eq!(row(&store, "cycles", &c4)["starts_at"], "2027-01-21T00:00:00.000Z", "later cycles stay when only the start moves");

    let err = one(&store, &admin, "cycles", &c3, "update", json!({"starts_at": "2027-01-05"})).unwrap_err();
    assert!(err.contains("overlaps"), "{err}");
    let err = one(&store, &admin, "cycles", &c1, "update", json!({"starts_at": "2026-12-08"})).unwrap_err();
    assert!(err.contains("started"), "{err}");
    let err = one(&store, &admin, "cycles", &c3, "update", json!({"ends_at": "2027-01-10"})).unwrap_err();
    assert!(err.contains("after"), "{err}");
    assert!(store.tick().unwrap().is_empty(), "the generator keeps the rescheduled cycles");

    // Generation continues the cadence from the moved cycles.
    one(&store, &admin, "teams", &team, "update", json!({"upcoming_cycle_count": 4})).unwrap();
    let c = cycles(&store, &team);
    assert_eq!(c[4]["starts_at"], "2027-02-08T00:00:00.000Z", "the next Monday after the moved cycle 4");
}

// MARK: CYC-10 start next now, end current today

#[test]
fn starting_the_next_cycle_now_and_ending_the_current_one_today() {
    let (store, admin, team, states) = setup(monday());
    enable(&store, &admin, &team, json!({}));
    let c = cycles(&store, &team);
    let (c1, c2, c3) = (id(&c[0]), id(&c[1]), id(&c[2]));
    for (iid, st) in [("doing", "In Progress"), ("done", "Done")] {
        one(&store, &admin, "issues", iid, "create", json!({"team_id": team, "title": iid, "cycle_id": c1, "state_id": state(&states, st)})).unwrap();
    }

    // Wednesday: start cycle 2 now.
    let wed = monday() + 2 * DAY_MS;
    store.set_now(Some(wed));
    let err = one(&store, &admin, "cycles", &c3, "update", json!({"starts_at": format_ts(wed)})).unwrap_err();
    assert!(err.contains("next cycle"), "{err}");
    one(&store, &admin, "cycles", &c2, "update", json!({"starts_at": format_ts(wed)})).unwrap();
    let first = row(&store, "cycles", &c1);
    assert!(first["completed_at"].is_string());
    assert_eq!(at(&first, "ends_at"), wed, "the running cycle closes now");
    assert_eq!(at(&row(&store, "cycles", &c2), "starts_at"), wed);
    assert_eq!(row(&store, "cycles", &c2)["ends_at"], "2026-12-21T00:00:00.000Z", "its planned end stays");
    assert_eq!(row(&store, "issues", "doing")["cycle_id"], c2.as_str(), "open work moves over");
    assert_eq!(row(&store, "issues", "done")["cycle_id"], c1.as_str());
    assert_eq!(cycles(&store, &team).iter().filter(|c| at(c, "starts_at") > wed).count(), 2, "a new upcoming cycle keeps the count");
    let s = snapshots(&store, &c1);
    assert_eq!(s.last().unwrap()["completed"], 1.0);

    // Friday: end cycle 2 today. Its open work waits in cycle 3, which starts on schedule.
    let fri = monday() + 4 * DAY_MS;
    store.set_now(Some(fri));
    let err = one(&store, &admin, "cycles", &c3, "update", json!({"ends_at": format_ts(fri - H)})).unwrap_err();
    assert!(err.contains("not started"), "{err}");
    one(&store, &admin, "cycles", &c2, "update", json!({"ends_at": format_ts(fri)})).unwrap();
    assert!(row(&store, "cycles", &c2)["completed_at"].is_string());
    assert_eq!(row(&store, "issues", "doing")["cycle_id"], c3.as_str());
    assert_eq!(row(&store, "cycles", &c3)["starts_at"], "2026-12-21T00:00:00.000Z", "a pause until the next cycle");
    assert!(store.tick().unwrap().is_empty());
}

// MARK: CYC-11 name, description, numbering

#[test]
fn renaming_describing_and_renumbering_cycles() {
    let (store, admin, team, _) = setup(monday());
    enable(&store, &admin, &team, json!({"upcoming_cycle_count": 3}));
    let c = cycles(&store, &team);
    let (c1, c2, c3, c4) = (id(&c[0]), id(&c[1]), id(&c[2]), id(&c[3]));
    one(&store, &admin, "cycles", &c1, "update", json!({"name": "  Launch prep ", "description": "Ship the sync engine"})).unwrap();
    assert_eq!(row(&store, "cycles", &c1)["name"], "Launch prep");
    assert_eq!(row(&store, "cycles", &c1)["description"], "Ship the sync engine");

    // A plain number renumbers: cycle 2 becomes 10, and the ones after it follow on.
    let ops = one(&store, &admin, "cycles", &c2, "update", json!({"name": "10"})).unwrap();
    assert_eq!(row(&store, "cycles", &c2)["number"], 10);
    assert!(row(&store, "cycles", &c2)["name"].is_null());
    assert_eq!(row(&store, "cycles", &c3)["number"], 11);
    assert_eq!(row(&store, "cycles", &c4)["number"], 12);
    assert!(ops.iter().any(|o| o.id == c4), "replicas hear about the later cycles too");
    one(&store, &admin, "teams", &team, "update", json!({"upcoming_cycle_count": 4})).unwrap();
    assert_eq!(cycles(&store, &team).last().unwrap()["number"], 13, "new cycles continue from the renamed number");

    let err = one(&store, &admin, "cycles", &c3, "update", json!({"name": "5"})).unwrap_err();
    assert!(err.contains("above 10"), "{err}");
    one(&store, &admin, "cycles", &c1, "update", json!({"name": "   "})).unwrap();
    assert!(row(&store, "cycles", &c1)["name"].is_null(), "a blank name goes back to the number");
}

// MARK: CYC-13, CYC-14 auto-add; VIEW-40 added after start

#[test]
fn started_and_completed_issues_join_the_current_or_adjacent_cycle() {
    let (store, admin, team, states) = setup(monday());
    enable(&store, &admin, &team, json!({"cycle_cooldown_weeks": 1, "upcoming_cycle_count": 1, "cycle_auto_add_started": true, "cycle_auto_add_completed": true}));
    let c = cycles(&store, &team);
    let (c1, c2) = (id(&c[0]), id(&c[1]));
    let (todo, doing, done) = (state(&states, "Todo"), state(&states, "In Progress"), state(&states, "Done"));

    one(&store, &admin, "issues", "planned", "create", json!({"team_id": team, "title": "Planned", "cycle_id": c2})).unwrap();
    one(&store, &admin, "issues", "a", "create", json!({"team_id": team, "title": "A", "state_id": todo})).unwrap();
    assert!(row(&store, "issues", "a")["cycle_id"].is_null(), "unstarted issues are left alone");
    store.set_now(Some(monday() + H));
    one(&store, &admin, "issues", "a", "update", json!({"state_id": doing})).unwrap();
    let a = row(&store, "issues", "a");
    assert_eq!(a["cycle_id"], c1.as_str(), "started: into the current cycle");
    assert!(at(&a, "cycle_added_at") > at(&c[0], "starts_at"), "and marked as added after the cycle began");
    assert!(at(&row(&store, "issues", "planned"), "cycle_added_at") < at(&c[1], "starts_at"), "planned before its cycle began");
    one(&store, &admin, "issues", "b", "create", json!({"team_id": team, "title": "B", "state_id": done})).unwrap();
    assert_eq!(row(&store, "issues", "b")["cycle_id"], c1.as_str(), "completed: into the current cycle");
    one(&store, &admin, "issues", "x", "create", json!({"team_id": team, "title": "X", "state_id": doing, "cycle_id": null})).unwrap();

    // VIEW-40: the "added to cycle" filter tells the two apart on the server's own rows.
    let boot = store.bootstrap().unwrap();
    let snap = tangent_server::viewfilter::Snapshot::from_entities(&boot["entities"], None);
    let pick = |v: &str| {
        let f = tangent_server::viewfilter::ViewFilter::parse(&json!({"match": "all", "conditions": [{"field": "cycleAdded", "op": "in", "values": [v]}]})).unwrap();
        snap.matching(&f, monday() + H, &jiff::tz::TimeZone::UTC)
    };
    assert_eq!(pick("added"), ["a", "b"]);
    assert_eq!(pick("planned"), ["planned"]);
    assert!(row(&store, "issues", "x")["cycle_id"].is_null(), "an explicit choice wins");

    // In the cooldown: started work goes to the next cycle, done work to the one that just ended.
    store.set_now(Some(monday() + 8 * DAY_MS));
    store.tick().unwrap();
    one(&store, &admin, "issues", "c", "create", json!({"team_id": team, "title": "C", "state_id": todo})).unwrap();
    one(&store, &admin, "issues", "d", "create", json!({"team_id": team, "title": "D", "state_id": todo})).unwrap();
    one(&store, &admin, "issues", "c", "update", json!({"state_id": doing})).unwrap();
    one(&store, &admin, "issues", "d", "update", json!({"state_id": done})).unwrap();
    assert_eq!(row(&store, "issues", "c")["cycle_id"], c2.as_str());
    assert_eq!(row(&store, "issues", "d")["cycle_id"], c1.as_str());
    assert_eq!(snapshots(&store, &c1).last().unwrap()["completed"], 2.0, "the closed cycle's final numbers include it");

    one(&store, &admin, "teams", &team, "update", json!({"cycle_auto_add_started": false})).unwrap();
    one(&store, &admin, "issues", "e", "create", json!({"team_id": team, "title": "E", "state_id": doing})).unwrap();
    assert!(row(&store, "issues", "e")["cycle_id"].is_null(), "rule off: nothing happens");
}

#[test]
fn switching_on_auto_add_asks_what_to_do_with_loose_started_issues() {
    let (store, admin, team, states) = setup(monday());
    enable(&store, &admin, &team, json!({}));
    let c1 = id(&cycles(&store, &team)[0]);
    let doing = state(&states, "In Progress");
    for iid in ["l1", "l2"] {
        one(&store, &admin, "issues", iid, "create", json!({"team_id": team, "title": iid, "state_id": doing})).unwrap();
    }
    one(&store, &admin, "issues", "kept", "create", json!({"team_id": team, "title": "Kept", "state_id": doing, "cycle_id": c1})).unwrap();

    one(&store, &admin, "teams", &team, "update", json!({"cycle_auto_add_started": true, "cycle_auto_add_existing": "backlog"})).unwrap();
    for iid in ["l1", "l2"] {
        let i = row(&store, "issues", iid);
        assert_eq!(i["state_id"], state(&states, "Backlog").as_str(), "pushed to the backlog");
        assert!(i["cycle_id"].is_null() && i["started_at"].is_null());
    }
    assert_eq!(row(&store, "issues", "kept")["state_id"], doing.as_str(), "issues already in a cycle are untouched");

    one(&store, &admin, "teams", &team, "update", json!({"cycle_auto_add_started": false})).unwrap();
    for iid in ["l3", "l4"] {
        one(&store, &admin, "issues", iid, "create", json!({"team_id": team, "title": iid, "state_id": doing})).unwrap();
    }
    one(&store, &admin, "teams", &team, "update", json!({"cycle_auto_add_started": true, "cycle_auto_add_existing": "cycle"})).unwrap();
    for iid in ["l3", "l4"] {
        assert_eq!(row(&store, "issues", iid)["cycle_id"], c1.as_str(), "kept active, in the current cycle");
    }
    let err = one(&store, &admin, "teams", &team, "update", json!({"cycle_auto_add_existing": "nowhere"})).unwrap_err();
    assert!(err.contains("cycle_auto_add_existing"), "{err}");
}

// MARK: CYC-15 late completion credit

#[test]
fn work_finished_in_the_cooldown_counts_for_the_cycle_that_ended() {
    let (store, admin, team, states) = setup(monday());
    enable(&store, &admin, &team, json!({"cycle_cooldown_weeks": 1, "cycle_late_credit": true}));
    let c = cycles(&store, &team);
    let (c1, c2) = (id(&c[0]), id(&c[1]));
    let (doing, done) = (state(&states, "In Progress"), state(&states, "Done"));
    for iid in ["slow", "slower"] {
        one(&store, &admin, "issues", iid, "create", json!({"team_id": team, "title": iid, "cycle_id": c1, "state_id": doing})).unwrap();
    }
    store.set_now(Some(monday() + 8 * DAY_MS));
    store.tick().unwrap();
    assert_eq!(row(&store, "issues", "slow")["cycle_id"], c2.as_str(), "rolled over into the next cycle");
    let fin = snapshots(&store, &c1).last().unwrap().clone();
    assert_eq!((fin["day"].as_str(), fin["completed"].as_f64(), fin["scope"].as_f64()), (Some("2026-12-13"), Some(0.0), Some(2.0)), "frozen on the cycle's last day");

    store.set_now(Some(monday() + 9 * DAY_MS));
    one(&store, &admin, "issues", "slow", "update", json!({"state_id": done})).unwrap();
    assert_eq!(row(&store, "issues", "slow")["cycle_id"], c1.as_str(), "credited to the cycle that just ended");
    let fin = snapshots(&store, &c1).last().unwrap().clone();
    assert_eq!((fin["scope"].as_f64(), fin["started"].as_f64(), fin["completed"].as_f64()), (Some(2.0), Some(1.0), Some(1.0)),
        "its final numbers count it: the frozen scope stays (the other issue was in scope when the cycle closed), started work becomes completed");

    one(&store, &admin, "teams", &team, "update", json!({"cycle_late_credit": false})).unwrap();
    one(&store, &admin, "issues", "slower", "update", json!({"state_id": done})).unwrap();
    assert_eq!(row(&store, "issues", "slower")["cycle_id"], c2.as_str(), "setting off: it stays where it was");

    // Once the next cycle runs, completions count for it.
    one(&store, &admin, "teams", &team, "update", json!({"cycle_late_credit": true})).unwrap();
    store.set_now(Some(monday() + 15 * DAY_MS));
    store.tick().unwrap();
    one(&store, &admin, "issues", "late", "create", json!({"team_id": team, "title": "Late", "cycle_id": c2, "state_id": doing})).unwrap();
    one(&store, &admin, "issues", "late", "update", json!({"state_id": done})).unwrap();
    assert_eq!(row(&store, "issues", "late")["cycle_id"], c2.as_str());
}

/// Late credit is only for work that rolled over from the cycle that ended: an issue that was
/// never in a cycle, or that was planned straight into the next one, is not credited back.
#[test]
fn late_credit_is_only_for_work_that_rolled_over() {
    let (store, admin, team, states) = setup(monday());
    enable(&store, &admin, &team, json!({"cycle_cooldown_weeks": 1, "cycle_late_credit": true, "cycle_auto_add_completed": false}));
    let c = cycles(&store, &team);
    let (c1, c2) = (id(&c[0]), id(&c[1]));
    let (doing, done) = (state(&states, "In Progress"), state(&states, "Done"));
    one(&store, &admin, "issues", "rolled", "create", json!({"team_id": team, "title": "Rolled", "cycle_id": c1, "state_id": doing})).unwrap();
    one(&store, &admin, "issues", "loose", "create", json!({"team_id": team, "title": "Loose", "state_id": doing})).unwrap();
    one(&store, &admin, "issues", "planned", "create", json!({"team_id": team, "title": "Planned", "cycle_id": c2, "state_id": doing})).unwrap();
    one(&store, &admin, "issues", "bounced", "create", json!({"team_id": team, "title": "Bounced", "cycle_id": c1, "state_id": doing})).unwrap();
    store.set_now(Some(monday() + 8 * DAY_MS));
    store.tick().unwrap();
    assert_eq!(row(&store, "issues", "bounced")["cycle_id"], c2.as_str());
    // Moved out of the next cycle and back in: it no longer counts as rolled over.
    store.set_now(Some(monday() + 8 * DAY_MS + H));
    one(&store, &admin, "issues", "bounced", "update", json!({"cycle_id": null})).unwrap();
    one(&store, &admin, "issues", "bounced", "update", json!({"cycle_id": c2})).unwrap();

    store.set_now(Some(monday() + 9 * DAY_MS));
    for iid in ["rolled", "loose", "planned", "bounced"] {
        one(&store, &admin, "issues", iid, "update", json!({"state_id": done})).unwrap();
    }
    assert_eq!(row(&store, "issues", "rolled")["cycle_id"], c1.as_str(), "rolled over, finished in the cooldown: credited");
    assert!(row(&store, "issues", "loose")["cycle_id"].is_null(), "never in a cycle: not credited (auto-add completed is off)");
    assert_eq!(row(&store, "issues", "planned")["cycle_id"], c2.as_str(), "planned into the next cycle: stays there");
    assert_eq!(row(&store, "issues", "bounced")["cycle_id"], c2.as_str(), "re-added by hand: stays there");
    let fin = snapshots(&store, &c1).last().unwrap().clone();
    assert_eq!((fin["scope"].as_f64(), fin["started"].as_f64(), fin["completed"].as_f64()), (Some(2.0), Some(1.0), Some(1.0)),
        "only the rolled-over issue is credited; the frozen scope (rolled + bounced) stays");

    // With auto-add for completed issues on, a loose issue finished between cycles joins the
    // ended cycle: it adds to the frozen scope and completed work.
    one(&store, &admin, "teams", &team, "update", json!({"cycle_auto_add_completed": true})).unwrap();
    one(&store, &admin, "issues", "loose2", "create", json!({"team_id": team, "title": "Loose 2", "state_id": doing})).unwrap();
    one(&store, &admin, "issues", "loose2", "update", json!({"state_id": done})).unwrap();
    assert_eq!(row(&store, "issues", "loose2")["cycle_id"], c1.as_str());
    let fin = snapshots(&store, &c1).last().unwrap().clone();
    assert_eq!((fin["scope"].as_f64(), fin["started"].as_f64(), fin["completed"].as_f64()), (Some(3.0), Some(1.0), Some(2.0)));
}

fn fin(store: &Store, cycle: &str) -> (f64, f64, f64) {
    let s = snapshots(store, cycle).last().unwrap().clone();
    (s["scope"].as_f64().unwrap(), s["started"].as_f64().unwrap(), s["completed"].as_f64().unwrap())
}

/// A late credit uses the issue's state when the cycle closed (not the state just before it was
/// finished), and reopening the issue takes the credit back: it returns to the cycle it rolled
/// over into, and the ended cycle's final numbers are what they were at close.
#[test]
fn reopening_late_credited_work_takes_the_credit_back() {
    let (store, admin, team, states) = setup(monday());
    enable(&store, &admin, &team, json!({"cycle_cooldown_weeks": 1, "cycle_late_credit": true, "cycle_auto_add_completed": true}));
    let c = cycles(&store, &team);
    let (c1, c2) = (id(&c[0]), id(&c[1]));
    let (todo, doing, done) = (state(&states, "Todo"), state(&states, "In Progress"), state(&states, "Done"));
    one(&store, &admin, "issues", "slow", "create", json!({"team_id": team, "title": "Slow", "cycle_id": c1, "state_id": doing})).unwrap();
    one(&store, &admin, "issues", "fresh", "create", json!({"team_id": team, "title": "Fresh", "cycle_id": c1, "state_id": todo})).unwrap();
    store.set_now(Some(monday() + 8 * DAY_MS));
    store.tick().unwrap();
    let rolled_stamp = row(&store, "issues", "slow")["cycle_added_at"].clone();
    assert_eq!(fin(&store, &c1), (2.0, 1.0, 0.0), "at close: one started, one not");

    // Fresh was not started when Cycle 1 closed; picked up and finished in the cooldown, it adds
    // to completed work and leaves started work alone.
    store.set_now(Some(monday() + 9 * DAY_MS));
    one(&store, &admin, "issues", "fresh", "update", json!({"state_id": doing})).unwrap();
    one(&store, &admin, "issues", "fresh", "update", json!({"state_id": done})).unwrap();
    assert_eq!(row(&store, "issues", "fresh")["cycle_id"], c1.as_str());
    assert_eq!(fin(&store, &c1), (2.0, 1.0, 1.0), "unstarted at close: started work stays");
    one(&store, &admin, "issues", "slow", "update", json!({"state_id": done})).unwrap();
    assert_eq!(fin(&store, &c1), (2.0, 0.0, 2.0));

    // Reopened before the next cycle begins: back into Cycle 2 as it rolled over, credit undone.
    store.set_now(Some(monday() + 10 * DAY_MS));
    one(&store, &admin, "issues", "slow", "update", json!({"state_id": doing})).unwrap();
    let slow = row(&store, "issues", "slow");
    assert_eq!(slow["cycle_id"], c2.as_str(), "back in the cycle it rolled over into");
    assert_eq!(slow["cycle_added_at"], rolled_stamp, "still counted as carried over, not added after the start");
    assert_eq!(fin(&store, &c1), (2.0, 1.0, 1.0), "the credit is taken back");
    // Finished again in the cooldown: credited again.
    one(&store, &admin, "issues", "slow", "update", json!({"state_id": done})).unwrap();
    assert_eq!(row(&store, "issues", "slow")["cycle_id"], c1.as_str());
    assert_eq!(fin(&store, &c1), (2.0, 0.0, 2.0));

    // Loose work auto-added to the ended cycle because it was finished: reopening removes it again.
    one(&store, &admin, "issues", "loose", "create", json!({"team_id": team, "title": "Loose", "state_id": done})).unwrap();
    assert_eq!(row(&store, "issues", "loose")["cycle_id"], c1.as_str());
    assert_eq!(fin(&store, &c1), (3.0, 0.0, 3.0));
    one(&store, &admin, "issues", "loose", "update", json!({"state_id": todo})).unwrap();
    assert!(row(&store, "issues", "loose")["cycle_id"].is_null(), "it only joined because it was finished");
    assert_eq!(fin(&store, &c1), (2.0, 0.0, 2.0));

    // Reopened once Cycle 2 runs: the credit is still taken back and the issue rejoins Cycle 2.
    store.set_now(Some(monday() + 15 * DAY_MS));
    store.tick().unwrap();
    one(&store, &admin, "issues", "fresh", "update", json!({"state_id": todo})).unwrap();
    assert_eq!(row(&store, "issues", "fresh")["cycle_id"], c2.as_str());
    assert_eq!(fin(&store, &c1), (2.0, 0.0, 1.0), "fresh was unstarted at close");
    // Not credited again: Cycle 2 has begun, so completions count for it.
    one(&store, &admin, "issues", "fresh", "update", json!({"state_id": done})).unwrap();
    assert_eq!(row(&store, "issues", "fresh")["cycle_id"], c2.as_str());
    assert_eq!(fin(&store, &c1), (2.0, 0.0, 1.0));
}

/// A late credit is also taken back when the credited issue leaves the closed cycle without
/// being reopened: moved by hand to another cycle while still done, trashed, or archived. Each
/// takes back exactly what it added, once.
#[test]
fn late_credit_is_taken_back_when_credited_work_is_moved_trashed_or_archived() {
    let (store, admin, team, states) = setup(monday());
    enable(&store, &admin, &team, json!({"cycle_cooldown_weeks": 1, "cycle_late_credit": true, "cycle_auto_add_completed": false}));
    let c = cycles(&store, &team);
    let (c1, c2) = (id(&c[0]), id(&c[1]));
    let (doing, done) = (state(&states, "In Progress"), state(&states, "Done"));
    for iid in ["moved", "trashed", "archived"] {
        one(&store, &admin, "issues", iid, "create", json!({"team_id": team, "title": iid, "cycle_id": c1, "state_id": doing})).unwrap();
    }
    store.set_now(Some(monday() + 8 * DAY_MS));
    store.tick().unwrap();
    assert_eq!(fin(&store, &c1), (3.0, 3.0, 0.0));
    store.set_now(Some(monday() + 9 * DAY_MS));
    for iid in ["moved", "trashed", "archived"] {
        one(&store, &admin, "issues", iid, "update", json!({"state_id": done})).unwrap();
        assert_eq!(row(&store, "issues", iid)["cycle_id"], c1.as_str(), "{iid} credited to Cycle 1");
    }
    assert_eq!(fin(&store, &c1), (3.0, 0.0, 3.0));
    let credited = |iid: &str| -> bool {
        store.with_conn(|c| c.query_row("SELECT credited_at IS NOT NULL FROM cycle_close_issues WHERE cycle_id = ?1 AND issue_id = ?2", [&c1, iid], |r| r.get(0))).unwrap()
    };

    // Moved by hand into Cycle 2, still done: the credit goes, the issue stays where it was put.
    one(&store, &admin, "issues", "moved", "update", json!({"cycle_id": c2})).unwrap();
    assert_eq!(row(&store, "issues", "moved")["cycle_id"], c2.as_str());
    assert_eq!(fin(&store, &c1), (3.0, 1.0, 2.0), "moving it out takes the credit back");
    assert!(!credited("moved"));
    // Trashed.
    one(&store, &admin, "issues", "trashed", "update", json!({"trashed_at": format_ts(monday() + 9 * DAY_MS)})).unwrap();
    assert_eq!(fin(&store, &c1), (3.0, 2.0, 1.0), "trashing it takes the credit back");
    assert!(!credited("trashed"));
    // Archived.
    one(&store, &admin, "issues", "archived", "update", json!({"archived_at": format_ts(monday() + 9 * DAY_MS)})).unwrap();
    assert_eq!(fin(&store, &c1), (3.0, 3.0, 0.0), "archiving it takes the credit back");
    assert!(!credited("archived"));
    // Nothing is taken back twice.
    one(&store, &admin, "issues", "moved", "update", json!({"state_id": doing})).unwrap();
    one(&store, &admin, "issues", "trashed", "update", json!({"state_id": doing})).unwrap();
    assert_eq!(fin(&store, &c1), (3.0, 3.0, 0.0));
}

// MARK: CYC-22 sub-teams follow the parent's cycles

/// Becoming a sub-team realigns the team's cycles to its parent's: past cycles stay, the running
/// one ends on the parent's nearest boundary, and the upcoming ones take the parent's dates. From
/// then on the parent's reschedules, "start next now" and "end today" reach the sub-team too.
#[test]
fn becoming_a_sub_team_realigns_future_cycles_to_the_parent() {
    // WEB has run one-week cycles since Monday 23 November.
    let (store, admin, eng, _) = setup(day(2026, 11, 23) + 10 * H);
    let (web, web_states) = seed::create_team(&store, &admin, "WEB", "Web", "#456").unwrap();
    enable(&store, &admin, &web, json!({}));
    // Wednesday 9 December: WEB is in its third cycle. ENG starts two-week cycles.
    let wed = day(2026, 12, 9) + 10 * H;
    store.set_now(Some(wed));
    store.tick().unwrap();
    enable(&store, &admin, &eng, json!({"cycle_duration_weeks": 2}));
    let before: Vec<Value> = cycles(&store, &web);
    let past: Vec<Value> = before.iter().filter(|c| c["completed_at"].is_string()).cloned().collect();
    assert_eq!(past.len(), 2);
    let running = before.iter().find(|c| c["completed_at"].is_null() && at(c, "starts_at") <= wed).unwrap().clone();
    assert_eq!(running["ends_at"], "2026-12-14T00:00:00.000Z");
    one(&store, &admin, "issues", "w1", "create", json!({"team_id": web, "title": "W1", "cycle_id": id(&running), "state_id": state(&web_states, "In Progress")})).unwrap();

    one(&store, &admin, "teams", &web, "update", json!({"parent_team_id": eng})).unwrap();
    let mine = cycles(&store, &web);
    let theirs = cycles(&store, &eng);
    auth::set_role(&store, &admin, "owner").unwrap();
    let err = one(&store, &admin, "cycles", &id(&running), "update", json!({"archived_at":format_ts(wed)})).unwrap_err();
    assert!(err.contains("parent team"), "{err}");
    for p in &past {
        let now = row(&store, "cycles", &id(p));
        assert_eq!((now["starts_at"].clone(), now["ends_at"].clone()), (p["starts_at"].clone(), p["ends_at"].clone()), "past cycles are untouched");
    }
    let cur = row(&store, "cycles", &id(&running));
    assert_eq!(cur["starts_at"], running["starts_at"], "the running cycle keeps its start");
    assert_eq!(cur["ends_at"], "2026-12-21T00:00:00.000Z", "and ends where the parent's cycle does, the nearest boundary");
    let dates = |cs: &[Value]| -> Vec<(String, String)> {
        cs.iter().filter(|c| c["completed_at"].is_null() && at(c, "starts_at") > wed).map(|c| (c["starts_at"].as_str().unwrap().to_string(), c["ends_at"].as_str().unwrap().to_string())).collect()
    };
    assert_eq!(dates(&mine), dates(&theirs), "upcoming cycles take the parent's dates");
    assert_eq!(dates(&mine)[0], ("2026-12-21T00:00:00.000Z".to_string(), "2027-01-04T00:00:00.000Z".to_string()));
    assert_eq!(mine.last().unwrap()["number"], 5, "WEB keeps its own numbering");

    // The parent reschedules its next cycle: the sub-team's matching cycle moves with it.
    let eng_next = theirs.iter().find(|c| at(c, "starts_at") > wed).map(id).unwrap();
    one(&store, &admin, "cycles", &eng_next, "update", json!({"ends_at": "2027-01-06"})).unwrap();
    assert_eq!(dates(&cycles(&store, &web)), dates(&cycles(&store, &eng)));
    assert_eq!(dates(&cycles(&store, &web))[0].1, "2027-01-06T00:00:00.000Z");
    // The sub-team cannot move its own cycle dates; renaming is still its own.
    let web_next = cycles(&store, &web).iter().find(|c| at(c, "starts_at") > wed).map(id).unwrap();
    let err = one(&store, &admin, "cycles", &web_next, "update", json!({"ends_at": "2027-01-08"})).unwrap_err();
    assert!(err.contains("cycle schedule of Engineering"), "{err}");
    one(&store, &admin, "cycles", &web_next, "update", json!({"name": "Polish"})).unwrap();

    // The parent starts its next cycle now: the sub-team's running cycle closes too and its open
    // work moves into its next cycle, which starts now with the parent's.
    let thu = wed + DAY_MS;
    store.set_now(Some(thu));
    one(&store, &admin, "cycles", &eng_next, "update", json!({"starts_at": format_ts(thu)})).unwrap();
    let cur = row(&store, "cycles", &id(&running));
    assert!(cur["completed_at"].is_string(), "the sub-team's running cycle closes with the parent's");
    assert_eq!(at(&cur, "ends_at"), thu);
    let next = row(&store, "cycles", &web_next);
    assert_eq!(at(&next, "starts_at"), thu, "the sub-team's next cycle starts now");
    assert_eq!(next["ends_at"], row(&store, "cycles", &eng_next)["ends_at"]);
    assert_eq!(row(&store, "issues", "w1")["cycle_id"], web_next.as_str(), "open work rolls over");

    // The parent ends the running cycle today: so does the sub-team; both wait for the next start.
    let fri = thu + DAY_MS;
    store.set_now(Some(fri));
    one(&store, &admin, "cycles", &eng_next, "update", json!({"ends_at": format_ts(fri)})).unwrap();
    assert!(row(&store, "cycles", &web_next)["completed_at"].is_string());
    assert_eq!(at(&row(&store, "cycles", &web_next), "ends_at"), fri);
    assert_eq!(dates(&cycles(&store, &web)), dates(&cycles(&store, &eng)));
    assert!(store.tick().unwrap().is_empty(), "nothing drifts on the next tick");
}

/// A sub-team that planned work into more upcoming cycles than its parent keeps still shares the
/// parent's cycles exactly: its upcoming cycles take the parent's dates one to one, the work in
/// the cycles beyond the parent's moves into the parent-aligned cycle that covers those dates
/// (the last one, when the parent's plan ends first), and no two cycles overlap.
#[test]
fn a_sub_team_with_more_upcoming_cycles_than_its_parent_shares_the_parents_cycles_exactly() {
    let (store, admin, eng, _) = setup(day(2026, 11, 23) + 10 * H);
    let (web, web_states) = seed::create_team(&store, &admin, "WEB", "Web", "#456").unwrap();
    enable(&store, &admin, &web, json!({"upcoming_cycle_count": 6}));
    let wed = day(2026, 12, 9) + 10 * H;
    store.set_now(Some(wed));
    store.tick().unwrap();
    enable(&store, &admin, &eng, json!({"cycle_duration_weeks": 2, "upcoming_cycle_count": 3}));
    let upcoming: Vec<Value> = cycles(&store, &web).into_iter().filter(|c| c["completed_at"].is_null() && at(c, "starts_at") > wed).collect();
    assert_eq!(upcoming.len(), 6);
    let todo = state(&web_states, "Todo");
    for (k, c) in upcoming.iter().enumerate() {
        one(&store, &admin, "issues", &format!("u{k}"), "create", json!({"team_id": web, "title": format!("U{k}"), "cycle_id": id(c), "state_id": todo})).unwrap();
    }

    one(&store, &admin, "teams", &web, "update", json!({"parent_team_id": eng})).unwrap();
    let live = |team: &str| -> Vec<Value> {
        let mut v: Vec<Value> = cycles(&store, team).into_iter().filter(|c| c["completed_at"].is_null()).collect();
        v.sort_by_key(|c| at(c, "starts_at"));
        v
    };
    let span = |c: &Value| (c["starts_at"].as_str().unwrap().to_string(), c["ends_at"].as_str().unwrap().to_string());
    for round in ["after nesting", "after the next tick"] {
        let (mine, theirs) = (live(&web), live(&eng));
        for w in mine.windows(2) {
            assert!(at(&w[0], "ends_at") <= at(&w[1], "starts_at"), "{round}: {:?} overlaps {:?}", span(&w[0]), span(&w[1]));
        }
        let upcoming_of = |cs: &[Value]| -> Vec<(String, String)> { cs.iter().filter(|c| at(c, "starts_at") > wed).map(span).collect() };
        assert_eq!(upcoming_of(&mine), upcoming_of(&theirs), "{round}: every upcoming cycle is one of the parent's, one to one");
        assert_eq!(mine[0]["ends_at"], theirs[0]["ends_at"], "{round}: the running cycle ends with the parent's");
        let up: Vec<&Value> = mine.iter().filter(|c| at(c, "starts_at") > wed).collect();
        let cycle_of = |iid: &str| row(&store, "issues", iid)["cycle_id"].as_str().unwrap().to_string();
        assert_eq!((cycle_of("u0"), cycle_of("u1")), (id(up[0]), id(up[1])), "{round}");
        for iid in ["u2", "u3", "u4", "u5"] {
            assert_eq!(cycle_of(iid), id(up[2]), "{round}: {iid} is in the parent's last planned cycle");
        }
        store.tick().unwrap();
    }
    assert_eq!(row(&store, "teams", &web)["upcoming_cycle_count"], 3);
}

// MARK: CYC-18, CYC-20 snapshots and scope

#[test]
fn daily_progress_is_recorded_in_points_and_frozen_at_close() {
    let (store, admin, team, states) = setup(monday());
    one(&store, &admin, "teams", &team, "update", json!({"estimates_enabled": true, "estimate_blank_as_one": true})).unwrap();
    enable(&store, &admin, &team, json!({}));
    let c1 = id(&cycles(&store, &team)[0]);
    for (iid, est, st) in [("e3", json!(3), "Todo"), ("e5", json!(5), "In Progress"), ("blank", Value::Null, "Todo"), ("dropped", json!(8), "Canceled")] {
        one(&store, &admin, "issues", iid, "create", json!({"team_id": team, "title": iid, "cycle_id": c1, "estimate": est, "state_id": state(&states, st)})).unwrap();
    }
    store.tick().unwrap();
    let s = snapshots(&store, &c1);
    assert_eq!(s.len(), 1);
    assert_eq!((s[0]["day"].as_str(), s[0]["scope"].as_f64(), s[0]["started"].as_f64(), s[0]["completed"].as_f64(), s[0]["unit"].as_str()),
        (Some("2026-12-07"), Some(9.0), Some(5.0), Some(0.0), Some("points")), "3 + 5 + 1 for the unestimated issue; canceled work is out");
    assert!(store.tick().unwrap().is_empty(), "unchanged progress writes nothing");

    store.set_now(Some(monday() + DAY_MS));
    one(&store, &admin, "issues", "e3", "update", json!({"state_id": state(&states, "Done")})).unwrap();
    store.tick().unwrap();
    let s = snapshots(&store, &c1);
    assert_eq!(s.len(), 2, "one row per day");
    assert_eq!((s[1]["day"].as_str(), s[1]["completed"].as_f64()), (Some("2026-12-08"), Some(3.0)));

    // The blank estimate counts as nothing without the team default.
    one(&store, &admin, "teams", &team, "update", json!({"estimate_blank_as_one": false})).unwrap();
    store.tick().unwrap();
    assert_eq!(snapshots(&store, &c1)[1]["scope"], 8.0);

    store.set_now(Some(monday() + 8 * DAY_MS));
    store.tick().unwrap();
    let closed = snapshots(&store, &c1);
    assert_eq!(closed.last().unwrap()["day"], "2026-12-13", "the final row sits on the last day");
    one(&store, &admin, "issues", "e3", "update", json!({"estimate": 8})).unwrap();
    let ops = store.tick().unwrap();
    assert!(ops.iter().all(|o| o.entity != "cycle_snapshots" || !o.id.starts_with(&c1)), "a closed cycle's graph no longer moves");
    assert_eq!(snapshots(&store, &c1), closed);

    // Without estimates, scope counts issues.
    let (other, ostates) = seed::create_team(&store, &admin, "OPS", "Ops", "#000").unwrap();
    enable(&store, &admin, &other, json!({}));
    let o1 = cycles(&store, &other).into_iter().find(|c| c["completed_at"].is_null()).map(|c| id(&c)).unwrap();
    for iid in ["o1", "o2"] {
        one(&store, &admin, "issues", iid, "create", json!({"team_id": other, "title": iid, "cycle_id": o1, "state_id": state(&ostates, "Todo")})).unwrap();
    }
    store.tick().unwrap();
    let s = snapshots(&store, &o1);
    assert_eq!((s.last().unwrap()["scope"].as_f64(), s.last().unwrap()["unit"].as_str()), (Some(2.0), Some("issues")));
    let err = one(&store, &admin, "cycle_snapshots", &id(&s[0]), "update", json!({})).unwrap_err();
    assert!(err.contains("recorded by the server"), "{err}");
}

// MARK: access

#[test]
fn snapshots_of_a_private_team_stay_inside_it() {
    let (store, owner, _, _) = setup(monday());
    auth::set_role(&store, &owner, "owner").unwrap();
    let member = store.create_user("Mia", Some("mia@example.com"), "#1").unwrap();
    auth::set_role(&store, &member, "member").unwrap();
    let outsider = store.create_user("Otto", Some("otto@example.com"), "#2").unwrap();
    auth::set_role(&store, &outsider, "member").unwrap();
    let guest = store.create_user("Gus", Some("gus@example.com"), "#3").unwrap();
    auth::set_role(&store, &guest, "guest").unwrap();
    let (sec, states) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    let (pub_team, _) = seed::create_team(&store, &owner, "PUB", "Public", "#000").unwrap();
    one(&store, &owner, "teams", &sec, "update", json!({"private": true})).unwrap();
    for (t, u) in [(&sec, &member), (&pub_team, &guest)] {
        one(&store, &owner, "team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": t, "user_id": u})).unwrap();
    }
    let since = store.ops_since(0, 1_000_000).unwrap().last().unwrap().seq;
    enable(&store, &owner, &sec, json!({}));
    let c1 = id(&cycles(&store, &sec)[0]);
    one(&store, &owner, "issues", "s1", "create", json!({"team_id": sec, "title": "Secret", "cycle_id": c1, "state_id": state(&states, "Todo")})).unwrap();
    store.tick().unwrap();
    assert!(!snapshots(&store, &c1).is_empty());
    let sees = |user: &str| -> (usize, usize) {
        let boot = store.bootstrap_for(user).unwrap();
        let rows = boot["entities"]["cycle_snapshots"].as_array().unwrap().iter().filter(|s| s["team_id"] == sec.as_str()).count();
        let ops = store.ops_for(since, 100_000, user).unwrap().into_iter().filter(|o| o.entity == "cycle_snapshots").count();
        (rows, ops)
    };
    let (rows, ops) = sees(&member);
    assert!(rows > 0 && ops > 0, "members see their team's progress");
    assert_eq!(sees(&outsider), (0, 0), "a member outside the private team sees none of it");
    assert_eq!(sees(&guest), (0, 0), "nor does a guest of another team");
}

// MARK: upgrade

#[test]
fn databases_from_before_cycle_analytics_upgrade() {
    let path = std::env::temp_dir().join(format!("tangent-cycles-{}.db", uuid::Uuid::new_v4()));
    let path = path.to_str().unwrap().to_string();
    let (team, c1) = {
        let store = Store::open(&path).unwrap();
        store.set_now(Some(monday()));
        let admin = store.create_user("Admin", None, "#000").unwrap();
        let (team, _) = seed::create_team(&store, &admin, "ENG", "Engineering", "#123").unwrap();
        enable(&store, &admin, &team, json!({}));
        let c1 = id(&cycles(&store, &team)[0]);
        one(&store, &admin, "issues", "old", "create", json!({"team_id": team, "title": "Old", "cycle_id": c1})).unwrap();
        // As an older server left it: none of this package's columns or tables.
        store
            .with_conn(|c| {
                c.execute_batch(
                    "DROP TABLE cycle_snapshots; DROP TABLE calendar_feed_tokens;
                     ALTER TABLE issues DROP COLUMN cycle_added_at; ALTER TABLE cycles DROP COLUMN description;
                     ALTER TABLE cycles DROP COLUMN archived_at; ALTER TABLE cycles DROP COLUMN updated_at;
                     ALTER TABLE teams DROP COLUMN cycle_first_start; ALTER TABLE teams DROP COLUMN cycle_auto_add_started;
                     ALTER TABLE teams DROP COLUMN cycle_auto_add_completed; ALTER TABLE teams DROP COLUMN cycle_auto_add_existing;
                     ALTER TABLE teams DROP COLUMN cycle_late_credit;",
                )
            })
            .unwrap();
        (team, c1)
    };
    let store = Store::open(&path).unwrap();
    store.set_now(Some(monday() + H));
    let old = row(&store, "issues", "old");
    assert_eq!(old["cycle_added_at"], row(&store, "cycles", &c1)["starts_at"], "issues already in a cycle count as planned");
    assert!(store.ops_since(0, 1_000_000).unwrap().iter().any(|o| o.entity == "issues" && o.id == "old" && o.data.as_ref().unwrap()["cycle_added_at"].is_string()), "replicas get the backfill");
    assert_eq!(row(&store, "teams", &team)["cycle_late_credit"], false);
    store.tick().unwrap();
    assert_eq!(snapshots(&store, &c1).len(), 1, "progress recording starts after the upgrade");
    drop(store);
    let store = Store::open(&path).unwrap();
    let n = store.ops_since(0, 1_000_000).unwrap().len();
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.ops_since(0, 1_000_000).unwrap().len(), n, "reopening changes nothing");
    drop(store);
    let _ = std::fs::remove_file(&path);
}

// MARK: CYC-16 calendar feed

struct Http {
    router: axum::Router,
}

impl Http {
    async fn get(&self, path: &str, token: Option<&str>) -> (StatusCode, String, String) {
        self.req("GET", path, token).await
    }

    async fn req(&self, method: &str, path: &str, token: Option<&str>) -> (StatusCode, String, String) {
        let mut req = Request::builder().method(method).uri(path);
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let res = self.router.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        let ctype = res.headers().get("content-type").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
        let body = String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned();
        (status, ctype, body)
    }
}

#[tokio::test]
async fn the_cycle_calendar_is_a_private_ics_feed() {
    let (store, owner, _, _) = setup(day(2026, 12, 6) + 23 * H + 30 * 60_000);
    auth::set_role(&store, &owner, "owner").unwrap();
    let member = store.create_user("Mia", Some("mia@example.com"), "#1").unwrap();
    auth::set_role(&store, &member, "member").unwrap();
    let outsider = store.create_user("Otto", Some("otto@example.com"), "#2").unwrap();
    auth::set_role(&store, &outsider, "member").unwrap();
    let guest = store.create_user("Gus", Some("gus@example.com"), "#3").unwrap();
    auth::set_role(&store, &guest, "guest").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret, Inc", "#000").unwrap();
    let (open, _) = seed::create_team(&store, &owner, "OPN", "Open", "#000").unwrap();
    one(&store, &owner, "teams", &sec, "update", json!({"private": true, "timezone": "Europe/Zurich"})).unwrap();
    let membership = uuid::Uuid::new_v4().to_string();
    one(&store, &owner, "team_members", &membership, "create", json!({"team_id": sec, "user_id": member})).unwrap();
    one(&store, &owner, "team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": open, "user_id": guest})).unwrap();
    enable(&store, &owner, &sec, json!({"timezone": "Europe/Zurich"}));
    let c = cycles(&store, &sec);
    one(&store, &owner, "cycles", &id(&c[0]), "update", json!({"name": "Launch; prep", "description": "Ship it, then rest\nand plan"})).unwrap();
    let tokens: std::collections::HashMap<&str, String> =
        [("member", &member), ("outsider", &outsider), ("guest", &guest)].into_iter().map(|(k, u)| (k, store.create_token(u, "native").unwrap())).collect();
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let config = AuthConfig::new(Some("https://tangent.example".into()), "https://tangent.example", mailer);
    let http = Http { router: router_full(store.clone(), Config::new("https://tangent.example"), config) };

    let path = format!("/api/teams/{sec}/calendar");
    let (s, _, _) = http.get(&path, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    for who in ["outsider", "guest"] {
        let (s, _, _) = http.get(&path, Some(&tokens[who])).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{who} cannot get the private team's feed");
    }
    let (s, _, body) = http.get(&path, Some(&tokens["member"])).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let links: Value = serde_json::from_str(&body).unwrap();
    let url = links["url"].as_str().unwrap();
    assert!(url.starts_with("https://tangent.example/api/calendar/cal_") && url.ends_with(".ics"), "{url}");
    assert_eq!(links["webcal"], url.replacen("https://", "webcal://", 1));
    assert!(links["google"].as_str().unwrap().starts_with("https://calendar.google.com/calendar/r?cid=webcal%3A%2F%2Ftangent.example"));
    let (_, _, again) = http.get(&path, Some(&tokens["member"])).await;
    assert_eq!(serde_json::from_str::<Value>(&again).unwrap()["url"], url, "the same URL each time");

    let feed = url.trim_start_matches("https://tangent.example");
    let (s, ctype, ics) = http.get(feed, None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(ctype.starts_with("text/calendar"), "{ctype}");
    assert!(ics.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n") && ics.ends_with("END:VCALENDAR\r\n"));
    assert!(ics.lines().all(|l| l.len() <= 76), "folded at 75 octets");
    assert!(!ics.replace("\r\n", "").contains('\n'), "CRLF line endings only");
    assert_eq!(ics.matches("BEGIN:VEVENT").count(), c.len(), "one event per cycle");
    assert!(ics.contains("X-WR-CALNAME:Secret\\, Inc cycles"));
    assert!(ics.contains(&format!("UID:cycle-{}@tangent", id(&c[0]))));
    // Cycle 1 starts at 2026-12-06T23:00Z, which is Monday Dec 7 in Zurich.
    assert!(ics.contains("DTSTART;VALUE=DATE:20261207\r\nDTEND;VALUE=DATE:20261214"), "{ics}");
    assert!(ics.contains("SUMMARY:SEC Launch\\; prep"));
    assert!(ics.contains("DESCRIPTION:Ship it\\, then rest\\nand plan"));

    // A new secret retires the old URL.
    let (s, _, body) = http.req("POST", &format!("{path}/rotate"), Some(&tokens["member"])).await;
    assert_eq!(s, StatusCode::OK);
    let rotated = serde_json::from_str::<Value>(&body).unwrap()["url"].as_str().unwrap().to_string();
    assert_ne!(rotated, url);
    assert_eq!(http.get(feed, None).await.0, StatusCode::NOT_FOUND);
    let rotated = rotated.trim_start_matches("https://tangent.example").to_string();
    assert_eq!(http.get(&rotated, None).await.0, StatusCode::OK);

    // The feed stops when the person who made it can no longer see the team.
    store.mutate(&owner, None, &[mutation("team_members", &membership, "delete", json!({}))]).unwrap();
    assert_eq!(http.get(&rotated, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(http.get("/api/calendar/cal_nope.ics", None).await.0, StatusCode::NOT_FOUND);
}

/// Each person who can see the team gets their own address. Opening settings first does not
/// make anyone the owner of everybody's feed: when one person loses the team, only their own
/// address stops, and a new address replaces only the caller's.
#[tokio::test]
async fn each_person_has_their_own_calendar_address() {
    let (store, owner, _, _) = setup(monday());
    auth::set_role(&store, &owner, "owner").unwrap();
    let ann = store.create_user("Ann", Some("ann@example.com"), "#1").unwrap();
    let bob = store.create_user("Bob", Some("bob@example.com"), "#2").unwrap();
    for u in [&ann, &bob] {
        auth::set_role(&store, u, "member").unwrap();
    }
    let (team, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    one(&store, &owner, "teams", &team, "update", json!({"private": true})).unwrap();
    let ann_m = uuid::Uuid::new_v4().to_string();
    one(&store, &owner, "team_members", &ann_m, "create", json!({"team_id": team, "user_id": ann})).unwrap();
    one(&store, &owner, "team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": bob})).unwrap();
    enable(&store, &owner, &team, json!({}));
    let (ta, tb) = (store.create_token(&ann, "native").unwrap(), store.create_token(&bob, "native").unwrap());
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let config = AuthConfig::new(Some("https://tangent.example".into()), "https://tangent.example", mailer);
    let http = Http { router: router_full(store.clone(), Config::new("https://tangent.example"), config) };
    let path = format!("/api/teams/{team}/calendar");
    let url = |body: &str| serde_json::from_str::<Value>(body).unwrap()["url"].as_str().unwrap().trim_start_matches("https://tangent.example").to_string();

    // Ann opens settings first, then Bob.
    let ann_feed = url(&http.get(&path, Some(&ta)).await.2);
    let bob_feed = url(&http.get(&path, Some(&tb)).await.2);
    assert_ne!(ann_feed, bob_feed, "each person has their own address");
    assert_eq!(url(&http.get(&path, Some(&ta)).await.2), ann_feed, "and keeps it");

    // Downloading the .ics file: the same feed as an attachment.
    let res = http
        .router
        .clone()
        .oneshot(Request::builder().uri(format!("{bob_feed}?download=1")).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let disposition = res.headers().get("content-disposition").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    assert_eq!(disposition, "attachment; filename=\"SEC-cycles.ics\"");
    let body = String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned();
    assert!(body.starts_with("BEGIN:VCALENDAR"));
    let (_, _, plain) = http.req("GET", &bob_feed, None).await;
    assert!(plain.starts_with("BEGIN:VCALENDAR"), "subscribing gets the plain feed");

    // A new address replaces only Bob's.
    let (s, _, body) = http.req("POST", &format!("{path}/rotate"), Some(&tb)).await;
    assert_eq!(s, StatusCode::OK);
    let bob_new = url(&body);
    assert_ne!(bob_new, bob_feed);
    assert_eq!(http.get(&bob_feed, None).await.0, StatusCode::NOT_FOUND, "Bob's old address stops");
    assert_eq!(http.get(&ann_feed, None).await.0, StatusCode::OK, "Ann's address is untouched");

    // Ann loses the team: her address stops, Bob's keeps working.
    store.mutate(&owner, None, &[mutation("team_members", &ann_m, "delete", json!({}))]).unwrap();
    assert_eq!(http.get(&ann_feed, None).await.0, StatusCode::NOT_FOUND, "Ann can no longer read it");
    assert_eq!(http.get(&bob_new, None).await.0, StatusCode::OK, "Bob's subscribers are unaffected");
    assert_eq!(http.get(&path, Some(&ta)).await.0, StatusCode::NOT_FOUND, "and Ann cannot get a new one");
}

/// Wave-2 databases kept one address per team (`calendar_feeds`). After the upgrade that address
/// keeps working, as its creator's own address.
#[test]
fn calendar_addresses_survive_the_upgrade_to_one_per_person() {
    let path = std::env::temp_dir().join(format!("tangent-calendar-{}.db", uuid::Uuid::new_v4()));
    let path = path.to_str().unwrap().to_string();
    let (team, admin) = {
        let store = Store::open(&path).unwrap();
        store.set_now(Some(monday()));
        let admin = store.create_user("Admin", None, "#000").unwrap();
        let (team, _) = seed::create_team(&store, &admin, "ENG", "Engineering", "#123").unwrap();
        enable(&store, &admin, &team, json!({}));
        store
            .with_conn(|c| {
                c.execute_batch(&format!(
                    "DROP TABLE calendar_feed_tokens;
                     CREATE TABLE calendar_feeds (team_id TEXT PRIMARY KEY REFERENCES teams(id) ON DELETE CASCADE, token TEXT NOT NULL UNIQUE,
                       creator_id TEXT REFERENCES users(id) ON DELETE CASCADE, created_at TEXT NOT NULL);
                     INSERT INTO calendar_feeds VALUES ('{team}', 'cal_old', '{admin}', '2026-12-01T00:00:00.000Z');"
                ))
            })
            .unwrap();
        (team, admin)
    };
    for _ in 0..2 {
        let store = Store::open(&path).unwrap();
        let owner: Option<(String, String)> = store
            .with_conn(|c| c.query_row("SELECT team_id, user_id FROM calendar_feed_tokens WHERE token = 'cal_old'", [], |r| Ok((r.get(0)?, r.get(1)?))))
            .ok();
        assert_eq!(owner, Some((team.clone(), admin.clone())), "the old address is its creator's own");
        let old: i64 = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = 'calendar_feeds'", [], |r| r.get(0))).unwrap();
        assert_eq!(old, 0, "the old table is gone");
        assert!(tangent_server::calendar::feed_body(&store, "cal_old").unwrap().is_some_and(|b| b.starts_with("BEGIN:VCALENDAR")));
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn the_demo_plays_three_weeks_of_cycles_forward() {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    store.set_now(Some(day(2026, 12, 8) + 9 * H));
    seed::demo(&store, &admin).unwrap();
    assert_eq!(store.fixed_now(), Some(day(2026, 12, 8) + 9 * H), "the seed hands the clock back");
    let boot = store.bootstrap().unwrap();
    let e = &boot["entities"];
    let app = e["teams"].as_array().unwrap().iter().find(|t| t["key"] == "APP").unwrap()["id"].clone();
    let cycles: Vec<&Value> = e["cycles"].as_array().unwrap().iter().filter(|c| c["team_id"] == app).collect();
    let done: Vec<&&Value> = cycles.iter().filter(|c| c["completed_at"].is_string()).collect();
    assert!(done.len() >= 2, "finished cycles: {}", done.len());
    let snaps = e["cycle_snapshots"].as_array().unwrap();
    for c in &done {
        let days: Vec<&Value> = snaps.iter().filter(|s| s["cycle_id"] == c["id"]).collect();
        assert!(days.len() >= 5, "a finished cycle has its days recorded");
        assert!(days.iter().all(|s| s["unit"] == "points"));
        let last = days.iter().max_by_key(|s| s["day"].as_str().unwrap().to_string()).unwrap();
        assert!(last["completed"].as_f64().unwrap() > 0.0);
    }
    // Work added after a cycle started is marked as such.
    let added = e["issues"].as_array().unwrap().iter().filter(|i| {
        let (Some(c), Some(at)) = (i["cycle_id"].as_str(), i["cycle_added_at"].as_str()) else { return false };
        let start = cycles.iter().find(|x| x["id"] == c).and_then(|x| x["starts_at"].as_str()).and_then(parse_ts).unwrap_or(i64::MAX);
        parse_ts(at).unwrap() > start
    }).count();
    assert!(added >= 1);
    // The core team keeps cycle 1 current.
    let tng = e["teams"].as_array().unwrap().iter().find(|t| t["key"] == "TNG").unwrap()["id"].clone();
    let now = store.now_ms();
    let c1 = e["cycles"].as_array().unwrap().iter().find(|c| c["team_id"] == tng && c["number"] == 1).unwrap();
    assert!(parse_ts(c1["starts_at"].as_str().unwrap()).unwrap() <= now && now < parse_ts(c1["ends_at"].as_str().unwrap()).unwrap());
}

/// The demo's cycle graph (the app reads `cycle_snapshots`) and the API's history fields
/// (`Cycle.scopeHistory` and friends, an end-of-day replay of the op log) tell the same story:
/// the seed records each day's snapshot after that day's planning and work, as the live ticker
/// does within the day. The first day of every cycle, where they used to differ, is checked
/// first; every other day too.
#[tokio::test]
async fn the_demo_cycle_graph_matches_the_cycle_history_fields() {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    auth::set_role(&store, &admin, "owner").unwrap();
    store.set_now(Some(day(2026, 12, 8) + 9 * H));
    seed::demo(&store, &admin).unwrap();
    let token = store.create_token(&admin, "native").unwrap();
    let boot = store.bootstrap().unwrap();
    let e = &boot["entities"];
    let app = e["teams"].as_array().unwrap().iter().find(|t| t["key"] == "APP").unwrap()["id"].as_str().unwrap().to_string();
    let snaps = e["cycle_snapshots"].as_array().unwrap().clone();
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let config = AuthConfig::new(Some("https://tangent.example".into()), "https://tangent.example", mailer);
    let router = router_full(store.clone(), Config::new("https://tangent.example"), config);
    let q = json!({"query": "query($t: String!) { team(id: $t) { cycles { nodes { id number startsAt scopeHistory completedScopeHistory inProgressScopeHistory } } } }", "variables": {"t": app}});
    let req = Request::builder().method("POST").uri("/graphql").header("authorization", format!("Bearer {token}")).header("content-type", "application/json").body(Body::from(q.to_string())).unwrap();
    let res = router.oneshot(req).await.unwrap();
    let d: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let cycles = d["data"]["team"]["cycles"]["nodes"].as_array().unwrap_or_else(|| panic!("{d}"));
    let mut checked = 0;
    for c in cycles {
        let scope = c["scopeHistory"].as_array().unwrap();
        if scope.is_empty() {
            continue;
        }
        let start = parse_ts(c["startsAt"].as_str().unwrap()).unwrap();
        let mut days: Vec<&Value> = snaps.iter().filter(|s| s["cycle_id"] == c["id"]).collect();
        days.sort_by_key(|s| s["day"].as_str().unwrap().to_string());
        let first = days.first().unwrap_or_else(|| panic!("cycle {} has no snapshots", c["number"]));
        let index = |s: &Value| {
            let ymd: Vec<i64> = s["day"].as_str().unwrap().split('-').map(|p| p.parse().unwrap()).collect();
            ((day(ymd[0], ymd[1], ymd[2]) - (start - start.rem_euclid(DAY_MS))) / DAY_MS) as usize
        };
        assert_eq!(index(first), 0, "the graph starts on the cycle's first day");
        for s in std::iter::once(first).chain(days.iter().skip(1)) {
            let i = index(s);
            let graph = (s["scope"].as_f64().unwrap(), s["completed"].as_f64().unwrap(), s["started"].as_f64().unwrap());
            let api = (scope[i].as_f64().unwrap(), c["completedScopeHistory"][i].as_f64().unwrap(), c["inProgressScopeHistory"][i].as_f64().unwrap());
            assert_eq!(graph, api, "cycle {} day {} ({}): graph (scope, completed, started) vs history fields", c["number"], i, s["day"]);
            checked += 1;
        }
    }
    assert!(checked >= 14, "days compared: {checked}");
}

#[test]
fn the_team_archive_separates_finished_cycles_and_preserves_frozen_work() {
    let (store, admin, team, states) = setup(monday());
    auth::set_role(&store, &admin, "owner").unwrap();
    enable(&store, &admin, &team, json!({"auto_archive_months": 1}));
    let first = &cycles(&store, &team)[0];
    let cycle = id(first);
    let end = at(first, "ends_at");
    one(&store, &admin, "issues", "done", "create", json!({
        "team_id": team, "title":"Shipped", "state_id":state(&states,"Done"), "cycle_id":cycle
    })).unwrap();
    store.set_now(Some(end));
    store.tick().unwrap();
    let frozen = snapshots(&store, &cycle);
    assert!(!frozen.is_empty());
    store.set_now(Some(end + 30 * DAY_MS - 1));
    store.tick().unwrap();
    assert!(row(&store, "cycles", &cycle)["archived_at"].is_null());
    store.set_now(Some(end + 30 * DAY_MS));
    let ops = store.tick().unwrap();
    assert!(ops.iter().any(|op| op.entity == "cycles" && op.id == cycle && op.kind == "upsert"));
    assert!(row(&store, "cycles", &cycle)["archived_at"].is_string());
    assert_eq!(row(&store, "issues", "done")["cycle_id"], cycle);
    assert!(row(&store, "issues", "done")["archived_at"].is_string());
    for data in [json!({"name":"Locked"}), json!({"description":"Locked"}), json!({"archived_at":null,"name":"Bypass"})] {
        assert!(one(&store, &admin, "cycles", &cycle, "update", data).is_err());
    }
    assert!(one(&store, &admin, "cycles", &cycle, "delete", json!({})).is_err());
    one(&store, &admin, "cycles", &cycle, "update", json!({"archived_at":null})).unwrap();
    store.tick().unwrap();
    let restored = row(&store, "cycles", &cycle);
    assert!(restored["archived_at"].is_null());
    assert_eq!(at(&restored, "completed_at"), end);
    assert_eq!(restored["starts_at"], first["starts_at"]);
    assert_eq!(restored["ends_at"], first["ends_at"]);
    store.set_now(Some(end + 31 * DAY_MS));
    one(&store, &admin, "cycles", &cycle, "update", json!({"name":"Launch"})).unwrap();
    store.set_now(Some(end + 60 * DAY_MS));
    store.tick().unwrap();
    assert!(row(&store, "cycles", &cycle)["archived_at"].is_null());
    store.set_now(Some(end + 61 * DAY_MS));
    store.tick().unwrap();
    assert!(row(&store, "cycles", &cycle)["archived_at"].is_string());
    assert_eq!(snapshots(&store, &cycle), frozen);
}

#[test]
fn archived_slots_are_skipped_by_rollover_and_cannot_be_silently_reused() {
    let (store, admin, team, states) = setup(monday());
    auth::set_role(&store, &admin, "owner").unwrap();
    enable(&store, &admin, &team, json!({"auto_archive_months":1}));
    let c = cycles(&store, &team);
    let (first, second, third) = (id(&c[0]), id(&c[1]), id(&c[2]));
    for (i, s) in [("held", "Backlog"), ("moving", "Todo")] {
        one(&store, &admin, "issues", i, "create", json!({"team_id":team,"title":i,"state_id":state(&states,s),"cycle_id":first})).unwrap();
    }
    one(&store, &admin, "cycles", &second, "update", json!({"archived_at":format_ts(monday())})).unwrap();
    let feed = store.with_conn(|conn| tangent_server::calendar::render(conn, &team, &format_ts(monday()))).unwrap();
    assert!(!feed.contains(&format!("UID:cycle-{second}@")));
    assert!(feed.contains(&format!("UID:cycle-{third}@")));
    assert!(!feed.contains("CATEGORIES:Cooldown"));
    assert!(one(&store, &admin, "issues", "moving", "update", json!({"cycle_id":second})).is_err());
    assert!(one(&store, &admin, "cycles", &first, "update", json!({"name":"100"})).is_err());
    store.set_now(Some(at(&c[0], "ends_at")));
    store.tick().unwrap();
    assert_eq!(row(&store, "issues", "moving")["cycle_id"], third);
    assert!(snapshots(&store, &second).is_empty());
    store.set_now(Some(at(&c[0], "ends_at") + 31 * DAY_MS));
    store.tick().unwrap();
    assert!(row(&store, "cycles", &first)["archived_at"].is_null(), "the unarchived backlog issue keeps history visible");
    one(&store, &admin, "cycles", &second, "update", json!({"archived_at":null})).unwrap();
    let restored = row(&store, "cycles", &second);
    assert_eq!(restored["completed_at"], c[1]["ends_at"]);
    assert_eq!(restored["number"], 2);
}
