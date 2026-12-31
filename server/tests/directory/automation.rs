//! Automation and no-code platforms (wave 14, package automation-platforms). Each scenario plays
//! the platform's side over HTTP the way its public docs describe its tracker integration:
//! connect (OAuth or a personal API key), subscribe to events (the admin webhook list through
//! GraphQL `webhookCreate`, or a member's REST hook through `/api/hooks`), receive a signed
//! delivery, then call actions back through GraphQL or MCP.
//!
//! The first test covers the REST-hook surface itself (`server/src/compat/rest_hooks.rs`).

use crate::kit::*;
use serde_json::{Value, json};
use tangent_server::compat;

// ---- helpers ------------------------------------------------------------------------------

/// `(status, body)` of a request to `/api/hooks…` with `auth` as the `Authorization` value.
async fn hooks(s: &Server, method: &str, path: &str, auth: &str, body: Option<Value>) -> (u16, Value) {
    let url = format!("{}/api/hooks{path}", s.base);
    let mut req = match method {
        "POST" => s.http.post(url),
        "DELETE" => s.http.delete(url),
        _ => s.http.get(url),
    }
    .header("authorization", auth);
    if let Some(b) = body {
        req = req.header("content-type", "application/json").body(b.to_string());
    }
    let res = req.send().await.unwrap();
    let status = res.status().as_u16();
    (status, body_json(res).await)
}

/// Subscribe a REST hook; it must succeed. Returns `(id, secret)`.
async fn subscribe(s: &Server, auth: &str, body: Value) -> (String, String) {
    let (status, h) = hooks(s, "POST", "", auth, Some(body)).await;
    assert_eq!(status, 201, "{h}");
    (h["id"].as_str().unwrap().to_string(), h["secret"].as_str().unwrap().to_string())
}

/// A workspace member with their own personal API key.
fn member(s: &Server, name: &str, email: &str) -> (String, String) {
    let id = s.store.create_user(name, Some(email), "#336699").unwrap();
    let key = compat::create_personal_key(&s.store, &id, "automation").unwrap();
    (id, key)
}

fn client(s: &Server, auth: &str) -> ApiKeyClient {
    ApiKeyClient { http: s.http.clone(), url: format!("{}/graphql", s.base), auth: auth.to_string() }
}

/// The bare token of an OAuth client (for MCP, which takes `Bearer`).
fn bearer(api: &ApiKeyClient) -> String {
    api.auth.trim_start_matches("Bearer ").to_string()
}

/// `webhookCreate` with these types, for one team or all public teams; `(id, secret)`.
async fn gql_webhook(api: &ApiKeyClient, url: &str, types: &[&str], team: Option<&str>) -> (String, String) {
    let mut input = json!({"url": url, "resourceTypes": types});
    match team {
        Some(t) => input["teamId"] = json!(t),
        None => input["allPublicTeams"] = json!(true),
    }
    let d = api.ok("mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { success webhook { id secret enabled } } }", json!({"i": input})).await;
    assert_eq!(d["webhookCreate"]["success"], true);
    let w = &d["webhookCreate"]["webhook"];
    (w["id"].as_str().unwrap().to_string(), w["secret"].as_str().unwrap().to_string())
}

async fn update_issue(api: &ApiKeyClient, id: &str, input: Value) -> Value {
    let d = api
        .ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success issue { id identifier title priority state { name type } assignee { id } labels { nodes { name } } project { id } } } }", json!({"id": id, "i": input}))
        .await;
    assert_eq!(d["issueUpdate"]["success"], true);
    d["issueUpdate"]["issue"].clone()
}

async fn comment(api: &ApiKeyClient, issue: &str, body: &str) -> Value {
    let d = api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success comment { id body } } }", json!({"i": {"issueId": issue, "body": body}})).await;
    assert_eq!(d["commentCreate"]["success"], true);
    d["commentCreate"]["comment"].clone()
}

async fn create_project(api: &ApiKeyClient, input: Value) -> Value {
    let d = api.ok("mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { success project { id name url state } } }", json!({"i": input})).await;
    assert_eq!(d["projectCreate"]["success"], true);
    d["projectCreate"]["project"].clone()
}

async fn attach(api: &ApiKeyClient, issue: &str, url: &str, title: &str) -> Value {
    let d = api.ok("mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id url title } } }", json!({"i": {"issueId": issue, "url": url, "title": title}})).await;
    assert_eq!(d["attachmentCreate"]["success"], true);
    d["attachmentCreate"]["attachment"].clone()
}

fn types(events: &[Value]) -> Vec<String> {
    events.iter().map(|e| format!("{}.{}", e["type"].as_str().unwrap(), e["action"].as_str().unwrap())).collect()
}

fn names(v: &Value) -> Vec<String> {
    v["nodes"].as_array().into_iter().flatten().filter_map(|n| n["name"].as_str().map(str::to_string)).collect()
}

/// A private team (SEC) Ada belongs to and members outside it cannot see.
fn private_team(s: &Server) -> String {
    let (sec, _) = tangent_server::seed::create_team(&s.store, &s.admin, "SEC", "Security", "#a00").unwrap();
    s.native(&[m("teams", &sec, "update", json!({"private": true}))]);
    sec
}

// ---- the REST-hook surface ------------------------------------------------------------------

