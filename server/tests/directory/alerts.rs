//! Alert, incident and security-finding intake through vendor adapters (connector mode): each
//! scenario posts the vendor's own webhook payload (fixtures in `tests/fixtures/alerts/`), signed
//! the way the vendor signs it, to an inbound address, then checks the issue it files and how
//! later deliveries for the same alert resolve, reopen, cancel or update that issue.

use crate::kit::*;
use base64::Engine;
use serde_json::{Value, json};

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

/// Standard Webhooks (svix) headers for `body`, signed with a `whsec_` secret.
pub(crate) fn standard_headers(secret: &str, id: &str, ts: i64, body: &[u8]) -> Vec<(&'static str, String)> {
    use hmac::Mac;
    let key = base64::engine::general_purpose::STANDARD.decode(secret.strip_prefix("whsec_").unwrap()).unwrap();
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(&key).unwrap();
    mac.update(format!("{id}.{ts}.").as_bytes());
    mac.update(body);
    let sig = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    vec![("webhook-id", id.to_string()), ("webhook-timestamp", ts.to_string()), ("webhook-signature", format!("v1,{sig}"))]
}

pub(crate) fn whsec(raw: &str) -> String {
    format!("whsec_{}", base64::engine::general_purpose::STANDARD.encode(raw))
}

pub(crate) fn bytes(v: &Value) -> Vec<u8> {
    v.to_string().into_bytes()
}

pub(crate) fn state_type(s: &Server, r: &str) -> String {
    let state = s.issue(r)["state_id"].as_str().unwrap().to_string();
    s.store.with_conn(|c| c.query_row("SELECT type FROM workflow_states WHERE id = ?1", [&state], |r| r.get(0)).unwrap())
}

pub(crate) fn links(s: &Server, r: &str) -> Vec<(String, String)> {
    let id = s.issue(r)["id"].as_str().unwrap().to_string();
    s.attachments(&id).iter().filter(|a| a["kind"] == "link").map(|a| (a["title"].as_str().unwrap_or("").to_string(), a["url"].as_str().unwrap_or("").to_string())).collect()
}

pub(crate) fn comments(s: &Server, r: &str) -> Vec<String> {
    s.comments(s.issue(r)["id"].as_str().unwrap())
}

pub(crate) fn close(s: &Server, r: &str) {
    let id = s.issue(r)["id"].as_str().unwrap().to_string();
    s.native(&[m("issues", &id, "update", json!({"state_id": s.state("completed")}))]);
}

pub(crate) fn security_label(s: &Server) {
    s.native(&[m("labels", "security", "create", json!({"team_id": s.team, "name": "Security"}))]);
}

