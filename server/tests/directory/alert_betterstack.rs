//! DIR-329 Better Stack, the parts `alerts::dir_329_betterstack_incidents` does not cover:
//! error-tracking webhooks (connector mode, through the `betterstack` adapter), and findings
//! from Better Stack's AI SRE investigator, which works on an issue tracker through the tracker's
//! API (client mode: an OAuth app that searches, reads, creates and updates issues).

use crate::alerts::{bytes, comments, links, state_type};
use crate::kit::*;
use base64::Engine;
use serde_json::{Value, json};

/// Better Stack Errors' outgoing error webhook (the documented example body): a new error
/// files one bug, a spike raises it to Urgent, resolved completes it, a reoccurrence reopens
/// it, ignored cancels it, and release webhooks are skipped. Better Stack does not sign; the
/// address's secret comes as the Basic auth password or a custom header.
#[tokio::test]
async fn dir_329_betterstack_errors() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Better Stack Errors", "signing_secret": "bs-errors-secret"})).await;
    let basic = [("authorization", format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("tangent:bs-errors-secret")))];
    let base = fixture_json("alerts/betterstack-error.json");
    let event = |name: &str, extra: Value| {
        let mut v = base.clone();
        v["data"]["attributes"]["event"] = json!(name);
        for (k, x) in extra.as_object().cloned().unwrap_or_default() {
            v["data"]["attributes"][k] = x;
        }
        v
    };
    let send = |v: Value| {
        let inbound = &inbound;
        let basic = basic.clone();
        async move { inbound.adapter("betterstack", "application/json", bytes(&v), &basic).await }
    };
    assert_eq!(inbound.adapter("betterstack", "application/json", bytes(&base), &[]).await.status, 401);
    let wrong = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("tangent:nope"));
    assert_eq!(inbound.adapter("betterstack", "application/json", bytes(&base), &[("authorization", wrong)]).await.status, 401);

    let r = send(base.clone()).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "ActiveRecord::RecordNotFound: Couldn't find User with 'id'=999");
    assert_eq!((issue["priority"].as_i64(), issue["label_ids"].clone()), (Some(2), json!(["bug"])));
    let d = issue["description"].as_str().unwrap();
    for part in ["**Application:** Backend API", "**Environment:** production", "**Call site:** `UsersController#show` in app/controllers/users_controller.rb"] {
        assert!(d.contains(part), "{part:?} in {d}");
    }
    assert!(links(&s, "TNG-1").contains(&("Better Stack error".into(), "https://errors.betterstack.test/team/12345/errors/a1b2c3d4e5?s=4821".into())));

    // Threshold reached: the same error, nothing changes. A spike makes it urgent.
    assert_eq!(send(event("threshold", json!({"notify_threshold": 100}))).await.body["transition"], Value::Null);
    assert_eq!(send(event("spike", json!({}))).await.body["updated"], json!(["priority"]));
    assert_eq!(s.issue("TNG-1")["priority"], 1);
    // Resolved, reoccurred, ignored.
    assert_eq!(send(event("resolved", json!({}))).await.body["transition"], "resolved");
    assert_eq!(state_type(&s, "TNG-1"), "completed");
    let r = send(event("reoccurred", json!({"previous_state": "resolved"}))).await;
    assert_eq!(r.body["transition"], "reopened", "{}", r.body);
    assert_eq!(comments(&s, "TNG-1").last().unwrap(), "The error came back in Better Stack (it was resolved).");
    assert_eq!(send(event("ignored", json!({}))).await.body["transition"], "canceled");
    assert_eq!(state_type(&s, "TNG-1"), "canceled");
    // A release webhook files nothing; an error never seen that is already resolved is skipped.
    let release = json!({"data": {"id": "5567", "type": "release", "attributes": {"event": "new_release", "release_ref": "v1.2.3"}}});
    assert!(send(release).await.body["skipped"].is_string());
    let mut unseen = event("resolved", json!({}));
    unseen["data"]["id"] = json!("zz99");
    assert!(send(unseen).await.body["skipped"].is_string());
    assert_eq!(s.issue_count(), 1);

    // A custom request body template ($ERROR_MESSAGE pasted raw) with a quote and a line break
    // in the message is still read.
    let custom = "{\"data\": {\"id\": \"f00d\", \"type\": \"error\", \"attributes\": {\"event\": \"new_error\", \"error_type\": \"KeyError\", \"error_message\": \"missing \"user\"\nin payload\"}}}";
    let r = inbound.adapter("betterstack", "application/json", custom.as_bytes().to_vec(), &basic).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(s.issue("TNG-2")["title"], "KeyError: missing \"user\"");
    assert!(s.issue("TNG-2")["description"].as_str().unwrap().contains("**Error:** KeyError: missing \"user\"\nin payload"));
}

