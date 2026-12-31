//! Agent apps (wave 11, agent-platform): an outside agent installed by an admin with a team
//! reach (AI-39), mentioned (AI-40) and delegated (API-27), its sessions (API-28), typed
//! activities (API-29), plans (API-30) and signals (API-31), the guidance it is sent (AI-41)
//! and the delegate filter (AI-42). A fixture agent app receives the signed webhooks over real
//! HTTP and answers through `/graphql` with its own token, end to end.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tokio::sync::mpsc;
use tower::ServiceExt;

#[path = "agent_apps/code.rs"]
mod code;
#[path = "agent_apps/mcp_people.rs"]
mod mcp_people;
#[path = "agent_apps/overview.rs"]
mod overview;
#[path = "agent_apps/recovery.rs"]
mod recovery;
#[path = "agent_apps/review.rs"]
mod review;

const CALLBACK: &str = "https://vendor.example/oauth/callback";
const SECRET_HEADER: &str = "linear-signature";

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Olga the owner, Adam an admin (in TNG and OTH), Mia a member of TNG and OTH, Pia in the
/// private team SEC. The fixture agent app "Coder" listens on a loopback port.
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    adam: String,
    mia: String,
    pia: String,
    tng: String,
    oth: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
    events: mpsc::UnboundedReceiver<Value>,
    hook_url: String,
}

async fn app() -> App {
    let store = Store::open_memory().unwrap();
    // The fixture app runs on loopback: an operator who allows that.
    store.set_allow_private_outbound(true);
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let adam = store.create_user("Adam Admin", Some("adam@example.com"), "#222").unwrap();
    auth::set_role(&store, &adam, "admin").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#333").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let pia = store.create_user("Pia Private", Some("pia@example.com"), "#555").unwrap();
    auth::set_role(&store, &pia, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (oth, _) = seed::create_team(&store, &owner, "OTH", "Other", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&oth, &mia), (&sec, &pia), (&tng, &adam), (&oth, &adam)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &adam, &mia, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);

    // The fixture agent app's webhook receiver: checks the signature later, forwards payloads.
    let (tx, events) = mpsc::unbounded_channel::<Value>();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook_url = format!("http://{}/webhook", listener.local_addr().unwrap());
    let receiver = Router::new().route(
        "/webhook",
        axum::routing::post(move |headers: HeaderMap, body: axum::body::Bytes| {
            let tx = tx.clone();
            async move {
                let mut v: Value = serde_json::from_slice(&body).unwrap();
                v["__signature"] = json!(headers.get(SECRET_HEADER).and_then(|h| h.to_str().ok()).unwrap_or(""));
                v["__raw"] = json!(String::from_utf8_lossy(&body));
                let _ = tx.send(v);
                StatusCode::OK
            }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, receiver).await.unwrap() });

    let mut config = Config::new("http://tangent.test");
    config.webhook_retries = vec![Duration::from_millis(20)];
    config.webhook_timeout = Duration::from_secs(5);
    tangent_server::agent_apps::events::spawn(store.clone(), Arc::new(config.clone()));
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), config, AuthConfig::new(Some("http://tangent.test".into()), "http://tangent.test", mailer));
    App { router, store, owner, adam, mia, pia, tng, oth, sec, tok, events, hook_url }
}

