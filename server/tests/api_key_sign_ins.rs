//! A personal API key works for a person, and doesn't decide how they sign in (docs/security.md):
//! passkeys, sessions, the account's email, connected accounts and the workspace's sign-in
//! settings change only for someone signed in, who alone makes and revokes keys too. Everything
//! else a key may do stays.

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::{Config, create_personal_key};
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const SAYS: &str = "An API key can't";

struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    /// Signed in with an emailed code, as the apps are.
    session: String,
    /// The first token of a self-hosted server (`TANGENT_TOKEN`), which its owner uses in the app.
    env: String,
    /// `tangent-server token`.
    cli: String,
    key: String,
    limited: Vec<String>,
}

async fn app() -> App {
    let (mailer, _) = Mailer::capture();
    let store = Store::open_memory().unwrap();
    let owner = store.create_user("Olive Owner", Some("olive@example.com"), "#123").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    store.add_token(&owner, "tangent_from_env", "env").unwrap();
    let cli = store.create_token(&owner, "cli").unwrap();
    let key = create_personal_key(&store, &owner, "CI").unwrap();
    let session = store.create_token(&owner, "email sign-in").unwrap();
    store.with_conn(|c| c.execute("UPDATE tokens SET kind = 'session', created_ms = ?1, last_used_ms = ?1 WHERE label = 'email sign-in'", [store.now_ms()])).unwrap();
    let store = Arc::new(store);
    let config = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    let mut a = App { router: router_full(store.clone(), Config::new("https://tangent.example"), config), store, owner, session, env: "tangent_from_env".into(), cli, key, limited: vec![] };
    for limits in [json!({"scopes": ["admin"]}), json!({"scopes": ["read", "write"], "teamIds": ["TNG"]})] {
        let (s, v) = a.send("POST", "/api/api-keys", &a.session, limits).await;
        assert_eq!(s, 200, "{v}");
        a.limited.push(v["key"].as_str().unwrap().into());
    }
    a
}

impl App {
    async fn send(&self, method: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
        let req = Request::builder().method(method).uri(path).header("content-type", "application/json").header("authorization", format!("Bearer {token}"));
        let res = self.router.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = res.status().as_u16();
        (status, serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null))
    }

    fn count(&self, sql: &str) -> i64 {
        self.store.with_conn(|c| c.query_row(sql, [], |r| r.get(0))).unwrap()
    }

    /// Whether `path` turns away every kind of API key, and nobody who is signed in.
    async fn only_in_person(&self, method: &str, path: &str, body: Value) {
        let (s, v) = self.send(method, path, &self.key, body.clone()).await;
        assert!(s == 403 && v["error"]["message"].as_str().is_some_and(|m| m.starts_with(SAYS)), "{method} {path} with a key: {s} {v}");
        for key in &self.limited {
            assert_eq!(self.send(method, path, key, body.clone()).await.0, 401, "{method} {path} with a limited key");
        }
        for (who, token) in [("the owner's first token", &self.env), ("tangent-server token", &self.cli), ("a session", &self.session)] {
            let (s, v) = self.send(method, path, token, body.clone()).await;
            assert!(s != 401 && !v.to_string().contains(SAYS), "{method} {path} with {who}: {s} {v}");
        }
    }
}

#[tokio::test]
async fn passkeys_are_added_renamed_and_removed_only_in_person() {
    let a = app().await;
    let owner = a.owner.clone();
    let add = || {
        a.store.with_conn(|c| c.execute("INSERT OR REPLACE INTO passkeys (id, user_id, credential_id, public_key, alg, name, created_at) VALUES ('pk1', ?1, 'c1', x'00', -7, 'Laptop', '2026-01-01T00:00:00.000Z')", [&owner])).unwrap();
    };
    add();
    a.only_in_person("POST", "/api/passkeys/register/link", json!({})).await;
    a.only_in_person("POST", "/api/passkeys/register/start", json!({})).await;
    a.only_in_person("POST", "/api/passkeys/register/finish", json!({"id": "x"})).await;
    a.only_in_person("PATCH", "/api/passkeys/pk1", json!({"name": "Other"})).await;
    add();
    assert_eq!(a.send("DELETE", "/api/passkeys/pk1", &a.key, json!({})).await.0, 403);
    assert_eq!(a.count("SELECT COUNT(*) FROM passkeys WHERE name = 'Laptop'"), 1, "nothing changed");
    a.only_in_person("DELETE", "/api/passkeys/pk1", json!({})).await;
    // A page opened in person still works on its own ticket, without any token.
    let url = a.send("POST", "/api/passkeys/register/link", &a.session, json!({})).await.1["url"].as_str().unwrap().to_string();
    let res = a.router.clone().oneshot(Request::post("/api/passkeys/register/start").header("content-type", "application/json").body(Body::from(json!({"ticket": url.rsplit('/').next()}).to_string())).unwrap()).await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
}