/// REST hooks: a member (no admin rights) subscribes, gets only the actions and teams asked for
/// and only what they can see, reads samples in the delivery shape, and unsubscribes.
#[tokio::test]
async fn rest_hooks_subscribe_filter_and_unsubscribe() {
    let s = Server::start().await;
    let (sam, sam_key) = member(&s, "Sam Member", "sam.member@example.com");
    let rx = WebhookReceiver::start().await;

    // Sam connects a platform (OAuth, no `admin` scope). The workspace webhook list needs
    // `admin`, so `webhookCreate` is refused…
    let zap = s.public_oauth_app("Zapier").await.approved_by(&sam_key).authorize_pkce("read,write").await;
    let denied = zap.gql("mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { success } }", json!({"i": {"url": rx.url, "resourceTypes": ["Issue"]}})).await;
    assert_eq!(denied["errors"][0]["extensions"]["type"], "forbidden", "{denied}");
    let sam_key = zap.auth.clone();
    // …but the same connection can subscribe a REST hook. Bad requests get a reason.
    let (st, bad) = hooks(&s, "POST", "", &sam_key, Some(json!({"url": rx.url, "event": "cycle.created"}))).await;
    assert_eq!(st, 400);
    assert!(bad["error"]["message"].as_str().unwrap().contains("unknown event"));
    let (st, _) = hooks(&s, "POST", "", &sam_key, Some(json!({"url": "ftp://x", "event": "issue.created"}))).await;
    assert_eq!(st, 400);
    let (st, _) = hooks(&s, "POST", "", "nope", Some(json!({"url": rx.url, "event": "issue.created"}))).await;
    assert_eq!(st, 401);
    let (new_issue, secret) = subscribe(&s, &sam_key, json!({"url": rx.url, "event": "issue.created", "teamId": "TNG", "label": "Zapier: New issue"})).await;

    let ada = s.api_key();
    let first = ada.create_issue(json!({"teamId": s.team, "title": "First from the API"})).await;
    update_issue(&ada, first["id"].as_str().unwrap(), json!({"title": "First, renamed"})).await;
    let got = rx.verified(&secret, 1).await;
    assert_eq!(rx.settle().await, 1, "the edit is filtered out: only `create` was asked for");
    assert_eq!((got[0]["type"].as_str(), got[0]["action"].as_str()), (Some("Issue"), Some("create")));
    assert_eq!(got[0]["data"]["identifier"], first["identifier"]);
    assert_eq!(got[0]["data"]["team"]["key"], "TNG");

    // A workspace-wide hook sees what Sam sees: not the private team he is not in.
    let rx2 = WebhookReceiver::start().await;
    let (wide, secret2) = subscribe(&s, &sam_key, json!({"url": rx2.url, "resourceTypes": ["Issue", "Comment", "Project", "ProjectUpdate"], "actions": ["create"]})).await;
    let sec = private_team(&s);
    ada.create_issue(json!({"teamId": sec, "title": "Rotate the signing keys"})).await;
    let open = ada.create_issue(json!({"teamId": s.team, "title": "Public work"})).await;
    comment(&ada, open["id"].as_str().unwrap(), "Looking at it").await;
    let project = create_project(&ada, json!({"name": "Launch", "teamIds": [s.team]})).await;
    // Project updates are written in the app (the compat API has no projectUpdateCreate yet).
    s.native(&[m("project_updates", "pu-1", "create", json!({"project_id": project["id"], "health": "on_track", "body": "On track for Friday"}))]);
    let events = rx2.verified(&secret2, 4).await;
    let mut seen = types(&events);
    seen.sort();
    assert_eq!(seen, vec!["Comment.create", "Issue.create", "Project.create", "ProjectUpdate.create"], "nothing from SEC");
    assert!(events.iter().all(|e| e["data"]["title"] != "Rotate the signing keys"));
    assert_eq!(rx2.settle().await, 4);

    // Samples come in the delivery's shape, for a platform's "load sample" step.
    let (st, sample) = hooks(&s, "GET", "/sample?event=issue.created&teamId=TNG", &sam_key, None).await;
    assert_eq!(st, 200, "{sample}");
    let newest = &sample["data"][0];
    assert_eq!(newest["title"], "Public work");
    for k in ["id", "identifier", "title", "url", "team", "state", "labels", "priorityLabel"] {
        assert!(newest.get(k).is_some() && got[0]["data"].get(k).is_some(), "sample and delivery both carry `{k}`");
    }
    let (_, sec_sample) = hooks(&s, "GET", "/sample?event=issue.created", &sam_key, None).await;
    assert!(sec_sample["data"].as_array().unwrap().iter().all(|i| i["title"] != "Rotate the signing keys"));

    // Listed for Sam, and in the admin's webhook list (Settings › API), with its label.
    let (_, mine) = hooks(&s, "GET", "", &sam_key, None).await;
    assert_eq!(mine["hooks"].as_array().unwrap().len(), 2);
    let all = ada.ok("{ webhooks { nodes { id label resourceTypes allPublicTeams followsCreator creator { name } } } }", json!({})).await;
    let listed = all["webhooks"]["nodes"].as_array().unwrap().iter().find(|w| w["label"] == "Zapier: New issue").cloned().unwrap();
    // Settings › Webhooks labels it by whose teams it follows, not "All public teams".
    let wide_listed = all["webhooks"]["nodes"].as_array().unwrap().iter().find(|w| w["id"] == wide).cloned().unwrap();
    assert_eq!((listed["followsCreator"].as_bool(), wide_listed["followsCreator"].as_bool()), (Some(true), Some(true)), "{all}");
    assert_eq!(wide_listed["creator"]["name"], "Sam Member");

    // Someone else cannot remove it; Sam can; after that nothing arrives.
    let (_, other_key) = member(&s, "Other Member", "other@example.com");
    assert_eq!(hooks(&s, "DELETE", &format!("/{new_issue}"), &other_key, None).await.0, 404);
    let kept = rx.settle().await;
    assert_eq!(kept, 2, "the TNG hook got its two new issues and not the SEC one");
    assert_eq!(hooks(&s, "DELETE", &format!("/{new_issue}"), &sam_key, None).await.0, 200);
    assert_eq!(hooks(&s, "DELETE", &format!("/{new_issue}"), &sam_key, None).await.0, 404);
    ada.create_issue(json!({"teamId": s.team, "title": "After unsubscribe"})).await;
    rx2.verified(&secret2, 5).await;
    assert_eq!(rx.settle().await, kept, "the removed hook gets nothing");

    // A suspended subscriber's hook goes quiet; guests cannot subscribe.
    s.store.with_conn(|c| c.execute("UPDATE users SET active = 0 WHERE id = ?1", [&sam])).unwrap();
    ada.create_issue(json!({"teamId": s.team, "title": "While Sam is suspended"})).await;
    assert_eq!(rx2.settle().await, 5);
    let (gus, gus_key) = member(&s, "Gus Guest", "gus@example.com");
    tangent_server::auth::set_role(&s.store, &gus, "guest").unwrap();
    assert_eq!(hooks(&s, "POST", "", &gus_key, Some(json!({"url": rx.url, "event": "issue.created"}))).await.0, 403);
    let _ = wide;
}