impl App {
    async fn raw(&self, method: &str, path: &str, auth: Option<&str>, content_type: &str, body: String, extra: &[(&str, &str)]) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", content_type);
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn call(&self, auth: Option<&str>, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, _, text) = self.raw(method, path, auth, "application/json", body.map(|b| b.to_string()).unwrap_or_default(), &[]).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.call(Some(&format!("Bearer {}", self.tok[user])), method, path, body).await
    }

    async fn gql(&self, auth: &str, query: &str, variables: Value) -> Value {
        self.call(Some(auth), "POST", "/graphql", Some(json!({"query": query, "variables": variables}))).await.1
    }

    fn issue_in(&self, team: &str, title: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.store.mutate(&self.owner, None, &[m("issues", &id, "create", json!({"team_id": team, "title": title, "description": "The sync engine drops ops after sleep."}))]).unwrap();
        id
    }

    /// The next event the fixture app received (signature checked against `secret`).
    async fn next_event(&mut self, secret: &str) -> Value {
        let v = tokio::time::timeout(Duration::from_secs(5), self.events.recv()).await.expect("an agent event").unwrap();
        let raw = v["__raw"].as_str().unwrap();
        assert_eq!(v["__signature"].as_str().unwrap(), tangent_server::compat::webhooks::sign(secret, raw.as_bytes()), "events are signed with the app's webhook secret");
        v
    }

    async fn no_event(&mut self) {
        assert!(tokio::time::timeout(Duration::from_millis(300), self.events.recv()).await.is_err(), "no event expected");
    }

    fn session_row(&self, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::agent_apps::session(c, id)).unwrap().unwrap()
    }

    fn sessions_on(&self, issue: &str) -> Vec<Value> {
        let ids: Vec<String> = self
            .store
            .with_conn(|c| c.prepare("SELECT id FROM agent_sessions WHERE issue_id = ?1 ORDER BY created_at, rowid")?.query_map([issue], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>())
            .unwrap();
        ids.iter().map(|i| self.session_row(i)).collect()
    }

    fn activities(&self, session: &str) -> Vec<(String, Option<String>, Option<String>)> {
        self.store
            .with_conn(|c| {
                c.prepare("SELECT type, body, signal FROM agent_activities WHERE session_id = ?1 ORDER BY created_at, rowid")?
                    .query_map([session], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap()
    }
}

fn input_value(html: &str, name: &str) -> Option<String> {
    let at = html.find(&format!("name=\"{name}\" value=\""))?;
    let rest = &html[at + name.len() + 15..];
    Some(rest[..rest.find('"')?].to_string())
}

fn qp(location: &str, key: &str) -> Option<String> {
    let q = location.split_once('?')?.1;
    serde_urlencoded::from_str::<Vec<(String, String)>>(q).ok()?.into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// Register "Coder" and have Adam install it as an agent through the consent page, reaching
/// only TNG. Returns (client id, webhook secret, bot bearer, app user id).
async fn install_coder(a: &App) -> (String, String, String, String) {
    install_agent(a, "Coder", "read,write,app:mentionable,app:assignable").await
}

/// `install_coder` for an agent called `name` asking for `scope`.
async fn install_agent(a: &App, name: &str, scope: &str) -> (String, String, String, String) {
    let (s, reg) = a.send(&a.adam, "POST", "/api/oauth/apps", Some(json!({"name": name, "redirectUris": [CALLBACK], "webhookUrl": a.hook_url, "description": "Writes code for issues", "developer": "Fixture Labs"}))).await;
    assert_eq!(s, StatusCode::OK, "{reg}");
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let secret = reg["clientSecret"].as_str().unwrap().to_string();
    let hook_secret = reg["webhookSecret"].as_str().unwrap().to_string();
    let flow: Vec<(&str, String)> = vec![
        ("client_id", cid.clone()),
        ("redirect_uri", CALLBACK.into()),
        ("response_type", "code".into()),
        ("scope", scope.into()),
        ("state", "s1".into()),
        ("actor", "app".into()),
    ];
    let cookie = format!("tangent_oauth={}", a.tok[&a.adam]);
    let path = format!("/oauth/authorize?{}", serde_urlencoded::to_string(&flow).unwrap());
    let (_, _, html) = a.raw("GET", &path, None, "text/html", String::new(), &[("cookie", &cookie)]).await;
    // The install page asks which teams the agent works in, and lists the new permissions.
    assert!(html.contains("Teams this agent can work in"), "{html}");
    assert_eq!(html.contains("Be delegated issues"), scope.contains("app:assignable"), "{html}");
    assert_eq!(html.contains("Be mentioned"), scope.contains("app:mentionable"), "{html}");
    assert!(html.contains(&format!("name=\"reach\" value=\"{}\"", a.tng)) && !html.contains(&format!("value=\"{}\"", a.sec)), "only teams Adam sees: {html}");
    let mut pairs = flow.clone();
    pairs.extend([("csrf", input_value(&html, "csrf").unwrap()), ("decision", "approve".into()), ("reach_mode", "some".into()), ("reach", a.tng.clone())]);
    let (s, h, body) = a.raw("POST", "/oauth/authorize", None, "application/x-www-form-urlencoded", serde_urlencoded::to_string(&pairs).unwrap(), &[("cookie", &cookie)]).await;
    assert!(s.is_redirection(), "{s} {body}");
    let code = qp(h["location"].to_str().unwrap(), "code").unwrap();
    let form = serde_urlencoded::to_string([("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("client_secret", &secret), ("redirect_uri", CALLBACK)]).unwrap();
    let (s, _, t) = a.raw("POST", "/oauth/token", None, "application/x-www-form-urlencoded", form, &[]).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    let t: Value = serde_json::from_str(&t).unwrap();
    let bot = format!("Bearer {}", t["access_token"].as_str().unwrap());
    let me = a.gql(&bot, "{ viewer { id name app supportsAgentSessions } }", json!({})).await;
    assert_eq!(me["data"]["viewer"]["name"], name, "{me}");
    assert_eq!(me["data"]["viewer"]["app"], true);
    assert_eq!(me["data"]["viewer"]["supportsAgentSessions"], true);
    let user = me["data"]["viewer"]["id"].as_str().unwrap().to_string();
    (cid, hook_secret, bot, user)
}

const THOUGHT: &str = "mutation($i: AgentActivityCreateInput!) { agentActivityCreate(input: $i) { success agentActivity { id ephemeral content { __typename ... on AgentActivityThoughtContent { body type } ... on AgentActivityActionContent { action parameter result } ... on AgentActivityElicitationContent { body } ... on AgentActivityResponseContent { body } ... on AgentActivityErrorContent { body } } } } }";

// ---- AI-39, API-27: install with a reach, delegation keeps a person as assignee -------------

#[tokio::test]
async fn admins_install_an_agent_for_some_teams_and_change_its_reach() {
    let mut a = app().await;
    let (cid, _, bot, coder) = install_coder(&a).await;
    // Everyone sees the installed agent and its reach; it is not a member.
    let (s, list) = a.send(&a.mia, "GET", "/api/agents", None).await;
    assert_eq!(s, StatusCode::OK, "{list}");
    let agent = &list["agents"][0];
    assert_eq!(agent["name"], "Coder");
    assert_eq!(agent["teams"], json!([a.tng]));
    assert_eq!(agent["mentionable"], true);
    assert_eq!(agent["assignable"], true);
    assert_eq!(agent["installed_by"], "Adam Admin");
    assert_eq!(list["can_manage"], false);
    let synced: String = a.store.with_conn(|c| c.query_row("SELECT agent FROM users WHERE id = ?1", [&coder], |r| r.get(0))).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&synced).unwrap()["teams"], json!([a.tng]));
    let d = a.gql(&format!("Bearer {}", a.tok[&a.mia]), "{ users { nodes { name } } }", json!({})).await;
    assert!(!d.to_string().contains("Coder"), "agents are not workspace members: {d}");

    // It works only in TNG: OTH is outside its reach, so it cannot even read OTH issues.
    let oth_issue = a.issue_in(&a.oth, "Other thing");
    let d = a.gql(&bot, "query($id: String!) { issue(id: $id) { title } }", json!({"id": oth_issue})).await;
    assert!(d["errors"].is_array(), "{d}");
    let err = a.store.mutate(&a.mia, None, &[m("issues", &oth_issue, "update", json!({"delegate_id": coder}))]).unwrap_err();
    assert!(err.message.contains("can't work in this team"), "{}", err.message);
    a.no_event().await;

    // Members cannot change the reach; admins can widen it to every team.
    assert_eq!(a.send(&a.mia, "PUT", &format!("/api/agents/{cid}/teams"), Some(json!({"teams": null}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.adam, "PUT", &format!("/api/agents/{cid}/teams"), Some(json!({"teams": [a.sec]}))).await.0, StatusCode::BAD_REQUEST, "only teams the admin sees");
    let (s, list) = a.send(&a.adam, "PUT", &format!("/api/agents/{cid}/teams"), Some(json!({"teams": null}))).await;
    assert_eq!(s, StatusCode::OK, "{list}");
    assert_eq!(list["agents"][0]["teams"], Value::Null);
    let d = a.gql(&bot, "query($id: String!) { issue(id: $id) { title } }", json!({"id": oth_issue})).await;
    assert_eq!(d["data"]["issue"]["title"], "Other thing", "{d}");
    // The private team SEC was never given to the app, so every team still leaves it out.
    let sec_issue = a.issue_in(&a.sec, "Secret");
    let d = a.gql(&bot, "query($id: String!) { issue(id: $id) { title } }", json!({"id": sec_issue})).await;
    assert!(d["errors"].is_array(), "{d}");
    let audit: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type = 'agent.reach_changed'", [], |r| r.get(0))).unwrap();
    assert_eq!(audit, 1);

    // Uninstalling removes it from the list and from users.agent.
    assert_eq!(a.send(&a.mia, "DELETE", &format!("/api/agents/{cid}"), None).await.0, StatusCode::FORBIDDEN);
    let (s, list) = a.send(&a.adam, "DELETE", &format!("/api/agents/{cid}"), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list["agents"], json!([]));
    let synced: Option<String> = a.store.with_conn(|c| c.query_row("SELECT agent FROM users WHERE id = ?1", [&coder], |r| r.get(0))).unwrap();
    assert!(synced.is_none());
    let _ = (&a.owner, &a.pia);
}

// ---- API-27/28/29/30/31, AI-41: delegation drives a full session over webhooks -------------

#[tokio::test]
async fn a_delegated_issue_runs_a_session_with_plan_activities_and_an_option_picker() {
    let mut a = app().await;
    let (_, hook_secret, bot, coder) = install_coder(&a).await;
    // Guidance: the workspace's (through the built-in agent's setting) and TNG's, which wins.
    assert_eq!(a.send(&a.owner, "PUT", "/api/agent/guidance/workspace", Some(json!({"body": "Write tests first."}))).await.0, StatusCode::OK);
    assert_eq!(a.send(&a.mia, "PUT", &format!("/api/agent-guidance/teams/{}", a.tng), Some(json!({"body": "Use the TNG branch prefix."}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.adam, "PUT", &format!("/api/agent-guidance/teams/{}", a.tng), Some(json!({"body": "Branch names start with tng/."}))).await.0, StatusCode::OK);
    assert_eq!(a.send(&a.adam, "PUT", &format!("/api/agent-guidance/teams/{}", a.tng), Some(json!({"body": "Branch names start with tng/. Keep PRs small."}))).await.0, StatusCode::OK);
    let (_, hist) = a.send(&a.mia, "GET", &format!("/api/agent-guidance/revisions?team={}", a.tng), None).await;
    assert_eq!(hist["revisions"].as_array().unwrap().len(), 2, "{hist}");
    assert_eq!(hist["revisions"][0]["body"], "Branch names start with tng/. Keep PRs small.");
    assert_eq!(hist["revisions"][0]["author"], "Adam Admin");
    let (_, ws_hist) = a.send(&a.mia, "GET", "/api/agent-guidance/revisions", None).await;
    assert_eq!(ws_hist["revisions"][0]["body"], "Write tests first.");

    // Mia "assigns" TNG-1 to the agent: it becomes the delegate and Mia the assignee.
    let issue = a.issue_in(&a.tng, "WebSocket resume after laptop sleep");
    a.store.mutate(&a.mia, None, &[m("issues", &issue, "update", json!({"assignee_id": coder}))]).unwrap();
    let (assignee, delegate): (Option<String>, Option<String>) = a.store.with_conn(|c| c.query_row("SELECT assignee_id, delegate_id FROM issues WHERE id = ?1", [&issue], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!(assignee.as_deref(), Some(a.mia.as_str()), "a person stays assignee");
    assert_eq!(delegate.as_deref(), Some(coder.as_str()));
    let sessions = a.sessions_on(&issue);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["source"], "delegation");
    assert_eq!(sessions[0]["status"], "pending");
    assert_eq!(sessions[0]["creator_id"], json!(a.mia));
    let sid = sessions[0]["id"].as_str().unwrap().to_string();

    // The app gets `created` with the issue, the prompt context and the guidance, team last.
    let ev = a.next_event(&hook_secret).await;
    assert_eq!(ev["type"], "AgentSessionEvent");
    assert_eq!(ev["action"], "created");
    assert_eq!(ev["appUserId"], json!(coder));
    assert_eq!(ev["agentSession"]["id"], json!(sid));
    assert_eq!(ev["agentSession"]["issue"]["identifier"], "TNG-1");
    assert_eq!(ev["agentSession"]["creator"]["name"], "Mia Member");
    assert!(ev["promptContext"].as_str().unwrap().contains("WebSocket resume after laptop sleep"));
    assert_eq!(ev["guidance"][0]["body"], "Write tests first.");
    assert_eq!(ev["guidance"][0]["origin"]["type"], "organization");
    assert_eq!(ev["guidance"][1]["body"], "Branch names start with tng/. Keep PRs small.");
    assert_eq!(ev["guidance"][1]["origin"]["team"]["key"], "TNG");

    // The fixture agent works: an ephemeral thought, an action, a plan, external links.
    let d = a.gql(&bot, THOUGHT, json!({"i": {"agentSessionId": sid, "content": {"type": "thought", "body": "Reading the sync engine"}, "ephemeral": true}})).await;
    assert_eq!(d["data"]["agentActivityCreate"]["agentActivity"]["ephemeral"], true, "{d}");
    assert_eq!(d["data"]["agentActivityCreate"]["agentActivity"]["content"]["__typename"], "AgentActivityThoughtContent");
    assert_eq!(a.session_row(&sid)["status"], "active");
    let d = a.gql(&bot, THOUGHT, json!({"i": {"agentSessionId": sid, "content": {"type": "action", "action": "Searched", "parameter": "resume_token", "result": "3 files"}}})).await;
    assert_eq!(d["data"]["agentActivityCreate"]["agentActivity"]["content"]["action"], "Searched", "{d}");
    let d = a
        .gql(&bot, "mutation($id: String!, $i: AgentSessionUpdateInput!) { agentSessionUpdate(id: $id, input: $i) { success agentSession { summary plan externalLinks { label url } status } } }",
            json!({"id": sid, "i": {"summary": "Fix resume after sleep", "plan": [{"content": "Reproduce", "status": "completed"}, {"content": "Patch the reconnect", "status": "inProgress"}, {"content": "Add a test", "status": "pending"}], "addedExternalUrls": [{"label": "Coder run", "url": "https://coder.example/runs/1"}]}}))
        .await;
    let sess = &d["data"]["agentSessionUpdate"]["agentSession"];
    assert_eq!(sess["summary"], "Fix resume after sleep", "{d}");
    assert_eq!(sess["plan"]["entries"][1], json!({"content": "Patch the reconnect", "status": "inProgress"}));
    assert_eq!(sess["externalLinks"], json!([{"label": "Coder run", "url": "https://coder.example/runs/1"}]));
    // Bad input is refused.
    for (input, needle) in [
        (json!({"agentSessionId": sid, "content": {"type": "response", "body": "x"}, "ephemeral": true}), "ephemeral"),
        (json!({"agentSessionId": sid, "content": {"type": "prompt", "body": "x"}}), "people"),
        (json!({"agentSessionId": sid, "content": {"type": "response", "body": "x"}, "signal": "stop"}), "stop"),
        (json!({"agentSessionId": sid, "content": {"type": "thought", "body": "x"}, "signal": "select", "signalMetadata": {"options": [{"value": "a"}]}}), "elicitation"),
        (json!({"agentSessionId": sid, "content": {"type": "elicitation", "body": "x"}, "signal": "select", "signalMetadata": {}}), "options"),
    ] {
        let d = a.gql(&bot, THOUGHT, json!({"i": input})).await;
        assert!(d["errors"][0]["message"].as_str().unwrap_or("").contains(needle), "{needle}: {d}");
    }
    let d = a.gql(&bot, "mutation($id: String!, $i: AgentSessionUpdateInput!) { agentSessionUpdate(id: $id, input: $i) { success } }", json!({"id": sid, "i": {"plan": [{"content": "x", "status": "done"}]}})).await;
    assert!(d["errors"].is_array(), "{d}");
    // People cannot publish activities into a session.
    let d = a.gql(&format!("Bearer {}", a.tok[&a.mia]), THOUGHT, json!({"i": {"agentSessionId": sid, "content": {"type": "thought", "body": "x"}}})).await;
    assert!(d["errors"].is_array(), "{d}");

    // An option picker: the session waits for input and the question is posted in a thread.
    let d = a
        .gql(&bot, THOUGHT, json!({"i": {"agentSessionId": sid, "content": {"type": "elicitation", "body": "Which branch should I target?"}, "signal": "select", "signalMetadata": {"options": [{"value": "main"}, {"value": "release/1.4", "label": "Release 1.4"}]}}}))
        .await;
    assert!(d["errors"].is_null(), "{d}");
    let row = a.session_row(&sid);
    assert_eq!(row["status"], "awaitingInput");
    let thread = row["comment_id"].as_str().unwrap().to_string();
    let (author, body): (String, String) = a.store.with_conn(|c| c.query_row("SELECT user_id, body FROM comments WHERE id = ?1", [&thread], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!((author.as_str(), body.as_str()), (coder.as_str(), "Which branch should I target?"));
    // Mia picks an option: a prompt reaches the app.
    assert_eq!(a.send(&a.mia, "POST", &format!("/api/agent-sessions/{sid}/select"), Some(json!({"value": "nope"}))).await.0, StatusCode::BAD_REQUEST);
    let (s, b) = a.send(&a.mia, "POST", &format!("/api/agent-sessions/{sid}/select"), Some(json!({"value": "release/1.4"}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let ev = a.next_event(&hook_secret).await;
    assert_eq!(ev["action"], "prompted");
    assert_eq!(ev["agentActivity"]["content"], json!({"type": "prompt", "body": "release/1.4"}));
    assert_eq!(ev["agentActivity"]["user"]["name"], "Mia Member");
    assert_eq!(a.session_row(&sid)["status"], "pending");
    // Mia's choice is a reply in the thread, like any comment.
    let replies: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM comments WHERE parent_id = ?1 AND user_id = ?2", [&thread, &a.mia], |r| r.get(0))).unwrap();
    assert_eq!(replies, 1);

    // An account-linking prompt carries its URL for the person it names.
    let d = a.gql(&bot, THOUGHT, json!({"i": {"agentSessionId": sid, "content": {"type": "elicitation", "body": "Link your GitHub account"}, "signal": "auth", "signalMetadata": {"url": "https://coder.example/link", "userId": a.mia, "providerName": "GitHub"}}})).await;
    assert!(d["errors"].is_null(), "{d}");
    // The answer completes the turn and lands in the thread.
    let d = a.gql(&bot, THOUGHT, json!({"i": {"agentSessionId": sid, "content": {"type": "response", "body": "Opened a PR against release/1.4."}}})).await;
    assert!(d["errors"].is_null(), "{d}");
    let row = a.session_row(&sid);
    assert_eq!(row["status"], "complete");
    assert!(row["ended_at"].is_string());
    let kinds: Vec<String> = a.activities(&sid).into_iter().map(|(k, _, _)| k).collect();
    assert_eq!(kinds, ["thought", "action", "elicitation", "prompt", "elicitation", "response"]);

    // The app reads its session back over GraphQL, activities filtered by type.
    let d = a
        .gql(&bot, "query($id: String!) { agentSession(id: $id) { status summary appUser { name } creator { name } issue { identifier delegate { name } assignee { name } } comment { body } activities(filter: { type: { eq: \"prompt\" } }) { nodes { signal content { __typename ... on AgentActivityPromptContent { body } } promptAuthor { name } } } } }", json!({"id": sid}))
        .await;
    let s = &d["data"]["agentSession"];
    assert_eq!(s["status"], "complete", "{d}");
    assert_eq!(s["issue"]["delegate"]["name"], "Coder");
    assert_eq!(s["issue"]["assignee"]["name"], "Mia Member");
    assert_eq!(s["activities"]["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(s["activities"]["nodes"][0]["content"]["body"], "release/1.4");
    assert_eq!(s["activities"]["nodes"][0]["promptAuthor"]["name"], "Mia Member");

    // AI-42: issues filter by delegate.
    let d = a.gql(&format!("Bearer {}", a.tok[&a.mia]), "query($u: ID!) { issues(filter: { delegate: { id: { eq: $u } } }) { nodes { identifier } } }", json!({"u": coder})).await;
    assert_eq!(d["data"]["issues"]["nodes"], json!([{"identifier": "TNG-1"}]), "{d}");

    // Repository suggestions rank the repo the issue talks about.
    let d = a
        .gql(&bot, "query($i: String!) { issueRepositorySuggestions(issueId: $i, candidateRepositories: [{hostname: \"github.com\", repositoryFullName: \"acme/billing\"}, {hostname: \"github.com\", repositoryFullName: \"acme/sync-engine\"}]) { suggestions { repositoryFullName confidence } } }", json!({"i": issue}))
        .await;
    assert_eq!(d["data"]["issueRepositorySuggestions"]["suggestions"][0]["repositoryFullName"], "acme/sync-engine", "{d}");

    // Dismissing removes the delegate when no other open session needs it.
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/agent-sessions/{sid}/dismiss"), None).await;
    assert_eq!(s, StatusCode::OK);
    let delegate: Option<String> = a.store.with_conn(|c| c.query_row("SELECT delegate_id FROM issues WHERE id = ?1", [&issue], |r| r.get(0))).unwrap();
    assert!(delegate.is_none());
}

// ---- AI-40, API-28, API-31: mentions start sessions; replies and stop prompt them -----------

#[tokio::test]
async fn mentions_start_sessions_and_replies_and_stop_requests_prompt_the_agent() {
    let mut a = app().await;
    let (_, hook_secret, bot, coder) = install_coder(&a).await;
    let issue = a.issue_in(&a.tng, "Flaky import test");
    let mention = format!("[@Coder](tangent://user/{coder}) can you look at this?");
    let root = uuid::Uuid::new_v4().to_string();
    a.store.mutate(&a.mia, None, &[m("comments", &root, "create", json!({"issue_id": issue, "body": mention}))]).unwrap();
    let sessions = a.sessions_on(&issue);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["source"], "mention");
    assert_eq!(sessions[0]["comment_id"], json!(root));
    let sid = sessions[0]["id"].as_str().unwrap().to_string();
    let ev = a.next_event(&hook_secret).await;
    assert_eq!(ev["action"], "created");
    assert_eq!(ev["agentSession"]["comment"]["body"], json!(mention));
    assert!(ev["promptContext"].as_str().unwrap().contains("can you look at this?"));

    // A reply in the thread prompts the agent.
    let reply = uuid::Uuid::new_v4().to_string();
    a.store.mutate(&a.mia, None, &[m("comments", &reply, "create", json!({"issue_id": issue, "body": "It fails on CI only", "parent_id": root}))]).unwrap();
    let ev = a.next_event(&hook_secret).await;
    assert_eq!(ev["action"], "prompted");
    assert_eq!(ev["agentActivity"]["content"]["body"], "It fails on CI only");
    assert_eq!(ev["agentActivity"]["sourceCommentId"], json!(reply));

    // A mention in a reply of another thread starts a session there, with the earlier comments.
    let other = uuid::Uuid::new_v4().to_string();
    a.store.mutate(&a.mia, None, &[m("comments", &other, "create", json!({"issue_id": issue, "body": "The log shows a timeout"}))]).unwrap();
    let late = uuid::Uuid::new_v4().to_string();
    a.store.mutate(&a.mia, None, &[m("comments", &late, "create", json!({"issue_id": issue, "body": format!("[@Coder](tangent://user/{coder}) thoughts?"), "parent_id": other}))]).unwrap();
    let ev = a.next_event(&hook_secret).await;
    assert_eq!(ev["action"], "created");
    assert_eq!(ev["agentSession"]["commentId"], json!(other));
    assert_eq!(ev["previousComments"][0]["body"], "The log shows a timeout");

    // A mention in a description starts a session too.
    let desc_issue = a.issue_in(&a.tng, "Write the changelog");
    a.store.mutate(&a.mia, None, &[m("issues", &desc_issue, "update", json!({"description": format!("[@Coder](tangent://user/{coder}) draft this")}))]).unwrap();
    assert_eq!(a.sessions_on(&desc_issue)[0]["source"], "mention");
    let ev = a.next_event(&hook_secret).await;
    assert_eq!(ev["agentSession"]["issueId"], json!(desc_issue));

    // Stop: a prompt with the stop signal; the agent's answer ends the session.
    a.gql(&bot, THOUGHT, json!({"i": {"agentSessionId": sid, "content": {"type": "thought", "body": "Running the test 50 times"}}})).await;
    let (s, b) = a.send(&a.mia, "POST", &format!("/api/agent-sessions/{sid}/stop"), None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["session"]["status"], "stopping");
    let ev = a.next_event(&hook_secret).await;
    assert_eq!(ev["action"], "prompted");
    assert_eq!(ev["agentActivity"]["signal"], "stop");
    // Progress while stopping keeps it stopping; a response completes it.
    a.gql(&bot, THOUGHT, json!({"i": {"agentSessionId": sid, "content": {"type": "thought", "body": "Cleaning up"}}})).await;
    assert_eq!(a.session_row(&sid)["status"], "stopping");
    a.gql(&bot, THOUGHT, json!({"i": {"agentSessionId": sid, "content": {"type": "response", "body": "Stopped. Nothing was changed."}}})).await;
    assert_eq!(a.session_row(&sid)["status"], "complete");
    assert_eq!(a.send(&a.mia, "POST", &format!("/api/agent-sessions/{sid}/stop"), None).await.0, StatusCode::CONFLICT);
    // An error report puts a session in error and clears its plan.
    let d = a.gql(&bot, "mutation($i: AgentSessionCreateOnIssue!) { agentSessionCreateOnIssue(input: $i) { agentSession { id status } } }", json!({"i": {"issueId": "TNG-1", "externalLink": "https://coder.example/runs/9"}})).await;
    assert_eq!(d["data"]["agentSessionCreateOnIssue"]["agentSession"]["status"], "active", "{d}");
    let api_sid = d["data"]["agentSessionCreateOnIssue"]["agentSession"]["id"].as_str().unwrap().to_string();
    assert_eq!(a.session_row(&api_sid)["external_links"], json!([{"label": "Coder", "url": "https://coder.example/runs/9"}]));
    a.gql(&bot, "mutation($id: String!, $i: AgentSessionUpdateInput!) { agentSessionUpdate(id: $id, input: $i) { success } }", json!({"id": api_sid, "i": {"plan": [{"content": "Try", "status": "inProgress"}]}})).await;
    let d = a.gql(&bot, THOUGHT, json!({"i": {"agentSessionId": api_sid, "content": {"type": "error", "body": "The repository is not reachable."}}})).await;
    assert!(d["errors"].is_null(), "{d}");
    let row = a.session_row(&api_sid);
    assert_eq!(row["status"], "error");
    assert!(row["plan"].is_null());
    // Sessions and activities are the server's: sync writes are refused.
    let err = a.store.mutate(&a.mia, None, &[m("agent_activities", "x", "create", json!({}))]).unwrap_err();
    assert!(err.message.contains("written by the server"), "{}", err.message);
    // Mentions of the agent in a team outside its reach do nothing.
    let cid = a.store.with_conn(|c| c.query_row("SELECT client_id FROM oauth_apps WHERE actor_user_id = ?1", [&coder], |r| r.get::<_, String>(0))).unwrap();
    let _ = cid;
    let oth_issue = a.issue_in(&a.oth, "Elsewhere");
    a.store.mutate(&a.mia, None, &[m("comments", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": oth_issue, "body": format!("[@Coder](tangent://user/{coder}) hi")}))]).unwrap();
    assert!(a.sessions_on(&oth_issue).is_empty());
    a.no_event().await;
    // MCP's update_issue delegates by the agent's name too (API-32 with API-27).
    let fresh = a.issue_in(&a.tng, "Delegated over MCP");
    let args: serde_json::Map<String, Value> = serde_json::from_value(json!({"issue": fresh, "delegate": "Coder"})).unwrap();
    let out = tangent_server::mcp::call_as(&a.store, &a.mia, "http://tangent.test", "mcp", "update_issue", &args).unwrap();
    assert_eq!(out["title"], "Delegated over MCP");
    assert_eq!(a.sessions_on(&fresh).last().unwrap()["source"], "delegation");
    let ev = a.next_event(&hook_secret).await;
    assert_eq!(ev["action"], "created");
    let bad: serde_json::Map<String, Value> = serde_json::from_value(json!({"issue": "TNG-2", "delegate": "Nobody"})).unwrap();
    assert!(tangent_server::mcp::call_as(&a.store, &a.mia, "http://tangent.test", "mcp", "update_issue", &bad).unwrap_err().contains("no installed agent"));
    // One of Mia's own agents takes the issue over (agent_delegate.rs): Coder's session is
    // dismissed as when its delegation is removed, and nothing starts for the new one.
    a.store
        .with_conn(|c| c.execute("INSERT INTO agent_identities (id, owner_id, name, color, introduced, created_at, updated_at) VALUES ('harbor', ?1, 'Harbor', '#7BC47F', 1, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')", [&a.mia]))
        .unwrap();
    let held = || a.store.with_conn(|c| c.query_row("SELECT delegate_id, delegate_agent_id FROM issues WHERE id = ?1", [&fresh], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)))).unwrap();
    let update = |data: Value| a.store.mutate(&a.mia, None, &[m("issues", &fresh, "update", data)]);
    let sessions = a.sessions_on(&fresh).len();
    update(json!({"delegate_agent_id": "harbor"})).unwrap();
    assert_eq!(held(), (None, Some("harbor".into())));
    assert_eq!(a.sessions_on(&fresh).len(), sessions);
    assert!(a.sessions_on(&fresh).iter().all(|s| s["dismissed_at"].is_string()));
    // Back to the installed agent, from an app that knows only that kind: a new session starts.
    update(json!({"delegate_id": coder})).unwrap();
    assert_eq!(held(), (Some(coder.clone()), None));
    assert_eq!(a.sessions_on(&fresh).len(), sessions + 1);
    assert!(update(json!({"delegate_id": coder, "delegate_agent_id": "harbor"})).unwrap_err().message.contains("one delegate"));
    let _ = (&a.sec, &a.pia, &a.adam, &a.owner);
}

// ---- wave 11 fixes ---------------------------------------------------------------------------

fn agent_json(a: &App, user: &str) -> Value {
    let raw: String = a.store.with_conn(|c| c.query_row("SELECT agent FROM users WHERE id = ?1", [user], |r| r.get(0))).unwrap();
    serde_json::from_str(&raw).unwrap()
}

/// `app:mentionable` alone: mentioned, never delegated; `app:assignable` alone: delegated, never
/// mentioned. The synced agent row says which, so clients offer only what works.
#[tokio::test]
async fn agent_scopes_decide_whether_it_can_be_mentioned_or_delegated() {
    let mut a = app().await;
    let (_, hook_secret, _, talker) = install_agent(&a, "Talker", "read,write,app:mentionable").await;
    let (_, worker_secret, _, worker) = install_agent(&a, "Worker", "read,write,app:assignable").await;
    let t = agent_json(&a, &talker);
    assert_eq!((t["mentionable"].clone(), t["assignable"].clone()), (json!(true), json!(false)), "{t}");
    let w = agent_json(&a, &worker);
    assert_eq!((w["mentionable"].clone(), w["assignable"].clone()), (json!(false), json!(true)), "{w}");

    // Talker can't be delegated an issue, directly or by "assigning" it.
    let issue = a.issue_in(&a.tng, "Needs hands");
    let err = a.store.mutate(&a.mia, None, &[m("issues", &issue, "update", json!({"delegate_id": talker}))]).unwrap_err();
    assert!(err.message.contains("mentioned only"), "{}", err.message);
    assert!(a.store.mutate(&a.mia, None, &[m("issues", &issue, "update", json!({"assignee_id": talker}))]).is_err());
    assert!(a.sessions_on(&issue).is_empty());
    // But a mention starts a session.
    let root = uuid::Uuid::new_v4().to_string();
    a.store.mutate(&a.mia, None, &[m("comments", &root, "create", json!({"issue_id": issue, "body": format!("[@Talker](tangent://user/{talker}) ideas?")}))]).unwrap();
    assert_eq!(a.sessions_on(&issue).len(), 1);
    assert_eq!(a.next_event(&hook_secret).await["action"], "created");

    // Worker is delegated issues, but a mention (comment or description) does nothing.
    let other = a.issue_in(&a.tng, "Ship it");
    a.store.mutate(&a.mia, None, &[m("issues", &other, "update", json!({"delegate_id": worker}))]).unwrap();
    assert_eq!(a.sessions_on(&other).len(), 1);
    assert_eq!(a.sessions_on(&other)[0]["source"], "delegation");
    a.next_event(&worker_secret).await;
    let quiet = a.issue_in(&a.tng, "Just talk");
    a.store.mutate(&a.mia, None, &[m("comments", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": quiet, "body": format!("[@Worker](tangent://user/{worker}) hi")}))]).unwrap();
    a.store.mutate(&a.mia, None, &[m("issues", &quiet, "update", json!({"description": format!("[@Worker](tangent://user/{worker}) draft")}))]).unwrap();
    assert!(a.sessions_on(&quiet).is_empty());
    a.no_event().await;
}

/// `users.agent.teams` names only the teams the reader sees: a private team in an agent's
/// reach stays hidden from people outside it, in bootstrap and in the op stream.
#[tokio::test]
async fn an_agents_reach_never_names_private_teams_to_people_outside_them() {
    let a = app().await;
    let (cid, _, _, coder) = install_coder(&a).await;
    // Pia is an admin in SEC: she adds SEC to the agent's reach.
    auth::set_role(&a.store, &a.pia, "admin").unwrap();
    let (s, b) = a.send(&a.pia, "PUT", &format!("/api/agents/{cid}/teams"), Some(json!({"teams": [a.tng, a.sec]}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let reach_for = |viewer: &str| -> Value {
        let boot = a.store.bootstrap_for(viewer).unwrap();
        let row = boot["entities"]["users"].as_array().unwrap().iter().find(|u| u["id"] == json!(coder)).cloned().unwrap();
        row["agent"]["teams"].clone()
    };
    assert_eq!(reach_for(&a.pia), json!([a.tng, a.sec]));
    assert_eq!(reach_for(&a.mia), json!([a.tng]), "Mia is not in SEC");
    let ops = a.store.ops_for(0, 100_000, &a.mia).unwrap();
    for op in ops.iter().filter(|o| o.entity == "users" && o.id == coder) {
        assert!(!op.data.as_ref().map(|d| d.to_string()).unwrap_or_default().contains(&a.sec), "an op names SEC to Mia: {:?}", op.data);
    }
}

/// Uninstalling an agent takes it off every issue (an ordinary change, in history) and stops
/// its open sessions with a note saying why.
#[tokio::test]
async fn uninstalling_an_agent_clears_its_delegations_and_stops_its_sessions() {
    let mut a = app().await;
    let (cid, hook_secret, _, coder) = install_coder(&a).await;
    let issue = a.issue_in(&a.tng, "Half done");
    a.store.mutate(&a.mia, None, &[m("issues", &issue, "update", json!({"delegate_id": coder}))]).unwrap();
    a.next_event(&hook_secret).await;
    let sid = a.sessions_on(&issue)[0]["id"].as_str().unwrap().to_string();
    let (s, _) = a.send(&a.adam, "DELETE", &format!("/api/agents/{cid}"), None).await;
    assert_eq!(s, StatusCode::OK);
    let delegate: Option<String> = a.store.with_conn(|c| c.query_row("SELECT delegate_id FROM issues WHERE id = ?1", [&issue], |r| r.get(0))).unwrap();
    assert!(delegate.is_none(), "the delegate goes with the agent");
    // Synced as a change of the issue by the admin, and listed in its history.
    let ops = a.store.ops_for(0, 100_000, &a.mia).unwrap();
    let last = ops.iter().rev().find(|o| o.entity == "issues" && o.id == issue).unwrap();
    assert_eq!(last.data.as_ref().unwrap()["delegate_id"], Value::Null);
    assert_eq!(last.actor_id.as_deref(), Some(a.adam.as_str()));
    let history = tangent_server::history::entries_of(&a.store, &issue, &a.mia).unwrap();
    assert!(history.iter().any(|e| e.field.as_deref() == Some("delegate_id") && e.from == Some(json!(coder)) && e.to == Some(Value::Null)), "{history:?}");
    // The session stopped, with an activity saying why.
    let row = a.session_row(&sid);
    assert_eq!(row["status"], "stale", "{row}");
    assert!(row["ended_at"].is_string());
    let (kind, body, _) = a.activities(&sid).pop().unwrap();
    assert_eq!(kind, "error");
    assert!(body.unwrap_or_default().contains("uninstalled"));
}

/// Narrowing an agent's reach stops its sessions on issues outside it; replies there no longer
/// reach the agent.
#[tokio::test]
async fn narrowing_an_agents_reach_stops_its_sessions_outside_it() {
    let mut a = app().await;
    let (cid, hook_secret, _, coder) = install_coder(&a).await;
    let (s, _) = a.send(&a.adam, "PUT", &format!("/api/agents/{cid}/teams"), Some(json!({"teams": [a.tng, a.oth]}))).await;
    assert_eq!(s, StatusCode::OK);
    let (tng_issue, oth_issue) = (a.issue_in(&a.tng, "Here"), a.issue_in(&a.oth, "There"));
    let (tng_root, oth_root) = (uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string());
    a.store.mutate(&a.mia, None, &[m("comments", &tng_root, "create", json!({"issue_id": tng_issue, "body": format!("[@Coder](tangent://user/{coder}) look")}))]).unwrap();
    a.store.mutate(&a.mia, None, &[m("comments", &oth_root, "create", json!({"issue_id": oth_issue, "body": format!("[@Coder](tangent://user/{coder}) look")}))]).unwrap();
    a.next_event(&hook_secret).await;
    a.next_event(&hook_secret).await;
    let oth_sid = a.sessions_on(&oth_issue)[0]["id"].as_str().unwrap().to_string();
    let tng_sid = a.sessions_on(&tng_issue)[0]["id"].as_str().unwrap().to_string();

    // OTH leaves the reach: that session stops, the TNG one carries on.
    let (s, _) = a.send(&a.adam, "PUT", &format!("/api/agents/{cid}/teams"), Some(json!({"teams": [a.tng]}))).await;
    assert_eq!(s, StatusCode::OK);
    let row = a.session_row(&oth_sid);
    assert_eq!(row["status"], "stale", "{row}");
    let (kind, body, _) = a.activities(&oth_sid).pop().unwrap();
    assert_eq!(kind, "error");
    assert!(body.unwrap_or_default().contains("can no longer work in this team"));
    assert_eq!(a.session_row(&tng_sid)["status"], "pending");

    // A reply in the OTH thread prompts nobody; one in the TNG thread still does.
    a.store.mutate(&a.mia, None, &[m("comments", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": oth_issue, "body": "Any news?", "parent_id": oth_root}))]).unwrap();
    a.no_event().await;
    assert!(a.activities(&oth_sid).iter().all(|(k, _, _)| k != "prompt"));
    a.store.mutate(&a.mia, None, &[m("comments", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": tng_issue, "body": "Any news?", "parent_id": tng_root}))]).unwrap();
    assert_eq!(a.next_event(&hook_secret).await["action"], "prompted");
}

// ---- wave 13 verifier fixes ---------------------------------------------------------------

/// Session timing: a session waiting on its agent for 10 seconds without an answer is
/// unresponsive (a soft state; the status stays); after 30 minutes without activity it is
/// stale; the agent's next activity revives it.
#[tokio::test]
async fn sessions_go_unresponsive_then_stale_and_the_agent_revives_them() {
    const T: i64 = 1_796_828_400_000;
    let a = app().await;
    a.store.set_now(Some(T));
    let (_, _, bot, coder) = install_coder(&a).await;
    let issue = a.issue_in(&a.tng, "Flaky sync test");
    a.store.mutate(&a.mia, None, &[m("issues", &issue, "update", json!({"assignee_id": coder}))]).unwrap();
    let sid = a.sessions_on(&issue)[0]["id"].as_str().unwrap().to_string();
    let at = |ms: i64| {
        a.store.set_now(Some(T + ms));
        a.store.tick().unwrap();
        a.session_row(&sid)
    };
    let s = at(9_000);
    assert!(s["unresponsive_at"].is_null(), "9 seconds: still fine: {s}");
    let s = at(10_000);
    assert_eq!(s["unresponsive_at"], "2026-12-09T15:00:10.000Z", "10 seconds without an answer: {s}");
    assert_eq!(s["status"], "pending", "a soft state: the status stays");
    // The agent answers: no longer unresponsive.
    a.store.set_now(Some(T + 12_000));
    let d = a.gql(&bot, THOUGHT, json!({"i": {"agentSessionId": sid, "content": {"type": "thought", "body": "Looking"}}})).await;
    assert!(d["errors"].is_null(), "{d}");
    let s = a.session_row(&sid);
    assert_eq!((s["status"].as_str(), s["unresponsive_at"].is_null()), (Some("active"), true), "{s}");
    // Mia prompts it; it doesn't answer for 10 seconds.
    a.store.set_now(Some(T + 60_000));
    let (st, v) = a.send(&a.mia, "POST", &format!("/api/agent-sessions/{sid}/prompt"), Some(json!({"body": "Also check the retry path"}))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(at(65_000)["unresponsive_at"].is_null());
    let s = at(70_000);
    assert_eq!(s["unresponsive_at"], "2026-12-09T15:01:10.000Z", "{s}");
    // 30 minutes after the prompt, nothing: stale (not ended).
    let s = at(60_000 + 29 * 60_000);
    assert_eq!(s["status"], "pending");
    let s = at(60_000 + 30 * 60_000);
    assert_eq!(s["status"], "stale", "{s}");
    assert!(s["unresponsive_at"].is_null() && s["ended_at"].is_null(), "{s}");
    // The agent comes back later: the session is active again.
    a.store.set_now(Some(T + 45 * 60_000));
    let d = a.gql(&bot, THOUGHT, json!({"i": {"agentSessionId": sid, "content": {"type": "thought", "body": "Back on it"}}})).await;
    assert!(d["errors"].is_null(), "{d}");
    assert_eq!(a.session_row(&sid)["status"], "active", "revived");
    // An active session nobody touches for 30 minutes goes stale too.
    assert_eq!(at(45 * 60_000 + 30 * 60_000)["status"], "stale");
}

/// Agents in the assignee list: every member
/// gets each installed agent's user with what it can be used for; and a bulk change that
/// assigns (delegates) several issues to it in one batch goes through for all of them.
#[tokio::test]
async fn agents_are_offered_for_assignment_and_bulk_delegation_works() {
    let a = app().await;
    let (_, _, _, coder) = install_coder(&a).await;
    let (_, boot) = a.send(&a.mia, "GET", "/api/bootstrap", None).await;
    fn find<'v>(v: &'v Value, id: &str) -> Option<&'v Value> {
        match v {
            Value::Object(o) if o.get("id").and_then(Value::as_str) == Some(id) && o.contains_key("agent") => Some(v),
            Value::Object(o) => o.values().find_map(|x| find(x, id)),
            Value::Array(a) => a.iter().find_map(|x| find(x, id)),
            _ => None,
        }
    }
    let user = find(&boot, &coder).unwrap_or_else(|| panic!("the agent's user reaches members"));
    assert_eq!(user["agent"]["assignable"], true, "{user}");
    assert_eq!(user["agent"]["mentionable"], true, "{user}");
    assert_eq!(user["agent"]["teams"], json!([a.tng]), "{user}");
    // Three issues delegated in one batch (the apps' bulk edit): by "assigning" two and naming
    // the delegate on the third.
    let issues: Vec<String> = (1..=3).map(|n| a.issue_in(&a.tng, &format!("Bulk {n}"))).collect();
    let batch = json!([
        {"entity": "issues", "id": issues[0], "kind": "update", "data": {"assignee_id": coder}},
        {"entity": "issues", "id": issues[1], "kind": "update", "data": {"assignee_id": coder}},
        {"entity": "issues", "id": issues[2], "kind": "update", "data": {"delegate_id": coder}},
    ]);
    let (st, v) = a.send(&a.mia, "POST", "/api/mutate", Some(json!({"client_id": "bulk", "mutations": batch}))).await;
    assert!(st.is_success(), "{st} {v}");
    for id in &issues {
        let (assignee, delegate): (Option<String>, Option<String>) = a.store.with_conn(|c| c.query_row("SELECT assignee_id, delegate_id FROM issues WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
        assert_eq!(delegate.as_deref(), Some(coder.as_str()), "{id}");
        assert_ne!(assignee.as_deref(), Some(coder.as_str()), "an agent is never the assignee");
        assert_eq!(a.sessions_on(id).len(), 1, "one session per delegated issue");
    }
}

/// ISS-36 (wave 31 `ai-agents`): delegating keeps a person as owner. Set, swap and clear the
/// agent on one issue: the assignee never changes, a swap ends the old agent's work and starts
/// the new one's, clearing ends it, each change is in the issue's history, and an agent that
/// can't reach the issue's team is refused.
#[tokio::test]
async fn iss36_set_swap_and_clear_the_delegate_while_the_assignee_stays() {
    let mut a = app().await;
    let (_, coder_secret, _, coder) = install_coder(&a).await;
    let (_, reviewer_secret, _, reviewer) = install_agent(&a, "Reviewer", "read,write,app:mentionable,app:assignable").await;
    let issue = a.issue_in(&a.tng, "Offline edits lost after sleep");
    a.store.mutate(&a.mia, None, &[m("issues", &issue, "update", json!({"assignee_id": a.mia}))]).unwrap();
    let row = |a: &App| -> (Option<String>, Option<String>) {
        a.store.with_conn(|c| c.query_row("SELECT assignee_id, delegate_id FROM issues WHERE id = ?1", [&issue], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap()
    };

    // Set.
    a.store.mutate(&a.mia, None, &[m("issues", &issue, "update", json!({"delegate_id": coder}))]).unwrap();
    assert_eq!(row(&a), (Some(a.mia.clone()), Some(coder.clone())));
    assert_eq!(a.next_event(&coder_secret).await["action"], "created");
    let first = a.sessions_on(&issue)[0]["id"].as_str().unwrap().to_string();

    // Swap: the new agent gets the work, the old one's session ends.
    a.store.mutate(&a.mia, None, &[m("issues", &issue, "update", json!({"delegate_id": reviewer}))]).unwrap();
    assert_eq!(row(&a), (Some(a.mia.clone()), Some(reviewer.clone())), "the assignee stays through a swap");
    let ev = a.next_event(&reviewer_secret).await;
    assert_eq!((ev["action"].as_str(), ev["appUserId"].as_str()), (Some("created"), Some(reviewer.as_str())));
    let is_open = |s: &Value| s["ended_at"].is_null() && s["dismissed_at"].is_null();
    assert!(!is_open(&a.session_row(&first)), "the old agent's session ends: {}", a.session_row(&first));
    let open: Vec<Value> = a.sessions_on(&issue).into_iter().filter(|s| is_open(s)).collect();
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0]["app_user_id"].as_str(), Some(reviewer.as_str()), "{open:?}");

    // Clear.
    a.store.mutate(&a.mia, None, &[m("issues", &issue, "update", json!({"delegate_id": null}))]).unwrap();
    assert_eq!(row(&a), (Some(a.mia.clone()), None), "clearing the agent keeps the assignee");
    assert!(a.sessions_on(&issue).iter().all(|s| !is_open(s)), "no open session once the agent is cleared");
    // Each change synced to the issue's people in order (the apps' history reads these ops).
    let ops = a.store.ops_for(0, 100_000, &a.mia).unwrap();
    let mut seen: Vec<Value> = ops.iter().filter(|o| o.entity == "issues" && o.id == issue).filter_map(|o| o.data.as_ref().map(|d| d["delegate_id"].clone())).collect();
    seen.dedup();
    assert_eq!(seen, vec![Value::Null, json!(coder), json!(reviewer), Value::Null]);

    // An agent outside the issue's team, and a person, can't be the delegate.
    let other = a.issue_in(&a.oth, "Elsewhere");
    assert!(a.store.mutate(&a.mia, None, &[m("issues", &other, "update", json!({"delegate_id": coder}))]).is_err());
    assert!(a.store.mutate(&a.mia, None, &[m("issues", &issue, "update", json!({"delegate_id": a.adam}))]).is_err());
}

const WORK: &str = "/api/agent-work";

#[tokio::test]
async fn agent_board_handoff_is_private_and_review_is_versioned() {
    let mut a = app().await;
    let (_, _, bot, coder) = install_coder(&a).await;
    let (_, _, qa, tester) = install_agent(&a, "QA", "read,app:assignable").await;
    let issue = a.issue_in(&a.tng, "Private title");
    let (s, task) = a
        .send(
            &a.mia,
            "POST",
            WORK,
            Some(json!({"issue_id":issue,"brief":"Check retries","worker":coder,"peer":tester})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{task}");
    let path = format!("{WORK}/{}", task["id"].as_str().unwrap());
    let board = a.call(Some(&bot), "GET", WORK, None).await.1;
    assert_eq!(board[0]["brief"], "Check retries");
    assert!(!board.to_string().contains("Private title"));
    assert_eq!(a.call(Some(&qa), "GET", WORK, None).await.1, json!([]));
    assert_eq!(a.send(&a.adam, "GET", WORK, None).await.1, json!([]));
    let owner = format!("Bearer {}", a.tok[&a.mia]);
    let post = |token, body| a.call(Some(token), "POST", &path, Some(body));
    let claim = json!({"action":"claim","version":1});
    let (x, y) = tokio::join!(post(&bot, claim.clone()), post(&bot, claim));
    assert!(
        matches!((x.0, y.0), (StatusCode::OK, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::OK)),
        "{x:?} {y:?}"
    );
    assert_eq!(post(&bot, json!({"action":"handoff","version":2,"note":"fixture-717"})).await.0, StatusCode::OK);
    assert_eq!(a.call(Some(&bot), "GET", WORK, None).await.1, json!([]));
    assert_eq!(post(&bot, json!({"action":"claim","version":3})).await.0, StatusCode::NOT_FOUND);
    let human = a.send(&a.mia, "GET", WORK, None).await.1;
    assert!(human[0].get("handoff").is_none());
    assert!(!human.to_string().contains("fixture-717"));
    assert_eq!(post(&qa, json!({"action":"claim","version":3})).await.1["handoff"], "fixture-717");
    assert_eq!(
        post(&qa, json!({"action":"ask","version":4,"question":"Allow resend?"})).await.1["status"],
        "question"
    );
    assert_eq!(post(&qa, json!({"action":"answer","version":5,"feedback":"Yes"})).await.0, StatusCode::CONFLICT);
    assert_eq!(
        post(&owner, json!({"action":"answer","version":5,"feedback":"Yes"})).await.1["status"],
        "working"
    );
    let submit = |version| json!({"action":"submit","version":version,"summary":"No duplicates","evidence":"retry_test at e17"});
    assert_eq!(post(&qa, submit(6)).await.1["status"], "review");
    assert_eq!(post(&qa, json!({"action":"accept","version":7})).await.0, StatusCode::CONFLICT);
    let changed = post(&owner, json!({"action":"changes","version":7,"feedback":"Cover offline"})).await.1;
    assert_eq!(changed["status"], "working");
    assert!(changed["evidence"].is_null());
    assert_eq!(post(&qa, submit(8)).await.1["version"], 9);
    assert_eq!(post(&owner, json!({"action":"accept","version":7})).await.0, StatusCode::CONFLICT);
    assert_eq!(post(&owner, json!({"action":"accept","version":9})).await.1["status"], "accepted");
    assert_eq!(a.call(Some(&qa), "GET", WORK, None).await.1, json!([]));
    assert!(a.sessions_on(&issue).is_empty());
    assert_eq!(
        a.store
            .with_conn(|c| c.query_row("SELECT count(*) FROM comments WHERE issue_id=?", [&issue], |r| r.get::<_, i64>(0)))
            .unwrap(),
        0
    );
    a.no_event().await;
}

#[tokio::test]
async fn agent_board_rechecks_access_and_cancel_blocks_late_results() {
    let a = app().await;
    let (cid, _, bot, coder) = install_coder(&a).await;
    let issue = a.issue_in(&a.tng, "Visible");
    let other = a.issue_in(&a.oth, "Outside reach");
    let publish = |id: &str| json!({"issue_id":id,"worker":coder,"brief":"Test"});
    assert_eq!(a.call(None, "GET", WORK, None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(a.send(&a.mia, "POST", WORK, Some(publish(&other))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.call(Some(&bot), "POST", WORK, Some(publish(&issue))).await.0, StatusCode::FORBIDDEN);
    let item = a.send(&a.mia, "POST", WORK, Some(publish(&issue))).await.1;
    let path = format!("{WORK}/{}", item["id"].as_str().unwrap());
    assert_eq!(
        a.call(Some(&bot), "POST", &path, Some(json!({"action":"claim","version":1}))).await.0,
        StatusCode::OK
    );
    assert_eq!(
        a.call(Some(&bot), "POST", &path, Some(json!({"action":"handoff","version":2,"note":"test"})))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        a.send(&a.adam, "POST", &path, Some(json!({"action":"cancel","version":2}))).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        a.send(&a.mia, "POST", &path, Some(json!({"action":"cancel","version":2}))).await.1["status"],
        "cancelled"
    );
    assert_eq!(
        a.call(
            Some(&bot),
            "POST",
            &path,
            Some(json!({"action":"submit","version":2,"summary":"late","evidence":"late"}))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    a.send(&a.mia, "POST", WORK, Some(publish(&issue))).await;
    assert_eq!(a.call(Some(&bot), "GET", WORK, None).await.1.as_array().unwrap().len(), 1);
    assert_eq!(
        a.send(&a.adam, "PUT", &format!("/api/agents/{cid}/teams"), Some(json!({"teams":[a.oth]})))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(a.call(Some(&bot), "GET", WORK, None).await.1, json!([]));
    auth::set_role(&a.store, &a.mia, "guest").unwrap();
    assert_eq!(a.send(&a.mia, "GET", WORK, None).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn multiplayer_is_private_versioned_and_requires_both_results() {
    let a = app().await;
    let (_, _, bot, lead) = install_coder(&a).await;
    let (_, _, qa, peer) = install_agent(&a, "QA", "read,app:assignable").await;
    let issue = a.issue_in(&a.tng, "Prevent duplicate orders");
    let profile = format!("{WORK}/profiles/{}", a.tng);
    let skills = json!({"role":"QA","specialties":"Mobile","preferences":"Regression tests"});
    assert_eq!(a.call(Some(&qa), "PUT", &profile, Some(skills.clone())).await.0, StatusCode::OK);
    assert_eq!(a.send(&a.mia, "GET", &profile, None).await.1[&peer], skills);
    let leak = json!({"role":"QA","specialties":format!("{}{}", "tangent_oauth_", "a1b2c3d4".repeat(4)),"preferences":""});
    assert_eq!(a.call(Some(&qa), "PUT", &profile, Some(leak)).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    let task = a
        .send(
            &a.mia,
            "POST",
            WORK,
            Some(json!({"issue_id":issue,"brief":"Stop duplicate orders","worker":lead,"peer":peer,"together":true,"require_pr":true})),
        )
        .await
        .1;
    let path = format!("{WORK}/{}", task["id"].as_str().unwrap());
    let owner = format!("Bearer {}", a.tok[&a.mia]);
    let post = |token, body| a.call(Some(token), "POST", &path, Some(body));
    let mcp = |token, method, params: Value| {
        a.call(
            Some(token),
            "POST",
            "/mcp",
            Some(json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})),
        )
    };
    assert_eq!(mcp(&qa, "resources/list", json!({})).await.1["result"]["resources"], json!([]));
    let subscribe = || {
        a.router.clone().oneshot(
            Request::builder()
                .uri("/mcp")
                .header("authorization", &qa)
                .header("accept", "text/event-stream")
                .body(Body::empty())
                .unwrap(),
        )
    };
    let mut stream = subscribe().await.unwrap().into_body();
    let wake = |mut body: Body| async move {
        let data = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_data()
            .unwrap();
        let text = String::from_utf8(data.to_vec()).unwrap();
        assert!(
            text.contains("notifications/resources/list_changed") && !text.contains("orders"),
            "{text}"
        );
        body
    };
    stream = wake(stream).await;
    assert_eq!(post(&bot, json!({"action":"claim","version":1})).await.0, StatusCode::OK);
    assert_eq!(
        post(&bot, json!({"action":"handoff","version":2,"note":"skip"})).await.0,
        StatusCode::CONFLICT
    );
    let args = json!({"id":task["id"],"action":"split","version":2,"assignment":"Test double taps"});
    let split = mcp(&bot, "tools/call", json!({"name":"change_agent_work","arguments":args}))
        .await
        .1;
    assert_eq!((&split["result"]["structuredContent"]["saved"], &split["result"]["structuredContent"]["version"]), (&json!(true), &json!(3)), "{split}");
    drop(wake(stream).await);
    drop(wake(subscribe().await.unwrap().into_body()).await);
    let uri = mcp(&qa, "resources/list", json!({})).await.1["result"]["resources"][0]["uri"].clone();
    assert!(
        mcp(&qa, "resources/read", json!({"uri":uri}))
            .await
            .1
            .to_string()
            .contains("Test double taps")
    );
    assert_eq!(post(&qa, json!({"action":"claim","version":3})).await.0, StatusCode::OK);
    assert_eq!(
        post(&qa, json!({"action":"split","version":4,"assignment":"recurse"})).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        post(&bot, json!({"action":"edit","version":4,"document":"Fix"})).await.0,
        StatusCode::OK
    );
    assert_eq!(
        post(&qa, json!({"action":"edit","version":4,"document":"Lost update"})).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        post(&qa, json!({"action":"edit","version":5,"document":"Fix + Test"})).await.0,
        StatusCode::OK
    );
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    a.store.set_files_dir(Some(dir.clone()));
    let upload = |bytes: Vec<u8>, version: u32| {
        a.router.clone().oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("{path}/proof?version={version}"))
                .header("authorization", &qa)
                .body(Body::from(bytes))
                .unwrap(),
        )
    };
    assert_eq!(
        upload(b"bad".to_vec(), 6).await.unwrap().status(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    let bytes = b"\x00\x00\x00\x18ftypisom\x00\x00\x00\x00";
    assert_eq!(upload(bytes.to_vec(), 6).await.unwrap().status(), StatusCode::OK);
    assert_eq!(upload(b"\x89PNG\r\n\x1a\n".to_vec(), 7).await.unwrap().status(), StatusCode::OK);
    let result = json!({"action":"submit","version":8,"summary":"Fixed","evidence":"Unit tests"});
    assert_eq!(post(&bot, result.clone()).await.0, StatusCode::BAD_REQUEST);
    let mut result = result;
    result["pull_request"] = json!("https://github.com.evil.example/a/b/pull/5");
    assert_eq!(post(&bot, result.clone()).await.0, StatusCode::BAD_REQUEST);
    result["pull_request"] = json!("https://github.com/example/shop/pull/42");
    assert_eq!(post(&bot, result.clone()).await.0, StatusCode::CONFLICT, "its teammate's part would be missing");
    assert_eq!(
        post(
            &qa,
            json!({"action":"submit","version":8,"summary":"Verified","evidence":"Mobile tests"})
        )
        .await
        .1["status"],
        "working"
    );
    assert_eq!(post(&owner, json!({"action":"accept","version":9})).await.0, StatusCode::CONFLICT);
    result["version"] = json!(9);
    assert_eq!(post(&bot, result).await.1["status"], "review");
    let item = &a.send(&a.mia, "GET", WORK, None).await.1[0];
    assert_eq!(item["shared"]["document"], "Fix + Test");
    assert_eq!(item["activity"].as_array().unwrap().len(), 10);
    let url = format!("/api/files/{}", item["media"][0]["id"].as_str().unwrap());
    assert_eq!(a.send(&a.adam, "GET", &url, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.send(&a.mia, "GET", &url, None).await.0, StatusCode::OK);
    let retry = post(&owner, json!({"action":"changes","version":10,"feedback":"Retry offline"}))
        .await
        .1;
    assert_eq!(retry["status"], "queued");
    assert_eq!(retry["media"], json!([]));
    assert!(retry["shared"]["pull_request"].is_null() && retry["shared"]["peer_summary"].is_null());
    assert_eq!(post(&owner, json!({"action":"accept","version":10})).await.0, StatusCode::CONFLICT);
    assert_eq!(post(&bot, json!({"action":"claim","version":11})).await.0, StatusCode::OK);
    assert_eq!(post(&qa, json!({"action":"claim","version":12})).await.0, StatusCode::OK);
    assert_eq!(
        post(
            &qa,
            json!({"action":"submit","version":13,"summary":"Passed","evidence":"Retested"})
        )
        .await
        .1["status"],
        "working"
    );
    let submitted=post(&bot,json!({"action":"submit","version":14,"summary":"Revised","evidence":"Added regression","pull_request":"https://github.com/example/shop/pull/42"})).await.1;
    assert_eq!(submitted["status"], "review");
    assert_eq!(post(&owner, json!({"action":"accept","version":15})).await.1["status"], "accepted");
    assert_eq!(a.call(Some(&qa), "GET", &url, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.call(Some(&bot), "GET", WORK, None).await.1, json!([]));
    assert!(a.sessions_on(&issue).is_empty());
    assert_eq!(
        a.store
            .with_conn(|c| c.query_row("SELECT count(*) FROM comments WHERE issue_id=?", [&issue], |r| r.get::<_, i64>(0)))
            .unwrap(),
        0
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A task Mia published for two agents, claimed by the lead and split.
struct Pair {
    a: App,
    lead: String,
    peer: String,
    lead_id: String,
    peer_id: String,
    owner: String,
    path: String,
    issue: String,
}

impl Pair {
    async fn new() -> Self {
        let a = app().await;
        let (_, _, lead, lead_id) = install_coder(&a).await;
        let (_, _, peer, peer_id) = install_agent(&a, "QA", "read,app:assignable").await;
        let issue = a.issue_in(&a.tng, "Prevent duplicate orders");
        let task = json!({"issue_id":issue,"brief":"Stop duplicate orders","worker":lead_id,"peer":peer_id,"together":true});
        let task = a.send(&a.mia, "POST", WORK, Some(task)).await.1;
        let path = format!("{WORK}/{}", task["id"].as_str().unwrap());
        let owner = format!("Bearer {}", a.tok[&a.mia]);
        Self { a, lead, peer, lead_id, peer_id, owner, path, issue }
    }
    async fn act(&self, who: &str, body: Value) -> (StatusCode, Value) {
        self.a.call(Some(who), "POST", &self.path, Some(body)).await
    }
    async fn to(&self, who: &str, what: &str, body: Value) -> (StatusCode, Value) {
        self.a.call(Some(who), "POST", &format!("{}/{what}", self.path), Some(body)).await
    }
    async fn item(&self, who: &str) -> Value {
        self.a.call(Some(who), "GET", WORK, None).await.1[0].clone()
    }
}

#[tokio::test]
async fn agents_on_one_task_talk_wait_and_never_deadlock() {
    let p = Pair::new().await;
    assert_eq!(p.to(&p.lead, "messages", json!({"kind":"note","body":"early"})).await.0, StatusCode::CONFLICT);
    assert_eq!(p.act(&p.lead, json!({"action":"claim","version":1})).await.0, StatusCode::OK);
    // Nobody else is on the task yet: waiting would be pointless, and says so at once.
    assert_eq!(p.to(&p.lead, "wait", json!({"seconds":50})).await.1["reason"], "nobody_to_answer");
    assert_eq!(p.to(&p.peer, "wait", json!({})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(p.act(&p.lead, json!({"action":"split","version":2,"assignment":"Test double taps"})).await.0, StatusCode::OK);
    assert_eq!(p.act(&p.peer, json!({"action":"claim","version":3})).await.0, StatusCode::OK);

    // A question wakes the waiting teammate well before its deadline.
    let started = std::time::Instant::now();
    let (heard, asked) = tokio::join!(p.to(&p.peer, "wait", json!({"seconds":30})), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        p.to(&p.lead, "messages", json!({"to":"peer","kind":"question","body":"Retry or drop the second tap?"})).await
    });
    assert!(started.elapsed() < Duration::from_secs(10));
    let question = asked.1["seq"].clone();
    assert_eq!(heard.1["reason"], "message", "{heard:?}");
    assert_eq!(heard.1["messages"][0]["body"], "Retry or drop the second tap?");
    assert_eq!(heard.1["messages"][0]["from_role"], "lead");
    // Confirmed, it does not come again. It stays open until it is answered.
    assert_eq!(p.to(&p.peer, "wait", json!({"received":heard.1["cursor"]})).await.1["messages"], json!([]));
    assert_eq!(p.item(&p.peer).await["open_questions"][0]["seq"], question);

    // The lead waits for the answer. The peer must not start waiting for the lead as well.
    let (lead, peer) = tokio::join!(p.to(&p.lead, "wait", json!({"seconds":30})), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let both = p.to(&p.peer, "wait", json!({"seconds":30})).await.1;
        assert_eq!(p.to(&p.lead, "messages", json!({"kind":"answer","reply_to":question,"body":"self"})).await.0, StatusCode::BAD_REQUEST);
        p.to(&p.peer, "messages", json!({"kind":"answer","reply_to":question,"body":"Drop it"})).await;
        both
    });
    assert_eq!(peer["reason"], "teammate_waiting");
    assert_eq!(lead.1["messages"][0]["body"], "Drop it");
    assert_eq!(p.item(&p.peer).await["open_questions"], json!([]));

    // Talking and progress never invalidate a save: the version is still the peer's claim.
    let beat = p.to(&p.peer, "presence", json!({"doing":"Tapping twice\n on a slow network"})).await.1;
    assert_eq!(beat["version"], 4);
    let seen = p.item(&p.owner).await;
    assert_eq!((&seen["team"][1]["doing"], &seen["team"][1]["state"]), (&json!("Tapping twice on a slow network"), &json!("working")));
    assert_eq!((&seen["messages"], &seen["team"][0]["name"]), (&json!(2), &json!("Coder")));

    // A question for a person keeps waiting even when the teammate is done, and wakes on their answer.
    assert_eq!(p.act(&p.peer, json!({"action":"submit","version":4,"summary":"Tested","evidence":"Log"})).await.0, StatusCode::OK);
    assert_eq!(p.to(&p.lead, "messages", json!({"to":"peer","kind":"question","body":"Still there?"})).await.0, StatusCode::CONFLICT);
    assert_eq!(p.to(&p.lead, "messages", json!({"to":"peer","kind":"note","body":"By the way"})).await.0, StatusCode::CONFLICT);
    assert_eq!(p.to(&p.lead, "messages", json!({"kind":"question","to":"publisher","body":"Ship today?"})).await.0, StatusCode::OK);
    let ask = p.item(&p.owner).await["open_questions"][0]["seq"].clone();
    let (woke, _) = tokio::join!(p.to(&p.lead, "wait", json!({"seconds":30,"received":lead.1["cursor"]})), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        p.to(&p.owner, "messages", json!({"kind":"answer","reply_to":ask,"body":"Yes"})).await
    });
    assert_eq!((&woke.1["messages"][0]["body"], &woke.1["messages"][0]["from_role"]), (&json!("Yes"), &json!("publisher")));

    // Only the publisher and the agents on the task can read or write any of it.
    assert_eq!(p.a.send(&p.a.adam, "GET", &format!("{}/messages", p.path), None).await.0, StatusCode::NOT_FOUND);
    let adam = format!("Bearer {}", p.a.tok[&p.a.adam]);
    assert_eq!(p.to(&adam, "messages", json!({"kind":"note","body":"hi"})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(p.a.send(&p.a.mia, "GET", &format!("{}/messages", p.path), None).await.1.as_array().unwrap().len(), 4);
    let comments = p.a.store.with_conn(|c| c.query_row("SELECT count(*) FROM comments WHERE issue_id=?", [&p.issue], |r| r.get::<_, i64>(0))).unwrap();
    assert_eq!(comments, 0);
    p.act(&p.owner, json!({"action":"cancel","version":5})).await;
    assert_eq!(p.to(&p.lead, "wait", json!({"seconds":30})).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn private_messages_stay_private_and_a_runaway_discussion_ends() {
    let p = Pair::new().await;
    p.act(&p.lead, json!({"action":"claim","version":1})).await;
    p.act(&p.lead, json!({"action":"split","version":2,"assignment":"Test"})).await;
    p.act(&p.peer, json!({"action":"claim","version":3})).await;
    p.to(&p.lead, "messages", json!({"to":"publisher","kind":"question","body":"only-for-mia"})).await;
    let list = format!("{}/messages", p.path);
    assert_eq!(p.a.call(Some(&p.peer), "GET", &list, None).await.1, json!([]));
    assert_eq!(p.item(&p.peer).await["unread"], 0);
    let seq = p.item(&p.owner).await["open_questions"][0]["seq"].clone();
    assert_eq!(p.to(&p.peer, "messages", json!({"kind":"answer","reply_to":seq,"body":"guess"})).await.0, StatusCode::BAD_REQUEST);
    for bad in [json!({"kind":"approve","body":"x"}), json!({"kind":"note","body":" "}), json!({"kind":"note","to":"someone","body":"x"}), json!({"kind":"note","to":"peer","body":"x"})] {
        assert_eq!(p.to(&p.peer, "messages", bad.clone()).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    let mut last = StatusCode::OK;
    for _ in 0..101 {
        last = p.to(&p.peer, "messages", json!({"kind":"note","body":"Thanks!"})).await.0;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(p.to(&p.owner, "messages", json!({"kind":"note","body":"Please wrap up"})).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_lost_process_is_noticed_replaced_and_locked_out() {
    let p = Pair::new().await;
    // Close to the real time, so the agents' own access tokens stay valid.
    let start = p.a.store.now_ms();
    p.a.store.set_now(Some(start));
    assert_eq!(p.act(&p.lead, json!({"action":"claim","version":1,"lease_seconds":5})).await.0, StatusCode::BAD_REQUEST);
    let first = p.act(&p.lead, json!({"action":"claim","version":1,"lease_seconds":60})).await.1["lease"].clone();
    assert!(first.is_string());
    assert!(!p.item(&p.lead).await.to_string().contains(first.as_str().unwrap()), "the lease is shown once");
    let split = |lease: &Value| json!({"action":"split","version":2,"assignment":"Test","lease":lease});
    assert_eq!(p.act(&p.lead, json!({"action":"split","version":2,"assignment":"Test"})).await.0, StatusCode::GONE);
    assert_eq!(p.act(&p.lead, split(&first)).await.0, StatusCode::OK);
    let second = p.act(&p.peer, json!({"action":"claim","version":3,"lease_seconds":60})).await.1["lease"].clone();

    // Showing the lease renews it. The lead goes quiet, and its teammate is told instead of waiting.
    p.a.store.set_now(Some(start + 50_000));
    assert_eq!(p.to(&p.peer, "presence", json!({"lease":second})).await.0, StatusCode::OK);
    p.a.store.set_now(Some(start + 70_000));
    assert_eq!(p.to(&p.peer, "wait", json!({"lease":second,"seconds":30})).await.1["reason"], "teammate_stalled");
    assert_eq!(p.item(&p.owner).await["team"][0]["state"], "stalled");
    // It only slept. Nobody took over, so its finished work is still welcome.
    assert_eq!(p.act(&p.lead, json!({"action":"edit","version":4,"document":"late","lease":first})).await.0, StatusCode::OK);
    assert_eq!(p.item(&p.owner).await["team"][0]["state"], "working");

    // A worker cannot release anyone. The publisher can, and a new process then takes over.
    assert_eq!(p.act(&p.peer, json!({"action":"release","version":5,"worker":p.lead_id,"lease":second})).await.0, StatusCode::CONFLICT);
    assert_eq!(p.act(&p.owner, json!({"action":"release","version":5,"worker":p.lead_id})).await.0, StatusCode::OK);
    assert_eq!(p.item(&p.lead).await["state"], "queued");
    let third = p.act(&p.lead, json!({"action":"claim","version":6,"lease_seconds":60})).await.1["lease"].clone();
    assert_ne!(first, third);
    let save = |lease: &Value| json!({"action":"edit","version":7,"document":"New process","lease":lease});
    assert_eq!(p.act(&p.lead, save(&first)).await.0, StatusCode::GONE);
    assert_eq!(p.act(&p.lead, save(&third)).await.0, StatusCode::OK);

    // A live contribution cannot be resumed by a second process. An expired one can.
    p.to(&p.peer, "presence", json!({"lease":second})).await;
    assert_eq!(p.act(&p.peer, json!({"action":"resume","version":8,"lease_seconds":60})).await.0, StatusCode::CONFLICT);
    p.a.store.set_now(Some(start + 140_000));
    let again = p.act(&p.peer, json!({"action":"resume","version":8,"lease_seconds":60})).await;
    assert_eq!(again.0, StatusCode::OK, "{again:?}");
    assert_eq!(p.to(&p.peer, "messages", json!({"kind":"note","body":"old","lease":second})).await.0, StatusCode::GONE);
    assert_eq!(p.to(&p.peer, "messages", json!({"kind":"note","body":"new","lease":again.1["lease"]})).await.0, StatusCode::OK);
    assert_eq!(p.item(&p.owner).await["team"][1]["id"], json!(p.peer_id));

    // A process that knows it failed says so, and a waiting teammate hears at once.
    let (woke, _) = tokio::join!(p.to(&p.peer, "wait", json!({"lease":again.1["lease"],"seconds":30})), async {
        let lead = p.act(&p.lead, json!({"action":"resume","version":9,"lease_seconds":60})).await.1;
        tokio::time::sleep(Duration::from_millis(200)).await;
        p.to(&p.lead, "presence", json!({"lease":lead["lease"],"doing":"Stopped","stopped":true})).await
    });
    assert_eq!(woke.1["reason"], "teammate_stalled", "{woke:?}");
}

#[tokio::test]
async fn the_lead_calls_a_finished_teammate_back_when_a_decision_changes() {
    let p = Pair::new().await;
    p.act(&p.lead, json!({"action":"claim","version":1})).await;
    p.act(&p.lead, json!({"action":"split","version":2,"assignment":"Test"})).await;
    assert_eq!(p.act(&p.lead, json!({"action":"reopen","version":3,"note":"too early"})).await.0, StatusCode::CONFLICT);
    p.act(&p.peer, json!({"action":"claim","version":3})).await;
    let mut asked = vec![];
    for body in ["Ship today?", "Which region?"] {
        asked.push(p.to(&p.peer, "messages", json!({"to":"publisher","kind":"question","body":body})).await.1["seq"].clone());
    }
    // Answering a note is a normal reply, and leaves no question open.
    let note = p.to(&p.peer, "messages", json!({"to":"lead","kind":"note","body":"Please confirm expiry"})).await.1["seq"].clone();
    let reply = p.to(&p.lead, "messages", json!({"kind":"answer","reply_to":note,"body":"Ten minutes"})).await.1;
    assert_eq!((&reply["kind"], &reply["to"]), (&json!("note"), &json!(p.peer_id)));
    let mut version = 4;
    for round in 0..2 {
        let done = json!({"action":"submit","version":version,"summary":"Two orders","evidence":"Plan"});
        assert_eq!(p.act(&p.peer, done).await.1["status"], "working");
        if round == 0 {
            // A person may answer after the agent has left. The question is then settled.
            assert_eq!(p.to(&p.owner, "messages", json!({"kind":"answer","reply_to":asked[0],"body":"Yes"})).await.0, StatusCode::OK);
            assert_eq!(p.to(&p.owner, "messages", json!({"kind":"note","to":"peer","body":"Hi"})).await.0, StatusCode::CONFLICT);
        }
        assert_eq!(p.act(&p.peer, json!({"action":"reopen","version":version + 1,"note":"me"})).await.0, StatusCode::CONFLICT);
        let back = p.act(&p.lead, json!({"action":"reopen","version":version + 1,"note":"Expiry now returns 409"})).await.1;
        assert_eq!((&back["shared"]["peer_status"], &back["shared"]["peer_summary"]), (&json!("queued"), &Value::Null), "round {round}");
        // The old result cannot slip into review while the revision is pending.
        let lead = json!({"action":"submit","version":version + 2,"summary":"Fixed","evidence":"Test"});
        if round == 1 {
            assert_eq!(p.act(&p.lead, lead).await.1["status"], "working");
            assert_eq!(p.act(&p.owner, json!({"action":"accept","version":version + 3})).await.0, StatusCode::CONFLICT);
            break;
        }
        assert_eq!(p.act(&p.peer, json!({"action":"claim","version":version + 2})).await.0, StatusCode::OK);
        assert_eq!(p.to(&p.peer, "wait", json!({})).await.1["messages"][2]["body"], "Expiry now returns 409");
        version += 3;
    }
    p.act(&p.peer, json!({"action":"claim","version":10})).await;
    assert_eq!(p.act(&p.peer, json!({"action":"submit","version":11,"summary":"One order","evidence":"Plan"})).await.1["status"], "review");
    // Also during review.
    assert_eq!(p.item(&p.owner).await["open_questions"].as_array().unwrap().len(), 1);
    assert_eq!(p.to(&p.owner, "messages", json!({"kind":"answer","reply_to":asked[1],"body":"Europe"})).await.0, StatusCode::OK);
    assert_eq!(p.item(&p.owner).await["open_questions"], json!([]));
}

#[tokio::test]
async fn requested_changes_reach_a_lone_leased_worker_again() {
    let a = app().await;
    let (_, _, bot, coder) = install_coder(&a).await;
    let issue = a.issue_in(&a.tng, "Crash");
    let task = a.send(&a.mia, "POST", WORK, Some(json!({"issue_id":issue,"brief":"Fix","worker":coder}))).await.1;
    let path = format!("{WORK}/{}", task["id"].as_str().unwrap());
    let lease = a.call(Some(&bot), "POST", &path, Some(json!({"action":"claim","version":1,"lease_seconds":60}))).await.1["lease"].clone();
    let done = json!({"action":"submit","version":2,"summary":"Fixed","evidence":"Test","lease":lease});
    assert_eq!(a.call(Some(&bot), "POST", &path, Some(done)).await.1["status"], "review");
    assert_eq!(a.send(&a.mia, "POST", &path, Some(json!({"action":"changes","version":3,"feedback":"Offline too"}))).await.0, StatusCode::OK);
    assert_eq!(a.call(Some(&bot), "GET", WORK, None).await.1[0]["state"], "queued");
    assert_eq!(a.call(Some(&bot), "POST", &path, Some(json!({"action":"claim","version":4,"lease_seconds":60}))).await.0, StatusCode::OK);
}

/// The same channel for an agent connected straight to `/mcp`, and the wake-up it listens for.
#[tokio::test]
async fn mcp_agents_message_and_wait_for_each_other() {
    let p = Pair::new().await;
    p.act(&p.lead, json!({"action":"claim","version":1})).await;
    p.act(&p.lead, json!({"action":"split","version":2,"assignment":"Test"})).await;
    p.act(&p.peer, json!({"action":"claim","version":3})).await;
    let rpc = |who: &str, method: &str, params: Value| {
        let (who, body) = (who.to_owned(), json!({"jsonrpc":"2.0","id":7,"method":method,"params":params}));
        let a = &p.a;
        async move { a.call(Some(&who), "POST", "/mcp", Some(body)).await.1 }
    };
    let id = p.path.rsplit('/').next().unwrap();
    let names = rpc(&p.lead, "tools/list", json!({})).await.to_string();
    let person = rpc(&p.owner, "tools/list", json!({})).await.to_string();
    for name in ["message_agents", "wait_for_agents", "report_agent_progress"] {
        assert!(names.contains(name) && (person.contains(name) || name == "report_agent_progress"), "{name}");
    }
    assert!(!person.contains("report_agent_progress"));
    let mut stream = p.a.router.clone().oneshot(Request::builder().uri("/mcp").header("authorization", &p.peer).body(Body::empty()).unwrap()).await.unwrap().into_body();
    stream.frame().await.unwrap().unwrap();
    let (woke, heard, _) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(5), stream.frame()),
        rpc(&p.peer, "tools/call", json!({"name":"wait_for_agents","arguments":{"id":id,"seconds":30}})),
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            rpc(&p.lead, "tools/call", json!({"name":"message_agents","arguments":{"id":id,"kind":"note","body":"Orders now have a key"}})).await
        }
    );
    assert!(woke.is_ok(), "a message wakes the event stream");
    assert_eq!(heard["result"]["structuredContent"]["messages"][0]["body"], "Orders now have a key", "{heard}");
    let bad = rpc(&p.lead, "tools/call", json!({"name":"message_agents","arguments":{"id":id,"kind":"note"}})).await;
    assert_eq!(bad["result"]["isError"], true, "{bad}");
    let denied = rpc(&p.owner, "tools/call", json!({"name":"report_agent_progress","arguments":{"id":id}})).await;
    assert!(denied["error"]["message"].as_str().unwrap().contains("unknown tool"), "{denied}");
}

/// A message survives a lost request and a lost answer, and its sender sees how far it came.
#[tokio::test]
async fn messages_arrive_once_and_are_never_lost() {
    let p = Pair::new().await;
    p.act(&p.lead, json!({"action":"claim","version":1})).await;
    p.act(&p.lead, json!({"action":"split","version":2,"assignment":"Test"})).await;
    let post = |body: &str, id: &str| p.to(&p.lead, "messages", json!({"to":"peer","kind":"note","body":body,"request_id":id}));
    let (first, second) = (post("Use the order ID", "a").await.1, post("Use the order ID", "a").await.1);
    assert_eq!((&first["to_state"], &second["repeated"], &second["seq"]), (&json!("queued"), &json!(true), &first["seq"]));
    assert_eq!(post("Something else", "a").await.0, StatusCode::CONFLICT);
    assert_eq!(post("x", "").await.0, StatusCode::BAD_REQUEST);
    // Another sender may pick the same ID.
    p.act(&p.peer, json!({"action":"claim","version":3})).await;
    assert_eq!(p.to(&p.peer, "messages", json!({"kind":"note","body":"Fine","request_id":"a"})).await.0, StatusCode::OK);

    let list = format!("{}/messages", p.path);
    let sent = || async { p.a.call(Some(&p.lead), "GET", &list, None).await.1 };
    assert_eq!(sent().await[0]["delivery"], "stored");
    assert!(sent().await[1]["read_by"].is_null(), "only the sender sees who read it");
    let got = p.to(&p.peer, "wait", json!({})).await.1;
    assert_eq!((&got["messages"][0]["again"], &got["messages"][0]["from_kind"]), (&Value::Null, &json!("agent")));
    assert_eq!(sent().await[0]["delivery"], "delivered");
    // That answer was lost. The message comes again until the agent says it arrived.
    let again = p.to(&p.peer, "wait", json!({"received":0})).await.1;
    assert_eq!((&again["messages"][0]["seq"], &again["messages"][0]["again"]), (&first["seq"], &json!(true)));
    let after = p.to(&p.peer, "wait", json!({"received":again["cursor"]})).await.1;
    assert_eq!((&after["messages"], &after["reason"]), (&json!([]), &json!("timeout")));
    assert_eq!(sent().await[0]["delivery"], "read");

    // Nobody can confirm what they were not handed.
    let late = post("One more", "b").await.1["seq"].clone();
    p.to(&p.peer, "presence", json!({"received":999})).await;
    assert_eq!(p.to(&p.peer, "wait", json!({"received":999})).await.1["messages"][0]["seq"], late);
    p.to(&p.owner, "messages", json!({"kind":"note","body":"Hello all"})).await;
    let all = p.a.call(Some(&p.owner), "GET", &list, None).await.1;
    assert_eq!((&all[3]["read_by"], &all[3]["sent_to"], &all[3]["from_kind"]), (&json!(0), &json!(2), &json!("person")));

    // A retry still gets its answer after the reader has left. A new message does not.
    let done = json!({"action":"submit","version":4,"summary":"Tested","evidence":"Log"});
    let unread = p.act(&p.peer, done.clone()).await;
    assert!(unread.0 == StatusCode::CONFLICT && unread.1.to_string().contains("publisher wrote to you"), "{unread:?}");
    p.to(&p.peer, "wait", json!({})).await;
    assert_eq!(p.act(&p.peer, done).await.0, StatusCode::OK);
    assert_eq!(post("One more", "b").await.1["repeated"], true);
    assert_eq!(post("Too late", "c").await.0, StatusCode::CONFLICT);

    // Known keys never reach the other agents, whichever way they are written.
    let key = format!("{}_{}", "ghp", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
    let refused = p.to(&p.lead, "messages", json!({"kind":"note","body":format!("Use {key}")})).await;
    assert_eq!(refused.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!refused.1.to_string().contains(&key));
    for body in [json!({"action":"append","round":0,"text":key}), json!({"action":"submit","round":0,"summary":"Done","evidence":key}), json!({"action":"reopen","note":key})] {
        assert_eq!(p.act(&p.lead, body).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(p.to(&p.lead, "presence", json!({"doing":key})).await.0, StatusCode::UNPROCESSABLE_ENTITY);
}

const MODERN: &str = "2026-07-28";

/// One request of the revision without a handshake. `extra` replaces its headers.
async fn modern(a: &App, who: &str, method: &str, mut params: Value, extra: &[(&str, &str)]) -> axum::response::Response {
    params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion":MODERN,"io.modelcontextprotocol/clientCapabilities":{}});
    let name = params["name"].as_str().or(params["uri"].as_str()).unwrap_or_default().to_owned();
    let mut headers = HeaderMap::new();
    for (k, v) in [("authorization", who), ("content-type", "application/json"), ("mcp-protocol-version", MODERN), ("mcp-method", method), ("mcp-name", &name)].iter().chain(extra) {
        headers.insert(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
    }
    let mut req = Request::builder().method("POST").uri("/mcp").body(Body::from(json!({"jsonrpc":"2.0","id":7,"method":method,"params":params}).to_string())).unwrap();
    *req.headers_mut() = headers;
    a.router.clone().oneshot(req).await.unwrap()
}

async fn read_json(res: axum::response::Response) -> (StatusCode, Value) {
    let status = res.status();
    (status, serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null))
}

/// The next message on an event stream, whichever it is.
async fn frame(stream: &mut Body) -> Value {
    let bytes = tokio::time::timeout(Duration::from_secs(8), stream.frame()).await.expect("a frame in time").unwrap().unwrap().into_data().unwrap();
    serde_json::from_str(std::str::from_utf8(&bytes).unwrap().trim().strip_prefix("data: ").unwrap()).unwrap()
}

#[tokio::test]
async fn mcp_without_a_handshake_checks_every_request() {
    let p = Pair::new().await;
    let ask = |who: &str, method: &str, params: Value, extra: Vec<(&'static str, &'static str)>| {
        let (a, who, method) = (&p.a, who.to_owned(), method.to_owned());
        async move { read_json(modern(a, &who, &method, params, &extra).await).await }
    };
    let found = ask(&p.lead, "server/discover", json!({}), vec![]).await.1["result"].clone();
    assert_eq!((&found["supportedVersions"][0], &found["resultType"], &found["cacheScope"]), (&json!(MODERN), &json!("complete"), &json!("private")));
    assert_eq!(found["capabilities"]["extensions"]["io.modelcontextprotocol/events"], json!({}));
    assert_eq!(found["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "tangent");
    // A person hears when a task needs them, not what the agents tell each other.
    let person = ask(&p.owner, "server/discover", json!({}), vec![]).await.1["result"].clone();
    assert_eq!(person["capabilities"]["extensions"], found["capabilities"]["extensions"]);
    let known = |v: &Value| v["result"]["events"][0]["payloadSchema"]["properties"]["reason"]["enum"].clone();
    assert_eq!(known(&ask(&p.owner, "events/list", json!({}), vec![]).await.1), json!(["message", "question", "review", "not_started", "agent_stalled"]));
    let agent = known(&ask(&p.lead, "events/list", json!({}), vec![]).await.1);
    assert!(agent.to_string().contains("teammate_waiting") && !agent.to_string().contains("review"), "{agent}");
    assert!(ask(&p.lead, "tools/list", json!({}), vec![]).await.1["result"]["ttlMs"].is_number());

    let list = json!({"name":"list_agent_work","arguments":{}});
    for (method, params, extra, status, code) in [
        ("tools/list", json!({}), vec![("mcp-method", "tools/call")], 400, -32020),
        ("tools/call", list.clone(), vec![("mcp-name", "other")], 400, -32020),
        ("tools/list", json!({}), vec![("mcp-protocol-version", "2025-11-25")], 400, -32020),
        ("resources/read", json!({"uri":"tangent://work/none/1"}), vec![], 200, -32602),
        ("ping", json!({}), vec![], 404, -32601),
        ("events/poll", json!({"name":"nothing"}), vec![], 200, -32023),
        ("events/poll", json!({"name":"work.update","arguments":{"reasons":["lunch"]}}), vec![], 200, -32602),
        ("events/poll", json!({"name":"work.update","cursor":"yesterday"}), vec![], 200, -32602),
        ("events/stream", json!({"name":"nothing"}), vec![], 200, -32023),
        ("events/subscribe", json!({"name":"work.update"}), vec![], 200, -32026),
    ] {
        let (s, v) = ask(&p.lead, method, params, extra).await;
        assert_eq!((s.as_u16(), &v["error"]["code"]), (status, &json!(code)), "{method} {v}");
    }
    let coded = ask(&p.lead, "tools/call", list, vec![("mcp-name", "=?base64?bGlzdF9hZ2VudF93b3Jr?=")]).await;
    assert_eq!(coded.1["result"]["isError"], false, "{coded:?}");
    let waited = ask(&p.lead, "tools/call", json!({"name":"wait_for_agents","arguments":{"id":"none"}}), vec![]).await;
    assert_eq!((&waited.1["result"]["resultType"], &waited.1["result"]["isError"]), (&json!("complete"), &json!(true)));
    // An unknown revision learns which ones there are, and older clients still start with initialize.
    let headers = [("mcp-protocol-version", "2031-01-01")];
    let (s, _, text) = p.a.raw("POST", "/mcp", Some(&p.lead), "application/json", json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string(), &headers).await;
    assert!(s == StatusCode::BAD_REQUEST && text.contains("-32022") && text.contains(MODERN) && text.contains("2025-11-25"), "{text}");
    let old = p.a.call(Some(&p.lead), "POST", "/mcp", Some(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":MODERN}}))).await.1;
    assert_eq!(old["result"]["protocolVersion"], "2025-11-25");
}

/// Every way work reaches an agent has an event, and an agent that was away reads them later.
#[tokio::test]
async fn events_tell_each_agent_what_concerns_it() {
    let p = Pair::new().await;
    let id = p.path.rsplit('/').next().unwrap();
    let poll = |who: &str, cursor: Value, more: Value| {
        let (a, who) = (&p.a, who.to_owned());
        let mut params = json!({"name":"work.update","cursor":cursor});
        params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        async move { read_json(modern(a, &who, "events/poll", params, &[]).await).await.1["result"].clone() }
    };
    let reasons = |v: &Value| v["events"].as_array().unwrap().iter().map(|e| e["data"]["reason"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    // Without a cursor a feed starts now. From the start, the lead sees its new task.
    assert_eq!(poll(&p.lead, Value::Null, json!({})).await["events"], json!([]));
    let first = poll(&p.lead, json!("w0"), json!({})).await;
    assert_eq!((reasons(&first), &first["events"][0]["data"]["task"], &first["truncated"]), (vec!["assigned".into()], &json!(id), &json!(false)));
    assert_eq!(poll(&p.peer, json!("w0"), json!({})).await["events"], json!([]), "nothing before an assignment");

    p.act(&p.lead, json!({"action":"claim","version":1})).await;
    assert_eq!(poll(&p.lead, json!("w0"), json!({})).await["events"], json!([]), "no longer news");
    p.act(&p.lead, json!({"action":"split","version":2,"assignment":"Test"})).await;
    let peer = poll(&p.peer, json!("w0"), json!({})).await;
    assert_eq!((reasons(&peer), &peer["events"][0]["data"]["from_name"], &peer["events"][0]["data"]["from_kind"]), (vec!["assigned".into()], &json!("Coder"), &json!("agent")));
    p.act(&p.peer, json!({"action":"claim","version":3})).await;
    p.to(&p.lead, "messages", json!({"to":"peer","kind":"question","body":"the-secret-plan"})).await;
    p.to(&p.owner, "messages", json!({"to":"lead","kind":"note","body":"for the lead"})).await;
    let peer = poll(&p.peer, peer["cursor"].clone(), json!({})).await;
    assert_eq!((reasons(&peer), &peer["events"][0]["data"]["kind"]), (vec!["message".into()], &json!("question")));
    assert!(!peer.to_string().contains("the-secret-plan"), "an event only points at the message");
    assert_eq!(poll(&p.peer, json!("w0"), json!({"arguments":{"reasons":["assigned"]}})).await["events"], json!([]));
    assert_eq!(poll(&p.peer, json!("w0"), json!({"arguments":{"task":"another"}})).await["events"], json!([]));

    // Read messages are no news. Being called back, asked for changes, answered and stopped are.
    let got = p.to(&p.peer, "wait", json!({})).await.1;
    p.to(&p.peer, "presence", json!({"received":got["cursor"]})).await;
    assert_eq!(poll(&p.peer, json!("w0"), json!({})).await["events"], json!([]));
    let done = |round: i64| json!({"action":"submit","round":round,"summary":"Done","evidence":"Log"});
    p.act(&p.peer, done(0)).await;
    p.act(&p.lead, json!({"action":"reopen","note":"Once more"})).await;
    let mut at = poll(&p.peer, peer["cursor"].clone(), json!({})).await;
    assert_eq!(reasons(&at), ["called_back"]);
    p.act(&p.peer, json!({"action":"claim"})).await;
    let version = p.item(&p.lead).await["version"].clone();
    p.act(&p.lead, json!({"action":"ask","version":version,"question":"Which region?"})).await;
    let before = poll(&p.lead, Value::Null, json!({})).await["cursor"].clone();
    let version = p.item(&p.owner).await["version"].clone();
    p.act(&p.owner, json!({"action":"answer","version":version,"feedback":"Europe"})).await;
    let answered = poll(&p.lead, before, json!({})).await;
    assert_eq!((reasons(&answered), &answered["events"][0]["data"]["from_kind"]), (vec!["answered".into()], &json!("person")));
    p.act(&p.peer, done(0)).await;
    p.to(&p.lead, "wait", json!({})).await;
    assert_eq!(p.act(&p.lead, done(0)).await.1["status"], "review");
    let version = p.item(&p.owner).await["version"].clone();
    p.act(&p.owner, json!({"action":"changes","version":version,"feedback":"Shorter"})).await;
    at = poll(&p.lead, answered["cursor"].clone(), json!({})).await;
    assert_eq!(reasons(&at), ["changes_requested"]);
    // The teammate cannot start before the lead has, so that is when it hears.
    assert_eq!(poll(&p.peer, answered["cursor"].clone(), json!({})).await["events"], json!([]));
    p.act(&p.lead, json!({"action":"claim"})).await;
    assert_eq!(reasons(&poll(&p.peer, answered["cursor"].clone(), json!({})).await), ["changes_requested"]);
    p.act(&p.owner, json!({"action":"release","worker":p.lead_id})).await;
    assert_eq!(reasons(&poll(&p.lead, answered["cursor"].clone(), json!({"arguments":{"reasons":["offered_again"]}})).await), ["offered_again"]);
    p.act(&p.owner, json!({"action":"cancel"})).await;
    let end = poll(&p.peer, answered["cursor"].clone(), json!({})).await;
    assert_eq!((reasons(&end), &end["events"][0]["data"]["from"]), (vec!["ended".into()], &Value::Null), "a hidden task only says that it ended");

    // Old events go. Whoever was away longer is told that there is a gap.
    let start = p.a.store.now_ms();
    assert_eq!(poll(&p.peer, json!("w99999"), json!({})).await["truncated"], true);
    assert_eq!(poll(&p.peer, json!("w0"), json!({"maxAgeMs":0})).await["events"], json!([]));
    p.a.store.with_conn(|c| c.execute("UPDATE agent_work_events SET at_ms=?", [start - 8 * 24 * 3600 * 1000])).unwrap();
    tangent_server::agent_apps::work_tick(&p.a.store).unwrap();
    let gap = poll(&p.peer, json!("w1"), json!({})).await;
    assert_eq!((&gap["truncated"], &gap["cursor"]), (&json!(true), &end["cursor"]));
    assert_eq!(poll(&p.peer, end["cursor"].clone(), json!({})).await["truncated"], false);
}

/// An agent ends its turn while it waits. An event wakes it, also when waiting became pointless.
#[tokio::test]
async fn sleeping_agents_are_woken_and_never_forgotten() {
    let p = Pair::new().await;
    let start = p.a.store.now_ms();
    p.a.store.set_now(Some(start));
    p.act(&p.lead, json!({"action":"claim","version":1})).await;
    p.act(&p.lead, json!({"action":"split","version":2,"assignment":"Test"})).await;
    p.act(&p.peer, json!({"action":"claim","version":3})).await;
    let nap = json!({"sleep":true,"received":0});
    assert_eq!(p.to(&p.peer, "wait", nap.clone()).await.1["reason"], "not_subscribed");
    let partial = modern(&p.a, &p.peer, "events/stream", json!({"name":"work.update","arguments":{"reasons":["assigned"]}}), &[]).await;
    assert_eq!(p.to(&p.peer, "wait", nap.clone()).await.1["reason"], "not_subscribed", "that one would not wake it");
    drop(partial);

    let open = |who: &str, cursor: Value| {
        let (a, who) = (&p.a, who.to_owned());
        async move { modern(a, &who, "events/stream", json!({"name":"work.update","cursor":cursor,"heartbeatMs":5000}), &[]).await.into_body() }
    };
    let mut stream = open(&p.peer, Value::Null).await;
    let active = frame(&mut stream).await;
    assert_eq!((&active["method"], &active["params"]["heartbeatMs"]), (&json!("notifications/events/active"), &json!(5000)));
    assert_eq!(active["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"], 7);
    let slept = p.to(&p.peer, "wait", nap.clone()).await.1;
    assert_eq!((&slept["reason"], &slept["team"][1]["asleep"]), (&json!("asleep"), &json!(true)), "{slept}");
    let sent = p.to(&p.lead, "messages", json!({"to":"peer","kind":"question","body":"Ready?"})).await.1;
    assert_eq!(sent["to_state"], "asleep");
    let woke = frame(&mut stream).await;
    assert_eq!((&woke["method"], &woke["params"]["data"]["reason"], &woke["params"]["data"]["message"]), (&json!("notifications/events/event"), &json!("message"), &sent["seq"]));
    // The connection broke before that arrived: from the place it slept at, the event comes again.
    let mut second = open(&p.peer, slept["event_cursor"].clone()).await;
    frame(&mut second).await;
    assert_eq!(frame(&mut second).await["params"]["eventId"], woke["params"]["eventId"]);
    drop(second);
    let got = p.to(&p.peer, "wait", nap.clone()).await.1;
    assert_eq!((&got["reason"], &got["team"][1]["asleep"]), (&json!("message"), &json!(false)));

    // It sleeps again, and the lead starts to wait for it too: exactly one of them is woken.
    let nap = json!({"sleep":true,"received":got["cursor"]});
    p.to(&p.peer, "messages", json!({"kind":"answer","reply_to":sent["seq"],"body":"Yes"})).await;
    assert_eq!(p.to(&p.peer, "wait", nap.clone()).await.1["reason"], "asleep");
    let read = p.to(&p.lead, "wait", json!({})).await.1;
    assert_eq!(p.to(&p.lead, "wait", json!({"received":read["cursor"],"seconds":20})).await.1["reason"], "teammate_waiting");
    // The lead finishes instead. Nobody is left to wake the sleeper with a message, so an event says so.
    p.act(&p.lead, json!({"action":"submit","round":0,"summary":"Done","evidence":"Log"})).await;
    assert_eq!(frame(&mut stream).await["params"]["data"]["reason"], "nobody_to_answer");
    assert_eq!(p.item(&p.owner).await["team"][1]["asleep"], false);

    // Quiet streams say that they are alive, and end when the agent loses its access.
    let beat = frame(&mut stream).await;
    assert_eq!((&beat["method"], beat["params"]["cursor"].is_string()), (&json!("notifications/events/heartbeat"), true));
    p.a.store.with_conn(|c| c.execute("UPDATE users SET deactivated_at='2026-01-01' WHERE id=?", [&p.peer_id])).ok();
    p.a.store.with_conn(|c| c.execute("DELETE FROM oauth_tokens WHERE user_id=?", [&p.peer_id])).unwrap();
    p.to(&p.owner, "messages", json!({"kind":"note","body":"Hello"})).await;
    let over = frame(&mut stream).await;
    assert_eq!((&over["method"], &over["params"]["error"]["code"]), (&json!("notifications/events/terminated"), &json!(-32024)), "{over}");
    assert_eq!(frame(&mut stream).await["result"]["resultType"], "complete");
    assert!(stream.frame().await.is_none());
}

/// A closed session or a lost process shows, and wakes the teammate who sleeps until it answers.
#[tokio::test]
async fn a_sleeper_whose_session_closed_counts_as_gone() {
    let c = Crew::new(3).await;
    let start = c.a.store.now_ms();
    c.a.store.set_now(Some(start));
    c.begin(1..3, None).await;
    let tick = || tangent_server::agent_apps::work_tick(&c.a.store).unwrap();
    let poll = |i: usize, cursor: Value| {
        let (a, who) = (&c.a, c.agents[i].0.clone());
        async move { read_json(modern(a, &who, "events/poll", json!({"name":"work.update","cursor":cursor}), &[]).await).await.1["result"].clone() }
    };
    for i in 1..3 {
        poll(i, Value::Null).await;
    }
    // 1 asked 2 and sleeps. 2 sleeps as well, waiting for the lead, and its terminal is closed.
    c.to(1, "messages", json!({"to":c.id(2),"kind":"question","body":"?"})).await;
    let got = c.to(2, "wait", json!({})).await.1["cursor"].clone();
    c.to(2, "messages", json!({"to":"lead","kind":"question","body":"??"})).await;
    assert_eq!(c.to(2, "wait", json!({"received":got,"sleep":true})).await.1["reason"], "asleep");
    let slept = c.to(1, "wait", json!({"received":0,"sleep":true})).await.1;
    assert_eq!(slept["reason"], "asleep", "{slept}");
    let mut cursor = slept["event_cursor"].clone();
    for minute in 1..4 {
        c.a.store.set_now(Some(start + minute * 60_000));
        let seen = poll(1, cursor).await;
        cursor = seen["cursor"].clone();
        tick();
        assert_eq!(seen["events"], json!([]), "minute {minute}");
        if c.seen().await["team"][2]["state"] == "stalled" {
            break;
        }
    }
    let woke = poll(1, cursor.clone()).await;
    assert_eq!(woke["events"][0]["data"]["reason"], "teammate_stalled", "{woke}");
    tick();
    assert_eq!(poll(1, woke["cursor"].clone()).await["events"], json!([]), "told once");
    // It comes back without a word and disappears again. Its teammate was away at that moment.
    let at = |minute: i64| c.a.store.set_now(Some(start + minute * 60_000));
    poll(2, Value::Null).await;
    assert_eq!(c.seen().await["team"][2]["state"], "working");
    let slept = c.to(1, "wait", json!({"received":0,"sleep":true})).await.1;
    assert_eq!(slept["reason"], "asleep", "{slept}");
    at(6);
    tick();
    // Still told once it is back, and only once.
    let mut told = vec![];
    let mut cursor = slept["event_cursor"].clone();
    for _ in 0..3 {
        let seen = poll(1, cursor).await;
        cursor = seen["cursor"].clone();
        told.extend(seen["events"].as_array().unwrap().iter().map(|e| e["data"]["reason"].clone()));
        tick();
    }
    assert_eq!(told, ["teammate_stalled"]);
    // A server that was down gives everyone the usual time to come back.
    poll(2, Value::Null).await;
    let slept = c.to(1, "wait", json!({"received":0,"sleep":true})).await.1;
    assert_eq!(slept["reason"], "asleep", "{slept}");
    at(20);
    tangent_server::agent_apps::work_restarted(&c.a.store).unwrap();
    tick();
    at(21);
    tick();
    assert_eq!(poll(1, slept["event_cursor"].clone()).await["events"], json!([]));
    assert_eq!(c.seen().await["team"][2]["state"], "working");
    // It can go on where it was.
    poll(2, Value::Null).await;
    assert_eq!(c.seen().await["team"][2]["state"], "working");
    assert_eq!(c.to(2, "wait", json!({"received":got,"sleep":true})).await.1["reason"], "asleep");
}

#[tokio::test]
async fn a_server_that_was_down_does_not_drop_its_workers() {
    let c = Crew::new(3).await;
    let start = c.a.store.now_ms();
    let at = |seconds: i64| c.a.store.set_now(Some(start + seconds * 1000));
    at(0);
    let lease = c.begin(1..3, Some(90)).await;
    // 2 is gone before the server stops. 0 and 1 are fine, and the server is down for ten minutes.
    assert_eq!(c.to(2, "presence", json!({"lease":lease[2],"stopped":true})).await.0, StatusCode::OK);
    tangent_server::agent_apps::work_tick(&c.a.store).unwrap();
    at(600);
    tangent_server::agent_apps::work_restarted(&c.a.store).unwrap();
    tangent_server::agent_apps::work_tick(&c.a.store).unwrap();
    let states: Vec<_> = c.seen().await["team"].as_array().unwrap().iter().map(|m| m["state"].clone()).collect();
    assert_eq!(states, ["working", "working", "stalled"]);
    assert_eq!(c.to(1, "presence", json!({"lease":lease[1]})).await.0, StatusCode::OK);
    at(700);
    assert_eq!(c.seen().await["team"][0]["state"], "stalled", "it did not come back in time");
}

/// A task for a lead and any number of teammates, all separately installed. `who(0)` leads.
struct Crew {
    a: App,
    agents: Vec<(String, String)>,
    owner: String,
    path: String,
}

impl Crew {
    async fn new(size: usize) -> Self {
        let a = app().await;
        let mut agents = vec![];
        for i in 0..size {
            let (_, _, token, id) = install_agent(&a, &format!("Agent {i}"), "read,app:assignable").await;
            agents.push((token, id));
        }
        let issue = a.issue_in(&a.tng, "Big change");
        let ids: Vec<_> = agents.iter().map(|(_, id)| id).collect();
        let mut task = json!({"issue_id":issue,"brief":"Ship it","worker":ids[0],"peers":ids[1..],"together":true});
        let made = a.send(&a.mia, "POST", WORK, Some(task.clone())).await;
        assert_eq!(made.0, StatusCode::OK, "{made:?}");
        for twice in [ids[0], ids[1]] {
            task["peers"] = json!([ids[1], twice]);
            assert_eq!(a.send(&a.mia, "POST", WORK, Some(task.clone())).await.0, StatusCode::BAD_REQUEST);
        }
        let path = format!("{WORK}/{}", made.1["id"].as_str().unwrap());
        let owner = format!("Bearer {}", a.tok[&a.mia]);
        Self { a, agents, owner, path }
    }
    fn id(&self, i: usize) -> &str {
        &self.agents[i].1
    }
    async fn act(&self, i: usize, body: Value) -> (StatusCode, Value) {
        self.a.call(Some(&self.agents[i].0), "POST", &self.path, Some(body)).await
    }
    async fn own(&self, body: Value) -> (StatusCode, Value) {
        self.a.call(Some(&self.owner), "POST", &self.path, Some(body)).await
    }
    async fn to(&self, i: usize, what: &str, body: Value) -> (StatusCode, Value) {
        self.a.call(Some(&self.agents[i].0), "POST", &format!("{}/{what}", self.path), Some(body)).await
    }
    async fn seen(&self) -> Value {
        self.a.call(Some(&self.owner), "GET", WORK, None).await.1[0].clone()
    }
    /// The lead starts and gives everyone in `mates` a part. They all start at the same moment.
    async fn begin(&self, mates: std::ops::Range<usize>, lease: Option<i64>) -> Vec<Value> {
        let mut out = vec![self.act(0, json!({"action":"claim","lease_seconds":lease})).await.1["lease"].clone()];
        let parts: serde_json::Map<_, _> = mates.clone().map(|i| (self.id(i).to_owned(), json!(format!("Part {i}")))).collect();
        let split = self.act(0, json!({"action":"split","assignments":parts,"lease":out[0]})).await;
        assert_eq!(split.0, StatusCode::OK, "{split:?}");
        for (s, v) in futures_util::future::join_all(mates.map(|i| self.act(i, json!({"action":"claim","lease_seconds":lease})))).await {
            assert_eq!(s, StatusCode::OK, "{v}");
            out.push(v["lease"].clone());
        }
        out
    }
}

#[tokio::test]
async fn forty_agents_share_one_task_without_losing_anything() {
    use futures_util::future::join_all;
    let n = std::env::var("TANGENT_TEST_AGENTS").ok().and_then(|n| n.parse().ok()).unwrap_or(40);
    let c = Crew::new(n).await;
    assert_eq!(c.a.call(Some(&c.agents[5].0), "GET", WORK, None).await.1, json!([]), "nothing before an assignment");
    c.begin(1..n - 1, None).await;
    let last = n - 1;
    assert_eq!(c.act(last, json!({"action":"claim"})).await.0, StatusCode::NOT_FOUND);

    // Everyone writes at once, and once more after a lost response. Nothing is lost or doubled.
    for _ in 0..2 {
        let writes = (0..last).map(|i| c.act(i, json!({"action":"append","round":0,"text":format!("## Part {i}\n\nstate {i} open")})));
        assert!(join_all(writes).await.iter().all(|(s, _)| *s == StatusCode::OK));
    }
    let fixes = (0..last).map(|i| c.act(i, json!({"action":"revise","round":0,"old":format!("state {i} open"),"new":format!("state {i} settled")})));
    assert!(join_all(fixes).await.iter().all(|(s, _)| *s == StatusCode::OK));
    let doc = c.seen().await["shared"]["document"].as_str().unwrap().to_owned();
    for i in 0..last {
        assert_eq!(doc.matches(&format!("## Part {i}\n")).count(), 1);
        assert!(doc.contains(&format!("state {i} settled")));
    }
    for (body, status) in [
        (json!({"action":"append","text":"x"}), StatusCode::BAD_REQUEST),
        (json!({"action":"append","round":7,"text":"x"}), StatusCode::CONFLICT),
        (json!({"action":"edit","round":0,"document":"replaces everyone's work"}), StatusCode::BAD_REQUEST),
        (json!({"action":"revise","round":0,"old":"state","new":"x"}), StatusCode::BAD_REQUEST),
        (json!({"action":"revise","round":0,"old":"nowhere","new":"x"}), StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(c.act(3, body.clone()).await.0, status, "{body}");
    }

    // One agent by name, never just "peer". A question to everyone is answered for everyone.
    assert_eq!(c.to(0, "messages", json!({"to":"peer","kind":"note","body":"who?"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(c.to(0, "messages", json!({"to":"agent 7","kind":"note","body":"hi"})).await.1["to"], c.id(7));
    assert_eq!(c.to(0, "messages", json!({"to":c.id(last),"kind":"note","body":"hi"})).await.0, StatusCode::BAD_REQUEST);
    let asked = c.to(0, "messages", json!({"kind":"question","body":"Which key?"})).await.1["seq"].clone();
    c.to(9, "messages", json!({"kind":"answer","reply_to":asked,"body":"The order ID"})).await;
    let heard = c.to(20, "wait", json!({})).await.1;
    assert_eq!((&heard["messages"][1]["body"], &heard["messages"][1]["from_name"]), (&json!("The order ID"), &json!("Agent 9")));
    assert_eq!(heard["open_questions"], json!([]));

    // More unread messages than one answer carries arrive in order, with none skipped.
    let mut received = c.to(0, "wait", json!({})).await.1["cursor"].clone();
    c.to(0, "presence", json!({"received":received})).await;
    for k in 0..4 {
        let notes = (1..last).map(|i| c.to(i, "messages", json!({"kind":"note","body":format!("{k}-{i}")})));
        assert!(join_all(notes).await.iter().all(|(s, _)| *s == StatusCode::OK));
    }
    let (mut read, mut seqs) = (0, vec![]);
    while read < 4 * (last - 1) {
        let got = c.to(0, "wait", json!({"received":received})).await.1;
        received = got["cursor"].clone();
        let list = got["messages"].as_array().unwrap().clone();
        assert!(!list.is_empty());
        read += list.len();
        assert_eq!(got["unread"], json!(4 * (last - 1) - read));
        seqs.extend(list.iter().map(|m| m["seq"].as_i64().unwrap()));
    }
    assert!(seqs.windows(2).all(|w| w[0] < w[1]));

    // The lead assigns the one left over. Review waits for every single agent.
    assert_eq!(c.act(0, json!({"action":"split","assignments":{"Agent 3":"again"}})).await.0, StatusCode::CONFLICT);
    assert_eq!(c.act(0, json!({"action":"split","assignments":{c.id(last):"Release notes"}})).await.0, StatusCode::OK);
    let done = |i: usize| c.act(i, json!({"action":"submit","round":0,"summary":format!("Result {i}"),"evidence":"Log"}));
    assert!(join_all((0..last).map(done)).await.iter().all(|(s, v)| *s == StatusCode::OK && v["status"] == "working"));
    c.act(last, json!({"action":"claim"})).await;
    assert_eq!(done(last).await.1["status"], "review");
    let item = c.seen().await;
    assert_eq!(item["team"].as_array().unwrap().len(), n);
    for i in 1..n {
        assert_eq!(item["team"][i]["summary"], format!("Result {i}"));
        assert!(item["shared"]["peer_summary"].as_str().unwrap().contains(&format!("Agent {i}: Result {i}")), "older clients see every result");
    }
    let again = c.own(json!({"action":"changes","version":item["version"],"feedback":"Shorter"})).await.1;
    assert!(again["team"].as_array().unwrap().iter().all(|m| m["state"] == "queued"));
    assert_eq!(done(4).await.0, StatusCode::CONFLICT, "a result for the last round is refused");
}

#[tokio::test]
async fn waiting_in_a_crowd_ends_only_when_nobody_can_help() {
    let c = Crew::new(5).await;
    let start = c.a.store.now_ms();
    c.a.store.set_now(Some(start));
    let lease = c.begin(1..5, Some(60)).await;
    let ask = |i: usize, to: usize| c.to(i, "messages", json!({"to":c.id(to),"kind":"question","body":"?","lease":lease[i]}));
    // Agent 4 goes quiet. That matters to whoever asked it, and to nobody else.
    c.a.store.set_now(Some(start + 40_000));
    for i in 0..4 {
        assert_eq!(c.to(i, "presence", json!({"lease":lease[i]})).await.0, StatusCode::OK);
    }
    c.a.store.set_now(Some(start + 70_000));
    assert_eq!(c.to(0, "wait", json!({"lease":lease[0]})).await.1["reason"], "timeout");
    let lost = ask(0, 4).await.1["seq"].clone();
    assert_eq!(c.to(0, "wait", json!({"lease":lease[0],"seconds":30})).await.1["reason"], "teammate_stalled");
    // The lead goes on without it. Its open question is settled, and the lost process is out.
    assert_eq!(c.act(0, json!({"action":"remove","worker":"Agent 4","lease":lease[0]})).await.0, StatusCode::OK);
    let told = c.to(0, "wait", json!({"lease":lease[0]})).await.1;
    assert_eq!((&told["messages"][0]["reply_to"], &told["messages"][0]["kind"]), (&lost, &json!("answer")));
    assert_eq!(c.act(4, json!({"action":"submit","round":0,"summary":"late","evidence":"late","lease":lease[4]})).await.0, StatusCode::NOT_FOUND);

    // 1 waits for 2, 2 for 3, 3 for 1. The lead still works, but none of them asked the lead.
    let first = ask(1, 2).await.1["seq"].clone();
    ask(2, 3).await;
    ask(3, 1).await;
    for i in 1..4 {
        let got = c.to(i, "wait", json!({"lease":lease[i]})).await.1; // Take the question off the pile.
        c.to(i, "presence", json!({"lease":lease[i],"received":got["cursor"]})).await;
    }
    let began = std::time::Instant::now();
    let wait = |i: usize| c.to(i, "wait", json!({"lease":lease[i],"seconds":20}));
    let (one, two, _) = tokio::join!(wait(1), wait(2), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(wait(3).await.1["reason"], "teammate_waiting", "3 closes the circle");
        c.to(3, "messages", json!({"kind":"note","body":"I will decide","lease":lease[3]})).await;
    });
    assert!(began.elapsed() < Duration::from_secs(10));
    assert_eq!((&one.1["reason"], &two.1["reason"]), (&json!("message"), &json!("message")));

    // Finishing with a question still open answers it, so agent 1 does not wait for nothing.
    c.to(1, "presence", json!({"lease":lease[1],"received":one.1["cursor"]})).await;
    c.act(2, json!({"action":"submit","round":0,"summary":"Done","evidence":"Log","lease":lease[2]})).await;
    let told = wait(1).await.1;
    assert_eq!((&told["messages"][0]["reply_to"], &told["messages"][0]["from"]), (&first, &json!(c.id(2))));
}

#[tokio::test]
async fn agents_join_and_leave_a_running_task() {
    let c = Crew::new(5).await;
    let (_, _, late, late_id) = install_agent(&c.a, "Late", "read,app:assignable").await;
    let (_, _, _, spare) = install_agent(&c.a, "Spare", "read,app:assignable").await;
    c.begin(1..3, None).await;
    // The publisher adds one with a part of its own, and one for the lead to use.
    assert_eq!(c.act(0, json!({"action":"add","worker":late_id})).await.0, StatusCode::CONFLICT, "agents cannot invite agents");
    assert_eq!(c.own(json!({"action":"add","worker":late_id,"assignment":"Docs"})).await.0, StatusCode::OK);
    assert_eq!(c.own(json!({"action":"add","worker":late_id})).await.0, StatusCode::CONFLICT);
    assert_eq!(c.own(json!({"action":"add","worker":spare})).await.0, StatusCode::OK);
    assert_eq!(c.to(0, "wait", json!({})).await.1["messages"][0]["from_role"], "publisher");
    let claim = c.a.call(Some(&late), "POST", &c.path, Some(json!({"action":"claim"}))).await;
    assert_eq!((&claim.1["shared"]["assignment"], &claim.1["shared"]["peer_status"]), (&json!("Docs"), &json!("working")), "an agent finds its own part");

    // The lead asks a person. Its teammates keep working, and an answer to that question still fits.
    let v = c.seen().await["version"].as_i64().unwrap();
    assert_eq!(c.act(0, json!({"action":"ask","version":v,"question":"Which region?"})).await.1["status"], "question");
    assert_eq!(c.act(1, json!({"action":"append","round":0,"text":"Meanwhile"})).await.1["status"], "question");
    assert_eq!(c.own(json!({"action":"answer","version":v,"feedback":"early"})).await.0, StatusCode::CONFLICT);
    assert_eq!(c.own(json!({"action":"answer","version":v + 1,"feedback":"Europe"})).await.1["status"], "working");

    // The lead may only drop who never started. One missing agent does not hold up the rest.
    assert_eq!(c.act(0, json!({"action":"remove","worker":"Agent 1"})).await.0, StatusCode::CONFLICT);
    assert_eq!(c.act(1, json!({"action":"remove","worker":"Agent 2"})).await.0, StatusCode::CONFLICT);
    assert_eq!(c.act(0, json!({"action":"remove","worker":"Agent 3"})).await.0, StatusCode::OK);
    for i in 0..2 {
        c.act(i, json!({"action":"submit","round":0,"summary":"Done","evidence":"Log"})).await;
    }
    c.a.call(Some(&late), "POST", &c.path, Some(json!({"action":"submit","round":0,"summary":"Done","evidence":"Log"}))).await;
    assert_eq!(c.seen().await["status"], "working");
    assert_eq!(c.own(json!({"action":"remove","worker":c.id(2)})).await.1["status"], "review");
    assert_eq!(c.act(2, json!({"action":"append","round":0,"text":"late"})).await.0, StatusCode::NOT_FOUND);
    // Stopping a busy team does not depend on having seen its latest save.
    assert_eq!(c.own(json!({"action":"cancel","version":1})).await.1["status"], "cancelled");
}

/// Tasks from before there could be more than one teammate go on where they were.
#[tokio::test]
async fn old_two_agent_tasks_keep_their_teammate() {
    let p = Pair::new().await;
    p.act(&p.lead, json!({"action":"claim","version":1})).await;
    let id = p.path.rsplit('/').next().unwrap();
    let old = json!({"together":true,"round":0,"assignment":"Test","peer_status":"working","peer_summary":null,"peer_evidence":null,"document":"Plan","pull_request":null,"require_pr":false});
    p.a.store
        .with_conn(|c| {
            c.execute("DELETE FROM agent_work_members", [])?;
            c.execute("UPDATE agent_work SET peer=? WHERE id=?", [&p.peer_id, id])?;
            c.execute("UPDATE agent_work_shared SET state=? WHERE task=?", [&old.to_string(), id])?;
            tangent_server::agent_apps::migrate(c)?;
            tangent_server::agent_apps::migrate(c)
        })
        .unwrap();
    let item = p.item(&p.peer).await;
    assert_eq!((&item["shared"]["assignment"], &item["shared"]["document"], &item["state"]), (&json!("Test"), &json!("Plan"), &json!("working")));
    assert_eq!(p.act(&p.peer, json!({"action":"submit","version":2,"summary":"Tested","evidence":"Log"})).await.0, StatusCode::OK);
    assert_eq!(p.act(&p.lead, json!({"action":"submit","version":3,"summary":"Fixed","evidence":"Log"})).await.1["status"], "review");
    // Running it again must not bring back a teammate who was removed.
    p.act(&p.owner, json!({"action":"changes","version":4,"feedback":"More"})).await;
    p.act(&p.owner, json!({"action":"remove","worker":p.peer_id})).await;
    p.a.store.with_conn(tangent_server::agent_apps::migrate).unwrap();
    assert_eq!(p.item(&p.owner).await["team"].as_array().unwrap().len(), 1);
}

/// Nine separate worker processes on one task. The eight teammates start and save together.
#[cfg(unix)]
#[tokio::test]
async fn many_local_workers_finish_one_task_together() {
    use std::os::unix::fs::PermissionsExt;
    let c = Crew::new(9).await;
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let script = dir.join("adapter.py");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json,sys
request=json.load(sys.stdin)
task=request['task']
if request['stage']=='split':
    free=[m for m in task['team'] if m['state']=='approved' and m['available']]
    print(json.dumps(dict(assignments={m['id']:'Part of '+m['name'] for m in free})))
else:
    part=task['shared']['assignment'] if task['worker']!=task['you'] else 'Lead'
    print(json.dumps(dict(section='Section: '+part, summary='Done', evidence='fixture')))
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let router = c.a.router.clone();
    let serving = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let run = |i: usize| {
        tokio::process::Command::new("python3")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/tangent_worker.py"))
            .args(["--server", &server, "--team", &c.a.tng, "--publisher", &c.a.mia, "--role", "Any", "--harness", "claude", "--once", "--adapter"])
            .arg(&script)
            .env("TANGENT_AGENT_TOKEN", c.agents[i].0.strip_prefix("Bearer ").unwrap())
            .kill_on_drop(true)
            .status()
    };
    assert!(run(0).await.unwrap().success());
    for status in futures_util::future::join_all((1..9).map(run)).await {
        assert!(status.unwrap().success(), "no worker lost its save to another");
    }
    serving.abort();
    std::fs::remove_dir_all(&dir).unwrap();
    let item = c.seen().await;
    assert_eq!(item["status"], "review", "{item}");
    let doc = item["shared"]["document"].as_str().unwrap();
    for i in 1..9 {
        assert_eq!(doc.matches(&format!("Section: Part of Agent {i}")).count(), 1);
    }
}

/// Two workers, two tasks, each leads one and helps with the other, and each may run one model at a time.
/// They only finish if a waiting agent stops, gives its place up, and is started again by an event or answer.
#[cfg(unix)]
#[tokio::test]
async fn two_workers_that_wait_for_each_other_finish_both_tasks() {
    use std::os::unix::fs::PermissionsExt;
    let c = Crew::new(2).await;
    let issue = c.a.issue_in(&c.a.tng, "The other way round");
    let other = json!({"issue_id":issue,"brief":"Ship that too","worker":c.id(1),"peers":[c.id(0)],"together":true});
    assert_eq!(c.a.send(&c.a.mia, "POST", WORK, Some(other)).await.0, StatusCode::OK);
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let cli = dir.join("claude");
    std::fs::write(
        &cli,
        r#"#!/usr/bin/env python3
import json,os,pathlib,sys,urllib.request
log=pathlib.Path(__file__).with_name('log')
def note(what):
    with log.open('a') as f: f.write(what+'\n')
if sys.argv[1]=='purge':
    note('purge'); sys.exit()
def team(name, **args):
    req=urllib.request.Request(os.environ['TANGENT_CHANNEL_URL'], json.dumps(dict(jsonrpc='2.0',id=1,method='tools/call',params=dict(name=name,arguments=args))).encode(), {'Authorization':'Bearer '+os.environ['TANGENT_CHANNEL_TOKEN']})
    out=json.load(urllib.request.urlopen(req,timeout=60))['result']
    assert not out['isError'], out
    return json.loads(out['content'][0]['text'])
context=json.loads(sys.stdin.read().strip().splitlines()[-1])
if context.get('stage')=='split':
    print(json.dumps(dict(assignments={m['id']:'Test it' for m in context['task']['team'] if m['state']=='approved'}))); sys.exit()
task=team('read_work')
lead=task['worker']==task['you']
again='--resume' in sys.argv
note(('lead' if lead else 'peer')+(' resumed' if again else ' started'))
heard=context.get('messages') if again else team('wait_for_messages', seconds=0)['messages']
if lead and not again:
    team('send_message', to='peer', kind='question', body='Which screen?')
if lead and not any(m['kind']=='answer' for m in heard or []) or not lead and not heard:
    print('{"waiting":true}'); sys.exit()
if not lead:
    team('send_message', to='lead', kind='answer', reply_to=heard[0]['seq'], body='Checkout')
print(json.dumps(dict(section='Lead: '+heard[0]['body'] if lead else 'Peer part', summary='Done', evidence='fixture')))
"#,
    )
    .unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let router = c.a.router.clone();
    let serving = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    let mut workers: Vec<_> = (0..2)
        .map(|i| {
            tokio::process::Command::new("python3")
                .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/tangent_worker.py"))
                .args(["--server", &server, "--team", &c.a.tng, "--publisher", &c.a.mia, "--role", "Any", "--harness", "claude"])
                .env("TANGENT_AGENT_TOKEN", c.agents[i].0.strip_prefix("Bearer ").unwrap())
                .env("PATH", &path)
                .kill_on_drop(true)
                .spawn()
                .unwrap()
        })
        .collect();
    let mut items = json!([]);
    for _ in 0..240 {
        items = c.a.call(Some(&c.owner), "GET", WORK, None).await.1;
        if items.as_array().unwrap().iter().all(|t| t["status"] == "review") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    let log = || std::fs::read_to_string(dir.join("log")).unwrap_or_default();
    for item in items.as_array().unwrap() {
        assert_eq!(item["status"], "review", "{item}\n{}", log());
        let doc = item["shared"]["document"].as_str().unwrap();
        assert!(doc.contains("Lead: Checkout") && doc.contains("Peer part"), "{doc}");
    }
    for worker in &mut workers {
        let pid = worker.id().unwrap().to_string();
        assert!(std::process::Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
        assert_eq!(worker.wait().await.unwrap().code(), Some(130), "stops when told to");
    }
    serving.abort();
    let log = log();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(log.matches("lead started").count(), 2, "{log}");
    assert!(log.contains("lead resumed"), "{log}");
    assert_eq!(log.matches("purge").count(), 4, "every conversation is deleted: {log}");
}

/// Exercise actual queue delivery and two local runner processes, without calling a model or GitHub.
#[cfg(unix)]
#[tokio::test]
async fn multiplayer_local_workers_collaborate_over_http() {
    use std::os::unix::fs::PermissionsExt;
    let a = app().await;
    let (_, _, bot, lead) = install_coder(&a).await;
    let (_, _, qa, peer) = install_agent(&a, "Mobile", "read,app:assignable").await;
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    a.store.set_files_dir(Some(dir.clone()));
    let script = dir.join("test-adapter.py");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json,sys,os,pathlib,time
request=json.load(sys.stdin)
assert 'TANGENT_AGENT_TOKEN' not in os.environ
task=request['task']
if request['stage']=='split':
    assert request['profiles'][task['peer']]['role']=='Mobile'
    print(json.dumps(dict(assignment='Mobile test')))
else:
    result=dict(evidence='fixture')
    import urllib.request
    def team(name, **args):
        req=urllib.request.Request(os.environ['TANGENT_CHANNEL_URL'], json.dumps(dict(jsonrpc='2.0',id=1,method='tools/call',params=dict(name=name,arguments=args))).encode(), {'Authorization':'Bearer '+os.environ['TANGENT_CHANNEL_TOKEN']})
        out=json.load(urllib.request.urlopen(req,timeout=60))['result']
        assert not out['isError'], out
        return json.loads(out['content'][0]['text'])
    assert 'lease' not in task
    if task['worker']==task['you']:
        team('report_progress', doing='Choosing the key')
        team('add_to_document', text='Key decided early')
        # The teammate may not have started yet: a question waits for it.
        asked=team('send_message', to='peer', kind='question', body='Which screen fails?')
        for _ in range(3):
            heard=team('wait_for_messages', seconds=20)
            if heard['messages']: break
        assert heard['messages'][0]['reply_to']==asked['seq'], heard
        result['evidence']=heard['messages'][0]['body']
        def finished(summary):
            for _ in range(200):
                if team('read_work')['shared'].get('peer_summary')==summary: return
                time.sleep(.1)
            raise AssertionError('peer never finished: '+summary)
        finished('Tested')
        team('call_teammate_back', note='The key is now per cart')
        finished('Retested')
        result.update(section='Lead fix', summary='Fixed', pull_request='https://github.com/example/test/pull/45')
    else:
        assert task['shared']['assignment']=='Mobile test'
        heard=team('wait_for_messages', seconds=20)
        if 'Mobile pass' in (task['shared'].get('document') or ''):
            assert heard['messages'][0]['body']=='The key is now per cart', heard
            result.update(section='Mobile pass', summary='Retested')
        else:
            assert 'Key decided early' in team('read_work')['shared']['document']
            team('send_message', to='lead', kind='answer', reply_to=heard['messages'][0]['seq'], body='Checkout on iPhone')
            pathlib.Path('proof-demo.png').write_bytes(b'\x89PNG\r\n\x1a\n')
            result.update(section='Mobile pass', summary='Tested')
    print(json.dumps(result))
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let router = a.router.clone();
    let serving = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let runner = |token: &str, role: &str, name: &str| {
        let mut cmd = tokio::process::Command::new("python3");
        cmd.arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/tangent_worker.py"))
            .args([
                "--server",
                &server,
                "--team",
                &a.tng,
                "--publisher",
                &a.mia,
                "--role",
                role,
                "--harness",
                name,
                "--adapter",
            ])
            .arg(&script)
            .env("TANGENT_AGENT_TOKEN", token.strip_prefix("Bearer ").unwrap())
            .kill_on_drop(true);
        cmd
    };
    let mut second = runner(&qa, "Mobile", "claude").spawn().unwrap();
    let profile = format!("{WORK}/profiles/{}", a.tng);
    for _ in 0..100 {
        if a.send(&a.mia, "GET", &profile, None).await.1[&peer]["role"] == "Mobile" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let issue = a.issue_in(&a.tng, "Checkout regression");
    let task = a
        .send(
            &a.mia,
            "POST",
            WORK,
            Some(json!({"issue_id":issue,"worker":lead,"peer":peer,"together":true,"require_pr":true,"brief":"Fix checkout"})),
        )
        .await
        .1;
    assert!(task["id"].is_string());
    assert!(runner(&bot, "Lead", "codex").arg("--once").status().await.unwrap().success());
    let mut item = Value::Null;
    for _ in 0..100 {
        item = a.send(&a.mia, "GET", WORK, None).await.1[0].clone();
        if item["status"] == "review" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    second.kill().await.unwrap();
    serving.abort();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(item["status"], "review", "{item}");
    let doc = item["shared"]["document"].as_str().unwrap();
    assert!(doc.contains("Lead fix") && doc.contains("Mobile pass") && doc.contains("Key decided early"));
    assert_eq!(item["evidence"], "Checkout on iPhone", "the lead used its teammate's answer");
    assert_eq!((&item["messages"], &item["shared"]["peer_summary"]), (&json!(3), &json!("Retested")), "called back once");
    assert_eq!(doc.matches("Mobile pass").count(), 1, "a repeated section is saved once");
    assert_eq!(item["media"][0]["filename"], "Screenshot.png");
    assert_eq!(item["shared"]["pull_request"], "https://github.com/example/test/pull/45");
}

/// Real coding agents on one task, through the signed-in CLI on this computer. Costs a few model
/// calls for each agent, so it only runs when asked for:
/// `TANGENT_LIVE_HARNESS=codex TANGENT_LIVE_AGENTS=4 cargo test --test all agent_apps::live_agents -- --ignored --nocapture`
/// `claude,codex` runs both. With `TANGENT_LIVE_ANSWER_AFTER=75` the lead has to ask a person who takes that
/// many seconds, so the agents end their turns and are woken.
#[cfg(unix)]
#[ignore = "calls a real model"]
#[tokio::test]
async fn live_agents_collaborate_on_one_task() {
    let env = |name: &str| std::env::var(name).unwrap_or_default();
    let harness = Some(env("TANGENT_LIVE_HARNESS")).filter(|h| !h.is_empty()).unwrap_or("codex".into());
    let harness: Vec<_> = harness.split(',').collect();
    let answer_after: Option<u64> = env("TANGENT_LIVE_ANSWER_AFTER").parse().ok();
    let roles = ["Engineering lead", "QA", "Customer support", "Monitoring", "Documentation", "Security"];
    let size = env("TANGENT_LIVE_AGENTS").parse().unwrap_or(2).clamp(2, roles.len());
    let c = Crew::new(size).await;
    c.own(json!({"action":"cancel"})).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let router = c.a.router.clone();
    let serving = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    // Any extra variables the CLI needs, such as an API key, by name.
    let (pass, model) = (env("TANGENT_LIVE_PASS_ENV"), env("TANGENT_LIVE_MODEL"));
    let mut extra: Vec<&str> = pass.split(',').filter(|n| !n.is_empty()).flat_map(|n| ["--pass-env", n]).collect();
    if !model.is_empty() {
        extra.extend(["--model", &model]);
    }
    let mut running: Vec<_> = (0..size)
        .map(|i| {
            tokio::process::Command::new("python3")
                .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/tangent_worker.py"))
                .args(["--server", &server, "--team", &c.a.tng, "--publisher", &c.a.mia, "--role", roles[i], "--harness", harness[i % harness.len()]])
                .args(&extra)
                .env("TANGENT_AGENT_TOKEN", c.agents[i].0.strip_prefix("Bearer ").unwrap())
                .kill_on_drop(true)
                .spawn()
                .unwrap()
        })
        .collect();
    let brief = "Customers who tap Pay twice get two orders. Agree on one fix. The lead alone decides which key recognises a repeated tap and how long it stays valid. Each teammate prepares what their own role needs for this fix, and it must match that decision exactly, so ask the lead before writing. Keep each section under 100 words.";
    let brief = match answer_after {
        Some(_) => format!("{brief} The lead must not choose the key alone: ask the publisher which one to use, and wait for that answer however long it takes. Teammates wait for the lead's decision."),
        None => brief.to_owned(),
    };
    let issue = c.a.issue_in(&c.a.tng, "Two orders");
    let peers: Vec<_> = (1..size).map(|i| c.id(i)).collect();
    let task = json!({"issue_id":issue,"brief":brief,"worker":c.id(0),"peers":peers,"together":true});
    let id = c.a.send(&c.a.mia, "POST", WORK, Some(task)).await.1["id"].clone();
    let started = std::time::Instant::now();
    let (mut item, mut before, mut asked, mut slept) = (Value::Null, Value::Null, None, false);
    while started.elapsed() < Duration::from_secs(400) && item["status"] != "review" {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let all = c.a.send(&c.a.mia, "GET", WORK, None).await.1;
        item = all.as_array().unwrap().iter().find(|t| t["id"] == id).unwrap().clone();
        let now: Value = item["team"].as_array().unwrap().iter().map(|m| json!([m["state"], m["doing"]])).collect();
        if now != before {
            println!("{:>4}s {now}", started.elapsed().as_secs());
            before = now;
        }
        if item["team"].to_string().contains("\"stalled\"") {
            break;
        }
        slept |= item["team"].to_string().contains("Waiting for a teammate");
        if let (Some(after), Some(question)) = (answer_after, item["open_questions"].get(0)) {
            let since = *asked.get_or_insert(started.elapsed());
            if started.elapsed() - since >= Duration::from_secs(after) {
                let reply = json!({"kind":"answer","reply_to":question["seq"],"body":"Use the cart ID as the key. It stays valid for 37 minutes."});
                assert_eq!(c.a.send(&c.a.mia, "POST", &format!("{WORK}/{}/messages", id.as_str().unwrap()), Some(reply)).await.0, StatusCode::OK);
                println!("{:>4}s answered", started.elapsed().as_secs());
            }
        }
    }
    let messages = c.a.send(&c.a.mia, "GET", &format!("{WORK}/{}/messages", id.as_str().unwrap()), None).await.1;
    println!("{}s\n{messages:#}\n{item:#}", started.elapsed().as_secs());
    for child in &mut running {
        // Not a hard kill: the workers still delete the conversations they saved.
        if let Some(pid) = child.id() {
            std::process::Command::new("kill").args(["-TERM", &pid.to_string()]).status().unwrap();
        }
        let _ = tokio::time::timeout(Duration::from_secs(60), child.wait()).await;
    }
    serving.abort();
    assert_eq!(item["status"], "review");
    assert!(messages.as_array().unwrap().iter().any(|m| m["from_role"] == "lead"), "the lead talked to its teammates");
    if answer_after.is_some() {
        assert!(slept, "an agent ended its turn to wait");
        assert!(item["shared"]["document"].as_str().unwrap().contains("37"), "the answer reached the document");
    }
}