#[tokio::test]
async fn sessions_are_listed_and_ended_only_in_person() {
    let a = app().await;
    a.only_in_person("GET", "/api/sessions", json!({})).await;
    let id = a.send("GET", "/api/sessions", &a.session, json!({})).await.1["sessions"][0]["id"].as_str().unwrap().to_string();
    for (method, path) in [("DELETE", format!("/api/sessions/{id}")), ("POST", "/api/sessions/revoke-others".into()), ("POST", "/api/auth/sign-out".into())] {
        assert_eq!(a.send(method, &path, &a.key, json!({})).await.0, 403, "{method} {path}");
        assert_eq!(a.count("SELECT COUNT(*) FROM tokens WHERE kind = 'session'"), 1, "{path} ended nothing");
    }
    a.only_in_person("DELETE", "/api/sessions/0123456789abcdef", json!({})).await;
    // In this order, because signing out ends the session it is asked with.
    for (path, token, ended) in [("/api/sessions/revoke-others", &a.session, 0), ("/api/auth/sign-out", &a.session, 1), ("/api/sessions/revoke-others", &a.env, 0), ("/api/auth/sign-out", &a.cli, 0)] {
        assert_eq!(a.send("POST", path, token, json!({})).await, (200, json!({"revoked": ended})), "{path}");
    }
    // Naming the session an app holds changes nothing for a token that is none.
    assert_eq!(a.send("PATCH", "/api/sessions/current", &a.key, json!({})).await.0, 204);
}

#[tokio::test]
async fn the_email_and_connected_accounts_change_only_in_person() {
    let a = app().await;
    a.only_in_person("POST", "/api/account/email", json!({"email": "new@example.com"})).await;
    assert_eq!(a.send("DELETE", "/api/account/email", &a.key, json!({})).await.0, 403);
    assert!(a.send("GET", "/api/account/email", &a.session, json!({})).await.1["pending"].is_object(), "the change someone asked for is still there");
    a.only_in_person("POST", "/api/account/email/confirm", json!({"code": "000000"})).await;
    a.only_in_person("DELETE", "/api/account/email", json!({})).await;
    a.only_in_person("POST", "/api/account/identities/github", json!({})).await;
    a.only_in_person("POST", "/api/account/identities/github/setup", json!({})).await;
    a.only_in_person("POST", "/api/account/identities/github/token", json!({"token": ""})).await;
    a.only_in_person("DELETE", "/api/account/identities/none", json!({})).await;
}

#[tokio::test]
async fn the_workspaces_sign_in_settings_change_only_in_person() {
    let a = app().await;
    for (method, path) in [
        ("PUT", "/api/identity/settings"),
        ("PUT", "/api/identity/mcp-vendor"),
        ("POST", "/api/identity/idps"),
        ("PATCH", "/api/identity/idps/none"),
        ("DELETE", "/api/identity/idps/none"),
        ("POST", "/api/identity/domains"),
        ("PATCH", "/api/identity/domains/example.com"),
        ("DELETE", "/api/identity/domains/example.com"),
        ("POST", "/api/identity/domains/example.com/verify"),
        ("PUT", "/api/identity/scim"),
        ("POST", "/api/identity/scim/token"),
        ("PUT", "/api/identity/scim/teams/none"),
        ("POST", "/api/identity/scim/teams/none/unlink"),
        ("POST", "/api/identity/scim/users/none/unlink"),
    ] {
        a.only_in_person(method, path, json!({})).await;
    }
}

