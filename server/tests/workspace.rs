//! The workspace (workspace.rs): settings, announcements, approved domains, the invite link,
//! leaving and coming back, and deletion with its 48-hour window (TEAM-02..06, MEM-19, MEM-20,
//! PREF-18, PREF-19).

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::auth::{self, AuthConfig, Email, Mailer};
use tangent_server::compat::Config;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const HOUR_MS: i64 = 60 * 60 * 1000;
const T0: i64 = 1_800_000_000_000;

struct App {
    router: Router,
    store: Arc<Store>,
    sent: Arc<Mutex<Vec<Email>>>,
    owner: String,
    admin: String,
    member: String,
    outsider: String,
    team: String,
    other_team: String,
}

fn app() -> App {
    let (mailer, sent) = Mailer::capture();
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let owner_id = store.create_user("Olive Owner", Some("olive@acme.test"), "#111").unwrap();
    auth::set_role(&store, &owner_id, "owner").unwrap();
    let admin_id = store.create_user("Ada Admin", Some("ada@acme.test"), "#222").unwrap();
    auth::set_role(&store, &admin_id, "admin").unwrap();
    let member_id = store.create_user("Max Member", Some("max@acme.test"), "#333").unwrap();
    auth::set_role(&store, &member_id, "member").unwrap();
    let outsider_id = store.create_user("Otto Other", Some("otto@acme.test"), "#444").unwrap();
    auth::set_role(&store, &outsider_id, "member").unwrap();
    let (team, _) = seed::create_team(&store, &owner_id, "TNG", "Tangent", "#000").unwrap();
    let (other_team, _) = seed::create_team(&store, &owner_id, "OPS", "Ops", "#000").unwrap();
    // Max is in TNG only; Otto is in OPS only (the seed's creator joins both).
    store.with_conn(|c| {
        c.execute("DELETE FROM team_members WHERE user_id IN (?1, ?2)", [&member_id, &outsider_id]).unwrap();
        c.execute("INSERT INTO team_members (id, team_id, user_id, created_at) VALUES ('m1', ?1, ?2, 'x')", [&team, &member_id]).unwrap();
        c.execute("INSERT INTO team_members (id, team_id, user_id, created_at) VALUES ('m2', ?1, ?2, 'x')", [&other_team, &outsider_id]).unwrap();
    });
    let owner = store.create_token(&owner_id, "native").unwrap();
    let admin = store.create_token(&admin_id, "native").unwrap();
    let member = store.create_token(&member_id, "native").unwrap();
    let outsider = store.create_token(&outsider_id, "native").unwrap();
    let store = Arc::new(store);
    let config = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer).with_server_name("Acme");
    App { router: router_full(store.clone(), Config::new("http://tangent.test"), config), store, sent, owner, admin, member, outsider, team, other_team }
}