/// Wave 14 defect: a REST hook belongs to the credential that made it. Revoking an API key or an
/// OAuth grant, or suspending the subscriber, deletes the hook and stops deliveries; an OAuth
/// refresh keeps it; leaving a private team stops that team's events at once.
#[tokio::test]
async fn rest_hooks_end_with_their_credential() {
    let s = Server::start().await;
    let (sam, sam_key) = member(&s, "Sam Member", "sam.member@example.com");
    let ada = s.api_key();
    let issue_in = |team: String, title: &'static str| {
        let ada = s.api_key();
        async move { ada.create_issue(json!({"teamId": team, "title": title})).await }
    };

    // An API key's hook, and an OAuth connection's hook.
    let rx_key = WebhookReceiver::start().await;
    let (_, key_secret) = subscribe(&s, &sam_key, json!({"url": rx_key.url, "event": "issue.created"})).await;
    let zap = s.public_oauth_app("Zapier").await.approved_by(&sam_key);
    let tokens = zap.authorize_pkce_tokens("read").await;
    let oauth = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
    let rx_oauth = WebhookReceiver::start().await;
    let (_, oauth_secret) = subscribe(&s, &oauth, json!({"url": rx_oauth.url, "event": "issue.created"})).await;
    issue_in(s.team.clone(), "Both hear this").await;
    rx_key.verified(&key_secret, 1).await;
    rx_oauth.verified(&oauth_secret, 1).await;

    // A refresh keeps the OAuth hook: it belongs to the grant, not to one access token.
    let refreshed = zap.refresh(tokens["refresh_token"].as_str().unwrap()).await;
    let oauth = format!("Bearer {}", refreshed["access_token"].as_str().unwrap());
    issue_in(s.team.clone(), "After the refresh").await;
    rx_oauth.verified(&oauth_secret, 2).await;
    rx_key.verified(&key_secret, 2).await;

    // Revoking the API key deletes its hook: nothing more arrives, and it's no longer listed.
    let res = s.http.get(format!("{}/api/api-keys", s.base)).header("authorization", &sam_key).send().await.unwrap();
    let keys = body_json(res).await;
    let key_id = keys["keys"][0]["id"].as_str().unwrap().to_string();
    let res = s.http.delete(format!("{}/api/api-keys/{key_id}", s.base)).header("authorization", &sam_key).send().await.unwrap();
    assert_eq!(res.status(), 200);
    issue_in(s.team.clone(), "After the key is revoked").await;
    rx_oauth.verified(&oauth_secret, 3).await;
    assert_eq!(rx_key.settle().await, 2, "a revoked key's hook delivers nothing");
    let (_, mine) = hooks(&s, "GET", "", &oauth, None).await;
    assert_eq!(mine["hooks"].as_array().unwrap().len(), 1, "only the OAuth hook is left: {mine}");

    // Revoking the OAuth grant (RFC 7009) deletes its hook too.
    let res = s
        .http
        .post(format!("{}/oauth/revoke", s.base))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(serde_urlencoded::to_string([("token", refreshed["access_token"].as_str().unwrap())]).unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    issue_in(s.team.clone(), "After the grant is revoked").await;
    assert_eq!(rx_oauth.settle().await, 3, "a revoked grant's hook delivers nothing");
    let left: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM webhooks WHERE rest_hook = 1", [], |r| r.get(0))).unwrap();
    assert_eq!(left, 0, "both hooks are deleted");

    // A private team: delivered while Sam is in it, not once he leaves.
    let sec = private_team(&s);
    s.native(&[m("team_members", "tm-sam-sec", "create", json!({"team_id": sec, "user_id": sam}))]);
    let sam_key2 = compat::create_personal_key(&s.store, &sam, "second").unwrap();
    let rx_sec = WebhookReceiver::start().await;
    let (_, sec_secret) = subscribe(&s, &sam_key2, json!({"url": rx_sec.url, "event": "issue.created"})).await;
    issue_in(sec.clone(), "Private while Sam is in").await;
    rx_sec.verified(&sec_secret, 1).await;
    s.native(&[m("team_members", "tm-sam-sec", "delete", json!({}))]);
    issue_in(sec.clone(), "Private after Sam left").await;
    issue_in(s.team.clone(), "Public after Sam left").await;
    let got = rx_sec.verified(&sec_secret, 2).await;
    assert_eq!(rx_sec.settle().await, 2);
    assert_eq!(got[1]["data"]["title"], "Public after Sam left");

    // Suspending Sam (Settings › Members) deletes the hook.
    tangent_server::auth::set_role(&s.store, &s.admin, "owner").unwrap();
    let res = s
        .http
        .patch(format!("{}/api/users/{sam}", s.base))
        .header("authorization", format!("Bearer {}", s.token))
        .header("content-type", "application/json")
        .body(json!({"active": false}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200, "{}", body_json(res).await);
    let left: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM webhooks WHERE rest_hook = 1", [], |r| r.get(0))).unwrap();
    assert_eq!(left, 0, "a suspended subscriber's hook is deleted");
    let _ = ada;
}

/// Wave 14 defect: REST hooks have their own quota (25 per person, 500 per workspace) and don't
/// use up the admin webhook list's (50).
#[tokio::test]
async fn rest_hooks_have_their_own_quota() {
    let s = Server::start().await;
    let (sam, sam_key) = member(&s, "Sam Member", "sam.member@example.com");
    // The admin list is one short of full.
    s.store
        .with_conn(|c| -> rusqlite::Result<()> {
            for i in 0..49 {
                c.execute(
                    "INSERT INTO webhooks (id, url, secret, all_public_teams, resource_types, enabled, created_at, updated_at) VALUES (?1, ?2, 's', 1, '[\"Issue\"]', 1, '2026-01-01', '2026-01-01')",
                    rusqlite::params![format!("admin-{i}"), format!("https://admin.example/{i}")],
                )?;
            }
            Ok(())
        })
        .unwrap();
    for i in 0..25 {
        subscribe(&s, &sam_key, json!({"url": format!("https://zap.example/{i}"), "event": "issue.created"})).await;
    }
    let (st, refused) = hooks(&s, "POST", "", &sam_key, Some(json!({"url": "https://zap.example/26", "event": "issue.created"}))).await;
    assert_eq!(st, 400);
    assert!(refused["error"]["message"].as_str().unwrap().contains("at most 25"), "{refused}");
    // Sam's 25 hooks don't take the admin's last slot.
    gql_webhook(&s.api_key(), "https://admin.example/last", &["Issue"], None).await;

    // The workspace cap counts everyone's REST hooks.
    let hash: String = s.store.with_conn(|c| c.query_row("SELECT token_hash FROM tokens WHERE user_id = ?1", [&sam], |r| r.get(0))).unwrap();
    s.store
        .with_conn(|c| -> rusqlite::Result<()> {
            for i in 25..500 {
                c.execute(
                    "INSERT INTO webhooks (id, url, secret, all_public_teams, resource_types, enabled, creator_id, created_at, updated_at, rest_hook, credential) VALUES (?1, ?2, 's', 1, '[\"Issue\"]', 1, ?3, '2026-01-01', '2026-01-01', 1, ?4)",
                    rusqlite::params![format!("rest-{i}"), format!("https://zap.example/{i}"), s.sam, format!("key:{hash}")],
                )?;
            }
            Ok(())
        })
        .unwrap();
    let (_, other_key) = member(&s, "Other Member", "other@example.com");
    let (st, refused) = hooks(&s, "POST", "", &other_key, Some(json!({"url": "https://zap.example/other", "event": "issue.created"}))).await;
    assert_eq!(st, 400);
    assert!(refused["error"]["message"].as_str().unwrap().contains("at most 500"), "{refused}");
}

/// Wave 14 defect: the Zapier "Create issue" help text named a mention format nothing parsed.
/// The help now gives the mention syntax, which the API turns into real mentions: `@Name` and
/// `@handle` (the start of the email) in a description or comment notify the person.
#[tokio::test]
async fn zapier_mention_help_matches_what_the_api_takes() {
    let help = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../integrations/zapier/creates/index.js")).unwrap();
    assert!(help.contains("`@Sam Lee`") && help.contains("`@sam`"), "the help text gives the mention syntax");
    let s = Server::start().await;
    s.native(&[m("team_members", "tm-sam", "create", json!({"team_id": s.team, "user_id": s.sam}))]);
    let zap = s.public_oauth_app("Zapier").await.authorize_pkce("read,write").await;
    // Exactly what the help text shows, as the Zapier action sends it.
    let issue = zap.create_issue(json!({"teamId": s.team, "title": "From a Zap", "description": "Please look, @Sam Lee. And `@sam` in code stays code."})).await;
    let mention = format!("[@Sam Lee](tangent://user/{})", s.sam);
    assert_eq!(issue["description"], format!("Please look, {mention}. And `@sam` in code stays code."));
    let notified = |kind: &str| s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM notifications WHERE user_id = ?1 AND kind = ?2", [&s.sam, kind], |r| r.get::<_, i64>(0)).unwrap());
    assert_eq!(notified("mention"), 1, "Sam is notified of the mention");
    let c = comment(&zap, issue["id"].as_str().unwrap(), "@sam can you take this?").await;
    assert_eq!(c["body"], format!("{mention} can you take this?"));
    assert_eq!(notified("mention"), 2);
}

// ---- DIR rows -------------------------------------------------------------------------------

/// DIR-158 n8n: its trigger node and its action node. The credential is OAuth with the
/// admin scope the trigger needs. Activating a workflow checks for its webhook, creates it for
/// one team and the chosen resources, and deactivating deletes it; the node then gets, updates,
/// comments on, lists and deletes issues.
#[tokio::test]
async fn dir_158_n8n_trigger_and_issue_node() {
    let s = Server::start().await;
    let api = s.oauth_app("n8n").await.authorize_confidential("read,write,issues:create,admin").await;
    let rx = WebhookReceiver::start().await;
    // checkExists, then create.
    let d = api.ok("{ webhooks { nodes { id url enabled } } }", json!({})).await;
    assert!(!d["webhooks"]["nodes"].as_array().unwrap().iter().any(|w| w["url"] == rx.url));
    let (hook, secret) = gql_webhook(&api, &rx.url, &["Issue", "Comment"], Some(&s.team)).await;
    let d = api.ok("{ webhooks { nodes { id url enabled team { key } } } }", json!({})).await;
    assert!(d["webhooks"]["nodes"].as_array().unwrap().iter().any(|w| w["id"] == hook.as_str() && w["enabled"] == true && w["team"]["key"] == "TNG"));

    // Someone files an issue; the trigger fires with a signed event.
    let filed = s.api_key().create_issue(json!({"teamId": s.team, "title": "Checkout button misaligned", "priority": 3})).await;
    let ev = rx.verified(&secret, 1).await;
    assert_eq!(types(&ev), vec!["Issue.create"]);
    let id = ev[0]["data"]["id"].as_str().unwrap().to_string();
    assert_eq!(id, filed["id"].as_str().unwrap());

    // The action node: Get, Update, Add Comment, Get Many (paged), Delete.
    let got = api.ok("query($id: String!) { issue(id: $id) { id identifier title priority state { name } } }", json!({"id": id})).await;
    assert_eq!(got["issue"]["title"], "Checkout button misaligned");
    let upd = update_issue(&api, &id, json!({"stateId": s.state("started"), "priority": 2})).await;
    assert_eq!((upd["state"]["type"].as_str(), upd["priority"].as_i64()), (Some("started"), Some(2)));
    comment(&api, &id, "Picked up by the n8n workflow").await;
    let ev = rx.verified(&secret, 3).await;
    assert_eq!(types(&ev), vec!["Issue.create", "Issue.update", "Comment.create"]);
    assert_eq!(ev[1]["updatedFrom"]["priority"], 3);
    for i in 0..4 {
        api.create_issue(json!({"teamId": s.team, "title": format!("Batch {i}")})).await;
    }
    let mut cursor: Option<String> = None;
    let mut all = Vec::new();
    loop {
        let d = api.ok("query($after: String) { issues(first: 2, after: $after) { nodes { id } pageInfo { hasNextPage endCursor } } }", json!({"after": cursor})).await;
        all.extend(d["issues"]["nodes"].as_array().unwrap().clone());
        if d["issues"]["pageInfo"]["hasNextPage"] != true {
            break;
        }
        cursor = d["issues"]["pageInfo"]["endCursor"].as_str().map(str::to_string);
    }
    assert_eq!(all.len(), 5, "Get Many with Return All walks every page");
    let d = api.ok("mutation($id: String!) { issueDelete(id: $id) { success } }", json!({"id": id})).await;
    assert_eq!(d["issueDelete"]["success"], true);
    let before = rx.verified(&secret, 8).await.len();
    // Deactivate: the node deletes its webhook and hears nothing more.
    let d = api.ok("mutation($id: String!) { webhookDelete(id: $id) { success } }", json!({"id": hook})).await;
    assert_eq!(d["webhookDelete"]["success"], true);
    s.api_key().create_issue(json!({"teamId": s.team, "title": "After deactivation"})).await;
    assert_eq!(rx.settle().await, before);
}

/// DIR-166 Make: an OAuth connection, the instant "Watch Issues" trigger (a webhook for all
/// public teams), a scenario filter on priority, then "Update an Issue", "Create a Comment",
/// "Search Issues" and "Make an API Call" (any GraphQL query) modules.
#[tokio::test]
async fn dir_166_make_watch_issues_scenario() {
    let s = Server::start().await;
    let api = s.oauth_app("Make").await.authorize_confidential("read,write,admin").await;
    let rx = WebhookReceiver::start().await;
    let (_, secret) = gql_webhook(&api, &rx.url, &["Issue"], None).await;

    let ada = s.api_key();
    ada.create_issue(json!({"teamId": s.team, "title": "Payments are failing", "priority": 1})).await;
    ada.create_issue(json!({"teamId": s.team, "title": "Typo on the pricing page", "priority": 4})).await;
    let events = rx.verified(&secret, 2).await;
    // Filter: only urgent new issues route on.
    for e in events.iter().filter(|e| e["action"] == "create" && e["data"]["priority"] == 1) {
        let id = e["data"]["id"].as_str().unwrap();
        update_issue(&api, id, json!({"labelIds": ["bug"], "assigneeId": s.admin})).await;
        comment(&api, id, "Escalated by the Make scenario: paged on-call.").await;
    }
    let urgent = api.issues(json!({"priority": {"eq": 1}})).await;
    assert_eq!(urgent.len(), 1);
    assert_eq!(urgent[0]["labels"]["nodes"][0]["name"], "Bug");
    let low = api.issues(json!({"priority": {"eq": 4}})).await;
    assert!(low[0]["labels"]["nodes"].as_array().unwrap().is_empty(), "the filter stopped the low-priority bundle");
    assert_eq!(s.comments(urgent[0]["id"].as_str().unwrap()), vec!["Escalated by the Make scenario: paged on-call."]);
    // Search Issues.
    assert_eq!(api.find_issues("pricing").await.len(), 1);
    // Make an API Call: a raw GraphQL body.
    let teams = api.ok("query { teams { nodes { key name } } viewer { email } }", json!({})).await;
    assert_eq!(teams["teams"]["nodes"][0]["key"], "TNG");
    assert_eq!(teams["viewer"]["email"], "ada@example.com");
    // The scenario's own update came back as an event too (Make ignores it by filter).
    let all = rx.verified(&secret, 3).await;
    assert!(types(&all).contains(&"Issue.update".to_string()));
}

/// DIR-147 Pipedream: OAuth through Pipedream's connected accounts. The "New Issue Created
/// (Instant)" and "Issue Updated (Instant)" sources register a team webhook and filter by
/// action; the workflow then uses Get Teams, Create Issue, Search Issues, Get Issue and Update
/// Issue.
#[tokio::test]
async fn dir_147_pipedream_instant_sources_and_actions() {
    let s = Server::start().await;
    let (ops, _) = tangent_server::seed::create_team(&s.store, &s.admin, "OPS", "Operations", "#0a0").unwrap();
    let api = s.oauth_app("Pipedream").await.authorize_confidential("read,write,admin").await;
    // Get Teams feeds the source's team prop.
    let d = api.ok("{ teams { nodes { id key } } }", json!({})).await;
    let tng = d["teams"]["nodes"].as_array().unwrap().iter().find(|t| t["key"] == "TNG").unwrap()["id"].as_str().unwrap().to_string();
    let rx = WebhookReceiver::start().await;
    let (_, secret) = gql_webhook(&api, &rx.url, &["Issue"], Some(&tng)).await;

    let made = api.create_issue(json!({"teamId": tng, "title": "Deploy to staging fails", "description": "From a Pipedream workflow"})).await;
    s.api_key().create_issue(json!({"teamId": ops, "title": "Order more laptops"})).await;
    update_issue(&api, made["id"].as_str().unwrap(), json!({"stateId": s.state("completed")})).await;
    let events = rx.verified(&secret, 2).await;
    assert_eq!(rx.settle().await, 2, "the OPS issue is outside the source's team");
    let created: Vec<&Value> = events.iter().filter(|e| e["action"] == "create").collect();
    let updated: Vec<&Value> = events.iter().filter(|e| e["action"] == "update").collect();
    assert_eq!((created.len(), updated.len()), (1, 1));
    assert_eq!(updated[0]["data"]["state"]["type"], "completed");
    assert!(updated[0]["updatedFrom"]["stateId"].is_string());

    // Search Issues and Get Issue.
    let d = api.ok("query($t: String!) { searchIssues(term: $t) { nodes { id identifier title } } }", json!({"t": "staging"})).await;
    assert_eq!(d["searchIssues"]["nodes"][0]["identifier"], made["identifier"]);
    let d = api.ok("query($id: String!) { issue(id: $id) { title description state { type } team { key } } }", json!({"id": made["identifier"]})).await;
    assert_eq!((d["issue"]["state"]["type"].as_str(), d["issue"]["team"]["key"].as_str()), (Some("completed"), Some("TNG")));
}

/// DIR-089 Retool: a GraphQL resource. A shared personal API key powers the support
/// tool (create with context from another system, update an existing issue) and a dashboard
/// (issues over time by state); an OAuth resource makes each user inherit their own access.
#[tokio::test]
async fn dir_089_retool_graphql_resource() {
    let s = Server::start().await;
    let shared = s.api_key();
    // Create an issue with context pulled from an incident tool.
    let incident = json!({"id": "PD-4412", "service": "billing-api", "summary": "p95 latency over 2s", "url": "https://pagerduty.example/incidents/PD-4412"});
    let made = shared
        .create_issue(json!({"teamId": s.team, "title": format!("[{}] {}", incident["service"].as_str().unwrap(), incident["summary"].as_str().unwrap()), "description": format!("Incident {} — {}", incident["id"].as_str().unwrap(), incident["url"].as_str().unwrap()), "priority": 1}))
        .await;
    // Update from support tooling.
    let upd = update_issue(&shared, made["id"].as_str().unwrap(), json!({"assigneeId": s.sam, "stateId": s.state("started")})).await;
    assert_eq!(upd["assignee"]["id"], json!(s.sam));
    shared.create_issue(json!({"teamId": s.team, "title": "Older request"})).await;
    // Dashboard query: issues created since a date, counted by state type.
    let d = shared.ok("query($f: IssueFilter) { issues(filter: $f, first: 100, orderBy: createdAt) { nodes { createdAt state { type } } } }", json!({"f": {"createdAt": {"gte": "2000-01-01T00:00:00Z"}}})).await;
    let nodes = d["issues"]["nodes"].as_array().unwrap();
    let started = nodes.iter().filter(|n| n["state"]["type"] == "started").count();
    assert_eq!((nodes.len(), started), (2, 1));

    // OAuth resource: Sam's own grant sees what Sam sees, not the private team.
    let sec = private_team(&s);
    shared.create_issue(json!({"teamId": sec, "title": "Pen-test findings"})).await;
    let (_, sam_key) = member(&s, "Sam Support", "sam.support@example.com");
    let per_user = s.public_oauth_app("Retool").await.approved_by(&sam_key).authorize_confidential("read,write").await;
    let mine = per_user.issues(json!({})).await;
    assert_eq!(mine.len(), 2);
    assert!(mine.iter().all(|i| i["title"] != "Pen-test findings"));
    assert_eq!(shared.issues(json!({})).await.len(), 3, "the shared admin key sees all three");
}

/// DIR-127 AgentTeams: an AI employee with its own account approves access (OAuth with PKCE)
/// and subscribes to issue and comment events with a REST hook. It files issues from a chat
/// report, picks up issues assigned to it, answers comments, archives a duplicate, attaches the
/// customer ticket, creates and updates a project, and posts a cycle summary.
#[tokio::test]
async fn dir_127_agentteams_ai_employee() {
    let s = Server::start().await;
    let (riley, riley_key) = member(&s, "Riley (AgentTeams)", "riley@agents.example");
    let api = s.public_oauth_app("AgentTeams").await.approved_by(&riley_key).authorize_pkce("read,write").await;
    let rx = WebhookReceiver::start().await;
    let (_, secret) = subscribe(&s, &api.auth, json!({"url": rx.url, "resourceTypes": ["Issue", "Comment"], "label": "AgentTeams: Riley"})).await;
    let sec = private_team(&s);

    // A bug report in a chat channel becomes an issue with repro steps.
    let report = "Export to CSV hangs for big workspaces. Steps: 1) open Reports 2) Export 3) spinner forever";
    let filed = api.create_issue(json!({"teamId": s.team, "title": "Export to CSV hangs on large workspaces", "description": format!("Reported in #support:\n\n{report}"), "labelIds": ["bug"], "priority": 2})).await;
    assert_eq!(s.issue(filed["identifier"].as_str().unwrap())["creator_id"], json!(riley));

    // Ada assigns an issue to Riley; the hook tells Riley, who starts it and comments.
    let ada = s.api_key();
    let task = ada.create_issue(json!({"teamId": s.team, "title": "Triage the weekend backlog"})).await;
    ada.create_issue(json!({"teamId": sec, "title": "Private incident"})).await;
    update_issue(&ada, task["id"].as_str().unwrap(), json!({"assigneeId": riley})).await;
    let events = rx.verified(&secret, 3).await;
    let assigned = events.iter().find(|e| e["action"] == "update" && e["data"]["assigneeId"] == json!(riley)).expect("the assignment event");
    assert!(assigned["updatedFrom"].get("assigneeId").is_some());
    assert!(events.iter().all(|e| e["data"]["title"] != "Private incident"), "the hook only carries what Riley can see");
    let id = assigned["data"]["id"].as_str().unwrap();
    update_issue(&api, id, json!({"stateId": s.state("started")})).await;
    comment(&api, id, "On it: sorting by severity first.").await;

    // A person comments; Riley hears it and replies in the thread.
    let c = comment(&ada, id, "Please prioritise anything from enterprise accounts").await;
    let events = rx.verified(&secret, 6).await;
    assert!(events.iter().any(|e| e["type"] == "Comment" && e["data"]["id"] == c["id"]));
    let d = api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success comment { parent { id } } } }", json!({"i": {"issueId": id, "body": "Will do.", "parentId": c["id"]}})).await;
    assert_eq!(d["commentCreate"]["comment"]["parent"]["id"], c["id"]);

    // Archive a duplicate, attach the customer ticket.
    let dup = api.create_issue(json!({"teamId": s.team, "title": "CSV export stuck (dup)"})).await;
    let d = api.ok("mutation($id: String!) { issueArchive(id: $id) { success } }", json!({"id": dup["id"]})).await;
    assert_eq!(d["issueArchive"]["success"], true);
    attach(&api, filed["id"].as_str().unwrap(), "https://help.example/tickets/88123", "Ticket #88123").await;
    assert_eq!(s.attachments(filed["id"].as_str().unwrap()).len(), 1);

    // Create and update a project; a cycle summary from what it can read.
    let p = create_project(&api, json!({"name": "Export reliability", "teamIds": [s.team]})).await;
    let d = api.ok("mutation($id: String!, $i: ProjectUpdateInput!) { projectUpdate(id: $id, input: $i) { success project { description } } }", json!({"id": p["id"], "i": {"description": "Fix the hangs and add progress"}})).await;
    assert_eq!(d["projectUpdate"]["project"]["description"], "Fix the hangs and add progress");
    let open = api.issues(json!({"state": {"type": {"nin": ["completed", "canceled"]}}})).await;
    let started: Vec<&Value> = open.iter().filter(|i| i["state"]["type"] == "started").collect();
    let summary = format!("Moved: {}. Open: {}.", started.iter().map(|i| i["identifier"].as_str().unwrap()).collect::<Vec<_>>().join(", "), open.len());
    comment(&api, filed["id"].as_str().unwrap(), &summary).await;
    assert!(summary.starts_with(&format!("Moved: {}.", task["identifier"].as_str().unwrap())));
}