#[tokio::test]
async fn a_key_still_does_what_it_is_for() {
    let a = app().await;
    // Reading the account, and what docs/auth.md and the API page say a key can do.
    for (method, path, body) in [
        ("GET", "/api/me", json!({})),
        ("GET", "/api/passkeys", json!({})),
        ("GET", "/api/account/email", json!({})),
        ("GET", "/api/account/identities", json!({})),
        ("GET", "/api/identity", json!({})),
        ("GET", "/api/bootstrap", json!({})),
        ("GET", "/api/api-keys", json!({})),
        ("GET", "/api/admin/api-keys", json!({})),
        ("GET", "/api/integrations/airbyte", json!({})),
        ("POST", "/graphql", json!({"query": "{ viewer { name } }"})),
        ("POST", "/oauth/session", json!({"token": a.key})),
        ("POST", "/api/invites", json!({"emails": ["sam@example.com"]})),
    ] {
        let (s, v) = a.send(method, path, &a.key, body).await;
        assert!((200..300).contains(&s), "{method} {path}: {s} {v}");
    }
}

#[tokio::test]
async fn keys_are_made_and_revoked_only_in_person() {
    let a = app().await;
    let keys = || a.count("SELECT COUNT(*) FROM api_keys");
    assert_eq!(keys(), 3);
    let id = |label: &str| -> String { a.store.with_conn(|c| c.query_row("SELECT id FROM api_keys WHERE label = ?1", [label], |r| r.get(0))).unwrap() };
    let other = create_personal_key(&a.store, &a.owner, "Other").unwrap();
    // Also not a smaller one, and not through the Airbyte switch, which makes one and revokes it.
    let (mine, theirs) = (id("CI"), id("Other"));
    for (method, path, body) in [
        ("POST", "/api/api-keys".to_string(), json!({"label": "Full"})),
        ("POST", "/api/api-keys".into(), json!({"label": "Small", "scopes": ["read"], "teamIds": ["TNG"]})),
        ("DELETE", format!("/api/api-keys/{theirs}"), json!({})),
        ("DELETE", format!("/api/admin/api-keys/{theirs}"), json!({})),
        ("POST", "/api/admin/api-keys/revoke-all".into(), json!({})),
        ("POST", "/api/integrations/airbyte".into(), json!({})),
        ("DELETE", "/api/integrations/airbyte".into(), json!({})),
    ] {
        let (s, v) = a.send(method, &path, &a.key, body.clone()).await;
        assert!(s == 403 && v.to_string().contains(SAYS), "{method} {path}: {s} {v}");
        assert_eq!(keys(), 4, "{method} {path} changed nothing");
        assert_eq!(a.send(method, &path, &a.limited[0], body).await.0, 401, "{method} {path} with a limited key");
    }
    // A key is also sent bare, as Linear's clients do. That is no way around it.
    let bare = async |token: &str| {
        let req = Request::post("/api/api-keys").header("content-type", "application/json").header("authorization", token);
        a.router.clone().oneshot(req.body(Body::from("{}")).unwrap()).await.unwrap().status().as_u16()
    };
    assert_eq!((bare(&a.key).await, bare(&a.env).await), (403, 200));
    // Someone signed in makes them, also a limited one, and so does the machine itself.
    for body in [json!({"label": "x"}), json!({"label": "y", "scopes": ["read"]})] {
        a.only_in_person("POST", "/api/api-keys", body).await;
    }
    a.only_in_person("POST", "/api/integrations/airbyte", json!({})).await;
    a.only_in_person("DELETE", "/api/integrations/airbyte", json!({})).await;
    // A key can end itself.
    assert_eq!(a.send("DELETE", &format!("/api/api-keys/{theirs}"), &other, json!({})).await.0, 200);
    assert_eq!(a.send("GET", "/api/me", &other, json!({})).await.0, 401);
    // Its person revokes any of them, and then all.
    assert_eq!(a.send("DELETE", &format!("/api/api-keys/{mine}"), &a.session, json!({})).await.0, 200);
    assert_eq!(a.send("GET", "/api/me", &a.key, json!({})).await.0, 401);
    assert_eq!(a.send("DELETE", &format!("/api/admin/api-keys/{}", id("x")), &a.env, json!({})).await.0, 200);
    assert_eq!(a.send("POST", "/api/admin/api-keys/revoke-all", &a.env, json!({})).await.0, 200);
    assert_eq!(keys(), 0);
}