/// Better Stack's AI SRE investigates an incident and works on the tracker through its API:
/// it finds the issue the incident filed, reads it with its links, posts its findings as a
/// comment, files the fix it recommends as a related issue with a link back to its chat, and
/// on a second run updates that issue instead of filing it again. As an OAuth app (PKCE).
#[tokio::test]
async fn dir_329_betterstack_ai_sre_findings() {
    let s = Server::start().await;
    // The incident, filed by the Better Stack incident webhook (connector mode).
    let inbound = s.inbound(json!({"label": "Better Stack"})).await;
    let r = inbound.adapter("betterstack", "application/json", bytes(&fixture_json("alerts/betterstack-incident.json")), &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);

    let app = s.oauth_app("Better Stack AI SRE").await;
    let sre = app.authorize_pkce("read,write").await;
    let fix_title = "Restore the eu-west load balancer health check";
    for run in 0..2 {
        // Find the incident's issue and read it, links included.
        let d = sre.ok("query($t: String!) { searchIssues(term: $t, first: 10) { nodes { id identifier title } } }", json!({"t": "api.example.test"})).await;
        let found = d["searchIssues"]["nodes"].as_array().unwrap().clone();
        assert_eq!(found.len(), 1, "{found:?}");
        let incident = found[0]["id"].as_str().unwrap().to_string();
        let d = sre.ok("query($id: String!) { issue(id: $id) { identifier description priority attachments { nodes { title url } } } }", json!({"id": incident})).await;
        assert!(d["issue"]["description"].as_str().unwrap().contains("**Cause:** Status 503"));
        let urls: Vec<String> = d["issue"]["attachments"]["nodes"].as_array().unwrap().iter().map(|a| a["url"].as_str().unwrap().to_string()).collect();
        assert!(urls.contains(&"https://uptime.betterstack.test/files/screenshots/88123401.png".to_string()), "{urls:?}");

        // The recommended fix: filed once, updated on the second run.
        let existing = sre.ok("query($t: String!) { searchIssues(term: $t, first: 10) { nodes { id identifier } } }", json!({"t": fix_title})).await;
        let fix = match existing["searchIssues"]["nodes"].as_array().unwrap().first() {
            Some(f) => {
                assert_eq!(run, 1);
                let d = sre.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success issue { id identifier priority } } }", json!({"id": f["id"], "i": {"priority": 1}})).await;
                d["issueUpdate"]["issue"].clone()
            }
            None => {
                assert_eq!(run, 0);
                let fix = sre
                    .create_issue(json!({"teamId": s.team, "title": fix_title, "priority": 2, "description": "The 11:58 deploy removed the health check path from the eu-west target group.\n\nFound by Better Stack AI SRE."}))
                    .await;
                sre.ok("mutation($i: IssueRelationCreateInput!) { issueRelationCreate(input: $i) { success } }", json!({"i": {"issueId": fix["id"], "relatedIssueId": incident, "type": "related"}})).await;
                sre.ok("mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success } }", json!({"i": {"issueId": fix["id"], "title": "AI SRE investigation", "url": "https://betterstack.test/team/1/ai-sre/chats/42"}})).await;
                sre.ok(
                    "mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }",
                    json!({"i": {"issueId": incident, "body": format!("AI SRE findings: the eu-west load balancer lost its health check after the 11:58 deploy. Fix: {}.", fix["identifier"].as_str().unwrap())}}),
                )
                .await;
                fix
            }
        };
        assert_eq!(fix["identifier"], "TNG-2");
    }
    assert_eq!(s.issue_count(), 2);
    let fix = s.issue("TNG-2");
    assert_eq!(fix["priority"], 1, "the second run raised it");
    let c = comments(&s, "TNG-1");
    assert_eq!(c.len(), 1);
    assert!(c[0].starts_with("AI SRE findings:") && c[0].ends_with("Fix: TNG-2."), "{}", c[0]);
    assert!(links(&s, "TNG-2").contains(&("AI SRE investigation".into(), "https://betterstack.test/team/1/ai-sre/chats/42".into())));
    let incident_id = s.issue("TNG-1")["id"].as_str().unwrap().to_string();
    let related: i64 = s.store.with_conn(|c| {
        c.query_row("SELECT COUNT(*) FROM issue_relations WHERE issue_id = ?1 AND related_issue_id = ?2", [fix["id"].as_str().unwrap(), incident_id.as_str()], |r| r.get(0)).unwrap()
    });
    assert_eq!(related, 1);
}
