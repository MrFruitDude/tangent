//! DIR-172, the triage-duty half: "Incident management that … handles triage duty". incident.io
//! posts `schedule.shift_change_v1` when its on-call shift changes; Tangent makes the people now
//! on call the team's triage owners, and an unassigned issue that lands in triage goes to them.

use super::alerts::{bytes, now_secs, standard_headers, whsec};
use super::kit::*;
use serde_json::{Value, json};

fn shift(schedule_id: &str, name: &str, emails: &[&str]) -> Value {
    let users: Vec<Value> = emails.iter().enumerate().map(|(i, e)| json!({"email": e, "id": format!("01HUSER{i}"), "name": e, "role": "responder"})).collect();
    json!({
        "event_type": "schedule.shift_change_v1",
        "schedule.shift_change_v1": {
            "schedule": {"id": schedule_id, "name": name, "team_ids": [], "timezone": "Europe/London"},
            "current_users": users,
            "previous_users": []
        }
    })
}

fn owners(s: &Server, team: &str) -> Value {
    s.store.with_conn(|c| {
        let raw: String = c.query_row("SELECT triage_owner_ids FROM teams WHERE id = ?1", [team], |r| r.get(0)).unwrap();
        serde_json::from_str(&raw).unwrap()
    })
}

fn team_row(boot: &Value, team: &str) -> Option<Value> {
    boot["entities"]["teams"].as_array().unwrap().iter().find(|t| t["id"] == team).cloned()
}

#[tokio::test]
async fn dir_172_incidentio_shift_change_sets_triage_duty() {
    let s = Server::start().await;
    tangent_server::auth::set_role(&s.store, &s.admin, "owner").unwrap();
    s.native(&[m("team_members", "tm-sam", "create", json!({"team_id": s.team, "user_id": s.sam}))]);
    let gus = s.store.create_user("Gus Outsider", Some("gus@example.com"), "#444").unwrap();
    let secret = whsec("incident-io-schedule-secret");
    let inbound = s.inbound(json!({"label": "incident.io", "signing_secret": secret})).await;
    let send = |v: Value, id: &'static str| {
        let b = bytes(&v);
        let h = standard_headers(&secret, id, now_secs(), &b);
        let inbound = &inbound;
        async move { inbound.adapter("incidentio", "application/json", b, &h).await }
    };

    // Unsigned: refused like every other incident.io event.
    assert_eq!(inbound.adapter("incidentio", "application/json", bytes(&shift("01SCHED", "Platform primary", &["sam@example.com"])), &[]).await.status, 401);

    // No schedule chosen for the team yet: nothing changes, and the answer says where to set it.
    let r = send(shift("01SCHED", "Platform primary", &["sam@example.com"]), "msg_1").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body["skipped"].as_str().unwrap().contains("no on-call schedule"), "{}", r.body);
    assert_eq!(owners(&s, &s.team), json!([]));

    // The team follows "Platform primary" (by name; the schedule id works too).
    s.native(&[m("teams", &s.team, "update", json!({"triage_schedule": "  Platform primary "}))]);
    assert_eq!(s.store.with_conn(|c| c.query_row("SELECT triage_schedule FROM teams WHERE id = ?1", [&s.team], |r| r.get::<_, String>(0)).unwrap()), "Platform primary");

    // Another schedule's shift is not this team's business.
    let r = send(shift("01OTHER", "Payments secondary", &["sam@example.com"]), "msg_2").await;
    assert!(r.body["skipped"].as_str().unwrap().contains("not this team's"), "{}", r.body);
    assert_eq!(owners(&s, &s.team), json!([]));

    // The shift changes to Sam and Gus: Sam takes the duty, Gus is not in the team and is left out.
    let r = send(shift("01SCHED", "platform PRIMARY", &["SAM@example.com", "gus@example.com"]), "msg_3").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["changed"], true);
    assert_eq!(r.body["triage_owners"], json!(["SAM@example.com"]));
    assert_eq!(r.body["ignored"]["not_in_team"], json!(["gus@example.com"]));
    assert_eq!(owners(&s, &s.team), json!([s.sam]));
    // The change is recorded as the Inbound user's, like everything else intake does.
    let by: String = s.store.with_conn(|c| c.query_row("SELECT actor_id FROM ops WHERE entity = 'teams' AND entity_id = ?1 ORDER BY seq DESC LIMIT 1", [&s.team], |r| r.get(0)).unwrap());
    assert_eq!(by, tangent_server::inbound::INBOUND_USER_ID);
    let _ = gus;

    // The same shift again changes nothing; matching by schedule id works.
    let r = send(shift("01SCHED", "Renamed schedule", &["sam@example.com"]), "msg_4").await;
    assert_eq!(r.body["skipped"].as_str().map(|_| ()), Some(()), "name and id both differ: {}", r.body);
    s.native(&[m("teams", &s.team, "update", json!({"triage_schedule": "01SCHED"}))]);
    let r = send(shift("01SCHED", "Renamed schedule", &["sam@example.com"]), "msg_5").await;
    assert_eq!(r.body["changed"], false, "{}", r.body);

    // A new issue filed straight into triage, unassigned, goes to whoever is on duty.
    let triage = s.state("triage");
    s.native(&[m("issues", "i-new", "create", json!({"team_id": s.team, "title": "Customer report", "state_id": triage}))]);
    assert_eq!(s.issue("i-new")["assignee_id"], json!(s.sam));
    // Sam is notified like any assignee (inbox kind `assigned`).
    let notified = |issue: &str| s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM notifications WHERE user_id = ?1 AND issue_id = ?2 AND kind = 'assigned'", [&s.sam, issue], |r| r.get::<_, i64>(0)).unwrap());
    assert_eq!(notified("i-new"), 1);
    // So does an issue moved into triage.
    let backlog = s.state("backlog");
    s.native(&[m("issues", "i-moved", "create", json!({"team_id": s.team, "title": "Needs another look", "state_id": backlog}))]);
    assert_eq!(s.issue("i-moved")["assignee_id"], Value::Null);
    s.native(&[m("issues", "i-moved", "update", json!({"state_id": triage}))]);
    assert_eq!(s.issue("i-moved")["assignee_id"], json!(s.sam));
    assert_eq!(notified("i-moved"), 1);
    // An issue someone already owns keeps its assignee.
    s.native(&[m("issues", "i-owned", "create", json!({"team_id": s.team, "title": "Mine", "state_id": triage, "assignee_id": s.admin}))]);
    assert_eq!(s.issue("i-owned")["assignee_id"], json!(s.admin));
    // Leaving the assignee empty on purpose inside triage is respected (no re-assignment while it stays there).
    s.native(&[m("issues", "i-new", "update", json!({"assignee_id": null}))]);
    assert_eq!(s.issue("i-new")["assignee_id"], Value::Null);

    // A suspended owner is skipped: nobody is assigned rather than someone who cannot act.
    s.store.with_conn(|c| c.execute("UPDATE users SET active = 0 WHERE id = ?1", [&s.sam]).unwrap());
    s.native(&[m("issues", "i-late", "create", json!({"team_id": s.team, "title": "Late report", "state_id": triage}))]);
    assert_eq!(s.issue("i-late")["assignee_id"], Value::Null);
}

