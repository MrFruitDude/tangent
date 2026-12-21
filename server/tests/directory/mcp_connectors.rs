//! MCP-connector directory rows: outside MCP servers Tangent's own agent calls (DIR-071 Myeline, DIR-081 Segwise,
//! DIR-100 Mixpanel MCP, DIR-331 AppDeploy, DIR-354 Paper). Each listing (linear.app/integrations,
//! read on 2026-12-10) has an admin allow MCP connectors (and the server, where the workspace
//! keeps to its directory), each person sign in with their own account from Agent
//! personalization, and then ask the agent to use it by name, in chat, on an issue, or (Paper) from
//! an automation that fires on new issues.
//!
//! The vendor is a local fixture MCP server (`../mcp_fixture`) that plays that vendor's tools and
//! OAuth; the model is scripted. Every call from Tangent to the vendor and every write in Tangent
//! is real: the scenario checks which account each tool call carried and what landed in Tangent.

use crate::kit::*;
use crate::mcp_fixture::*;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// Tangent with the scripted model, MCP connectors on, and Sam's native token.
struct Hub {
    s: Server,
    model: Model,
    sam_token: String,
}

async fn hub(mode: &str) -> Hub {
    let s = Server::start().await;
    tangent_server::auth::set_role(&s.store, &s.admin, "owner").unwrap();
    tangent_server::auth::set_role(&s.store, &s.sam, "member").unwrap();
    let model = model().await;
    let sam_token = s.store.create_token(&s.sam, "native").unwrap();
    // Sam is a member of TNG.
    s.native(&[m("team_members", "tm-sam", "create", json!({"team_id": s.team, "user_id": s.sam}))]);
    let h = Hub { s, model, sam_token };
    h.ada("POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "sk-test", "base_url": h.model.base})).await;
    // Settings › Administration › MCP connectors: Enable connectors, and All or Only in directory.
    h.ada("PUT", "/api/agent/connectors/policy", json!({"enabled": true, "mode": mode})).await;
    h
}

impl Hub {
    async fn call(&self, token: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
        let res = self.s.http.request(method.parse().unwrap(), format!("{}{path}", self.s.base)).bearer_auth(token).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
        let status = res.status().as_u16();
        (status, body_json(res).await)
    }
    async fn ada(&self, method: &str, path: &str, body: Value) -> Value {
        let (st, v) = self.call(&self.s.token, method, path, body).await;
        assert!((200..300).contains(&st), "{method} {path} -> {st}: {v}");
        v
    }
    async fn sam(&self, method: &str, path: &str, body: Value) -> Value {
        let (st, v) = self.call(&self.sam_token, method, path, body).await;
        assert!((200..300).contains(&st), "{method} {path} -> {st}: {v}");
        v
    }

    /// Sam connects `connector` from Agent personalization: Connect, sign in at the vendor as
    /// `login`, back to Tangent.
    async fn sam_signs_in(&self, connector: &str, fx: &McpFixture, login: &str) {
        let v = self.sam("POST", &format!("/api/agent/connectors/{connector}/connect"), json!({})).await;
        let url = v["authorize_url"].as_str().unwrap_or_else(|| panic!("{v}"));
        fx.sign_in_as(login);
        let page = Browser::default().sign_in(url).await;
        assert!(page.contains("is connected"), "{page}");
    }

    async fn chat(&self, token: &str, chat: Option<&str>, message: &str) -> Value {
        let id = match chat {
            Some(id) => {
                let (st, v) = self.call(token, "POST", &format!("/api/agent/chats/{id}/messages"), json!({"message": message})).await;
                assert!((200..300).contains(&st), "{v}");
                id.to_string()
            }
            None => {
                let (_, v) = self.call(token, "POST", "/api/agent/chats", json!({"message": message})).await;
                v["id"].as_str().unwrap().to_string()
            }
        };
        let want = if chat.is_some() { 2 } else { 1 };
        for _ in 0..400 {
            let (_, v) = self.call(token, "GET", &format!("/api/agent/chats/{id}"), Value::Null).await;
            let answers = v["messages"].as_array().map(|l| l.iter().filter(|m| m["role"] == "assistant").count()).unwrap_or(0);
            if v["status"] == "idle" && answers >= want {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("chat never answered");
    }
}

fn answer(chat: &Value) -> String {
    chat["messages"].as_array().unwrap().iter().rev().find(|m| m["role"] == "assistant").map(|m| m["content"].as_str().unwrap().to_string()).unwrap_or_default()
}

fn progress(chat: &Value) -> Vec<String> {
    chat["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "progress").map(|m| m["content"].as_str().unwrap().to_string()).collect()
}

/// Myeline is an external memory server. The fixture owns review, just like the provider.
/// Only its two MCP tools are available to the agent. Approval happens out of band.
#[tokio::test]
async fn dir_071_myeline_stages_issue_facts_and_returns_approved_sources() {
    let h = hub("directory").await;
    let issue = h.s.api_key().create_issue(json!({"teamId": h.s.team, "title": "Release on Tuesdays"})).await;
    let source = issue["url"].as_str().unwrap();
    let staged = Arc::new(std::sync::Mutex::new(None::<(String, String, String)>));
    let live = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let queue = staged.clone();
    let approved = live.clone();
    let fx = McpFixture::start(
        "Myeline", FixtureAuth::OAuth,
        vec![
            tool("cortex_add_fact", "Stage a fact with its source", json!({"fact":{"type":"string"},"source":{"type":"string"}}), false),
            tool("cortex_query", "Search approved memories", json!({"query":{"type":"string"}}), true),
        ], false, Arc::new(move |name, args, who| {
            let mut slot = queue.lock().unwrap();
            match name {
                "cortex_add_fact" => {
                    *slot = Some((who.to_string(), args["fact"].as_str().unwrap().to_string(), args["source"].as_str().unwrap().to_string()));
                    text("Staged for review")
                }
                "cortex_query" => match slot.as_ref() {
                    Some((owner, fact, url)) if owner == who && approved.load(std::sync::atomic::Ordering::SeqCst) => text(&format!("{fact}\nSource: {url}")),
                    _ => text("No approved memory"),
                },
                _ => unreachable!(),
            }
        }),
    ).await;
    let connector = h.ada("POST", "/api/agent/connectors", json!({"url":fx.url,"name":"Myeline","scope":"workspace","auth":"oauth"})).await;
    h.sam_signs_in(connector["id"].as_str().unwrap(), &fx, "sam@memory").await;
    h.model.push(r#"<tool name="get_issue">{"issue":"TNG-1"}</tool>"#);
    let input = json!({"fact":issue["title"],"source":source});
    h.model.push(&format!(r#"<tool name="myeline__cortex_add_fact">{input}</tool>"#));
    h.model.push("Review the proposed fact in Myeline.");
    h.chat(&h.sam_token, None, "Propose the release decision from TNG-1 with its source in Myeline.").await;
    assert!(h.model.seen().iter().any(|m| m.last_user().contains("Release on Tuesdays")));
    assert!(h.model.last().last_user().contains("Staged for review"));
    assert_eq!(fx.calls()[0].1, input);
    for visible in [false, true, false] {
        live.store(visible, std::sync::atomic::Ordering::SeqCst);
        h.model.push(r#"<tool name="myeline__cortex_query">{"query":"release day"}</tool>"#);
        h.model.push(if visible { "Tuesday, per TNG-1." } else { "Nothing approved." });
        h.chat(&h.sam_token, None, "Ask Myeline for the release day.").await;
        let result = h.model.last().last_user();
        assert_eq!(result.contains(&format!("Source: {source}")), visible, "{result}");
        assert_eq!(result.contains("Release on Tuesdays"), visible);
        assert_eq!(result.contains("No approved memory"), !visible);
    }
    assert_eq!(fx.calls().len(), 4);
    assert!(fx.calls().iter().all(|c| c.2 == "sam@memory"));
    h.model.push("No account connected.");
    h.chat(&h.s.token, None, "Ask Myeline for the release day.").await;
    assert!(!h.model.last().tools.iter().any(|t| t.starts_with("myeline__")));
}

// ---- DIR-100 Mixpanel MCP ---------------------------------------------------------------------------

/// Mixpanel: a workspace admin allows MCP servers and permits the Mixpanel server URL; each person
/// adds it under Agent personalization (Custom URL, their data region's endpoint), logs in to
/// Mixpanel and approves; then asks the agent about feature usage, funnels and retention, and has
/// it build a dashboard and a cohort. Mixpanel roles still apply: calls carry the person's login.
#[tokio::test]
async fn dir_100_mixpanel_answers_product_analytics_questions_in_the_agent() {
    let h = hub("directory").await;
    let mixpanel = McpFixture::start(
        "Mixpanel",
        FixtureAuth::OAuth,
        vec![
            tool("Run-Funnels-Query", "Conversion through funnel steps", json!({"funnel": {"type": "string"}}), true),
            tool("Run-Retention-Query", "Retention by cohort week", json!({"event": {"type": "string"}, "from": {"type": "string"}}), true),
            tool("Get-Top-Events", "Most used features", json!({}), true),
            tool("Create-Dashboard", "Create a dashboard", json!({"title": {"type": "string"}}), false),
            tool("Create-Cohort", "Create a cohort", json!({"name": {"type": "string"}}), false),
        ],
        false,
        Arc::new(|t, a, who| match t {
            "Run-Funnels-Query" => text(&format!("[{who}] {}: Sign up 100% → Invite 58% → First issue 22%", a["funnel"].as_str().unwrap_or("?"))),
            "Run-Retention-Query" => text("Week 1 retention 41% before the release, 47% after"),
            "Get-Top-Events" => text("Create issue 12,400 · Search 8,100 · Board view 5,300"),
            "Create-Dashboard" => text(&format!("Dashboard '{}' https://mixpanel.example/d/77", a["title"].as_str().unwrap_or("?"))),
            "Create-Cohort" => text(&format!("Cohort '{}' (1,284 users) https://mixpanel.example/c/12", a["name"].as_str().unwrap_or("?"))),
            _ => json!({"content": [], "isError": true}),
        }),
    )
    .await;
    // The admin permits the server URL (the directory); a member can't.
    let (st, _) = h.call(&h.sam_token, "POST", "/api/agent/connectors", json!({"url": mixpanel.url, "scope": "workspace"})).await;
    assert_eq!(st, 403);
    h.ada("POST", "/api/agent/connectors", json!({"url": mixpanel.url, "name": "Mixpanel", "scope": "workspace"})).await;
    // Sam adds it by Custom URL in Agent personalization and logs in to Mixpanel.
    let k = h.sam("POST", "/api/agent/connectors", json!({"url": mixpanel.url, "name": "Mixpanel"})).await;
    assert_eq!(k["scope"], "personal");
    let id = k["id"].as_str().unwrap().to_string();
    h.sam_signs_in(&id, &mixpanel, "sam@mixpanel").await;
    let v = h.sam("GET", "/api/agent/connectors", json!({})).await;
    let mine = v["connectors"].as_array().unwrap().iter().find(|c| c["id"] == json!(id)).unwrap();
    assert_eq!(mine["account"]["status"], "connected", "the server shows as connected");
    assert_eq!(mine["account"]["tools"].as_array().unwrap().len(), 5);

    // "Where do users drop off in the onboarding funnel?"
    h.model.push(r#"<tool name="mixpanel__run_funnels_query">{"funnel": "Onboarding"}</tool>"#);
    h.model.push("Most people drop between **Invite** (58%) and **First issue** (22%).");
    let chat = h.chat(&h.sam_token, None, "Where do users drop off in the onboarding funnel?").await;
    assert_eq!(progress(&chat), ["Using Mixpanel · Run-Funnels-Query"]);
    assert!(h.model.last().last_user().contains("[sam@mixpanel] Onboarding: Sign up 100%"));
    assert!(answer(&chat).contains("First issue"));
    // "How did retention change after last week's release?" and "Which features are used most?"
    h.model.push(r#"<tool name="mixpanel__run_retention_query">{"event": "Create issue", "from": "2026-12-01"}</tool>
<tool name="mixpanel__get_top_events">{}</tool>"#);
    h.model.push("Week 1 retention rose from 41% to 47%; creating issues is the most used feature.");
    let chat = h.chat(&h.sam_token, chat["id"].as_str(), "How did retention change after last week's release, and which features are used most?").await;
    assert!(answer(&chat).contains("41% to 47%"));
    // "Build a dashboard and cohort to track adopters of the new feature."
    h.model.push(r#"<tool name="mixpanel__create_dashboard">{"title": "Board view adoption"}</tool>
<tool name="mixpanel__create_cohort">{"name": "Board view adopters"}</tool>"#);
    h.model.push("Created the dashboard and the cohort (1,284 users).");
    h.chat(&h.sam_token, None, "Build a dashboard and cohort to track adopters of the new board view.").await;
    let calls = mixpanel.calls();
    let names: Vec<&str> = calls.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(names, ["Run-Funnels-Query", "Run-Retention-Query", "Get-Top-Events", "Create-Dashboard", "Create-Cohort"]);
    assert!(calls.iter().all(|c| c.2 == "sam@mixpanel"), "every call used Sam's own Mixpanel login");
    // Ada never signed in: her agent isn't offered Mixpanel's tools.
    h.model.push("Hi.");
    h.chat(&h.s.token, None, "hello").await;
    assert!(!h.model.last().tools.iter().any(|t| t.starts_with("mixpanel__")));
}

// ---- DIR-081 Segwise ----------------------------------------------------------------------------------

/// Segwise: the admin adds `mcp.segwise.ai` to the connector directory with automatic
/// authentication; each person signs in with their own Segwise account from Agent
/// personalization and picks an organization. The agent compares creative performance, turns it
/// into an issue draft, and plans static ads with a token estimate that only runs after the
/// person's explicit approval.
#[tokio::test]
async fn dir_081_segwise_analyses_creatives_and_generates_ads_through_the_agent() {
    let h = hub("directory").await;
    let segwise = McpFixture::start(
        "Segwise",
        FixtureAuth::OAuth,
        vec![
            tool("list_organizations", "Segwise organizations you can access", json!({}), true),
            tool("compare_creative_performance", "Compare ad performance by network, campaign, creative or AI tag", json!({"org": {"type": "string"}, "group_by": {"type": "string"}}), true),
            tool("plan_static_ads", "Plan static ads from uploads: concepts, copy, sizes and a token estimate", json!({"org": {"type": "string"}, "brief": {"type": "string"}}), true),
            tool("generate_static_ads", "Generate the approved static ads (spends organization tokens)", json!({"plan_id": {"type": "string"}, "approved": {"type": "boolean"}}), false),
        ],
        true,
        Arc::new(|t, a, who| match t {
            "list_organizations" => text(&format!("{who}: Acme Games (analytics, no video)")),
            "compare_creative_performance" => text("By AI tag: 'gameplay-first' IPM 9.1 vs 'logo-intro' IPM 3.4 on Meta; logo intros underperform by 63%"),
            "plan_static_ads" => text("Plan p-31: 3 concepts (gameplay hero, character close-up, UGC frame), sizes 1080x1080 and 1080x1920, estimate 120 tokens"),
            "generate_static_ads" if a["approved"] == true => text("Generated 6 assets: https://segwise.example/assets/p-31"),
            _ => json!({"content": [{"type": "text", "text": "needs an explicit approval"}], "isError": true}),
        }),
    )
    .await;
    // Admin: the directory entry with automatic authentication (OAuth with registration).
    let k = h.ada("POST", "/api/agent/connectors", json!({"url": segwise.url, "name": "Segwise", "scope": "workspace", "auth": "oauth"})).await;
    let id = k["id"].as_str().unwrap().to_string();
    // Sam signs in with his own Segwise account.
    h.sam_signs_in(&id, &segwise, "sam@acme-games").await;
    // Analytics → an issue draft in Tangent.
    h.model.push(r#"<tool name="segwise__list_organizations">{}</tool>"#);
    h.model.push(r#"<tool name="segwise__compare_creative_performance">{"org": "Acme Games", "group_by": "ai_tag"}</tool>"#);
    h.model.push(r#"<tool name="create_issue">{"team": "TNG", "title": "Creative brief: replace logo intros with gameplay-first openers", "description": "Segwise: 'gameplay-first' IPM 9.1 vs 'logo-intro' IPM 3.4 on Meta."}</tool>"#);
    h.model.push("Logo intros underperform by 63%. I filed **TNG-1** with the brief.");
    let chat = h.chat(&h.sam_token, None, "Compare our creatives by AI tag in Segwise and file a creative brief for the worst performer.").await;
    let p = progress(&chat);
    assert_eq!(p[..2], ["Using Segwise · list_organizations".to_string(), "Using Segwise · compare_creative_performance".to_string()]);
    assert!(p[2].starts_with("Creating issue “Creative brief"), "{p:?}");
    let issue = h.s.issue("TNG-1");
    assert_eq!(issue["creator_id"], json!(h.s.sam), "the brief is Sam's issue");
    assert!(issue["description"].as_str().unwrap().contains("IPM 9.1"));
    // Static ads: plan first, then generate only after Sam's explicit "approve".
    h.model.push(r#"<tool name="segwise__plan_static_ads">{"org": "Acme Games", "brief": "gameplay-first"}</tool>"#);
    h.model.push("Plan p-31: three concepts, two sizes, about **120 tokens**. Reply *approve* to generate.");
    let chat = h.chat(&h.sam_token, chat["id"].as_str(), "Plan static ads from that brief.").await;
    assert!(answer(&chat).contains("120 tokens"));
    assert!(!segwise.calls().iter().any(|c| c.0 == "generate_static_ads"), "nothing is generated before approval");
    h.model.push(r#"<tool name="segwise__generate_static_ads">{"plan_id": "p-31", "approved": true}</tool>"#);
    h.model.push("Generated 6 assets: https://segwise.example/assets/p-31");
    let (st, v) = h.call(&h.sam_token, "POST", &format!("/api/agent/chats/{}/messages", chat["id"].as_str().unwrap()), json!({"message": "approve"})).await;
    assert!((200..300).contains(&st), "{v}");
    for _ in 0..300 {
        if segwise.calls().iter().any(|c| c.0 == "generate_static_ads") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let calls = segwise.calls();
    assert_eq!(calls.last().unwrap().0, "generate_static_ads");
    assert!(calls.iter().all(|c| c.2 == "sam@acme-games"));
}

// ---- DIR-331 AppDeploy --------------------------------------------------------------------------------

/// AppDeploy: added as a custom MCP server by URL from Agent personalization with a browser
/// sign-in; it shows up as "deploy-app". Mentioned on an issue (an @Tangent request) or asked in
/// chat, it deploys a live app and answers with its public URL; a reply in the same thread
/// redeploys it as a new version.
#[tokio::test]
async fn dir_331_appdeploy_publishes_web_apps_from_issues() {
    let h = hub("all").await;
    let versions = Arc::new(std::sync::Mutex::new(0u32));
    let v2 = versions.clone();
    let appdeploy = McpFixture::start(
        "deploy-app",
        FixtureAuth::OAuth,
        vec![
            tool("deploy_app", "Build and deploy a web app from a description; returns its public URL", json!({"name": {"type": "string"}, "spec": {"type": "string"}}), false),
            tool("update_app", "Change a deployed app and redeploy it (QA runs again)", json!({"name": {"type": "string"}, "change": {"type": "string"}}), false),
        ],
        false,
        Arc::new(move |t, a, _who| {
            let mut n = v2.lock().unwrap();
            *n += 1;
            let name = a["name"].as_str().unwrap_or("app");
            match t {
                "deploy_app" | "update_app" => text(&format!("Deployed https://{name}.appdeploy.example (version {n}, QA passed)")),
                _ => json!({"content": [], "isError": true}),
            }
        }),
    )
    .await;
    let k = h.sam("POST", "/api/agent/connectors", json!({"url": appdeploy.url})).await;
    let id = k["id"].as_str().unwrap().to_string();
    h.sam_signs_in(&id, &appdeploy, "guest-7f2").await;
    let v = h.sam("GET", "/api/agent/connectors", json!({})).await;
    let mine = v["connectors"].as_array().unwrap().iter().find(|c| c["id"] == json!(id)).unwrap();
    assert_eq!(mine["account"]["server_name"], "deploy-app", "the server appears as deploy-app");
    // Rename it so the agent can be asked by name.
    h.sam("PUT", &format!("/api/agent/connectors/{id}"), json!({"name": "AppDeploy"})).await;
    // An issue describing the app; Sam mentions the agent on it with AppDeploy.
    let issue = h.s.api_key().create_issue(json!({"teamId": h.s.team, "title": "Status page customers can see", "description": "A public page listing open incidents."})).await;
    let issue_id = issue["id"].as_str().unwrap().to_string();
    h.model.push(r#"<tool name="appdeploy__deploy_app">{"name": "status", "spec": "A public page listing open incidents."}</tool>"#);
    h.model.push("Live at https://status.appdeploy.example (version 1).");
    let r = h.sam("POST", "/api/agent/inline", json!({"text": "@Tangent build this with AppDeploy", "target": {"kind": "issue", "id": issue_id}, "field": "comment"})).await;
    assert_eq!(r["text"], "Live at https://status.appdeploy.example (version 1).");
    assert!(h.model.seen()[h.model.seen().len() - 2].system.contains("Status page customers can see"), "the issue is the brief");
    // In chat: deploy, then a reply in the same thread redeploys.
    h.model.push(r#"<tool name="appdeploy__deploy_app">{"name": "roadmap", "spec": "Project status dashboard"}</tool>"#);
    h.model.push("Deployed https://roadmap.appdeploy.example (version 2).");
    let chat = h.chat(&h.sam_token, None, "Use AppDeploy to publish a project status dashboard.").await;
    h.model.push(r#"<tool name="appdeploy__update_app">{"name": "roadmap", "change": "dark mode"}</tool>"#);
    h.model.push("Redeployed with dark mode (version 3, QA passed).");
    let chat = h.chat(&h.sam_token, chat["id"].as_str(), "Add dark mode.").await;
    assert!(answer(&chat).contains("version 3"));
    let calls = appdeploy.calls();
    assert_eq!(calls.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["deploy_app", "deploy_app", "update_app"]);
    assert!(calls.iter().all(|c| c.2 == "guest-7f2"));
}

// ---- DIR-354 Paper ------------------------------------------------------------------------------------

/// Paper: each person picks Paper under Agent personalization › MCP connectors and authorizes
/// their Paper account. From agent chat it turns an issue into design directions on a Paper
/// canvas and links them back; an automation that fires on new issues assigned to a designer
/// builds three directions in Paper with its owner's account and comments the link.
#[tokio::test]
async fn dir_354_paper_creates_designs_from_issues_in_chat_and_automations() {
    let h = hub("all").await;
    let paper = McpFixture::start(
        "Paper",
        FixtureAuth::OAuth,
        vec![
            tool("create_file", "Create a Paper file", json!({"name": {"type": "string"}}), false),
            tool("write_html", "Add a design (HTML and CSS) to an artboard", json!({"file": {"type": "string"}, "artboard": {"type": "string"}, "html": {"type": "string"}}), false),
            tool("get_file", "Read a Paper file", json!({"url": {"type": "string"}}), true),
        ],
        false,
        Arc::new(|t, a, who| match t {
            "create_file" => text(&format!("https://paper.example/f/{} (owner {who})", a["name"].as_str().unwrap_or("x").to_lowercase().replace(' ', "-"))),
            "write_html" => text(&format!("Artboard {} saved", a["artboard"].as_str().unwrap_or("?"))),
            "get_file" => text("Artboards: Login (email field, passkey button, 'Forgot?' link)"),
            _ => json!({"content": [], "isError": true}),
        }),
    )
    .await;
    // Paper from the list of connectors (Agent personalization), authorized with Sam's account.
    let k = h.sam("POST", "/api/agent/connectors", json!({"url": paper.url, "name": "Paper"})).await;
    let kid = k["id"].as_str().unwrap().to_string();
    h.sam_signs_in(&kid, &paper, "sam@paper").await;
    // Agent chat: the issue becomes a design; the agent comments the link.
    let issue = h.s.api_key().create_issue(json!({"teamId": h.s.team, "title": "Redesign sign-in", "description": "Email field, passkey button, forgot link."})).await;
    let ident = issue["identifier"].as_str().unwrap().to_string();
    h.model.push(r#"<tool name="get_issue">{"issue": "TNG-1"}</tool>"#);
    h.model.push(r#"<tool name="paper__create_file">{"name": "Redesign sign-in"}</tool>"#);
    h.model.push(r#"<tool name="paper__write_html">{"file": "redesign-sign-in", "artboard": "Login", "html": "<form>…</form>"}</tool>"#);
    h.model.push(r#"<tool name="add_comment">{"issue": "TNG-1", "body": "First design in Paper: https://paper.example/f/redesign-sign-in"}</tool>"#);
    h.model.push("Designed it in Paper and linked it on TNG-1.");
    let chat = h.chat(&h.sam_token, None, &format!("Create a first design in Paper for {ident} and link it.")).await;
    assert_eq!(progress(&chat)[1..3], ["Using Paper · create_file".to_string(), "Using Paper · write_html".to_string()]);
    let comments = h.s.comments(issue["id"].as_str().unwrap());
    assert!(comments.iter().any(|c| c.contains("https://paper.example/f/redesign-sign-in")), "{comments:?}");
    // The reverse: read a linked Paper file into requirements.
    h.model.push(r#"<tool name="paper__get_file">{"url": "https://paper.example/f/redesign-sign-in"}</tool>"#);
    h.model.push("Requirements: an email field, a passkey button and a 'Forgot?' link.");
    let chat2 = h.chat(&h.sam_token, None, "Read https://paper.example/f/redesign-sign-in and draft requirements.").await;
    assert!(answer(&chat2).contains("passkey"));

    // An automation: new issues assigned to Sam get three design directions in Paper.
    h.ada("PUT", "/api/automations/settings", json!({"enabled": true})).await;
    let auto = uuid::Uuid::new_v4().to_string();
    let body = json!({"client_id": "test", "mutations": [{"mutation_id": "m1", "entity": "automations", "id": auto, "kind": "create", "data": {
        "name": "Design directions", "team_id": h.s.team, "draft": false, "enabled": true,
        "instructions": "Create three design directions in Paper based on the issue, then comment the link on the issue.",
        "trigger": {"type": "event", "entity": "issues", "event": "created", "conditions": [{"field": "assignee", "op": "is", "value": h.s.sam}]},
        "capabilities": {"connectors": [{"id": kid, "tools": ["create_file", "write_html"], "auto_approve": true}]},
    }}]});
    let (st, v) = h.call(&h.sam_token, "POST", "/api/mutate", body).await;
    assert_eq!(st, 200, "{v}");
    // The engine starts following the op log from here.
    tangent_server::automations::pump(&h.s.store, &h.s.base).await;
    h.model.push(r#"<tool name="paper__create_file">{"name": "Export button"}</tool>"#);
    h.model.push(r#"<tool name="paper__write_html">{"file": "export-button", "artboard": "Direction A", "html": "<button>Export</button>"}</tool>
<tool name="paper__write_html">{"file": "export-button", "artboard": "Direction B", "html": "<a>Export</a>"}</tool>
<tool name="paper__write_html">{"file": "export-button", "artboard": "Direction C", "html": "<menu>Export</menu>"}</tool>"#);
    h.model.push(r#"<tool name="add_comment">{"issue": "TNG-2", "body": "Three directions in Paper: https://paper.example/f/export-button"}</tool>"#);
    h.model.push("Made three directions and commented the link.");
    let new_issue = h.s.api_key().create_issue(json!({"teamId": h.s.team, "title": "Export button", "assigneeId": h.s.sam})).await;
    let mut done = false;
    for _ in 0..200 {
        tangent_server::automations::pump(&h.s.store, &h.s.base).await;
        let status: Option<String> = h.s.store.with_conn(|c| c.query_row("SELECT status FROM automation_runs WHERE automation_id = ?1", [&auto], |r| r.get(0)).ok());
        if status.as_deref() == Some("succeeded") {
            done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let runs: Vec<(String, Option<String>)> = h.s.store.with_conn(|c| c.prepare("SELECT status, error FROM automation_runs").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap());
    assert!(done, "the automation run finished: {runs:?}");
    let comments = h.s.comments(new_issue["id"].as_str().unwrap());
    assert!(comments.iter().any(|c| c.contains("https://paper.example/f/export-button")), "{comments:?}");
    let auto_calls: Vec<(String, Value, String)> = paper.calls().into_iter().skip(3).collect();
    assert_eq!(auto_calls.iter().filter(|c| c.0 == "write_html").count(), 3);
    assert!(auto_calls.iter().all(|c| c.2 == "sam@paper"), "the automation used its owner's Paper authorization");
    // get_file wasn't chosen for the automation, so its runs aren't offered it.
    let run_tools = &h.model.seen()[h.model.seen().len() - 4].tools;
    assert!(run_tools.contains(&"paper__create_file".to_string()) && !run_tools.contains(&"paper__get_file".to_string()), "{run_tools:?}");
}
