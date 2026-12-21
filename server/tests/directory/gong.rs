//! Gong call intake (INT-81, INT-82), against a local mock of Gong's API (`fixtures/gong/`) and a
//! stub model (a Messages-compatible endpoint that answers canned findings per call). Neither a
//! real Gong account nor a real model is contacted.

use crate::kit::*;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use base64::Engine;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub const KEY: &str = "gong-key";
pub const SECRET: &str = "gong-secret";

/// What the mock Gong saw: `(method path, query or body)`.
#[derive(Clone, Default)]
pub struct Gong {
    pub calls: Arc<Mutex<Vec<(String, Value)>>>,
    /// Answer 401 to everything (a revoked key).
    pub revoked: Arc<Mutex<bool>>,
    pub data: Arc<Value>,
}

fn authed(g: &Gong, h: &HeaderMap) -> bool {
    let want = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{KEY}:{SECRET}")));
    !*g.revoked.lock().unwrap() && h.get("authorization").and_then(|v| v.to_str().ok()) == Some(want.as_str())
}

fn refused() -> axum::response::Response {
    // The body must never reach Tangent's users.
    (StatusCode::UNAUTHORIZED, "SECRET-LEAK: internal gong detail").into_response()
}

/// Start the mock Gong API with `fixtures/gong/calls.json`.
pub async fn mock_gong() -> (String, Gong) {
    let g = Gong { data: Arc::new(fixture_json("gong/calls.json")), ..Default::default() };
    let app = Router::new()
        .route(
            "/v2/workspaces",
            get(|State(g): State<Gong>, h: HeaderMap| async move {
                if !authed(&g, &h) {
                    return refused();
                }
                axum::Json(json!({"workspaces": [{"id": "ws1", "name": "Acme Sales", "description": ""}]})).into_response()
            }),
        )
        .route(
            "/v2/calls",
            get(|State(g): State<Gong>, h: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                g.calls.lock().unwrap().push(("GET /v2/calls".into(), json!(q)));
                if !authed(&g, &h) {
                    return refused();
                }
                // Two pages: the cursor brings the rest.
                let all = g.data["calls"].as_array().cloned().unwrap_or_default();
                let from = q.get("fromDateTime").cloned().unwrap_or_default();
                let to = q.get("toDateTime").cloned().unwrap_or_default();
                let all: Vec<Value> = all.into_iter().filter(|c| { let t = c["started"].as_str().unwrap_or_default(); t >= from.as_str() && t <= to.as_str() }).collect();
                if all.is_empty() {
                    return (StatusCode::NOT_FOUND, "No calls found corresponding to the provided filters").into_response();
                }
                let (page, cursor) = if q.get("cursor").map(String::as_str) == Some("page2") { (all[3.min(all.len())..].to_vec(), Value::Null) } else { (all[..3.min(all.len())].to_vec(), if all.len() > 3 { json!("page2") } else { Value::Null }) };
                axum::Json(json!({"requestId": "r1", "records": {"totalRecords": all.len(), "currentPageSize": page.len(), "currentPageNumber": 0, "cursor": cursor}, "calls": page})).into_response()
            }),
        )
        .route(
            "/v2/calls/extensive",
            post(|State(g): State<Gong>, h: HeaderMap, body: String| async move {
                let b: Value = serde_json::from_str(&body).unwrap_or_default();
                g.calls.lock().unwrap().push(("POST /v2/calls/extensive".into(), b.clone()));
                if !authed(&g, &h) {
                    return refused();
                }
                let ids: Vec<String> = b["filter"]["callIds"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
                let calls: Vec<Value> = ids.iter().map(|id| json!({"metaData": {"id": id}, "parties": g.data["parties"][id]})).collect();
                axum::Json(json!({"calls": calls})).into_response()
            }),
        )
        .route(
            "/v2/calls/transcript",
            post(|State(g): State<Gong>, h: HeaderMap, body: String| async move {
                let b: Value = serde_json::from_str(&body).unwrap_or_default();
                g.calls.lock().unwrap().push(("POST /v2/calls/transcript".into(), b.clone()));
                if !authed(&g, &h) {
                    return refused();
                }
                let ids: Vec<String> = b["filter"]["callIds"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
                let t: Vec<Value> = ids.iter().map(|id| json!({"callId": id, "transcript": g.data["transcripts"][id]})).collect();
                axum::Json(json!({"callTranscripts": t})).into_response()
            }),
        )
        .with_state(g.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), g)
}

