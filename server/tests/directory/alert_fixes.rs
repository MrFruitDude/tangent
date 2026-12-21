//! Lifecycle fixes to alert intake (wave 3, fix-alerts): each test names the defect it pins.
//! They post to real inbound addresses (generic body and vendor adapters) like the scenarios in
//! `alerts.rs`, and read the issues back from the store.

use crate::alerts::{bytes, comments, links, now_secs, standard_headers, state_type, whsec};
use crate::kit::*;
use base64::Engine;
use serde_json::{Value, json};

fn archive(s: &Server, r: &str) {
    let id = s.issue(r)["id"].as_str().unwrap().to_string();
    s.native(&[m("issues", &id, "update", json!({"archived_at": "2026-12-08T10:00:00.000Z"}))]);
}

/// Defect: the generic body changed meaning. Before alert intake, `status`, `comment` and
/// `attach_to` were ignored; a sender whose JSON happens to carry them (`"status": "new"`) must
/// keep filing on an address that did not turn the lifecycle on.
#[tokio::test]
async fn generic_body_keeps_its_old_meaning_without_alert_lifecycle() {
    let s = Server::start().await;
    let plain = s.inbound(json!({"label": "Old form"})).await;
    assert_eq!(plain.created["alert_lifecycle"], false);
    let r = plain.post(json!({"title": "Contact form: refund", "external_id": "f-1", "status": "new"})).await;
    assert_eq!((r.status, r.body["identifier"].clone()), (201, json!("TNG-1")), "{}", r.body);
    let r = plain.post(json!({"title": "Disk warning", "status": "warning", "comment": "from the old script"})).await;
    assert_eq!(r.status, 201, "{}", r.body);
    // `attach_to` is just another ignored key here: a new issue, nothing on TNG-1.
    let r = plain.post(json!({"title": "Follow-up", "attach_to": "TNG-1", "links": ["https://example.test/x"]})).await;
    assert_eq!((r.status, r.body["identifier"].clone()), (201, json!("TNG-3")), "{}", r.body);
    assert!(comments(&s, "TNG-1").is_empty());
    assert!(links(&s, "TNG-1").is_empty());
    // A redelivery of an `external_id` without the lifecycle is a plain duplicate, whatever its status says.
    let r = plain.post(json!({"title": "Contact form: refund", "external_id": "f-1", "status": "resolved"})).await;
    assert_eq!((r.status, r.body["duplicate"].clone()), (200, json!(true)));
    assert_eq!(state_type(&s, "TNG-1"), "triage");

    // The same body on an address that opted in is read as an alert.
    let alerts = s.inbound(json!({"label": "Alerts", "alert_lifecycle": true})).await;
    assert_eq!(alerts.created["alert_lifecycle"], true);
    assert_eq!(alerts.post(json!({"title": "x", "status": "new"})).await.status, 400);
    let res = s.http.get(format!("{}/api/inbound-tokens", s.base)).bearer_auth(&s.token).send().await.unwrap();
    let listed: Value = body_json(res).await;
    let flags: Vec<Value> = listed["tokens"].as_array().unwrap().iter().map(|t| t["alert_lifecycle"].clone()).collect();
    assert_eq!(flags, vec![json!(false), json!(true)]);
    let res = s.http.post(format!("{}/api/inbound-tokens", s.base)).bearer_auth(&s.token).body(json!({"team": "TNG", "alert_lifecycle": "yes"}).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 400);
}