/// DIR-134 viaSocket: OAuth at the API level. Create and update projects and issues, look them up
/// by id, and run a flow when a project changes (REST hook on project updates).
#[tokio::test]
async fn dir_134_viasocket_projects_and_issues() {
    let s = Server::start().await;
    let api = s.oauth_app("viaSocket").await.authorize_confidential("read,write").await;
    let rx = WebhookReceiver::start().await;
    let (_, secret) = subscribe(&s, &api.auth, json!({"url": rx.url, "event": "project.updated"})).await;

    let p = create_project(&api, json!({"name": "Partner portal", "teamIds": [s.team], "description": "From viaSocket"})).await;
    let d = api.ok("mutation($id: String!, $i: ProjectUpdateInput!) { projectUpdate(id: $id, input: $i) { success project { name state } } }", json!({"id": p["id"], "i": {"name": "Partner portal v2", "statusId": "started"}})).await;
    assert_eq!(d["projectUpdate"]["project"]["name"], "Partner portal v2");
    let ev = rx.verified(&secret, 1).await;
    assert_eq!(types(&ev), vec!["Project.update"], "the create was not asked for");
    assert_eq!(ev[0]["updatedFrom"]["name"], "Partner portal");

    let issue = api.create_issue(json!({"teamId": s.team, "title": "Invite flow for partners", "projectId": p["id"]})).await;
    let upd = update_issue(&api, issue["id"].as_str().unwrap(), json!({"title": "Invite flow for partners (SSO)", "priority": 2})).await;
    assert_eq!(upd["project"]["id"], p["id"]);
    // Look up by id.
    let d = api.ok("query($i: String!, $p: String!) { issue(id: $i) { title priority } project(id: $p) { name issues { nodes { identifier } } } }", json!({"i": issue["id"], "p": p["id"]})).await;
    assert_eq!(d["issue"]["title"], "Invite flow for partners (SSO)");
    assert_eq!(d["project"]["issues"]["nodes"][0]["identifier"], issue["identifier"]);
}