/// DIR-339 PostHog: issues are filed from product analytics events and from errors (with the
/// session replay linked), or the event is attached to an existing issue. PostHog's webhook
/// destination sends its default `{event, person}` body, signed with Standard Webhooks.
#[tokio::test]
async fn dir_339_posthog() {
    let s = Server::start().await;
    let secret = whsec("posthog-destination-key");
    let inbound = s.inbound(json!({"label": "PostHog", "signing_secret": secret})).await;
    let exception = fixture_json("alerts/posthog-exception.json");
    let body = bytes(&exception);
    let signed = |id: &str, b: &[u8]| standard_headers(&secret, id, now_secs(), b);

    // Unsigned, wrongly signed and replayed (stale) deliveries are refused.
    assert_eq!(inbound.adapter("posthog", "application/json", body.clone(), &[]).await.status, 401);
    let mut forged = signed("msg_1", &body);
    forged[2].1 = "v1,AAAA".into();
    assert_eq!(inbound.adapter("posthog", "application/json", body.clone(), &forged).await.status, 401);
    let stale = standard_headers(&secret, "msg_1", now_secs() - 3600, &body);
    assert_eq!(inbound.adapter("posthog", "application/json", body.clone(), &stale).await.status, 401);
    assert_eq!(s.issue_count(), 0);

    // An exception becomes a bug, named by its type and message, with the replay linked.
    let r = inbound.adapter("posthog", "application/json", body.clone(), &signed("msg_1", &body)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["identifier"], "TNG-1");
    assert!(r.body["url"].as_str().unwrap().ends_with("/issue/TNG-1"), "PostHog gets the issue's address back to link it");
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "TypeError: Cannot read properties of undefined (reading 'total')");
    assert_eq!(issue["label_ids"], json!(["bug"]));
    let d = issue["description"].as_str().unwrap();
    for expected in ["**Page:** https://shop.example.test/checkout", "**Person:** pat@customer.test", "**Browser:** Safari 18.1", "`CartSummary` in src/cart/CartSummary.tsx:88"] {
        assert!(d.contains(expected), "{expected:?} in {d}");
    }
    let l = links(&s, "TNG-1");
    for (title, url) in [
        ("PostHog error tracking issue", "https://eu.posthog.com/project/4021/error_tracking/01936b52-1f0e-7a3c-8d2b-55c1e0f9a7d4"),
        ("Session replay", "https://eu.posthog.com/project/4021/replay/0192f39f-0a11-7b20-a5c4-9e81d7c3b2f6"),
        ("PostHog person", "https://eu.posthog.com/project/4021/person/user-8812"),
    ] {
        assert!(l.contains(&(title.into(), url.into())), "{title} in {l:?}");
    }
    assert!(l.iter().any(|(t, u)| t == "PostHog event" && u.contains("/events/0192f3a1")));

    // Another occurrence of the same error tracking issue is not filed again.
    let mut again = exception.clone();
    again["event"]["uuid"] = json!("0192f3a1-0000-7000-8000-000000000002");
    let b = bytes(&again);
    let r = inbound.adapter("posthog", "application/json", b.clone(), &signed("msg_2", &b)).await;
    assert_eq!((r.status, r.body["duplicate"].clone(), r.body["transition"].clone()), (200, json!(true), Value::Null));
    assert_eq!(s.issue_count(), 1);

    // Once the issue is closed, a new occurrence is a regression: the issue reopens.
    close(&s, "TNG-1");
    let r = inbound.adapter("posthog", "application/json", b.clone(), &signed("msg_3", &b)).await;
    assert_eq!(r.body["transition"], "reopened", "{}", r.body);
    assert_eq!(state_type(&s, "TNG-1"), "unstarted");

    // A product analytics event (a rage click) files its own issue with its replay.
    let event = fixture_json("alerts/posthog-event.json");
    let b = bytes(&event);
    let r = inbound.adapter("posthog", "application/json", b.clone(), &signed("msg_4", &b)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let rage = s.issue("TNG-2");
    assert_eq!(rage["title"], "rageclick: Dana Ortiz");
    let d = rage["description"].as_str().unwrap();
    assert!(d.contains("- report: Monthly revenue") && d.contains("**Page:** https://app.example.test/reports"), "{d}");
    assert!(links(&s, "TNG-2").contains(&("Session replay".into(), "https://eu.posthog.com/project/4021/replay/0192f3c0-77aa-7c10-b0d2-4e5f6a7b8c9d".into())));
    let r = inbound.adapter("posthog", "application/json", b.clone(), &signed("msg_4", &b)).await;
    assert_eq!((r.status, r.body["duplicate"].clone()), (200, json!(true)), "a retried delivery files nothing");

    // Attach: the event goes onto an existing issue (links and a comment), not a new one.
    let mut attach = event.clone();
    attach["event"]["uuid"] = json!("0192f3c4-0000-7000-8000-00000000000a");
    attach["event"]["properties"]["$session_id"] = json!("0192f3c9-aaaa-7000-8000-00000000000b");
    attach["attach_to"] = json!("TNG-1");
    let b = bytes(&attach);
    let r = inbound.adapter("posthog", "application/json", b.clone(), &signed("msg_5", &b)).await;
    assert_eq!((r.status, r.body["attached"].clone(), r.body["identifier"].clone()), (200, json!(true), json!("TNG-1")), "{}", r.body);
    assert_eq!(s.issue_count(), 2);
    assert!(links(&s, "TNG-1").contains(&("Session replay".into(), "https://eu.posthog.com/project/4021/replay/0192f3c9-aaaa-7000-8000-00000000000b".into())));
    let c = comments(&s, "TNG-1");
    assert_eq!(c.len(), 1);
    assert!(c[0].starts_with("**rageclick: Dana Ortiz**"), "{}", c[0]);
    let r = inbound.adapter("posthog", "application/json", b.clone(), &signed("msg_6", &b)).await;
    assert_eq!((r.status, r.body["links_added"].clone()), (200, json!(0)));
    assert_eq!(comments(&s, "TNG-1").len(), 1, "re-attaching the same event adds nothing");
    // The `tangent_issue` event property attaches too, and an unknown issue is a 404.
    let mut prop = event.clone();
    prop["event"]["uuid"] = json!("0192f3c4-0000-7000-8000-00000000000c");
    prop["event"]["properties"]["tangent_issue"] = json!("TNG-404");
    let b = bytes(&prop);
    assert_eq!(inbound.adapter("posthog", "application/json", b.clone(), &signed("msg_7", &b)).await.status, 404);

    // The HMAC signing option (`X-Hub-Signature-256: sha256=<hex>`) works as well.
    let hub = s.inbound(json!({"label": "PostHog HMAC", "signing_secret": "posthog-hmac-secret"})).await;
    let mut ev = event.clone();
    ev["event"]["uuid"] = json!("0192f3c4-0000-7000-8000-00000000000d");
    let b = bytes(&ev);
    let (hexsig, _) = hmac("posthog-hmac-secret", &b);
    assert_eq!(hub.adapter("posthog", "application/json", b.clone(), &[("x-hub-signature-256", format!("sha256={hexsig}"))]).await.status, 201);
    assert_eq!(hub.adapter("posthog", "application/json", b, &[("x-hub-signature-256", "sha256=00".into())]).await.status, 401);
}

