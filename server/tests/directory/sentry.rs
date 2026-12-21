//! Sentry as a native integration (INT-41 to INT-44): Sentry's side is played the way Sentry's
//! integration platform calls an integration (signed UI component requests and webhooks, with the
//! documented bodies), and Sentry's REST API is the local mock in `monitoring_kit.rs`.

use crate::kit::*;
use crate::monitoring_kit::{self as mk, SENTRY_SECRET, SENTRY_TOKEN, connect, move_to, records, write_back};
use serde_json::{Value, json};

struct Sentry {
    s: Server,
    mock: mk::Mock,
    /// SEC: a private team with SEC-1.
    sec_issue: String,
}

async fn setup() -> Sentry {
    let s = Server::start().await;
    let mock = mk::start().await;
    tangent_server::monitoring::writeback::start(&s.store);
    let (sec, _) = tangent_server::seed::create_team(&s.store, &s.admin, "SEC", "Security", "#f00").unwrap();
    s.native(&[m("teams", &sec, "update", json!({"private": true}))]);
    s.native(&[m("issues", "sec1", "create", json!({"team_id": sec, "title": "Rotate the signing key"}))]);
    s.native(&[m("team_members", "tm-sam", "create", json!({"team_id": s.team, "user_id": s.sam}))]);
    let (status, body) = connect(&s, "sentry", json!({"organization": "acme", "client_secret": SENTRY_SECRET, "token": SENTRY_TOKEN, "api_url": format!("{}/sentry", mock.base)})).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["connection"]["account"], "acme");
    assert!(!body.to_string().contains(SENTRY_SECRET) && !body.to_string().contains(SENTRY_TOKEN), "{body}");
    Sentry { s, mock, sec_issue: "sec1".into() }
}

impl Sentry {
    /// A UI component POST, signed as Sentry signs it (`Sentry-App-Signature` over the body).
    async fn component(&self, path: &str, body: Value) -> (u16, Value) {
        let b = body.to_string();
        let res = self.s.http.post(format!("{}{path}", self.s.base)).header("content-type", "application/json").header("sentry-app-signature", hmac(SENTRY_SECRET, b.as_bytes()).0).body(b).send().await.unwrap();
        let status = res.status().as_u16();
        (status, body_json(res).await)
    }

    /// A select field's options request: a GET signed over the empty string.
    async fn options(&self, kind: &str, query: &str) -> (u16, Value) {
        let res = self
            .s
            .http
            .get(format!("{}/api/sentry/options/{kind}?installationId=inst-1&projectSlug=billing&{query}", self.s.base))
            .header("sentry-app-signature", hmac(SENTRY_SECRET, b"").0)
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        (status, body_json(res).await)
    }

    async fn webhook(&self, resource: &str, body: &Value) -> (u16, Value) {
        let b = body.to_string();
        let res = self
            .s
            .http
            .post(format!("{}/api/sentry/webhook", self.s.base))
            .header("content-type", "application/json")
            .header("sentry-hook-resource", resource)
            .header("sentry-hook-signature", hmac(SENTRY_SECRET, b.as_bytes()).0)
            .body(b)
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        (status, body_json(res).await)
    }
}

fn create_body(team: &str, extra: Value) -> Value {
    let mut b = json!({
        "fields": {"title": "ZeroDivisionError: division by zero", "description": "Raised in compute_tax.", "team": team},
        "installationId": "inst-1", "issueId": "1170820242", "webUrl": "https://acme.sentry.io/issues/1170820242/",
        "project": {"slug": "billing", "id": "5"}, "actor": {"type": "user", "name": "Lee Park", "id": "9"},
    });
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        b["fields"][k] = v;
    }
    b
}