/// Defect: when several alerts share an issue, any one resolving closed it. Here through a
/// vendor adapter: a groundcover alert is attached to the issue an earlier alert filed, and the
/// issue stays open until both have resolved.
#[tokio::test]
async fn an_issue_closes_only_when_all_its_alerts_resolve() {
    let s = Server::start().await;
    let gc = s.inbound(json!({"label": "groundcover"})).await;
    let alert = |fp: &str, status: &str| json!({"status": status, "fingerprint": fp, "alertname": "High p99 latency", "labels": {"workload": "cart-api"}});
    assert_eq!(gc.adapter("groundcover", "application/json", bytes(&alert("fp-a", "alerting")), &[]).await.status, 201);
    // A second alert (another workload's latency) is attached to TNG-1 through the generic body.
    let generic = s.inbound(json!({"label": "Attach", "alert_lifecycle": true})).await;
    let r = generic.post(json!({"external_id": "lat-b", "attach_to": "TNG-1", "title": "Latency on checkout-api too"})).await;
    assert_eq!(r.body["attached"], true, "{}", r.body);
    let r = generic.post(json!({"external_id": "lat-b", "status": "resolved", "title": "Latency on checkout-api too", "comment": "checkout-api recovered"})).await;
    assert_eq!((r.body["transition"].clone(), r.body["still_open"].clone()), (Value::Null, json!(1)), "{}", r.body);
    assert_eq!(state_type(&s, "TNG-1"), "triage");
    assert!(comments(&s, "TNG-1").iter().all(|c| c != "checkout-api recovered"), "no resolution note while the issue stays open");
    let r = gc.adapter("groundcover", "application/json", bytes(&alert("fp-a", "resolved")), &[]).await;
    assert_eq!(r.body["transition"], "resolved", "{}", r.body);
    assert_eq!(state_type(&s, "TNG-1"), "completed");
    // A single-alert issue still closes on its own resolve (incident.io, Rootly, … unchanged).
    assert_eq!(gc.adapter("groundcover", "application/json", bytes(&alert("fp-c", "alerting")), &[]).await.status, 201);
    assert_eq!(gc.adapter("groundcover", "application/json", bytes(&alert("fp-c", "resolved")), &[]).await.body["transition"], "resolved");
}