/// The stub model: a Messages-compatible endpoint. It answers the findings in
/// `fixtures/gong/findings.json` for whichever call title the prompt names, and records prompts.
pub async fn stub_model(findings: Value) -> (String, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let app = Router::new().fallback(move |body: String| {
        let s2 = s2.clone();
        let findings = findings.clone();
        async move {
            s2.lock().unwrap().push(body.clone());
            let answer = findings
                .as_object()
                .into_iter()
                .flatten()
                .find(|(title, _)| body.contains(&format!("Call: {title}")))
                .map(|(_, f)| f.clone())
                .unwrap_or(json!({"findings": []}));
            axum::Json(json!({"content": [{"type": "text", "text": format!("Here are the findings:\n{answer}")}], "usage": {"input_tokens": 900, "output_tokens": 300}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

/// A call to Tangent's native API as Ada: `(status, body)`.
pub async fn native(s: &Server, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut req = s.http.request(method.parse().unwrap(), format!("{}{path}", s.base)).bearer_auth(&s.token);
    if let Some(b) = body {
        req = req.header("content-type", "application/json").body(b.to_string());
    }
    let res = req.send().await.unwrap();
    let status = res.status().as_u16();
    (status, body_json(res).await)
}

/// Tangent with a mock Gong and a stub model connected; settings left to the test.
pub async fn setup() -> (Server, Gong, String, Arc<Mutex<Vec<String>>>) {
    let s = Server::start().await;
    tangent_server::auth::set_role(&s.store, &s.admin, "owner").unwrap();
    tangent_server::auth::set_role(&s.store, &s.sam, "member").unwrap();
    // Intake goes on at 2030-01-15 00:00; polls happen the next day.
    s.store.set_now(Some(tangent_server::time::parse_ts("2030-01-15T00:00:00Z").unwrap()));
    let (gong, g) = mock_gong().await;
    let (model, prompts) = stub_model(fixture_json("gong/findings.json")).await;
    let (st, b) = native(&s, "POST", "/api/ai/providers", Some(json!({"kind": "anthropic", "api_key": "sk-test", "base_url": model}))).await;
    assert!(st < 300, "{b}");
    (s, g, gong, prompts)
}

/// Move the store clock to 2030-01-16, a day after intake went on.
pub fn next_day(s: &Server) {
    s.store.set_now(Some(tangent_server::time::parse_ts("2030-01-16T00:00:00Z").unwrap()));
}

fn issues_by_gong(s: &Server) -> Vec<Value> {
    s.store
        .with_conn(|c| tangent_server::compat::db::plain_rows(c, "SELECT i.*, a.external_id AS ext, a.url AS link, a.subtitle AS sub, a.title AS link_title, st.type AS state_type, st.name AS state_name FROM issues i JOIN attachments a ON a.issue_id = i.id AND a.source = 'gong' JOIN workflow_states st ON st.id = i.state_id ORDER BY a.external_id", []))
        .unwrap()
}

/// INT-81: Gong calls become triage issues with a summary, the reason, speaker-attributed quotes
/// and links to the moment in the recording. Only customer calls of ten minutes or more are
/// reviewed; findings that are not actionable file nothing; a second poll files nothing again;
/// a revoked key is reported by its status only.
#[tokio::test]
async fn int_81_gong_calls_become_triage_issues() {
    let (s, g, gong, prompts) = setup().await;
    // A wrong secret: refused, without anything Gong wrote.
    let (st, b) = native(&s, "POST", "/api/integrations/gong", Some(json!({"accessKey": KEY, "accessKeySecret": "wrong", "baseUrl": gong}))).await;
    assert_eq!(st, 400, "{b}");
    let msg = b["error"]["message"].as_str().unwrap();
    assert!(msg.contains("Gong refused the access key (HTTP 401)") && !msg.contains("SECRET-LEAK"), "{msg}");
    // Connected.
    let (st, b) = native(&s, "POST", "/api/integrations/gong", Some(json!({"accessKey": KEY, "accessKeySecret": SECRET, "baseUrl": gong}))).await;
    assert_eq!(st, 201, "{b}");
    assert_eq!(b["connected"], true);
    assert_eq!(b["connection"]["account"], "Acme Sales");
    assert!(!b.to_string().contains(SECRET), "the secret never comes back");
    // Nothing happens until intake is on and a team picked.
    let (_, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert_eq!(b["sync"]["waiting"], "Recording intake is off", "{b}");
    let (st, b) = native(&s, "PUT", "/api/integrations/gong/settings", Some(json!({"intake": true}))).await;
    assert_eq!(st, 400, "a team first: {b}");
    // Calls before intake was switched on are never reviewed (the fixture's "Old escalation" of
    // 2030-01-14 is before it).
    let (st, b) = native(&s, "PUT", "/api/integrations/gong/settings", Some(json!({"intake": true, "teamId": "TNG"}))).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["settings"]["intake"], true);
    next_day(&s);
    // The workspace agent off: calls wait, unreviewed.
    s.store.with_conn(|c| tangent_server::audit::set_setting(c, "agent_enabled", Some("0"))).unwrap();
    let (_, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert!(b["sync"]["waiting"].as_str().unwrap().contains("agent is off"), "{b}");
    assert!(prompts.lock().unwrap().is_empty());
    assert!(g.calls.lock().unwrap().is_empty(), "Gong is not even asked");
    s.store.with_conn(|c| tangent_server::audit::set_setting(c, "agent_enabled", None)).unwrap();

    let (st, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["sync"]["calls"], 5, "both pages of calls were read: {b}");
    assert_eq!(b["sync"]["skipped"], 3, "internal, short and private: {b}");
    assert_eq!(b["sync"]["reviewed"], 2, "{b}");
    assert_eq!(b["sync"]["issues"].as_array().unwrap().len(), 2, "two findings from the Acme call, none from the Initech call: {b}");
    // The poll asked from intake's start, followed the cursor, and read parties and transcripts
    // of the two reviewed calls only.
    let seen = g.calls.lock().unwrap().clone();
    let lists: Vec<&Value> = seen.iter().filter(|(p, _)| p == "GET /v2/calls").map(|(_, q)| q).collect();
    assert_eq!(lists.len(), 2);
    assert_eq!(lists[1]["cursor"], "page2");
    let ext = seen.iter().find(|(p, _)| p == "POST /v2/calls/extensive").unwrap();
    assert_eq!(ext.1["filter"]["callIds"], json!(["c-acme", "c-initech"]));
    assert_eq!(ext.1["contentSelector"]["exposedFields"]["parties"], true);
    // Only the two qualifying calls went to the model, with the transcript attributed to speakers.
    let p = prompts.lock().unwrap().clone();
    assert_eq!(p.len(), 2, "skipped calls never reach the model");
    assert!(p[0].contains("Dana Ruiz (customer)") && p[0].contains("[3:10]") && p[0].contains("Sam Lee (our team)"), "{}", &p[0][..p[0].len().min(3000)]);
    assert!(p.iter().all(|x| !x.contains("Internal weekly sync") && !x.contains("Quick check-in") && !x.contains("Private renewal")));
    assert!(p[0].contains("sales or pricing questions") && p[0].contains("beta access"), "the filter rules go with every call");

    let issues = issues_by_gong(&s);
    assert_eq!(issues.len(), 2);
    let first = &issues[0];
    assert_eq!(first["title"], "CSV export garbles accented characters");
    assert_eq!(first["state_type"], "triage", "Gong's issues start in Triage");
    assert_eq!(first["creator_id"], "system-gong");
    assert_eq!(first["team_id"].as_str(), Some(s.team.as_str()));
    let d = first["description"].as_str().unwrap();
    assert!(d.starts_with("Exports open with garbled names in Excel"), "{d}");
    assert!(d.contains("**Why the customer asked**") && d.contains("Their finance team rebuilds every export by hand"), "{d}");
    assert!(d.contains("> Every name with an accent turns into question marks") && d.contains("— Dana Ruiz · [3:10](https://us-4821.app.gong.io/embedded-call?call-id=c-acme&from=190&to=220)"), "{d}");
    assert!(d.contains("Filed by Gong from the call [Acme quarterly review](https://us-4821.app.gong.io/call?id=c-acme) on 2030-01-15 (32:00 long)."), "{d}");
    assert!(!d.contains("tangent://user/"), "mentions are off by default");
    assert_eq!(first["ext"], "c-acme:1");
    assert_eq!(first["link"], "https://us-4821.app.gong.io/embedded-call?call-id=c-acme&from=190&to=220");
    assert_eq!(first["link_title"], "Gong: Acme quarterly review");
    assert_eq!(first["sub"], "3:10 · 2 quotes");
    assert_eq!(issues[1]["title"], "Let admins schedule exports weekly");
    // Usage is recorded under its own feature.
    let usage: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ai_usage WHERE feature = 'gong'", [], |r| r.get(0))).unwrap();
    assert_eq!(usage, 2);

    // A second poll files nothing again and asks the model nothing.
    let (_, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert_eq!(b["sync"]["calls"], 0, "{b}");
    assert_eq!(issues_by_gong(&s).len(), 2);
    assert_eq!(prompts.lock().unwrap().len(), 2);
    // State for Settings: counts and the recent calls with their outcome.
    let (_, b) = native(&s, "GET", "/api/integrations/gong", None).await;
    assert_eq!(b["counts"], json!({"reviewed": 2, "skipped": 3, "issues": 2}), "{b}");
    let recent = b["recent"].as_array().unwrap();
    assert!(recent.iter().any(|r| r["title"] == "Quick check-in" && r["reason"] == "shorter than 10 minutes"), "{b}");
    assert!(recent.iter().any(|r| r["title"] == "Initech onboarding" && r["status"] == "no findings"), "{b}");
    assert!(recent.iter().any(|r| r["title"] == "Acme quarterly review" && r["issues"].as_array().unwrap().len() == 2), "{b}");
    // The directory listing reads the connection.
    let (_, dir) = native(&s, "GET", "/api/integrations/directory", None).await;
    let listing = dir["entries"].as_array().unwrap().iter().find(|e| e["id"] == "gong").cloned().unwrap();
    assert_eq!(listing["health"]["state"], "connected", "{listing}");

    // A revoked key: the poll fails by status only and the connection needs attention.
    *g.revoked.lock().unwrap() = true;
    let (st, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert_eq!(st, 502);
    let msg = b["error"]["message"].as_str().unwrap();
    assert!(msg.starts_with("Gong refused the access key (HTTP 401)") && !msg.contains("SECRET-LEAK"), "{msg}");
    let (_, b) = native(&s, "GET", "/api/integrations/gong", None).await;
    assert_eq!(b["connection"]["status"], "error", "{b}");
    let (_, dir) = native(&s, "GET", "/api/integrations/directory", None).await;
    let listing = dir["entries"].as_array().unwrap().iter().find(|e| e["id"] == "gong").cloned().unwrap();
    assert_eq!(listing["health"]["state"], "attention");
    // Disconnect: the issues stay, intake is off.
    let (st, _) = native(&s, "DELETE", "/api/integrations/gong", None).await;
    assert_eq!(st, 204);
    let (_, b) = native(&s, "GET", "/api/integrations/gong", None).await;
    assert_eq!((b["connected"].clone(), b["settings"]["intake"].clone()), (json!(false), json!(false)));
    assert_eq!(issues_by_gong(&s).len(), 2);
    // Every change was audited; a member who may not manage integrations is refused.
    let kinds: Vec<String> = s.store.with_conn(|c| {
        let mut st = c.prepare("SELECT type FROM audit_events WHERE type LIKE 'integration.gong%' ORDER BY id").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    });
    assert_eq!(kinds, ["integration.gong_connected", "integration.gong_settings_changed", "integration.gong_disconnected"]);
    // With managing integrations limited to admins, Sam (a member) is refused everywhere.
    let (st, _) = native(&s, "PUT", "/api/workspace/permissions", Some(json!({"manage_integrations": "admin"}))).await;
    assert_eq!(st, 200);
    let sam = s.store.create_token(&s.sam, "test").unwrap();
    for (method, path, body) in [
        ("GET", "/api/integrations/gong", None),
        ("POST", "/api/integrations/gong", Some(json!({"accessKey": KEY, "accessKeySecret": SECRET, "baseUrl": gong}))),
        ("PUT", "/api/integrations/gong/settings", Some(json!({"intake": true}))),
        ("POST", "/api/integrations/gong/sync", None),
        ("DELETE", "/api/integrations/gong", None),
    ] {
        let mut req = s.http.request(method.parse().unwrap(), format!("{}{path}", s.base)).bearer_auth(&sam);
        if let Some(b) = body {
            req = req.header("content-type", "application/json").body(b.to_string());
        }
        assert_eq!(req.send().await.unwrap().status().as_u16(), 403, "{method} {path}");
    }
}

/// INT-81: with customer requests on, each quoted customer's request lands on the issue: an
/// existing customer matched by domain, or a new customer for an unknown domain.
#[tokio::test]
async fn int_81_gong_findings_become_customer_requests() {
    let (s, _g, gong, _prompts) = setup().await;
    s.store.mutate("", None, &[m("customer_settings", "customers", "update", json!({"enabled": true}))]).unwrap();
    s.native(&[m("customers", "cust-acme", "create", json!({"name": "Acme Corp", "domains": ["acme.com"]}))]);
    native(&s, "POST", "/api/integrations/gong", Some(json!({"accessKey": KEY, "accessKeySecret": SECRET, "baseUrl": gong}))).await;
    native(&s, "PUT", "/api/integrations/gong/settings", Some(json!({"intake": true, "teamId": "TNG"}))).await;
    next_day(&s);
    let (_, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert_eq!(b["sync"]["issues"].as_array().unwrap().len(), 2, "{b}");
    let rows = s
        .store
        .with_conn(|c| tangent_server::compat::db::plain_rows(c, "SELECT c.name AS customer, r.requester_name, r.requester_email, r.body, r.source_url, i.title FROM customer_requests r JOIN customers c ON c.id = r.customer_id JOIN issues i ON i.id = r.issue_id ORDER BY i.title, c.name", []))
        .unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    // "CSV export…": Dana (Acme) quoted twice counts once.
    assert_eq!((rows[0]["customer"].as_str(), rows[0]["requester_name"].as_str(), rows[0]["title"].as_str()), (Some("Acme Corp"), Some("Dana Ruiz"), Some("CSV export garbles accented characters")));
    assert_eq!(rows[0]["source_url"], "https://us-4821.app.gong.io/embedded-call?call-id=c-acme&from=190&to=220");
    // "Let admins schedule…": Dana again and Lee from globex.io, a new customer.
    assert_eq!((rows[1]["customer"].as_str(), rows[1]["requester_name"].as_str()), (Some("Acme Corp"), Some("Dana Ruiz")));
    assert_eq!((rows[2]["customer"].as_str(), rows[2]["requester_email"].as_str()), (Some("Globex"), Some("lee@globex.io")));
    let globex: String = s.store.with_conn(|c| c.query_row("SELECT domains FROM customers WHERE name = 'Globex'", [], |r| r.get(0))).unwrap();
    assert_eq!(globex, "[\"globex.io\"]");
}

#[tokio::test]
async fn cust15_pausing_gong_keeps_findings_without_customer_requests() {
    let (s, _g, gong, _prompts) = setup().await;
    s.store.mutate("", None, &[m("customer_settings", "customers", "update", json!({"enabled": true, "disabled_sources": ["gong"]}))]).unwrap();
    native(&s, "POST", "/api/integrations/gong", Some(json!({"accessKey": KEY, "accessKeySecret": SECRET, "baseUrl": gong}))).await;
    native(&s, "PUT", "/api/integrations/gong/settings", Some(json!({"intake": true, "teamId": "TNG"}))).await;
    next_day(&s);
    let (_, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert_eq!(b["sync"]["issues"].as_array().unwrap().len(), 2, "{b}");
    let count: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM customer_requests", [], |r| r.get(0))).unwrap();
    assert_eq!(count, 0);
}

/// INT-82: routing guidance goes to the model with the teams and templates it may pick; a
/// finding routed to another team and template lands there with the template's presets; an
/// unknown team falls back to the configured one; with mentions on, the call's internal
/// participants who have an account are mentioned (and notified), customers never.
#[tokio::test]
async fn int_82_gong_routing_guidance_and_participant_mentions() {
    let (s, _g, gong, prompts) = setup().await;
    let (ops, _) = tangent_server::seed::create_team(&s.store, &s.admin, "OPS", "Billing Ops", "#111").unwrap();
    s.native(&[
        m("labels", "lbl-billing", "create", json!({"team_id": ops, "name": "Billing"})),
        m("templates", "tpl-billing", "create", json!({"name": "Billing bug", "team_id": ops, "kind": "standard", "fields": {"priority": 2, "label_ids": ["lbl-billing"]}})),
    ]);
    native(&s, "POST", "/api/integrations/gong", Some(json!({"accessKey": KEY, "accessKeySecret": SECRET, "baseUrl": gong}))).await;
    let guidance = "Anything about invoices or billing goes to team OPS with the Billing bug template. Export problems stay in TNG.";
    let (st, b) = native(&s, "PUT", "/api/integrations/gong/settings", Some(json!({"intake": true, "teamId": "TNG", "guidance": guidance, "mentionParticipants": true}))).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["settings"]["mention_participants"], true);
    assert_eq!(b["settings"]["guidance"], guidance);
    next_day(&s);
    // The fixture's findings for "Initech onboarding" route one finding to OPS / Billing bug and
    // one to a team that does not exist.
    let routed = json!({
        "Acme quarterly review": fixture_json("gong/findings.json")["Acme quarterly review"],
        "Initech onboarding": {"findings": [
            {"title": "Invoices show the wrong VAT number", "summary": "The VAT number on invoices is the old one.", "reason": "Their auditor rejected two invoices.",
             "quotes": [{"speaker": "Priya Shah", "text": "Our auditor sent back two invoices because of the VAT number.", "at": "14:02"}], "team": "OPS", "template": "Billing bug"},
            {"title": "Onboarding checklist skips SSO", "summary": "SSO setup is not in the checklist.", "reason": "IT found out late.",
             "quotes": [{"speaker": "Priya", "text": "Nobody told us SSO was a separate step.", "at": "20:15"}], "team": "NOPE", "template": null}
        ]}
    });
    let (model, p2) = stub_model(routed).await;
    let providers: Vec<String> = s.store.with_conn(|c| {
        let mut st = c.prepare("SELECT id FROM ai_providers").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    });
    for id in providers {
        native(&s, "DELETE", &format!("/api/ai/providers/{id}"), None).await;
    }
    native(&s, "POST", "/api/ai/providers", Some(json!({"kind": "anthropic", "api_key": "sk-test", "base_url": model}))).await;
    let (_, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert_eq!(b["sync"]["issues"].as_array().unwrap().len(), 4, "{b}");
    assert!(prompts.lock().unwrap().is_empty());
    let p = p2.lock().unwrap().clone();
    assert!(p.iter().all(|x| x.contains(guidance)), "the guidance goes with every call");
    assert!(p[0].contains("- OPS (Billing Ops)") && p[0].contains("- TNG (Tangent)") && p[0].contains("- Billing bug (team OPS)"), "teams and templates to pick from");
    assert!(p[0].contains("Issues go to team TNG unless the routing guidance says otherwise."));

    let issue = |title: &str| s.store.with_conn(|c| tangent_server::compat::db::plain_rows(c, "SELECT i.*, st.type AS state_type FROM issues i JOIN workflow_states st ON st.id = i.state_id WHERE i.title = ?1", [title])).unwrap().remove(0);
    let vat = issue("Invoices show the wrong VAT number");
    assert_eq!(vat["team_id"].as_str(), Some(ops.as_str()), "routed by the guidance");
    assert_eq!(vat["state_type"], "triage", "into OPS's Triage");
    assert_eq!(vat["template_id"], "tpl-billing");
    assert_eq!(vat["priority"], 2, "the template's presets apply");
    assert_eq!(vat["label_ids"], "[\"lbl-billing\"]");
    let sso = issue("Onboarding checklist skips SSO");
    assert_eq!(sso["team_id"].as_str(), Some(s.team.as_str()), "an unknown team falls back to the configured one");
    // Mentions: Sam (internal, has an account) is mentioned and notified; Priya (customer) and
    // Jo (internal, no account) are not.
    let d = vat["description"].as_str().unwrap();
    assert!(d.ends_with(&format!("On the call: [@Sam Lee](tangent://user/{})", s.sam)), "{d}");
    assert!(!d.contains("@Priya") && !d.contains("@Jo "), "{d}");
    let notified: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM notifications WHERE user_id = ?1 AND kind = 'mention'", [&s.sam], |r| r.get(0))).unwrap();
    assert!(notified >= 4, "Sam hears about every issue from calls he was on ({notified})");
    // Mentions off again: the setting reads back off.
    let (_, b) = native(&s, "PUT", "/api/integrations/gong/settings", Some(json!({"mentionParticipants": false}))).await;
    assert_eq!(b["settings"]["mention_participants"], false);
}

/// Wave 27 fix: a finding routed to a template whose agent was uninstalled is still filed, with
/// the template's other presets and without the agent (it used to fail the whole create).
#[tokio::test]
async fn gong_files_a_finding_when_its_templates_agent_was_uninstalled() {
    let (s, _g, gong, _prompts) = setup().await;
    let coder = crate::template_agents::install(&s.store, &s.admin, "Coder");
    s.native(&[m("templates", "tpl-agent", "create", json!({"name": "Agent fix", "team_id": s.team, "kind": "standard", "fields": {"priority": 2, "delegate_id": coder}}))]);
    crate::template_agents::uninstall(&s.store, &s.admin, "Coder");
    native(&s, "POST", "/api/integrations/gong", Some(json!({"accessKey": KEY, "accessKeySecret": SECRET, "baseUrl": gong}))).await;
    let (st, b) = native(&s, "PUT", "/api/integrations/gong/settings", Some(json!({"intake": true, "teamId": "TNG"}))).await;
    assert_eq!(st, 200, "{b}");
    next_day(&s);
    let routed = json!({
        "Acme quarterly review": {"findings": []},
        "Initech onboarding": {"findings": [
            {"title": "Invoices show the wrong VAT number", "summary": "The VAT number on invoices is the old one.", "reason": "Their auditor rejected two invoices.",
             "quotes": [{"speaker": "Priya Shah", "text": "Our auditor sent back two invoices because of the VAT number.", "at": "14:02"}], "team": "TNG", "template": "Agent fix"}
        ]}
    });
    let (model, _) = stub_model(routed).await;
    let providers: Vec<String> = s.store.with_conn(|c| {
        let mut st = c.prepare("SELECT id FROM ai_providers").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    });
    for id in providers {
        native(&s, "DELETE", &format!("/api/ai/providers/{id}"), None).await;
    }
    native(&s, "POST", "/api/ai/providers", Some(json!({"kind": "anthropic", "api_key": "sk-test", "base_url": model}))).await;
    let (_, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert_eq!(b["sync"]["issues"].as_array().map(Vec::len), Some(1), "{b}");
    let vat = s.store.with_conn(|c| tangent_server::compat::db::plain_rows(c, "SELECT * FROM issues WHERE title = ?1", ["Invoices show the wrong VAT number"])).unwrap().remove(0);
    assert_eq!(vat["template_id"], "tpl-agent");
    assert_eq!(vat["priority"], 2, "the template's other presets apply");
    assert!(vat["delegate_id"].is_null(), "the uninstalled agent is left out: {vat}");
}

/// Wave 21 fix: one call failing doesn't stop the poll. A model failure on "Initech onboarding"
/// is recorded with its attempt count while "Acme quarterly review" is filed; the next poll
/// retries only the failed call. A retry of a partly filed call reuses the findings the model
/// gave the first time (no new model call) and files only the ones still missing.
#[tokio::test]
async fn gong_poll_records_failed_calls_and_retries_them() {
    let (s, _g, gong, _prompts) = setup().await;
    // A model that fails for Initech while `fail` is set, and answers the fixture otherwise.
    let findings = fixture_json("gong/findings.json");
    let fail = Arc::new(Mutex::new(true));
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let (f2, a2) = (fail.clone(), asked.clone());
    let app = Router::new().fallback(move |body: String| {
        let (fail, asked, findings) = (f2.clone(), a2.clone(), findings.clone());
        async move {
            let title = ["Acme quarterly review", "Initech onboarding"].into_iter().find(|t| body.contains(&format!("Call: {t}"))).unwrap_or_default().to_string();
            asked.lock().unwrap().push(title.clone());
            if title == "Initech onboarding" && *fail.lock().unwrap() {
                return (StatusCode::BAD_REQUEST, axum::Json(json!({"type": "error", "error": {"type": "invalid_request_error", "message": "transient"}}))).into_response();
            }
            let answer = findings.get(&title).cloned().unwrap_or(json!({"findings": []}));
            axum::Json(json!({"content": [{"type": "text", "text": answer.to_string()}], "usage": {"input_tokens": 9, "output_tokens": 9}})).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let model = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let providers: Vec<String> = s.store.with_conn(|c| c.prepare("SELECT id FROM ai_providers").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect());
    for id in providers {
        native(&s, "DELETE", &format!("/api/ai/providers/{id}"), None).await;
    }
    native(&s, "POST", "/api/ai/providers", Some(json!({"kind": "anthropic", "api_key": "sk-test", "base_url": model}))).await;
    native(&s, "POST", "/api/integrations/gong", Some(json!({"accessKey": KEY, "accessKeySecret": SECRET, "baseUrl": gong}))).await;
    native(&s, "PUT", "/api/integrations/gong/settings", Some(json!({"intake": true, "teamId": "TNG"}))).await;
    next_day(&s);

    let (st, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert_eq!(st, 200, "one failing call doesn't fail the poll: {b}");
    assert_eq!((b["sync"]["reviewed"].as_i64(), b["sync"]["failed"].as_i64()), (Some(1), Some(1)), "{b}");
    assert_eq!(issues_by_gong(&s).len(), 2, "Acme's findings were filed");
    let row = |id: &str| s.store.with_conn(|c| c.query_row("SELECT status, attempts, reason FROM gong_calls WHERE call_id = ?1", [id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<String>>(2)?)))).unwrap();
    let (status, attempts, reason) = row("c-initech");
    assert_eq!((status.as_str(), attempts), ("failed", 1));
    let reason = reason.unwrap_or_default();
    assert!(reason.contains("model"), "the reason is kept: {reason}");

    // Still failing: counted again, still retried.
    let (_, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert_eq!((b["sync"]["calls"].as_i64(), b["sync"]["failed"].as_i64()), (Some(1), Some(1)), "only the failed call is retried: {b}");
    assert_eq!(row("c-initech").1, 2);
    // The model recovers: the call is reviewed; Acme is never asked about again.
    *fail.lock().unwrap() = false;
    let (_, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert_eq!((b["sync"]["reviewed"].as_i64(), b["sync"]["failed"].as_i64()), (Some(1), Some(0)), "{b}");
    assert_eq!(row("c-initech").0, "no findings");
    assert_eq!(asked.lock().unwrap().iter().filter(|t| *t == "Acme quarterly review").count(), 1);

    // A partly filed call: the second finding's issue is gone and the review failed after the
    // first. The retry files only the missing one, from the kept findings, without the model.
    let second: String = s.store.with_conn(|c| c.query_row("SELECT issue_id FROM attachments WHERE source = 'gong' AND external_id = 'c-acme:2'", [], |r| r.get(0))).unwrap();
    s.store.with_conn(|c| c.execute_batch(&format!("DELETE FROM attachments WHERE external_id = 'c-acme:2'; DELETE FROM issues WHERE id = '{second}'; UPDATE gong_calls SET status = 'failed', attempts = 1 WHERE call_id = 'c-acme';"))).unwrap();
    let before = asked.lock().unwrap().len();
    let (_, b) = native(&s, "POST", "/api/integrations/gong/sync", None).await;
    assert_eq!(b["sync"]["issues"].as_array().unwrap().len(), 1, "only the missing finding is filed: {b}");
    assert_eq!(asked.lock().unwrap().len(), before, "the kept findings are used; the model isn't asked again");
    let issues = issues_by_gong(&s);
    assert_eq!(issues.iter().map(|i| i["ext"].as_str().unwrap()).collect::<Vec<_>>(), ["c-acme:1", "c-acme:2"], "no duplicates");
    let (_, g) = native(&s, "GET", "/api/integrations/gong", None).await;
    let acme = g["recent"].as_array().unwrap().iter().find(|r| r["call_id"] == "c-acme").cloned().unwrap();
    assert_eq!((acme["status"].as_str(), acme["issues"].as_array().unwrap().len()), (Some("filed"), 2), "{acme}");
}