/// DIR-136 Trigger.dev: background jobs in your own code. A personal API key; a webhook trigger
/// whose deliveries the job verifies (signature and timestamp) before running; the job creates
/// and updates issues, a project and a cycle; a scheduled job runs on its own clock.
#[tokio::test]
async fn dir_136_trigger_dev_background_jobs() {
    let s = Server::start().await;
    let api = s.api_key();
    let rx = WebhookReceiver::start().await;
    let (_, secret) = gql_webhook(&api, &rx.url, &["Issue", "Project"], None).await;

    // Scheduled job: open the week's cycle.
    let d = api
        .ok("mutation($i: CycleCreateInput!) { cycleCreate(input: $i) { success cycle { id number } } }", json!({"i": {"teamId": s.team, "name": "Week 50", "startsAt": "2026-12-07T00:00:00Z", "endsAt": "2026-12-14T00:00:00Z"}}))
        .await;
    let cycle = d["cycleCreate"]["cycle"]["id"].as_str().unwrap().to_string();

    // Event job: every new bug goes into the cycle and a "Bug bash" project.
    let bug = s.api_key().create_issue(json!({"teamId": s.team, "title": "Crash when saving drafts", "labelIds": ["bug"]})).await;
    let ev = rx.verified(&secret, 1).await;
    assert_eq!(compat::webhooks::sign(&secret, &serde_json::to_vec(&ev[0]).unwrap()).len(), 64);
    let wrong = compat::webhooks::sign("not-the-secret", b"{}");
    assert_ne!(wrong, compat::webhooks::sign(&secret, b"{}"), "a forged signature does not verify");
    let labels: Vec<&str> = ev[0]["data"]["labels"].as_array().unwrap().iter().filter_map(|l| l["name"].as_str()).collect();
    assert_eq!(labels, vec!["Bug"]);
    let project = create_project(&api, json!({"name": "Bug bash", "teamIds": [s.team]})).await;
    update_issue(&api, bug["id"].as_str().unwrap(), json!({"cycleId": cycle, "projectId": project["id"]})).await;
    let row = s.issue(bug["identifier"].as_str().unwrap());
    assert_eq!((row["cycle_id"].as_str(), row["project_id"].as_str()), (Some(cycle.as_str()), project["id"].as_str()));
    let ev = rx.verified(&secret, 3).await;
    assert_eq!(types(&ev), vec!["Issue.create", "Project.create", "Issue.update"]);
}

/// DIR-141 Integrately: an OAuth connection; a "New issue" trigger (REST hook) runs a one-click
/// automation; actions create, search, update and comment on issues.
#[tokio::test]
async fn dir_141_integrately_create_search_update() {
    let s = Server::start().await;
    let api = s.oauth_app("Integrately").await.authorize_confidential("read,write").await;
    let rx = WebhookReceiver::start().await;
    let (_, secret) = subscribe(&s, &api.auth, json!({"url": rx.url, "event": "issue.created", "teamId": "TNG"})).await;
    // A Notion database row reported a bug: create the issue.
    let row = json!({"page": "notion-77", "Name": "Calendar sync drops events", "Reporter": "lee@customer.test"});
    let made = api.create_issue(json!({"teamId": s.team, "title": row["Name"], "description": format!("Reported by {} (notion page {})", row["Reporter"].as_str().unwrap(), row["page"].as_str().unwrap())})).await;
    let ev = rx.verified(&secret, 1).await;
    assert_eq!(ev[0]["data"]["identifier"], made["identifier"]);
    // Search (find before create), update, comment.
    let found = api.find_issues("calendar sync").await;
    assert_eq!(found.len(), 1);
    update_issue(&api, found[0]["id"].as_str().unwrap(), json!({"priority": 2, "labelIds": ["bug"]})).await;
    comment(&api, found[0]["id"].as_str().unwrap(), "Synced from Notion").await;
    assert_eq!(s.comments(made["id"].as_str().unwrap()), vec!["Synced from Notion"]);
    assert_eq!(rx.settle().await, 1, "only creates were asked for");
}

