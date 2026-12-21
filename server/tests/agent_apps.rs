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
    assert_eq!(split["result"]["structuredContent"]["shared"]["peer_status"], "queued", "{split}");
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
    assert_eq!(post(&bot, result).await.1["status"], "working");
    assert_eq!(post(&owner, json!({"action":"accept","version":9})).await.0, StatusCode::CONFLICT);
    assert_eq!(
        post(
            &qa,
            json!({"action":"submit","version":9,"summary":"Verified","evidence":"Mobile tests"})
        )
        .await
        .1["status"],
        "review"
    );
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
    if task['worker']==task['you']:
        time.sleep(.2)
        result.update(section='Lead fix', summary='Fixed', pull_request='https://github.com/example/test/pull/45')
    else:
        assert task['shared']['assignment']=='Mobile test'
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
    assert!(doc.contains("Lead fix") && doc.contains("Mobile pass"));
    assert_eq!(item["media"][0]["filename"], "Screenshot.png");
    assert_eq!(item["shared"]["pull_request"], "https://github.com/example/test/pull/45");
}