/// DIR-172 incident.io: follow-ups become issues and stay in step with incident.io (completed,
/// not doing, reopened, retitled). Svix-signed `public_incident.follow_up_*_v2` events.
#[tokio::test]
async fn dir_172_incidentio_follow_ups() {
    let s = Server::start().await;
    let secret = whsec("incident-io-endpoint-secret");
    let inbound = s.inbound(json!({"label": "incident.io", "signing_secret": secret})).await;
    let created = fixture_json("alerts/incidentio-follow-up.json");
    let send = |v: Value, id: &'static str| {
        let b = bytes(&v);
        let h = standard_headers(&secret, id, now_secs(), &b);
        let inbound = &inbound;
        async move { inbound.adapter("incidentio", "application/json", b, &h).await }
    };
    assert_eq!(inbound.adapter("incidentio", "application/json", bytes(&created), &[]).await.status, 401);

    let r = send(created.clone(), "msg_a").await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "Add a circuit breaker to the payments client");
    assert_eq!(issue["priority"], 2, "High");
    assert_eq!(issue["assignee_id"], json!(s.sam), "the follow-up's owner");
    assert_eq!(issue["label_ids"], json!(["bug"]));
    assert!(issue["description"].as_str().unwrap().starts_with("Payments timed out for 14 minutes"));

    // Completed in incident.io (and renamed on the way): the issue is done, with a note.
    let update = |status: &str, title: &str| {
        let mut f = created["public_incident.follow_up_created_v2"].clone();
        f["status"] = json!(status);
        f["title"] = json!(title);
        json!({"event_type": "public_incident.follow_up_updated_v2", "public_incident.follow_up_updated_v2": f})
    };
    let r = send(update("completed", "Add a circuit breaker to the payments and refunds clients"), "msg_b").await;
    assert_eq!((r.status, r.body["transition"].clone()), (200, json!("resolved")), "{}", r.body);
    assert_eq!(state_type(&s, "TNG-1"), "completed");
    assert_eq!(s.issue("TNG-1")["title"], "Add a circuit breaker to the payments and refunds clients");
    assert_eq!(comments(&s, "TNG-1"), vec!["Completed in incident.io.".to_string()]);
    let r = send(update("completed", "Add a circuit breaker to the payments and refunds clients"), "msg_c").await;
    assert_eq!(r.body["transition"], Value::Null, "a repeat changes nothing");
    assert_eq!(comments(&s, "TNG-1").len(), 1);

    // Reopened, then marked "not doing".
    assert_eq!(send(update("outstanding", "Add a circuit breaker to the payments and refunds clients"), "msg_d").await.body["transition"], "reopened");
    assert_eq!(state_type(&s, "TNG-1"), "unstarted");
    assert_eq!(send(update("not_doing", "Add a circuit breaker to the payments and refunds clients"), "msg_e").await.body["transition"], "canceled");
    assert_eq!(state_type(&s, "TNG-1"), "canceled");

    // Incident events and private follow-ups (only an id) are acknowledged, not filed.
    let r = send(json!({"event_type": "public_incident.incident_created_v2", "public_incident.incident_created_v2": {"id": "x", "name": "Payments down"}}), "msg_f").await;
    assert!(r.body["skipped"].is_string());
    let r = send(json!({"event_type": "private_incident.follow_up_created_v2", "private_incident.follow_up_created_v2": {"id": "y"}}), "msg_g").await;
    assert!(r.body["skipped"].is_string());
    // A completed follow-up Tangent never saw is not filed.
    let mut unseen = update("completed", "Old work");
    unseen["public_incident.follow_up_updated_v2"]["id"] = json!("01OTHER");
    assert!(send(unseen, "msg_h").await.body["skipped"].is_string());
    assert_eq!(s.issue_count(), 1);
}