/// DIR-143 Monkedo: automations start manually, on a schedule, from a webhook or from an email,
/// and route data from other apps into the tracker; a trigger on new issues sends them back out.
#[tokio::test]
async fn dir_143_monkedo_routes_apps_into_the_tracker() {
    let s = Server::start().await;
    let api = s.api_key();
    let rx = WebhookReceiver::start().await;
    let (_, secret) = subscribe(&s, &api.auth, json!({"url": rx.url, "event": "issue.created"})).await;
    let inputs = [
        ("webhook", json!({"source": "Typeform", "id": "tf-1", "title": "Form: cannot reset password"})),
        ("schedule", json!({"source": "Google Sheets", "id": "row-12", "title": "Sheet: renew the SSL certificate"})),
        ("email", json!({"source": "Gmail", "id": "msg-9", "title": "Email: invoice address wrong"})),
        ("manual", json!({"source": "Run now", "id": "run-1", "title": "Manual: audit admin list"})),
    ];
    for _run in 0..2 {
        for (trigger, item) in &inputs {
            let marker = format!("monkedo-item: {}", item["id"].as_str().unwrap());
            api.upsert_by_marker(&marker, json!({"teamId": s.team, "title": item["title"], "description": format!("Via {} ({trigger} trigger)\n\n{marker}", item["source"].as_str().unwrap())})).await;
        }
    }
    let issues = api.issues(json!({"description": {"contains": "monkedo-item:"}})).await;
    assert_eq!(issues.len(), 4, "a rerun routes nothing twice");
    let ev = rx.verified(&secret, 4).await;
    assert_eq!(rx.settle().await, 4);
    // The outbound leg: each new issue becomes a chat message.
    let posts: Vec<String> = ev.iter().map(|e| format!("New {}: {}", e["data"]["identifier"].as_str().unwrap(), e["data"]["title"].as_str().unwrap())).collect();
    assert!(posts.iter().any(|p| p.ends_with("Email: invoice address wrong")));
}

/// DIR-146 Latenode: an OAuth connection, a REST hook on issue updates for one team, and a
/// JavaScript step that reacts when an issue is completed; a scheduled run lists issues due.
#[tokio::test]
async fn dir_146_latenode_low_code_workflow() {
    let s = Server::start().await;
    let api = s.oauth_app("Latenode").await.authorize_pkce("read,write").await;
    let rx = WebhookReceiver::start().await;
    let (_, secret) = subscribe(&s, &api.auth, json!({"url": rx.url, "event": "issue.updated", "teamId": "TNG"})).await;
    let ada = s.api_key();
    let a = ada.create_issue(json!({"teamId": s.team, "title": "Ship onboarding emails", "dueDate": "2026-12-09"})).await;
    let b = ada.create_issue(json!({"teamId": s.team, "title": "Write the changelog", "dueDate": "2026-12-20"})).await;
    update_issue(&ada, a["id"].as_str().unwrap(), json!({"stateId": s.state("completed")})).await;
    update_issue(&ada, b["id"].as_str().unwrap(), json!({"title": "Write the December changelog"})).await;
    let ev = rx.verified(&secret, 2).await;
    assert_eq!(types(&ev), vec!["Issue.update", "Issue.update"], "creates are filtered out");
    // The JavaScript node: comment only on completions.
    for e in ev.iter().filter(|e| e["data"]["state"]["type"] == "completed" && e["updatedFrom"].get("stateId").is_some()) {
        comment(&api, e["data"]["id"].as_str().unwrap(), "Shipped — announced in #releases").await;
    }
    assert_eq!(s.comments(a["id"].as_str().unwrap()).len(), 1);
    assert!(s.comments(b["id"].as_str().unwrap()).is_empty());
    // Scheduled run: issues due on a day.
    let due = api.issues(json!({"dueDate": {"lte": "2026-12-10"}})).await;
    assert_eq!(due.len(), 1);
}

/// DIR-149 SureTriggers: "New issue created" (REST hook over OAuth) creates a task in a to-do app
/// and a database row elsewhere, then links them back on the issue as attachments.
#[tokio::test]
async fn dir_149_suretriggers_new_issue_to_apps() {
    let s = Server::start().await;
    let api = s.oauth_app("SureTriggers").await.authorize_confidential("read,write").await;
    let rx = WebhookReceiver::start().await;
    let (_, secret) = subscribe(&s, &api.auth, json!({"url": rx.url, "event": "issue.created"})).await;
    let made = s.api_key().create_issue(json!({"teamId": s.team, "title": "Prepare the Q1 roadmap review"})).await;
    let ev = rx.verified(&secret, 1).await;
    // The apps on the other side (fixtures): a to-do task and a database row.
    let todo = json!({"id": "td-501", "content": ev[0]["data"]["title"], "url": "https://todo.example/task/td-501"});
    let row = json!({"id": "db-77", "url": "https://notes.example/db/roadmap/db-77"});
    attach(&api, ev[0]["data"]["id"].as_str().unwrap(), todo["url"].as_str().unwrap(), "To-do task").await;
    attach(&api, ev[0]["data"]["id"].as_str().unwrap(), row["url"].as_str().unwrap(), "Database row").await;
    let links: Vec<String> = s.attachments(made["id"].as_str().unwrap()).iter().map(|a| a["url"].as_str().unwrap().to_string()).collect();
    assert_eq!(links, vec!["https://todo.example/task/td-501", "https://notes.example/db/roadmap/db-77"]);
    assert_eq!(todo["content"], "Prepare the Q1 roadmap review");
}

/// DIR-159 Jet Admin: a no-code internal app over issues, projects and cycles: paged and
/// filtered lists, a status change and a create form.
#[tokio::test]
async fn dir_159_jet_admin_internal_app() {
    let s = Server::start().await;
    let api = s.api_key();
    for t in ["Refund request", "Bulk edit users", "Audit export"] {
        api.create_issue(json!({"teamId": s.team, "title": t})).await;
    }
    create_project(&api, json!({"name": "Back office", "teamIds": [s.team]})).await;
    api.ok("mutation($i: CycleCreateInput!) { cycleCreate(input: $i) { success } }", json!({"i": {"teamId": s.team, "startsAt": "2026-12-07T00:00:00Z", "endsAt": "2026-12-21T00:00:00Z"}})).await;
    // Table component: two rows per page.
    let p1 = api.ok("{ issues(first: 2, orderBy: createdAt) { nodes { identifier } pageInfo { hasNextPage endCursor } } }", json!({})).await;
    assert_eq!(p1["issues"]["nodes"].as_array().unwrap().len(), 2);
    let p2 = api.ok("query($a: String) { issues(first: 2, after: $a, orderBy: createdAt) { nodes { identifier } pageInfo { hasNextPage } } }", json!({"a": p1["issues"]["pageInfo"]["endCursor"]})).await;
    assert_eq!((p2["issues"]["nodes"].as_array().unwrap().len(), p2["issues"]["pageInfo"]["hasNextPage"].as_bool()), (1, Some(false)));
    let d = api.ok("{ projects { nodes { name } } cycles { nodes { number startsAt } } workflowStates { nodes { id name type } } }", json!({})).await;
    assert_eq!(names(&d["projects"]), vec!["Back office"]);
    assert_eq!(d["cycles"]["nodes"].as_array().unwrap().len(), 1);
    // Status button and create form.
    let refund = api.find_issues("Refund").await;
    update_issue(&api, refund[0]["id"].as_str().unwrap(), json!({"stateId": s.state("completed")})).await;
    let done = api.issues(json!({"state": {"type": {"eq": "completed"}}})).await;
    assert_eq!(done[0]["title"], "Refund request");
    api.create_issue(json!({"teamId": s.team, "title": "From the Jet form", "priority": 3})).await;
    assert_eq!(api.issues(json!({})).await.len(), 4);
}

