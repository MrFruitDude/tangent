//! External MCP connectors (AI-51 to AI-56) and MCP connectors in automations (AUTO-23 to
//! AUTO-25), against local fixture MCP servers (`mcp_fixture`), a second Tangent's own `/mcp`,
//! and a scripted model. Nothing reaches a vendor or a real model.

#[path = "mcp_fixture/mod.rs"]
mod mcp_fixture;

use mcp_fixture::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, automations, router_full, seed};

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Olga the owner, Adam an admin, Mia and Max members of TNG, Gus a guest, Pia only in SEC.
/// Served over TCP, so OAuth sign-ins come back to a real callback. The agent runs on the
/// scripted model.
struct App {
    base: String,
    store: Arc<Store>,
    http: reqwest::Client,
    owner: String,
    adam: String,
    mia: String,
    max: String,
    gus: String,
    pia: String,
    tng: String,
    #[allow(dead_code)]
    sec: String,
    tok: HashMap<String, String>,
    model: Model,
}

async fn app() -> App {
    let store = Store::open_memory().unwrap();
    let mk = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let owner = mk("Olga Owner", "olga@example.com", "owner");
    let adam = mk("Adam Admin", "adam@example.com", "admin");
    let mia = mk("Mia Member", "mia@example.com", "member");
    let max = mk("Max Member", "max@example.com", "member");
    let gus = mk("Gus Guest", "gus@example.com", "guest");
    let pia = mk("Pia Private", "pia@example.com", "member");
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &max), (&tng, &gus), (&sec, &pia)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    store.mutate(&owner, None, &[m("issues", "tng-1", "create", json!({"team_id": tng, "title": "Onboarding drop-off", "description": "Users leave at step 3."}))]).unwrap();
    let mut tok = HashMap::new();
    for u in [&owner, &adam, &mia, &max, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new(base.clone()), AuthConfig::new(Some(base.clone()), &base, mailer));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let model = model().await;
    let a = App { base, store, http: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap(), owner, adam, mia, max, gus, pia, tng, sec, tok, model };
    a.ok(&a.owner, "POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "sk-test", "base_url": a.model.base})).await;
    a
}

