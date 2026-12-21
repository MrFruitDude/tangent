//! Membership and sign-in: roles, team membership, invites and email sign-in (docs/auth.md).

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

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const T0: i64 = 1_800_000_000_000;

struct App {
    router: Router,
    store: Arc<Store>,
    sent: Arc<Mutex<Vec<Email>>>,
    admin: String,
    admin_token: String,
    team: String,
}

fn app() -> App {
    let (mailer, sent) = Mailer::capture();
    app_with(mailer, sent)
}

fn app_with(mailer: Mailer, sent: Arc<Mutex<Vec<Email>>>) -> App {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada <b>Admin</b>", Some("ada@example.com"), "#123").unwrap();
    auth::set_role(&store, &admin, "admin").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    let admin_token = store.create_token(&admin, "native").unwrap();
    let store = Arc::new(store);
    let config = AuthConfig::new(Some("https://tangent.example/".into()), "http://tangent.test", mailer).with_server_name("Acme");
    App { router: router_full(store.clone(), Config::new("http://tangent.test"), config), store, sent, admin, admin_token, team }
}

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn rows(store: &Store, entity: &str) -> Vec<Value> {
    store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().clone()
}

fn is_member(store: &Store, team: &str, user: &str) -> bool {
    rows(store, "team_members").iter().any(|m| m["team_id"] == team && m["user_id"] == user)
}