/// DIR-167 Lindy: an AI assistant's actions after a spreadsheet trigger: Create Issue (fields
/// filled by AI), Get Issue by ID and by Title, Get Projects, Get Statuses, Get Teams and Get
/// User by Name; the issue link goes back to the sheet.
#[tokio::test]
async fn dir_167_lindy_assistant_actions() {
    let s = Server::start().await;
    let api = s.oauth_app("Lindy").await.authorize_pkce("read,write").await;
    create_project(&api, json!({"name": "Mobile app", "teamIds": [s.team]})).await;
    let d = api.ok("{ teams { nodes { id key } } workflowStates { nodes { name type } } projects { nodes { id name } } }", json!({})).await;
    assert_eq!(d["teams"]["nodes"][0]["key"], "TNG");
    assert!(d["workflowStates"]["nodes"].as_array().unwrap().iter().any(|st| st["type"] == "backlog"));
    let project = d["projects"]["nodes"][0]["id"].as_str().unwrap().to_string();
    let u = api.ok("query($f: UserFilter) { users(filter: $f) { nodes { id name } } }", json!({"f": {"name": {"containsIgnoreCase": "sam"}}})).await;
    assert_eq!(u["users"]["nodes"][0]["name"], "Sam Lee");
    let sam = u["users"]["nodes"][0]["id"].as_str().unwrap().to_string();
    // A new sheet row; the AI writes title and description.
    let row = json!({"row": 14, "request": "App crashes when I rotate my phone on the login screen"});
    let made = api.create_issue(json!({"teamId": s.team, "title": "Crash on rotation at login", "description": format!("From sheet row {}: {}", row["row"], row["request"].as_str().unwrap()), "assigneeId": sam, "projectId": project})).await;
    let sheet_link = made["url"].as_str().unwrap().to_string();
    assert!(sheet_link.ends_with(made["identifier"].as_str().unwrap()));
    let by_id = api.ok("query($id: String!) { issue(id: $id) { title assignee { name } } }", json!({"id": made["identifier"]})).await;
    assert_eq!(by_id["issue"]["assignee"]["name"], "Sam Lee");
    let by_title = api.issues(json!({"title": {"eq": "Crash on rotation at login"}})).await;
    assert_eq!(by_title.len(), 1);
}

/// DIR-078 CubeLV: agents on the hosted MCP server, signed in with OAuth (PKCE). On demand they
/// turn call notes into issues and list unassigned work in the current cycle; a scheduled agent
/// reviews open issues and writes a summary; they also create and update a project.
#[tokio::test]
async fn dir_078_cubelv_agents_over_mcp() {
    let s = Server::start().await;
    let oauth = s.oauth_app("CubeLV").await.authorize_pkce("read,write").await;
    let mut mcp = s.mcp();
    mcp.token = bearer(&oauth);
    let init = mcp.initialize().await;
    assert!(init["result"]["serverInfo"].is_object());
    let tools = mcp.rpc("tools/list", json!({})).await;
    let listed: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    for t in ["search_issues", "create_issue", "update_issue", "create_project", "update_project", "list_cycles"] {
        assert!(listed.contains(&t), "{t} is offered");
    }
    // The server runs on the real clock here, so "current" has to be around today.
    let day = |n: i64| tangent_server::time::format_ts(tangent_server::time::system_ms() + n * tangent_server::time::DAY_MS);
    s.api_key().ok("mutation($i: CycleCreateInput!) { cycleCreate(input: $i) { success } }", json!({"i": {"teamId": s.team, "startsAt": day(-7), "endsAt": day(7)}})).await;
    // On demand: call notes → issues, in the current cycle.
    for (title, prio) in [("Customer asks for SAML", 2), ("Dashboard loads slowly", 3)] {
        mcp.tool("create_issue", json!({"team": "TNG", "title": title, "priority": prio, "cycle": "current", "description": "From the Acme call notes"})).await;
    }
    let unassigned = mcp.tool("search_issues", json!({"team": "TNG", "assignee": "none", "cycle": "current"})).await;
    let text = unassigned.to_string();
    assert!(text.contains("Customer asks for SAML") && text.contains("Dashboard loads slowly"), "{text}");
    mcp.tool("update_issue", json!({"issue": "TNG-1", "assignee": "sam@example.com", "state": "started"})).await;
    // Scheduled (Monday) review.
    let open = mcp.tool("search_issues", json!({"team": "TNG", "state": "started"})).await;
    assert!(open.to_string().contains("Customer asks for SAML"));
    mcp.tool("create_project", json!({"name": "Enterprise auth", "teams": ["TNG"]})).await;
    mcp.tool("update_project", json!({"project": "Enterprise auth", "status": "started"})).await;
    let p = s.api_key().ok("{ projects { nodes { name state } } }", json!({})).await;
    assert_eq!(p["projects"]["nodes"][0]["state"], "started");
    assert_eq!(s.issue("TNG-1")["assignee_id"], json!(s.sam));
}