fn rootly_headers(secret: &str, ts: i64, body: &[u8]) -> Vec<(&'static str, String)> {
    let mut signed = ts.to_string().into_bytes();
    signed.extend_from_slice(body);
    let (hexsig, _) = hmac(secret, &signed);
    vec![("x-rootly-signature", format!("t={ts},v1={hexsig}"))]
}

/// DIR-209 Rootly: an incident's action items become follow-up issues automatically, and are
/// closed when they are done in Rootly. Rootly's incident webhooks, `X-Rootly-Signature` signed.
#[tokio::test]
async fn dir_209_rootly_follow_ups() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Rootly", "signing_secret": "rootly-signing-secret"})).await;
    let incident = fixture_json("alerts/rootly-incident.json");
    let send = |v: Value, ts: i64| {
        let b = bytes(&v);
        let h = rootly_headers("rootly-signing-secret", ts, &b);
        let inbound = &inbound;
        async move { inbound.adapter("rootly", "application/json", b, &h).await }
    };
    assert_eq!(inbound.adapter("rootly", "application/json", bytes(&incident), &[]).await.status, 401);
    assert_eq!(send(incident.clone(), now_secs() - 3600).await.status, 401, "an old signature is a replay");
    let b = bytes(&incident);
    let wrong = rootly_headers("another-secret-entirely", now_secs(), &b);
    assert_eq!(inbound.adapter("rootly", "application/json", b, &wrong).await.status, 401);

    let r = send(incident.clone(), now_secs()).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["results"].as_array().unwrap().len(), 2, "one issue per action item");
    let pool = s.issue("TNG-1");
    assert_eq!((pool["title"].as_str().unwrap(), pool["priority"].as_i64(), pool["due_date"].as_str()), ("Cap the DB pool per pod", Some(2), Some("2026-12-15")));
    assert!(pool["description"].as_str().unwrap().contains("Action item from Rootly incident #342 Checkout API 5xx spike."));
    assert!(links(&s, "TNG-1").contains(&("Rootly incident".into(), "https://rootly.com/account/incidents/342-checkout-api-5xx-spike".into())));
    assert_eq!(s.issue("TNG-2")["title"], "Add a canary step to deploys");
    assert_eq!(s.issue("TNG-2")["priority"], 3);

    // Rootly resends the incident on every change. A redelivery files nothing new; marking one
    // action item done closes only its issue.
    let r = send(incident.clone(), now_secs()).await;
    assert_eq!(r.status, 200);
    assert_eq!(s.issue_count(), 2);
    let mut done = incident.clone();
    done["event"]["type"] = json!("incident.updated");
    done["data"]["action_items"][0]["status"] = json!("done");
    let r = send(done.clone(), now_secs()).await;
    assert_eq!(r.body["results"][0]["transition"], "resolved", "{}", r.body);
    assert_eq!(r.body["results"][1]["transition"], Value::Null);
    assert_eq!(state_type(&s, "TNG-1"), "completed");
    assert_eq!(state_type(&s, "TNG-2"), "triage");
    assert_eq!(comments(&s, "TNG-1"), vec!["Marked done in Rootly.".to_string()]);
    let mut cancelled = done.clone();
    cancelled["data"]["action_items"][1]["status"] = json!("cancelled");
    assert_eq!(send(cancelled, now_secs()).await.body["results"][1]["transition"], "canceled");

    // Events with no action items, and other event types, are acknowledged.
    let mut bare = incident.clone();
    bare["data"]["action_items"] = json!([]);
    assert!(send(bare, now_secs()).await.body["skipped"].is_string());
    assert!(send(json!({"event": {"id": "e", "type": "alert.created"}, "data": {}}), now_secs()).await.body["skipped"].is_string());
}