impl App {
    async fn raw(&self, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let res = self.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn send(&self, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        let (status, _, text) = self.raw(method, path, token, body).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn invite(&self, emails: Value, role: &str, teams: Value) -> Value {
        let (status, body) = self.send("POST", "/api/invites", Some(&self.admin_token), Some(json!({"emails": emails, "role": role, "team_ids": teams}))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body
    }

    /// Wait for the background sign-in email, then return every email sent so far.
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

    async fn start(&self, email: &str) -> (StatusCode, Value) {
        self.send("POST", "/api/auth/email/start", None, Some(json!({ "email": email }))).await
    }

    async fn verify(&self, email: &str, code: &str) -> (StatusCode, Value) {
        self.send("POST", "/api/auth/email/verify", None, Some(json!({ "email": email, "code": code }))).await
    }

    async fn me(&self, token: &str) -> StatusCode {
        self.send("GET", "/api/me", Some(token), None).await.0
    }
}

fn code_of(mail: &Email) -> String {
    let at = mail.body.find("code is ").expect("code in the email") + "code is ".len();
    mail.body[at..at + 6].to_string()
}

fn link_token_of(mail: &Email) -> String {
    let line = mail.body.lines().find(|l| l.contains("/auth/email/")).expect("link in the email");
    assert!(line.starts_with("https://tangent.example/auth/email/link_"), "{line}");
    line.rsplit('/').next().unwrap().trim().to_string()
}

fn code_from_link(link: &str) -> String {
    link.rsplit('/').next().unwrap().to_string()
}

// ---- invites -----------------------------------------------------------------------------

#[tokio::test]
async fn invites_skip_known_addresses_and_accepting_creates_a_member() {
    let app = app();
    let body = app.invite(json!(["New@Example.com", "ada@EXAMPLE.com", " new@example.com ", "not-an-email"]), "member", json!([app.team])).await;
    assert_eq!(body["email"], "test");
    let invites = body["invites"].as_array().unwrap();
    assert_eq!(invites.len(), 1, "{body}");
    let invite = &invites[0];
    assert_eq!(invite["email"], "new@example.com");
    assert_eq!(invite["role"], "member");
    assert_eq!(invite["team_ids"], json!([app.team]));
    assert_eq!(invite["email_sent"], true);
    let link = invite["link"].as_str().unwrap().to_string();
    assert!(link.starts_with("https://tangent.example/invite/tangent_inv_"), "{link}");
    assert_eq!(
        body["skipped"],
        json!([
            {"email": "ada@example.com", "reason": "already_a_user"},
            {"email": "new@example.com", "reason": "duplicate"},
            {"email": "not-an-email", "reason": "invalid_email"},
        ])
    );
    let sent = app.mail(1).await;
    assert_eq!(sent[0].to, "new@example.com");
    assert!(sent[0].subject.contains("invited you to Acme"), "{}", sent[0].subject);
    assert!(sent[0].body.contains(&link));

    // A second invite to a pending address is skipped.
    let again = app.invite(json!(["new@example.com"]), "member", json!([])).await;
    assert_eq!(again["invites"], json!([]));
    assert_eq!(again["skipped"], json!([{"email": "new@example.com", "reason": "already_invited"}]));

    // The list never shows codes or links.
    let code = code_from_link(&link);
    let (status, _, text) = app.raw("GET", "/api/invites", Some(&app.admin_token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!text.contains(&code) && !text.contains("link"), "{text}");
    let list: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(list["invites"].as_array().unwrap().len(), 1);
    assert_eq!(list["invites"][0]["inviter_id"], app.admin);

    // The page names the inviter (escaped) and is sent with protective headers.
    let (status, headers, html) = app.raw("GET", &format!("/invite/{code}"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Ada &lt;b&gt;Admin&lt;/b&gt;") && !html.contains("<b>Admin"), "{html}");
    assert!(html.contains("new@example.com") && html.contains("Accept invite") && html.contains("Join Acme"));
    assert_eq!(headers["referrer-policy"], "no-referrer");
    assert_eq!(headers["cache-control"], "no-store");
    assert!(headers["content-security-policy"].to_str().unwrap().contains("script-src 'nonce-"));

    // Accepting creates the user, their memberships and a working token.
    let (status, accepted) = app.send("POST", &format!("/api/invites/{code}/accept"), None, Some(json!({"name": "  Nia New "}))).await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    let user = &accepted["user"];
    assert_eq!(user["name"], "Nia New");
    assert_eq!(user["email"], "new@example.com");
    assert_eq!(user["role"], "member");
    assert_eq!(user["active"], true);
    let token = accepted["token"].as_str().unwrap();
    assert!(token.starts_with("tangent_"));
    assert_eq!(accepted["server"], "https://tangent.example");
    assert_eq!(accepted["connect_url"], format!("tangent://connect?server=https%3A%2F%2Ftangent.example&token={token}"));
    let new_id = user["id"].as_str().unwrap();
    let (status, me) = app.send("GET", "/api/me", Some(token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["id"], new_id);
    assert!(is_member(&app.store, &app.team, new_id));
    assert!(is_member(&app.store, &app.team, &app.admin), "the team's creator is a member");
    // Replicas learn about the new member over sync.
    let ops = app.store.ops_since(0, 10_000).unwrap();
    assert!(ops.iter().any(|o| o.entity == "team_members" && o.data.as_ref().is_some_and(|d| d["user_id"] == new_id)));

    // The invite is used up.
    let (status, _) = app.send("POST", &format!("/api/invites/{code}/accept"), None, Some(json!({"name": "Again"}))).await;
    assert_eq!(status, StatusCode::GONE);
    assert_eq!(app.raw("GET", &format!("/invite/{code}"), None, None).await.0, StatusCode::NOT_FOUND);
    let (_, list) = app.send("GET", "/api/invites", Some(&app.admin_token), None).await;
    assert_eq!(list["invites"], json!([]));
    let again = app.invite(json!(["NEW@example.com"]), "member", json!([])).await;
    assert_eq!(again["skipped"], json!([{"email": "new@example.com", "reason": "already_a_user"}]));
}

#[tokio::test]
async fn invites_validate_their_input() {
    let app = app();
    let post = |body: Value| app.send("POST", "/api/invites", Some(&app.admin_token), Some(body));
    assert_eq!(post(json!({"emails": [], "role": "member"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(post(json!({"emails": ["a@b.c"], "role": "superuser"})).await.0, StatusCode::BAD_REQUEST);
    // Admins invite up to admin; only owners invite owners.
    assert_eq!(post(json!({"emails": ["a@b.c"], "role": "owner"})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(post(json!({"emails": ["a@b.c"], "team_ids": ["nope"]})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(post(json!({"emails": "a@b.c"})).await.0, StatusCode::BAD_REQUEST);
    // Role defaults to member.
    let (status, body) = post(json!({"emails": ["a@b.c"]})).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["invites"][0]["role"], "member");
    let code = code_from_link(body["invites"][0]["link"].as_str().unwrap());
    let (status, _) = app.send("POST", &format!("/api/invites/{code}/accept"), None, Some(json!({"name": "  "}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn invites_expire_after_seven_days() {
    let app = app();
    app.store.set_now(Some(T0));
    let body = app.invite(json!(["late@example.com"]), "guest", json!([app.team])).await;
    let invite = &body["invites"][0];
    assert_eq!(invite["expires_at"], tangent_server::time::format_ts(T0 + 7 * DAY_MS));
    let code = code_from_link(invite["link"].as_str().unwrap());

    app.store.set_now(Some(T0 + 7 * DAY_MS - 1));
    assert_eq!(app.raw("GET", &format!("/invite/{code}"), None, None).await.0, StatusCode::OK);
    app.store.set_now(Some(T0 + 7 * DAY_MS));
    assert_eq!(app.raw("GET", &format!("/invite/{code}"), None, None).await.0, StatusCode::NOT_FOUND);
    let (status, _) = app.send("POST", &format!("/api/invites/{code}/accept"), None, Some(json!({"name": "Late"}))).await;
    assert_eq!(status, StatusCode::GONE);
    let (_, list) = app.send("GET", "/api/invites", Some(&app.admin_token), None).await;
    assert_eq!(list["invites"], json!([]));
    // An expired invite does not block a new one.
    let again = app.invite(json!(["late@example.com"]), "guest", json!([])).await;
    assert_eq!(again["invites"].as_array().unwrap().len(), 1, "{again}");
}

#[tokio::test]
async fn revoked_invites_cannot_be_accepted() {
    let app = app();
    let body = app.invite(json!(["gone@example.com"]), "member", json!([])).await;
    let (id, link) = (body["invites"][0]["id"].as_str().unwrap(), body["invites"][0]["link"].as_str().unwrap());
    let path = format!("/api/invites/{id}");
    let (status, _, _) = app.raw("DELETE", &path, Some(&app.admin_token), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = app.send("POST", &format!("/api/invites/{}/accept", code_from_link(link)), None, Some(json!({"name": "Gone"}))).await;
    assert_eq!(status, StatusCode::GONE);
    assert_eq!(app.raw("DELETE", &path, Some(&app.admin_token), None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn only_admins_manage_invites_and_roles() {
    let app = app();
    let max = app.store.create_user("Max Member", Some("max@example.com"), "#456").unwrap();
    assert_eq!(app.store.user(&max).unwrap()["role"], "member", "new users are members unless made admin");
    assert_eq!(app.store.user(&max).unwrap()["active"], true);
    assert_eq!(app.store.user(&app.admin).unwrap()["role"], "admin");
    let token = app.store.create_token(&max, "native").unwrap();
    let body = json!({"emails": ["x@example.com"], "role": "admin"});
    assert_eq!(app.send("POST", "/api/invites", Some(&token), Some(body.clone())).await.0, StatusCode::FORBIDDEN);
    assert_eq!(app.send("POST", "/api/invites", None, Some(body)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.send("GET", "/api/invites", Some(&token), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(app.send("DELETE", "/api/invites/whatever", Some(&token), None).await.0, StatusCode::FORBIDDEN);
    let path = format!("/api/users/{max}");
    assert_eq!(app.send("PATCH", &path, Some(&token), Some(json!({"role": "admin"}))).await.0, StatusCode::FORBIDDEN);
    // Roles cannot be changed over sync, not even your own.
    let err = app.store.mutate(&max, None, &[mutation("users", &max, "update", json!({"role": "admin"}))]).unwrap_err();
    assert!(err.message.contains("read-only"), "{}", err.message);
}

#[tokio::test]
async fn admins_change_roles_and_deactivate_users() {
    let app = app();
    let max = app.store.create_user("Max Member", Some("max@example.com"), "#456").unwrap();
    let max_token = app.store.create_token(&max, "native").unwrap();
    let admin_path = format!("/api/users/{}", app.admin);
    let max_path = format!("/api/users/{max}");

    // The last admin cannot step down or be deactivated.
    assert_eq!(app.send("PATCH", &admin_path, Some(&app.admin_token), Some(json!({"role": "member"}))).await.0, StatusCode::CONFLICT);
    assert_eq!(app.send("PATCH", &admin_path, Some(&app.admin_token), Some(json!({"active": false}))).await.0, StatusCode::CONFLICT);
    assert_eq!(app.send("PATCH", &max_path, Some(&app.admin_token), Some(json!({"role": "superuser"}))).await.0, StatusCode::BAD_REQUEST);
    // Only owners make owners.
    assert_eq!(app.send("PATCH", &max_path, Some(&app.admin_token), Some(json!({"role": "owner"}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(app.send("PATCH", "/api/users/nobody", Some(&app.admin_token), Some(json!({"role": "member"}))).await.0, StatusCode::NOT_FOUND);

    let (status, body) = app.send("PATCH", &max_path, Some(&app.admin_token), Some(json!({"role": "admin"}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["role"], "admin");
    // The change reaches replicas as a users op.
    let last = app.store.ops_since(0, 10_000).unwrap().into_iter().rev().find(|o| o.entity == "users").unwrap();
    assert_eq!(last.id, max);
    assert_eq!(last.data.unwrap()["role"], "admin");
    // With a second admin, the first can step down.
    let (status, body) = app.send("PATCH", &admin_path, Some(&max_token), Some(json!({"role": "member"}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(app.send("GET", "/api/invites", Some(&app.admin_token), None).await.0, StatusCode::FORBIDDEN);

    // Suspension revokes a user's tokens (MEM-05): they stay dead after reactivation, and the
    // person signs in again by email.
    let (status, body) = app.send("PATCH", &admin_path, Some(&max_token), Some(json!({"active": false}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["active"], false);
    assert_eq!(app.me(&app.admin_token).await, StatusCode::UNAUTHORIZED);
    assert_eq!(app.send("PATCH", &admin_path, Some(&max_token), Some(json!({"active": true}))).await.0, StatusCode::OK);
    assert_eq!(app.me(&app.admin_token).await, StatusCode::UNAUTHORIZED);
    let fresh = app.store.create_token(&app.admin, "native").unwrap();
    assert_eq!(app.me(&fresh).await, StatusCode::OK);
}

// ---- team membership ---------------------------------------------------------------------

#[test]
fn members_join_and_leave_and_admins_manage_anyone() {
    let store = Store::open_memory().unwrap();
    let ada = store.create_user("Ada", Some("ada@example.com"), "#1").unwrap();
    auth::set_role(&store, &ada, "admin").unwrap();
    let max = store.create_user("Max", Some("max@example.com"), "#2").unwrap();
    let gus = store.create_user("Gus", Some("gus@example.com"), "#3").unwrap();
    auth::set_role(&store, &gus, "guest").unwrap();
    let (team, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    assert!(is_member(&store, &team, &ada), "the creator joins the team");
    let create = |id: &str, data: Value| mutation("team_members", id, "create", data);

    // A member joins; user_id defaults to the caller.
    store.mutate(&max, None, &[create("m-max", json!({"team_id": team}))]).unwrap();
    let row = rows(&store, "team_members").into_iter().find(|m| m["id"] == "m-max").unwrap();
    assert_eq!(row["user_id"], max);
    assert!(row["created_at"].is_string());
    let err = store.mutate(&max, None, &[create("m-max-2", json!({"team_id": team}))]).unwrap_err();
    assert!(err.message.contains("already a member"), "{}", err.message);

    let err = store.mutate(&max, None, &[create("m-gus", json!({"team_id": team, "user_id": gus}))]).unwrap_err();
    assert!(err.message.contains("only admins"), "{}", err.message);
    let err = store.mutate(&gus, None, &[create("m-gus", json!({"team_id": team}))]).unwrap_err();
    assert!(err.message.contains("guests are added"), "{}", err.message);
    store.mutate(&ada, None, &[create("m-gus", json!({"team_id": team, "user_id": gus}))]).unwrap();
    assert!(is_member(&store, &team, &gus));

    let err = store.mutate(&max, None, &[mutation("team_members", "m-gus", "delete", json!({}))]).unwrap_err();
    assert!(err.message.contains("only admins can remove"), "{}", err.message);
    let err = store.mutate(&gus, None, &[mutation("team_members", "m-gus", "update", json!({"team_id": team}))]).unwrap_err();
    assert!(err.message.contains("cannot be changed"), "{}", err.message);
    store.mutate(&gus, None, &[mutation("team_members", "m-gus", "delete", json!({}))]).unwrap();
    assert!(!is_member(&store, &team, &gus));
    store.mutate(&ada, None, &[mutation("team_members", "m-max", "delete", json!({}))]).unwrap();
    assert!(!is_member(&store, &team, &max));

    // Guests cannot create teams; a member who creates one joins it, and deleting the team
    // removes its memberships with an op each.
    let err = store.mutate(&gus, None, &[mutation("teams", "t-gus", "create", json!({"key": "GUS", "name": "Gus"}))]).unwrap_err();
    assert!(err.message.contains("guests cannot create teams"), "{}", err.message);
    store.mutate(&max, None, &[mutation("teams", "t-max", "create", json!({"key": "MAX", "name": "Max"}))]).unwrap();
    assert!(is_member(&store, "t-max", &max));
    let ops = store.mutate(&max, None, &[mutation("teams", "t-max", "delete", json!({}))]).unwrap();
    assert!(ops.iter().any(|o| o.entity == "team_members" && o.kind == "delete"));
    assert!(!rows(&store, "team_members").iter().any(|m| m["team_id"] == "t-max"));

    // An address signs someone in, so it never changes over sync: only by confirming both
    // addresses (account.rs, tests/account.rs).
    let err = store.mutate(&max, None, &[mutation("users", &max, "update", json!({"email": "ADA@example.com"}))]).unwrap_err();
    assert!(err.message.contains("read-only"), "{}", err.message);
    let err = store.mutate(&max, None, &[mutation("users", &max, "update", json!({"email": "max@new.example"}))]).unwrap_err();
    assert!(err.message.contains("read-only"), "{}", err.message);
}

#[test]
fn upgrading_makes_existing_users_admins_and_members_of_every_team_once() {
    let dir = std::env::temp_dir().join(format!("tangent-auth-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tangent.db");
    let path = path.to_str().unwrap();
    let (a, b, t1, t2, seq);
    {
        let store = Store::open(path).unwrap();
        a = store.create_user("Ada", Some("ada@example.com"), "#1").unwrap();
        b = store.create_user("Bo", Some("bo@example.com"), "#2").unwrap();
        store.ensure_system_user("system-test", "Robot", "#999").unwrap();
        t1 = seed::create_team(&store, &a, "ONE", "One", "#000").unwrap().0;
        t2 = seed::create_team(&store, &b, "TWO", "Two", "#000").unwrap().0;
        // Make this look like a database from before roles and membership.
        store
            .with_conn(|c| c.execute_batch("DROP TABLE team_members; ALTER TABLE users DROP COLUMN role; ALTER TABLE users DROP COLUMN active;"))
            .unwrap();
        seq = store.ops_since(0, 100_000).unwrap().last().unwrap().seq;
    }
    {
        let store = Store::open(path).unwrap();
        // Everyone becomes an admin, and the longest-standing admin the owner.
        assert_eq!(store.user(&a).unwrap()["role"], "owner");
        assert_eq!(store.user(&b).unwrap()["role"], "admin");
        assert_eq!(store.user(&b).unwrap()["active"], true);
        assert_eq!(store.user("system-test").unwrap()["role"], "member", "system users are not made admins");
        let members = rows(&store, "team_members");
        assert_eq!(members.len(), 4, "{members:?}");
        for (team, user) in [(&t1, &a), (&t1, &b), (&t2, &a), (&t2, &b)] {
            assert!(is_member(&store, team, user));
        }
        assert!(!members.iter().any(|m| m["user_id"] == "system-test"));
        // Replicas that sync incrementally receive the new rows and columns.
        let ops = store.ops_since(seq, 100_000).unwrap();
        assert_eq!(ops.iter().filter(|o| o.entity == "team_members" && o.kind == "upsert").count(), 4);
        assert!(ops.iter().any(|o| o.entity == "users" && o.id == b && o.data.as_ref().is_some_and(|d| d["role"] == "admin")));
        assert!(ops.iter().any(|o| o.entity == "users" && o.id == a && o.data.as_ref().is_some_and(|d| d["role"] == "owner")));

        // Later changes survive a restart: the backfill runs once.
        let row = members.iter().find(|m| m["team_id"] == t2 && m["user_id"] == a).unwrap()["id"].as_str().unwrap().to_string();
        store.mutate(&a, None, &[mutation("team_members", &row, "delete", json!({}))]).unwrap();
        auth::set_role(&store, &b, "member").unwrap();
    }
    {
        let store = Store::open(path).unwrap();
        assert_eq!(rows(&store, "team_members").len(), 3);
        assert!(!is_member(&store, &t2, &a));
        assert_eq!(store.user(&b).unwrap()["role"], "member");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- email sign-in -----------------------------------------------------------------------

#[tokio::test]
async fn email_sign_in_does_not_reveal_accounts_and_counts_wrong_codes() {
    let app = app();
    let known = app.start("ADA@example.com").await;
    let unknown = app.start("nobody@example.com").await;
    assert_eq!(known.0, StatusCode::OK);
    assert_eq!(known, unknown, "the answer is the same whether or not the address has an account");
    assert_eq!(app.start("not an email").await.0, StatusCode::BAD_REQUEST);
    let sent = app.mail(1).await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(app.sent.lock().unwrap().len(), 1, "only the existing account gets an email");
    assert_eq!(sent[0].to, "ada@example.com");
    let code = code_of(&sent[0]);
    assert!(code.chars().all(|c| c.is_ascii_digit()));
    assert!(sent[0].subject.contains(&code));

    // Five wrong codes use up the login, even for the right code afterwards.
    let wrong = if code == "000000" { "111111" } else { "000000" };
    for _ in 0..5 {
        assert_eq!(app.verify("ada@example.com", wrong).await.0, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(app.verify("ada@example.com", &code).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.verify("nobody@example.com", "123456").await.0, StatusCode::UNAUTHORIZED);

    // A new start replaces the previous code; the new one signs in once.
    app.start("ada@example.com").await;
    let first = app.mail(2).await[1].clone();
    app.start("ada@example.com").await;
    let second = app.mail(3).await[2].clone();
    let (old, new) = (code_of(&first), code_of(&second));
    if old != new {
        assert_eq!(app.verify("ada@example.com", &old).await.0, StatusCode::UNAUTHORIZED);
    }
    let (status, body) = app.verify("ADA@example.com", &format!(" {new} ")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["id"], app.admin);
    let token = body["token"].as_str().unwrap();
    assert_eq!(body["connect_url"], format!("tangent://connect?server=https%3A%2F%2Ftangent.example&token={token}"));
    let (status, me) = app.send("GET", "/api/me", Some(token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["id"], app.admin);
    assert_eq!(app.verify("ada@example.com", &new).await.0, StatusCode::UNAUTHORIZED, "a code works once");
}

#[tokio::test]
async fn email_codes_and_links_expire_and_links_sign_in_once() {
    let app = app();
    app.store.set_now(Some(T0));
    app.start("ada@example.com").await;
    let mail = app.mail(1).await[0].clone();
    let (code, link) = (code_of(&mail), link_token_of(&mail));
    app.store.set_now(Some(T0 + 10 * 60 * 1000));
    assert_eq!(app.verify("ada@example.com", &code).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.raw("GET", &format!("/auth/email/{link}"), None, None).await.0, StatusCode::NOT_FOUND);
    let (status, _) = app.send("POST", "/api/auth/email/link", None, Some(json!({"token": link}))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    app.start("ada@example.com").await;
    let mail = app.mail(2).await[1].clone();
    let (code, link) = (code_of(&mail), link_token_of(&mail));
    // Opening the page signs nobody in (mail scanners prefetch links); its button does.
    let (status, headers, html) = app.raw("GET", &format!("/auth/email/{link}"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Sign in to Acme"), "{html}");
    assert_eq!(headers["referrer-policy"], "no-referrer");
    assert_eq!(app.raw("GET", &format!("/auth/email/{link}"), None, None).await.0, StatusCode::OK);
    let (status, body) = app.send("POST", "/api/auth/email/link", None, Some(json!({"token": link}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["id"], app.admin);
    assert_eq!(app.me(body["token"].as_str().unwrap()).await, StatusCode::OK);
    // The link and the code of that email are both used up.
    assert_eq!(app.send("POST", "/api/auth/email/link", None, Some(json!({"token": link}))).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.verify("ada@example.com", &code).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.raw("GET", &format!("/auth/email/{link}"), None, None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn email_start_is_rate_limited_per_address_whoever_owns_it() {
    let app = app();
    app.store.set_now(Some(T0));
    for email in ["ada@example.com", "nobody@example.com"] {
        for _ in 0..5 {
            assert_eq!(app.start(email).await.0, StatusCode::OK);
        }
        let (status, headers, _) = app.raw("POST", "/api/auth/email/start", None, Some(json!({ "email": email }))).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{email}");
        assert_eq!(headers["retry-after"], "3600");
    }
    // Other addresses are unaffected, and the limit lifts after an hour.
    assert_eq!(app.start("other@example.com").await.0, StatusCode::OK);
    app.store.set_now(Some(T0 + 60 * 60 * 1000 + 1));
    assert_eq!(app.start("ada@example.com").await.0, StatusCode::OK);
}

#[tokio::test]
async fn deactivated_users_get_no_sign_in_email() {
    let app = app();
    let max = app.store.create_user("Max", Some("max@example.com"), "#2").unwrap();
    let path = format!("/api/users/{max}");
    assert_eq!(app.send("PATCH", &path, Some(&app.admin_token), Some(json!({"active": false}))).await.0, StatusCode::OK);
    assert_eq!(app.start("max@example.com").await.0, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(app.sent.lock().unwrap().is_empty());
}

// ---- mail delivery -----------------------------------------------------------------------

#[tokio::test]
async fn dev_mail_dir_receives_eml_files() {
    let dir = std::env::temp_dir().join(format!("tangent-mail-{}", uuid::Uuid::new_v4().simple()));
    let app = app_with(Mailer::dev_dir(&dir, Some("Acme <acme@example.com>")).unwrap(), Arc::new(Mutex::new(vec![])));
    let body = app.invite(json!(["pat@example.com"]), "member", json!([])).await;
    assert_eq!(body["email"], "dev_mail_dir");
    assert_eq!(body["invites"][0]["email_sent"], true, "{body}");
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(files[0].extension().unwrap(), "eml");
    let eml = std::fs::read_to_string(&files[0]).unwrap();
    assert!(eml.contains("To: pat@example.com"), "{eml}");
    assert!(eml.contains("From: Acme <acme@example.com>"), "{eml}");
    assert!(eml.contains("invited you to Acme"), "{eml}");
    // The link is on one line, readable straight from the file.
    let link = body["invites"][0]["link"].as_str().unwrap();
    assert!(eml.lines().any(|l| l.trim_end() == link), "{eml}");

    // Email sign-in writes a file too, with the code and the link on lines of their own.
    app.start("ada@example.com").await;
    for _ in 0..400 {
        if std::fs::read_dir(&dir).unwrap().count() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(files.len(), 2);
    let eml = files.iter().map(|f| std::fs::read_to_string(f).unwrap()).find(|e| e.contains("To: ada@example.com")).unwrap();
    let code_line = eml.lines().find(|l| l.starts_with("Your sign-in code is ")).expect("code line");
    let code = code_line.trim_end().trim_start_matches("Your sign-in code is ");
    assert!(code.len() == 6 && code.chars().all(|c| c.is_ascii_digit()), "{code_line}");
    let link_line = eml.lines().find(|l| l.starts_with("https://tangent.example/auth/email/link_")).expect("link line").trim_end();
    assert_eq!(link_line.len(), "https://tangent.example/auth/email/link_".len() + 32, "{link_line}");
    let (status, signed_in) = app.verify("ada@example.com", code).await;
    assert_eq!(status, StatusCode::OK, "{signed_in}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn without_email_invite_links_are_only_returned() {
    let app = app_with(Mailer::None, Arc::new(Mutex::new(vec![])));
    let body = app.invite(json!(["pat@example.com"]), "member", json!([])).await;
    assert_eq!(body["email"], "not_configured");
    assert_eq!(body["invites"][0]["email_sent"], false);
    assert!(body["invites"][0].get("email_error").is_none());
    assert!(body["invites"][0]["link"].as_str().unwrap().starts_with("https://tangent.example/invite/"));
}

#[test]
fn links_use_the_public_url_or_the_host_header() {
    let mut headers = HeaderMap::new();
    headers.insert("host", "tangent.lan:7878".parse().unwrap());
    let config = AuthConfig::new(None, "http://127.0.0.1:7878", Mailer::None);
    assert_eq!(config.base_for(&headers), "http://tangent.lan:7878");
    headers.insert("x-forwarded-proto", "https".parse().unwrap());
    assert_eq!(config.base_for(&headers), "https://tangent.lan:7878");
    // Emailed sign-in links never trust the Host header.
    assert_eq!(config.trusted_base(), "http://127.0.0.1:7878");
    headers.insert("host", "evil.example/<x>".parse().unwrap());
    assert_eq!(config.base_for(&headers), "http://127.0.0.1:7878");
    let config = AuthConfig::new(Some("https://tangent.example/".into()), "http://127.0.0.1:7878", Mailer::None);
    assert_eq!(config.base_for(&headers), "https://tangent.example");
    assert_eq!(config.trusted_base(), "https://tangent.example");
    assert_eq!(auth::normalize_email("  Ada@Example.COM "), Some("ada@example.com".into()));
    assert_eq!(auth::normalize_email("a b@example.com"), None);
    assert_eq!(auth::normalize_email("@example.com"), None);
}
