//! Access control: owner/admin/member/guest roles, private teams, member administration,
//! credential revocation, workspace permissions and the audit log (`access.rs`, `members.rs`,
//! `audit.rs`). Every read surface must hide what the caller may not see: bootstrap, the op
//! log, /graphql, /mcp, issue history and webhooks.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const T0: i64 = 1_800_000_000_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// A workspace: Olga the owner, Adam an admin, Mia a member, Gus a guest of TNG, and Pia, a
/// member of the private team SEC. TNG and OTH are public.
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    adam: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    oth: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let adam = store.create_user("Adam Admin", Some("adam@example.com"), "#222").unwrap();
    auth::set_role(&store, &adam, "admin").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#333").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let gus = store.create_user("Gus Guest", Some("gus@example.com"), "#444").unwrap();
    auth::set_role(&store, &gus, "guest").unwrap();
    let pia = store.create_user("Pia Private", Some("pia@example.com"), "#555").unwrap();
    auth::set_role(&store, &pia, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (oth, _) = seed::create_team(&store, &owner, "OTH", "Other", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &gus), (&sec, &pia), (&tng, &adam)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &adam, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    // The audit stream receiver runs on loopback: an operator who allows that.
    store.set_allow_private_outbound(true);
    // Requests arrive through a reverse proxy at 10.0.0.1 the operator trusts (`raw`).
    store.set_trusted_proxies(vec![tangent_server::security::allowlist::Range::parse("10.0.0.0/8").unwrap()]);
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let config = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    let router = router_full(store.clone(), Config::new("http://tangent.test"), config);
    App { router, store, owner, adam, mia, gus, pia, tng, oth, sec, tok }
}

impl App {
    fn t(&self, user: &str) -> String {
        self.tok[user].clone()
    }

    async fn raw(&self, method: &str, path: &str, auth: Option<&str>, body: Option<Value>, extra: &[(&str, &str)]) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let mut req = req.body(Body::from(body)).unwrap();
        req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::from(([10, 0, 0, 1], 50_000))));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// A request as `user` (native token).
    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.send_tok(&self.t(user), method, path, body).await
    }

    async fn send_tok(&self, token: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, _, text) = self.raw(method, path, Some(&format!("Bearer {token}")), body, &[]).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn gql(&self, auth: &str, query: &str) -> Value {
        let (_, _, text) = self.raw("POST", "/graphql", Some(auth), Some(json!({"query": query})), &[]).await;
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    async fn mcp(&self, token: &str, tool: &str, args: Value) -> (StatusCode, Value) {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}});
        let (s, _, text) = self.raw("POST", "/mcp", Some(&format!("Bearer {token}")), Some(body), &[]).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn bootstrap(&self, user: &str) -> Value {
        let (s, b) = self.send(user, "GET", "/api/bootstrap", None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b
    }

    async fn ops(&self, user: &str, since: i64) -> Vec<Value> {
        let (s, b) = self.send(user, "GET", &format!("/api/ops?since={since}&limit=5000"), None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b["ops"].as_array().unwrap().clone()
    }

    fn seq(&self) -> i64 {
        self.store.ops_since(0, 1_000_000).unwrap().last().map(|o| o.seq).unwrap_or(0)
    }

    fn issue(&self, actor: &str, team: &str, title: &str, extra: Value) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let mut data = json!({"team_id": team, "title": title});
        data.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        self.store.mutate(actor, None, &[m("issues", &id, "create", data)]).unwrap();
        id
    }

    fn row(&self, entity: &str, id: &str) -> Value {
        self.store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null)
    }
}

fn ids(boot: &Value, entity: &str) -> Vec<String> {
    boot["entities"][entity].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
}

fn mentions(v: &Value, needle: &str) -> bool {
    v.to_string().contains(needle)
}

// ---- private teams (TEAM-14) -------------------------------------------------------------