/// DIR-329 Better Stack: incidents become issues; a resolved incident closes its issue and a
/// reopened one reopens it, and comments on the incident (including investigation notes posted
/// to it) are added to the issue. Better Stack's default incident webhook body.
#[tokio::test]
async fn dir_329_betterstack_incidents() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Better Stack", "signing_secret": "betterstack-header-secret"})).await;
    let started = fixture_json("alerts/betterstack-incident.json");
    let auth = [("x-tangent-secret", "betterstack-header-secret".to_string())];
    let send = |v: Value| {
        let inbound = &inbound;
        let auth = auth.clone();
        async move { inbound.adapter("betterstack", "application/json", bytes(&v), &auth).await }
    };
    assert_eq!(inbound.adapter("betterstack", "application/json", bytes(&started), &[]).await.status, 401, "the address wants its secret header");
    assert_eq!(inbound.adapter("betterstack", "application/json", bytes(&started), &[("x-tangent-secret", "nope".into())]).await.status, 401);

    let r = send(started.clone()).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!((issue["title"].as_str().unwrap(), issue["priority"].as_i64()), ("api.example.test", Some(1)));
    let d = issue["description"].as_str().unwrap();
    assert!(d.contains("**Cause:** Status 503") && d.contains("**Monitor:** https://api.example.test/health"), "{d}");
    let l = links(&s, "TNG-1");
    assert!(l.contains(&("Screenshot".into(), "https://uptime.betterstack.test/files/screenshots/88123401.png".into())));

    // Acknowledged: same incident, nothing changes.
    let mut ack = started.clone();
    ack["data"]["attributes"]["acknowledged_at"] = json!("2026-12-08T12:03:00.000Z");
    assert_eq!(send(ack.clone()).await.body["transition"], Value::Null);
    // A comment (here an investigation summary) lands on the issue once, even if redelivered.
    let mut comment = ack.clone();
    comment["event"] = json!("comment");
    comment["comment"] = json!({"id": "c-1", "type": "incident_comment", "attributes": {"content": "Root cause: the eu-west load balancer lost its health check after the 11:58 deploy.", "user_email": "ai-sre@betterstack.test", "created_at": "2026-12-08T12:05:00Z"}});
    assert_eq!(send(comment.clone()).await.status, 200);
    assert_eq!(send(comment.clone()).await.body["duplicate"], true);
    let c = comments(&s, "TNG-1");
    assert_eq!(c.len(), 1);
    assert!(c[0].starts_with("Better Stack comment (ai-sre@betterstack.test):") && c[0].contains("lost its health check"), "{}", c[0]);
    // A comment on an incident Tangent never filed is acknowledged, not filed.
    let mut stray = comment.clone();
    stray["data"]["id"] = json!("99999");
    stray["comment"]["id"] = json!("c-2");
    assert!(send(stray).await.body["skipped"].is_string());

    // Resolved, then reopened.
    let mut resolved = ack.clone();
    resolved["data"]["attributes"]["resolved_at"] = json!("2026-12-08T12:20:00.000Z");
    assert_eq!(send(resolved.clone()).await.body["transition"], "resolved");
    assert_eq!(state_type(&s, "TNG-1"), "completed");
    assert!(comments(&s, "TNG-1").last().unwrap().starts_with("Resolved in Better Stack at 2026-12-08T12:20:00.000Z"));
    assert_eq!(send(resolved).await.body["transition"], Value::Null);
    assert_eq!(send(started).await.body["transition"], "reopened");
    assert_eq!(s.issue_count(), 1);
}

/// DIR-327 groundcover: observability alerts become issues and resolve with the alert. The
/// Generic Webhook template from docs/integrations/inbound.md, and Alertmanager-style groups.
#[tokio::test]
async fn dir_327_groundcover_alerts() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "groundcover"})).await;
    let alert = fixture_json("alerts/groundcover-alert.json");
    let send = |v: Value| {
        let inbound = &inbound;
        async move { inbound.adapter("groundcover", "application/json", bytes(&v), &[]).await }
    };
    let r = send(alert.clone()).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "High p99 latency (cluster=prod-eu, namespace=checkout, workload=cart-api)");
    assert_eq!(issue["priority"], 1, "severity=critical");
    let d = issue["description"].as_str().unwrap();
    assert!(d.contains("**Value:** 2.41") && d.contains("**Threshold:** 1.5") && d.contains("`workload=cart-api`"), "{d}");
    assert!(links(&s, "TNG-1").contains(&("groundcover monitor".into(), "https://app.groundcover.test/monitors/7c1d".into())));

    // Renotifications while firing change nothing; resolved closes; firing again reopens.
    assert_eq!(send(alert.clone()).await.body["transition"], Value::Null);
    let mut resolved = alert.clone();
    resolved["status"] = json!("resolved");
    assert_eq!(send(resolved.clone()).await.body["transition"], "resolved");
    assert_eq!(state_type(&s, "TNG-1"), "completed");
    assert_eq!(send(alert.clone()).await.body["transition"], "reopened");
    let mut test = alert.clone();
    test["status"] = json!("test");
    assert!(send(test).await.body["skipped"].is_string(), "the Test button files nothing");

    // An Alertmanager/Grafana group: one issue per alert, resolved one by one.
    let group = fixture_json("alerts/alertmanager-group.json");
    let r = send(group.clone()).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(s.issue("TNG-2")["title"], "Disk 91% full on node-a");
    assert_eq!(s.issue("TNG-3")["title"], "Disk 88% full on node-b");
    assert_eq!(s.issue("TNG-2")["priority"], 3, "severity=warning");
    let mut one_resolved = group.clone();
    one_resolved["alerts"][0]["status"] = json!("resolved");
    let r = send(one_resolved).await;
    assert_eq!((r.body["results"][0]["transition"].clone(), r.body["results"][1]["transition"].clone()), (json!("resolved"), Value::Null));
    assert_eq!(s.issue_count(), 3);
}