/// Triage owners are checked on every write, from the apps or the API alike.
#[tokio::test]
async fn triage_duty_takes_only_active_team_members() {
    let s = Server::start().await;
    let set = |ids: Value| s.store.mutate(&s.admin, None, &[m("teams", &s.team, "update", json!({"triage_owner_ids": ids}))]);
    let err = set(json!([s.sam])).unwrap_err();
    assert!(err.message.contains("only active members"), "{}", err.message);
    assert!(set(json!("nope")).is_err());
    assert!(set(json!([s.admin, s.admin])).is_ok());
    assert_eq!(owners(&s, &s.team), json!([s.admin]), "duplicates collapse");
    assert!(set(Value::Null).is_ok());
    assert_eq!(owners(&s, &s.team), json!([]));
    // Someone on duty who then leaves the team is dropped quietly when the list is next edited,
    // so the apps (which send the whole list) can still change it; a new outsider is refused.
    assert!(set(json!([s.admin])).is_ok());
    s.store.with_conn(|c| c.execute("DELETE FROM team_members WHERE team_id = ?1 AND user_id = ?2", [&s.team, &s.admin]).unwrap());
    assert!(set(json!([s.admin])).is_ok(), "a departed owner already on duty does not block the edit");
    assert_eq!(owners(&s, &s.team), json!([]));
    assert!(set(json!([s.admin])).is_err(), "once off the list, they cannot be added back while outside the team");
    let long = "x".repeat(201);
    assert!(s.store.mutate(&s.admin, None, &[m("teams", &s.team, "update", json!({"triage_schedule": long}))]).is_err());
}

/// Who is on a private team's duty is as private as the team: an outsider and a guest do not
/// get the team row (and so its owners and schedule) in their bootstrap; a member does.
#[tokio::test]
async fn triage_duty_follows_team_visibility() {
    let s = Server::start().await;
    tangent_server::auth::set_role(&s.store, &s.admin, "owner").unwrap();
    let (sec, _) = tangent_server::seed::create_team(&s.store, &s.admin, "SEC", "Security", "#000").unwrap();
    s.native(&[
        m("teams", &sec, "update", json!({"private": true})),
        m("teams", &sec, "update", json!({"triage_owner_ids": [s.admin], "triage_schedule": "Security on-call"})),
    ]);
    let gus = s.store.create_user("Gus Guest", Some("gus@example.com"), "#444").unwrap();
    tangent_server::auth::set_role(&s.store, &gus, "guest").unwrap();
    s.native(&[m("team_members", "tm-gus", "create", json!({"team_id": s.team, "user_id": gus}))]);

    let ada = s.store.bootstrap_for(&s.admin).unwrap();
    let row = team_row(&ada, &sec).expect("a member sees the team");
    assert_eq!(row["triage_owner_ids"], json!([s.admin]));
    assert_eq!(row["triage_schedule"], "Security on-call");
    assert!(team_row(&s.store.bootstrap_for(&s.sam).unwrap(), &sec).is_none(), "an outsider does not");
    let guest = s.store.bootstrap_for(&gus).unwrap();
    assert!(team_row(&guest, &sec).is_none(), "a guest does not");
    assert!(team_row(&guest, &s.team).is_some(), "the guest still sees the team they were added to");

    // A shift change reaches the private team too (the Inbound user may update its row).
    let secret = whsec("sec-schedule-secret");
    let inbound = s.inbound(json!({"team": "SEC", "label": "SEC on-call", "signing_secret": secret})).await;
    s.native(&[m("team_members", "tm-sam-sec", "create", json!({"team_id": sec, "user_id": s.sam}))]);
    let b = bytes(&shift("01SEC", "Security on-call", &["sam@example.com"]));
    let r = inbound.adapter("incidentio", "application/json", b.clone(), &standard_headers(&secret, "msg_sec", now_secs(), &b)).await;
    assert_eq!((r.status, r.body["changed"].clone()), (200, json!(true)), "{}", r.body);
    assert_eq!(owners(&s, &sec), json!([s.sam]));
}
