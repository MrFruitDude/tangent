//! Privacy defects the wave 17 verifiers found (issue sharing, Asks) and two initiative leaks
//! left from wave 16. One test per defect; each failed before its fix.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Olga owns the workspace, Adam is an admin. SEC is private: Pia created it (its owner). TNG is
/// public: Tom created it; Mia is a member, Gus its guest. OPS is public with triage off. Gia is
/// a guest of no team. Olga and Adam belong to no team.
struct W {
    store: Arc<Store>,
    router: Router,
    olga: String,
    adam: String,
    pia: String,
    mia: String,
    tom: String,
    gus: String,
    gia: String,
    sec: String,
    tng: String,
    ops: String,
    tok: std::collections::HashMap<String, String>,
}

fn world() -> W {
    let store = Store::open_memory().unwrap();
    let person = |name: &str, role: &str| {
        let id = store.create_user(name, Some(&format!("{}@example.com", name.to_lowercase())), "#123").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let olga = person("Olga", "owner");
    let adam = person("Adam", "admin");
    let pia = person("Pia", "member");
    let mia = person("Mia", "member");
    let tom = person("Tom", "member");
    let gus = person("Gus", "guest");
    let gia = person("Gia", "guest");
    let (sec, _) = seed::create_team(&store, &pia, "SEC", "Security", "#000").unwrap();
    let (tng, _) = seed::create_team(&store, &tom, "TNG", "Tangent", "#000").unwrap();
    let (ops, _) = seed::create_team(&store, &tom, "OPS", "Ops", "#000").unwrap();
    store.mutate(&pia, None, &[m("teams", &sec, "update", json!({"private": true, "issue_sharing": "owners"}))]).unwrap();
    store.mutate(&tom, None, &[m("teams", &ops, "update", json!({"triage_enabled": false}))]).unwrap();
    for u in [&mia, &gus] {
        store.mutate(&tom, None, &[m("team_members", &uid(), "create", json!({"team_id": tng, "user_id": u}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&olga, &adam, &pia, &mia, &tom, &gus, &gia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    W { store, router, olga, adam, pia, mia, tom, gus, gia, sec, tng, ops, tok }
}

impl W {
    fn try_(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map(|_| ()).map_err(|e| e.message)
    }
    fn ok(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) {
        self.try_(actor, entity, id, kind, data.clone()).unwrap_or_else(|e| panic!("{entity} {kind} {data}: {e}"));
    }
    fn err(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> String {
        self.try_(actor, entity, id, kind, data.clone()).expect_err(&format!("{entity} {kind} {data} should be refused"))
    }
    fn issue(&self, actor: &str, team: &str, title: &str, extra: Value) -> String {
        let id = uid();
        let mut data = json!({"team_id": team, "title": title});
        data.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        self.ok(actor, "issues", &id, "create", data);
        id
    }
    fn rows(&self, user: &str, entity: &str) -> Vec<Value> {
        self.store.bootstrap_for(user).unwrap()["entities"][entity].as_array().cloned().unwrap_or_default()
    }
    fn row(&self, user: &str, entity: &str, id: &str) -> Option<Value> {
        self.rows(user, entity).into_iter().find(|r| r["id"] == id)
    }
    fn seq(&self) -> i64 {
        self.store.ops_since(0, 1_000_000).unwrap().last().map(|o| o.seq).unwrap_or(0)
    }
    /// The last op `user` received for (entity, id) since `since`: `Some(Some(row))` for an
    /// upsert, `Some(None)` for a delete.
    fn last_op(&self, user: &str, since: i64, entity: &str, id: &str) -> Option<Option<Value>> {
        self.store.ops_for(since, 1_000_000, user).unwrap().into_iter().filter(|o| o.entity == entity && o.id == id).last().map(|o| o.data)
    }

    async fn send(&self, method: &str, path: &str, as_user: Option<&str>, body: Value) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(u) = as_user {
            req = req.header("authorization", format!("Bearer {}", self.tok[u]));
        }
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        let res = self.router.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
    async fn send_bytes(&self, path: &str, as_user: Option<&str>, content_type: &str, body: &[u8]) -> (StatusCode, Value) {
        let mut req = Request::builder().method("POST").uri(path).header("content-type", content_type).header("x-filename", "photo.png");
        if let Some(u) = as_user {
            req = req.header("authorization", format!("Bearer {}", self.tok[u]));
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body.to_vec())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
    async fn gql(&self, as_user: &str, query: &str) -> Value {
        self.send("POST", "/graphql", Some(as_user), json!({"query": query})).await.1
    }

    async fn enable_initiatives(&self) {
        let (s, body) = self.send("PUT", "/api/workspace/initiatives", Some(&self.adam), json!({"enabled": true})).await;
        assert_eq!(s, StatusCode::OK, "{body}");
    }

    // ---- Asks -------------------------------------------------------------------------------
    fn enable_asks(&self) {
        self.ok(&self.adam, "asks_settings", "asks", "update", json!({"enabled": true}));
    }
    /// A channel the server itself sets up (so it may name any team).
    fn channel(&self, name: &str, kind: &str, teams: Value) -> String {
        let id = uid();
        self.ok("", "intake_channels", &id, "create", json!({"name": name, "kind": kind, "teams": teams}));
        id
    }
    async fn mint(&self, as_user: &str, channel: &str, opts: Value) -> (StatusCode, Value) {
        self.send("POST", &format!("/api/asks/channels/{channel}/tokens"), Some(as_user), opts).await
    }
    async fn token(&self, as_user: &str, channel: &str, vouches: bool) -> String {
        let (s, body) = self.mint(as_user, channel, json!({"name": "Slack app", "vouches_for_requesters": vouches})).await;
        assert_eq!(s, StatusCode::CREATED, "{body}");
        body["token"].as_str().unwrap().to_string()
    }
    /// A token from the older route (no name, does not vouch).
    async fn plain_token(&self, channel: &str) -> String {
        let (s, body) = self.send("POST", &format!("/api/asks/channels/{channel}/token"), Some(&self.adam), Value::Null).await;
        assert_eq!(s, StatusCode::CREATED, "{body}");
        body["token"].as_str().unwrap().to_string()
    }
    async fn ask(&self, token: &str, body: Value) -> (StatusCode, Value) {
        self.send("POST", &format!("/api/asks/{token}"), None, body).await
    }
    fn state_type(&self, issue: &str) -> String {
        let row = self.row(&self.olga, "issues", issue).or_else(|| self.row(&self.pia, "issues", issue)).unwrap();
        let state = row["state_id"].as_str().unwrap().to_string();
        self.store.with_conn(|c| c.query_row("SELECT type FROM workflow_states WHERE id = ?1", [&state], |r| r.get::<_, String>(0))).unwrap()
    }
}

// ---- 1. Issue sharing: history ---------------------------------------------------------------

#[tokio::test]
async fn a_share_recipients_history_hides_the_shared_issues_project_and_cycle() {
    let w = world();
    let project = uid();
    w.ok(&w.pia, "projects", &project, "create", json!({"name": "Audit", "team_ids": [w.sec]}));
    let cycle = uid();
    w.ok(&w.pia, "cycles", &cycle, "create", json!({"team_id": w.sec, "starts_at": "2027-01-10T00:00:00Z", "ends_at": "2027-01-20T00:00:00Z"}));
    let issue = w.issue(&w.pia, &w.sec, "Patch the token leak", json!({}));
    // Later changes by someone else, so they are history rather than part of creating it.
    w.ok(&w.olga, "team_members", &uid(), "create", json!({"team_id": w.sec, "user_id": w.olga}));
    w.ok(&w.olga, "issues", &issue, "update", json!({"project_id": project, "cycle_id": cycle}));
    w.ok(&w.pia, "issue_shares", &uid(), "create", json!({"issue_id": issue, "user_id": w.mia}));

    // Pia sees the project and cycle changes.
    let (s, mine) = w.send("GET", &format!("/api/issues/{issue}/history"), Some(&w.pia), Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{mine}");
    assert!(mine.to_string().contains(&project) && mine.to_string().contains(&cycle), "{mine}");
    let full = w.gql(&w.pia, &format!("{{ issue(id: \"{issue}\") {{ history {{ nodes {{ fromProjectId toProjectId fromCycleId toCycleId }} }} }} }}")).await;
    assert!(full.to_string().contains(&project) && full.to_string().contains(&cycle), "{full}");

    // Mia reaches the issue through the share: neither surface names them.
    let (s, hers) = w.send("GET", &format!("/api/issues/{issue}/history"), Some(&w.mia), Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{hers}");
    assert!(!hers.to_string().contains(&project) && !hers.to_string().contains(&cycle), "REST history leaks the project or cycle: {hers}");
    let gql = w.gql(&w.mia, &format!("{{ issue(id: \"{issue}\") {{ history {{ nodes {{ fromProjectId toProjectId fromCycleId toCycleId }} }} }} }}")).await;
    assert!(gql["data"]["issue"]["history"].is_object(), "{gql}");
    assert!(!gql.to_string().contains(&project) && !gql.to_string().contains(&cycle), "GraphQL history leaks the project or cycle: {gql}");
}

// ---- 2. Issue sharing: no sub-issues, relations or moves into a shared issue ------------------

#[tokio::test]
async fn a_share_recipient_cannot_hang_issues_under_or_link_to_the_shared_issue() {
    let w = world();
    let shared = w.issue(&w.pia, &w.sec, "Patch the token leak", json!({}));
    w.ok(&w.pia, "issue_shares", &uid(), "create", json!({"issue_id": shared, "user_id": w.mia}));

    // Mia, a TNG member, may not file a TNG sub-issue under it (it would show its id to TNG)...
    let e = w.err(&w.mia, "issues", &uid(), "create", json!({"team_id": w.tng, "title": "Mine", "parent_id": shared}));
    assert!(e.contains("cannot add sub-issues"), "{e}");
    // ...nor move one of hers under it...
    let hers = w.issue(&w.mia, &w.tng, "Rotate my key", json!({}));
    let e = w.err(&w.mia, "issues", &hers, "update", json!({"parent_id": shared}));
    assert!(e.contains("cannot add sub-issues"), "{e}");
    // ...nor relate them, nor move the shared issue.
    w.err(&w.mia, "issue_relations", &uid(), "create", json!({"issue_id": hers, "related_issue_id": shared, "type": "related"}));
    w.err(&w.mia, "issue_relations", &uid(), "create", json!({"issue_id": shared, "related_issue_id": hers, "type": "blocks"}));
    let e = w.err(&w.mia, "issues", &shared, "update", json!({"team_id": w.tng}));
    assert!(e.contains("cannot change its team"), "{e}");
    // Someone who doesn't reach it at all is told it doesn't exist.
    let e = w.err(&w.tom, "issues", &uid(), "create", json!({"team_id": w.tng, "title": "Guess", "parent_id": shared}));
    assert!(e.contains("parent issue does not exist"), "{e}");
    // Nothing reached TNG.
    assert!(w.rows(&w.tom, "issues").iter().all(|i| i["parent_id"] != shared.as_str()));
    // Pia still files sub-issues under it.
    w.issue(&w.pia, &w.sec, "Revoke sessions", json!({"parent_id": shared}));
}

// ---- 3. ASK-08: minting needs sight of every team the channel files into -----------------------

#[tokio::test]
async fn managing_a_channels_tokens_needs_sight_of_its_teams() {
    let w = world();
    w.enable_asks();
    w.ok("", "intake_channels", "private-asks", "update", json!({"teams": [{"team_id": w.sec}]}));
    // Adam manages Asks but is not in SEC: the channel doesn't exist for him.
    let (s, body) = w.mint(&w.adam, "private-asks", json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{body}");
    let (s, _) = w.send("POST", "/api/asks/channels/private-asks/token", Some(&w.adam), Value::Null).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = w.send("GET", "/api/asks/channels/private-asks/tokens", Some(&w.adam), Value::Null).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (unknown, _) = w.mint(&w.adam, "no-such-channel", json!({})).await;
    assert_eq!(unknown, StatusCode::NOT_FOUND, "a hidden channel answers like a missing one");
    // Pia, once members may manage Asks, mints for her own team's channel.
    let (s, body) = w.send("PUT", "/api/workspace/permissions", Some(&w.adam), json!({"manage_asks": "member"})).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let (s, body) = w.mint(&w.pia, "private-asks", json!({"name": "DMs"})).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    // Mia may manage Asks now too, but still not SEC's channel.
    assert_eq!(w.mint(&w.mia, "private-asks", json!({})).await.0, StatusCode::NOT_FOUND);
}

// ---- 4. Requester lists need a token that vouches for its requesters ---------------------------

#[tokio::test]
async fn only_a_vouching_token_lists_a_requesters_asks_and_only_its_channels() {
    let w = world();
    w.enable_asks();
    let ch = w.channel("#help", "slack", json!([{"team_id": w.tng}]));
    let other = w.channel("#other", "slack", json!([{"team_id": w.tng}]));
    let plain = w.plain_token(&ch).await;
    let (s, body) = w.ask(&plain, json!({"title": "VPN is down", "requester": {"email": "sam@outside.test"}})).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");

    // A token that only files Asks cannot read anyone's by guessing an email.
    let (s, body) = w.send("GET", &format!("/api/asks/{plain}/requests?email=sam@outside.test"), None, Value::Null).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    let vouching = w.token(&w.adam, &ch, true).await;
    let elsewhere = w.token(&w.adam, &other, true).await;
    // The channel's vouching token lists them; another channel's lists none.
    let (s, body) = w.send("GET", &format!("/api/asks/{vouching}/requests?email=sam@outside.test"), None, Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["asks"][0]["title"], "VPN is down");
    let (_, body) = w.send("GET", &format!("/api/asks/{elsewhere}/requests?email=sam@outside.test"), None, Value::Null).await;
    assert_eq!(body["asks"], json!([]));
}

// ---- 5. Several named tokens per channel, listed and revoked, audited -------------------------

#[tokio::test]
async fn tokens_are_named_listed_and_revoked_without_cutting_off_the_others() {
    let w = world();
    w.enable_asks();
    let ch = w.channel("#help", "slack", json!([{"team_id": w.tng}]));
    // Minting through the older route no longer revokes the channel's earlier tokens.
    let (s, b) = w.send("POST", &format!("/api/asks/channels/{ch}/token"), Some(&w.adam), Value::Null).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let tb = b["token"].as_str().unwrap().to_string();
    let first_again = w.plain_token(&ch).await;
    let req = json!({"title": "x", "requester": {"email": "sam@outside.test"}});
    assert_eq!(w.ask(&tb, req.clone()).await.0, StatusCode::CREATED, "minting another token keeps the first working");
    let (s, a) = w.mint(&w.adam, &ch, json!({"name": "Slack app", "vouches_for_requesters": true})).await;
    assert_eq!(s, StatusCode::CREATED, "{a}");
    assert_eq!((a["name"].as_str(), a["vouches_for_requesters"].as_bool()), (Some("Slack app"), Some(true)));
    let ta = a["token"].as_str().unwrap().to_string();
    assert_eq!(w.ask(&ta, req.clone()).await.0, StatusCode::CREATED);
    assert_eq!(w.ask(&first_again, req.clone()).await.0, StatusCode::CREATED);

    let (s, list) = w.send("GET", &format!("/api/asks/channels/{ch}/tokens"), Some(&w.adam), Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{list}");
    let tokens = list["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 3, "{list}");
    assert!(tokens.iter().any(|t| t["name"] == "Slack app" && t["vouches_for_requesters"] == true));
    assert!(tokens.iter().any(|t| t["name"] == "Intake token" && t["vouches_for_requesters"] == false));
    assert!(tokens.iter().all(|t| t.get("token").is_none() && t["last_used_at"].is_string()), "no secrets, last use shown: {list}");

    // Revoking one leaves the other.
    let id = a["id"].as_str().unwrap();
    let (s, _) = w.send("DELETE", &format!("/api/asks/channels/{ch}/tokens/{id}"), Some(&w.adam), Value::Null).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(w.ask(&ta, req.clone()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(w.ask(&tb, req).await.0, StatusCode::CREATED);
    assert_eq!(w.send("DELETE", &format!("/api/asks/channels/{ch}/tokens/{id}"), Some(&w.adam), Value::Null).await.0, StatusCode::NOT_FOUND);
    // Members (Asks managed by admins only) neither list nor revoke.
    assert_eq!(w.send("GET", &format!("/api/asks/channels/{ch}/tokens"), Some(&w.mia), Value::Null).await.0, StatusCode::FORBIDDEN);

    let events: Vec<(String, String)> = w
        .store
        .with_conn(|c| {
            c.prepare("SELECT type, data FROM audit_events WHERE type LIKE 'asks.token_%' ORDER BY id")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()
        })
        .unwrap();
    let kinds: Vec<&str> = events.iter().map(|e| e.0.as_str()).collect();
    assert_eq!(kinds, ["asks.token_created", "asks.token_created", "asks.token_created", "asks.token_revoked"], "{events:?}");
    assert!(events.iter().all(|e| !e.1.contains("tangent_ask_")), "the secret is never audited");
}

// ---- 6. Only a verified requester is attached to an account, never a guest ---------------------

#[tokio::test]
async fn an_ask_attaches_to_an_account_only_for_a_verified_requester_who_is_not_a_guest() {
    let w = world();
    w.enable_asks();
    let ch = w.channel("#help", "slack", json!([{"team_id": w.tng}]));
    let plain = w.plain_token(&ch).await;

    // Anyone with a token could name Mia's email: the Ask stays unattached and out of her view.
    let (s, body) = w.ask(&plain, json!({"title": "Spoofed", "requester": {"email": "mia@example.com"}})).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    assert!(body["requester_user_id"].is_null(), "{body}");
    let spoofed = body["ask_id"].as_str().unwrap().to_string();
    assert!(w.row(&w.olga, "asks", &spoofed).unwrap()["requester_user_id"].is_null());
    let (_, mine) = w.send("GET", "/api/asks/mine", Some(&w.mia), Value::Null).await;
    assert_eq!(mine["asks"], json!([]), "{mine}");
    // A body cannot claim to be verified.
    let (_, body) = w.ask(&plain, json!({"title": "Claimed", "requester": {"email": "mia@example.com", "verified": true}})).await;
    assert!(body["requester_user_id"].is_null(), "{body}");

    // Through a token that vouches for its requesters, Mia's Ask is hers.
    let vouching = w.token(&w.adam, &ch, true).await;
    let (_, body) = w.ask(&vouching, json!({"title": "Real", "requester": {"email": "mia@example.com"}})).await;
    assert_eq!(body["requester_user_id"], w.mia, "{body}");
    let (_, mine) = w.send("GET", "/api/asks/mine", Some(&w.mia), Value::Null).await;
    assert_eq!(mine["asks"].as_array().unwrap().len(), 1, "{mine}");

    // Guests are never attached, even when verified.
    let (_, body) = w.ask(&vouching, json!({"title": "From a guest", "requester": {"email": "gia@example.com"}})).await;
    assert!(body["requester_user_id"].is_null(), "{body}");
    let ask = body["ask_id"].as_str().unwrap().to_string();
    assert!(w.row(&w.gia, "asks", &ask).is_none(), "the guest gets no Ask row");
}

// ---- 7. An Ask follows its issue's audience ------------------------------------------------------

#[tokio::test]
async fn an_ask_follows_its_issue_and_a_private_ask_stays_with_the_team_and_requester() {
    let w = world();
    w.enable_asks();
    let ch = w.channel("API", "api", json!([{"team_id": w.sec}]));
    w.ok(&w.olga, "team_members", &uid(), "create", json!({"team_id": w.sec, "user_id": w.olga}));
    let (s, body) = w.send("POST", &format!("/api/asks/channels/{ch}/token"), Some(&w.olga), Value::Null).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let token = body["token"].as_str().unwrap().to_string();
    let (s, body) = w.ask(&token, json!({"title": "Laptop stolen", "requester": {"email": "sam@outside.test"}})).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let (ask, issue) = (body["ask_id"].as_str().unwrap().to_string(), body["issue_id"].as_str().unwrap().to_string());
    assert!(w.row(&w.mia, "asks", &ask).is_none());

    // Shared with Mia (not a guest): she sees the issue, and so its Ask card. Gia, a guest it is
    // shared with too, gets the issue without the Ask.
    let since = w.seq();
    w.ok(&w.pia, "issue_shares", &uid(), "create", json!({"issue_id": issue, "user_id": w.mia}));
    w.ok(&w.pia, "issue_shares", &uid(), "create", json!({"issue_id": issue, "user_id": w.gia}));
    assert!(w.row(&w.mia, "issues", &issue).is_some());
    assert!(w.row(&w.mia, "asks", &ask).is_some(), "the Ask follows its issue to Mia");
    assert!(w.last_op(&w.mia, since, "asks", &ask).flatten().is_some(), "and reaches her sync");
    assert!(w.row(&w.gia, "issues", &issue).is_some() && w.row(&w.gia, "asks", &ask).is_none());

    // A private Ask stays with the team and its requester, shared or not.
    w.ok("", "intake_channels", "private-asks", "update", json!({"teams": [{"team_id": w.sec}]}));
    let ptoken = w.token(&w.olga, "private-asks", true).await;
    let (_, body) = w.ask(&ptoken, json!({"title": "Payroll", "requester": {"email": "tom@example.com"}})).await;
    let (pask, pissue) = (body["ask_id"].as_str().unwrap().to_string(), body["issue_id"].as_str().unwrap().to_string());
    w.ok(&w.pia, "issue_shares", &uid(), "create", json!({"issue_id": pissue, "user_id": w.mia}));
    assert!(w.row(&w.mia, "issues", &pissue).is_some());
    assert!(w.row(&w.mia, "asks", &pask).is_none(), "a private Ask is not shared with the issue");
    assert!(w.row(&w.tom, "asks", &pask).is_some() && w.row(&w.pia, "asks", &pask).is_some());
}

// ---- 8. Channels name only the teams and templates a reader sees --------------------------------

#[tokio::test]
async fn channels_hide_teams_and_templates_the_reader_cannot_see_and_keep_them_on_writes() {
    let w = world();
    w.enable_asks();
    let tpl = uid();
    w.ok(&w.pia, "templates", &tpl, "create", json!({"name": "Leave question", "team_id": w.sec, "kind": "standard", "body": "x"}));
    w.ok("", "intake_channels", "private-asks", "update", json!({"teams": [{"team_id": w.sec, "template_ids": [tpl]}], "default_template_id": tpl, "default_team_id": w.sec}));
    let full = w.row(&w.pia, "intake_channels", "private-asks").unwrap();
    assert_eq!(full["teams"][0]["team_id"], w.sec.as_str());
    assert_eq!(full["default_template_id"], tpl.as_str());

    let seen = w.row(&w.mia, "intake_channels", "private-asks").unwrap();
    assert_eq!(seen["teams"], json!([]), "{seen}");
    assert!(seen["default_template_id"].is_null() && seen["default_team_id"].is_null(), "{seen}");
    assert!(!seen.to_string().contains(&w.sec) && !seen.to_string().contains(&tpl), "{seen}");

    // An admin outside SEC edits a channel that also files into SEC: SEC's entry stays.
    let ch = w.channel("API", "api", json!([{"team_id": w.tng}, {"team_id": w.sec, "template_ids": [tpl]}]));
    let adams = w.row(&w.adam, "intake_channels", &ch).unwrap();
    assert_eq!(adams["teams"], json!([{"team_id": w.tng, "template_ids": []}]), "{adams}");
    w.ok(&w.adam, "intake_channels", &ch, "update", json!({"teams": [{"team_id": w.tng, "template_ids": []}, {"team_id": w.ops}]}));
    let stored = w.row(&w.pia, "intake_channels", &ch).unwrap();
    let teams: Vec<&str> = stored["teams"].as_array().unwrap().iter().map(|t| t["team_id"].as_str().unwrap()).collect();
    assert!(teams.contains(&w.sec.as_str()) && teams.contains(&w.ops.as_str()), "{stored}");
    // He still cannot name SEC himself.
    let e = w.err(&w.adam, "intake_channels", &ch, "update", json!({"teams": [{"team_id": w.sec}]}));
    assert!(e.contains("does not exist"), "{e}");
    // Joining SEC brings the full channel to Mia's replica.
    let since = w.seq();
    w.ok(&w.pia, "team_members", &uid(), "create", json!({"team_id": w.sec, "user_id": w.mia}));
    let op = w.last_op(&w.mia, since, "intake_channels", "private-asks").flatten().expect("resent on joining");
    assert_eq!(op["default_template_id"], tpl.as_str());
}

// ---- 9. Upload answers must come through the channel ---------------------------------------------

#[tokio::test]
async fn an_upload_answer_must_be_a_file_this_channel_uploaded() {
    let w = world();
    w.store.set_files_dir(Some(std::env::temp_dir().join(format!("tangent-w17-{}", uuid::Uuid::new_v4().simple()))));
    w.enable_asks();
    let tpl = uid();
    let form = json!([{"id": "photo", "label": "Photo", "type": "upload", "required": true}]);
    w.ok(&w.tom, "templates", &tpl, "create", json!({"name": "Damage", "team_id": w.tng, "kind": "form", "form": form, "title": "Damage report"}));
    let ch = w.channel("#help", "slack", json!([{"team_id": w.tng, "template_ids": [tpl]}]));
    let other = w.channel("#other", "slack", json!([{"team_id": w.tng, "template_ids": [tpl]}]));
    let token = w.plain_token(&ch).await;
    let other_token = w.plain_token(&other).await;

    // Someone's own upload (a private screenshot) cannot be pulled into an Ask by its id.
    let (s, private) = w.send_bytes("/api/files", Some(&w.pia), "image/png", b"\x89PNG secret").await;
    assert_eq!(s, StatusCode::CREATED, "{private}");
    let private = private["id"].as_str().unwrap().to_string();
    let (s, body) = w.ask(&token, json!({"template": tpl, "requester": {"email": "sam@outside.test"}, "fields": {"photo": [private]}})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
    assert!(w.rows(&w.olga, "attachments").iter().all(|a| a["file_id"] != private.as_str()));

    // A file sent through the channel is accepted, by that channel only.
    let (s, up) = w.send_bytes(&format!("/api/asks/{token}/files"), None, "image/png", b"\x89PNG dent").await;
    assert_eq!(s, StatusCode::CREATED, "{up}");
    let file = up["id"].as_str().unwrap().to_string();
    let (s, body) = w.ask(&other_token, json!({"template": tpl, "requester": {"email": "sam@outside.test"}, "fields": {"photo": [file]}})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
    let (s, body) = w.ask(&token, json!({"template": tpl, "requester": {"email": "sam@outside.test"}, "fields": {"photo": [file]}})).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let issue = body["issue_id"].as_str().unwrap();
    assert!(w.rows(&w.olga, "attachments").iter().any(|a| a["issue_id"] == issue && a["file_id"] == file.as_str()));
    assert_eq!(w.send_bytes("/api/asks/tangent_ask_nope/files", None, "image/png", b"x").await.0, StatusCode::NOT_FOUND);
}

// ---- 10. Triage off: the team's default status, at connect time and at intake -------------------

#[tokio::test]
async fn asks_file_into_the_default_status_when_triage_is_off() {
    let w = world();
    w.enable_asks();
    // OPS has triage off; connecting it is fine.
    let ch = uid();
    w.ok(&w.adam, "intake_channels", &ch, "create", json!({"name": "#ops", "kind": "slack", "teams": [{"team_id": w.ops}, {"team_id": w.tng}]}));
    let token = w.plain_token(&ch).await;
    let (s, body) = w.ask(&token, json!({"title": "Disk full", "team": "OPS", "requester": {"email": "sam@outside.test"}})).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let default: String = w.store.with_conn(|c| tangent_server::store::workflow::default_state(c, &w.ops)).unwrap().unwrap();
    let issue = body["issue_id"].as_str().unwrap();
    assert_eq!(w.row(&w.olga, "issues", issue).unwrap()["state_id"], default.as_str());

    // TNG files into triage until its triage is turned off, then into its default status.
    let (_, body) = w.ask(&token, json!({"title": "Printer", "team": "TNG", "requester": {"email": "sam@outside.test"}})).await;
    assert_eq!(w.state_type(body["issue_id"].as_str().unwrap()), "triage");
    w.ok(&w.tom, "teams", &w.tng, "update", json!({"triage_enabled": false}));
    let (s, body) = w.ask(&token, json!({"title": "Scanner", "team": "TNG", "requester": {"email": "sam@outside.test"}})).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let ty = w.state_type(body["issue_id"].as_str().unwrap());
    assert!(ty == "unstarted" || ty == "backlog", "{ty}");
    // Even a triage-type status left on a team whose triage is off is never used.
    w.store
        .with_conn(|c| c.execute("INSERT INTO workflow_states (id, team_id, name, type, color, position) VALUES ('stray', ?1, 'Inbox', 'triage', '#000', -5)", [&w.ops]))
        .unwrap();
    let (_, body) = w.ask(&token, json!({"title": "Fan noise", "team": "OPS", "requester": {"email": "sam@outside.test"}})).await;
    assert_eq!(w.row(&w.olga, "issues", body["issue_id"].as_str().unwrap()).unwrap()["state_id"], default.as_str());
}

// ---- 11. Pages on an initiative follow the initiative ---------------------------------------------

#[tokio::test]
async fn pages_on_an_initiative_follow_its_lead_team() {
    let w = world();
    w.enable_initiatives().await;
    w.ok(&w.pia, "initiatives", "secret", "create", json!({"name": "Secret plan", "lead_team_id": w.sec}));
    w.ok(&w.pia, "documents", "brief", "create", json!({"title": "Threat model", "initiative_id": "secret"}));
    assert!(w.row(&w.pia, "documents", "brief").is_some());
    assert!(w.row(&w.mia, "documents", "brief").is_none(), "a private-led initiative's page stays with its team");
    assert!(w.row(&w.olga, "documents", "brief").is_none());
    let e = w.err(&w.mia, "documents", "brief", "update", json!({"title": "Mine"}));
    assert!(!e.is_empty());

    // An open initiative's page is everyone's but guests'; moving the lead team takes it away.
    w.ok(&w.tom, "initiatives", "open", "create", json!({"name": "Open plan", "lead_team_id": w.tng}));
    w.ok(&w.tom, "documents", "notes", "create", json!({"title": "Notes", "initiative_id": "open"}));
    assert!(w.row(&w.mia, "documents", "notes").is_some());
    assert!(w.row(&w.gus, "documents", "notes").is_none());
    let since = w.seq();
    w.ok(&w.olga, "team_members", &uid(), "create", json!({"team_id": w.sec, "user_id": w.olga}));
    w.ok(&w.olga, "initiatives", "open", "update", json!({"lead_team_id": w.sec}));
    assert!(w.row(&w.mia, "documents", "notes").is_none());
    assert_eq!(w.last_op(&w.mia, since, "documents", "notes"), Some(None), "Mia's replica drops the page");
    // And back.
    let since = w.seq();
    w.ok(&w.olga, "initiatives", "open", "update", json!({"lead_team_id": w.tng}));
    assert!(w.row(&w.mia, "documents", "notes").is_some());
    assert!(matches!(w.last_op(&w.mia, since, "documents", "notes"), Some(Some(_))), "Mia's replica gets the page again");
}

// ---- 12. An initiative's parent_id hides a parent out of sight ------------------------------------

#[tokio::test]
async fn an_initiatives_parent_id_is_hidden_while_its_parent_is_out_of_sight() {
    let w = world();
    w.enable_initiatives().await;
    w.ok(&w.tom, "initiatives", "parent", "create", json!({"name": "Company goals", "lead_team_id": w.tng}));
    w.ok(&w.tom, "initiatives", "child", "create", json!({"name": "Ship the API", "lead_team_id": w.ops, "parent_id": "parent"}));
    assert_eq!(w.row(&w.mia, "initiatives", "child").unwrap()["parent_id"], "parent");

    // The parent's lead team turns private after the link was made: Pia (outside TNG) loses it.
    let since = w.seq();
    w.ok(&w.tom, "teams", &w.tng, "update", json!({"private": true}));
    let child = w.row(&w.pia, "initiatives", "child").expect("the child stays visible");
    assert!(child["parent_id"].is_null(), "{child}");
    assert!(w.row(&w.pia, "initiatives", "parent").is_none());
    let op = w.last_op(&w.pia, since, "initiatives", "child").flatten().expect("her replica is told");
    assert!(op["parent_id"].is_null(), "{op}");
    assert_eq!(w.row(&w.mia, "initiatives", "child").unwrap()["parent_id"], "parent", "TNG members still see it");
    let gql = w.gql(&w.pia, "{ initiative(id: \"child\") { id parentInitiative { id } } }").await;
    assert!(!gql.to_string().contains("\"parent\""), "{gql}");

    // Public again: the link comes back to her replica.
    let since = w.seq();
    w.ok(&w.tom, "teams", &w.tng, "update", json!({"private": false}));
    assert_eq!(w.last_op(&w.pia, since, "initiatives", "child").flatten().unwrap()["parent_id"], "parent");

    // Moving the parent's lead team to a private team hides it the same way, and joining that
    // team shows it again.
    let since = w.seq();
    w.ok(&w.pia, "team_members", &uid(), "create", json!({"team_id": w.sec, "user_id": w.tom}));
    w.ok(&w.tom, "initiatives", "parent", "update", json!({"lead_team_id": w.sec}));
    assert!(w.row(&w.mia, "initiatives", "child").unwrap()["parent_id"].is_null());
    assert!(w.last_op(&w.mia, since, "initiatives", "child").flatten().unwrap()["parent_id"].is_null());
    let since = w.seq();
    w.ok(&w.pia, "team_members", &uid(), "create", json!({"team_id": w.sec, "user_id": w.mia}));
    assert_eq!(w.row(&w.mia, "initiatives", "child").unwrap()["parent_id"], "parent");
    assert_eq!(w.last_op(&w.mia, since, "initiatives", "child").flatten().unwrap()["parent_id"], "parent");
    let _ = &w.gia;
}