/// DIR-185 All Quiet: monitoring incidents create issues; the incident's later updates (severity,
/// resolution) reach the same issue. The outbound webhook template from inbound.md.
#[tokio::test]
async fn dir_185_allquiet_incidents() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "All Quiet"})).await;
    let inc = fixture_json("alerts/allquiet-incident.json");
    let send = |v: Value| {
        let inbound = &inbound;
        async move { inbound.adapter("allquiet", "application/json", bytes(&v), &[]).await }
    };
    let r = send(inc.clone()).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!((issue["title"].as_str().unwrap(), issue["priority"].as_i64()), ("Queue consumer lag above 10k", Some(1)));
    assert!(issue["description"].as_str().unwrap().contains("**Service:** billing-worker"));
    assert!(links(&s, "TNG-1").iter().any(|(t, u)| t == "All Quiet incident" && u.ends_with("6f1d2c3b-4a59-4e8d-b7c6-1a2b3c4d5e6f")));
    let mut lower = inc.clone();
    lower["severity"] = json!("Warning");
    let r = send(lower.clone()).await;
    assert_eq!((r.body["transition"].clone(), r.body["updated"].clone()), (Value::Null, json!(["priority"])));
    assert_eq!(s.issue("TNG-1")["priority"], 3);
    let mut resolved = lower.clone();
    resolved["status"] = json!("Resolved");
    assert_eq!(send(resolved).await.body["transition"], "resolved");
    assert_eq!(comments(&s, "TNG-1"), vec!["Resolved in All Quiet.".to_string()]);
    assert_eq!(s.issue_count(), 1);
}

/// DIR-372 Aikido Security: AppSec findings file issues by severity, and follow Aikido's issue
/// events (closed, ignored, snoozed, unignored, severity changed, SLA breached).
#[tokio::test]
async fn dir_372_aikido_findings() {
    let s = Server::start().await;
    security_label(&s);
    let inbound = s.inbound(json!({"label": "Aikido", "signing_secret": "aikido-webhook-secret"})).await;
    let base = fixture_json("alerts/aikido-issue.json");
    let event = |kind: &str, extra: Value| {
        let mut v = base.clone();
        v["event_type"] = json!(kind);
        v["dispatched_at"] = json!(now_secs());
        for (k, x) in extra.as_object().cloned().unwrap_or_default() {
            v["payload"][k] = x;
        }
        v
    };
    let send = |v: Value| {
        let b = bytes(&v);
        let (hexsig, _) = hmac("aikido-webhook-secret", &b);
        let inbound = &inbound;
        async move { inbound.adapter("aikido", "application/json", b, &[("x-aikido-webhook-signature", hexsig)]).await }
    };
    let created = event("issue.open.created", json!({}));
    assert_eq!(inbound.adapter("aikido", "application/json", bytes(&created), &[]).await.status, 401);
    let mut old = created.clone();
    old["dispatched_at"] = json!(now_secs() - 3600);
    assert_eq!(send(old).await.status, 401, "a stale dispatch is refused");

    let r = send(created).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!((issue["title"].as_str().unwrap(), issue["priority"].as_i64()), ("Vulnerable dependency: lodash", Some(1)));
    assert_eq!(issue["label_ids"], json!(["security"]));
    let d = issue["description"].as_str().unwrap();
    assert!(d.contains("**CVE:** CVE-2026-31337") && d.contains("**Severity:** critical (score 90)") && d.contains("**Repository:** shop-frontend"), "{d}");

    assert_eq!(send(event("issue.severity.changed.manual", json!({"severity": "medium"}))).await.body["updated"], json!(["priority"]));
    assert_eq!(s.issue("TNG-1")["priority"], 3);
    assert_eq!(send(event("issue.sla.breached", json!({"severity": "medium"}))).await.body["updated"], json!(["priority"]));
    assert_eq!(s.issue("TNG-1")["priority"], 1, "a breached SLA makes it urgent");
    assert_eq!(send(event("issue.ignored.manual", json!({}))).await.body["transition"], "canceled");
    assert_eq!(send(event("issue.unignored", json!({}))).await.body["transition"], "reopened");
    assert_eq!(send(event("issue.closed", json!({"status": "closed"}))).await.body["transition"], "resolved");
    assert_eq!(state_type(&s, "TNG-1"), "completed");
    assert_eq!(comments(&s, "TNG-1").last().unwrap(), "Aikido closed this issue: the finding is fixed.");
    assert!(send(event("ci.gate.failed", json!({}))).await.body["skipped"].is_string());
    assert_eq!(s.issue_count(), 1);
}