#[tokio::test]
async fn private_team_rows_are_absent_for_outsiders_on_every_surface() {
    let a = app();
    let secret = a.issue(&a.owner, &a.sec, "Secret plan", json!({}));
    a.store.mutate(&a.pia, None, &[m("comments", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": secret, "body": "hush"}))]).unwrap();
    let public = a.issue(&a.owner, &a.tng, "Public work", json!({}));

    // Members of the private team, and admins, see it.
    for user in [&a.pia, &a.owner] {
        assert!(ids(&a.bootstrap(user).await, "issues").contains(&secret));
    }
    for user in [&a.mia, &a.gus] {
        // Bootstrap and the op log.
        let boot = a.bootstrap(user).await;
        assert!(!ids(&boot, "issues").contains(&secret), "{user} bootstrap");
        assert!(ids(&boot, "issues").contains(&public));
        assert!(!ids(&boot, "teams").contains(&a.sec));
        assert!(!mentions(&boot, "hush") && !mentions(&boot, "Secret plan"));
        let ops = a.ops(user, 0).await;
        // (The only SEC op they get is the delete that dropped it when it went private.)
        assert!(!ops.iter().any(|o| mentions(o, "Secret plan") || mentions(o, "hush") || (o["id"] == a.sec && o["kind"] != "delete")), "{user} ops");
        assert!(ops.iter().any(|o| o["id"] == public));

        // GraphQL: lists, by identifier and by id.
        let bearer = format!("Bearer {}", a.t(user));
        let body = a.gql(&bearer, "{ issues { nodes { title } } teams { nodes { key } } comments { nodes { body } } }").await;
        assert!(mentions(&body, "Public work"), "{body}");
        assert!(!mentions(&body, "Secret plan") && !mentions(&body, "\"SEC\"") && !mentions(&body, "hush"), "{body}");
        for q in ["{ issue(id: \"SEC-1\") { title } }".to_string(), format!("{{ issue(id: \"{secret}\") {{ title }} }}"), format!("{{ team(id: \"{}\") {{ key }} }}", a.sec)] {
            let body = a.gql(&bearer, &q).await;
            assert!(!mentions(&body, "Secret plan") && !mentions(&body, "\"SEC\""), "{q}: {body}");
        }

        // MCP.
        let (_, r) = a.mcp(&a.t(user), "search_issues", json!({"text": "plan"})).await;
        assert_eq!(r["result"]["structuredContent"]["count"], 0, "{r}");
        let (_, r) = a.mcp(&a.t(user), "get_issue", json!({"issue": "SEC-1"})).await;
        assert_eq!(r["result"]["isError"], true, "{r}");
        let (_, r) = a.mcp(&a.t(user), "list_teams", json!({})).await;
        assert!(!mentions(&r, "\"SEC\"") && mentions(&r, "\"TNG\""), "{r}");

        // Issue history.
        assert_eq!(a.send(user, "GET", &format!("/api/issues/{secret}/history"), None).await.0, StatusCode::NOT_FOUND);

        // Writes into a hidden team are refused.
        let (s, body) = a.send(user, "POST", "/api/mutate", Some(json!({"mutations": [{"entity": "issues", "id": uuid::Uuid::new_v4().to_string(), "kind": "create", "data": {"team_id": a.sec, "title": "sneak"}}]}))).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (s, _) = a.send(user, "POST", "/api/mutate", Some(json!({"mutations": [{"entity": "issues", "id": secret, "kind": "update", "data": {"title": "x"}}]}))).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        // Nobody joins a private team on their own.
        let (s, _) = a.send(user, "POST", "/api/mutate", Some(json!({"mutations": [{"entity": "team_members", "id": "j1", "kind": "create", "data": {"team_id": a.sec}}]}))).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    }
    // The private team's member gets it over MCP.
    let (_, r) = a.mcp(&a.t(&a.pia), "get_issue", json!({"issue": "SEC-1"})).await;
    assert_eq!(r["result"]["isError"], false, "{r}");
}

#[tokio::test]
async fn only_active_members_can_be_picked_in_private_teams_and_suspension_preserves_history() {
    let a = app();
    let private = a.issue(&a.owner, &a.sec, "Private", json!({"assignee_id":a.pia}));
    let public = a.issue(&a.owner, &a.tng, "Public", json!({}));
    let assign = |id: &str, user: &str| a.store.mutate(&a.owner, None, &[m("issues", id, "update", json!({"assignee_id":user}))]);
    assert!(assign(&private, &a.mia).is_err());
    assign(&public, &a.pia).unwrap();
    assert_eq!(a.send(&a.owner, "PATCH", &format!("/api/users/{}", a.pia), Some(json!({"active":false}))).await.0, StatusCode::OK);
    a.store.mutate(&a.owner, None, &[m("issues", &private, "update", json!({"title":"Renamed"}))]).unwrap();
    assert_eq!(a.row("issues", &private)["assignee_id"], a.pia);
    for (team, id) in [(&a.sec, &private), (&a.tng, &public)] {
        a.store.mutate(&a.owner, None, &[m("issues", id, "update", json!({"assignee_id":null}))]).unwrap();
        assert!(assign(id, &a.pia).unwrap_err().message.contains("suspended"));
        let create = m("issues", &uuid::Uuid::new_v4().to_string(), "create", json!({"title":"New", "team_id":team, "assignee_id":a.pia}));
        assert!(a.store.mutate(&a.owner, None, &[create]).unwrap_err().message.contains("suspended"));
        assert!(a.row("issues", id)["assignee_id"].is_null());
    }
    assert_eq!(a.send(&a.owner, "PATCH", &format!("/api/users/{}", a.pia), Some(json!({"active":true}))).await.0, StatusCode::OK);
    assign(&private, &a.pia).unwrap();
}

#[tokio::test]
async fn switching_a_team_private_drops_outside_assignees_and_subscribers() {
    let a = app();
    let issue = a.issue(&a.owner, &a.oth, "Shared work", json!({"assignee_id": a.mia}));
    // Mia (not in OTH) is the assignee and, through that, a subscriber; Pia subscribes too.
    a.store.mutate(&a.pia, None, &[m("issue_subscriptions", "sub-pia", "create", json!({"issue_id": issue, "user_id": a.pia}))]).unwrap();
    let subs = |a: &App| -> Vec<String> {
        a.store.bootstrap().unwrap()["entities"]["issue_subscriptions"].as_array().unwrap().iter().filter(|s| s["issue_id"] == issue).map(|s| s["user_id"].as_str().unwrap().to_string()).collect()
    };
    assert!(subs(&a).contains(&a.mia) && subs(&a).contains(&a.pia), "{:?}", subs(&a));
    let before = a.seq();

    // Only admins switch a team private.
    let (s, _) = a.send(&a.mia, "POST", "/api/mutate", Some(json!({"mutations": [{"entity": "teams", "id": a.oth, "kind": "update", "data": {"private": true}}]}))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let (s, body) = a.send(&a.owner, "POST", "/api/mutate", Some(json!({"mutations": [{"entity": "teams", "id": a.oth, "kind": "update", "data": {"private": true}}]}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");

    assert!(a.row("issues", &issue)["assignee_id"].is_null(), "outside assignee dropped");
    // Olga created the team and stays subscribed; the outsiders are gone.
    assert_eq!(subs(&a), vec![a.owner.clone()], "outside subscribers dropped");
    // Mia's replica is told to drop the issue; she no longer sees it anywhere.
    let ops = a.ops(&a.mia, before).await;
    assert!(ops.iter().any(|o| o["id"] == issue && o["kind"] == "delete"), "{ops:?}");
    assert!(ops.iter().any(|o| o["id"] == a.oth && o["kind"] == "delete"));
    assert!(!ids(&a.bootstrap(&a.mia).await, "issues").contains(&issue));
    // Issues in a private team are assigned only to its members.
    let (s, body) = a.send(&a.owner, "POST", "/api/mutate", Some(json!({"mutations": [{"entity": "issues", "id": issue, "kind": "update", "data": {"assignee_id": a.mia}}]}))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // Back to public: Mia sees it again, and her replica gets the rows back.
    let before = a.seq();
    a.store.mutate(&a.owner, None, &[m("teams", &a.oth, "update", json!({"private": false}))]).unwrap();
    let ops = a.ops(&a.mia, before).await;
    assert!(ops.iter().any(|o| o["id"] == issue && o["kind"] == "upsert"), "{ops:?}");
}

#[tokio::test]
async fn webhooks_for_all_public_teams_skip_private_teams() {
    // The dispatcher sends a workspace-wide webhook only what `Access::outsider` sees.
    let a = app();
    let secret = a.issue(&a.owner, &a.sec, "Secret plan", json!({}));
    let public = a.issue(&a.owner, &a.tng, "Public work", json!({}));
    let outsider = a.store.with_conn(tangent_server::access::Access::outsider).unwrap();
    let ops = a.store.ops_since(0, 100_000).unwrap();
    let last = |id: &str| ops.iter().rev().find(|o| o.id == id).unwrap().clone();
    assert!(!outsider.sees_op(&last(&secret)));
    assert!(outsider.sees_op(&last(&public)));
}

// ---- guests (MEM-13) ---------------------------------------------------------------------

#[tokio::test]
async fn guests_reach_only_their_teams_and_nothing_workspace_wide() {
    let a = app();
    let ws_view = "view-ws";
    a.store.mutate(&a.owner, None, &[m("views", ws_view, "create", json!({"name": "All bugs", "shared": true, "filters": {}, "display": {}}))]).unwrap();
    a.store.mutate(&a.owner, None, &[m("views", "view-tng", "create", json!({"name": "TNG bugs", "shared": true, "team_id": a.tng, "filters": {}, "display": {}}))]).unwrap();
    a.store.mutate(&a.owner, None, &[m("projects", "proj-ws", "create", json!({"name": "Company plan", "team_ids": []}))]).unwrap();
    a.store.mutate(&a.owner, None, &[m("projects", "proj-tng", "create", json!({"name": "TNG launch", "team_ids": [a.tng]}))]).unwrap();
    let oth_issue = a.issue(&a.owner, &a.oth, "Other work", json!({}));

    let boot = a.bootstrap(&a.gus).await;
    assert_eq!(ids(&boot, "teams"), vec![a.tng.clone()], "a guest sees only the teams they were added to");
    assert!(!ids(&boot, "issues").contains(&oth_issue));
    assert_eq!(ids(&boot, "views"), vec!["view-tng".to_string()], "no workspace-wide views");
    assert_eq!(ids(&boot, "projects"), vec!["proj-tng".to_string()], "no projects outside their teams");
    // A member sees every public team and the workspace-wide rows.
    let boot = a.bootstrap(&a.mia).await;
    assert!(ids(&boot, "teams").contains(&a.oth) && ids(&boot, "views").contains(&ws_view.to_string()) && ids(&boot, "projects").contains(&"proj-ws".to_string()));

    // No workspace settings: integrations, webhooks, invites, member administration, audit.
    let gus = a.t(&a.gus);
    assert_eq!(a.send_tok(&gus, "POST", "/api/inbound-tokens", Some(json!({"team": "TNG"}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send_tok(&gus, "GET", "/api/inbound-tokens", None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send_tok(&gus, "POST", "/api/invites", Some(json!({"emails": ["x@y.z"]}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send_tok(&gus, "POST", "/api/users/bulk", Some(json!({"user_ids": [a.mia], "active": false}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send_tok(&gus, "GET", "/api/audit", None).await.0, StatusCode::FORBIDDEN);
    let body = a.gql(&format!("Bearer {gus}"), "{ webhooks { nodes { id } } }").await;
    assert!(body["errors"].is_array(), "{body}");
    let (_, perms) = a.send_tok(&gus, "GET", "/api/workspace/permissions", None).await;
    assert!(perms["allowed"].as_object().unwrap().values().all(|v| v == false), "{perms}");
    // No new teams, and no joining public teams on their own.
    let (s, _) = a.send_tok(&gus, "POST", "/api/mutate", Some(json!({"mutations": [{"entity": "teams", "id": "t-g", "kind": "create", "data": {"key": "GUE", "name": "G", "color": "#000"}}]}))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let (s, _) = a.send_tok(&gus, "POST", "/api/mutate", Some(json!({"mutations": [{"entity": "team_members", "id": "j2", "kind": "create", "data": {"team_id": a.oth}}]}))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    // Work inside their team goes through.
    let (s, body) = a.send_tok(&gus, "POST", "/api/mutate", Some(json!({"mutations": [{"entity": "issues", "id": "g-i", "kind": "create", "data": {"team_id": a.tng, "title": "From a guest"}}]}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");

    // Turning a member into a guest takes the other teams out of their replica at once.
    let before = a.seq();
    let (s, body) = a.send(&a.owner, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"role": "guest"}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let ops = a.ops(&a.mia, before).await;
    assert!(ops.iter().any(|o| o["id"] == a.oth && o["kind"] == "delete"), "{ops:?}");
    assert!(ops.iter().any(|o| o["id"] == oth_issue && o["kind"] == "delete"));
    assert!(ops.iter().any(|o| o["id"] == ws_view && o["kind"] == "delete"));
    assert!(!ids(&a.bootstrap(&a.mia).await, "teams").contains(&a.oth));
}

// ---- credentials (MEM-05) and suspension (MEM-04) ----------------------------------------

async fn credentials(a: &App, user: &str) -> (String, String, String) {
    let (s, key) = a.send(user, "POST", "/api/api-keys", Some(json!({"label": "ci"}))).await;
    assert_eq!(s, StatusCode::OK, "{key}");
    let key = key["key"].as_str().unwrap().to_string();
    let oauth = format!("lin_oauth_{}", uuid::Uuid::new_v4().simple());
    a.store
        .with_conn(|c| {
            c.execute("INSERT OR IGNORE INTO oauth_apps (client_id, secret_hash, name, redirect_uris, owner_id, created_at) VALUES ('app1', 'x', 'App', '[]', NULL, 'now')", [])?;
            c.execute(
                "INSERT INTO oauth_tokens (token_hash, kind, grant_id, client_id, user_id, scopes, expires_at, created_at) VALUES (?1, 'access', 'g1', 'app1', ?2, 'read write', NULL, 'now')",
                [tangent_server::store::hash_token(&oauth), user.to_string()],
            )
        })
        .unwrap();
    let (s, inbound) = a.send(user, "POST", "/api/inbound-tokens", Some(json!({"team": "TNG"}))).await;
    assert_eq!(s, StatusCode::CREATED, "{inbound}");
    (key, oauth, inbound["token"].as_str().unwrap().to_string())
}

/// (API key on /graphql, API key on /mcp, OAuth token on /graphql, inbound token).
async fn api_works(a: &App, key: &str, oauth: &str, inbound: &str) -> (bool, bool, bool, bool) {
    let viewer = a.gql(key, "{ viewer { id } }").await;
    let mcp = a.mcp(key, "list_teams", json!({})).await.0 == StatusCode::OK;
    let oauth = a.gql(&format!("Bearer {oauth}"), "{ viewer { id } }").await;
    let (s, _, _) = a.raw("POST", &format!("/api/inbound/{inbound}"), None, Some(json!({"title": "from a form"})), &[]).await;
    (viewer["data"]["viewer"]["id"].is_string(), mcp, oauth["data"]["viewer"]["id"].is_string(), s == StatusCode::CREATED)
}

#[tokio::test]
async fn suspension_and_guest_demotion_revoke_api_tokens() {
    let a = app();
    let mia_issue = a.issue(&a.mia, &a.tng, "Mia's bug", json!({}));
    let (key, oauth, inbound) = credentials(&a, &a.mia).await;
    assert_eq!(api_works(&a, &key, &oauth, &inbound).await, (true, true, true, true));

    // Turned into a guest: API keys, OAuth grants and inbound tokens die; the app session stays.
    let (s, body) = a.send(&a.adam, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"role": "guest"}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["revoked"]["api_keys"], 1, "{body}");
    assert_eq!(api_works(&a, &key, &oauth, &inbound).await, (false, false, false, false));
    assert_eq!(a.send(&a.mia, "GET", "/api/me", None).await.0, StatusCode::OK);

    // Suspended: everything, including the app session, at once; reactivation does not revive it.
    a.send(&a.owner, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"role": "member"}))).await;
    let (key, oauth, inbound) = credentials(&a, &a.mia).await;
    let (s, body) = a.send(&a.adam, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"active": false}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(a.send(&a.mia, "GET", "/api/me", None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(a.send(&a.mia, "GET", "/api/bootstrap", None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(api_works(&a, &key, &oauth, &inbound).await, (false, false, false, false));
    a.send(&a.adam, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"active": true}))).await;
    assert_eq!(a.send(&a.mia, "GET", "/api/me", None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(api_works(&a, &key, &oauth, &inbound).await, (false, false, false, false));
    let n: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM tokens WHERE user_id = ?1", [&a.mia], |r| r.get(0))).unwrap();
    assert_eq!(n, 0);

    // MEM-04: while suspended their name stays on their work and their profile stays readable.
    a.send(&a.adam, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"active": false}))).await;
    let boot = a.bootstrap(&a.owner).await;
    let mia = boot["entities"]["users"].as_array().unwrap().iter().find(|u| u["id"] == a.mia).unwrap().clone();
    assert_eq!((mia["name"].as_str(), mia["active"].as_bool()), (Some("Mia Member"), Some(false)));
    assert_eq!(a.row("issues", &mia_issue)["creator_id"], json!(a.mia));
}

#[tokio::test]
async fn an_open_websocket_closes_when_its_person_is_suspended() {
    let a = app();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, a.router.clone()).into_future());
    let token = a.t(&a.mia);
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/sync?since={}&token={token}", a.seq())).await.unwrap();
    let ready: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(ready["type"], "ready");
    // A private-team write reaches no socket outside the team; a public one does.
    a.issue(&a.owner, &a.sec, "Secret plan", json!({}));
    a.issue(&a.owner, &a.tng, "Visible", json!({}));
    let next: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert!(mentions(&next, "Visible") && !mentions(&next, "Secret plan"), "{next}");

    a.send(&a.adam, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"active": false}))).await;
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                None | Some(Err(_)) => return true,
                Some(Ok(msg)) if msg.is_close() => return true,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert_eq!(closed, Ok(true));
}

/// Read socket messages until one mentions `needle`; every message read is returned.
async fn until_mentions<S>(ws: &mut S, needle: &str) -> Vec<Value>
where
    S: futures_util::Stream<Item = Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let mut seen = vec![];
    let found = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(msg)) = ws.next().await {
            let Ok(text) = msg.to_text() else { continue };
            let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
            let hit = mentions(&v, needle);
            seen.push(v);
            if hit {
                return true;
            }
        }
        false
    })
    .await;
    assert_eq!(found, Ok(true), "never saw {needle}: {seen:?}");
    seen
}

#[tokio::test]
async fn an_open_websocket_follows_a_team_going_private_and_a_demotion_to_guest() {
    // Mia's socket opens while OTH is public; what it may carry changes while it stays open.
    let a = app();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, a.router.clone()).into_future());
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/sync?since={}&token={}", a.seq(), a.t(&a.mia))).await.unwrap();
    until_mentions(&mut ws, "\"ready\"").await;
    a.issue(&a.owner, &a.oth, "Open OTH work", json!({}));
    until_mentions(&mut ws, "Open OTH work").await;

    // OTH goes private: the socket gets the deletes, then nothing more from OTH.
    a.store.mutate(&a.owner, None, &[m("teams", &a.oth, "update", json!({"private": true}))]).unwrap();
    let seen = until_mentions(&mut ws, &a.oth).await;
    assert!(seen.iter().any(|v| v["ops"].as_array().is_some_and(|ops| ops.iter().any(|o| o["id"] == a.oth && o["kind"] == "delete"))), "{seen:?}");
    a.issue(&a.owner, &a.oth, "Hidden OTH work", json!({}));
    a.issue(&a.owner, &a.tng, "Marker one", json!({}));
    let seen = until_mentions(&mut ws, "Marker one").await;
    assert!(!seen.iter().any(|v| mentions(v, "Hidden OTH work")), "{seen:?}");

    // Back to public, then Mia becomes a guest of TNG: workspace-wide rows stop at once.
    a.store.mutate(&a.owner, None, &[m("teams", &a.oth, "update", json!({"private": false}))]).unwrap();
    let (s, body) = a.send(&a.owner, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"role": "guest"}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    a.issue(&a.owner, &a.oth, "OTH after demotion", json!({}));
    a.store.mutate(&a.owner, None, &[m("views", "ws-view-live", "create", json!({"name": "Workspace view", "shared": true, "filters": {}, "display": {}}))]).unwrap();
    a.issue(&a.owner, &a.tng, "Marker two", json!({}));
    let seen = until_mentions(&mut ws, "Marker two").await;
    assert!(!seen.iter().any(|v| mentions(v, "OTH after demotion") || mentions(v, "Workspace view")), "{seen:?}");
}

// ---- roles, guards, bulk, removal (MEM-02, MEM-03, MEM-07, MEM-22, MEM-01) ---------------

#[tokio::test]
async fn owners_outrank_admins_and_the_last_owner_and_admin_stay() {
    let a = app();
    let owner_path = format!("/api/users/{}", a.owner);
    // Admins cannot touch owners or make owners.
    assert_eq!(a.send(&a.adam, "PATCH", &owner_path, Some(json!({"active": false}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.adam, "PATCH", &owner_path, Some(json!({"role": "member"}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.adam, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"role": "owner"}))).await.0, StatusCode::FORBIDDEN);
    // Members cannot open administration at all.
    assert_eq!(a.send(&a.mia, "PATCH", &format!("/api/users/{}", a.gus), Some(json!({"role": "member"}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.mia, "GET", "/api/invites", None).await.0, StatusCode::FORBIDDEN);
    // The last owner cannot step down or leave.
    let (s, body) = a.send(&a.owner, "PATCH", &owner_path, Some(json!({"role": "admin"}))).await;
    assert_eq!(s, StatusCode::CONFLICT, "{body}");
    assert_eq!(a.send(&a.owner, "POST", "/api/me/leave", None).await.0, StatusCode::CONFLICT);
    // Owners make owners; then the first can step down.
    assert_eq!(a.send(&a.owner, "PATCH", &format!("/api/users/{}", a.adam), Some(json!({"role": "owner"}))).await.0, StatusCode::OK);
    let (s, body) = a.send(&a.owner, "PATCH", &owner_path, Some(json!({"role": "member"}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["role"], "member");
    // The change syncs as a users op everyone receives.
    assert!(a.ops(&a.gus, 0).await.iter().rev().any(|o| o["id"] == a.owner && o["data"]["role"] == "member"));
}

#[tokio::test]
async fn bulk_actions_change_many_people_at_once_or_none() {
    let a = app();
    let path = "/api/users/bulk";
    let (s, body) = a.send(&a.adam, "POST", path, Some(json!({"user_ids": [a.mia, a.gus, a.pia], "active": false}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["users"].as_array().unwrap().len(), 3);
    for u in [&a.mia, &a.gus, &a.pia] {
        assert_eq!(a.row("users", u)["active"], false);
        assert_eq!(a.send(u, "GET", "/api/me", None).await.0, StatusCode::UNAUTHORIZED);
    }
    let (s, _) = a.send(&a.adam, "POST", path, Some(json!({"user_ids": [a.mia, a.gus, a.pia], "active": true}))).await;
    assert_eq!(s, StatusCode::OK);
    assert!([&a.mia, &a.gus, &a.pia].iter().all(|u| a.row("users", u)["active"] == true));
    let (s, _) = a.send(&a.adam, "POST", path, Some(json!({"user_ids": [a.mia, a.gus], "role": "admin"}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(a.row("users", &a.gus)["role"], "admin");
    // One refusal (an admin touching the owner) rolls back the whole batch.
    let (s, body) = a.send(&a.adam, "POST", path, Some(json!({"user_ids": [a.mia, a.owner], "role": "member"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(a.row("users", &a.mia)["role"], "admin", "nothing changed");
    assert_eq!(a.send(&a.adam, "POST", path, Some(json!({"user_ids": ["nobody"], "role": "member"}))).await.0, StatusCode::NOT_FOUND);
    // Suspension revoked Pia's old session; with a new one she is still only a member.
    let pia = a.store.create_token(&a.pia, "native").unwrap();
    assert_eq!(a.send_tok(&pia, "POST", path, Some(json!({"user_ids": [a.mia], "role": "member"}))).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn removed_and_departed_people_lose_teams_and_credentials() {
    let a = app();
    let (s, body) = a.send(&a.adam, "POST", &format!("/api/users/{}/remove", a.pia), None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body["user"]["departed_at"].is_string() && body["user"]["active"] == false, "{body}");
    assert!(!a.store.bootstrap().unwrap()["entities"]["team_members"].as_array().unwrap().iter().any(|t| t["user_id"] == a.pia));
    assert_eq!(a.send(&a.pia, "GET", "/api/me", None).await.0, StatusCode::UNAUTHORIZED);
    // Leaving yourself.
    let (s, body) = a.send(&a.mia, "POST", "/api/me/leave", None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body["user"]["departed_at"].is_string());
    // Reactivating a departed person clears departed_at.
    let (s, body) = a.send(&a.adam, "PATCH", &format!("/api/users/{}", a.pia), Some(json!({"active": true}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body["user"]["departed_at"].is_null());
}

// ---- workspace permissions (MEM-08, MEM-18, TEAM-11) -------------------------------------

#[tokio::test]
async fn workspace_permissions_decide_who_invites_creates_teams_and_manages_integrations() {
    let a = app();
    let team = |key: &str| json!({"mutations": [{"entity": "teams", "id": uuid::Uuid::new_v4().to_string(), "kind": "create", "data": {"key": key, "name": key, "color": "#000"}}]});
    // Defaults: admins invite, members create teams and manage integrations.
    assert_eq!(a.send(&a.mia, "POST", "/api/invites", Some(json!({"emails": ["new@example.com"]}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.mia, "POST", "/api/mutate", Some(team("MIA"))).await.0, StatusCode::OK);
    let (_, p) = a.send(&a.mia, "GET", "/api/workspace/permissions", None).await;
    assert_eq!(p["permissions"]["invite"], "admin");
    assert_eq!(p["editable"], json!([]));

    // Admins flip the invite and team-creation switches; only owners the rest.
    let (s, p) = a.send(&a.adam, "PUT", "/api/workspace/permissions", Some(json!({"invite": "member", "create_teams": "admin"}))).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(p["editable"], json!(["invite", "create_teams", "create_api_keys", "install_apps", "edit_agent_guidance", "manage_release_pipelines", "manage_asks"]));
    assert_eq!(a.send(&a.adam, "PUT", "/api/workspace/permissions", Some(json!({"manage_integrations": "admin"}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.mia, "PUT", "/api/workspace/permissions", Some(json!({"invite": "admin"}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.owner, "PUT", "/api/workspace/permissions", Some(json!({"manage_integrations": "admin", "create_api_keys": "admin"}))).await.0, StatusCode::OK);
    assert_eq!(a.send(&a.owner, "PUT", "/api/workspace/permissions", Some(json!({"invite": "everyone"}))).await.0, StatusCode::BAD_REQUEST);

    // MEM-18: members invite members and guests, into teams they can see, not admins.
    let (s, body) = a.send(&a.mia, "POST", "/api/invites", Some(json!({"emails": ["new@example.com"], "role": "guest", "team_ids": [a.tng]}))).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    assert_eq!(a.send(&a.mia, "POST", "/api/invites", Some(json!({"emails": ["boss@example.com"], "role": "admin"}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.mia, "POST", "/api/invites", Some(json!({"emails": ["spy@example.com"], "team_ids": [a.sec]}))).await.0, StatusCode::BAD_REQUEST);
    // TEAM-11: only admins create teams now.
    let (s, body) = a.send(&a.mia, "POST", "/api/mutate", Some(team("NOPE"))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(mentions(&body, "only admins can create teams"), "{body}");
    assert_eq!(a.send(&a.adam, "POST", "/api/mutate", Some(team("ADM"))).await.0, StatusCode::OK);
    // MEM-08: integrations and API keys are admin-only now.
    assert_eq!(a.send(&a.mia, "POST", "/api/inbound-tokens", Some(json!({"team": "TNG"}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.mia, "POST", "/api/api-keys", Some(json!({}))).await.0, StatusCode::FORBIDDEN);
    let body = a.gql(&format!("Bearer {}", a.t(&a.mia)), "mutation { webhookCreate(input: { url: \"https://example.com/h\", resourceTypes: [\"Issue\"] }) { success } }").await;
    assert!(body["errors"].is_array(), "{body}");
    assert_eq!(a.send(&a.adam, "POST", "/api/inbound-tokens", Some(json!({"team": "TNG"}))).await.0, StatusCode::CREATED);
}

// ---- audit log (SEC-18, SEC-19, SEC-20) --------------------------------------------------

#[tokio::test]
async fn audit_log_records_who_did_what_from_where_and_filters() {
    let a = app();
    let from = [("x-forwarded-for", "203.0.113.7, 10.0.0.1"), ("cf-ipcountry", "ch")];
    let owner = format!("Bearer {}", a.t(&a.owner));
    let adam = format!("Bearer {}", a.t(&a.adam));
    a.raw("PATCH", &format!("/api/users/{}", a.mia), Some(&adam), Some(json!({"active": false})), &from).await;
    a.store.set_now(Some(T0 + DAY_MS));
    a.raw("PATCH", &format!("/api/users/{}", a.gus), Some(&adam), Some(json!({"role": "member"})), &from).await;
    a.raw("PUT", "/api/workspace/permissions", Some(&owner), Some(json!({"invite": "member"})), &from).await;
    a.raw("POST", "/api/mutate", Some(&owner), Some(json!({"mutations": [{"entity": "teams", "id": "t-new", "kind": "create", "data": {"key": "NEW", "name": "New", "color": "#000"}}]})), &from).await;
    a.raw("POST", "/api/mutate", Some(&owner), Some(json!({"mutations": [{"entity": "teams", "id": "t-new", "kind": "update", "data": {"private": true}}]})), &from).await;

    // Owners only.
    assert_eq!(a.send(&a.adam, "GET", "/api/audit", None).await.0, StatusCode::FORBIDDEN);
    let (s, all) = a.send(&a.owner, "GET", "/api/audit", None).await;
    assert_eq!(s, StatusCode::OK, "{all}");
    let events = all["events"].as_array().unwrap();
    let types: Vec<&str> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
    for t in ["member.suspended", "auth.credentials_revoked", "member.role_changed", "workspace.permissions_changed", "team.created", "team.privacy_changed"] {
        assert!(types.contains(&t), "{t} in {types:?}");
    }
    let suspended = events.iter().find(|e| e["type"] == "member.suspended").unwrap();
    assert_eq!(suspended["actor"]["email"], "adam@example.com");
    assert_eq!(suspended["target"]["id"], json!(a.mia));
    assert_eq!((suspended["ip"].as_str(), suspended["country"].as_str()), (Some("203.0.113.7"), Some("CH")));
    assert_eq!(all["retention_days"], 90);

    // Filters: type (exact or prefix), actor (id or email), dates.
    let (_, f) = a.send(&a.owner, "GET", "/api/audit?type=member.", None).await;
    let list = f["events"].as_array().unwrap();
    assert!(!list.is_empty() && list.iter().all(|e| e["type"].as_str().unwrap().starts_with("member.")), "{f}");
    let (_, f) = a.send(&a.owner, "GET", "/api/audit?type=team.created,workspace.permissions_changed", None).await;
    let mut t: Vec<&str> = f["events"].as_array().unwrap().iter().map(|e| e["type"].as_str().unwrap()).collect();
    t.dedup();
    assert_eq!(t, ["team.created", "workspace.permissions_changed", "team.created"], "{f}");
    let (_, f) = a.send(&a.owner, "GET", "/api/audit?actor=olga@example.com", None).await;
    assert!(!f["events"].as_array().unwrap().is_empty() && f["events"].as_array().unwrap().iter().all(|e| e["actor"]["id"] == json!(a.owner)), "{f}");
    let day0 = tangent_server::time::format_ts(T0)[..10].to_string();
    let (_, f) = a.send(&a.owner, "GET", &format!("/api/audit?until={day0}"), None).await;
    let t: Vec<&str> = f["events"].as_array().unwrap().iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert!(t.contains(&"member.suspended") && !t.contains(&"workspace.permissions_changed") && !mentions(&f, "t-new"), "{t:?}");
    let (_, f) = a.send(&a.owner, "GET", &format!("/api/audit?since={}", tangent_server::time::format_ts(T0 + DAY_MS)), None).await;
    assert!(!mentions(&f, "member.suspended") && mentions(&f, "team.created"));
    assert_eq!(a.send(&a.owner, "GET", "/api/audit?since=yesterday", None).await.0, StatusCode::BAD_REQUEST);
    // Paging.
    let (_, p1) = a.send(&a.owner, "GET", "/api/audit?limit=2", None).await;
    assert_eq!(p1["events"].as_array().unwrap().len(), 2);
    let (_, p2) = a.send(&a.owner, "GET", &format!("/api/audit?limit=2&before={}", p1["next"]), None).await;
    assert!(p2["events"][0]["id"].as_i64() < p1["events"][1]["id"].as_i64());

    // The list of event types (SEC-19).
    let (_, types) = a.send(&a.owner, "GET", "/api/audit/types", None).await;
    assert!(types["types"].as_array().unwrap().iter().any(|t| t["type"] == "member.suspended" && t["description"].is_string()));

    // 90 days later the first events are gone.
    a.store.set_now(Some(T0 + 91 * DAY_MS));
    let (_, f) = a.send(&a.owner, "GET", "/api/audit", None).await;
    assert!(!mentions(&f, "member.suspended") && mentions(&f, "team.created"), "{f}");
}

#[test]
fn audit_origin_reads_only_what_the_server_stamped() {
    use tangent_server::audit::Origin;
    let h = |pairs: &[(&str, &str)]| {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
        }
        m
    };
    // Forwarding headers alone say nothing: `audit::stamp_peer` decides, from the socket peer and
    // the trusted proxies, and stamps what it decided (security.rs covers that through the router).
    let spoof = [("x-forwarded-for", "1.2.3.4"), ("cf-ipcountry", "US")];
    assert_eq!(Origin::from_headers(&h(&spoof)), Origin { ip: None, country: None });
    let stamped = Origin::from_headers(&h(&[&[("x-tangent-peer", "198.51.100.9"), ("x-tangent-country", "CH")][..], &spoof[..]].concat()));
    assert_eq!(stamped, Origin { ip: Some("198.51.100.9".into()), country: Some("CH".into()) });
}

#[tokio::test]
async fn audit_stream_posts_signed_events_in_order() {
    let a = app();
    type Got = Arc<Mutex<Vec<(HeaderMap, Vec<u8>)>>>;
    let got: Got = Arc::default();
    let g = got.clone();
    let fails = Arc::new(Mutex::new(1));
    let f = fails.clone();
    let receiver = Router::new().route(
        "/siem",
        axum::routing::post(move |headers: HeaderMap, body: axum::body::Bytes| {
            let (g, f) = (g.clone(), f.clone());
            async move {
                {
                    let mut left = f.lock().unwrap();
                    if *left > 0 {
                        *left -= 1;
                        return StatusCode::SERVICE_UNAVAILABLE;
                    }
                }
                g.lock().unwrap().push((headers, body.to_vec()));
                StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, receiver).into_future());

    assert_eq!(a.send(&a.adam, "PUT", "/api/audit/stream", Some(json!({"url": format!("http://{addr}/siem")}))).await.0, StatusCode::FORBIDDEN);
    let (s, st) = a.send(&a.owner, "PUT", "/api/audit/stream", Some(json!({"url": format!("http://{addr}/siem")}))).await;
    assert_eq!(s, StatusCode::OK, "{st}");
    let secret = st["secret"].as_str().unwrap().to_string();
    tangent_server::audit::spawn_stream(a.store.clone(), Duration::from_secs(5));
    a.send(&a.adam, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"active": false}))).await;

    // The first attempt fails; the stream retries and delivers everything in order.
    let mut delivered = vec![];
    for _ in 0..300 {
        delivered = got.lock().unwrap().clone();
        if delivered.len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(delivered.len() >= 3, "got {} deliveries", delivered.len());
    let actions: Vec<String> = delivered
        .iter()
        .map(|(h, body)| {
            assert_eq!(h["tangent-signature"].to_str().unwrap(), tangent_server::compat::webhooks::sign(&secret, body), "signed with the stream secret");
            let p: Value = serde_json::from_slice(body).unwrap();
            assert_eq!(p["type"], "AuditEntry");
            p["action"].as_str().unwrap().to_string()
        })
        .collect();
    assert_eq!(&actions[..3], &["audit.stream_changed", "member.suspended", "auth.credentials_revoked"], "{actions:?}");
    let ids: Vec<i64> = delivered.iter().map(|(h, _)| h["tangent-delivery"].to_str().unwrap().parse().unwrap()).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    let (_, st) = a.send(&a.owner, "GET", "/api/audit/stream", None).await;
    assert_eq!(st["pending"], 0, "{st}");
    assert!(st["secret"].is_null(), "the secret is shown only once");
}

#[test]
fn history_from_before_access_control_stays_hidden_after_an_upgrade() {
    // A database written before ops carried a scope: every op's scope is NULL.
    let path = std::env::temp_dir().join(format!("tangent-upgrade-{}.db", uuid::Uuid::new_v4()));
    let path = path.to_str().unwrap().to_string();
    let (owner, mia, sec, secret) = {
        let store = Store::open(&path).unwrap();
        let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
        auth::set_role(&store, &owner, "owner").unwrap();
        let mia = store.create_user("Mia Member", Some("mia@example.com"), "#333").unwrap();
        auth::set_role(&store, &mia, "member").unwrap();
        let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
        let secret = uuid::Uuid::new_v4().to_string();
        store.mutate(&owner, None, &[m("issues", &secret, "create", json!({"team_id": sec, "title": "Old secret plan"}))]).unwrap();
        store.mutate(&owner, None, &[m("comments", "c-old", "create", json!({"issue_id": secret, "body": "old hush"}))]).unwrap();
        store.with_conn(|c| c.execute("UPDATE ops SET scope = NULL", [])).unwrap();
        (owner, mia, sec, secret)
    };
    // The upgraded server fills in the scopes, then the team goes private.
    let store = Store::open(&path).unwrap();
    let nulls: i64 = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ops WHERE scope IS NULL", [], |r| r.get(0))).unwrap();
    assert_eq!(nulls, 0);
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    let ops = store.ops_since(0, 100_000).unwrap();
    let outsider = store.with_conn(|c| tangent_server::access::Access::for_user(c, &mia)).unwrap();
    let seen: Vec<_> = ops.iter().filter(|o| outsider.sees_op(o)).collect();
    // (The only ops they get for them are the deletes that dropped them when the team went private.)
    let leaked: Vec<_> = seen.iter().filter(|o| (o.id == secret || o.id == "c-old") && o.kind != "delete").map(|o| (o.seq, o.kind.clone(), o.scope.clone())).collect();
    assert!(leaked.is_empty(), "an outsider sees old private history: {leaked:?}");
    let admin = store.with_conn(|c| tangent_server::access::Access::for_user(c, &owner)).unwrap();
    assert!(ops.iter().filter(|o| admin.sees_op(o)).any(|o| o.id == secret));
    // People stay visible to everyone.
    assert!(seen.iter().any(|o| o.entity == "users"));
    drop(store);
    let _ = std::fs::remove_file(&path);
}

/// The audit stream URL can't point inside the server's network unless the operator allows it
/// (checked when set and at each delivery), and a failed delivery keeps only the status.
#[tokio::test]
async fn audit_stream_urls_are_guarded_and_errors_keep_only_the_status() {
    let a = app();
    a.store.set_allow_private_outbound(false);
    for url in ["http://127.0.0.1:9/siem", "http://localhost/siem", "http://10.0.0.8/siem", "http://169.254.169.254/latest"] {
        let (s, v) = a.send(&a.owner, "PUT", "/api/audit/stream", Some(json!({"url": url}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{url}: {v}");
        assert!(v.to_string().contains("TANGENT_ALLOW_PRIVATE_OUTBOUND"), "{v}");
    }
    let got: Arc<Mutex<usize>> = Arc::default();
    let g = got.clone();
    let receiver = Router::new().route(
        "/siem",
        axum::routing::post(move || {
            let g = g.clone();
            async move {
                *g.lock().unwrap() += 1;
                (StatusCode::INTERNAL_SERVER_ERROR, "stack trace: secret-token-123")
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, receiver).into_future());
    a.store.set_allow_private_outbound(true);
    let (s, _) = a.send(&a.owner, "PUT", "/api/audit/stream", Some(json!({"url": format!("http://{addr}/siem")}))).await;
    assert_eq!(s, StatusCode::OK);
    // The operator takes the permission back: nothing is delivered, and the error says why.
    a.store.set_allow_private_outbound(false);
    tangent_server::audit::spawn_stream(a.store.clone(), Duration::from_secs(5));
    let mut last = Value::Null;
    for _ in 0..100 {
        last = a.send(&a.owner, "GET", "/api/audit/stream", None).await.1;
        if last["last_error"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(last["last_error"].as_str().unwrap_or_default().contains("TANGENT_ALLOW_PRIVATE_OUTBOUND"), "{last}");
    assert_eq!(*got.lock().unwrap(), 0, "nothing reached the private address");
    // Allowed again: the receiver's 500 is recorded as its status only.
    a.store.set_allow_private_outbound(true);
    for _ in 0..200 {
        last = a.send(&a.owner, "GET", "/api/audit/stream", None).await.1;
        if *got.lock().unwrap() > 0 && last["last_error"].as_str().is_some_and(|e| e.contains("500")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let err = last["last_error"].as_str().unwrap_or_default();
    assert!(err.contains("HTTP 500") && !err.contains("secret-token"), "{last}");
}

// ---- wave 28: owner powers, subscription (billing) events, suspended profiles ----------------

/// MEM-07: billing (AI usage and spend limits, Tangent's self-hosted billing) and workspace
/// exports are the owner's. Admins keep AI providers.
#[tokio::test]
async fn owners_alone_hold_billing_and_workspace_exports() {
    let a = app();
    let usage = "/api/ai/usage?from=2026-12-01&to=2026-12-02";
    let csv = "/api/ai/usage/export.csv?from=2026-12-01&to=2026-12-02&kind=grouped";
    let reads = [usage, "/api/ai/usage/sessions?from=2026-12-01&to=2026-12-02", csv, "/api/ai/limits", "/api/exports", "/api/admin/export/members.csv", "/api/admin/export/teams.csv"];
    for who in [&a.adam, &a.mia, &a.gus] {
        for path in reads {
            let (s, _, body) = a.raw("GET", path, Some(&format!("Bearer {}", a.t(who))), None, &[]).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{path} for a non-owner: {body}");
            if who == &a.adam {
                assert!(body.contains("owner"), "the refusal names owners: {body}");
            }
        }
        assert_eq!(a.send(who, "PUT", "/api/ai/limits", Some(json!({"workspace_micros": 1}))).await.0, StatusCode::FORBIDDEN);
        assert_eq!(a.send(who, "PUT", "/api/ai/limits/overrides", Some(json!({"scope": "person", "ids": [a.mia], "limit_micros": 1}))).await.0, StatusCode::FORBIDDEN);
        assert_eq!(a.send(who, "POST", "/api/exports/issues", Some(json!({}))).await.0, StatusCode::FORBIDDEN);
    }
    let (s, l) = a.send(&a.adam, "GET", "/api/ai/limits", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{l}");
    // Owners hold them.
    for path in reads {
        let (s, _, body) = a.raw("GET", path, Some(&format!("Bearer {}", a.t(&a.owner))), None, &[]).await;
        assert_eq!(s, StatusCode::OK, "{path} for the owner: {body}");
    }
    let (s, l) = a.send(&a.owner, "PUT", "/api/ai/limits", Some(json!({"workspace_micros": 5_000_000}))).await;
    assert_eq!((s, l["workspace_micros"].as_i64()), (StatusCode::OK, Some(5_000_000)), "{l}");
    let (s, e) = a.send(&a.owner, "POST", "/api/exports/issues", Some(json!({}))).await;
    assert!(s.is_success(), "{s} {e}");
    // Admins still run AI providers and models.
    assert_eq!(a.send(&a.adam, "GET", "/api/ai/settings", None).await.0, StatusCode::OK);
}

/// SEC-18: spend-limit changes (Tangent's subscription events) reach the audit log with actor,
/// address and country, under their own `billing.` type; session creation can be left out.
#[tokio::test]
async fn spend_limit_changes_are_audited_and_sign_ins_can_be_left_out() {
    let a = app();
    let from = [("x-forwarded-for", "198.51.100.9"), ("cf-ipcountry", "de")];
    let owner = format!("Bearer {}", a.t(&a.owner));
    let (s, _, body) = a.raw("PUT", "/api/ai/limits", Some(&owner), Some(json!({"workspace_micros": 7_000_000, "reset": {"period": "weekly"}})), &from).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    // Saving the same values again records nothing new.
    a.raw("PUT", "/api/ai/limits", Some(&owner), Some(json!({"workspace_micros": 7_000_000})), &from).await;
    let (s, _, body) = a.raw("PUT", "/api/ai/limits/overrides", Some(&owner), Some(json!({"scope": "person", "ids": [a.mia, a.pia], "limit_micros": 50_000})), &from).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    // Wave 28 fix: the same overrides again, or clearing ones that are not set, record nothing.
    let (s, _, body) = a.raw("PUT", "/api/ai/limits/overrides", Some(&owner), Some(json!({"scope": "person", "ids": [a.mia, a.pia], "limit_micros": 50_000})), &from).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let (s, _, body) = a.raw("PUT", "/api/ai/limits/overrides", Some(&owner), Some(json!({"scope": "automation", "ids": ["no-override"], "clear": true})), &from).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    a.store.with_conn(|c| tangent_server::audit::log(c, &Default::default(), T0, "auth.signin", Some(&a.mia), Some(("user", &a.mia)), json!({"method": "email_code"}))).unwrap();

    let (_, f) = a.send(&a.owner, "GET", "/api/audit?type=billing.", None).await;
    let events = f["events"].as_array().unwrap();
    let types: Vec<&str> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(types, ["billing.limit_overrides_changed", "billing.limits_changed"], "{f}");
    let limits = &events[1];
    assert_eq!(limits["actor"]["email"], "olga@example.com");
    assert_eq!((limits["ip"].as_str(), limits["country"].as_str()), (Some("198.51.100.9"), Some("DE")));
    assert_eq!(limits["data"]["workspace_micros"]["to"], 7_000_000, "{limits}");
    assert_eq!(limits["data"]["reset"]["to"]["period"], "weekly", "{limits}");
    let overrides = &events[0];
    assert_eq!((overrides["data"]["scope"].as_str(), overrides["data"]["count"].as_i64(), overrides["data"]["limit_micros"].as_i64()), (Some("person"), Some(2), Some(50_000)), "{overrides}");

    // "Hide sign-ins": `exclude` takes exact types or prefixes, like `type`.
    let (_, all) = a.send(&a.owner, "GET", "/api/audit", None).await;
    assert!(mentions(&all, "auth.signin"));
    let (_, f) = a.send(&a.owner, "GET", "/api/audit?exclude=auth.signin", None).await;
    assert!(!mentions(&f, "auth.signin") && mentions(&f, "billing.limits_changed"), "{f}");
    let (_, f) = a.send(&a.owner, "GET", "/api/audit?exclude=auth.,billing.", None).await;
    assert!(!mentions(&f, "auth.signin") && !mentions(&f, "billing."), "{f}");
    // The type list names them, so the viewer's menu offers them.
    let (_, types) = a.send(&a.owner, "GET", "/api/audit/types", None).await;
    for t in ["billing.limits_changed", "billing.limit_overrides_changed"] {
        assert!(types["types"].as_array().unwrap().iter().any(|x| x["type"] == t), "{t}");
    }
}

/// MEM-04: suspension cuts access at once, while the person's name stays on their work and their
/// profile (their row and the issues assigned to them) stays readable for everyone else.
#[tokio::test]
async fn a_suspended_persons_name_and_profile_stay_visible() {
    let a = app();
    let issue = a.issue(&a.owner, &a.tng, "Assigned to Mia", json!({"assignee_id": a.mia}));
    let mia_token = a.t(&a.mia);
    let (s, _) = a.send(&a.adam, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"active": false}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(a.send_tok(&mia_token, "GET", "/api/bootstrap", None).await.0, StatusCode::UNAUTHORIZED, "access is cut at once");
    for viewer in [&a.owner, &a.adam, &a.gus] {
        let b = a.bootstrap(viewer).await;
        let users = b["users"].as_array().or_else(|| b["entities"]["users"].as_array()).cloned().unwrap_or_default();
        let row = users.iter().find(|u| u["id"] == json!(a.mia)).unwrap_or_else(|| panic!("Mia's row stays for {viewer}: {b}"));
        assert_eq!((row["name"].as_str(), row["active"].as_bool().or(row["active"].as_i64().map(|n| n != 0))), (Some("Mia Member"), Some(false)), "{row}");
        let issues = b["issues"].as_array().or_else(|| b["entities"]["issues"].as_array()).cloned().unwrap_or_default();
        let it = issues.iter().find(|i| i["id"] == json!(issue)).unwrap();
        assert_eq!(it["assignee_id"], json!(a.mia), "her name stays on her work");
    }
    // The API answers her profile too, with her issues.
    let g = a.gql(&format!("Bearer {}", a.t(&a.owner)), &format!("{{ user(id: \"{}\") {{ name active assignedIssues {{ nodes {{ title }} }} }} }}", a.mia)).await;
    assert_eq!(g["data"]["user"]["active"], false, "{g}");
    assert_eq!(g["data"]["user"]["assignedIssues"]["nodes"][0]["title"], "Assigned to Mia", "{g}");
}
