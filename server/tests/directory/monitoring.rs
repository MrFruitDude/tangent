//! Two-way monitoring connectors (connector mode): Honeybadger, Spike, Flare, Rollbar, Laravel
//! Nightwatch, Datadog and Highlight. Each scenario connects the vendor's API (a local mock,
//! `monitoring_kit.rs`), posts the vendor's own webhook payload (fixtures in
//! `tests/fixtures/monitoring/`), signed or authenticated the way the vendor does it, to an
//! inbound address, then checks the issue, its link back to the vendor record, how later
//! deliveries move the issue, and the exact calls the write-back (`monitoring/writeback.rs`)
//! makes to the vendor when the issue changes in Tangent.

use crate::kit::*;
use crate::monitoring_kit::{self as mk, comment, connect, move_to, records, state_type, write_back};
use serde_json::{Value, json};

fn bytes(v: &Value) -> Vec<u8> {
    v.to_string().into_bytes()
}

fn secret_header(secret: &str) -> Vec<(&'static str, String)> {
    vec![("x-tangent-secret", secret.to_string())]
}

/// DIR-174 Honeybadger: errors become issues, and the issue and the fault stay in sync both
/// ways: resolve, reopen and ignore, and comments.
#[tokio::test]
async fn dir_174_honeybadger_files_faults_and_syncs_status_and_comments() {
    let s = Server::start().await;
    let mock = mk::start().await;
    tangent_server::monitoring::writeback::start(&s.store);

    // A refused key: the status only, never what Honeybadger wrote back.
    let (status, body) = connect(&s, "honeybadger", json!({"api_token": "wrong", "api_url": format!("{}/hb", mock.base)})).await;
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("HTTP 401") && !body.to_string().contains("VENDOR-SECRET"), "{body}");
    let (status, body) = connect(&s, "honeybadger", json!({"api_token": "hb-key", "api_url": format!("{}/hb", mock.base)})).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["connection"]["account"], "Billing API");
    assert!(!body.to_string().contains("hb-key"), "credentials never leave the server: {body}");

    let inbound = s.inbound(json!({"label": "Honeybadger", "signing_secret": "hb-project-token"})).await;
    let occurred = mk_fixture("honeybadger-occurred.json");
    let token = vec![("honeybadger-token", "hb-project-token".to_string())];
    assert_eq!(inbound.adapter("honeybadger", "application/json", bytes(&occurred), &[]).await.status, 401);
    assert_eq!(inbound.adapter("honeybadger", "application/json", bytes(&occurred), &[("honeybadger-token", "nope".into())]).await.status, 401);
    let r = inbound.adapter("honeybadger", "application/json", bytes(&occurred), &token).await;
    assert_eq!((r.status, r.body["identifier"].as_str()), (201, Some("TNG-1")), "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "NoMethodError: undefined method `total' for nil:NilClass");
    let d = issue["description"].as_str().unwrap();
    assert!(d.contains("**Environment:** production") && d.contains("**Location:** invoices#show") && d.contains("https://billing.example.com/invoices/42"), "{d}");
    assert_eq!(records(&s, "TNG-1"), vec![("honeybadger".into(), "1001/2002".into(), "https://app.honeybadger.io/projects/1001/faults/2002".into())]);
    // A repeat delivery files nothing new.
    let again = inbound.adapter("honeybadger", "application/json", bytes(&occurred), &token).await;
    assert_eq!((again.status, again.body["duplicate"].as_bool()), (200, Some(true)));
    assert_eq!(s.issue_count(), 1);

    // Completed in Tangent: the fault is resolved.
    move_to(&s, "TNG-1", "completed");
    assert_eq!(write_back(&s).await, 1);
    let put = mock.find("PUT", "/hb/v2/projects/1001/faults/2002").expect("resolve call");
    assert_eq!(put.body, json!({"fault": {"resolved": true}}));

    // It happens again in Honeybadger: the issue reopens, and that is not sent back.
    mock.clear();
    let mut unresolved = occurred.clone();
    unresolved["event"] = json!("unresolved");
    let r = inbound.adapter("honeybadger", "application/json", bytes(&unresolved), &token).await;
    assert_eq!(r.body["transition"], "reopened", "{}", r.body);
    assert_ne!(state_type(&s, "TNG-1"), "completed");
    write_back(&s).await;
    assert!(mock.writes().is_empty(), "{:?}", mock.writes());

    // Comments both ways; neither side's copy comes back.
    comment(&s, "TNG-1", "Added a nil guard in InvoicePresenter.");
    write_back(&s).await;
    let c = mock.find("POST", "/hb/v2/projects/1001/faults/2002/comments").expect("comment call");
    let text = c.body["comment"]["body"].as_str().unwrap();
    assert!(text.starts_with("From Tangent issue TNG-1, comment by Ada Admin:") && text.contains("Added a nil guard"), "{text}");
    let r = inbound.adapter("honeybadger", "application/json", bytes(&mk_fixture("honeybadger-commented.json")), &token).await;
    assert_eq!(r.body["commented"], true, "{}", r.body);
    assert!(crate::alerts::comments(&s, "TNG-1").iter().any(|c| c == "**Ana Ops** commented in Honeybadger:\n\nOnly happens for invoices without line items."));
    let mut echo = mk_fixture("honeybadger-commented.json");
    echo["comment"] = json!({"id": 9002, "body": text});
    let r = inbound.adapter("honeybadger", "application/json", bytes(&echo), &token).await;
    assert!(r.body["skipped"].is_string(), "{}", r.body);
    mock.clear();
    write_back(&s).await;
    assert!(mock.writes().is_empty(), "the imported comment is not sent back: {:?}", mock.writes());

    // Canceled: the fault is ignored. With status sync off, nothing is sent.
    move_to(&s, "TNG-1", "canceled");
    write_back(&s).await;
    assert_eq!(mock.find("PUT", "/hb/v2/projects/1001/faults/2002").unwrap().body, json!({"fault": {"ignored": true}}));
    let res = s.http.put(format!("{}/api/monitoring/honeybadger/settings", s.base)).bearer_auth(&s.token).body(json!({"sync_status": false}).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 200);
    mock.clear();
    move_to(&s, "TNG-1", "unstarted");
    write_back(&s).await;
    assert!(mock.writes().is_empty(), "{:?}", mock.writes());
    let audit: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type IN ('integration.monitoring_connected', 'integration.monitoring_settings_changed')", [], |r| r.get(0)).unwrap());
    assert_eq!(audit, 2);
}

fn mk_fixture(name: &str) -> Value {
    fixture_json(&format!("monitoring/{name}"))
}

/// DIR-196 Spike: incidents become issues; status goes both ways (acknowledged, resolved), and
/// Spike's notes come in as comments.
#[tokio::test]
async fn dir_196_spike_syncs_incidents_status_and_notes() {
    let s = Server::start().await;
    let mock = mk::start().await;
    tangent_server::monitoring::writeback::start(&s.store);
    let (status, body) = connect(&s, "spike", json!({"api_key": "sp-key", "api_url": format!("{}/spike", mock.base)})).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["connection"]["account"], "Ops");

    let inbound = s.inbound(json!({"label": "Spike", "signing_secret": "spike-shared"})).await;
    let triggered = mk_fixture("spike-triggered.json");
    assert_eq!(inbound.adapter("spike", "application/json", bytes(&triggered), &[]).await.status, 401);
    let r = inbound.adapter("spike", "application/json", bytes(&triggered), &secret_header("spike-shared")).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!((issue["title"].as_str(), issue["priority"].as_i64()), (Some("Checkout CPU at 98% on prod-web-3"), Some(1)));
    assert_eq!(records(&s, "TNG-1")[0].1, "ops-116");

    // Acknowledged in Spike: noted on the issue.
    let ack = json!({"event": "incident.acknowledged", "incident": {"counterId": "ops-116", "status": "ACK"}, "acknowledged_by": {"name": "Ravi"}});
    inbound.adapter("spike", "application/json", bytes(&ack), &secret_header("spike-shared")).await;
    assert!(crate::alerts::comments(&s, "TNG-1").contains(&"Acknowledged in Spike by Ravi.".to_string()));
    assert_eq!(state_type(&s, "TNG-1"), "started");
    move_to(&s, "TNG-1", "unstarted");
    assert_eq!(write_back(&s).await, 0);
    // A note in Spike comes in as a comment.
    let note = json!({"event": "incident.note_added", "incident": {"counterId": "ops-116"}, "note": {"_id": "n1", "message": "Rolled back deploy 4411.", "user": {"name": "Ravi"}}});
    inbound.adapter("spike", "application/json", bytes(&note), &secret_header("spike-shared")).await;
    assert!(crate::alerts::comments(&s, "TNG-1").contains(&"**Ravi** commented in Spike:\n\nRolled back deploy 4411.".to_string()));

    // Started in Tangent: acknowledged in Spike. Completed: resolved.
    move_to(&s, "TNG-1", "started");
    write_back(&s).await;
    assert_eq!(mock.find("POST", "/spike/incidents/acknowledge").expect("ack").body, json!({"ids": ["ops-116"]}));
    move_to(&s, "TNG-1", "completed");
    write_back(&s).await;
    assert_eq!(mock.find("POST", "/spike/incidents/resolve").expect("resolve").body, json!({"ids": ["ops-116"]}));

    // Retriggered in Spike: reopened; resolved there again: completed, without echo.
    mock.clear();
    let r = inbound.adapter("spike", "application/json", bytes(&triggered), &secret_header("spike-shared")).await;
    assert_eq!(r.body["transition"], "reopened", "{}", r.body);
    let resolved = json!({"event": "incident.resolved", "incident": {"counterId": "ops-116", "status": "RES", "message": "Checkout CPU at 98% on prod-web-3"}});
    let r = inbound.adapter("spike", "application/json", bytes(&resolved), &secret_header("spike-shared")).await;
    assert_eq!(r.body["transition"], "resolved", "{}", r.body);
    write_back(&s).await;
    assert!(mock.writes().is_empty(), "{:?}", mock.writes());
}

#[tokio::test]
async fn dir_196_spike_import_scopes_incidents_and_deduplicates_notes() {
    let s = Server::start().await;
    let mock = mk::start().await;
    tangent_server::monitoring::writeback::start(&s.store);
    let url = format!("{}/spike", mock.base);
    assert_eq!(connect(&s, "spike", json!({"api_key":"sp-key","team_id":"unknown","api_url":url})).await.0, 400);
    let (code, body) = connect(&s, "spike", json!({"api_key":"sp-key","api_url":url})).await;
    assert_eq!(code, 201, "{body}");
    assert_eq!(body["settings"]["sync_comments"], false);
    let request = |id: &str| s.http.post(format!("{}/api/monitoring/spike/sync", s.base)).body(json!({"team_id":"TNG","counter_id":id}).to_string());
    assert_eq!(request("ops-116").send().await.unwrap().status(), 401);
    for id in ["other-116", "ops-../1", "ops-116/notes"] {
        assert_eq!(request(id).bearer_auth(&s.token).send().await.unwrap().status(), 400);
    }
    for _ in 0..2 {
        let r = body_json(request("ops-116").bearer_auth(&s.token).send().await.unwrap()).await;
        assert_eq!(r["synced_issue"], "TNG-1", "{r}");
    }
    assert_eq!(s.issue_count(), 1);
    assert_eq!(state_type(&s, "TNG-1"), "started");
    assert_eq!(crate::alerts::comments(&s, "TNG-1"), vec!["**Ravi** commented in Spike:\n\nInvestigating **CPU**."]);
    // Moving back to Todo leaves the incident acknowledged. Its old ACK must not override Todo.
    move_to(&s, "TNG-1", "unstarted");
    assert_eq!(write_back(&s).await, 0);
    assert_eq!(request("ops-116").bearer_auth(&s.token).send().await.unwrap().status(), 200);
    assert_eq!(state_type(&s, "TNG-1"), "unstarted");
    comment(&s, "TNG-1", "private until enabled");
    assert_eq!(write_back(&s).await, 0);
    let res = s.http.put(format!("{}/api/monitoring/spike/settings", s.base)).bearer_auth(&s.token).body(json!({"sync_comments":true}).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 200);
    comment(&s, "TNG-1", "Checked the CPU graph.");
    assert_eq!(write_back(&s).await, 1);
    let sent = mock.find("POST", "/spike/incidents/ops-116/notes").unwrap();
    let text = sent.body["content"].as_str().unwrap();
    assert!(text.contains("Checked the CPU graph.") && text.contains("/issue/TNG-1#comment-"));
    assert_eq!(write_back(&s).await, 0);
    move_to(&s, "TNG-1", "completed");
    assert_eq!(write_back(&s).await, 1);
    move_to(&s, "TNG-1", "started");
    assert_eq!(write_back(&s).await, 0);
    // A new connection cannot inherit an old incident's comment stream.
    mock.clear();
    assert_eq!(connect(&s, "spike", json!({"api_key":"sp-key","api_url":url})).await.0, 201);
    let res = s.http.put(format!("{}/api/monitoring/spike/settings", s.base)).bearer_auth(&s.token).body(json!({"sync_comments":true}).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 200);
    comment(&s, "TNG-1", "Old account only.");
    assert_eq!(write_back(&s).await, 0);
    assert!(mock.writes().is_empty());
}

/// DIR-202 Flare: Laravel/PHP errors become issues and both stay in sync: resolve, reopen,
/// snooze, and notes.
#[tokio::test]
async fn dir_202_flare_links_errors_and_keeps_both_in_sync() {
    let s = Server::start().await;
    let mock = mk::start().await;
    tangent_server::monitoring::writeback::start(&s.store);
    let (status, body) = connect(&s, "flare", json!({"api_token": "fl-key", "api_url": format!("{}/flare", mock.base)})).await;
    assert_eq!(status, 201, "{body}");

    let inbound = s.inbound(json!({"label": "Flare", "signing_secret": "flare-webhook-secret"})).await;
    let new_error = bytes(&mk_fixture("flare-new-error.json"));
    let sig = |b: &[u8]| vec![("signature", hmac("flare-webhook-secret", b).0)];
    assert_eq!(inbound.adapter("flare", "application/json", new_error.clone(), &[("signature", "00".into())]).await.status, 401);
    let r = inbound.adapter("flare", "application/json", new_error.clone(), &sig(&new_error)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(s.issue("TNG-1")["title"], "Illuminate\\Database\\QueryException: SQLSTATE[23000]: Integrity constraint violation");
    assert_eq!(records(&s, "TNG-1"), vec![("flare".into(), "4242".into(), "https://flareapp.io/projects/77/errors/4242".into())]);

    move_to(&s, "TNG-1", "completed");
    write_back(&s).await;
    assert!(mock.find("POST", "/flare/api/errors/4242/resolve").is_some(), "{:?}", mock.writes());
    move_to(&s, "TNG-1", "unstarted");
    write_back(&s).await;
    assert!(mock.find("POST", "/flare/api/errors/4242/open").is_some(), "{:?}", mock.writes());
    comment(&s, "TNG-1", "Unique index added.");
    write_back(&s).await;
    let note = mock.find("POST", "/flare/api/errors/4242/notes").expect("note");
    assert!(note.body["note"].as_str().unwrap().contains("Unique index added."));
    move_to(&s, "TNG-1", "canceled");
    write_back(&s).await;
    assert_eq!(mock.find("POST", "/flare/api/errors/4242/snooze").unwrap().body, json!({"snooze_type": "snooze_forever"}));

    // From Flare: a note, a reopen and a resolve.
    let note = bytes(&mk_fixture("flare-note.json"));
    inbound.adapter("flare", "application/json", note.clone(), &sig(&note)).await;
    assert!(crate::alerts::comments(&s, "TNG-1").contains(&"**lee@example.com** commented in Flare:\n\nFixed by the migration in #812.".to_string()));
    let reopened = bytes(&json!({"type": "ErrorUnresolvedNotification", "error": {"id": 4242, "exception_class": "Illuminate\\Database\\QueryException"}}));
    assert_eq!(inbound.adapter("flare", "application/json", reopened.clone(), &sig(&reopened)).await.body["transition"], "reopened");
    let resolved = bytes(&json!({"type": "ErrorResolvedNotification", "error": {"id": 4242, "exception_class": "Illuminate\\Database\\QueryException"}}));
    assert_eq!(inbound.adapter("flare", "application/json", resolved.clone(), &sig(&resolved)).await.body["transition"], "resolved");
    assert_eq!(state_type(&s, "TNG-1"), "completed");
}

/// DIR-203 Rollbar: file an issue from an item, attach an item to an issue that already links
/// it, and keep both in sync (resolved, active, muted).
#[tokio::test]
async fn dir_203_rollbar_files_attaches_and_syncs_items() {
    let s = Server::start().await;
    let mock = mk::start().await;
    tangent_server::monitoring::writeback::start(&s.store);
    let (status, body) = connect(&s, "rollbar", json!({"access_token": "rb-key", "api_url": format!("{}/rb", mock.base)})).await;
    assert_eq!(status, 201, "{body}");
    let inbound = s.inbound(json!({"label": "Rollbar", "signing_secret": "rb-shared"})).await;

    let new_item = mk_fixture("rollbar-new-item.json");
    assert_eq!(inbound.adapter("rollbar", "application/json", bytes(&new_item), &[]).await.status, 401);
    let r = inbound.adapter("rollbar", "application/json", bytes(&new_item), &secret_header("rb-shared")).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!((s.issue("TNG-1")["priority"].as_i64(), records(&s, "TNG-1")[0].1.as_str()), (Some(2), "272716944"));

    // Attach: TNG-2 already links Rollbar item 5 (pasted). Its deliveries move TNG-2.
    s.native(&[m("issues", "i2", "create", json!({"team_id": s.team, "title": "Checkout sometimes blank"}))]);
    s.native(&[m("attachments", "a2", "create", json!({"issue_id": "i2", "kind": "link", "title": "Rollbar", "url": "https://rollbar.com/acme/web/items/5/"}))]);
    let mut item5 = new_item.clone();
    item5["data"]["url"] = json!("https://rollbar.com/acme/web/items/5/");
    item5["data"]["item"]["id"] = json!(999);
    item5["data"]["item"]["counter"] = json!(5);
    let r = inbound.adapter("rollbar", "application/json", bytes(&item5), &secret_header("rb-shared")).await;
    assert_eq!((r.body["identifier"].as_str(), r.body["attached"].as_bool()), (Some("TNG-2"), Some(true)), "{}", r.body);
    assert_eq!(s.issue_count(), 2);
    assert_eq!(records(&s, "TNG-2"), vec![("rollbar".into(), "999".into(), "https://rollbar.com/acme/web/items/5/".into())], "the pasted link became the item's link");
    let mut resolved5 = item5.clone();
    resolved5["event_name"] = json!("resolved_item");
    assert_eq!(inbound.adapter("rollbar", "application/json", bytes(&resolved5), &secret_header("rb-shared")).await.body["transition"], "resolved");

    // Tangent to Rollbar.
    move_to(&s, "TNG-1", "completed");
    move_to(&s, "TNG-2", "unstarted");
    write_back(&s).await;
    let writes = mock.writes();
    assert!(writes.contains(&r#"PATCH /rb/api/1/item/272716944 {"status":"resolved"}"#.to_string()), "{writes:?}");
    assert!(writes.contains(&r#"PATCH /rb/api/1/item/999 {"status":"active"}"#.to_string()), "{writes:?}");
    move_to(&s, "TNG-1", "canceled");
    write_back(&s).await;
    assert!(mock.writes().contains(&r#"PATCH /rb/api/1/item/272716944 {"status":"muted"}"#.to_string()));
}

/// DIR-216 Laravel Nightwatch: Nightwatch issues file Tangent issues, or follow the issue that
/// already links them, and their state follows Nightwatch (resolved, ignored, reopened).
#[tokio::test]
async fn dir_216_nightwatch_files_or_links_issues() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Nightwatch", "signing_secret": "nw-secret"})).await;
    let opened = bytes(&mk_fixture("nightwatch-opened.json"));
    let sig = |b: &[u8]| vec![("nightwatch-signature", hmac("nw-secret", b).0)];
    assert_eq!(inbound.adapter("nightwatch", "application/json", opened.clone(), &[]).await.status, 401);
    let r = inbound.adapter("nightwatch", "application/json", opened.clone(), &sig(&opened)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(s.issue("TNG-1")["title"], "Slow query on /reports (2.4s)");
    assert_eq!(records(&s, "TNG-1")[0], ("nightwatch".into(), "01JNW0000000000000000000AB".into(), "https://nightwatch.laravel.com/acme/apps/reports/issues/123".into()));
    for (event, ty) in [("issue.resolved", "completed"), ("issue.reopened", "unstarted"), ("issue.ignored", "canceled")] {
        let mut v = mk_fixture("nightwatch-opened.json");
        v["event"] = json!(event);
        let b = bytes(&v);
        inbound.adapter("nightwatch", "application/json", b.clone(), &sig(&b)).await;
        let got = state_type(&s, "TNG-1");
        assert!(got == ty || (ty == "unstarted" && got == "backlog"), "{event}: {got}");
    }
    // Link: an issue that already links a Nightwatch issue follows it.
    s.native(&[m("issues", "i2", "create", json!({"team_id": s.team, "title": "Reports are slow"}))]);
    s.native(&[m("attachments", "a2", "create", json!({"issue_id": "i2", "kind": "link", "title": "Nightwatch", "url": "https://nightwatch.laravel.com/acme/apps/reports/issues/124"}))]);
    let mut other = mk_fixture("nightwatch-opened.json");
    other["payload"]["issue"] = json!({"id": "01JNW0000000000000000000CD", "number": "#124", "title": "N+1 on /reports", "url": "https://nightwatch.laravel.com/acme/apps/reports/issues/124"});
    let b = bytes(&other);
    let r = inbound.adapter("nightwatch", "application/json", b.clone(), &sig(&b)).await;
    assert_eq!(r.body["identifier"], "TNG-2", "{}", r.body);
    other["event"] = json!("issue.resolved");
    let b = bytes(&other);
    assert_eq!(inbound.adapter("nightwatch", "application/json", b.clone(), &sig(&b)).await.body["transition"], "resolved");
    assert_eq!(s.issue_count(), 2);
}

/// DIR-324 Datadog: monitor alerts and Cases open issues; monitors recover them, and cases stay
/// in sync both ways (status and comments).
#[tokio::test]
async fn dir_324_datadog_opens_issues_from_cases_and_monitors() {
    let s = Server::start().await;
    let mock = mk::start().await;
    tangent_server::monitoring::writeback::start(&s.store);
    let (status, body) = connect(&s, "datadog", json!({"api_key": "dd-key", "application_key": "dd-app", "api_url": format!("{}/dd", mock.base)})).await;
    assert_eq!(status, 201, "{body}");
    let inbound = s.inbound(json!({"label": "Datadog", "signing_secret": "dd-shared"})).await;

    // A monitor alert.
    let triggered = mk_fixture("datadog-monitor-triggered.json");
    assert_eq!(inbound.adapter("datadog", "application/json", bytes(&triggered), &[]).await.status, 401);
    let r = inbound.adapter("datadog", "application/json", bytes(&triggered), &secret_header("dd-shared")).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!((issue["title"].as_str(), issue["priority"].as_i64()), (Some("p99 latency above 2s on checkout"), Some(1)));
    assert_eq!(records(&s, "TNG-1")[0].1, "monitor:12345678");
    let mut recovered = triggered.clone();
    recovered["alert_transition"] = json!("Recovered");
    assert_eq!(inbound.adapter("datadog", "application/json", bytes(&recovered), &secret_header("dd-shared")).await.body["transition"], "resolved");
    assert_eq!(inbound.adapter("datadog", "application/json", bytes(&triggered), &secret_header("dd-shared")).await.body["transition"], "reopened");

    // A case.
    let case = mk_fixture("datadog-case.json");
    let r = inbound.adapter("datadog", "application/json", bytes(&case), &secret_header("dd-shared")).await;
    assert_eq!((r.status, r.body["identifier"].as_str()), (201, Some("TNG-2")), "{}", r.body);
    assert_eq!(s.issue("TNG-2")["priority"], 2);
    let case_id = "9b1c2d3e-0000-4000-8000-00000000c0de";

    mock.clear();
    move_to(&s, "TNG-1", "completed"); // a monitor: nothing to write back
    move_to(&s, "TNG-2", "started");
    write_back(&s).await;
    assert_eq!(mock.writes(), vec![format!(r#"POST /dd/api/v2/cases/{case_id}/status {{"data":{{"attributes":{{"status":"IN_PROGRESS"}},"type":"case"}}}}"#)]);
    comment(&s, "TNG-2", "Blocked the ASN at the edge.");
    move_to(&s, "TNG-2", "completed");
    write_back(&s).await;
    let c = mock.find("POST", &format!("/dd/api/v2/cases/{case_id}/comment")).expect("comment");
    assert!(c.body["data"]["attributes"]["comment"].as_str().unwrap().contains("Blocked the ASN"));
    assert_eq!(mock.find("POST", &format!("/dd/api/v2/cases/{case_id}/status")).unwrap().body["data"]["attributes"]["status"], "IN_PROGRESS");
    assert!(mock.writes().iter().any(|w| w.contains("CLOSED")), "{:?}", mock.writes());

    // Reopened in Datadog, then closed there.
    let mut reopened = case.clone();
    reopened["case"]["status"] = json!("OPEN");
    assert_eq!(inbound.adapter("datadog", "application/json", bytes(&reopened), &secret_header("dd-shared")).await.body["transition"], "reopened");
    let mut closed = case.clone();
    closed["case"]["status"] = json!("CLOSED");
    assert_eq!(inbound.adapter("datadog", "application/json", bytes(&closed), &secret_header("dd-shared")).await.body["transition"], "resolved");
}

/// DIR-352 Highlight: error alerts become issues with the error group and the session replays
/// linked; resolving and commenting in Tangent reach the error group.
#[tokio::test]
async fn dir_352_highlight_links_errors_and_replays_to_issues() {
    let s = Server::start().await;
    let mock = mk::start().await;
    tangent_server::monitoring::writeback::start(&s.store);
    let (status, body) = connect(&s, "highlight", json!({"api_key": "hl-key", "project_id": "1", "api_url": format!("{}/hl", mock.base)})).await;
    assert_eq!(status, 201, "{body}");
    let inbound = s.inbound(json!({"label": "Highlight", "signing_secret": "hl-shared"})).await;
    let alert = mk_fixture("highlight-error-alert.json");
    assert_eq!(inbound.adapter("highlight", "application/json", bytes(&alert), &[]).await.status, 401);
    let r = inbound.adapter("highlight", "application/json", bytes(&alert), &secret_header("hl-shared")).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(s.issue("TNG-1")["title"], "Oh no! Payment widget crashed");
    let links = crate::alerts::links(&s, "TNG-1");
    assert!(links.contains(&("Highlight error".into(), "https://app.highlight.io/1/errors/hzK9Ab3".into())), "{links:?}");
    assert!(links.contains(&("Highlight session".into(), "https://app.highlight.io/1/sessions/sess77".into())), "{links:?}");
    assert_eq!(records(&s, "TNG-1")[0].1, "hzK9Ab3");
    // Another occurrence adds its replay to the same issue.
    let mut again = alert.clone();
    again["SessionURL"] = json!("https://app.highlight.io/1/sessions/sess78");
    let r = inbound.adapter("highlight", "application/json", bytes(&again), &secret_header("hl-shared")).await;
    assert_eq!(r.body["identifier"], "TNG-1");
    assert!(crate::alerts::links(&s, "TNG-1").iter().any(|(_, u)| u.ends_with("sess78")));

    move_to(&s, "TNG-1", "completed");
    comment(&s, "TNG-1", "Fixed in widget 2.3.1.");
    write_back(&s).await;
    let calls: Vec<Value> = mock.calls.lock().unwrap().iter().filter(|c| c.path == "/hl/").map(|c| c.body.clone()).collect();
    assert!(calls.iter().any(|b| b["query"].as_str().unwrap().contains("updateErrorGroupState") && b["variables"] == json!({"secure_id": "hzK9Ab3", "state": "RESOLVED"})), "{calls:?}");
    assert!(calls.iter().any(|b| b["query"].as_str().unwrap().contains("createErrorComment") && b["variables"]["text"].as_str().unwrap().contains("widget 2.3.1")), "{calls:?}");
}

/// Wave 24 fix: the write-back only follows records a connector wrote, only with the vendor's own
/// id form, encoded as path segments; a vendor Tangent writes back to takes signed deliveries
/// only. A member's hand-written link (or an edited one) never aims a call with the workspace's
/// token at another API path.
#[tokio::test]
async fn client_written_links_and_foreign_ids_never_aim_the_write_back() {
    let s = Server::start().await;
    let mock = mk::start().await;
    tangent_server::monitoring::writeback::start(&s.store);
    let (status, body) = connect(&s, "honeybadger", json!({"api_token": "hb-key", "api_url": format!("{}/hb", mock.base)})).await;
    assert_eq!(status, 201, "{body}");

    // An address without a signing secret takes no Honeybadger deliveries.
    let unsigned = s.inbound(json!({"label": "Honeybadger unsigned"})).await;
    let r = unsigned.adapter("honeybadger", "application/json", bytes(&mk_fixture("honeybadger-occurred.json")), &[]).await;
    assert_eq!(r.status, 401, "{}", r.body);
    assert!(r.body.to_string().contains("signing secret"), "{}", r.body);
    assert_eq!(s.issue_count(), 0);

    let inbound = s.inbound(json!({"label": "Honeybadger", "signing_secret": "hb-project-token"})).await;
    let token = vec![("honeybadger-token", "hb-project-token".to_string())];
    // A delivery whose ids are not Honeybadger's form files the issue but links no record.
    let mut odd = mk_fixture("honeybadger-occurred.json");
    odd["fault"]["id"] = json!("2002/../../../v2/projects");
    odd["fault"]["url"] = json!("https://app.honeybadger.io/projects/1001/faults/odd");
    odd["fault"]["klass"] = json!("OddError");
    let r = inbound.adapter("honeybadger", "application/json", bytes(&odd), &token).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert!(records(&s, "TNG-1").is_empty(), "{:?}", records(&s, "TNG-1"));
    let r = inbound.adapter("honeybadger", "application/json", bytes(&mk_fixture("honeybadger-occurred.json")), &token).await;
    assert_eq!((r.status, r.body["identifier"].as_str()), (201, Some("TNG-2")), "{}", r.body);
    let tng2 = s.issue("TNG-2")["id"].as_str().unwrap().to_string();
    let real = s.attachments(&tng2)[0]["id"].as_str().unwrap().to_string();

    // Sam (a member) writes links by hand, and edits the connector's link.
    let sam = s.store.create_token(&s.sam, "native").unwrap();
    let hand = json!([
        {"entity": "attachments", "id": "hand-1", "kind": "create", "data": {"issue_id": tng2, "kind": "link", "title": "x", "url": "https://app.honeybadger.io/x", "source": "honeybadger", "external_id": "1001/2002/../../../../v2/projects"}},
        {"entity": "attachments", "id": "hand-2", "kind": "create", "data": {"issue_id": tng2, "kind": "link", "title": "y", "url": "https://app.honeybadger.io/y", "source": "honeybadger", "external_id": "7/8"}},
        {"entity": "attachments", "id": real, "kind": "update", "data": {"external_id": "9999/1"}},
    ]);
    let res = s.http.post(format!("{}/api/mutate", s.base)).header("content-type", "application/json").bearer_auth(&sam).body(json!({"mutations": hand}).to_string()).send().await.unwrap();
    assert!(res.status().is_success(), "{}", res.text().await.unwrap());

    move_to(&s, "TNG-2", "completed");
    move_to(&s, "TNG-1", "completed");
    write_back(&s).await;
    // Only the record Honeybadger's signed delivery made, as it made it.
    assert_eq!(mock.writes(), vec![r#"PUT /hb/v2/projects/1001/faults/2002 {"fault":{"resolved":true}}"#.to_string()]);

    use tangent_server::monitoring::{Vendor, segment, valid_external_id};
    for (v, ok, bad) in [
        (Vendor::Honeybadger, "1001/2002", "1001/2002/x"),
        (Vendor::Flare, "4242", "4242/../x"),
        (Vendor::Rollbar, "272716944", "1?a=b"),
        (Vendor::Spike, "ops-116", "ops/116"),
        (Vendor::Datadog, "case:9b1c0f9e-1c1a-4b6e-9d8f-2d2a0e0c1b11", "case:../v1/validate"),
        (Vendor::Highlight, "hzK9Ab3", "hz%2F"),
        (Vendor::Sentry, "1170820242", "1170820242/../"),
    ] {
        assert!(valid_external_id(v, ok), "{v:?} {ok}");
        assert!(!valid_external_id(v, bad), "{v:?} {bad}");
    }
    assert_eq!(segment("a/b?c#d.e"), "a%2Fb%3Fc%23d%2Ee");
}
