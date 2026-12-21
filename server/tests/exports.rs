//! Exports (IMP-01, IMP-04, IMP-21, `exports.rs`): the workspace issue CSV goes out as an
//! emailed 12-hour link and is audited; owners download the roster, teams, team rosters and API
//! keys as CSV. Admins (MEM-07: exports are an owner's power), members and guests get none of it
//! (`tests/access.rs` `owners_alone_hold_billing_and_workspace_exports`).

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::auth::{self, AuthConfig, Email, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const T0: i64 = 1_800_000_000_000;
/// Export links last 12 hours.
const TTL_MS: i64 = 12 * 60 * 60 * 1000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Olga owns the workspace; Adam is a second owner and a member of the private team SEC; Mia is
/// a member and Gus a guest of TNG. HID is private and Adam is not in it.
struct App {
    router: Router,
    store: Arc<Store>,
    olga: String,
    adam: String,
    mia: String,
    gus: String,
    sent: Option<Arc<Mutex<Vec<Email>>>>,
    tok: std::collections::HashMap<String, String>,
}

fn app(with_mail: bool) -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let olga = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &olga, "owner").unwrap();
    let adam = store.create_user("Adam Admin", Some("adam@example.com"), "#222").unwrap();
    auth::set_role(&store, &adam, "owner").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#333").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let gus = store.create_user("Gus Guest", Some("gus@example.com"), "#444").unwrap();
    auth::set_role(&store, &gus, "guest").unwrap();
    let (tng, tng_states) = seed::create_team(&store, &olga, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &olga, "SEC", "Secret", "#000").unwrap();
    let (hid, _) = seed::create_team(&store, &olga, "HID", "Hidden", "#000").unwrap();
    store.mutate(&olga, None, &[m("teams", &sec, "update", json!({"private": true})), m("teams", &hid, "update", json!({"private": true})), m("teams", &tng, "update", json!({"estimates_enabled": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &gus), (&tng, &adam), (&sec, &adam)] {
        store.mutate(&olga, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    let bug = uuid::Uuid::new_v4().to_string();
    store.mutate(&olga, None, &[m("labels", &bug, "create", json!({"name": "Bug", "team_id": tng}))]).unwrap();
    let progress = tng_states.iter().find(|(n, _)| n == "In Progress").map(|(_, id)| id.clone()).unwrap();
    let issue = |team: &str, title: &str, extra: Value| {
        let id = uuid::Uuid::new_v4().to_string();
        let mut data = json!({"team_id": team, "title": title});
        data.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        store.mutate(&olga, None, &[m("issues", &id, "create", data)]).unwrap();
        id
    };
    issue(&tng, "Crash on \"save\", then quit", json!({"description": "Steps:\n1. open\n2. save", "state_id": progress, "priority": 2, "assignee_id": mia, "label_ids": [bug], "estimate": 3}));
    issue(&tng, "=HYPERLINK(\"x\")", json!({}));
    let gone = issue(&tng, "Trashed one", json!({}));
    store.mutate(&olga, None, &[m("issues", &gone, "update", json!({"trashed_at": "2027-01-01T00:00:00.000Z"}))]).unwrap();
    issue(&sec, "Secret plan", json!({}));
    issue(&hid, "Hidden plan", json!({}));
    let mut tok = std::collections::HashMap::new();
    for u in [&olga, &adam, &mia, &gus] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, sent) = if with_mail { let (m, s) = Mailer::capture(); (m, Some(s)) } else { (Mailer::None, None) };
    let config = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    let router = router_full(store.clone(), Config::new("http://tangent.test"), config);
    App { router, store, olga, adam, mia, gus, sent, tok }
}

impl App {
    async fn raw(&self, method: &str, path: &str, user: Option<&str>, body: Option<Value>) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(u) = user {
            req = req.header("authorization", format!("Bearer {}", self.tok[u]));
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap()).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn json(&self, method: &str, path: &str, user: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, _, text) = self.raw(method, path, Some(user), body).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    fn audit(&self, kind: &str) -> Vec<(Option<String>, Value)> {
        self.store.with_conn(|c| {
            let mut stmt = c.prepare("SELECT actor_id, data FROM audit_events WHERE type = ?1 ORDER BY id").unwrap();
            stmt.query_map([kind], |r| Ok((r.get::<_, Option<String>>(0)?, serde_json::from_str::<Value>(&r.get::<_, String>(1)?).unwrap())))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        })
    }

    fn mails(&self) -> Vec<Email> {
        self.sent.as_ref().unwrap().lock().unwrap().clone()
    }
}

fn token_in(body: &str) -> String {
    let at = body.find("https://tangent.example/exports/").expect("a download link in the email");
    body[at + "https://tangent.example/exports/".len()..].split_whitespace().next().unwrap().to_string()
}

#[tokio::test]
async fn workspace_issue_export_emails_a_link_that_expires_after_twelve_hours_and_is_audited() {
    let a = app(true);
    // Members and guests cannot export the workspace.
    for u in [&a.mia, &a.gus] {
        assert_eq!(a.json("POST", "/api/exports/issues", u, Some(json!({}))).await.0, StatusCode::FORBIDDEN);
    }
    assert!(a.mails().is_empty());

    let (s, b) = a.json("POST", "/api/exports/issues", &a.adam, Some(json!({"includePrivate": false}))).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["emailedTo"], "adam@example.com");
    assert_eq!(b["rows"], 2, "TNG's two live issues; the trashed one and private teams are left out: {b}");
    assert!(b.get("link").is_none(), "with email configured the link only goes by email: {b}");
    assert_eq!(b["expiresAt"], tangent_server::time::format_ts(T0 + TTL_MS));

    let mails = a.mails();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].to, "adam@example.com");
    assert!(mails[0].subject.contains("issue export is ready"), "{}", mails[0].subject);
    assert!(mails[0].body.contains("12 hours"), "{}", mails[0].body);
    assert!(mails[0].body.lines().all(|l| l.len() < 76), "short lines keep the mail 7-bit: {}", mails[0].body);
    let token = token_in(&mails[0].body);
    // Only a hash of the link's token is kept.
    let stored: String = a.store.with_conn(|c| c.query_row("SELECT token_hash FROM exports", [], |r| r.get(0)).unwrap());
    assert_ne!(stored, token);
    assert_eq!(stored, tangent_server::store::hash_token(&token));

    // The link works without signing in, while it lasts.
    let (s, h, csv) = a.raw("GET", &format!("/exports/{token}"), None, None).await;
    assert_eq!(s, StatusCode::OK, "{csv}");
    assert_eq!(h["content-type"], "text/csv; charset=utf-8");
    assert!(h["content-disposition"].to_str().unwrap().contains("tangent-issues-"), "{:?}", h["content-disposition"]);
    let lines: Vec<&str> = csv.split("\r\n").collect();
    assert_eq!(
        lines[0],
        "ID,Team,Title,Description,Status,Estimate,Priority,Project ID,Project,Creator,Assignee,Labels,Cycle Number,Cycle Name,Cycle Start,Cycle End,Created,Updated,Started,Triaged,Completed,Canceled,Archived,Due Date,Parent issue,Initiatives,Project Milestone ID,Project Milestone,SLA Status"
    );
    assert!(lines[1].starts_with("TNG-1,Tangent,\"Crash on \"\"save\"\", then quit\",\"Steps:\n1. open\n2. save\",In Progress,3,High,,,Olga Owner,Mia Member,Bug,"), "{}", lines[1]);
    assert!(lines[2].starts_with("TNG-2,Tangent,\"'=HYPERLINK(\"\"x\"\")\""), "a formula is defused: {}", lines[2]);
    assert!(!csv.contains("Trashed one") && !csv.contains("Secret plan") && !csv.contains("Hidden plan"), "{csv}");

    // Both the request and the download are in the audit log.
    let req = a.audit("workspace.export");
    assert_eq!(req.len(), 1);
    assert_eq!(req[0].0.as_deref(), Some(a.adam.as_str()));
    assert_eq!(req[0].1["kind"], "issues");
    assert_eq!(req[0].1["include_private"], false);
    assert_eq!(req[0].1["rows"], 2);
    assert_eq!(req[0].1["emailed_to"], "adam@example.com");
    let got = a.audit("workspace.export_downloaded");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0.as_deref(), Some(a.adam.as_str()));
    // The owner reads it through the audit API, filtered by type.
    let (s, log) = a.json("GET", "/api/audit?type=workspace.export", &a.olga, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(log["events"].as_array().map(|e| e.len()), Some(1), "{log}");

    // One minute before the 12 hours are up it still works; after it, 410 and the file is gone.
    a.store.set_now(Some(T0 + TTL_MS - 60_000));
    assert_eq!(a.raw("GET", &format!("/exports/{token}"), None, None).await.0, StatusCode::OK);
    a.store.set_now(Some(T0 + TTL_MS));
    let (s, _, text) = a.raw("GET", &format!("/exports/{token}"), None, None).await;
    assert_eq!(s, StatusCode::GONE, "{text}");
    let body: Option<String> = a.store.with_conn(|c| c.query_row("SELECT body FROM exports", [], |r| r.get(0)).unwrap());
    assert!(body.is_none(), "the file is dropped once the link expires");
    assert_eq!(a.audit("workspace.export_downloaded").len(), 2, "expired attempts are not counted as downloads");
    assert_eq!(a.raw("GET", "/exports/not-a-token", None, None).await.0, StatusCode::NOT_FOUND);

    // Admins see recent exports and whether they expired.
    let (s, list) = a.json("GET", "/api/exports", &a.adam, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list["exports"][0]["expired"], true, "{list}");
    assert_eq!(list["exports"][0]["downloads"], 2);
    assert_eq!(list["linkHours"], 12);
    assert_eq!(a.json("GET", "/api/exports", &a.mia, None).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn including_private_teams_adds_only_the_private_teams_the_admin_belongs_to() {
    let a = app(true);
    let (s, b) = a.json("POST", "/api/exports/issues", &a.adam, Some(json!({"includePrivate": true}))).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["rows"], 3, "{b}");
    let token = token_in(&a.mails()[0].body);
    assert!(a.mails()[0].body.contains("including the private teams you belong to"), "{}", a.mails()[0].body);
    let (_, _, csv) = a.raw("GET", &format!("/exports/{token}"), None, None).await;
    assert!(csv.contains("SEC-1,Secret,Secret plan"), "{csv}");
    assert!(!csv.contains("Hidden plan"), "a private team the admin is not in stays out: {csv}");
    assert_eq!(a.audit("workspace.export")[0].1["include_private"], true);
}

#[tokio::test]
async fn without_email_the_link_comes_back_in_the_answer() {
    let a = app(false);
    let (s, b) = a.json("POST", "/api/exports/issues", &a.adam, None).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert!(b["emailedTo"].is_null());
    assert_eq!(b["notEmailed"], "not_configured");
    let link = b["link"].as_str().unwrap();
    let path = link.strip_prefix("https://tangent.example").unwrap();
    assert_eq!(a.raw("GET", path, None, None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn admins_download_members_teams_rosters_and_api_keys_as_csv() {
    let a = app(true);
    let (s, _) = a.json("POST", "/api/invites", &a.olga, Some(json!({"emails": ["newbie@example.com"], "role": "member", "team_ids": []}))).await;
    assert!(s.is_success(), "{s}");
    let (s, key) = a.json("POST", "/api/api-keys", &a.mia, Some(json!({"label": "ci, nightly"}))).await;
    assert!(s.is_success(), "{key}");
    a.json("PATCH", &format!("/api/users/{}", a.gus), &a.olga, Some(json!({"active": false}))).await;

    let get = |path: &'static str, user: String| {
        let a = &a;
        async move { a.raw("GET", path, Some(&user), None).await }
    };
    let (s, h, members) = get("/api/admin/export/members.csv", a.adam.clone()).await;
    assert_eq!(s, StatusCode::OK, "{members}");
    assert!(h["content-disposition"].to_str().unwrap().contains("tangent-members-"));
    let lines: Vec<&str> = members.split("\r\n").filter(|l| !l.is_empty()).collect();
    assert_eq!(lines[0], "Name,Email,Role,Status,Teams,Joined");
    assert!(lines.iter().any(|l| l.starts_with("Adam Admin,adam@example.com,Owner,Active,\"SEC, TNG\",")), "{members}");
    assert!(lines.iter().any(|l| l.starts_with("Gus Guest,gus@example.com,Guest,Suspended,TNG,")), "{members}");
    assert!(lines.iter().any(|l| l.starts_with(",newbie@example.com,Member,Invited,")), "{members}");

    let (s, _, teams) = get("/api/admin/export/teams.csv", a.adam.clone()).await;
    assert_eq!(s, StatusCode::OK);
    assert!(teams.starts_with("Key,Name,Private,Members,Issues,Created\r\n"), "{teams}");
    assert!(teams.contains("\r\nSEC,Secret,Yes,"), "{teams}");
    assert!(teams.contains("\r\nTNG,Tangent,No,"), "{teams}");
    assert!(!teams.contains("HID"), "a private team the admin is not in stays out: {teams}");

    let (s, _, roster) = get("/api/admin/export/team-members.csv?team=TNG", a.adam.clone()).await;
    assert_eq!(s, StatusCode::OK);
    assert!(roster.starts_with("Team,Name,Email,Workspace role,Team role,Status,Added\r\n"), "{roster}");
    assert!(roster.contains("\r\nTNG,Mia Member,mia@example.com,Member,Member,Active,"), "{roster}");
    assert!(!roster.contains("\r\nSEC,"), "{roster}");

    let (s, _, keys) = get("/api/admin/export/api-keys.csv", a.adam.clone()).await;
    assert_eq!(s, StatusCode::OK);
    assert!(keys.starts_with("Label,Owner,Owner email,Permissions,Teams,Created\r\n"), "{keys}");
    assert!(keys.contains("\r\n\"ci, nightly\",Mia Member,mia@example.com,Full access,All teams,"), "{keys}");
    assert!(!keys.contains("tangent_"), "never the secret: {keys}");

    // AI usage history has its own export (ai/mod.rs).
    let (s, _, usage) = get("/api/ai/usage/export.csv", a.adam.clone()).await;
    assert_eq!(s, StatusCode::OK, "{usage}");

    for path in ["/api/admin/export/members.csv", "/api/admin/export/teams.csv", "/api/admin/export/team-members.csv", "/api/admin/export/api-keys.csv"] {
        assert_eq!(a.raw("GET", path, Some(&a.mia), None).await.0, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(a.raw("GET", path, Some(&a.olga), None).await.0, StatusCode::OK, "{path}");
    }
    assert_eq!(a.raw("GET", "/api/admin/export/secrets.csv", Some(&a.adam), None).await.0, StatusCode::NOT_FOUND);
    let kinds: Vec<String> = a.audit("workspace.export").iter().map(|(_, d)| d["kind"].as_str().unwrap_or_default().to_string()).collect();
    assert!(["members", "teams", "team-members", "api-keys"].iter().all(|k| kinds.iter().any(|x| x == k)), "{kinds:?}");
}

#[test]
fn sla_status_follows_the_risk_points_and_the_finish_time() {
    use tangent_server::exports::sla_status;
    let ts = tangent_server::time::format_ts;
    let (m, h, b) = (ts(T0 + 10), ts(T0 + 20), ts(T0 + 30));
    let at = |now: i64| sla_status(T0 + now, Some(&b), Some(&h), Some(&m), None);
    assert_eq!(at(0), "Low risk");
    assert_eq!(at(10), "Medium risk");
    assert_eq!(at(25), "High risk");
    assert_eq!(at(30), "Breached");
    assert_eq!(sla_status(T0 + 99, Some(&b), Some(&h), Some(&m), Some(&ts(T0 + 29))), "Achieved");
    assert_eq!(sla_status(T0 + 99, Some(&b), Some(&h), Some(&m), Some(&ts(T0 + 31))), "Failed");
    assert_eq!(sla_status(T0, None, None, None, None), "");
}

#[tokio::test]
async fn an_admin_without_an_address_gets_the_link_back_even_with_email_set_up() {
    let a = app(true);
    a.store.with_conn(|c| c.execute("UPDATE users SET email = NULL WHERE id = ?1", [&a.adam])).unwrap();
    let (s, b) = a.json("POST", "/api/exports/issues", &a.adam, None).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["notEmailed"], "no_address");
    assert!(b["link"].as_str().is_some_and(|l| l.contains("/exports/")));
    assert!(a.mails().is_empty());
}

/// The roster and API-key exports leave out private teams the exporting admin isn't in, as the
/// teams export does: a member's Teams column and an invite's teams skip them, and a key's are
/// counted, not named.
#[tokio::test]
async fn roster_and_key_exports_leave_out_private_teams_the_admin_is_not_in() {
    let a = app(true);
    let team = |key: &str| -> String { a.store.with_conn(|c| c.query_row("SELECT id FROM teams WHERE key = ?1", [key], |r| r.get(0))).unwrap() };
    let (tng, hid) = (team("TNG"), team("HID"));
    a.store.mutate(&a.olga, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": hid, "user_id": a.mia}))]).unwrap();
    tangent_server::compat::keys::create(&a.store, &a.olga, "hidden work", &tangent_server::compat::keys::Limits { scopes: None, teams: Some(vec![tng.clone(), hid.clone()]) }).unwrap();
    let (s, _) = a.json("POST", "/api/invites", &a.olga, Some(json!({"emails": ["spy@example.com"], "role": "member", "team_ids": [hid, tng]}))).await;
    assert!(s.is_success());

    let (s, _, members) = a.raw("GET", "/api/admin/export/members.csv", Some(&a.adam), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(members.contains("\r\nMia Member,mia@example.com,Member,Active,TNG,"), "{members}");
    assert!(members.contains("\r\n,spy@example.com,Member,Invited,TNG,"), "{members}");
    assert!(!members.contains("HID"), "{members}");
    let (s, _, keys) = a.raw("GET", "/api/admin/export/api-keys.csv", Some(&a.adam), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(keys.contains("\r\nhidden work,Olga Owner,olga@example.com,Full access,\"TNG, 1 other team\","), "{keys}");
    assert!(!keys.contains("HID") && !keys.contains(&hid), "{keys}");
    // Someone in HID sees it named.
    a.store.mutate(&a.olga, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": hid, "user_id": a.adam}))]).unwrap();
    let (_, _, members) = a.raw("GET", "/api/admin/export/members.csv", Some(&a.adam), None).await;
    assert!(members.contains("\r\nMia Member,mia@example.com,Member,Active,\"HID, TNG\","), "{members}");
}

#[tokio::test]
async fn a_parent_the_exporter_cant_see_is_left_blank() {
    let a = app(false);
    let id = |title: &str| -> String { a.store.with_conn(|c| c.query_row("SELECT id FROM issues WHERE title = ?1", [title], |r| r.get(0))).unwrap() };
    let tng: String = a.store.with_conn(|c| c.query_row("SELECT id FROM teams WHERE key = 'TNG'", [], |r| r.get(0))).unwrap();
    // Two TNG sub-issues: one under HID's issue (Adam isn't in HID), one under SEC's (he is).
    a.store
        .mutate(&a.olga, None, &[m("issues", "under-hidden", "create", json!({"team_id": tng, "title": "Child of hidden", "parent_id": id("Hidden plan")})), m("issues", "under-secret", "create", json!({"team_id": tng, "title": "Child of secret", "parent_id": id("Secret plan")}))])
        .unwrap();
    let (s, b) = a.json("POST", "/api/exports/issues", &a.adam, None).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let path = b["link"].as_str().unwrap().strip_prefix("https://tangent.example").unwrap().to_string();
    let (_, _, csv) = a.raw("GET", &path, None, None).await;
    let row = |title: &str| csv.lines().find(|l| l.contains(title)).unwrap_or_else(|| panic!("{title}: {csv}")).to_string();
    assert!(!csv.contains("HID-"), "a parent in a team the exporter can't see is blank: {}", row("Child of hidden"));
    assert!(row("Child of secret").contains(",SEC-1,"), "a parent the exporter sees is named: {}", row("Child of secret"));
}