/// Defect: every PostHog occurrence of the same error added a new event link (and usually a new
/// replay link) to the one issue. Fifty occurrences, and fifty attached events, keep at most
/// `OCCURRENCE_LINKS_PER_TITLE` (5) of each.
#[tokio::test]
async fn posthog_occurrence_links_are_capped() {
    let s = Server::start().await;
    let secret = whsec("posthog-cap");
    let inbound = s.inbound(json!({"label": "PostHog", "signing_secret": secret})).await;
    let base = fixture_json("alerts/posthog-exception.json");
    for n in 0..50 {
        let mut e = base.clone();
        let uuid = format!("0192f3a1-0000-7000-8000-{n:012}");
        e["event"]["uuid"] = json!(uuid);
        e["event"]["url"] = json!(format!("https://eu.posthog.com/project/4021/events/{uuid}/2026-12-08"));
        e["event"]["properties"]["$session_id"] = json!(format!("0192f39f-0000-7000-8000-{n:012}"));
        e["person"]["url"] = json!(format!("https://eu.posthog.com/project/4021/person/user-{n}"));
        let b = bytes(&e);
        let r = inbound.adapter("posthog", "application/json", b.clone(), &standard_headers(&secret, &format!("m{n}"), now_secs(), &b)).await;
        assert!(r.status == 200 || r.status == 201, "{}", r.body);
    }
    assert_eq!(s.issue_count(), 1);
    let count = |r: &str, title: &str| links(&s, r).iter().filter(|(t, _)| t == title).count();
    for title in ["PostHog event", "Session replay", "PostHog person"] {
        assert_eq!(count("TNG-1", title), 5, "{title}");
    }
    assert_eq!(count("TNG-1", "PostHog error tracking issue"), 1);

    // The attach path: fifty different events attached to one issue.
    let target = s.api_key().create_issue(json!({"teamId": s.team, "title": "Checkout feels broken"})).await;
    let event = fixture_json("alerts/posthog-event.json");
    for n in 0..50 {
        let mut e = event.clone();
        let uuid = format!("0192f3c4-0000-7000-8000-{n:012}");
        e["event"]["uuid"] = json!(uuid);
        e["event"]["url"] = json!(format!("https://eu.posthog.com/project/4021/events/{uuid}/2026-12-08"));
        e["event"]["properties"]["$session_id"] = json!(format!("0192f3c9-0000-7000-8000-{n:012}"));
        e["attach_to"] = target["identifier"].clone();
        let b = bytes(&e);
        let r = inbound.adapter("posthog", "application/json", b.clone(), &standard_headers(&secret, &format!("a{n}"), now_secs(), &b)).await;
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let t = target["identifier"].as_str().unwrap();
    assert_eq!(count(t, "PostHog event"), 5);
    assert_eq!(count(t, "Session replay"), 5);
    assert!(links(&s, t).len() <= 15, "{:?}", links(&s, t));
}

/// Defect: later deliveries, `attach_to` and redeliveries reopened, changed or commented on
/// archived issues. Now an archived issue is left as it is.
#[tokio::test]
async fn archived_issues_are_left_alone() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Alerts", "alert_lifecycle": true})).await;
    assert_eq!(inbound.post(json!({"external_id": "a1", "status": "firing", "title": "Queue backlog", "priority": "high"})).await.status, 201);
    archive(&s, "TNG-1");
    let before = s.issue("TNG-1");

    // Resolve: skipped, nothing changes.
    let r = inbound.post(json!({"external_id": "a1", "status": "resolved", "title": "Queue backlog renamed", "priority": "low", "comment": "Recovered."})).await;
    assert!(r.body["skipped"].as_str().unwrap().contains("archived"), "{}", r.body);
    // Attach: refused.
    let r = inbound.post(json!({"external_id": "x1", "attach_to": "TNG-1", "title": "peek", "links": ["https://example.test/a"]})).await;
    assert_eq!(r.status, 409, "{}", r.body);
    // A redelivery with a note (File lifecycle): a duplicate that adds no comment.
    assert_eq!(inbound.post(json!({"external_id": "f1", "title": "Form-ish"})).await.status, 201);
    archive(&s, "TNG-2");
    let r = inbound.post(json!({"external_id": "f1", "title": "Form-ish", "comment": "one more answer"})).await;
    assert_eq!((r.body["duplicate"].clone(), r.body["archived"].clone(), r.body["commented"].clone()), (json!(true), json!(true), json!(false)), "{}", r.body);
    let after = s.issue("TNG-1");
    for k in ["title", "priority", "state_id", "archived_at", "updated_at"] {
        assert_eq!(before[k], after[k], "{k}");
    }
    assert!(comments(&s, "TNG-1").is_empty() && comments(&s, "TNG-2").is_empty());
    assert!(links(&s, "TNG-1").is_empty());

    // The alert firing again files a new issue, and its later deliveries follow that one.
    let r = inbound.post(json!({"external_id": "a1", "status": "firing", "title": "Queue backlog"})).await;
    assert_eq!((r.status, r.body["identifier"].clone()), (201, json!("TNG-3")), "{}", r.body);
    let r = inbound.post(json!({"external_id": "a1", "status": "resolved", "title": "Queue backlog"})).await;
    assert_eq!((r.body["identifier"].clone(), r.body["transition"].clone()), (json!("TNG-3"), json!("resolved")));
    assert_eq!(s.issue("TNG-1")["state_id"], before["state_id"]);

    // A Better Stack comment on an incident whose issue is archived is not added.
    let bs = s.inbound(json!({"label": "Better Stack"})).await;
    let started = fixture_json("alerts/betterstack-incident.json");
    let r = bs.adapter("betterstack", "application/json", bytes(&started), &[]).await;
    let ident = r.body["identifier"].as_str().unwrap().to_string();
    archive(&s, &ident);
    let mut comment = started.clone();
    comment["comment"] = json!({"id": "c-9", "attributes": {"content": "late note"}});
    bs.adapter("betterstack", "application/json", bytes(&comment), &[]).await;
    assert!(comments(&s, &ident).is_empty());
}