/// DIR-280 Clay: link the account from a table (OAuth), create an issue per row, look issues up
/// by id or keywords with status and assignee.
#[tokio::test]
async fn dir_280_clay_create_and_lookup() {
    let s = Server::start().await;
    let api = s.oauth_app("Clay").await.authorize_pkce("read,write").await;
    let rows = [json!({"company": "Globex", "contact": "hank@globex.test", "ask": "SCIM provisioning"}), json!({"company": "Initech", "contact": "pm@initech.test", "ask": "Jira import"})];
    let mut made = Vec::new();
    for r in &rows {
        made.push(api.create_issue(json!({"teamId": s.team, "title": format!("{}: {}", r["company"].as_str().unwrap(), r["ask"].as_str().unwrap()), "description": format!("Requested by {}", r["contact"].as_str().unwrap())})).await);
    }
    update_issue(&api, made[0]["id"].as_str().unwrap(), json!({"assigneeId": s.sam, "stateId": s.state("started")})).await;
    let by_id = api.ok("query($id: String!) { issue(id: $id) { title state { name } assignee { name } } }", json!({"id": made[0]["identifier"]})).await;
    assert_eq!((by_id["issue"]["state"]["name"].as_str().is_some(), by_id["issue"]["assignee"]["name"].as_str()), (true, Some("Sam Lee")));
    let d = api.ok("query($t: String!) { searchIssues(term: $t) { nodes { identifier state { name } assignee { name } } } }", json!({"t": "Jira import"})).await;
    assert_eq!(d["searchIssues"]["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(d["searchIssues"]["nodes"][0]["identifier"], made[1]["identifier"]);
}

/// DIR-332 Truto: a unified ticketing API. Each end customer connects through a confidential
/// OAuth app; Truto reads tickets, users, teams, comments, labels, collections (projects) and
/// statuses page by page, writes tickets and comments, and turns webhooks into sync events.
#[tokio::test]
async fn dir_332_truto_unified_api() {
    let s = Server::start().await;
    let api = s.oauth_app("Truto").await.authorize_confidential("read,write,admin").await;
    let rx = WebhookReceiver::start().await;
    let (_, secret) = gql_webhook(&api, &rx.url, &["Issue", "Comment"], None).await;
    s.api_key().create_issue(json!({"teamId": s.team, "title": "Existing ticket"})).await;
    // Unified models.
    let d = api
        .ok("{ users { nodes { id name email } } teams { nodes { id key } } issueLabels { nodes { name } } projects { nodes { id } } workflowStates { nodes { id type } } }", json!({}))
        .await;
    assert!(names(&d["users"]).contains(&"Sam Lee".to_string()));
    assert!(names(&d["issueLabels"]).contains(&"Bug".to_string()));
    // Write: a ticket and a comment from the customer's product.
    let t = api.create_issue(json!({"teamId": s.team, "title": "Unified: login loop", "description": "Created through the unified API"})).await;
    comment(&api, t["id"].as_str().unwrap(), "Customer added a HAR file").await;
    // Read tickets with comments, newest change first.
    let d = api.ok("{ issues(first: 50, orderBy: updatedAt) { nodes { id title updatedAt comments { nodes { body } } } } }", json!({})).await;
    let tickets = d["issues"]["nodes"].as_array().unwrap();
    assert_eq!(tickets.len(), 2);
    assert!(tickets.iter().any(|i| i["comments"]["nodes"][0]["body"] == "Customer added a HAR file"));
    // Webhooks → unified events.
    let ev = rx.verified(&secret, 3).await;
    let unified: Vec<String> = ev.iter().map(|e| format!("{}:{}", if e["type"] == "Issue" { "ticketing.tickets" } else { "ticketing.comments" }, if e["action"] == "create" { "created" } else { "updated" })).collect();
    assert_eq!(unified, vec!["ticketing.tickets:created", "ticketing.tickets:created", "ticketing.comments:created"]);
}

/// DIR-337 Merge: a unified API with a pasted API key. An initial full sync pages through
/// tickets; webhooks trigger incremental syncs (`updatedAt` after the last cursor); tickets are
/// written through it; a revoked key shows up as an authentication error to repair.
#[tokio::test]
async fn dir_337_merge_unified_sync() {
    let s = Server::start().await;
    // The customer creates a key for Merge (their own, through the API-key endpoint).
    let res = s.http.post(format!("{}/api/api-keys", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(json!({"label": "Merge"}).to_string()).send().await.unwrap();
    assert!(res.status().is_success());
    let created = body_json(res).await;
    let key = created["key"].as_str().or_else(|| created["token"].as_str()).unwrap().to_string();
    let key_id = created["id"].as_str().unwrap().to_string();
    let api = client(&s, &key);
    let rx = WebhookReceiver::start().await;
    let (_, secret) = gql_webhook(&api, &rx.url, &["Issue"], None).await;
    for i in 0..5 {
        api.create_issue(json!({"teamId": s.team, "title": format!("Synced ticket {i}")})).await;
    }
    // Initial sync, three per page.
    let mut cursor: Option<String> = None;
    let mut synced: Vec<Value> = Vec::new();
    loop {
        let d = api.ok("query($a: String) { issues(first: 3, after: $a, orderBy: updatedAt) { nodes { id updatedAt } pageInfo { hasNextPage endCursor } } }", json!({"a": cursor})).await;
        synced.extend(d["issues"]["nodes"].as_array().unwrap().clone());
        if d["issues"]["pageInfo"]["hasNextPage"] != true {
            break;
        }
        cursor = d["issues"]["pageInfo"]["endCursor"].as_str().map(str::to_string);
    }
    assert_eq!(synced.len(), 5);
    let high_water = synced.iter().filter_map(|i| i["updatedAt"].as_str()).max().unwrap().to_string();
    rx.verified(&secret, 5).await;
    // A change arrives by webhook; the incremental sync fetches only what changed.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let target = synced[0]["id"].as_str().unwrap().to_string();
    update_issue(&s.api_key(), &target, json!({"title": "Synced ticket, edited"})).await;
    let ev = rx.verified(&secret, 6).await;
    assert_eq!(ev[5]["action"], "update");
    let delta = api.issues(json!({"updatedAt": {"gt": high_water}})).await;
    assert_eq!(delta.len(), 1);
    assert_eq!(delta[0]["title"], "Synced ticket, edited");
    // Revoked key: the next sync reports an authentication problem.
    let res = s.http.delete(format!("{}/api/api-keys/{key_id}", s.base)).bearer_auth(&s.token).send().await.unwrap();
    assert!(res.status().is_success());
    let failed = api.gql("{ viewer { id } }", json!({})).await;
    assert_eq!(failed["errors"][0]["extensions"]["type"], "authentication error", "{failed}");
}

/// DIR-122 IFTTT: Applets with polling triggers over an OAuth connection. Each poll asks for
/// what changed since the trigger's last cursor and returns items with a stable id, so a second
/// poll fires nothing again. Triggers: New issue created (team), Issue status updated (status),
/// Issue assigned to you, New comment posted, Issue due date approaching; query: Find an issue;
/// actions: Create an issue, Update an issue (status, assignee, priority).
#[tokio::test]
async fn dir_122_ifttt_polling_applets() {
    let s = Server::start().await;
    let (sam_key, ada) = (compat::create_personal_key(&s.store, &s.sam, "ifttt").unwrap(), s.api_key());
    let api = s.public_oauth_app("IFTTT").await.approved_by(&sam_key).authorize_confidential("read,write").await;
    let done = s.state("completed");

    // A poll: items since `cursor`, newest first, with IFTTT's `meta {id, timestamp}`.
    async fn poll(api: &ApiKeyClient, query: &str, filter: Value, list: &str, id: impl Fn(&Value) -> String) -> Vec<(String, Value)> {
        let d = api.ok(query, json!({"f": filter})).await;
        let mut items: Vec<(String, Value)> = d[list]["nodes"].as_array().unwrap().iter().map(|n| (id(n), n.clone())).collect();
        items.sort_by(|a, b| b.1["updatedAt"].as_str().cmp(&a.1["updatedAt"].as_str()));
        items
    }
    const ISSUES: &str = "query($f: IssueFilter) { issues(filter: $f, first: 50) { nodes { id identifier title url updatedAt createdAt dueDate state { id name } assignee { id } } } }";
    const COMMENTS: &str = "query($f: CommentFilter) { comments(filter: $f, first: 50) { nodes { id body updatedAt createdAt issue { identifier } } } }";
    let start = "2000-01-01T00:00:00.000Z".to_string();
    let mut fired: std::collections::HashSet<String> = Default::default();
    let mut fire = |items: Vec<(String, Value)>| -> Vec<Value> { items.into_iter().filter(|(id, _)| fired.insert(id.clone())).map(|(_, v)| v).collect() };

    // People work; the Applets poll.
    let a = ada.create_issue(json!({"teamId": s.team, "title": "Renew the domain", "dueDate": "2026-12-10"})).await;
    let b = ada.create_issue(json!({"teamId": s.team, "title": "Plan the offsite", "dueDate": "2027-03-01"})).await;
    update_issue(&ada, a["id"].as_str().unwrap(), json!({"assigneeId": s.sam})).await;
    update_issue(&ada, b["id"].as_str().unwrap(), json!({"stateId": done})).await;
    comment(&ada, a["id"].as_str().unwrap(), "Registrar emailed again").await;

    let new_issues = fire(poll(&api, ISSUES, json!({"team": {"key": {"eq": "TNG"}}, "createdAt": {"gt": start}}), "issues", |n| format!("new:{}", n["id"].as_str().unwrap())).await);
    assert_eq!(new_issues.len(), 2);
    let moved = fire(poll(&api, ISSUES, json!({"state": {"id": {"eq": done}}, "updatedAt": {"gt": start}}), "issues", |n| format!("status:{}:{}", n["id"].as_str().unwrap(), n["state"]["id"].as_str().unwrap())).await);
    assert_eq!(moved.iter().map(|i| i["title"].as_str().unwrap()).collect::<Vec<_>>(), vec!["Plan the offsite"]);
    let mine = fire(poll(&api, ISSUES, json!({"assignee": {"isMe": {"eq": true}}}), "issues", |n| format!("assigned:{}", n["id"].as_str().unwrap())).await);
    assert_eq!(mine.iter().map(|i| i["title"].as_str().unwrap()).collect::<Vec<_>>(), vec!["Renew the domain"], "the viewer is the person who connected IFTTT");
    let comments = fire(poll(&api, COMMENTS, json!({"createdAt": {"gt": start}}), "comments", |n| format!("comment:{}", n["id"].as_str().unwrap())).await);
    assert_eq!(comments[0]["issue"]["identifier"], a["identifier"]);
    // Due within two days of "now" (2026-12-09), not done.
    let due = fire(poll(&api, ISSUES, json!({"dueDate": {"lte": "2026-12-11"}, "state": {"type": {"nin": ["completed", "canceled"]}}}), "issues", |n| format!("due:{}:{}", n["id"].as_str().unwrap(), n["dueDate"].as_str().unwrap())).await);
    assert_eq!(due.iter().map(|i| i["title"].as_str().unwrap()).collect::<Vec<_>>(), vec!["Renew the domain"]);
    // The next poll fires nothing again.
    assert!(fire(poll(&api, ISSUES, json!({"createdAt": {"gt": start}}), "issues", |n| format!("new:{}", n["id"].as_str().unwrap())).await).is_empty());

    // Query: Find an issue (identifier or words). Actions: Create, then Update status, assignee
    // and priority.
    let d = api.ok("query($t: String!) { searchIssues(term: $t) { nodes { identifier } } }", json!({"t": "offsite"})).await;
    assert_eq!(d["searchIssues"]["nodes"][0]["identifier"], b["identifier"]);
    let made = api.create_issue(json!({"teamId": s.team, "title": "Water the office plants"})).await;
    let upd = update_issue(&api, made["identifier"].as_str().unwrap(), json!({"stateId": s.state("started"), "assigneeId": s.admin, "priority": 3})).await;
    assert_eq!((upd["state"]["type"].as_str(), upd["assignee"]["id"].as_str(), upd["priority"].as_i64()), (Some("started"), Some(s.admin.as_str()), Some(3)));
    assert_eq!(s.issue(made["identifier"].as_str().unwrap())["creator_id"], json!(s.sam), "filed as the person who connected IFTTT");
}