/// INT-41: from a Sentry issue's sidebar, file an issue pre-filled with the error's details,
/// into public teams only.
#[tokio::test]
async fn int_41_sentry_create_issue_prefilled_public_teams_only() {
    let t = setup().await;
    let s = &t.s;
    // The schema Sentry's integration takes: the create form defaults title and description
    // to the Sentry issue's.
    let schema: Value = body_json(s.http.get(format!("{}/api/sentry/schema", s.base)).send().await.unwrap()).await;
    let create = &schema["elements"][0]["create"];
    assert_eq!(create["required_fields"][0]["default"], "issue.title");
    assert_eq!(create["optional_fields"][0]["default"], "issue.description");
    assert_eq!(schema["elements"][1]["type"], "alert-rule-action");

    // The team picker lists public teams only; unsigned requests are refused.
    let (status, teams) = t.options("teams", "").await;
    assert_eq!(status, 200, "{teams}");
    let labels: Vec<&str> = teams.as_array().unwrap().iter().map(|t| t["label"].as_str().unwrap()).collect();
    assert_eq!(labels, vec!["Tangent (TNG)"]);
    assert_eq!(s.http.get(format!("{}/api/sentry/options/teams", s.base)).send().await.unwrap().status(), 401);
    let (_, members) = t.options("members", &format!("dependentData={}", urlencode(&json!({"team": s.team}).to_string()))).await;
    assert!(members.as_array().unwrap().iter().any(|m| m["label"] == "Sam Lee"), "{members}");

    // A private team is refused with a message Sentry shows.
    let sec: String = s.store.with_conn(|c| c.query_row("SELECT id FROM teams WHERE key = 'SEC'", [], |r| r.get(0)).unwrap());
    let (status, body) = t.component("/api/sentry/issue-link/create", create_body(&sec, json!({}))).await;
    assert_eq!(status, 400);
    assert!(body["message"].as_str().unwrap().contains("public team"), "{body}");
    let mut forged = create_body(&s.team, json!({}));
    let res = s.http.post(format!("{}/api/sentry/issue-link/create", s.base)).header("sentry-app-signature", "00").body(forged.to_string()).send().await.unwrap();
    assert_eq!(res.status(), 401);
    forged["installationId"] = json!("inst-1");

    let (status, body) = t.component("/api/sentry/issue-link/create", create_body(&s.team, json!({"assignee": s.sam, "priority": "2"}))).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body, json!({"webUrl": format!("{}/issue/TNG-1", s.base), "project": "TNG", "identifier": "1"}));
    let issue = s.issue("TNG-1");
    assert_eq!((issue["title"].as_str(), issue["priority"].as_i64(), issue["assignee_id"].as_str()), (Some("ZeroDivisionError: division by zero"), Some(2), Some(s.sam.as_str())));
    let d = issue["description"].as_str().unwrap();
    for part in ["Raised in compute_tax.", "**Culprit:** billing.tasks in compute_tax", "**Events:** 214", "**Users:** 31", "**Project:** billing", "[BILLING-7](https://acme.sentry.io/issues/1170820242/)", "Filed from Sentry by Lee Park."] {
        assert!(d.contains(part), "{part} missing from {d}");
    }
    assert_eq!(issue["creator_id"], "system-sentry");
    assert_eq!(records(s, "TNG-1"), vec![("sentry".into(), "1170820242".into(), "https://acme.sentry.io/issues/1170820242/".into())]);
    // Another installation can't use this workspace's integration.
    let mut other = create_body(&s.team, json!({}));
    other["installationId"] = json!("inst-2");
    assert_eq!(t.component("/api/sentry/issue-link/create", other).await.0, 403);
}