/// Defect: a PostHog address with a secret accepted only Standard Webhooks or
/// X-Hub-Signature-256, which PostHog's destination may not produce. A custom header (or Basic
/// auth) with the secret works now; a wrong or missing one is still 401.
#[tokio::test]
async fn posthog_accepts_a_secret_header() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "PostHog", "signing_secret": "posthog-header-secret"})).await;
    let event = fixture_json("alerts/posthog-event.json");
    let b = bytes(&event);
    assert_eq!(inbound.adapter("posthog", "application/json", b.clone(), &[]).await.status, 401);
    assert_eq!(inbound.adapter("posthog", "application/json", b.clone(), &[("x-tangent-secret", "wrong-secret".into())]).await.status, 401);
    let r = inbound.adapter("posthog", "application/json", b.clone(), &[("x-tangent-secret", "posthog-header-secret".into())]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let mut other = event.clone();
    other["event"]["uuid"] = json!("0192f3c4-0000-7000-8000-0000000000b1");
    let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("posthog:posthog-header-secret"));
    assert_eq!(inbound.adapter("posthog", "application/json", bytes(&other), &[("authorization", basic)]).await.status, 201);
    let bad = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("posthog:nope"));
    other["event"]["uuid"] = json!("0192f3c4-0000-7000-8000-0000000000b2");
    assert_eq!(inbound.adapter("posthog", "application/json", bytes(&other), &[("authorization", bad)]).await.status, 401);
    assert_eq!(s.issue_count(), 2);
}

