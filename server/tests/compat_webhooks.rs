//! Webhooks beyond issues and comments (API-12), the non-data event streams (API-13), retries
//! that end in auto-disable (API-15), quotas (API-36) and secret rotation (API-37). Uses the same
//! loopback receiver harness as `compat.rs`.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tangent_server::compat::{self, Config};
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

struct App {
    router: Router,
    store: Arc<Store>,
    key: String,
    admin: String,
    team: String,
}

fn config() -> Config {
    let mut c = Config::new("http://tangent.test");
    c.webhook_retries = vec![Duration::from_millis(50)];
    c.webhook_timeout = Duration::from_secs(2);
    c.webhook_tick = Duration::from_millis(50);
    c
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    let key = compat::create_personal_key(&store, &admin, "test").unwrap();
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    App { router: router_with(store.clone(), config()), store, key, admin, team }
}

async fn gql_as(router: &Router, auth: &str, query: &str, variables: Value) -> Value {
    let req = Request::post("/graphql").header(header::CONTENT_TYPE, "application/json").header(header::AUTHORIZATION, auth);
    let body = json!({ "query": query, "variables": variables }).to_string();
    let res = router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

impl App {
    async fn gql(&self, query: &str, variables: Value) -> Value {
        gql_as(&self.router, &self.key, query, variables).await
    }

    async fn ok(&self, query: &str, variables: Value) -> Value {
        let body = self.gql(query, variables).await;
        assert!(body.get("errors").is_none(), "unexpected errors: {body}");
        body["data"].clone()
    }

    fn mutate(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) {
        let m: tangent_server::store::Mutation = serde_json::from_value(json!({ "entity": entity, "id": id, "kind": kind, "data": data })).unwrap();
        self.store.mutate(actor, Some("mac-app"), &[m]).unwrap();
    }

    fn issue(&self, title: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.mutate(&self.admin, "issues", &id, "create", json!({ "team_id": self.team, "title": title }));
        id
    }

    async fn hook(&self, url: &str, types: &[&str], team: Option<&str>) -> (String, String) {
        let mut input = json!({ "url": url, "resourceTypes": types });
        match team {
            Some(t) => input["teamId"] = json!(t),
            None => input["allPublicTeams"] = json!(true),
        }
        let d = self.ok("mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { webhook { id secret } } }", json!({ "i": input })).await;
        let h = &d["webhookCreate"]["webhook"];
        (h["id"].as_str().unwrap().to_string(), h["secret"].as_str().unwrap().to_string())
    }
}

type Delivery = (axum::http::HeaderMap, Vec<u8>);

/// Saying which of a person's own agents works on an issue is nobody else's event
/// (`agent_delegate.rs`), and later events don't mention it.
#[tokio::test]
async fn delegating_to_ones_own_agent_sends_no_webhook() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver_with(|_| StatusCode::OK).await;
    let id = a.issue("Quiet");
    a.hook(&url, &["Issue"], None).await;
    a.store
        .with_conn(|c| c.execute("INSERT INTO agent_identities (id, owner_id, name, color, introduced, created_at, updated_at) VALUES ('harbor', ?1, 'Harbor', '#7BC47F', 1, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')", [&a.admin]))
        .unwrap();
    a.mutate(&a.admin, "issues", &id, "update", json!({ "delegate_agent_id": "harbor" }));
    a.mutate(&a.admin, "issues", &id, "update", json!({ "delegate_agent_id": null }));
    a.mutate(&a.admin, "issues", &id, "update", json!({ "delegate_agent_id": "harbor", "title": "Loud" }));
    // The issue's own creation may arrive too. Deliveries keep their order, so once the last change
    // is here, the ones before it were not sent.
    let updates = || got.payloads().into_iter().filter(|p| p["action"] == "update").collect::<Vec<_>>();
    for _ in 0..200 {
        if updates().iter().any(|p| p["data"]["title"] == "Loud") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let all = updates();
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!((&all[0]["data"]["title"], &all[0]["updatedFrom"]["title"]), (&json!("Loud"), &json!("Quiet")));
    assert!(!all[0].to_string().contains("harbor") && !all[0].to_string().contains("delegateAgent"), "{}", all[0]);
}

#[derive(Clone, Default)]
struct Received(Arc<Mutex<Vec<Delivery>>>);

impl Received {
    fn payloads(&self) -> Vec<Value> {
        self.0.lock().unwrap().iter().map(|(_, b)| serde_json::from_slice(b).unwrap()).collect()
    }
}

/// A loopback receiver answering `status(n)` to the n-th call (1-based).
async fn receiver_with(status: impl Fn(usize) -> StatusCode + Send + Sync + 'static) -> (String, Received) {
    let got = Received::default();
    let calls = Arc::new(Mutex::new(0usize));
    let status = Arc::new(status);
    let g = got.clone();
    let app = Router::new().route(
        "/hook",
        axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
            let (g, calls, status) = (g.clone(), calls.clone(), status.clone());
            async move {
                g.0.lock().unwrap().push((headers, body.to_vec()));
                let mut n = calls.lock().unwrap();
                *n += 1;
                status(*n)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    (format!("http://{addr}/hook"), got)
}

async fn receiver() -> (String, Received) {
    receiver_with(|_| StatusCode::OK).await
}

/// Wait until `pred` holds for the received payloads (up to ~3 s).
async fn until(got: &Received, pred: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    for _ in 0..100 {
        let p = got.payloads();
        if pred(&p) {
            return p;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    got.payloads()
}

fn verify(secret: &str, d: &Delivery) -> Value {
    assert_eq!(d.0["linear-signature"].to_str().unwrap(), compat::webhooks::sign(secret, &d.1));
    serde_json::from_slice(&d.1).unwrap()
}

fn find<'a>(p: &'a [Value], ty: &str, action: &str) -> Option<&'a Value> {
    p.iter().find(|x| x["type"] == ty && x["action"] == action)
}

// ---- API-12: every entity ---------------------------------------------------------------------

#[tokio::test]
async fn webhooks_cover_documents_users_attachments_reactions_initiatives_and_project_labels() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver().await;
    let all = ["Document", "User", "Attachment", "Reaction", "Initiative", "InitiativeUpdate", "ProjectLabel"];
    let (_, secret) = a.hook(&url, &all, None).await;
    let issue = a.issue("Has things");

    let doc = uuid::Uuid::new_v4().to_string();
    a.mutate(&a.admin, "documents", &doc, "create", json!({ "title": "Runbook", "workspace": true, "body": "Step one" }));
    a.mutate(&a.admin, "documents", &doc, "update", json!({ "title": "Runbook v2" }));
    // A personal page (no location) is private to its creator: never sent.
    let personal = uuid::Uuid::new_v4().to_string();
    a.mutate(&a.admin, "documents", &personal, "create", json!({ "title": "My secret notes" }));
    let att = uuid::Uuid::new_v4().to_string();
    a.mutate(&a.admin, "attachments", &att, "create", json!({ "issue_id": issue, "kind": "link", "url": "https://example.com/pr/1", "title": "PR 1" }));
    a.mutate(&a.admin, "attachments", &att, "delete", json!({}));
    a.mutate(&a.admin, "reactions", &uuid::Uuid::new_v4().to_string(), "create", json!({ "emoji": "👍", "issue_id": issue }));
    a.mutate(&a.admin, "project_labels", &uuid::Uuid::new_v4().to_string(), "create", json!({ "name": "Q4", "color": "#ff0000" }));
    a.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    let ini = uuid::Uuid::new_v4().to_string();
    a.mutate(&a.admin, "initiatives", &ini, "create", json!({ "name": "Grow" }));
    a.mutate(&a.admin, "initiative_updates", &uuid::Uuid::new_v4().to_string(), "create", json!({ "initiative_id": ini, "health": "on_track", "body": "Going well" }));
    a.mutate(&a.admin, "users", &a.admin, "update", json!({ "name": "Ada Lovelace" }));

    let p = until(&got, |p| find(p, "User", "update").is_some() && find(p, "Attachment", "remove").is_some() && find(p, "InitiativeUpdate", "create").is_some()).await;
    for d in got.0.lock().unwrap().iter() {
        verify(&secret, d);
    }
    let created = find(&p, "Document", "create").expect("document create");
    assert_eq!(created["data"]["title"], "Runbook");
    assert_eq!(created["data"]["content"], "Step one");
    assert_eq!(created["url"], json!(format!("http://tangent.test/document/{doc}")));
    let updated = find(&p, "Document", "update").expect("document update");
    assert_eq!(updated["updatedFrom"]["title"], "Runbook");
    assert!(p.iter().all(|x| x["data"]["title"] != "My secret notes"), "personal pages stay private");
    let att_create = find(&p, "Attachment", "create").expect("attachment create");
    assert_eq!(att_create["data"]["issue"]["identifier"], "TNG-1");
    assert_eq!(att_create["data"]["url"], "https://example.com/pr/1");
    assert!(find(&p, "Reaction", "create").is_some_and(|r| r["data"]["emoji"] == "👍"));
    assert!(find(&p, "ProjectLabel", "create").is_some_and(|r| r["data"]["name"] == "Q4"));
    assert!(find(&p, "Initiative", "create").is_some_and(|r| r["data"]["name"] == "Grow"));
    assert!(find(&p, "InitiativeUpdate", "create").is_some_and(|r| r["data"]["initiative"]["name"] == "Grow"));
    let user = find(&p, "User", "update").expect("user update");
    assert_eq!(user["updatedFrom"]["name"], "Ada Admin");
    assert_eq!(user["data"]["name"], "Ada Lovelace");
    assert_eq!(user["data"]["admin"], true);
    assert!(p.iter().all(|x| x["type"] != "Issue"), "only the subscribed resource types");
}

/// A webhook for one team hears its team's pages and attachments, not another team's, and
/// workspace-level records (people, initiatives) go to workspace-wide webhooks only.
#[tokio::test]
async fn team_webhooks_hear_their_teams_pages_and_attachments_only() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (other, _) = seed::create_team(&a.store, &a.admin, "OPS", "Ops", "#111").unwrap();
    let (url, got) = receiver().await;
    a.hook(&url, &["Document", "Attachment", "User"], Some(&a.team)).await;
    a.mutate(&a.admin, "documents", &uuid::Uuid::new_v4().to_string(), "create", json!({ "title": "Ours", "team_id": a.team }));
    a.mutate(&a.admin, "documents", &uuid::Uuid::new_v4().to_string(), "create", json!({ "title": "Theirs", "team_id": other }));
    a.mutate(&a.admin, "users", &a.admin, "update", json!({ "name": "Renamed" }));
    let issue = a.issue("Ours too");
    a.mutate(&a.admin, "attachments", &uuid::Uuid::new_v4().to_string(), "create", json!({ "issue_id": issue, "kind": "link", "url": "https://example.com/a" }));
    let p = until(&got, |p| find(p, "Attachment", "create").is_some()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let p = if p.len() < got.payloads().len() { got.payloads() } else { p };
    assert!(find(&p, "Document", "create").is_some_and(|d| d["data"]["title"] == "Ours"));
    assert!(p.iter().all(|d| d["data"]["title"] != "Theirs"), "another team's page: {p:?}");
    assert!(p.iter().all(|d| d["type"] != "User"), "people are workspace-level");
}

// ---- API-37: secret rotation -------------------------------------------------------------------

#[tokio::test]
async fn rotating_a_webhook_secret_signs_later_deliveries_with_the_new_one() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver().await;
    let (id, old) = a.hook(&url, &["Issue"], None).await;
    let d = a.ok("mutation($id: String!) { webhookRotateSecret(id: $id) { success lastSyncId secret } }", json!({ "id": id })).await;
    let new = d["webhookRotateSecret"]["secret"].as_str().unwrap().to_string();
    assert_eq!(d["webhookRotateSecret"]["success"], true);
    assert_ne!(new, old);
    assert!(new.len() >= 32);
    let read = a.ok("query($id: String!) { webhook(id: $id) { secret url enabled resourceTypes } }", json!({ "id": id })).await;
    assert_eq!(read["webhook"]["secret"], json!(new), "the stored secret is the new one");
    assert_eq!(read["webhook"]["url"], json!(url), "rotation keeps the endpoint");
    a.issue("After rotation");
    until(&got, |p| !p.is_empty()).await;
    let first = got.0.lock().unwrap()[0].clone();
    verify(&new, &first);
    assert_ne!(first.0["linear-signature"].to_str().unwrap(), compat::webhooks::sign(&old, &first.1), "the old secret no longer verifies");
    // Unknown ids and callers without the admin scope get errors.
    let body = a.gql("mutation { webhookRotateSecret(id: \"nope\") { secret } }", json!({})).await;
    assert!(body["errors"][0]["message"].as_str().unwrap().contains("not found"), "{body}");
}

// ---- API-36: quotas ----------------------------------------------------------------------------

#[tokio::test]
async fn webhooks_are_capped_at_30_per_team_and_50_per_workspace() {
    let a = app();
    let create = "mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { success } }";
    for n in 0..30 {
        a.ok(create, json!({ "i": { "url": format!("https://example.com/t/{n}"), "resourceTypes": ["Issue"], "teamId": a.team } })).await;
    }
    let body = a.gql(create, json!({ "i": { "url": "https://example.com/t/30", "resourceTypes": ["Issue"], "teamId": a.team } })).await;
    let msg = body["errors"][0]["message"].as_str().unwrap_or_default().to_string();
    assert!(msg.contains("30"), "team quota: {body}");
    // Workspace-wide webhooks still fit, up to 50 in all.
    for n in 0..20 {
        a.ok(create, json!({ "i": { "url": format!("https://example.com/w/{n}"), "resourceTypes": ["Issue"], "allPublicTeams": true } })).await;
    }
    let body = a.gql(create, json!({ "i": { "url": "https://example.com/w/20", "resourceTypes": ["Issue"], "allPublicTeams": true } })).await;
    assert!(body["errors"][0]["message"].as_str().unwrap_or_default().contains("50"), "workspace quota: {body}");
    let n: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM webhooks", [], |r| r.get(0))).unwrap();
    assert_eq!(n, 50);
    // Deleting one makes room again.
    let id: String = a.store.with_conn(|c| c.query_row("SELECT id FROM webhooks LIMIT 1", [], |r| r.get(0))).unwrap();
    a.ok("mutation($id: String!) { webhookDelete(id: $id) { success } }", json!({ "id": id })).await;
    a.ok(create, json!({ "i": { "url": "https://example.com/w/again", "resourceTypes": ["Issue"], "allPublicTeams": true } })).await;
    // The same destination twice for one scope is refused, as a duplicate.
    let body = a.gql(create, json!({ "i": { "url": "https://example.com/w/again", "resourceTypes": ["Issue"], "allPublicTeams": true } })).await;
    assert!(body["errors"][0]["message"].as_str().unwrap_or_default().contains("already"), "duplicate: {body}");
}

// ---- API-15: retries end in auto-disable -------------------------------------------------------

#[tokio::test]
async fn webhooks_that_keep_failing_are_disabled_and_their_creator_is_told() {
    let a = app();
    let mut c = config();
    c.webhook_disable_after = 3;
    compat::webhooks::spawn(a.store.clone(), Arc::new(c));
    // Fails the first delivery's two attempts, then succeeds once, then fails for good.
    let (url, got) = receiver_with(|n| if n == 3 { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE }).await;
    let (id, _) = a.hook(&url, &["Issue"], None).await;
    let enabled = || a.store.with_conn(|c| c.query_row("SELECT enabled FROM webhooks WHERE id = ?1", [&id], |r| r.get::<_, i64>(0))).unwrap();
    let streak = || a.store.with_conn(|c| c.query_row("SELECT failed_deliveries FROM webhooks WHERE id = ?1", [&id], |r| r.get::<_, i64>(0))).unwrap();
    let settle = |n: usize| {
        let got = got.clone();
        async move {
            until(&got, |p| p.len() >= n).await;
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    };
    a.issue("One"); // attempts 1 and 2 fail: one failed delivery
    settle(2).await;
    assert_eq!(streak(), 1);
    a.issue("Two"); // attempt 3 succeeds: the streak resets
    settle(3).await;
    assert_eq!(streak(), 0, "a success resets the count");
    assert_eq!(enabled(), 1);
    for (i, t) in ["Three", "Four", "Five"].iter().enumerate() {
        a.issue(t);
        settle(3 + 2 * (i + 1)).await;
    }
    assert_eq!(enabled(), 0, "three failed deliveries in a row switch it off");
    // The failures read back with Linear's non-null fields (the settings page lists them).
    let d = a.ok("{ webhooks { nodes { enabled failures { id createdAt executionId url httpStatus responseOrError } } } }", json!({})).await;
    let failures = d["webhooks"]["nodes"][0]["failures"].as_array().unwrap().clone();
    assert!(failures.len() >= 6 && failures.iter().all(|f| f["createdAt"].is_string() && f["httpStatus"] == 503.0), "{failures:?}");
    assert_eq!(d["webhooks"]["nodes"][0]["enabled"], false);
    let reason: Option<String> = a.store.with_conn(|c| c.query_row("SELECT disabled_reason FROM webhooks WHERE id = ?1", [&id], |r| r.get(0))).unwrap();
    assert!(reason.unwrap_or_default().contains("3"), "the reason says why");
    // The creator gets an inbox notification about it.
    let (kind, data): (String, String) = a
        .store
        .with_conn(|c| c.query_row("SELECT kind, data FROM notifications WHERE user_id = ?1 AND kind = 'webhook_disabled'", [&a.admin], |r| Ok((r.get(0)?, r.get(1)?))))
        .unwrap();
    assert_eq!(kind, "webhook_disabled");
    assert!(data.contains(&id));
    // Nothing more is sent while it is off; turning it back on resets the count.
    let before = got.payloads().len();
    a.issue("Six");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(got.payloads().len(), before);
    a.ok("mutation($id: String!) { webhookUpdate(id: $id, input: { enabled: true }) { webhook { enabled } } }", json!({ "id": id })).await;
    assert_eq!(streak(), 0);
    let reason: Option<String> = a.store.with_conn(|c| c.query_row("SELECT disabled_reason FROM webhooks WHERE id = ?1", [&id], |r| r.get(0))).unwrap();
    assert!(reason.is_none());
}

// ---- API-13: other event streams ---------------------------------------------------------------

#[tokio::test]
async fn issue_sla_events_fire_when_set_at_high_risk_and_on_breach_once_each() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver().await;
    let (_, secret) = a.hook(&url, &["IssueSLA"], Some(&a.team)).await;
    let t0 = tangent_server::time::system_ms();
    a.store.set_now(Some(t0));
    let issue = a.issue("Customer is waiting");
    let breach = t0 + 10 * 3600 * 1000;
    a.mutate(&a.admin, "issues", &issue, "update", json!({ "sla_breaches_at": tangent_server::time::format_ts(breach) }));
    let p = until(&got, |p| find(p, "IssueSLA", "set").is_some()).await;
    let set = find(&p, "IssueSLA", "set").unwrap();
    assert_eq!(set["issueData"]["id"], json!(issue));
    assert_eq!(set["issueData"]["identifier"], "TNG-1");
    assert_eq!(set["url"], "http://tangent.test/issue/TNG-1");
    assert!(set["issueData"]["slaBreachesAt"].is_string());
    // High risk comes before the breach.
    let high: String = a.store.with_conn(|c| c.query_row("SELECT sla_high_risk_at FROM issues WHERE id = ?1", [&issue], |r| r.get(0))).unwrap();
    let high_ms = tangent_server::time::parse_ts(&high).unwrap();
    a.store.set_now(Some(high_ms + 1000));
    let p = until(&got, |p| find(p, "IssueSLA", "highRisk").is_some()).await;
    assert!(find(&p, "IssueSLA", "breached").is_none());
    a.store.set_now(Some(breach + 1000));
    let p = until(&got, |p| find(p, "IssueSLA", "breached").is_some()).await;
    assert!(find(&p, "IssueSLA", "breached").is_some());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let p = got.payloads();
    for action in ["set", "highRisk", "breached"] {
        assert_eq!(p.iter().filter(|x| x["action"] == action).count(), 1, "{action} once");
    }
    for d in got.0.lock().unwrap().iter() {
        verify(&secret, d);
    }
    // Issues not subscribed to (another type) never hear about it.
    assert!(p.iter().all(|x| x["type"] == "IssueSLA"));
}

/// An installed app's webhook hears its own de-authorization, changes to the teams it can reach,
/// and inbox notifications for its user (assignments, mentions).
#[tokio::test]
async fn app_webhooks_hear_revocation_team_access_changes_and_their_notifications() {
    let a = app();
    let (private, _) = seed::create_team(&a.store, &a.admin, "SEC", "Security", "#222").unwrap();
    a.mutate(&a.admin, "teams", &private, "update", json!({ "private": true }));
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver().await;
    let input = compat::apps::AppInput { name: Some("Helper".into()), redirect_uris: Some(vec!["https://example.com/cb".into()]), webhook_url: Some(url.clone()), ..Default::default() };
    let reg = compat::apps::create(&a.store, &a.admin, &input).unwrap();
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let signing = reg["webhookSecret"].as_str().unwrap().to_string();
    let origin = tangent_server::audit::Origin::default();
    let app_rec = compat::apps::app(&a.store, &cid).unwrap();
    let actor = compat::apps::install(&a.store, &app_rec, &a.admin, &["read".into(), "write".into()], &[], &origin).unwrap();

    // The admin gives the app a private team too.
    let app_rec = compat::apps::app(&a.store, &cid).unwrap();
    compat::apps::install(&a.store, &app_rec, &a.admin, &["read".into(), "write".into()], std::slice::from_ref(&private), &origin).unwrap();
    let p = until(&got, |p| find(p, "PermissionChange", "teamAccessChanged").is_some()).await;
    let change = find(&p, "PermissionChange", "teamAccessChanged").unwrap();
    assert_eq!(change["addedTeamIds"], json!([private]));
    assert_eq!(change["removedTeamIds"], json!([]));
    assert_eq!(change["canAccessAllPublicTeams"], true);
    assert_eq!(change["oauthClientId"], json!(cid));
    assert_eq!(change["appUserId"], json!(actor));

    // Mentioning the app's user in a comment is an inbox notification for it.
    let issue = a.issue("For the bot");
    let body = format!("[@Helper](tangent://user/{actor}) can you take a look?");
    a.mutate(&a.admin, "comments", &uuid::Uuid::new_v4().to_string(), "create", json!({ "issue_id": issue, "body": body }));
    let p = until(&got, |p| find(p, "AppUserNotification", "issueCommentMention").is_some()).await;
    let n = find(&p, "AppUserNotification", "issueCommentMention").expect("mention notification");
    assert_eq!(n["appUserId"], json!(actor));
    assert_eq!(n["notification"]["type"], "issueCommentMention");
    assert_eq!(n["notification"]["issue"]["identifier"], "TNG-1");
    assert_eq!(n["notification"]["actor"]["id"], json!(a.admin));
    assert!(n["notification"]["comment"]["body"].as_str().unwrap().contains("take a look"));
    // A mention of the app in a private team it was not given is not sent.
    let (hidden, _) = seed::create_team(&a.store, &a.admin, "HID", "Hidden", "#333").unwrap();
    a.mutate(&a.admin, "teams", &hidden, "update", json!({ "private": true }));
    let secret_issue = uuid::Uuid::new_v4().to_string();
    a.mutate(&a.admin, "issues", &secret_issue, "create", json!({ "team_id": hidden, "title": "Hidden work" }));
    a.mutate(&a.admin, "comments", &uuid::Uuid::new_v4().to_string(), "create", json!({ "issue_id": secret_issue, "body": format!("[@Helper](tangent://user/{actor}) psst") }));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(got.payloads().iter().filter(|p| p["type"] == "AppUserNotification").count(), 1, "nothing about a team the app cannot see");

    // Uninstalling tells the app, signed with its signing secret, even though its webhook is gone.
    let req = Request::delete(format!("/api/oauth/apps/{cid}/install")).header(header::AUTHORIZATION, &a.key).body(Body::empty()).unwrap();
    assert_eq!(a.router.clone().oneshot(req).await.unwrap().status(), StatusCode::OK);
    let p = until(&got, |p| find(p, "OAuthApp", "revoked").is_some()).await;
    let revoked = find(&p, "OAuthApp", "revoked").expect("revocation");
    assert_eq!(revoked["oauthClientId"], json!(cid));
    assert!(revoked["organizationId"].is_string());
    for d in got.0.lock().unwrap().iter() {
        verify(&signing, d);
    }
}

// ---- wave 11 fixes ---------------------------------------------------------------------------

/// The admin list holds the workspace's webhooks only: an installed app's webhook is the
/// app's (it is not listed, rotated, changed or deleted there, and doesn't count to the quota).
#[tokio::test]
async fn the_webhook_list_leaves_out_installed_apps_webhooks() {
    let a = app();
    let input = compat::apps::AppInput { name: Some("Helper".into()), redirect_uris: Some(vec!["https://example.com/cb".into()]), webhook_url: Some("https://example.com/app-hook".into()), ..Default::default() };
    let reg = compat::apps::create(&a.store, &a.admin, &input).unwrap();
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let app_rec = compat::apps::app(&a.store, &cid).unwrap();
    compat::apps::install(&a.store, &app_rec, &a.admin, &["read".into()], &[], &tangent_server::audit::Origin::default()).unwrap();
    let app_hook: String = a.store.with_conn(|c| c.query_row("SELECT id FROM webhooks WHERE app_client_id = ?1", [&cid], |r| r.get(0))).unwrap();
    let (mine, _) = a.hook("https://example.com/mine", &["Issue"], None).await;
    let d = a.ok("{ webhooks { nodes { id } } }", json!({})).await;
    assert_eq!(d["webhooks"]["nodes"], json!([{ "id": mine }]), "{d}");
    let d = a.ok("query($id: String!) { team(id: $id) { webhooks { nodes { id } } } }", json!({ "id": a.team })).await;
    assert_eq!(d["team"]["webhooks"]["nodes"], json!([]));
    let body = a.gql("mutation($id: String!) { webhookUpdate(id: $id, input: { label: \"x\" }) { success } }", json!({ "id": app_hook })).await;
    assert!(body["errors"].is_array(), "{body}");
    let body = a.gql("mutation($id: String!) { webhookDelete(id: $id) { success } }", json!({ "id": app_hook })).await;
    assert!(body["errors"].is_array(), "{body}");
    let still: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM webhooks WHERE id = ?1", [&app_hook], |r| r.get(0))).unwrap();
    assert_eq!(still, 1);
}

/// `consecutiveFailures` is the current streak (a success or re-enabling resets it);
/// `totalFailures` counts every failed delivery.
#[tokio::test]
async fn webhooks_report_their_failure_streak_and_total() {
    let a = app();
    let mut c = config();
    c.webhook_disable_after = 10;
    compat::webhooks::spawn(a.store.clone(), Arc::new(c));
    // Delivery 1 fails (attempts 1, 2), delivery 2 succeeds (3), delivery 3 fails (4, 5).
    let (url, got) = receiver_with(|n| if n == 3 { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE }).await;
    let (id, _) = a.hook(&url, &["Issue"], None).await;
    let counts = || async {
        let d = a.ok("query($id: String!) { webhook(id: $id) { consecutiveFailures totalFailures } }", json!({ "id": id })).await;
        (d["webhook"]["consecutiveFailures"].as_i64().unwrap(), d["webhook"]["totalFailures"].as_i64().unwrap())
    };
    let settle = |n: usize| {
        let got = got.clone();
        async move {
            until(&got, |p| p.len() >= n).await;
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    };
    a.issue("One");
    settle(2).await;
    assert_eq!(counts().await, (1, 1));
    a.issue("Two");
    settle(3).await;
    assert_eq!(counts().await, (0, 1), "a success ends the streak, not the total");
    a.issue("Three");
    settle(5).await;
    assert_eq!(counts().await, (1, 2));
    a.ok("mutation($id: String!) { webhookUpdate(id: $id, input: { enabled: false }) { success } }", json!({ "id": id })).await;
    a.ok("mutation($id: String!) { webhookUpdate(id: $id, input: { enabled: true }) { success } }", json!({ "id": id })).await;
    assert_eq!(counts().await, (0, 2), "re-enabling starts a fresh streak");
}

/// A team webhook for workspace-level events only could never fire, so it is refused; the
/// one-per-URL-per-scope rule holds for changes too.
#[tokio::test]
async fn team_webhooks_need_team_events_and_urls_stay_unique_per_scope() {
    let a = app();
    let create = "mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { success } }";
    let body = a.gql(create, json!({ "i": { "url": "https://example.com/people", "resourceTypes": ["User", "Initiative"], "teamId": a.team } })).await;
    assert!(body["errors"][0]["message"].as_str().unwrap_or_default().contains("workspace-wide"), "{body}");
    a.ok(create, json!({ "i": { "url": "https://example.com/people", "resourceTypes": ["User", "Issue"], "teamId": a.team } })).await;
    a.ok(create, json!({ "i": { "url": "https://example.com/people", "resourceTypes": ["User"], "allPublicTeams": true } })).await;
    // Changing a team webhook's types to workspace-level ones only is refused too.
    let (one, _) = a.hook("https://example.com/one", &["Issue"], Some(&a.team)).await;
    let body = a.gql("mutation($id: String!) { webhookUpdate(id: $id, input: { resourceTypes: [\"User\"] }) { success } }", json!({ "id": one })).await;
    assert!(body["errors"].is_array(), "{body}");
    // Moving it to a URL another webhook of the same scope uses is a duplicate.
    let body = a.gql("mutation($id: String!) { webhookUpdate(id: $id, input: { url: \"https://example.com/people\" }) { success } }", json!({ "id": one })).await;
    assert!(body["errors"][0]["message"].as_str().unwrap_or_default().contains("already"), "{body}");
    // Its own URL again, or one free in its scope, is fine.
    a.ok("mutation($id: String!) { webhookUpdate(id: $id, input: { url: \"https://example.com/one\" }) { success } }", json!({ "id": one })).await;
    a.ok("mutation($id: String!) { webhookUpdate(id: $id, input: { url: \"https://example.com/two\" }) { success } }", json!({ "id": one })).await;
}

/// Creates racing for the last slots never pass the quota together.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn parallel_webhook_creates_never_pass_the_quota_together() {
    let a = app();
    let create = "mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { success } }";
    for n in 0..48 {
        a.ok(create, json!({ "i": { "url": format!("https://example.com/w/{n}"), "resourceTypes": ["Issue"], "allPublicTeams": true } })).await;
    }
    let mut tasks = vec![];
    for n in 0..16 {
        let (router, key) = (a.router.clone(), a.key.clone());
        tasks.push(tokio::spawn(async move { gql_as(&router, &key, create, json!({ "i": { "url": format!("https://example.com/race/{n}"), "resourceTypes": ["Issue"], "allPublicTeams": true } })).await }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let n: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM webhooks", [], |r| r.get(0))).unwrap();
    assert_eq!(n, 50);
}

/// `OAuthApp revoked` goes only to an app whose webhook is on.
#[tokio::test]
async fn a_switched_off_app_webhook_hears_no_revocation() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver().await;
    let input = compat::apps::AppInput { name: Some("Quiet".into()), redirect_uris: Some(vec!["https://example.com/cb".into()]), webhook_url: Some(url), ..Default::default() };
    let reg = compat::apps::create(&a.store, &a.admin, &input).unwrap();
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let app_rec = compat::apps::app(&a.store, &cid).unwrap();
    compat::apps::install(&a.store, &app_rec, &a.admin, &["read".into()], &[], &tangent_server::audit::Origin::default()).unwrap();
    a.store.with_conn(|c| c.execute("UPDATE webhooks SET enabled = 0 WHERE app_client_id = ?1", [&cid])).unwrap();
    let req = Request::delete(format!("/api/oauth/apps/{cid}/install")).header(header::AUTHORIZATION, &a.key).body(Body::empty()).unwrap();
    assert_eq!(a.router.clone().oneshot(req).await.unwrap().status(), StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(find(&got.payloads(), "OAuthApp", "revoked").is_none(), "{:?}", got.payloads());
}

#[tokio::test]
async fn app_inbox_follows_delegation_mentions_and_reactions_without_duplicate_or_self_notifications() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver().await;
    let input = compat::apps::AppInput { name: Some("Helper".into()), redirect_uris: Some(vec!["https://example.com/cb".into()]), webhook_url: Some(url), ..Default::default() };
    let reg = compat::apps::create(&a.store, &a.admin, &input).unwrap();
    let client = reg["clientId"].as_str().unwrap();
    let rec = compat::apps::app(&a.store, client).unwrap();
    let scopes = ["read", "write", "app:assignable", "app:mentionable"].map(String::from);
    let actor = compat::apps::install(&a.store, &rec, &a.admin, &scopes, &[], &Default::default()).unwrap();
    let issue = a.issue("Delegate this");
    let id = || uuid::Uuid::new_v4().to_string();
    let mention = format!("[@Helper](tangent://user/{actor}) check this");
    let state: String = a.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'started' LIMIT 1", [&a.team], |r| r.get(0))).unwrap();
    a.mutate(&a.admin, "issues", &issue, "update", json!({"assignee_id": actor}));
    a.mutate(&a.admin, "issues", &issue, "update", json!({"state_id": state}));
    a.mutate(&a.admin, "issues", &issue, "update", json!({"description": mention}));
    a.mutate(&a.admin, "issues", &issue, "update", json!({"description": format!("{mention} please")}));
    a.mutate(&a.admin, "comments", &id(), "create", json!({"issue_id": issue, "body": mention}));
    a.mutate(&a.admin, "comments", &id(), "create", json!({"issue_id": issue, "body": "An update"}));
    let comment = id();
    a.mutate(&actor, "comments", &comment, "create", json!({"issue_id": issue, "body": "I am on it"}));
    a.mutate(&a.admin, "reactions", &id(), "create", json!({"comment_id": comment, "emoji": "👍"}));
    let own = id();
    a.mutate(&actor, "issues", &own, "create", json!({"team_id": a.team, "title": "From the app"}));
    a.mutate(&a.admin, "reactions", &id(), "create", json!({"issue_id": own, "emoji": "🎉"}));
    let actions = ["issueAssignedToYou", "issueStatusChanged", "issueMention", "issueCommentMention", "issueNewComment",
                   "issueCommentReaction", "issueEmojiReaction", "issueUnassignedFromYou"];
    let p = until(&got, |p| find(p, "AppUserNotification", "issueNewComment").is_some()).await;
    assert!(find(&p, "AppUserNotification", "issueNewComment").is_some());
    a.mutate(&a.admin, "issues", &issue, "update", json!({"delegate_id": null}));
    let p = until(&got, |p| actions.iter().all(|act| find(p, "AppUserNotification", act).is_some())).await;
    for action in actions {
        let found: Vec<_> = p.iter().filter(|p| p["type"] == "AppUserNotification" && p["action"] == action).collect();
        assert_eq!(found.len(), 1, "{action}");
        let n = &found[0]["notification"];
        assert_eq!(n["actorId"], a.admin);
        assert_eq!(n["userId"], actor);
        assert_eq!(n["issue"]["team"]["key"], "TNG");
        if action == "issueCommentReaction" {
            assert_eq!(n["commentId"], comment);
            assert_eq!(n["reactionEmoji"], "👍");
        } else if action == "issueEmojiReaction" {
            assert_eq!(n["issueId"], own);
            assert_eq!(n["reactionEmoji"], "🎉");
        }
    }
    for d in got.0.lock().unwrap().iter() {
        if serde_json::from_slice::<Value>(&d.1).unwrap()["type"] == "AppUserNotification" { verify(reg["webhookSecret"].as_str().unwrap(), d); }
    }
}

async fn patch_app(a: &App, client: &str, patch: Value, status: StatusCode) -> Value {
    let req = Request::patch(format!("/api/oauth/apps/{client}")).header(header::AUTHORIZATION, &a.key).header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(patch.to_string())).unwrap();
    let response = a.router.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), status);
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

#[tokio::test]
async fn event_selections_and_restricted_reach_follow_an_existing_install() {
    use tangent_server::agent_apps::routes::store_reach;
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver().await;
    let other = seed::create_team(&a.store, &a.admin, "OTH", "Other", "#222").unwrap().0;
    let input = compat::apps::AppInput {
        name: Some("Helper".into()), redirect_uris: Some(vec!["https://example.com/cb".into()]),
        webhook_events: Some(vec!["IssueSLA".into(), "PermissionChange".into()]), ..Default::default()
    };
    let reg = compat::apps::create(&a.store, &a.admin, &input).unwrap();
    let client = reg["clientId"].as_str().unwrap();
    let rec = compat::apps::app(&a.store, client).unwrap();
    let actor = compat::apps::install(&a.store, &rec, &a.admin, &["read".into(), "write".into()], &[], &Default::default()).unwrap();
    let r = patch_app(&a, client, json!({"webhookUrl": url}), StatusCode::OK).await;
    assert_eq!(r["webhookEvents"], json!(["IssueSLA", "PermissionChange"]));
    for bad in [json!(["Issue"]), json!(["IssueSLA", "IssueSLA"])] {
        patch_app(&a, client, json!({"webhookEvents": bad}), StatusCode::BAD_REQUEST).await;
    }
    for _ in 0..2 { store_reach(&a.store, client, Some(std::slice::from_ref(&a.team))).unwrap(); }
    let p = until(&got, |p| find(p, "PermissionChange", "teamAccessChanged").is_some()).await;
    let change = find(&p, "PermissionChange", "teamAccessChanged").unwrap();
    assert_eq!(change["removedTeamIds"], json!([other]));
    assert_eq!(change["canAccessAllPublicTeams"], false);
    let deadline = tangent_server::time::format_ts(tangent_server::time::system_ms() + 10 * 3600 * 1000);
    let issue = a.issue("Public work");
    a.mutate(&a.admin, "issues", &issue, "update", json!({"sla_breaches_at": deadline, "description": format!("[@Helper](tangent://user/{actor})")}));
    let hidden = uuid::Uuid::new_v4().to_string();
    a.mutate(&a.admin, "issues", &hidden, "create", json!({"team_id": other, "title": "Outside reach", "sla_breaches_at": deadline}));
    let p = until(&got, |p| find(p, "IssueSLA", "set").is_some()).await;
    assert_eq!(find(&p, "IssueSLA", "set").unwrap()["issueData"]["id"], issue);
    tokio::time::sleep(Duration::from_millis(180)).await;
    assert!(!got.payloads().iter().any(|p| p.to_string().contains("Outside reach")));
    let r = patch_app(&a, client, json!({"webhookEvents": []}), StatusCode::OK).await;
    assert_eq!(r["webhookEvents"], json!([]));
    store_reach(&a.store, client, None).unwrap();
    a.mutate(&a.admin, "issues", &hidden, "update", json!({"sla_breaches_at": tangent_server::time::format_ts(tangent_server::time::system_ms() + 24 * 3600 * 1000)}));
    tokio::time::sleep(Duration::from_millis(180)).await;
    let req = Request::delete(format!("/api/oauth/apps/{client}/install")).header(header::AUTHORIZATION, &a.key).body(Body::empty()).unwrap();
    assert_eq!(a.router.clone().oneshot(req).await.unwrap().status(), StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(180)).await;
    let p = got.payloads();
    assert_eq!(p.iter().filter(|x| x["type"] == "PermissionChange").count(), 1);
    assert_eq!(p.iter().filter(|x| x["type"] == "IssueSLA").count(), 1);
    assert!(!p.iter().any(|x| x["type"] == "OAuthApp" || x["type"] == "AppUserNotification"));
    assert!(p.iter().any(|x| x["data"]["id"] == hidden), "data delivery continues when optional events are off");
}

#[tokio::test]
async fn public_team_creation_and_privacy_notify_only_apps_whose_access_changes() {
    let a = app();
    compat::webhooks::spawn(a.store.clone(), Arc::new(config()));
    let (url, got) = receiver().await;
    let input = compat::apps::AppInput { name: Some("Helper".into()), redirect_uris: Some(vec!["https://example.com/cb".into()]), webhook_url: Some(url), ..Default::default() };
    let reg = compat::apps::create(&a.store, &a.admin, &input).unwrap();
    let client = reg["clientId"].as_str().unwrap();
    let rec = compat::apps::app(&a.store, client).unwrap();
    compat::apps::install(&a.store, &rec, &a.admin, &["read".into()], &[], &Default::default()).unwrap();
    let (new, _) = seed::create_team(&a.store, &a.admin, "NEW", "New", "#333").unwrap();
    a.mutate(&a.admin, "teams", &new, "update", json!({"private": true}));
    let events = until(&got, |p| p.iter().filter(|e| e["type"] == "PermissionChange").count() >= 2).await;
    assert!(events.iter().any(|e| e["addedTeamIds"] == json!([new]) && e["canAccessAllPublicTeams"] == true));
    assert!(events.iter().any(|e| e["removedTeamIds"] == json!([new]) && e["canAccessAllPublicTeams"] == true));
    tangent_server::agent_apps::routes::store_reach(&a.store, client, Some(std::slice::from_ref(&a.team))).unwrap();
    a.mutate(&a.admin, "teams", &new, "update", json!({"private": false}));
    let events = until(&got, |p| p.iter().any(|e| e["canAccessAllPublicTeams"] == false)).await;
    assert!(events.iter().any(|e| e["canAccessAllPublicTeams"] == false && e["addedTeamIds"] == json!([]) && e["removedTeamIds"] == json!([])));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(got.payloads().iter().filter(|e| e["type"] == "PermissionChange").count(), 3);
    for d in got.0.lock().unwrap().iter() { verify(reg["webhookSecret"].as_str().unwrap(), d); }
}

#[tokio::test]
async fn pending_app_retries_check_current_selection_and_reach() {
    let a = app();
    let mut conf = config();
    conf.webhook_retries = vec![Duration::from_millis(600)];
    compat::webhooks::spawn(a.store.clone(), Arc::new(conf));
    let (url, got) = receiver_with(|_| StatusCode::SERVICE_UNAVAILABLE).await;
    let input = compat::apps::AppInput { name: Some("Helper".into()), redirect_uris: Some(vec!["https://example.com/cb".into()]), webhook_url: Some(url), ..Default::default() };
    let reg = compat::apps::create(&a.store, &a.admin, &input).unwrap();
    let client = reg["clientId"].as_str().unwrap();
    let rec = compat::apps::app(&a.store, client).unwrap();
    let actor = compat::apps::install(&a.store, &rec, &a.admin, &["read".into()], &[], &Default::default()).unwrap();
    let mention = format!("[@Helper](tangent://user/{actor})");
    let issue = a.issue("Transient errors");
    a.mutate(&a.admin, "issues", &issue, "update", json!({"description": mention}));
    let first = until(&got, |p| find(p, "AppUserNotification", "issueMention").is_some()).await;
    assert!(find(&first, "AppUserNotification", "issueMention").is_some());
    patch_app(&a, client, json!({"webhookEvents": []}), StatusCode::OK).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let p = got.payloads();
    assert_eq!(p.iter().filter(|x| x["type"] == "AppUserNotification").count(), 1);
    assert_eq!(p.iter().filter(|x| x["type"] == "Issue" && x["action"] == "update").count(), 2);
    patch_app(&a, client, json!({"webhookEvents": ["AppUserNotification"]}), StatusCode::OK).await;
    a.mutate(&a.admin, "comments", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": issue, "body": mention}));
    let second = until(&got, |p| find(p, "AppUserNotification", "issueCommentMention").is_some() && find(p, "Comment", "create").is_some()).await;
    assert!(find(&second, "AppUserNotification", "issueCommentMention").is_some());
    tangent_server::agent_apps::routes::store_reach(&a.store, client, Some(&[])).unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let p = got.payloads();
    assert_eq!(p.iter().filter(|x| x["action"] == "issueCommentMention").count(), 1);
    assert_eq!(p.iter().filter(|x| x["type"] == "Comment").count(), 1);
}