fn urlencode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// INT-42: link a Sentry issue to an existing issue found by searching, and remove the link from
/// the issue (which removes it in Sentry too).
#[tokio::test]
async fn int_42_sentry_link_by_search_and_remove() {
    let t = setup().await;
    let s = &t.s;
    s.native(&[m("issues", "i1", "create", json!({"team_id": s.team, "title": "Tax totals are wrong"}))]);
    s.native(&[m("issues", "i2", "create", json!({"team_id": s.team, "title": "Billing crashes on empty invoices"}))]);

    // Search by identifier and by title; the private team's issue never shows.
    let (_, by_id) = t.options("issues", "query=TNG-2").await;
    assert_eq!(by_id[0]["label"], "TNG-2 Billing crashes on empty invoices", "{by_id}");
    let (_, by_title) = t.options("issues", "query=signing").await;
    assert_eq!(by_title, json!([]), "SEC-1 is private");
    let (_, by_words) = t.options("issues", "query=invoices").await;
    assert!(by_words.as_array().unwrap().iter().any(|o| o["value"] == "i2"), "{by_words}");

    let mut body = create_body(&s.team, json!({}));
    body["fields"] = json!({"issue": "i2"});
    let (status, linked) = t.component("/api/sentry/issue-link/link", body.clone()).await;
    assert_eq!(status, 200, "{linked}");
    assert_eq!(linked["identifier"], "2");
    assert_eq!(records(s, "TNG-2")[0].1, "1170820242");
    let att = s.attachments("i2")[0]["id"].as_str().unwrap().to_string();
    assert_eq!(s.attachments("i2")[0]["title"], "ZeroDivisionError: division by zero");
    body["fields"] = json!({"issue": t.sec_issue});
    assert_eq!(t.component("/api/sentry/issue-link/link", body).await.0, 404);

    // Removed from the issue in Tangent: removed from Sentry's Linked Issues.
    t.mock.clear();
    s.native(&[m("attachments", &att, "delete", json!({}))]);
    write_back(s).await;
    assert!(t.mock.find("DELETE", "/sentry/api/0/sentry-app-installations/inst-1/external-issues/89/").is_some(), "{:?}", t.mock.writes());

    // A Sentry URL pasted on an issue in Tangent is linked in Sentry; removing it unlinks it.
    t.mock.clear();
    s.native(&[m("attachments", "a1", "create", json!({"issue_id": "i1", "kind": "link", "title": "Sentry", "url": "https://acme.sentry.io/issues/1170820242/?project=5"}))]);
    write_back(s).await;
    let post = t.mock.find("POST", "/sentry/api/0/sentry-app-installations/inst-1/external-issues/").expect("link in Sentry");
    assert_eq!(post.body, json!({"issueId": 1170820242i64, "webUrl": format!("{}/issue/TNG-1", s.base), "project": "TNG", "identifier": "1"}));
    s.native(&[m("attachments", "a1", "delete", json!({}))]);
    write_back(s).await;
    assert!(t.mock.find("DELETE", "/sentry/api/0/sentry-app-installations/inst-1/external-issues/77/").is_some(), "{:?}", t.mock.writes());
}