/// Defect: the private-team assignee rule in the inbound templates (`inbound::issue_data`) had
/// no test of its own, and unlike the vendor owner rule it let a suspended person be assigned.
/// Through the generic body and through an address preset, in a private team: a non-member and
/// a suspended member are ignored, an active member is assigned.
#[tokio::test]
async fn inbound_assignees_follow_the_private_team_rule() {
    let s = Server::start().await;
    tangent_server::auth::set_role(&s.store, &s.admin, "owner").unwrap();
    let (sec, _) = tangent_server::seed::create_team(&s.store, &s.admin, "SEC", "Security", "#000").unwrap();
    s.native(&[m("teams", &sec, "update", json!({"private": true}))]);
    let gus = s.store.create_user("Gus Outsider", Some("gus@example.com"), "#444").unwrap();
    for u in [&s.admin, &s.sam] {
        let _ = s.store.mutate(&s.admin, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": sec, "user_id": u}))]);
    }
    let in_sec = |u: &str| s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM team_members WHERE team_id = ?1 AND user_id = ?2", [&sec, u], |r| r.get::<_, i64>(0)).unwrap());
    assert_eq!((in_sec(&s.admin), in_sec(&s.sam), in_sec(&gus)), (1, 1, 0));
    // Sam is suspended (members.rs: `active = 0`), but still a member of SEC.
    s.store.with_conn(|c| c.execute("UPDATE users SET active = 0 WHERE id = ?1", [&s.sam]).unwrap());

    let inbound = s.inbound(json!({"team": "SEC", "label": "SEC intake"})).await;
    let r = inbound.post(json!({"title": "Outsider", "assignee": "gus@example.com"})).await;
    assert_eq!((r.status, r.body["ignored"]["assignee"].clone()), (201, json!("gus@example.com")), "{}", r.body);
    assert_eq!(s.issue("SEC-1")["assignee_id"], Value::Null);
    let r = inbound.post(json!({"title": "Suspended", "assignee": "SAM@example.com"})).await;
    assert_eq!(r.body["ignored"]["assignee"], "SAM@example.com", "{}", r.body);
    assert_eq!(s.issue("SEC-2")["assignee_id"], Value::Null);
    let r = inbound.post(json!({"title": "Member", "assignee": "ada@example.com"})).await;
    assert_eq!(r.body["ignored"], json!({}));
    assert_eq!(s.issue("SEC-3")["assignee_id"], json!(s.admin));

    // The same rule for an address preset.
    let preset = s.inbound(json!({"team": "SEC", "label": "SEC preset", "template": {"assignee": "sam@example.com"}})).await;
    let r = preset.post(json!({"title": "Preset to a suspended member"})).await;
    assert_eq!(r.body["ignored"]["assignee"], "sam@example.com", "{}", r.body);
    assert_eq!(s.issue("SEC-4")["assignee_id"], Value::Null);
}

/// Defect: a cancel in a team without a canceled state completed the issue but reported
/// `canceled`. The answer now says what happened.
#[tokio::test]
async fn cancel_without_a_canceled_state_says_it_completed() {
    let s = Server::start().await;
    // Every canceled-type state goes, the locked Duplicate one included.
    let gone = s.store.with_conn(|c| c.execute("DELETE FROM workflow_states WHERE team_id = ?1 AND type = 'canceled'", [&s.team]).unwrap());
    assert!(gone >= 1);
    let inbound = s.inbound(json!({"label": "Alerts", "alert_lifecycle": true})).await;
    assert_eq!(inbound.post(json!({"external_id": "c1", "status": "firing", "title": "Noisy check"})).await.status, 201);
    let r = inbound.post(json!({"external_id": "c1", "status": "dismissed", "title": "Noisy check"})).await;
    assert_eq!(r.body["transition"], "resolved", "{}", r.body);
    assert!(r.body["note"].as_str().unwrap().contains("no canceled state"), "{}", r.body);
    assert_eq!(state_type(&s, "TNG-1"), "completed");
}

/// The upgrade path: a database from before these columns keeps its addresses (lifecycle off,
/// so they behave as they did) and its alerts (open while their issue is open).
#[test]
fn upgrade_adds_the_columns_and_tracks_old_alerts() {
    use tangent_server::Store;
    let dir = std::env::temp_dir().join(format!("tangent-alert-upgrade-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tangent.db");
    let path = path.to_str().unwrap();
    let token = "tangent_in_upgrade_test_token";
    {
        let store = Store::open(path).unwrap();
        let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
        let (team, _) = tangent_server::seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
        let done: String = store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'completed'", [&team], |r| r.get(0)).unwrap());
        store
            .mutate(
                &admin,
                None,
                &[
                    m("issues", "open-1", "create", json!({"team_id": team, "title": "Open alert"})),
                    m("issues", "done-1", "create", json!({"team_id": team, "title": "Fixed finding", "state_id": done})),
                ],
            )
            .unwrap();
        store
            .with_conn(|c| {
                c.execute_batch(&format!(
                    "INSERT INTO inbound_tokens (id, token_hash, team_id, label, creator_id, created_at) VALUES ('t1', '{}', '{team}', 'old', '{admin}', '2026-01-01');
                     INSERT INTO inbound_token_settings (token_id, email_alias, template, signing_secret) VALUES ('t1', 'tng-old', '{{}}', NULL);
                     INSERT INTO inbound_sources (team_id, source, external_id, issue_id, created_at) VALUES
                       ('{team}', 'posthog-exception', 'e1', 'open-1', '2026-01-01'),
                       ('{team}', 'aikido', 'k1', 'done-1', '2026-01-01'),
                       ('{team}', 'json', 'j1', 'open-1', '2026-01-01'),
                       ('{team}', 'tally', 'r1', 'open-1', '2026-01-01');
                     ALTER TABLE inbound_sources DROP COLUMN alert_state;
                     ALTER TABLE inbound_token_settings DROP COLUMN alert_lifecycle;
                     ALTER TABLE teams DROP COLUMN triage_owner_ids;
                     ALTER TABLE teams DROP COLUMN triage_schedule;",
                    tangent_server::store::hash_token(token)
                ))
            })
            .unwrap();
    }
    let store = Store::open(path).unwrap();
    let state = |source: &str| -> Option<String> { store.with_conn(|c| c.query_row("SELECT alert_state FROM inbound_sources WHERE source = ?1", [source], |r| r.get(0)).unwrap()) };
    assert_eq!(state("posthog-exception").as_deref(), Some("open"));
    assert_eq!(state("aikido").as_deref(), Some("closed"));
    assert_eq!((state("json"), state("tally")), (None, None), "not known to be alerts");
    let target = tangent_server::inbound::target_by_token(&store, token).unwrap();
    assert!(!target.alert_lifecycle, "an old address keeps the old generic body");
    // Teams come back with nobody on triage duty and no on-call schedule (DIR-172).
    let duty: (String, Option<String>) = store.with_conn(|c| c.query_row("SELECT triage_owner_ids, triage_schedule FROM teams", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap());
    assert_eq!(duty, ("[]".to_string(), None));
    // The tracked alert still resolves its issue after the upgrade.
    let d = tangent_server::inbound::Delivery { source: Some(("posthog-exception".into(), "e1".into())), lifecycle: tangent_server::inbound::Lifecycle::Resolve, ..Default::default() };
    let (_, body) = tangent_server::inbound::file_issue(&store, "http://x", &target, &serde_json::Map::new(), d).unwrap();
    assert_eq!(body["transition"], "resolved", "{body}");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}