/// DIR-368 Orca Security: cloud findings are routed to their owners as issues; closed and
/// dismissed alerts close their issues.
#[tokio::test]
async fn dir_368_orca_routed_to_owners() {
    let s = Server::start().await;
    security_label(&s);
    // Findings without a known owner go to the address's default owner (Ada).
    let inbound = s.inbound(json!({"label": "Orca", "signing_secret": "orca-header-secret", "template": {"assignee": "ada@example.com"}})).await;
    let alert = fixture_json("alerts/orca-alert.json");
    let send = |v: Value| {
        let inbound = &inbound;
        async move { inbound.adapter("orca", "application/json", bytes(&v), &[("x-tangent-secret", "orca-header-secret".to_string())]).await }
    };
    assert_eq!(inbound.adapter("orca", "application/json", bytes(&alert), &[]).await.status, 401);
    let r = send(alert.clone()).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "S3 bucket is publicly readable on prod-invoices-archive");
    assert_eq!(issue["assignee_id"], json!(s.sam), "the asset's owner tag routes it to Sam");
    assert_eq!(issue["priority"], 2, "risk_level high");
    assert_eq!(issue["label_ids"], json!(["security"]));
    let d = issue["description"].as_str().unwrap();
    assert!(d.contains("**Recommendation:** Remove the public statement") && d.contains("**Orca labels:** pii, internet_facing"), "{d}");

    let mut unowned = alert.clone();
    unowned["state"]["alert_id"] = json!("orca-77121");
    unowned["asset_name"] = json!("legacy-vm-3");
    unowned["asset_tags_info_list"] = json!(["owner|someone@elsewhere.test"]);
    send(unowned.clone()).await;
    assert_eq!(s.issue("TNG-2")["assignee_id"], json!(s.admin), "an owner who is not a member falls back to the address preset");

    let mut closed = alert.clone();
    closed["state"]["status"] = json!("closed");
    assert_eq!(send(closed).await.body["transition"], "resolved");
    let mut dismissed = unowned.clone();
    dismissed["state"]["status"] = json!("dismissed");
    assert_eq!(send(dismissed).await.body["transition"], "canceled");
    assert_eq!((state_type(&s, "TNG-1"), state_type(&s, "TNG-2")), ("completed".to_string(), "canceled".to_string()));
}

/// The generic inbound body takes the same lifecycle (`status`, `comment`, `attach_to`), so any
/// alerting tool with a templated webhook can resolve and reopen what it filed.
#[tokio::test]
async fn generic_body_alert_lifecycle() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"alert_lifecycle": true})).await;
    let fire = json!({"external_id": "disk-1", "status": "firing", "title": "Disk full on db-1", "priority": "high"});
    assert_eq!(inbound.post(fire.clone()).await.status, 201);
    assert_eq!(inbound.post(fire.clone()).await.body["transition"], Value::Null);
    let r = inbound.post(json!({"external_id": "disk-1", "status": "resolved", "title": "Disk full on db-1", "priority": "low", "comment": "Recovered at 14:02."})).await;
    assert_eq!((r.body["transition"].clone(), r.body["updated"].clone()), (json!("resolved"), json!(["priority"])));
    assert_eq!(comments(&s, "TNG-1"), vec!["Recovered at 14:02.".to_string()]);
    assert_eq!(inbound.post(json!({"external_id": "never", "status": "resolved", "title": "x"})).await.body["skipped"].is_string(), true);
    assert_eq!(inbound.post(json!({"title": "x", "status": "sideways"})).await.status, 400);
    let r = inbound.post(json!({"attach_to": "TNG-1", "external_id": "note-1", "title": "Same disk on db-2", "links": ["https://grafana.example.test/d/disk"]})).await;
    assert_eq!((r.status, r.body["attached"].clone()), (200, json!(true)));
    assert_eq!(s.issue_count(), 1);
}