/// INT-43: completing the issue resolves linked Sentry issues; assignee changes follow when
/// emails match. Private teams write nothing.
#[tokio::test]
async fn int_43_sentry_resolve_and_assignee_sync() {
    let t = setup().await;
    let s = &t.s;
    let (status, _) = t.component("/api/sentry/issue-link/create", create_body(&s.team, json!({}))).await;
    assert_eq!(status, 201);
    write_back(s).await;
    t.mock.clear();
    let id = s.issue("TNG-1")["id"].as_str().unwrap().to_string();
    let issue_path = "/sentry/api/0/organizations/acme/issues/1170820242/";

    // Sam has the same email in Sentry: assigned there as user:42.
    s.native(&[m("issues", &id, "update", json!({"assignee_id": s.sam}))]);
    write_back(s).await;
    assert_eq!(t.mock.find("PUT", issue_path).expect("assign").body, json!({"assignedTo": "user:42"}));
    // Ada has no Sentry account with her email: nothing changes there.
    t.mock.clear();
    s.native(&[m("issues", &id, "update", json!({"assignee_id": s.admin}))]);
    write_back(s).await;
    assert!(t.mock.find("PUT", issue_path).is_none(), "{:?}", t.mock.writes());
    s.native(&[m("issues", &id, "update", json!({"assignee_id": null}))]);
    write_back(s).await;
    assert_eq!(t.mock.find("PUT", issue_path).expect("unassign").body, json!({"assignedTo": ""}));

    // Completed: resolved in Sentry. Reopening resolves nothing.
    t.mock.clear();
    move_to(s, "TNG-1", "completed");
    write_back(s).await;
    assert_eq!(t.mock.writes(), vec![format!(r#"PUT {issue_path} {{"status":"resolved"}}"#)]);
    t.mock.clear();
    move_to(s, "TNG-1", "unstarted");
    write_back(s).await;
    assert!(t.mock.writes().is_empty(), "{:?}", t.mock.writes());

    // The team turns private: its connection stops working.
    s.native(&[m("teams", &s.team, "update", json!({"private": true}))]);
    move_to(s, "TNG-1", "completed");
    write_back(s).await;
    assert!(t.mock.writes().is_empty(), "{:?}", t.mock.writes());
}

/// INT-44: Sentry alert rules (issue/event and metric) open issues automatically; the rule's
/// settings are checked when it is saved.
#[tokio::test]
async fn int_44_sentry_alert_rules_open_issues() {
    let t = setup().await;
    let s = &t.s;
    let sec: String = s.store.with_conn(|c| c.query_row("SELECT id FROM teams WHERE key = 'SEC'", [], |r| r.get(0)).unwrap());
    let (status, body) = t.component("/api/sentry/alert-rule-action", json!({"fields": [{"name": "team", "value": sec}], "installationId": "inst-1"})).await;
    assert_eq!(status, 400);
    assert!(body["message"].as_str().unwrap().contains("public team"), "{body}");
    let (status, _) = t.component("/api/sentry/alert-rule-action", json!({"fields": [{"name": "team", "value": "TNG"}, {"name": "priority", "value": "2"}], "installationId": "inst-1"})).await;
    assert_eq!(status, 200);

    // An issue alert fires: one issue per Sentry issue.
    let event = fixture_json("monitoring/sentry-event-alert.json");
    let res = s.http.post(format!("{}/api/sentry/webhook", s.base)).header("sentry-hook-resource", "event_alert").header("sentry-hook-signature", "00").body(event.to_string()).send().await.unwrap();
    assert_eq!(res.status(), 401);
    let (status, body) = t.webhook("event_alert", &event).await;
    assert_eq!(status, 201, "{body}");
    let issue = s.issue("TNG-1");
    assert_eq!((issue["title"].as_str(), issue["priority"].as_i64()), (Some("ZeroDivisionError: division by zero"), Some(2)));
    let d = issue["description"].as_str().unwrap();
    assert!(d.contains("**Culprit:** billing.tasks in compute_tax") && d.contains("**Alert:** New errors in billing") && d.contains("[Sentry issue](https://acme.sentry.io/issues/1170820242/)"), "{d}");
    assert_eq!(records(s, "TNG-1")[0].1, "1170820242");
    let (status, again) = t.webhook("event_alert", &event).await;
    assert_eq!((status, again["skipped"].is_string()), (200, true), "{again}");
    assert_eq!(s.issue_count(), 2, "TNG-1 plus SEC-1");

    // A metric alert goes critical: the trigger's own settings file it.
    let metric = fixture_json("monitoring/sentry-metric-alert.json");
    let (status, body) = t.webhook("metric_alert", &metric).await;
    assert_eq!(status, 201, "{body}");
    let issue = s.issue("TNG-2");
    assert_eq!((issue["title"].as_str(), issue["priority"].as_i64()), (Some("Critical: Error spike in checkout"), Some(1)));
    assert!(issue["description"].as_str().unwrap().contains("1000 events in the last 10 minutes"));
    // Completing a metric-alert issue resolves nothing in Sentry (it is not a Sentry issue).
    t.mock.clear();
    move_to(s, "TNG-2", "completed");
    write_back(s).await;
    assert!(t.mock.writes().is_empty(), "{:?}", t.mock.writes());
}

/// A public Sentry integration: the install webhook's code is traded for a token, which the
/// write-back then uses; uninstalling forgets it.
#[tokio::test]
async fn sentry_public_integration_install_trades_the_code_for_a_token() {
    let s = Server::start().await;
    let mock = mk::start().await;
    let (status, body) = connect(&s, "sentry", json!({"organization": "acme", "client_secret": SENTRY_SECRET, "client_id": "pub-client", "api_url": format!("{}/sentry", mock.base)})).await;
    assert_eq!(status, 201, "{body}");
    let t = Sentry { s, mock, sec_issue: String::new() };
    let install = json!({"action": "created", "installation": {"uuid": "inst-9"}, "data": {"installation": {"uuid": "inst-9", "code": "grant-code", "organization": {"slug": "acme"}}}});
    let (status, body) = t.webhook("installation", &install).await;
    assert_eq!(status, 200, "{body}");
    let grant = t.mock.find("POST", "/sentry/api/0/sentry-app-installations/inst-9/authorizations/").expect("token exchange");
    assert_eq!(grant.body, json!({"grant_type": "authorization_code", "code": "grant-code", "client_id": "pub-client", "client_secret": SENTRY_SECRET}));
    let (_, creds) = tangent_server::monitoring::credentials(&t.s.store, tangent_server::monitoring::Vendor::Sentry).unwrap();
    assert_eq!((creds["installation_id"].as_str(), creds["token"].as_str()), (Some("inst-9"), Some(SENTRY_TOKEN)));
    let (status, _) = t.webhook("installation", &json!({"action": "deleted", "installation": {"uuid": "inst-9"}, "data": {"installation": {"uuid": "inst-9"}}})).await;
    assert_eq!(status, 200);
    let (_, creds) = tangent_server::monitoring::credentials(&t.s.store, tangent_server::monitoring::Vendor::Sentry).unwrap();
    assert!(creds["token"].is_null() && creds["installation_id"].is_null(), "{creds}");
}

/// Wave 24 fix: a public integration's client secret is shared by every organization that
/// installs it, so `installation.created` is bound to the connected organization and to the
/// install the admin started by connecting; another organization's install (or uninstall)
/// changes nothing.
#[tokio::test]
async fn sentry_installs_are_bound_to_the_connected_organization_and_the_pending_install() {
    let s = Server::start().await;
    let mock = mk::start().await;
    let (status, body) = connect(&s, "sentry", json!({"organization": "acme", "client_secret": SENTRY_SECRET, "client_id": "pub-client", "api_url": format!("{}/sentry", mock.base)})).await;
    assert_eq!(status, 201, "{body}");
    let t = Sentry { s, mock, sec_issue: String::new() };
    let creds = |t: &Sentry| tangent_server::monitoring::credentials(&t.s.store, tangent_server::monitoring::Vendor::Sentry).unwrap().1;
    let install = |uuid: &str, org: &str| json!({"action": "created", "installation": {"uuid": uuid}, "data": {"installation": {"uuid": uuid, "code": "grant-code", "organization": {"slug": org}}}});

    // Another organization installs the same public integration: refused, nothing traded.
    let (status, body) = t.webhook("installation", &install("inst-evil", "evil")).await;
    assert_eq!(status, 403, "{body}");
    assert!(t.mock.find("POST", "/sentry/api/0/sentry-app-installations/inst-evil/authorizations/").is_none());
    assert!(creds(&t)["installation_id"].is_null(), "{}", creds(&t));
    // Its sidebar requests are refused too (no installation of this workspace yet).
    let res = t.s.http.get(format!("{}/api/sentry/options/teams?installationId=inst-evil", t.s.base)).header("sentry-app-signature", hmac(SENTRY_SECRET, b"").0).send().await.unwrap();
    assert_eq!(res.status(), 403);
    assert!(creds(&t)["installation_id"].is_null(), "{}", creds(&t));

    // The connected organization's install, which the admin started: accepted.
    let (status, body) = t.webhook("installation", &install("inst-9", "acme")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!((creds(&t)["installation_id"].as_str(), creds(&t)["token"].as_str()), (Some("inst-9"), Some(SENTRY_TOKEN)));
    // A second install (or a replay for another uuid) can't replace it, nor can its uninstall.
    let (status, _) = t.webhook("installation", &install("inst-10", "acme")).await;
    assert_eq!(status, 409);
    let (status, _) = t.webhook("installation", &json!({"action": "deleted", "installation": {"uuid": "inst-10"}, "data": {"installation": {"uuid": "inst-10", "organization": {"slug": "evil"}}}})).await;
    assert_eq!(status, 403);
    assert_eq!((creds(&t)["installation_id"].as_str(), creds(&t)["token"].as_str()), (Some("inst-9"), Some(SENTRY_TOKEN)));

    // Uninstalled: a new install needs the admin to connect again first.
    let (status, _) = t.webhook("installation", &json!({"action": "deleted", "installation": {"uuid": "inst-9"}, "data": {"installation": {"uuid": "inst-9"}}})).await;
    assert_eq!(status, 200);
    let (status, body) = t.webhook("installation", &install("inst-11", "acme")).await;
    assert_eq!(status, 403, "{body}");
    let (status, _) = connect(&t.s, "sentry", json!({"organization": "acme", "client_secret": SENTRY_SECRET, "client_id": "pub-client", "api_url": format!("{}/sentry", t.mock.base)})).await;
    assert_eq!(status, 201);
    let (status, body) = t.webhook("installation", &install("inst-11", "acme")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(creds(&t)["installation_id"].as_str(), Some("inst-11"));
}

/// Wave 24 fix: `sentry` and `monitoring` are connector ids. A request that claims one is an
/// ordinary write (here: a pasted Sentry link that is then linked in Sentry like any other),
/// while the connectors' own writes keep their names.
#[tokio::test]
async fn a_request_claiming_sentry_or_monitoring_is_an_ordinary_write() {
    let t = setup().await;
    let s = &t.s;
    for client in ["sentry", "monitoring"] {
        assert!(tangent_server::store::reserved_client_id(client), "{client}");
    }
    let (status, _) = t.component("/api/sentry/issue-link/create", create_body(&s.team, json!({}))).await;
    assert_eq!(status, 201);
    let tng1 = s.issue("TNG-1")["id"].as_str().unwrap().to_string();
    let client_of = |entity: &str, id: &str| -> Option<String> {
        s.store.with_conn(|c| c.query_row("SELECT client_id FROM ops WHERE entity = ?1 AND entity_id = ?2 ORDER BY seq DESC LIMIT 1", [entity, id], |r| r.get(0))).unwrap()
    };
    assert_eq!(client_of("issues", &tng1).as_deref(), Some("sentry"), "Sentry's own issue");
    write_back(s).await;
    t.mock.clear();

    s.native(&[m("issues", "i2", "create", json!({"team_id": s.team, "title": "Billing crashes on empty invoices"}))]);
    let paste = json!({"client_id": "sentry", "mutations": [{"entity": "attachments", "id": "p1", "kind": "create", "data": {"issue_id": "i2", "kind": "link", "title": "Sentry", "url": "https://acme.sentry.io/issues/1170820250/"}}]});
    let res = s.http.post(format!("{}/api/mutate", s.base)).header("content-type", "application/json").bearer_auth(&s.token).body(paste.to_string()).send().await.unwrap();
    assert!(res.status().is_success());
    assert_eq!(client_of("attachments", "p1"), None, "a request's `sentry` is dropped");
    write_back(s).await;
    let post = t.mock.find("POST", "/sentry/api/0/sentry-app-installations/inst-1/external-issues/").expect("linked in Sentry like any pasted link");
    assert_eq!(post.body["issueId"], 1170820250i64);
    let claim = json!({"client_id": "monitoring", "mutations": [{"entity": "issues", "id": "i3", "kind": "create", "data": {"team_id": s.team, "title": "Claims monitoring"}}]});
    let res = s.http.post(format!("{}/api/mutate", s.base)).header("content-type", "application/json").bearer_auth(&s.token).body(claim.to_string()).send().await.unwrap();
    assert!(res.status().is_success());
    assert_eq!(client_of("issues", "i3"), None);

    // The monitoring connector's own link keeps its name (it adopts the inbound address's plain
    // link to the same URL as the record).
    let (status, _) = connect(s, "rollbar", json!({"access_token": "rb-key", "api_url": format!("{}/rb", t.mock.base)})).await;
    assert_eq!(status, 201);
    let inbound = s.inbound(json!({"label": "Rollbar", "signing_secret": "rb-shared"})).await;
    let r = inbound.adapter("rollbar", "application/json", fixture_json("monitoring/rollbar-new-item.json").to_string().into_bytes(), &[("x-tangent-secret", "rb-shared".into())]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue(r.body["identifier"].as_str().unwrap())["id"].as_str().unwrap().to_string();
    let att = s.attachments(&issue).iter().find(|a| a["source"] == "rollbar").unwrap()["id"].as_str().unwrap().to_string();
    assert_eq!(client_of("attachments", &att).as_deref(), Some("monitoring"));
}

/// Wave 24 fixes: removing a Sentry link from an issue in a team that turned private tells
/// Sentry nothing (like the other write-backs), and "N linked issues" counts issues, not links.
#[tokio::test]
async fn sentry_unlink_in_a_private_team_sends_nothing_and_counts_issues() {
    let t = setup().await;
    let s = &t.s;
    let (status, _) = t.component("/api/sentry/issue-link/create", create_body(&s.team, json!({}))).await;
    assert_eq!(status, 201);
    // A second Sentry issue on the same Tangent issue: a pasted URL, linked in Sentry.
    let tng1 = s.issue("TNG-1")["id"].as_str().unwrap().to_string();
    s.native(&[m("attachments", "p2", "create", json!({"issue_id": tng1, "kind": "link", "title": "Sentry", "url": "https://acme.sentry.io/issues/1170820250/"}))]);
    write_back(s).await;
    assert!(t.mock.find("POST", "/sentry/api/0/sentry-app-installations/inst-1/external-issues/").is_some(), "{:?}", t.mock.writes());
    let listed: Value = body_json(s.http.get(format!("{}/api/monitoring", s.base)).bearer_auth(&s.token).send().await.unwrap()).await;
    let sentry = listed["vendors"].as_array().unwrap().iter().find(|v| v["id"] == "sentry").unwrap().clone();
    assert_eq!(sentry["links"], 1, "two links on one issue: one linked issue");
    // A pasted URL from another Sentry organization: the same number there is another issue.
    t.mock.clear();
    s.native(&[m("attachments", "p3", "create", json!({"issue_id": tng1, "kind": "link", "title": "Sentry", "url": "https://other.sentry.io/issues/1170820242/"}))]);
    write_back(s).await;
    assert!(t.mock.writes().is_empty(), "{:?}", t.mock.writes());

    // The team turns private; the pasted link is removed: Sentry hears nothing.
    t.mock.clear();
    s.native(&[m("teams", &s.team, "update", json!({"private": true}))]);
    s.native(&[m("attachments", "p2", "delete", json!({}))]);
    write_back(s).await;
    assert!(t.mock.writes().is_empty(), "{:?}", t.mock.writes());
}