impl App {
    async fn send(&self, token: Option<&str>, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn text(&self, path: &str) -> (StatusCode, String) {
        let res = self.router.clone().oneshot(Request::builder().uri(path).body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Wait for background email, then every email sent so far.
    async fn mail(&self, count: usize) -> Vec<Email> {
        for _ in 0..400 {
            let sent = self.sent.lock().unwrap().clone();
            if sent.len() >= count {
                return sent;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("expected {count} emails, got {:?}", self.sent.lock().unwrap());
    }

    fn mail_count(&self) -> usize {
        self.sent.lock().unwrap().len()
    }

    fn workspace_row(&self) -> Value {
        self.store.bootstrap().unwrap()["entities"]["workspace"][0].clone()
    }

    fn scalar(&self, sql: &str) -> i64 {
        self.store.with_conn(|c| c.query_row(sql, [], |r| r.get(0))).unwrap()
    }
}

fn six_digits_after(body: &str, marker: &str) -> String {
    let at = body.find(marker).unwrap_or_else(|| panic!("no '{marker}' in {body}")) + marker.len();
    body[at..].chars().filter(|c| c.is_ascii_digit()).take(6).collect()
}

// ---- TEAM-02, TEAM-03: settings ------------------------------------------------------------------

#[tokio::test]
async fn admins_edit_name_logo_url_key_and_fiscal_year_and_everyone_syncs_it() {
    let a = app();
    let dir = std::env::temp_dir().join(format!("tangent-ws-files-{}", uuid::Uuid::new_v4()));
    a.store.set_files_dir(Some(dir.clone()));
    // A fresh workspace is named after the server and starts its fiscal year in January.
    let row = a.workspace_row();
    assert_eq!(row["id"], "workspace");
    assert_eq!(row["fiscal_year_start_month"], 1);
    assert!(row["url_key"].as_str().is_some_and(|k| k.len() >= 3), "{row}");

    // Members read it; only admins change it.
    let (s, body) = a.send(Some(&a.member), "GET", "/api/workspace", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body["editable"], false);
    assert!(body.get("invite_link").is_none(), "members don't see joining settings: {body}");
    assert_eq!(a.send(Some(&a.member), "PATCH", "/api/workspace", Some(json!({"name": "Nope"}))).await.0, StatusCode::FORBIDDEN);

    // A logo is an uploaded file.
    let png = b"\x89PNG\r\n\x1a\n0000".to_vec();
    let req = Request::builder().method("POST").uri("/api/files").header("authorization", format!("Bearer {}", a.admin)).header("content-type", "image/png").header("x-filename", "logo.png");
    let res = a.router.clone().oneshot(req.body(Body::from(png)).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let file: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let logo = file["url"].as_str().unwrap().to_string();

    let (s, body) = a.send(Some(&a.admin), "PATCH", "/api/workspace", Some(json!({"name": "Acme Inc", "url_key": "acme", "fiscal_year_start_month": 4, "logo_url": logo}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let row = a.workspace_row();
    assert_eq!((row["name"].as_str(), row["url_key"].as_str(), row["fiscal_year_start_month"].as_i64()), (Some("Acme Inc"), Some("acme"), Some(4)));
    assert_eq!(row["logo_url"], json!(logo));
    // The change reached the op log (every replica gets it) and the audit log.
    let ops = a.scalar("SELECT COUNT(*) FROM ops WHERE entity = 'workspace'");
    assert!(ops >= 2, "{ops}");
    assert_eq!(a.scalar("SELECT COUNT(*) FROM audit_events WHERE type = 'workspace.updated'"), 1);

    // Bad values are refused, and sync cannot write the row.
    for bad in [json!({"name": ""}), json!({"url_key": "A B"}), json!({"url_key": "-x-"}), json!({"fiscal_year_start_month": 13}), json!({"logo_url": "https://elsewhere/x.png"}), json!({"deletion_due_at": "x"})] {
        assert_eq!(a.send(Some(&a.admin), "PATCH", "/api/workspace", Some(bad.clone())).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    let m = json!({"mutations": [{"entity": "workspace", "id": "workspace", "kind": "delete", "data": {}}]});
    assert_ne!(a.send(Some(&a.owner), "POST", "/api/mutate", Some(m)).await.0, StatusCode::OK);
    assert_eq!(a.workspace_row()["name"], "Acme Inc");
    // Clearing the logo.
    assert_eq!(a.send(Some(&a.admin), "PATCH", "/api/workspace", Some(json!({"logo_url": null}))).await.0, StatusCode::OK);
    assert!(a.workspace_row()["logo_url"].is_null());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_fiscal_year_start_moves_quarter_and_year_dates_of_projects() {
    let a = app();
    let project = |id: &str, kind: &str, data: Value| json!({"mutations": [{"entity": "projects", "id": id, "kind": kind, "data": data}]});
    let id = uuid::Uuid::new_v4().to_string();
    let target = |a: &App| -> String { a.store.with_conn(|c| c.query_row("SELECT target_date FROM projects WHERE id = ?1", [&id], |r| r.get(0))).unwrap() };
    // Calendar year: Q1 2027 ends in March.
    let (s, body) = a.send(Some(&a.owner), "POST", "/api/mutate", Some(project(&id, "create", json!({"name": "Launch", "team_ids": [a.team], "target_date": "2027-02-10", "target_date_resolution": "quarter"})))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(target(&a), "2027-03-31");
    // A fiscal year from February: the same day falls in Feb-Apr; a whole year ends in January.
    assert_eq!(a.send(Some(&a.admin), "PATCH", "/api/workspace", Some(json!({"fiscal_year_start_month": 2}))).await.0, StatusCode::OK);
    a.send(Some(&a.owner), "POST", "/api/mutate", Some(project(&id, "update", json!({"target_date": "2027-02-10", "target_date_resolution": "quarter"})))).await;
    assert_eq!(target(&a), "2027-04-30");
    a.send(Some(&a.owner), "POST", "/api/mutate", Some(project(&id, "update", json!({"target_date": "2027-02-10", "target_date_resolution": "year"})))).await;
    assert_eq!(target(&a), "2028-01-31");
}

// ---- TEAM-05: announcements ----------------------------------------------------------------------

#[tokio::test]
async fn announcements_reach_everyone_or_chosen_teams_by_inbox_and_email() {
    let a = app();
    assert_eq!(a.send(Some(&a.member), "POST", "/api/workspace/announcements", Some(json!({"title": "Hi", "body": "x"}))).await.0, StatusCode::FORBIDDEN);
    let (s, body) = a.send(Some(&a.admin), "POST", "/api/workspace/announcements", Some(json!({"title": "Office closed Friday", "body": "Enjoy the long weekend."}))).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    // Everyone but the author: owner, member, outsider.
    assert_eq!(body["recipients"], 3, "{body}");
    assert_eq!(body["emailed"], 3);
    assert_eq!(body["chat"], "not_configured");
    assert_eq!(a.scalar("SELECT COUNT(*) FROM notifications WHERE kind = 'announcement'"), 3);
    let mail = a.mail(3).await;
    assert!(mail.iter().all(|m| m.subject == "[Tangent] Office closed Friday" && m.body.contains("Enjoy the long weekend.")), "{mail:?}");
    let to: Vec<&str> = mail.iter().map(|m| m.to.as_str()).collect();
    assert!(to.contains(&"max@acme.test") && to.contains(&"otto@acme.test") && !to.contains(&"ada@acme.test"), "{to:?}");
    // The inbox item carries the text and syncs only to its recipient.
    let row: String = a.store.with_conn(|c| c.query_row("SELECT data FROM notifications WHERE kind = 'announcement' LIMIT 1", [], |r| r.get(0))).unwrap();
    let data: Value = serde_json::from_str(&row).unwrap();
    assert_eq!(data["title"], "Office closed Friday");

    // Chosen teams: only OPS members (Otto and the owner who created it).
    let (s, body) = a.send(Some(&a.admin), "POST", "/api/workspace/announcements", Some(json!({"title": "Ops sync moved", "body": "", "team_ids": [a.other_team]}))).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    assert_eq!(body["recipients"], 2, "{body}");
    let max: String = a.store.with_conn(|c| c.query_row("SELECT id FROM users WHERE email = 'max@acme.test'", [], |r| r.get(0))).unwrap();
    let max_items: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM notifications WHERE user_id = ?1 AND kind = 'announcement'", [&max], |r| r.get(0))).unwrap();
    assert_eq!(max_items, 1, "Max is not in OPS");
    let (_, list) = a.send(Some(&a.admin), "GET", "/api/workspace/announcements", None).await;
    assert_eq!(list["announcements"].as_array().unwrap().len(), 2);
    assert_eq!(a.send(Some(&a.admin), "POST", "/api/workspace/announcements", Some(json!({"title": "x", "team_ids": ["nope"]}))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(a.send(Some(&a.admin), "POST", "/api/workspace/announcements", Some(json!({"title": ""}))).await.0, StatusCode::BAD_REQUEST);
    let _ = a.team;
}

// ---- MEM-19: approved email domains --------------------------------------------------------------

#[tokio::test]
async fn people_on_an_approved_domain_join_without_an_invite() {
    let a = app();
    // Not approved yet: the sign-in start answers as always, but nothing is sent.
    let (s, _) = a.send(None, "POST", "/api/auth/email/start", Some(json!({"email": "nia@newco.test"}))).await;
    assert_eq!(s, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(a.mail_count(), 0);

    assert_eq!(a.send(Some(&a.member), "PUT", "/api/workspace/domains", Some(json!({"domains": ["newco.test"]}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(Some(&a.admin), "PUT", "/api/workspace/domains", Some(json!({"domains": ["not a domain"]}))).await.0, StatusCode::BAD_REQUEST);
    let (s, body) = a.send(Some(&a.admin), "PUT", "/api/workspace/domains", Some(json!({"domains": ["@NewCo.test", "newco.test"]}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["approved_domains"], json!(["newco.test"]));

    let (s, _) = a.send(None, "POST", "/api/auth/email/start", Some(json!({"email": "Nia.Nguyen@newco.test"}))).await;
    assert_eq!(s, StatusCode::OK);
    let mail = a.mail(1).await;
    assert_eq!(mail[0].to, "nia.nguyen@newco.test");
    let code = six_digits_after(&mail[0].body, "code to join Tangent is ");
    // A wrong code does nothing; the right one makes a member and signs them in.
    assert_eq!(a.send(None, "POST", "/api/auth/email/verify", Some(json!({"email": "nia.nguyen@newco.test", "code": "000000"}))).await.0, StatusCode::UNAUTHORIZED);
    let (s, body) = a.send(None, "POST", "/api/auth/email/verify", Some(json!({"email": "nia.nguyen@newco.test", "code": code}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["role"], "member");
    assert_eq!(body["user"]["name"], "Nia Nguyen");
    let token = body["token"].as_str().unwrap().to_string();
    assert_eq!(a.send(Some(&token), "GET", "/api/me", None).await.0, StatusCode::OK);
    // The code works once.
    assert_eq!(a.send(None, "POST", "/api/auth/email/verify", Some(json!({"email": "nia.nguyen@newco.test", "code": code}))).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(a.scalar("SELECT COUNT(*) FROM audit_events WHERE type = 'member.joined'"), 1);

    // Removing the domain stops new joins.
    assert_eq!(a.send(Some(&a.admin), "PUT", "/api/workspace/domains", Some(json!({"domains": []}))).await.0, StatusCode::OK);
    a.send(None, "POST", "/api/auth/email/start", Some(json!({"email": "zed@newco.test"}))).await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(a.mail_count(), 1);
}

// ---- MEM-20: invite link -------------------------------------------------------------------------

#[tokio::test]
async fn the_invite_link_lets_anyone_join_and_regenerating_it_kills_the_old_one() {
    let a = app();
    assert_eq!(a.send(Some(&a.member), "POST", "/api/workspace/invite-link", None).await.0, StatusCode::FORBIDDEN);
    let (s, body) = a.send(Some(&a.admin), "POST", "/api/workspace/invite-link", None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let link = body["invite_link"].as_str().unwrap().to_string();
    assert!(link.starts_with("https://tangent.example/join/join_"), "{link}");
    let code = link.rsplit('/').next().unwrap().to_string();
    // Admins see it on the workspace; the page asks for an email.
    let (_, ws) = a.send(Some(&a.admin), "GET", "/api/workspace", None).await;
    assert_eq!(ws["invite_link"], json!(link));
    let (s, html) = a.text(&format!("/join/{code}")).await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("Join Tangent") && html.contains("id=\"email\""), "{html}");

    // Reusable: two people join with the same link.
    for (i, email) in ["first@anywhere.test", "second@else.test"].iter().enumerate() {
        let (s, _) = a.send(None, "POST", &format!("/api/join/{code}"), Some(json!({"email": email}))).await;
        assert_eq!(s, StatusCode::OK);
        let mail = a.mail(i + 1).await;
        let c = six_digits_after(&mail[i].body, "code to join Tangent is ");
        let (s, body) = a.send(None, "POST", "/api/auth/email/verify", Some(json!({"email": email, "code": c, "name": format!("Person {i}")}))).await;
        assert_eq!(s, StatusCode::OK, "{body}");
        assert_eq!(body["user"]["name"], format!("Person {i}"));
        assert!(body["connect_url"].as_str().unwrap().starts_with("tangent://connect?"));
    }
    // An address already in the workspace gets no code (and no second account).
    a.send(None, "POST", &format!("/api/join/{code}"), Some(json!({"email": "max@acme.test"}))).await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(a.mail_count(), 2);

    // Regenerating: the old link is dead at once, the new one works.
    let (_, body) = a.send(Some(&a.admin), "POST", "/api/workspace/invite-link", None).await;
    let new_code = body["invite_link"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    assert_ne!(new_code, code);
    assert_eq!(a.send(None, "POST", &format!("/api/join/{code}"), Some(json!({"email": "third@x.test"}))).await.0, StatusCode::GONE);
    assert_eq!(a.text(&format!("/join/{code}")).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.send(None, "POST", &format!("/api/join/{new_code}"), Some(json!({"email": "third@x.test"}))).await.0, StatusCode::OK);
    // Turning it off.
    assert_eq!(a.send(Some(&a.admin), "DELETE", "/api/workspace/invite-link", None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(a.send(None, "POST", &format!("/api/join/{new_code}"), Some(json!({"email": "fourth@x.test"}))).await.0, StatusCode::GONE);
    assert_eq!(a.scalar("SELECT COUNT(*) FROM audit_events WHERE type = 'workspace.invite_link_reset'"), 2);
}

/// A join started with the invite link is checked against the current link when the code is
/// entered: after a reset (or turning the link off) the emailed code no longer joins.
#[tokio::test]
async fn a_join_started_from_a_link_that_was_reset_or_turned_off_does_not_complete() {
    let a = app();
    let link = |b: &Value| b["invite_link"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    let (_, body) = a.send(Some(&a.admin), "POST", "/api/workspace/invite-link", None).await;
    let code = link(&body);
    assert_eq!(a.send(None, "POST", &format!("/api/join/{code}"), Some(json!({"email": "late@x.test"}))).await.0, StatusCode::OK);
    let c = six_digits_after(&a.mail(1).await[0].body, "code to join Tangent is ");
    // The admin resets the link before the code is entered.
    let (_, body) = a.send(Some(&a.admin), "POST", "/api/workspace/invite-link", None).await;
    let new_code = link(&body);
    let (s, body) = a.send(None, "POST", "/api/auth/email/verify", Some(json!({"email": "late@x.test", "code": c}))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(a.scalar("SELECT COUNT(*) FROM users WHERE email = 'late@x.test'"), 0);
    // A join from the current link works; turning the link off stops one under way.
    assert_eq!(a.send(None, "POST", &format!("/api/join/{new_code}"), Some(json!({"email": "off@x.test"}))).await.0, StatusCode::OK);
    let c = six_digits_after(&a.mail(2).await[1].body, "code to join Tangent is ");
    assert_eq!(a.send(Some(&a.admin), "DELETE", "/api/workspace/invite-link", None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(a.send(None, "POST", "/api/auth/email/verify", Some(json!({"email": "off@x.test", "code": c}))).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(a.scalar("SELECT COUNT(*) FROM users WHERE email = 'off@x.test'"), 0);
}

/// A pending join code never swallows a sign-in code: an address that has an account by the
/// time it signs in uses its sign-in code, and an address with a pending invite gets no join.
#[tokio::test]
async fn a_pending_join_does_not_swallow_a_normal_sign_in_code() {
    let a = app();
    assert_eq!(a.send(Some(&a.admin), "PUT", "/api/workspace/domains", Some(json!({"domains": ["newco.test"]}))).await.0, StatusCode::OK);
    a.send(None, "POST", "/api/auth/email/start", Some(json!({"email": "nia@newco.test"}))).await;
    a.mail(1).await;
    // Meanwhile Nia gets an account another way (an admin's invite, accepted).
    let nia = a.store.create_user("Nia Nguyen", Some("nia@newco.test"), "#999").unwrap();
    auth::set_role(&a.store, &nia, "member").unwrap();
    a.send(None, "POST", "/api/auth/email/start", Some(json!({"email": "nia@newco.test"}))).await;
    let mail = a.mail(2).await;
    let code = six_digits_after(&mail[1].body, "sign-in code is ");
    let (s, body) = a.send(None, "POST", "/api/auth/email/verify", Some(json!({"email": "nia@newco.test", "code": code}))).await;
    assert_eq!(s, StatusCode::OK, "the sign-in code signs Nia in: {body}");
    assert_eq!(body["user"]["id"], nia.as_str());

    // An invited address on an approved domain (or using the link) gets no join code: the invite
    // decides its role and teams.
    let (s, body) = a.send(Some(&a.admin), "POST", "/api/invites", Some(json!({"emails": ["gia@newco.test"], "role": "guest"}))).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let before = a.mail_count();
    a.send(None, "POST", "/api/auth/email/start", Some(json!({"email": "gia@newco.test"}))).await;
    let (_, body) = a.send(Some(&a.admin), "POST", "/api/workspace/invite-link", None).await;
    let code = body["invite_link"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    a.send(None, "POST", &format!("/api/join/{code}"), Some(json!({"email": "gia@newco.test"}))).await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(a.mail_count(), before, "no join code for an invited address");
    assert_eq!(a.scalar("SELECT COUNT(*) FROM workspace_joins WHERE email = 'gia@newco.test'"), 0);
}

// ---- PREF-18: leave and come back ----------------------------------------------------------------

#[tokio::test]
async fn leaving_signs_you_out_and_only_an_admin_brings_you_back() {
    let a = app();
    a.send(Some(&a.admin), "PUT", "/api/workspace/domains", Some(json!({"domains": ["acme.test"]}))).await;
    let (s, body) = a.send(Some(&a.member), "POST", "/api/me/leave", None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["active"], false);
    assert_eq!(a.send(Some(&a.member), "GET", "/api/me", None).await.0, StatusCode::UNAUTHORIZED);
    // Neither email sign-in nor the approved domain (acme.test) lets them back in.
    a.send(None, "POST", "/api/auth/email/start", Some(json!({"email": "max@acme.test"}))).await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(a.mail_count(), 0, "no code for someone who left");
    assert_eq!(a.scalar("SELECT COUNT(*) FROM users WHERE lower(email) = 'max@acme.test'"), 1, "no second account");

    // An admin reactivates them; then email sign-in works again.
    let max: String = a.store.with_conn(|c| c.query_row("SELECT id FROM users WHERE email = 'max@acme.test'", [], |r| r.get(0))).unwrap();
    let (s, body) = a.send(Some(&a.admin), "PATCH", &format!("/api/users/{max}"), Some(json!({"active": true}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    a.send(None, "POST", "/api/auth/email/start", Some(json!({"email": "max@acme.test"}))).await;
    let mail = a.mail(1).await;
    let code = six_digits_after(&mail[0].body, "Your sign-in code is ");
    let (s, body) = a.send(None, "POST", "/api/auth/email/verify", Some(json!({"email": "max@acme.test", "code": code}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["id"], json!(max));
}

// ---- TEAM-06, PREF-19: deletion ------------------------------------------------------------------

async fn schedule(a: &App) -> Value {
    let before = a.mail_count();
    let (s, body) = a.send(Some(&a.owner), "POST", "/api/workspace/deletion", None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let mail = a.mail(before + 1).await;
    let m = mail.last().unwrap();
    assert_eq!(m.to, "olive@acme.test");
    let code = six_digits_after(&m.body, "Your confirmation code is ");
    let (s, body) = a.send(Some(&a.owner), "POST", "/api/workspace/deletion/confirm", Some(json!({"code": code}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    body
}

#[tokio::test]
async fn deletion_needs_the_owner_and_the_emailed_code_and_admins_can_abort_within_48_hours() {
    let a = app();
    assert_eq!(a.send(Some(&a.member), "POST", "/api/workspace/deletion", None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(Some(&a.admin), "POST", "/api/workspace/deletion", None).await.0, StatusCode::FORBIDDEN);
    // A wrong code schedules nothing.
    let (s, _) = a.send(Some(&a.owner), "POST", "/api/workspace/deletion", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(a.send(Some(&a.owner), "POST", "/api/workspace/deletion/confirm", Some(json!({"code": "123456x"}))).await.0, StatusCode::UNAUTHORIZED);
    assert!(a.workspace_row()["deletion_due_at"].is_null());

    let body = schedule(&a).await;
    let due = body["workspace"]["deletion_due_at"].as_str().unwrap().to_string();
    assert_eq!(due, tangent_server::time::format_ts(T0 + 48 * HOUR_MS));
    assert_eq!(body["admins_emailed"], 2, "owner and admin are told");
    let mail = a.mail(4).await;
    assert!(mail.iter().any(|m| m.to == "ada@acme.test" && m.subject.contains("will be deleted in 48 hours")), "{mail:?}");
    // Everyone's replica shows the countdown.
    assert_eq!(a.workspace_row()["deletion_due_at"], json!(due));

    // 47 hours later nothing has happened; a member cannot abort, an admin can.
    a.store.set_now(Some(T0 + 47 * HOUR_MS));
    a.store.tick().unwrap();
    assert_eq!(a.scalar("SELECT COUNT(*) FROM users WHERE kind = 'person'"), 4);
    assert_eq!(a.send(Some(&a.member), "DELETE", "/api/workspace/deletion", None).await.0, StatusCode::FORBIDDEN);
    let (s, body) = a.send(Some(&a.admin), "DELETE", "/api/workspace/deletion", None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body["workspace"]["deletion_due_at"].is_null());
    // Past the original time: still there.
    a.store.set_now(Some(T0 + 49 * HOUR_MS));
    a.store.tick().unwrap();
    assert_eq!(a.scalar("SELECT COUNT(*) FROM users WHERE kind = 'person'"), 4);
    assert_eq!(a.send(Some(&a.member), "GET", "/api/me", None).await.0, StatusCode::OK);
    assert_eq!(a.send(Some(&a.admin), "DELETE", "/api/workspace/deletion", None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.scalar("SELECT COUNT(*) FROM audit_events WHERE type = 'workspace.deletion_cancelled'"), 1);
}

#[tokio::test]
async fn a_deletion_that_runs_out_its_window_removes_everything_including_accounts() {
    let a = app();
    // The files folder is shared with something else: an unrelated file and folder live there.
    let dir = std::env::temp_dir().join(format!("tangent-ws-shared-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("backups")).unwrap();
    std::fs::write(dir.join("notes.txt"), b"not Tangent's").unwrap();
    std::fs::write(dir.join("backups").join("db.bak"), b"also not Tangent's").unwrap();
    a.store.set_files_dir(Some(dir.clone()));
    let saved = tangent_server::files::save(&a.store, b"uploaded by a member", "text/plain", "upload.txt", None).unwrap();
    let sha = saved["sha256"].as_str().unwrap().to_string();
    let blob = dir.join(&sha[..2]).join(&sha);
    assert!(blob.exists());
    let issue = json!({"mutations": [{"entity": "issues", "id": uuid::Uuid::new_v4().to_string(), "kind": "create", "data": {"team_id": a.team, "title": "Keep me?"}}]});
    assert_eq!(a.send(Some(&a.member), "POST", "/api/mutate", Some(issue)).await.0, StatusCode::OK);
    schedule(&a).await;
    a.store.set_now(Some(T0 + 48 * HOUR_MS - 1));
    a.store.tick().unwrap();
    assert_eq!(a.scalar("SELECT COUNT(*) FROM issues"), 1);

    a.store.set_now(Some(T0 + 48 * HOUR_MS));
    a.store.tick().unwrap();
    for table in ["users", "tokens", "issues", "teams", "team_members", "notifications", "audit_events", "invites", "files"] {
        assert_eq!(a.scalar(&format!("SELECT COUNT(*) FROM {table}")), 0, "{table} emptied");
    }
    // Every account is gone: tokens no longer work.
    for t in [&a.owner, &a.admin, &a.member, &a.outsider] {
        assert_eq!(a.send(Some(t), "GET", "/api/me", None).await.0, StatusCode::UNAUTHORIZED);
    }
    // What is left is a fresh, unnamed workspace: the next start sets it up like a new install.
    let row = a.workspace_row();
    assert_eq!(row["name"], "Tangent");
    assert!(row["deletion_due_at"].is_null());
    assert_eq!(a.store.user_count(), 0);
    // Tangent's own blob is gone; the folder and everything else in it stay.
    assert!(!blob.exists() && !dir.join(&sha[..2]).exists(), "the stored file is removed");
    assert_eq!(std::fs::read(dir.join("notes.txt")).unwrap(), b"not Tangent's");
    assert_eq!(std::fs::read(dir.join("backups").join("db.bak")).unwrap(), b"also not Tangent's");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn announcements_also_post_to_the_chat_webhook_when_one_is_set() {
    let a = app();
    // A stand-in chat service that records what it receives.
    let got: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
    let sink = got.clone();
    let chat = Router::new().route(
        "/hook",
        axum::routing::post(move |body: String| {
            let sink = sink.clone();
            async move {
                sink.lock().unwrap().push(body);
                "ok"
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, chat).await.unwrap() });

    assert_eq!(a.send(Some(&a.member), "PUT", "/api/workspace/chat-webhook", Some(json!({"url": "http://x.test/h"}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(Some(&a.admin), "PUT", "/api/workspace/chat-webhook", Some(json!({"url": "not a url"}))).await.0, StatusCode::BAD_REQUEST);
    // A loopback, private or link-local host is refused unless the operator allows them.
    for url in [format!("http://{addr}/hook"), "http://169.254.169.254/latest/meta-data".to_string(), "http://10.0.0.5/hook".to_string()] {
        let (s, body) = a.send(Some(&a.admin), "PUT", "/api/workspace/chat-webhook", Some(json!({"url": url}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{url}: {body}");
        assert!(body["error"]["message"].as_str().unwrap().contains("TANGENT_ALLOW_PRIVATE_OUTBOUND"), "{body}");
    }
    a.store.set_allow_private_outbound(true);
    let (s, _) = a.send(Some(&a.admin), "PUT", "/api/workspace/chat-webhook", Some(json!({"url": format!("http://{addr}/hook")}))).await;
    assert_eq!(s, StatusCode::OK);
    let (_, ws) = a.send(Some(&a.admin), "GET", "/api/workspace", None).await;
    assert_eq!(ws["chat_webhook"], true, "set, and the address itself is never shown again: {ws}");
    let (s, body) = a.send(Some(&a.admin), "POST", "/api/workspace/announcements", Some(json!({"title": "Release freeze", "body": "No merges after 5pm."}))).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    assert_eq!(body["chat"], "sent");
    let posted = got.lock().unwrap().clone();
    assert_eq!(posted.len(), 1);
    let message: Value = serde_json::from_str(&posted[0]).unwrap();
    assert!(message["text"].as_str().unwrap().contains("Release freeze") && message["text"].as_str().unwrap().contains("No merges after 5pm."), "{message}");
    // A failing chat service: only its status is kept, never what it answered.
    let bad = Router::new().route("/hook", axum::routing::post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "SECRET-INTERNAL-DETAIL stack trace") }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bad_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, bad).await.unwrap() });
    assert_eq!(a.send(Some(&a.admin), "PUT", "/api/workspace/chat-webhook", Some(json!({"url": format!("http://{bad_addr}/hook")}))).await.0, StatusCode::OK);
    let (_, body) = a.send(Some(&a.admin), "POST", "/api/workspace/announcements", Some(json!({"title": "Broken"}))).await;
    assert_eq!(body["chat"], "failed: the server answered HTTP 500", "{body}");
    let (_, list) = a.send(Some(&a.admin), "GET", "/api/workspace/announcements", None).await;
    assert!(!list.to_string().contains("SECRET-INTERNAL-DETAIL"), "{list}");
    // After the operator takes the permission back, sending checks again and refuses.
    a.store.set_allow_private_outbound(false);
    let (_, body) = a.send(Some(&a.admin), "POST", "/api/workspace/announcements", Some(json!({"title": "Refused"}))).await;
    assert!(body["chat"].as_str().unwrap().starts_with("failed:") && body["chat"].as_str().unwrap().contains("private"), "{body}");
    a.store.set_allow_private_outbound(true);
    // Removing it stops chat delivery.
    assert_eq!(a.send(Some(&a.admin), "PUT", "/api/workspace/chat-webhook", Some(json!({"url": null}))).await.0, StatusCode::OK);
    let (_, body) = a.send(Some(&a.admin), "POST", "/api/workspace/announcements", Some(json!({"title": "Again"}))).await;
    assert_eq!(body["chat"], "not_configured");
}