/// Access: an address only ever touches its own team. It cannot attach to, resolve or update an
/// issue in another team (private or not), and what an address of a private team files stays
/// out of sight for people outside that team, guests included.
#[tokio::test]
async fn alert_intake_stays_inside_its_team() {
    let s = Server::start().await;
    tangent_server::auth::set_role(&s.store, &s.admin, "owner").unwrap();
    let gus = s.store.create_user("Gus Guest", Some("gus@example.com"), "#444").unwrap();
    tangent_server::auth::set_role(&s.store, &gus, "guest").unwrap();
    // Gus is a guest of TNG (joining twice is refused, so a failure here means he already is).
    let _ = s.store.mutate(&s.admin, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": s.team, "user_id": gus}))]);
    let (sec, _) = tangent_server::seed::create_team(&s.store, &s.admin, "SEC", "Security", "#000").unwrap();
    s.native(&[m("teams", &sec, "update", json!({"private": true}))]);
    let _ = s.store.mutate(&s.admin, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": sec, "user_id": s.admin}))]);
    let in_sec = |u: &str| s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM team_members WHERE team_id = ?1 AND user_id = ?2", [&sec, u], |r| r.get::<_, i64>(0)).unwrap());
    assert_eq!((in_sec(&s.admin), in_sec(&s.sam), in_sec(&gus)), (1, 0, 0));

    let private = s.inbound(json!({"team": "SEC", "label": "Orca (private)"})).await;
    let alert = fixture_json("alerts/orca-alert.json");
    let r = private.adapter("orca", "application/json", bytes(&alert), &[]).await;
    assert_eq!((r.status, r.body["identifier"].clone()), (201, json!("SEC-1")), "{}", r.body);
    assert_eq!(s.issue("SEC-1")["assignee_id"], Value::Null, "the owner tag names Sam, who is not in the private team, so nobody is assigned");

    // TNG's address cannot reach SEC-1: attach, and a delivery naming SEC's alert, both miss.
    let tng = s.inbound(json!({"alert_lifecycle": true})).await;
    let r = tng.post(json!({"attach_to": "SEC-1", "title": "peek", "links": ["https://evil.test/x"]})).await;
    assert_eq!(r.status, 404);
    let sec_issue = s.issue("SEC-1")["id"].as_str().unwrap().to_string();
    let r = tng.post(json!({"attach_to": sec_issue, "title": "peek"})).await;
    assert_eq!(r.status, 404, "an id is refused like an identifier");
    assert!(s.attachments(&sec_issue).iter().all(|a| a["url"] != "https://evil.test/x"));
    let mut closed = alert.clone();
    closed["state"]["status"] = json!("closed");
    let r = tng.adapter("orca", "application/json", bytes(&closed), &[]).await;
    assert!(r.body["skipped"].is_string(), "the same alert id in another team is a different alert: {}", r.body);
    assert_eq!(state_type(&s, "SEC-1"), "triage");

    // Sam (a member outside SEC) and Gus (a guest) do not see SEC-1; Ada (in SEC) does.
    let as_user = |user: &str| ApiKeyClient { http: s.http.clone(), url: format!("{}/graphql", s.base), auth: tangent_server::compat::create_personal_key(&s.store, user, "t").unwrap() };
    let find = json!({"title": {"contains": "publicly readable"}});
    assert_eq!(as_user(&s.sam).issues(find.clone()).await.len(), 0);
    assert_eq!(as_user(&gus).issues(find.clone()).await.len(), 0);
    assert_eq!(s.api_key().issues(find).await.len(), 1);
}

#[tokio::test]
async fn allquiet_lookup_requires_secret_and_uuid() {
    let s = Server::start().await;
    let client = s.inbound(json!({"label":"All Quiet","signing_secret":"separate-secret",
        "allquiet":{"region":"eu","api_key":"private-api-key"}})).await;
    assert_eq!(client.created["allquiet_region"], "eu");
    assert_eq!(client.created["adapters"], json!(["allquiet"]));
    assert_eq!(client.created["email_alias"], Value::Null);
    assert_eq!(client.post(json!({"title":"Generic delivery"})).await.status, 404);
    assert_eq!(client.adapter("form", "application/json", bytes(&json!({"title":"Unrelated form"})), &[]).await.status, 404);
    assert!(!client.created.to_string().contains("private-api-key"));
    let body = bytes(&json!({"id":"invalid","title":"untrusted"}));
    assert_eq!(client.adapter("allquiet", "application/json", body.clone(), &[]).await.status, 401);
    let headers = [("X-Tangent-Secret", "separate-secret".to_string())];
    assert_eq!(client.adapter("allquiet", "application/json", body, &headers).await.status, 400);
    assert_eq!(s.issue_count(), 0);
}