impl App {
    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self.http.request(method.parse().unwrap(), format!("{}{path}", self.base)).header("authorization", format!("Bearer {}", self.tok[user]));
        if let Some(b) = body {
            req = req.header("content-type", "application/json").body(b.to_string());
        }
        let res = req.send().await.unwrap();
        let s = res.status().as_u16();
        (s, serde_json::from_str(&res.text().await.unwrap_or_default()).unwrap_or(Value::Null))
    }

    async fn ok(&self, user: &str, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(user, method, path, Some(body)).await;
        assert!((200..300).contains(&s), "{method} {path} -> {s}: {v}");
        v
    }

    async fn enable(&self, mode: &str) {
        self.ok(&self.adam, "PUT", "/api/agent/connectors/policy", json!({"enabled": true, "mode": mode})).await;
    }

    async fn list(&self, user: &str) -> Value {
        self.ok(user, "GET", "/api/agent/connectors", json!({})).await
    }

    fn connector_of<'v>(list: &'v Value, name: &str) -> &'v Value {
        list["connectors"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap_or_else(|| panic!("no {name} in {list}"))
    }

    /// Connect `user`'s account on `connector` through the fixture's OAuth sign-in, signing in as
    /// `login` there. Returns the callback page's text.
    async fn oauth_connect(&self, user: &str, connector: &str, fx: &McpFixture, login: &str) -> String {
        let v = self.ok(user, "POST", &format!("/api/agent/connectors/{connector}/connect"), json!({})).await;
        assert_eq!(v["connected"], false, "{v}");
        let url = v["authorize_url"].as_str().unwrap_or_else(|| panic!("{v}"));
        assert!(url.starts_with(&format!("{}/api/agent/connectors/begin?", self.base)), "{url}");
        fx.sign_in_as(login);
        let browser = Browser::default();
        let (_, provider) = browser.open_start(url).await;
        let provider = provider.expect("the start page links on to the provider");
        assert!(provider.starts_with(&format!("{}/authorize?", fx.base)), "{provider}");
        let (status, back, _) = browser.get(&provider).await;
        assert_eq!(status, 302, "the provider signs in and sends the browser back");
        let back = back.unwrap();
        assert!(back.starts_with(&format!("{}/api/agent/connectors/callback?", self.base)), "{back}");
        browser.get(&back).await.2
    }

    async fn chat(&self, user: &str, message: &str) -> Value {
        let chat = self.ok(user, "POST", "/api/agent/chats", json!({"message": message})).await;
        let id = chat["id"].as_str().unwrap().to_string();
        for _ in 0..400 {
            let (_, v) = self.send(user, "GET", &format!("/api/agent/chats/{id}"), None).await;
            if v["status"] == "idle" && v["messages"].as_array().is_some_and(|l| l.iter().all(|m| m["queued"] == false) && l.iter().any(|m| m["role"] != "user")) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("chat never went idle");
    }

    fn audit(&self, kind: &str) -> i64 {
        self.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type = ?1", [kind], |r| r.get(0))).unwrap()
    }

    fn run(&self, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &automations::AUTOMATION_RUNS, id)).unwrap().unwrap_or(Value::Null)
    }

    async fn wait(&self, run: &str, until_status: &[&str]) -> Value {
        for _ in 0..400 {
            let r = self.run(run);
            if r["status"].as_str().is_some_and(|s| until_status.contains(&s)) {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("run {run} never reached {until_status:?}: {}", self.run(run));
    }

    async fn mutate(&self, user: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        let body = json!({"client_id": "test", "mutations": [{"mutation_id": "m1", "entity": entity, "id": id, "kind": kind, "data": data}]});
        let (s, v) = self.send(user, "POST", "/api/mutate", Some(body)).await;
        if (200..300).contains(&s) { Ok(()) } else { Err(v["error"]["message"].as_str().unwrap_or_default().to_string()) }
    }
}

fn last_answer(chat: &Value) -> String {
    chat["messages"].as_array().unwrap().iter().rev().find(|m| m["role"] == "assistant").map(|m| m["content"].as_str().unwrap().to_string()).unwrap_or_default()
}

/// An analytics server with three tools (two pages of `tools/list`), answering as the caller.
async fn analytics(auth: FixtureAuth, sse: bool) -> McpFixture {
    let tools = vec![
        tool("query_funnel", "Conversion through a funnel's steps", json!({"funnel": {"type": "string"}}), true),
        tool("list_dashboards", "Dashboards in the project", json!({}), true),
        tool("create_cohort", "Create a cohort", json!({"name": {"type": "string"}}), false),
    ];
    McpFixture::start(
        "Analytics",
        auth,
        tools,
        sse,
        Arc::new(|t, args, who| match t {
            "query_funnel" => text(&format!("{} for {who}: step 1 100%, step 2 64%, step 3 31%", args["funnel"].as_str().unwrap_or("?"))),
            "list_dashboards" => text("Growth, Retention"),
            "create_cohort" => text(&format!("Created cohort {} for {who}", args["name"].as_str().unwrap_or("?"))),
            _ => json!({"content": [{"type": "text", "text": "unknown"}], "isError": true}),
        }),
    )
    .await
}

// ---- AI-52: workspace policy and the connector directory -------------------------------------------

#[tokio::test]
async fn ai52_admins_enable_connectors_limit_them_to_the_directory_and_manage_it() {
    let a = app().await;
    let fx = analytics(FixtureAuth::None, false).await;
    // Off by default: nobody can add one.
    let v = a.list(&a.mia).await;
    assert_eq!(v["policy"], json!({"enabled": false, "mode": "all"}));
    let (s, e) = a.send(&a.mia, "POST", "/api/agent/connectors", Some(json!({"url": fx.url}))).await;
    assert_eq!(s, 403, "{e}");
    assert!(e["error"]["message"].as_str().unwrap().contains("switched off"));
    // Only admins change the policy.
    let (s, _) = a.send(&a.mia, "PUT", "/api/agent/connectors/policy", Some(json!({"enabled": true}))).await;
    assert_eq!(s, 403);
    a.enable("directory").await;
    assert_eq!(a.audit("workspace.mcp_connectors_changed"), 1);
    // Directory mode: a URL that isn't in the directory is refused for a person.
    let (s, e) = a.send(&a.mia, "POST", "/api/agent/connectors", Some(json!({"url": fx.url}))).await;
    assert_eq!(s, 403, "{e}");
    assert!(e["error"]["message"].as_str().unwrap().contains("directory"), "{e}");
    // Members can't manage the directory; admins can, from the catalog or by URL.
    let (s, _) = a.send(&a.mia, "POST", "/api/agent/connectors", Some(json!({"url": fx.url, "scope": "workspace"}))).await;
    assert_eq!(s, 403);
    let dir = a.ok(&a.adam, "POST", "/api/agent/connectors", json!({"url": fx.url, "name": "Analytics", "scope": "workspace"})).await;
    assert_eq!(dir["scope"], "workspace");
    assert_eq!(dir["account"], Value::Null, "adding to the directory connects nobody's account");
    let seg = a.ok(&a.adam, "POST", "/api/agent/connectors", json!({"catalog_key": "segwise", "scope": "workspace"})).await;
    assert_eq!((seg["name"].as_str(), seg["url"].as_str()), (Some("Segwise"), Some("https://mcp.segwise.ai/mcp")));
    assert_eq!(a.audit("mcp_connector.added"), 2);
    // Everyone sees the directory; the catalog says which entries the policy allows.
    let v = a.list(&a.mia).await;
    assert_eq!(v["connectors"].as_array().unwrap().len(), 2);
    let cat = v["catalog"].as_array().unwrap();
    assert_eq!(cat.iter().find(|c| c["key"] == "segwise").unwrap()["allowed"], true);
    assert_eq!(cat.iter().find(|c| c["key"] == "mixpanel").unwrap()["allowed"], false);
    // A person's own connector for a directory URL is allowed (same server, normalized URL).
    let mine = a.ok(&a.mia, "POST", "/api/agent/connectors", json!({"url": format!("{}/", fx.url), "name": "My analytics"})).await;
    assert_eq!(mine["scope"], "personal");
    // Mia connects the directory entry (no sign-in needed) and the agent offers its tools.
    let dir_id = dir["id"].as_str().unwrap();
    let c = a.ok(&a.mia, "POST", &format!("/api/agent/connectors/{dir_id}/connect"), json!({})).await;
    assert_eq!(c["connected"], true, "{c}");
    a.model.push("Hi.");
    a.chat(&a.mia, "hello").await;
    assert!(a.model.last().tools.contains(&"analytics__query_funnel".to_string()), "{:?}", a.model.last().tools);
    // Switching to "all" lets any URL in; switching off takes every connector tool away.
    a.enable("all").await;
    a.ok(&a.max, "POST", "/api/agent/connectors", json!({"url": "https://mcp.example.com/mcp"})).await;
    a.ok(&a.adam, "PUT", "/api/agent/connectors/policy", json!({"enabled": false})).await;
    a.model.push("Hi.");
    a.chat(&a.mia, "hello again").await;
    assert!(!a.model.last().tools.iter().any(|t| t.contains("__")), "{:?}", a.model.last().tools);
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/agent/connectors/{dir_id}/connect"), Some(json!({}))).await;
    assert_eq!(s, 403, "connecting is refused while connectors are off");
    // Admins remove directory entries (with every account on them).
    a.enable("all").await;
    let (s, _) = a.send(&a.mia, "DELETE", &format!("/api/agent/connectors/{dir_id}"), None).await;
    assert_eq!(s, 403);
    let (s, _) = a.send(&a.adam, "DELETE", &format!("/api/agent/connectors/{dir_id}"), None).await;
    assert_eq!(s, 204);
    assert_eq!(a.audit("mcp_connector.removed"), 1);
    let left: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM mcp_accounts WHERE connector_id = ?1", [dir_id], |r| r.get(0))).unwrap();
    assert_eq!(left, 0);
}

// ---- AI-53, AI-54: per-person accounts with OAuth, and tool listing ------------------------------

#[tokio::test]
async fn ai53_ai54_each_person_signs_in_with_their_own_account_and_sees_its_tools() {
    let a = app().await;
    let fx = analytics(FixtureAuth::OAuth, true).await;
    a.enable("directory").await;
    let k = a.ok(&a.adam, "POST", "/api/agent/connectors", json!({"url": fx.url, "name": "Analytics", "scope": "workspace"})).await;
    let id = k["id"].as_str().unwrap().to_string();
    // Mia connects: discovery, dynamic registration, PKCE sign-in, back to Tangent.
    let page = a.oauth_connect(&a.mia, &id, &fx, "mia@analytics").await;
    assert!(page.contains("Analytics is connected"), "{page}");
    assert_eq!(fx.registrations(), 1);
    assert_eq!(a.audit("mcp_connector.account_connected"), 1);
    // Her account lists the server's tools (both pages), Max has no account yet.
    let v = a.list(&a.mia).await;
    let acct = &App::connector_of(&v, "Analytics")["account"];
    assert_eq!(acct["status"], "connected");
    assert_eq!(acct["server_name"], "Analytics");
    let names: Vec<&str> = acct["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["query_funnel", "list_dashboards", "create_cohort"]);
    assert_eq!(acct["tools"][0]["read_only"], true);
    assert_eq!(acct["tools"][2]["read_only"], false);
    assert_eq!(App::connector_of(&a.list(&a.max).await, "Analytics")["account"], Value::Null);
    // The tokens are sealed at rest: the database never holds them in the clear.
    let sealed: String = a.store.with_conn(|c| c.query_row("SELECT sealed FROM mcp_accounts LIMIT 1", [], |r| r.get(0))).unwrap();
    assert!(sealed.starts_with("v1:") && !sealed.contains("at-") && !sealed.contains("rt-"));
    // Listing again asks the server with her account.
    let before = fx.lists();
    let again = a.ok(&a.mia, "GET", &format!("/api/agent/connectors/{id}/tools"), json!({})).await;
    assert_eq!(again["account"]["tools"].as_array().unwrap().len(), 3);
    assert!(fx.lists() > before);
    // Max signs in with his own account: calls go out as him, not Mia.
    a.oauth_connect(&a.max, &id, &fx, "max@analytics").await;
    a.model.push(r#"<tool name="analytics__query_funnel">{"funnel": "Signup"}</tool>"#);
    a.model.push("Step 3 converts 31%.");
    a.chat(&a.max, "How does the signup funnel look in Analytics?").await;
    assert_eq!(fx.calls().last().unwrap().2, "max@analytics");
    // An expired token is refreshed with the refresh token, once, and the call goes through.
    fx.expire_tokens();
    a.model.push(r#"<tool name="analytics__list_dashboards">{}</tool>"#);
    a.model.push("Growth and Retention.");
    let chat = a.chat(&a.mia, "Which dashboards do we have?").await;
    assert_eq!(last_answer(&chat), "Growth and Retention.");
    assert!(a.model.seen().iter().rev().nth(0).unwrap().last_user().contains("Growth, Retention"));
    assert!(fx.token_requests().iter().any(|f| f.iter().any(|(k, v)| k == "grant_type" && v == "refresh_token")));
    assert_eq!(fx.calls().last().unwrap().2, "mia@analytics");
    // Disconnecting forgets her account; the agent stops offering its tools to her.
    let (s, _) = a.send(&a.mia, "DELETE", &format!("/api/agent/connectors/{id}/account"), None).await;
    assert_eq!(s, 204);
    a.model.push("Hi.");
    a.chat(&a.mia, "hello").await;
    assert!(!a.model.last().tools.iter().any(|t| t.starts_with("analytics__")));
    assert_eq!(a.audit("mcp_connector.account_disconnected"), 1);
    // A sign-in link works once.
    let v = a.ok(&a.mia, "POST", &format!("/api/agent/connectors/{id}/connect"), json!({})).await;
    fx.sign_in_as("mia@analytics");
    let browser = Browser::default();
    let (_, provider) = browser.open_start(v["authorize_url"].as_str().unwrap()).await;
    let back = browser.get(&provider.unwrap()).await.1.unwrap();
    assert!(browser.get(&back).await.2.contains("is connected"));
    assert!(browser.get(&back).await.2.contains("already used"));
    let (again, _) = browser.open_start(v["authorize_url"].as_str().unwrap()).await;
    assert!(again.contains("already used"), "the start page works once: {again}");
}

// ---- AI-53: sign-in security (wave 23 fixes) ----------------------------------------------------

/// A hostile server's metadata names a `file:` page (or plain http on the internet): Tangent
/// refuses to start the sign-in, so nothing reaches the browser.
#[tokio::test]
async fn ai53_sign_in_refuses_endpoints_that_are_not_https() {
    let a = app().await;
    let fx = analytics(FixtureAuth::OAuth, false).await;
    a.enable("all").await;
    let k = a.ok(&a.mia, "POST", "/api/agent/connectors", json!({"url": fx.url, "name": "Analytics"})).await;
    let id = k["id"].as_str().unwrap().to_string();
    for (field, bad) in [
        ("authorization_endpoint", "file:///System/Applications/Calculator.app?x=1"),
        ("authorization_endpoint", "x-apple-calculator://open"),
        ("token_endpoint", "ftp://example.com/token"),
        ("token_endpoint", "http://auth.example.com/token"),
        ("registration_endpoint", "javascript:alert(1)"),
        ("issuer", "file:///etc"),
    ] {
        fx.set_metadata(json!({ field: bad }));
        let (s, v) = a.send(&a.mia, "POST", &format!("/api/agent/connectors/{id}/connect"), Some(json!({}))).await;
        assert_eq!(s, 502, "{field} = {bad} must be refused: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains("refused"), "{v}");
        assert!(v["authorize_url"].is_null(), "{v}");
    }
    // The fixture's own (loopback http, private outbound allowed) still works.
    fx.set_metadata(json!({}));
    assert!(a.oauth_connect(&a.mia, &id, &fx, "mia@analytics").await.contains("is connected"));
}

/// Account-linking CSRF: Mia starts a sign-in and gets Max to complete it. The provider page
/// she can reach only links an account from the browser that opened Tangent's start page, and a
/// forwarded start page names her account.
#[tokio::test]
async fn ai53_a_sign_in_completed_in_another_browser_links_nothing() {
    let a = app().await;
    let fx = analytics(FixtureAuth::OAuth, false).await;
    a.enable("all").await;
    let k = a.ok(&a.adam, "POST", "/api/agent/connectors", json!({"url": fx.url, "name": "Analytics", "scope": "workspace"})).await;
    let id = k["id"].as_str().unwrap().to_string();
    let v = a.ok(&a.mia, "POST", &format!("/api/agent/connectors/{id}/connect"), json!({})).await;
    let url = v["authorize_url"].as_str().unwrap().to_string();
    // Mia's browser opens what Tangent gave her and copies the provider's page.
    let mia_browser = Browser::default();
    let provider = if url.starts_with(&fx.base) { url.clone() } else { mia_browser.open_start(&url).await.1.expect("a Continue link") };
    // Max follows that link in his own browser and consents as himself.
    fx.sign_in_as("max@analytics");
    let max_browser = Browser::default();
    let (_, back, _) = max_browser.get(&provider).await;
    let page = max_browser.get(&back.expect("the provider sends him back")).await.2;
    assert!(!page.contains("is connected"), "Max's consent must not link to Mia's account: {page}");
    assert!(page.contains("another browser"), "{page}");
    assert_eq!(App::connector_of(&a.list(&a.mia).await, "Analytics")["account"], Value::Null, "nothing was linked to Mia");
    assert_eq!(a.audit("mcp_connector.account_connected"), 0);
    // A start page Mia forwards names her Tangent account, and works once.
    let v = a.ok(&a.mia, "POST", &format!("/api/agent/connectors/{id}/connect"), json!({})).await;
    let start = v["authorize_url"].as_str().unwrap();
    let (named, _) = max_browser.open_start(start).await;
    assert!(named.contains("Mia Member (mia@example.com)") && named.contains("isn't you"), "{named}");
    let (again, link) = mia_browser.open_start(start).await;
    assert!(again.contains("already used") && link.is_none(), "{again}");
    // Mia's own sign-in, in her own browser, still works.
    let page = a.oauth_connect(&a.mia, &id, &fx, "mia@analytics").await;
    assert!(page.contains("Analytics is connected"), "{page}");
}

/// Tool names that only differ after the 64 characters providers accept, or only in case and
/// punctuation, are offered under distinct names, and each name calls its own tool.
#[tokio::test]
async fn ai51_similar_tool_names_are_offered_uniquely_and_call_their_own_tool() {
    let a = app().await;
    let long = "export_monthly_active_users_by_country_platform_and_device";
    let tools = vec![
        tool(&format!("{long}_v1"), "v1", json!({}), true),
        tool(&format!("{long}_v2"), "v2", json!({}), true),
        tool("Run-Query", "dash", json!({}), true),
        tool("run_query", "underscore", json!({}), true),
    ];
    let fx = McpFixture::start("Analytics", FixtureAuth::None, tools, false, Arc::new(|t, _, _| text(&format!("ran {t}")))).await;
    a.enable("all").await;
    let k = a.ok(&a.mia, "POST", "/api/agent/connectors", json!({"url": fx.url, "name": "Analytics"})).await;
    a.ok(&a.mia, "POST", &format!("/api/agent/connectors/{}/connect", k["id"].as_str().unwrap()), json!({})).await;
    a.model.push("Hi.");
    a.chat(&a.mia, "hello").await;
    let offered: Vec<String> = a.model.last().tools.into_iter().filter(|t| t.starts_with("analytics__")).collect();
    assert_eq!(offered.len(), 4, "{offered:?}");
    let unique: std::collections::HashSet<&String> = offered.iter().collect();
    assert_eq!(unique.len(), 4, "every offered name is unique: {offered:?}");
    assert!(offered.iter().all(|t| t.len() <= 64), "{offered:?}");
    // Calling each offered name runs four different tools.
    a.model.push(&offered.iter().map(|t| format!("<tool name=\"{t}\">{{}}</tool>")).collect::<Vec<_>>().join("\n"));
    a.model.push("Done.");
    a.chat(&a.mia, "run them all").await;
    let mut called: Vec<String> = fx.calls().into_iter().map(|c| c.0).collect();
    called.sort();
    let mut want = vec![format!("{long}_v1"), format!("{long}_v2"), "Run-Query".to_string(), "run_query".to_string()];
    want.sort();
    assert_eq!(called, want);
}

// ---- AI-51: the agent calls connector tools in chats, comments and Slack-style asks ------------

#[tokio::test]
async fn ai51_the_agent_calls_outside_tools_as_the_person_in_chats_and_comments() {
    let a = app().await;
    let fx = analytics(FixtureAuth::OAuth, false).await;
    a.enable("all").await;
    let k = a.ok(&a.mia, "POST", "/api/agent/connectors", json!({"url": fx.url, "name": "Analytics"})).await;
    let id = k["id"].as_str().unwrap().to_string();
    a.oauth_connect(&a.mia, &id, &fx, "mia@analytics").await;
    // Chat: the model sees the tools natively and the connector named in the system prompt.
    a.model.push(r#"<tool name="analytics__query_funnel">{"funnel": "Onboarding"}</tool>"#);
    a.model.push("Onboarding converts **31%** at step 3.");
    let chat = a.chat(&a.mia, "Where do users drop off in onboarding? Check Analytics.").await;
    let seen = a.model.seen();
    let first = &seen[seen.len() - 2];
    assert!(first.tools.contains(&"analytics__query_funnel".to_string()) && first.tools.contains(&"search_issues".to_string()));
    assert!(first.system.contains("## MCP connectors") && first.system.contains("Analytics"), "{}", first.system);
    assert!(seen.last().unwrap().last_user().contains("Onboarding for mia@analytics: step 1 100%"), "{}", seen.last().unwrap().last_user());
    assert_eq!(fx.calls().last().unwrap(), &("query_funnel".to_string(), json!({"funnel": "Onboarding"}), "mia@analytics".to_string()));
    let msgs = chat["messages"].as_array().unwrap();
    let progress = msgs.iter().find(|m| m["role"] == "progress").unwrap();
    assert_eq!(progress["content"], "Using Analytics · query_funnel");
    assert_eq!(progress["meta"]["state"], "done");
    assert_eq!(progress["meta"]["connector"], "Analytics");
    assert_eq!(last_answer(&chat), "Onboarding converts **31%** at step 3.");
    // A tool error from the server reaches the model as an error result.
    a.model.push(r#"<tool name="analytics__nope">{}</tool>"#);
    a.model.push("That tool doesn't exist.");
    a.chat(&a.mia, "try a bad one").await;
    assert!(a.model.last().last_user().contains("<error name=\"analytics__nope\">"), "unknown names never reach the server");
    // Comments: an @Tangent request answers with the connector's data, ready to post.
    a.model.push(r#"<tool name="analytics__query_funnel">{"funnel": "Checkout"}</tool>"#);
    a.model.push("Checkout: step 3 converts 31%.");
    let v = a.ok(&a.mia, "POST", "/api/agent/inline", json!({"text": "@Tangent pull the checkout funnel from Analytics", "target": {"kind": "issue", "id": "tng-1"}})).await;
    assert_eq!(v["text"], "Checkout: step 3 converts 31%.");
    assert_eq!(fx.calls().last().unwrap().1, json!({"funnel": "Checkout"}));
    // Max never connected: he isn't offered Mia's connector, and calling it by name fails.
    a.model.push(r#"<tool name="analytics__query_funnel">{"funnel": "x"}</tool>"#);
    a.model.push("No.");
    let n = fx.calls().len();
    a.chat(&a.max, "use analytics").await;
    assert!(!a.model.seen()[a.model.seen().len() - 2].tools.iter().any(|t| t.starts_with("analytics__")));
    assert_eq!(fx.calls().len(), n, "nothing reached the server as Max");
    // A guest is kept from the agent and so from connectors.
    let (s, _) = a.send(&a.gus, "POST", &format!("/api/agent/connectors/{id}/connect"), Some(json!({}))).await;
    assert_eq!(s, 403);
}

// ---- AI-55: any server by URL, with OAuth, custom client credentials or headers ------------------

#[tokio::test]
async fn ai55_custom_servers_by_url_with_custom_oauth_clients_or_auth_headers() {
    let a = app().await;
    a.enable("all").await;
    // Auth headers, against a second Tangent's own /mcp with an API key as the header.
    let other = Store::open_memory().unwrap();
    let ada = other.create_user("Ada Elsewhere", Some("ada@else.example"), "#222").unwrap();
    auth::set_role(&other, &ada, "owner").unwrap();
    seed::create_team(&other, &ada, "ELS", "Elsewhere", "#000").unwrap();
    let key = tangent_server::compat::create_personal_key(&other, &ada, "mcp").unwrap();
    let other = Arc::new(other);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let obase = format!("http://{}", listener.local_addr().unwrap());
    let orouter = tangent_server::router_with(other.clone(), Config::new(obase.clone()));
    tokio::spawn(async move { axum::serve(listener, orouter).await.unwrap() });
    let k = a.ok(&a.mia, "POST", "/api/agent/connectors", json!({"url": format!("{obase}/mcp"), "name": "Other Tangent", "auth": "headers"})).await;
    let id = k["id"].as_str().unwrap().to_string();
    let (s, e) = a.send(&a.mia, "POST", &format!("/api/agent/connectors/{id}/connect"), Some(json!({}))).await;
    assert_eq!(s, 400, "a headers connector needs the headers: {e}");
    let (s, e) = a.send(&a.mia, "POST", &format!("/api/agent/connectors/{id}/connect"), Some(json!({"headers": {"Authorization": "Bearer wrong"}}))).await;
    assert_eq!(s, 502, "{e}");
    assert!(e["error"]["message"].as_str().unwrap().contains("401"));
    let c = a.ok(&a.mia, "POST", &format!("/api/agent/connectors/{id}/connect"), json!({"headers": {"Authorization": format!("Bearer {key}")}})).await;
    assert_eq!(c["connected"], true);
    let tools: Vec<String> = c["connector"]["account"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert!(tools.contains(&"create_issue".to_string()) && tools.contains(&"search_issues".to_string()), "{tools:?}");
    // The agent files an issue in the other workspace through it, as Ada's key.
    a.model.push(r#"<tool name="other_tangent__create_issue">{"team": "ELS", "title": "Filed from the other side"}</tool>"#);
    a.model.push("Filed ELS-1 there.");
    a.chat(&a.mia, "File it in the other tracker").await;
    let (title, creator): (String, String) = other.with_conn(|c| c.query_row("SELECT title, creator_id FROM issues", [], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!((title.as_str(), creator.as_str()), ("Filed from the other side", ada.as_str()));
    assert!(a.model.last().last_user().contains("ELS-1"), "{}", a.model.last().last_user());

    // Custom OAuth: the server registers no clients; the connector carries its own.
    let fx = analytics(FixtureAuth::FixedClient { client_id: "tangent-client".into(), secret: "s3cret".into() }, false).await;
    let k = a.ok(&a.mia, "POST", "/api/agent/connectors", json!({"url": fx.url, "name": "Fixed", "auth": "custom_oauth", "client_id": "tangent-client", "client_secret": "s3cret"})).await;
    assert_eq!((k["client_id"].as_str(), k["has_client_secret"].as_bool()), (Some("tangent-client"), Some(true)));
    assert!(k.get("client_secret").is_none(), "the secret is never sent back");
    let stored: String = a.store.with_conn(|c| c.query_row("SELECT client_secret FROM mcp_connectors WHERE name = 'Fixed'", [], |r| r.get(0))).unwrap();
    assert!(stored.starts_with("v1:") && !stored.contains("s3cret"));
    let page = a.oauth_connect(&a.mia, k["id"].as_str().unwrap(), &fx, "mia@fixed").await;
    assert!(page.contains("Fixed is connected"), "{page}");
    assert_eq!(fx.registrations(), 0);
    let code_req = fx.token_requests().into_iter().find(|f| f.iter().any(|(k, v)| k == "grant_type" && v == "authorization_code")).unwrap();
    assert!(code_req.contains(&("client_id".into(), "tangent-client".into())) && code_req.contains(&("client_secret".into(), "s3cret".into())));
    // Automatic OAuth against a server without registration explains what to do.
    let k2 = a.ok(&a.max, "POST", "/api/agent/connectors", json!({"url": fx.url, "name": "Fixed auto"})).await;
    let (s, e) = a.send(&a.max, "POST", &format!("/api/agent/connectors/{}/connect", k2["id"].as_str().unwrap()), Some(json!({}))).await;
    assert_eq!(s, 502);
    assert!(e["error"]["message"].as_str().unwrap().contains("your own OAuth client ID and secret"), "{e}");
    // Bad input is refused: not a URL, a header Tangent sets itself.
    let (s, _) = a.send(&a.mia, "POST", "/api/agent/connectors", Some(json!({"url": "ftp://x.example/mcp"}))).await;
    assert_eq!(s, 400);
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/agent/connectors/{id}/connect"), Some(json!({"headers": {"Host": "evil"}}))).await;
    assert_eq!(s, 400);
}

// ---- AI-56: connectors shared with a team -------------------------------------------------------

#[tokio::test]
async fn ai56_team_connectors_are_shared_with_members_who_each_connect_their_own_account() {
    let a = app().await;
    let fx = analytics(FixtureAuth::OAuth, false).await;
    a.enable("all").await;
    // Whoever manages the team's agent skills shares connectors with it; others can't.
    let (s, _) = a.send(&a.pia, "POST", "/api/agent/connectors", Some(json!({"url": fx.url, "team_id": a.tng}))).await;
    assert_eq!(s, 403, "Pia isn't in TNG");
    let k = a.ok(&a.mia, "POST", "/api/agent/connectors", json!({"url": fx.url, "name": "Team analytics", "team_id": a.tng})).await;
    assert_eq!((k["scope"].as_str(), k["team"]["key"].as_str()), (Some("team"), Some("TNG")));
    assert_eq!(a.audit("mcp_connector.added"), 1);
    let id = k["id"].as_str().unwrap().to_string();
    // TNG members see it; Pia (SEC only) doesn't and can't connect it.
    assert!(a.list(&a.max).await["connectors"].as_array().unwrap().iter().any(|c| c["id"] == json!(id)));
    assert!(!a.list(&a.pia).await["connectors"].as_array().unwrap().iter().any(|c| c["id"] == json!(id)));
    let (s, _) = a.send(&a.pia, "POST", &format!("/api/agent/connectors/{id}/connect"), Some(json!({}))).await;
    assert_eq!(s, 404);
    // Each member connects their own account.
    a.oauth_connect(&a.mia, &id, &fx, "mia@a").await;
    a.oauth_connect(&a.max, &id, &fx, "max@a").await;
    a.model.push(r#"<tool name="team_analytics__list_dashboards">{}</tool>"#);
    a.model.push("Two dashboards.");
    a.chat(&a.max, "dashboards?").await;
    assert_eq!(fx.calls().last().unwrap().2, "max@a");
    // When the team keeps agent skills to owners, members can no longer remove it; admins can.
    a.store.mutate(&a.owner, None, &[m("teams", &a.tng, "update", json!({"skill_management": "owners"}))]).unwrap();
    let (s, _) = a.send(&a.max, "DELETE", &format!("/api/agent/connectors/{id}"), None).await;
    assert_eq!(s, 403);
    // Leaving the team takes it away.
    let tm: String = a.store.with_conn(|c| c.query_row("SELECT id FROM team_members WHERE team_id = ?1 AND user_id = ?2", [&a.tng, &a.max], |r| r.get(0))).unwrap();
    a.store.mutate(&a.owner, None, &[m("team_members", &tm, "delete", json!({}))]).unwrap();
    a.model.push("Hi.");
    a.chat(&a.max, "hello").await;
    assert!(!a.model.last().tools.iter().any(|t| t.starts_with("team_analytics__")));
    let (s, _) = a.send(&a.adam, "DELETE", &format!("/api/agent/connectors/{id}"), None).await;
    assert_eq!(s, 204);
    assert_eq!(a.audit("mcp_connector.removed"), 1);
}

// ---- AUTO-23, AUTO-24, AUTO-25: connectors in automations --------------------------------------

#[tokio::test]
async fn auto23_to_25_automations_use_the_owners_account_chosen_tools_and_approvals() {
    let a = app().await;
    let fx = analytics(FixtureAuth::OAuth, false).await;
    a.enable("all").await;
    a.ok(&a.owner, "PUT", "/api/automations/settings", json!({"enabled": true})).await;
    let k = a.ok(&a.mia, "POST", "/api/agent/connectors", json!({"url": fx.url, "name": "Analytics", "team_id": a.tng})).await;
    let kid = k["id"].as_str().unwrap().to_string();
    let attach = |tools: Value, auto: bool, approved: Value| json!({"connectors": [{"id": kid, "tools": tools, "auto_approve": auto, "approved_tools": approved}]});

    // AUTO-23: attaching needs the configuring person's own account.
    let auto = uuid::Uuid::new_v4().to_string();
    let data = json!({"name": "Funnel report", "instructions": "Report the onboarding funnel.", "draft": false, "enabled": true, "team_id": a.tng, "trigger": {"type": "schedule", "schedule": {"frequency": "daily", "interval": 1, "start_date": "2030-01-01", "time": "09:00", "timezone": "UTC", "weekdays": []}}, "capabilities": attach(json!(["query_funnel", "create_cohort"]), false, json!(["query_funnel"]))});
    let e = a.mutate(&a.mia, "automations", &auto, "create", data.clone()).await.unwrap_err();
    assert!(e.contains("connect your Analytics account first"), "{e}");
    a.oauth_connect(&a.mia, &kid, &fx, "mia@a").await;
    a.mutate(&a.mia, "automations", &auto, "create", data).await.unwrap();
    let saved = a.store.with_conn(|c| tangent_server::store::read_row(c, &automations::AUTOMATIONS, &auto)).unwrap().unwrap();
    assert_eq!(saved["capabilities"]["connectors"][0]["tools"], json!(["query_funnel", "create_cohort"]));

    // AUTO-24: only the chosen tools are offered. AUTO-25: query_funnel is always approved, so it
    // runs; create_cohort waits for approval.
    a.model.push(r#"<tool name="analytics__query_funnel">{"funnel": "Onboarding"}</tool>"#);
    a.model.push(r#"<tool name="analytics__create_cohort">{"name": "Dropped at step 3"}</tool>"#);
    a.model.push("Step 3 converts 31%. The cohort waits for approval.");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    let run_id = v["id"].as_str().unwrap().to_string();
    let run = a.wait(&run_id, &["needs_approval", "failed", "succeeded"]).await;
    assert_eq!(run["status"], "needs_approval", "{run}");
    let offered = &a.model.seen()[a.model.seen().len() - 3].tools;
    assert!(offered.contains(&"analytics__query_funnel".to_string()) && offered.contains(&"analytics__create_cohort".to_string()));
    assert!(!offered.contains(&"analytics__list_dashboards".to_string()), "unchosen tools aren't offered: {offered:?}");
    let calls = fx.calls();
    assert_eq!(calls.len(), 1, "only the auto-approved call ran: {calls:?}");
    assert_eq!((calls[0].0.as_str(), calls[0].2.as_str()), ("query_funnel", "mia@a"), "with the owner's account");
    let actions = run["actions"].as_array().unwrap();
    assert_eq!(actions[0]["state"], "done");
    assert_eq!(actions[1]["state"], "waiting");
    assert_eq!(actions[1]["approval"]["status"], "pending");
    assert_eq!(actions[1]["connector"], "Analytics");
    assert_eq!(actions[1]["args"], json!({"name": "Dropped at step 3"}));
    assert!(run["finished_at"].is_null());
    let approval = actions[1]["approval"]["id"].as_str().unwrap().to_string();
    // Only whom the run acts as approves (it would use their account).
    let (s, _) = a.send(&a.adam, "POST", &format!("/api/automation-runs/{run_id}/approvals/{approval}"), Some(json!({"decision": "approve"}))).await;
    assert_eq!(s, 403);
    a.model.push("Created the cohort and reported the funnel.");
    let r = a.ok(&a.mia, "POST", &format!("/api/automation-runs/{run_id}/approvals/{approval}"), json!({"decision": "approve"})).await;
    assert_eq!(r["actions"][1]["approval"]["status"], "approved");
    let run = a.wait(&run_id, &["succeeded", "failed"]).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    assert_eq!(run["outcome"], "Created the cohort and reported the funnel.");
    assert_eq!(fx.calls().last().unwrap().0, "create_cohort");
    assert_eq!(run["actions"][1]["state"], "done");
    assert!(a.model.last().last_user().contains("analytics__create_cohort: approved; result:") && a.model.last().last_user().contains("Created cohort Dropped at step 3 for mia@a"), "{}", a.model.last().last_user());
    assert_eq!(a.audit("automation.tool_call_approved"), 1);
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/automation-runs/{run_id}/approvals/{approval}"), Some(json!({"decision": "deny"}))).await;
    assert_eq!(s, 409, "decided once");

    // Denied calls never run; the run continues knowing that.
    a.model.push(r#"<tool name="analytics__create_cohort">{"name": "Again"}</tool>"#);
    a.model.push("Waiting.");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    let run2 = v["id"].as_str().unwrap().to_string();
    let r2 = a.wait(&run2, &["needs_approval"]).await;
    let ap2 = r2["actions"][0]["approval"]["id"].as_str().unwrap().to_string();
    a.model.push("Skipped the cohort.");
    a.ok(&a.mia, "POST", &format!("/api/automation-runs/{run2}/approvals/{ap2}"), json!({"decision": "deny"})).await;
    let r2 = a.wait(&run2, &["succeeded", "failed"]).await;
    assert_eq!(r2["actions"][0]["state"], "denied");
    assert!(a.model.last().last_user().contains("analytics__create_cohort: denied"), "{}", a.model.last().last_user());
    assert!(!fx.calls().iter().any(|c| c.1["name"] == "Again"));
    assert_eq!(a.audit("automation.tool_call_denied"), 1);

    // An approval given while the turn is still running (the Approve button shows as soon as
    // the call waits) is not lost: the run waits for it and runs the call.
    a.model.push(r#"<tool name="analytics__create_cohort">{"name": "Early"}</tool>"#);
    a.model.push_held("Reported; the cohort waits for approval.");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    let early = v["id"].as_str().unwrap().to_string();
    let mut ap_early = None;
    for _ in 0..400 {
        let r = a.run(&early);
        if let Some(id) = r["actions"][0]["approval"]["id"].as_str() {
            assert_eq!(r["status"], "running", "the turn is still running: {r}");
            ap_early = Some(id.to_string());
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let ap_early = ap_early.expect("the call waits for approval");
    a.ok(&a.mia, "POST", &format!("/api/automation-runs/{early}/approvals/{ap_early}"), json!({"decision": "approve"})).await;
    a.model.push("Created the cohort after approval.");
    a.model.release();
    let r = a.wait(&early, &["succeeded", "failed"]).await;
    assert!(fx.calls().iter().any(|c| c.0 == "create_cohort" && c.1["name"] == "Early"), "the approved call ran: {r}");
    assert_eq!(r["status"], "succeeded", "{r}");
    assert_eq!(r["actions"][0]["state"], "done", "{r}");
    assert_eq!(r["outcome"], "Created the cohort after approval.");
    let result: Option<String> = a.store.with_conn(|c| c.query_row("SELECT result FROM mcp_tool_approvals WHERE id = ?1", [&ap_early], |r| r.get(0))).unwrap();
    assert!(result.is_some_and(|r| r.contains("Created cohort Early")));

    // A run waiting for approval can be cancelled; its waiting call never runs.
    a.model.push(r#"<tool name="analytics__create_cohort">{"name": "Cancelled"}</tool>"#);
    a.model.push("Waiting.");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    let run5 = v["id"].as_str().unwrap().to_string();
    let r5 = a.wait(&run5, &["needs_approval"]).await;
    let ap5 = r5["actions"][0]["approval"]["id"].as_str().unwrap().to_string();
    let c = a.ok(&a.mia, "POST", &format!("/api/automation-runs/{run5}/cancel"), json!({})).await;
    assert_eq!(c["status"], "cancelled", "{c}");
    assert!(c["finished_at"].is_string());
    assert_eq!(c["actions"][0]["state"], "cancelled");
    assert_eq!(c["actions"][0]["approval"]["status"], "expired");
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/automation-runs/{run5}/approvals/{ap5}"), Some(json!({"decision": "approve"}))).await;
    assert_eq!(s, 409, "an expired call can't be approved");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!fx.calls().iter().any(|c| c.1["name"] == "Cancelled"));
    assert_eq!(a.run(&run5)["status"], "cancelled");

    // Automatically approve all tool calls from the connector: nothing waits.
    a.mutate(&a.mia, "automations", &auto, "update", json!({"capabilities": attach(Value::Null, true, json!([]))})).await.unwrap();
    a.model.push(r#"<tool name="analytics__create_cohort">{"name": "Auto"}</tool>"#);
    a.model.push("Done.");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    let r3 = a.wait(v["id"].as_str().unwrap(), &["succeeded", "failed", "needs_approval"]).await;
    assert_eq!(r3["status"], "succeeded", "{r3}");
    assert_eq!(fx.calls().last().unwrap().1["name"], "Auto");
    // `tools: null` offers every tool.
    assert!(a.model.seen()[a.model.seen().len() - 2].tools.contains(&"analytics__list_dashboards".to_string()));

    // Dry runs don't call tools that change things.
    let n = fx.calls().len();
    a.model.push(r#"<tool name="analytics__create_cohort">{"name": "Dry"}</tool>"#);
    a.model.push("Done.");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/dry-run"), json!({})).await;
    let r4 = a.wait(v["id"].as_str().unwrap(), &["succeeded", "failed"]).await;
    assert_eq!(r4["actions"][0]["detail"], "Not called (dry run)");
    assert_eq!(fx.calls().len(), n);

    // Max changes what it does: he would become its owner, so his own account is needed.
    let e = a.mutate(&a.max, "automations", &auto, "update", json!({"instructions": "Report the checkout funnel."})).await.unwrap_err();
    assert!(e.contains("connect your Analytics account first"), "{e}");
    // A connector the owner may no longer use (left the team) is refused when saved.
    let other = a.ok(&a.pia, "POST", "/api/agent/connectors", json!({"url": fx.url, "name": "Pia's"})).await;
    let e = a.mutate(&a.mia, "automations", &auto, "update", json!({"capabilities": {"connectors": [{"id": other["id"]}]}})).await.unwrap_err();
    assert!(e.contains("isn't available to you"), "{e}");
}

// DOC-16. All reads go through the signed-in person's normal MCP client.
async fn import_fixture(a: &App, name: &str, readers: &[&str]) -> McpFixture {
    let tools = readers.iter().map(|n| tool(n, "Read a page", json!({}), true)).collect();
    let fx = McpFixture::start(
        name,
        FixtureAuth::OAuth,
        tools,
        false,
        Arc::new(|tool, args, who| {
            assert_eq!(who, "mia@source");
            let v = match tool {
                "notion-fetch" => json!({"title":format!("Source {}",args["id"].as_str().unwrap()), "text":"<content>Real **source** text.</content>"}),
                "getConfluencePage" => {
                    assert_eq!(args["cloudId"], "acme");
                    json!({"title":"Roadmap","body":{"storage":{"value":"<p>Release <strong>notes</strong></p>"}}})
                }
                "get_file_metadata" if args["fileId"] == "folder" => {
                    json!({"id":"folder","mimeType":"application/vnd.google-apps.folder","owner":"mia@example.com","title":"Research"})
                }
                "get_file_metadata" => json!({"id":args["fileId"],"mimeType":"application/vnd.google-apps.document",
                "title":"Field notes","owner":if args["fileId"]=="owned"{"mia@example.com"}else{"someone@example.com"}}),
                "read_doc" => json!({"content":{"documentId":args["documentId"],"tabs":[{"title":"Findings","documentTab":{"body":{
                "content":[{"paragraph":{"elements":[{"textRun":{"content":"First tab text"}}]}}]}}}]}}),
                _ => unreachable!(),
            };
            if tool == "notion-fetch" {
                text(&v.to_string())
            } else {
                json!({"structuredContent":v,"content":[]})
            }
        }),
    )
    .await;
    let k = a
        .ok(&a.adam, "POST", "/api/agent/connectors", json!({"url":fx.url,"name":name,"scope":"workspace"}))
        .await;
    a.oauth_connect(&a.mia, k["id"].as_str().unwrap(), &fx, "mia@source").await;
    fx
}

async fn import_prompt(a: &App, args: Value) -> String {
    a.model.push(&format!("<tool name=\"import_documents\">{args}</tool>"));
    a.model.push("Review these pages before importing.");
    let chat = a.chat(&a.mia, "Import my documents").await;
    let row = chat["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["meta"]["document_import"].is_object())
        .unwrap_or_else(|| panic!("missing proposal in {chat}"));
    format!("/api/agent/chats/{}/imports/{}", chat["id"].as_str().unwrap(), row["id"])
}

#[tokio::test]
async fn doc16_only_the_owner_can_confirm_each_batch_once_and_source_text_wins() {
    let a = app().await;
    a.enable("directory").await;
    let fx = import_fixture(&a, "Notion", &["notion-fetch"]).await;
    let mut pages: Vec<Value> = (1..=6).map(|i| json!({"id":i.to_string(),"title":"Suggested","body":"Invented"})).collect();
    pages[1]["parent"] = json!("1");
    pages[5]["parent"] = json!("2");
    let path = import_prompt(&a, json!({"source":"notion","pages":pages})).await;
    assert!(fx.calls().is_empty());
    let start = json!({"offset":0});
    assert_eq!(a.send(&a.max, "POST", &path, Some(start.clone())).await.0, 404);
    assert_eq!(a.send(&a.mia, "POST", &path, Some(json!({"offset":5}))).await.0, 409);
    assert!(fx.calls().is_empty());
    let (one, two) = tokio::join!(
        a.send(&a.mia, "POST", &path, Some(start.clone())),
        a.send(&a.mia, "POST", &path, Some(start.clone()))
    );
    let mut status = [one.0, two.0];
    status.sort();
    assert_eq!(status, [200, 409]);
    assert_eq!(fx.calls().len(), 5);
    assert_eq!(a.send(&a.mia, "POST", &path, Some(start)).await.0, 409);
    let reply = a.ok(&a.mia, "POST", &path, json!({"offset":5})).await;
    let report = &reply["meta"]["document_import"];
    assert_eq!(report["offset"], 6);
    assert_eq!(report["imported"].as_array().unwrap().len(), 6);
    let first = report["imported"][0]["id"].as_str().unwrap();
    assert_eq!(report["imported"][0]["title"], "Source 1");
    assert!(
        report["imported"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["title"] == "Source 2" && p["parent_id"] == first)
    );
    let second = report["imported"].as_array().unwrap().iter().find(|p| p["title"] == "Source 2").unwrap();
    assert_eq!(report["imported"][5]["parent_id"], second["id"]);
    let (body, creator): (String, String) = a
        .store
        .with_conn(|c| c.query_row("SELECT body, creator_id FROM documents WHERE id=?", [first], |r| Ok((r.get(0)?, r.get(1)?))))
        .unwrap();
    assert_eq!(body, "Real **source** text.");
    assert_eq!(creator, a.mia);
    assert_eq!(fx.calls().len(), 6);
    assert_eq!(a.send(&a.mia, "POST", &path, Some(json!({"offset":5}))).await.0, 409);
}

#[tokio::test]
async fn doc16_drive_ownership_precedes_docs_access_and_tabs_keep_parent() {
    let a = app().await;
    a.enable("directory").await;
    let drive = import_fixture(&a, "Drive", &["get_file_metadata"]).await;
    let docs = import_fixture(&a, "Docs", &["read_doc"]).await;
    let path = import_prompt(
        &a,
        json!({"source":"google_docs","pages":[{"id":"folder"},{"id":"owned","parent":"folder"},{"id":"shared"}]}),
    )
    .await;
    let result = a.ok(&a.mia, "POST", &path, json!({"offset":0})).await;
    let report = &result["meta"]["document_import"];
    assert_eq!(drive.calls().len(), 3);
    assert_eq!(docs.calls().len(), 1);
    assert_eq!(docs.calls()[0].1["documentId"], "owned");
    assert_eq!(report["imported"][0]["title"], "Research", "{report}");
    assert_eq!(report["imported"][2]["title"], "Findings", "{report}");
    assert_eq!(report["imported"][2]["parent_id"], report["imported"][1]["id"]);
    assert_eq!(report["imported"][1]["parent_id"], report["imported"][0]["id"]);
    assert!(report["gaps"].to_string().contains("Only documents you own"));
}

#[tokio::test]
async fn doc16_confluence_honours_revocation_and_team_visibility() {
    let a = app().await;
    a.enable("directory").await;
    a.store
        .mutate(&a.owner, None, &[m("teams", &a.sec, "update", json!({"private":true}))])
        .unwrap();
    let fx = import_fixture(&a, "Atlassian", &["getConfluencePage"]).await;
    let mut args = json!({"source":"confluence","cloud_id":"acme","pages":[{"id":"42"}],"destination":{"kind":"team","id":a.sec}});
    let bad = import_prompt(&a, args.clone()).await;
    assert_eq!(a.send(&a.mia, "POST", &bad, Some(json!({"offset":0}))).await.0, 400);
    args["destination"]["id"] = json!(a.tng);
    let path = import_prompt(&a, args).await;
    a.ok(&a.adam, "PUT", "/api/agent/connectors/policy", json!({"enabled":false})).await;
    assert_eq!(a.send(&a.mia, "POST", &path, Some(json!({"offset":0}))).await.0, 403);
    assert_eq!(fx.calls().len(), 1);
    a.enable("directory").await;
    let r = a.ok(&a.mia, "POST", &path, json!({"offset":0})).await;
    let id = r["meta"]["document_import"]["imported"][0]["id"].as_str().unwrap();
    let (team, body): (String, String) = a
        .store
        .with_conn(|c| c.query_row("SELECT team_id, body FROM documents WHERE id=?", [id], |r| Ok((r.get(0)?, r.get(1)?))))
        .unwrap();
    assert_eq!(team, a.tng);
    assert!(body.contains("**notes**"), "{body}");
}

#[tokio::test]
async fn doc16_progress_rolls_back_with_a_failed_write_and_moved_parents_stop_the_batch() {
    let a = app().await;
    a.enable("directory").await;
    let _fx = import_fixture(&a, "Notion", &["notion-fetch"]).await;
    let mut pages: Vec<Value> = (1..=6).map(|i| json!({"id":i.to_string()})).collect();
    pages[5]["parent"] = json!("1");
    let path = import_prompt(&a, json!({"source":"notion","pages":pages})).await;
    let row = path.rsplit('/').next().unwrap().parse::<i64>().unwrap();
    let offset = || {
        a.store
            .with_conn(|c| {
                c.query_row(
                    "SELECT json_extract(meta,'$.document_import.offset') FROM agent_messages WHERE id=?",
                    [row],
                    |r| r.get::<_, i64>(0),
                )
            })
            .unwrap()
    };
    let count = || {
        a.store
            .with_conn(|c| c.query_row("SELECT count(*) FROM documents WHERE title LIKE 'Source %'", [], |r| r.get::<_, i64>(0)))
            .unwrap()
    };
    a.store
        .with_conn(|c| {
            c.execute_batch(
                "CREATE TEMP TRIGGER doc16_fail BEFORE INSERT ON documents WHEN NEW.title='Source 3'
        BEGIN SELECT RAISE(ABORT,'simulated failure'); END;",
            )
        })
        .unwrap();
    assert_eq!(a.send(&a.mia, "POST", &path, Some(json!({"offset":0}))).await.0, 400);
    assert_eq!((offset(), count()), (0, 0));
    a.store.with_conn(|c| c.execute_batch("DROP TRIGGER doc16_fail")).unwrap();
    let report = a.ok(&a.mia, "POST", &path, json!({"offset":0})).await;
    assert_eq!((offset(), count()), (5, 5));
    let parent = report["meta"]["document_import"]["imported"][0]["id"].as_str().unwrap();
    a.store
        .mutate(&a.mia, None, &[m("documents", parent, "update", json!({"workspace":true}))])
        .unwrap();
    assert_eq!(a.send(&a.mia, "POST", &path, Some(json!({"offset":5}))).await.0, 409);
    assert_eq!((offset(), count()), (5, 5));
}

#[tokio::test]
async fn github_catalog_uses_private_app_registration_then_separate_agent_consent() {
    let a = app().await;
    a.enable("all").await;
    let k = a.ok(&a.adam, "POST", "/api/agent/connectors", json!({"catalog_key":"github","scope":"workspace"})).await;
    let path = format!("/api/agent/connectors/{}/connect", k["id"].as_str().unwrap());
    assert_eq!(a.send(&a.mia, "POST", &path, Some(json!({}))).await.0, 409);
    let first = a.ok(&a.adam, "POST", &path, json!({})).await;
    let setup = first["authorize_url"].as_str().unwrap();
    assert!(setup.starts_with(&format!("{}/account/identities/github/setup?ticket=", a.base)));
    let html = a.http.get(setup).send().await.unwrap().text().await.unwrap();
    assert!(html.contains("https://github.com/settings/apps/new?state="));
    assert!(html.contains("/api/agent/connectors/callback"));
    assert!(html.contains(&format!(".{}", k["id"].as_str().unwrap())));
    let key = std::process::Command::new("openssl").args(["genrsa", "2048"]).output().unwrap();
    assert!(key.status.success());
    let config = json!({"kind":"github", "app_id":"98765", "app_slug":"test", "private_key":String::from_utf8(key.stdout).unwrap(),
                        "client_id":"Iv1.test", "client_secret":"agent-secret", "webhook_secret":"test-webhook"});
    a.ok(&a.adam, "PUT", "/api/github/hosts", config).await;
    let v = a.ok(&a.mia, "POST", &path, json!({})).await;
    let browser = Browser::default();
    let (_, provider) = browser.open_start(v["authorize_url"].as_str().unwrap()).await;
    let url = provider.unwrap();
    assert!(url.starts_with("https://github.com/login/oauth/authorize?"));
    assert!(!url.contains("agent-secret"));
    let params: HashMap<_,_> = reqwest::Url::parse(&url).unwrap().query_pairs().into_owned().collect();
    assert_eq!(params["client_id"], "Iv1.test");
    assert_eq!(params["redirect_uri"], format!("{}/api/agent/connectors/callback",a.base));
    assert_eq!(params["code_challenge_method"], "S256");
    let denied = format!("{}?error=access_denied&state={}", params["redirect_uri"], params["state"]);
    assert!(browser.get(&denied).await.2.contains("cancelled"));
    assert_eq!(App::connector_of(&a.list(&a.mia).await, "GitHub")["account"], Value::Null);
}
