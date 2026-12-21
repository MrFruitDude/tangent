//! Slack extras (chat/extras.rs), driven by signed fixture payloads against the mock Slack Web
//! API (tests/slack_kit). Each test is named after the feature ID it proves.

mod slack_kit;

use axum::http::StatusCode;
use serde_json::{Value, json};
use slack_kit::*;

fn texts(calls: &[Call]) -> Vec<String> {
    calls.iter().map(|c| c.body["text"].as_str().unwrap_or_default().to_string()).collect()
}

/// A member who doesn't manage integrations (admins only manage them here).
async fn member(app: &App) -> (String, String) {
    app.admins_manage_integrations().await;
    let bo = app.store.create_user("Bo Builder", Some("bo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&app.store, &bo, "member").unwrap();
    app.store.mutate(&app.admin, None, &[m("team_members", "bo-tng", "create", json!({"team_id": app.team, "user_id": bo}))]).unwrap();
    let token = app.store.create_token(&bo, "t").unwrap();
    (bo, token)
}

/// Link Slack account `external` (in Acme) to `user`, confirmed.
fn link(app: &App, external: &str, user: &str) {
    app.store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO chat_users (provider, workspace_id, external_user_id, user_id, confirmed, dm, created_at) VALUES ('slack', ?1, ?2, ?3, 1, 0, '2026-12-01T00:00:00Z')
                 ON CONFLICT(provider, workspace_id, external_user_id) DO UPDATE SET user_id = excluded.user_id, confirmed = 1",
                rusqlite::params![WORKSPACE, external, user],
            )
        })
        .unwrap();
}

async fn settings(app: &App, body: Value) -> (StatusCode, Value) {
    let (s, out, _) = app.api("PATCH", "/api/slack/settings", &app.admin_token, Some(body)).await;
    (s, out)
}

/// A block action on an issue's preview (INT-19), in #eng under message 1765229300.000500.
fn issue_action(user: &str, action: &str, issue: &str, value: Option<&str>) -> Value {
    let mut a = json!({ "action_id": action, "block_id": format!("tangent_issue:{issue}"), "type": "button", "value": issue });
    if let Some(v) = value {
        a = json!({ "action_id": action, "block_id": format!("tangent_issue:{issue}"), "type": "static_select", "selected_option": { "value": v } });
    }
    json!({
        "type": "block_actions", "team": { "id": WORKSPACE }, "user": { "id": user, "team_id": WORKSPACE },
        "trigger_id": "13345224609.738474920.8088930838d88f008e0",
        "container": { "type": "message_attachment", "message_ts": "1765229300.000500", "channel_id": "C0ENG", "is_app_unfurl": true },
        "channel": { "id": "C0ENG", "name": "eng" }, "actions": [a],
    })
}

// ---- INT-02 --------------------------------------------------------------------------------------

/// Two Slack workspaces on one Tangent workspace: each is listed, each is heard with its own
/// token, and an API-synced thread finds the workspace its channel is in.
#[tokio::test]
async fn int_02_several_slack_workspaces_are_each_heard_with_their_own_bot() {
    let app = app().await;
    *app.mock.state.oauth.lock().unwrap() = Some(json!({
        "access_token": "xoxb-beta-token", "bot_user_id": "U0BOTB", "team": { "id": "T0BETA", "name": "Beta" }, "authed_user": { "id": "U0ADAB" },
    }));
    app.install().await;
    *app.mock.state.oauth.lock().unwrap() = None;
    app.mock.clear();
    let (_, st, _) = app.api("GET", "/api/slack", &app.admin_token, None).await;
    let names: Vec<&str> = st["installs"].as_array().unwrap().iter().map(|i| i["workspace_name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Acme", "Beta"]);
    // A mention in Beta files with Beta's bot; one in Acme with Acme's.
    let mut beta = mention_event("EvBeta1", "C0BETA", "U0ADAB", "1765250000.1", None, "file Printer in Beta");
    beta["team_id"] = json!("T0BETA");
    beta["event"]["text"] = json!("<@U0BOTB> file Printer in Beta");
    app.event(&beta).await;
    app.event(&mention_event("EvAcme1", "C0ENG", "U0ADA", "1765250001.1", None, "file Printer in Acme")).await;
    let posts = app.mock.calls("chat.postMessage");
    let by: Vec<(&str, &str)> = posts.iter().map(|c| (c.body["channel"].as_str().unwrap(), c.token.as_deref().unwrap())).collect();
    assert_eq!(by[0], ("C0BETA", "xoxb-beta-token"), "{by:?}");
    assert_eq!(by[1].0, "C0ENG");
    assert_ne!(by[1].1, "xoxb-beta-token");
    let threads = app.query("SELECT workspace_id, channel FROM chat_threads ORDER BY created_at");
    assert_eq!(threads, vec![vec![json!("T0BETA"), json!("C0BETA")], vec![json!("T0ACME"), json!("C0ENG")]]);
}

// ---- INT-04 --------------------------------------------------------------------------------------

#[tokio::test]
async fn int_04_agent_guidance_steers_team_status_and_project() {
    let app = app().await;
    let (_, bo_token) = member(&app).await;
    // Only someone who manages integrations writes the guidance.
    let (s, _, _) = app.api("PATCH", "/api/slack/settings", &bo_token, Some(json!({"agent_guidance": "x"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let guidance = "Channels named after a product file into its project. Bugs start in Triage. When unsure, use the TNG team.";
    let (s, out) = settings(&app, json!({"agent_guidance": guidance})).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["settings"]["agent_guidance"], guidance);
    // #launch receives the updates of project Launch.
    app.store.mutate(&app.admin, None, &[m("projects", "p-launch", "create", json!({"name": "Launch", "team_ids": [app.team]}))]).unwrap();
    let route = json!({"target_kind": "project", "target_id": "p-launch", "channel_id": "C0LAUNCH", "channel_name": "launch", "events": ["project_update"]});
    assert_eq!(app.api("POST", "/api/slack/subscriptions", &app.admin_token, Some(route)).await.0, StatusCode::OK);
    // The agent is told the guidance, the channel and its project.
    let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let s2 = seen.clone();
    let router = axum::Router::new().fallback(move |body: String| {
        let s2 = s2.clone();
        async move {
            s2.lock().unwrap().push(serde_json::from_str::<Value>(&body).unwrap_or(Value::Null));
            axum::Json(json!({"content": [{"type": "text", "text": "Filed."}], "usage": {"input_tokens": 1, "output_tokens": 1}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    app.store.set_allow_private_outbound(true);
    let (s, out, _) = app.api("POST", "/api/ai/providers", &app.admin_token, Some(json!({"kind": "anthropic", "api_key": "sk-test", "base_url": format!("http://{addr}")}))).await;
    assert_eq!(s, StatusCode::CREATED, "{out}");
    app.event(&mention_event("EvG1", "C0LAUNCH", "U0ADA", "1765251000.1", None, "please file a bug: the countdown is off by a day")).await;
    let system = seen.lock().unwrap()[0]["system"].as_str().unwrap().to_string();
    assert!(system.contains(guidance), "{system}");
    assert!(system.contains("Slack channel #launch") && system.contains("project \"Launch\""), "{system}");
    // The bot's own `file` verb puts the issue in the channel's project.
    app.event(&mention_event("EvG2", "C0LAUNCH", "U0ADA", "1765251001.1", None, "file Countdown off by one")).await;
    let issue = app.newest_issue();
    assert_eq!((issue["title"].as_str(), issue["project_id"].as_str()), (Some("Countdown off by one"), Some("p-launch")));
    // Elsewhere, no project.
    app.event(&mention_event("EvG3", "C0ENG", "U0ADA", "1765251002.1", None, "file Search is slow")).await;
    assert!(app.newest_issue()["project_id"].is_null());
}

// ---- INT-05 --------------------------------------------------------------------------------------

#[tokio::test]
async fn int_05_workflow_builder_mentions_need_the_setting() {
    let app = app().await;
    let workflow = |id: &str| {
        let mut e = mention_event(id, "C0ENG", "U0WFBOT", "1765252000.1", None, "file Weekly backup check");
        e["event"]["bot_id"] = json!("B0WORKFLOW");
        e["event"]["bot_profile"] = json!({"app_id": "A0WORKFLOWBUILDER", "name": "Backup checklist"});
        e
    };
    let before = app.query("SELECT COUNT(*) FROM issues")[0][0].clone();
    app.event(&workflow("EvW1")).await;
    assert_eq!(app.query("SELECT COUNT(*) FROM issues")[0][0], before, "off by default: a workflow's mention is ignored");
    let (_, out) = settings(&app, json!({"workflow_mentions": true})).await;
    assert_eq!(out["settings"]["workflow_mentions"], true);
    app.event(&workflow("EvW2")).await;
    let issue = app.newest_issue();
    assert_eq!(issue["title"], "Weekly backup check");
    assert_eq!(issue["source"], "slack");
    assert_eq!(app.mock.calls("bots.info")[0].body["bot"], "B0WORKFLOW", "the workflow is named by its bot");
    assert!(texts(&app.mock.calls("chat.postMessage")).iter().any(|t| t.contains("Weekly backup check")));
    // Tangent's own messages never count, even with the setting on.
    let mut own = mention_event("EvW3", "C0ENG", "U0BOT", "1765252001.1", None, "file Loop");
    own["event"]["bot_id"] = json!("B0TANGENT");
    own["event"]["bot_profile"] = json!({"app_id": "A0TANGENT"});
    app.event(&own).await;
    assert_ne!(app.newest_issue()["title"], "Loop");
}

// ---- INT-06 --------------------------------------------------------------------------------------

#[tokio::test]
async fn int_06_settings_give_the_mcp_address_for_slacks_assistant() {
    let app = app().await;
    let (_, st, _) = app.api("GET", "/api/slack", &app.admin_token, None).await;
    assert_eq!(st["settings"]["mcp_url"], "http://tangent.test/mcp");
    // The address answers MCP (initialize) for a signed-in person.
    let (s, out, _) = app
        .api("POST", "/mcp", &app.admin_token, Some(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "slackbot", "version": "1"}}})))
        .await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert!(out["result"]["serverInfo"]["name"].is_string(), "{out}");
}

// ---- INT-08 --------------------------------------------------------------------------------------

fn template(app: &App, id: &str, team: Option<&str>, name: &str, fields: Value) {
    let mut data = json!({"name": name, "title": "", "body": format!("{name} body"), "fields": fields});
    if let Some(t) = team {
        data["team_id"] = json!(t);
    }
    app.store.mutate(&app.admin, None, &[m("templates", id, "create", data)]).unwrap();
}

fn blocks(view: &Value) -> Vec<String> {
    view["blocks"].as_array().unwrap().iter().map(|b| b["block_id"].as_str().unwrap().to_string()).collect()
}

fn options(view: &Value, block: &str) -> Vec<String> {
    let b = view["blocks"].as_array().unwrap().iter().find(|b| b["block_id"] == block).unwrap();
    b["element"]["options"].as_array().unwrap().iter().map(|o| o["text"]["text"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn int_08_up_to_ten_templates_plus_the_team_default_in_the_create_form() {
    let app = app().await;
    let (ops, _) = tangent_server::seed::create_team(&app.store, &app.admin, "OPS", "Operations", "#111").unwrap();
    let (sec, _) = tangent_server::seed::create_team(&app.store, &app.admin, "SEC", "Security", "#000").unwrap();
    app.store.mutate(&app.admin, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    template(&app, "t-bug", None, "Bug report", json!({"priority": 2}));
    template(&app, "t-ops", Some(&ops), "Incident", json!({}));
    template(&app, "t-sec", Some(&sec), "Vulnerability", json!({}));
    template(&app, "t-tng-default", Some(&app.team), "TNG intake", json!({"priority": 4}));
    app.store.mutate(&app.admin, None, &[m("teams", &app.team, "update", json!({"default_template_id": "t-tng-default"}))]).unwrap();
    // Ten at most; a private team's template never reaches Slack.
    let eleven: Vec<String> = (0..11).map(|i| format!("t{i}")).collect();
    for id in &eleven {
        template(&app, id, None, id, json!({}));
    }
    let (s, out) = settings(&app, json!({"templates": eleven})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{out}");
    let (s, out) = settings(&app, json!({"templates": ["t-bug", "t-sec"]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{out}");
    assert!(out["error"]["message"].as_str().unwrap().contains("private"));
    let (s, out) = settings(&app, json!({"templates": ["t-bug", "t-ops"]})).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["settings"]["templates"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Bug report", "Incident"]);

    // The form opens on the first team, Operations: the workspace template and Ops' own.
    app.interaction(&fixture("message_action")).await;
    let view = app.mock.calls("views.open")[0].body["view"].clone();
    assert_eq!(blocks(&view), ["team", "template", "title", "description", "priority", "assignee", "sync"]);
    assert!(options(&view, "team")[0].contains("Operations"), "teams sort by name");
    assert_eq!(options(&view, "template"), ["No template", "Bug report", "Incident"]);
    assert_eq!(view["blocks"][0]["dispatch_action"], true);
    // Picking TNG refreshes the form: the workspace template and TNG's default.
    let pick_team = json!({
        "type": "block_actions", "team": { "id": WORKSPACE }, "user": { "id": "U0ADA", "team_id": WORKSPACE },
        "actions": [{ "action_id": "team", "block_id": "team", "type": "static_select", "selected_option": { "value": app.team } }],
        "view": { "id": "V0OPENED", "callback_id": "create_issue", "private_metadata": view["private_metadata"], "state": { "values": {
            "team": { "team": { "type": "static_select", "selected_option": { "value": app.team } } },
            "title": { "title": { "type": "plain_text_input", "value": "Kept title" } },
        } } },
    });
    app.interaction(&pick_team).await;
    let update = app.mock.calls("views.update")[0].body.clone();
    assert_eq!(update["view_id"], "V0OPENED");
    assert_eq!(options(&update["view"], "template"), ["No template", "Bug report", "TNG intake (team default)"]);
    assert!(update["view"].to_string().contains("Kept title"), "what was typed stays");

    // Submitting with TNG's default applies it: its priority (the form left none), its body.
    let mut sub = submission(&app.team);
    let values = &mut sub["view"]["state"]["values"];
    values["template"] = json!({ "template": { "type": "static_select", "selected_option": { "value": "t-tng-default" } } });
    values["description"]["description"]["value"] = json!(null);
    values["priority"]["priority"]["selected_option"]["value"] = json!("0");
    let (s, out, _) = app.interaction(&sub).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    let issue = app.newest_issue();
    assert_eq!((issue["template_id"].as_str(), issue["priority"].as_i64(), issue["description"].as_str()), (Some("t-tng-default"), Some(4), Some("TNG intake body")));
    // Ops' template can't be used for TNG.
    let mut bad = submission(&app.team);
    bad["view"]["state"]["values"]["template"] = json!({ "template": { "type": "static_select", "selected_option": { "value": "t-ops" } } });
    let (_, out, _) = app.interaction(&bad).await;
    assert_eq!(out["response_action"], "errors", "{out}");
    assert!(out["errors"]["template"].is_string());
}

// ---- INT-16 --------------------------------------------------------------------------------------

#[tokio::test]
async fn int_16_a_channel_hears_issues_entering_a_view_and_closing_in_it() {
    let app = app().await;
    let urgent = json!({"match": "all", "conditions": [{"field": "priority", "op": "in", "values": ["1"]}]});
    app.store.mutate(&app.admin, None, &[m("views", "v-urgent", "create", json!({"name": "Urgent bugs", "team_id": app.team, "shared": true, "filters": urgent}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "i1", "update", json!({"priority": 1}))]).unwrap();
    // A member who can't see the view can't route it.
    let (_, bo_token) = member(&app).await;
    app.store.mutate(&app.admin, None, &[m("views", "v-mine", "create", json!({"name": "Ada's", "shared": false, "filters": urgent}))]).unwrap();
    let mine = json!({"target_kind": "view", "target_id": "v-mine", "channel_id": "C0ENG", "events": ["view_entered"]});
    assert_eq!(app.api("POST", "/api/slack/subscriptions", &bo_token, Some(mine)).await.0, StatusCode::FORBIDDEN);
    // Route the shared view to #eng: issues added, and completed or canceled.
    let route = json!({"target_kind": "view", "target_id": "v-urgent", "channel_id": "C0ENG", "channel_name": "eng", "events": ["view_entered", "view_closed"]});
    let (s, out, _) = app.api("POST", "/api/slack/subscriptions", &bo_token, Some(route)).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["subscriptions"][0]["target_name"], "Urgent bugs");
    assert_eq!(app.query("SELECT issue_id FROM chat_view_members"), vec![vec![json!("i1")]], "seeded: TNG-1 was already in it");
    app.dispatch().await;
    app.mock.clear();
    // TNG-1 is edited (already in the view): nothing. TNG-2 becomes urgent: it entered.
    app.store.mutate(&app.admin, None, &[m("issues", "i1", "update", json!({"title": "Issue 1 renamed"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "i2", "update", json!({"priority": 1}))]).unwrap();
    // A new urgent issue enters too.
    app.store.mutate(&app.admin, None, &[m("issues", "i9", "create", json!({"team_id": app.team, "title": "Fire", "priority": 1}))]).unwrap();
    app.dispatch().await;
    let t = texts(&app.mock.calls("chat.postMessage"));
    let view_posts: Vec<&String> = t.iter().filter(|x| x.contains("Urgent bugs")).collect();
    assert_eq!(view_posts.len(), 2, "{t:?}");
    assert!(view_posts[0].contains("TNG-2 Issue 2") && view_posts[0].contains("was added to") && view_posts[0].contains("/view/v-urgent"), "{t:?}");
    assert!(view_posts[1].contains("Fire"), "{t:?}");
    // TNG-1 is completed: the channel hears it. Moving TNG-2 out of the view is silent.
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("issues", "i1", "update", json!({"state_id": app.state("Done")}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "i2", "update", json!({"priority": 3}))]).unwrap();
    app.dispatch().await;
    let t = texts(&app.mock.calls("chat.postMessage"));
    let view_posts: Vec<&String> = t.iter().filter(|x| x.contains("Urgent bugs")).collect();
    assert_eq!(view_posts.len(), 1, "{t:?}");
    assert!(view_posts[0].contains("TNG-1") && view_posts[0].contains("was completed (Done)"), "{t:?}");
    // Only "issues added": a cancel is quiet, a new arrival isn't.
    let route = json!({"target_kind": "view", "target_id": "v-urgent", "channel_id": "C0ENG", "channel_name": "eng", "events": ["view_entered"]});
    app.api("POST", "/api/slack/subscriptions", &bo_token, Some(route)).await;
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("issues", "i9", "update", json!({"state_id": app.state("Canceled")}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "i3", "update", json!({"priority": 1}))]).unwrap();
    app.dispatch().await;
    let t = texts(&app.mock.calls("chat.postMessage"));
    let view_posts: Vec<&String> = t.iter().filter(|x| x.contains("Urgent bugs")).collect();
    assert_eq!(view_posts.len(), 1, "{t:?}");
    assert!(view_posts[0].contains("TNG-3"), "{t:?}");
}

// ---- INBOX-27 ------------------------------------------------------------------------------------

/// A project view can be routed to a Slack channel like an issue view: the channel hears when a
/// project enters it and when a watched property of a project in it changes. A follower who
/// linked Slack with direct messages on gets the same alert as a DM, worded as the Inbox words it.
#[tokio::test]
async fn inbox_27_a_project_view_alerts_slack_when_matching_projects_change() {
    let app = app().await;
    let started = json!({"match": "all", "conditions": [{"field": "projectStatus", "op": "in", "values": ["started"]}]});
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "create", json!({"name": "Sync", "team_ids": [app.team], "status": "started"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("projects", "p2", "create", json!({"name": "Docs", "team_ids": [app.team], "status": "planned"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("views", "pv", "create", json!({"name": "In progress", "kind": "projects", "shared": true, "filters": started}))]).unwrap();
    // Issue view events are refused on a project view, and the other way round.
    let bad = json!({"target_kind": "view", "target_id": "pv", "channel_id": "C0ENG", "events": ["view_entered"]});
    let (s, out, _) = app.api("POST", "/api/slack/subscriptions", &app.admin_token, Some(bad)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{out}");
    // Route it with every event (none named): projects added and changed.
    let route = json!({"target_kind": "view", "target_id": "pv", "channel_id": "C0ENG", "channel_name": "eng"});
    let (s, out, _) = app.api("POST", "/api/slack/subscriptions", &app.admin_token, Some(route)).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["subscriptions"][0]["events"], json!(["project_view_entered", "project_view_changed"]));
    assert_eq!(app.query("SELECT project_id FROM chat_view_projects"), vec![vec![json!("p1")]], "seeded: Sync was already in it");
    app.dispatch().await;
    app.mock.clear();

    // Docs starts: it entered. Sync's description is no news; its lead and target date are.
    let bo = app.store.create_user("Bo Builder", Some("bo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&app.store, &bo, "member").unwrap();
    app.store.mutate(&app.admin, None, &[m("projects", "p2", "update", json!({"status": "started"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "update", json!({"description": "Longer"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "update", json!({"lead_id": bo, "target_date": "2027-03-01"}))]).unwrap();
    app.dispatch().await;
    let t = texts(&app.mock.calls("chat.postMessage"));
    let posts: Vec<&String> = t.iter().filter(|x| x.contains("In progress")).collect();
    assert_eq!(posts.len(), 2, "{t:?}");
    assert!(posts[0].contains("Docs") && posts[0].contains("was added to") && posts[0].contains("/view/pv"), "{t:?}");
    assert!(posts[1].contains("Sync") && posts[1].contains("lead and target date changed in"), "{t:?}");
    // Completing Sync is a change of a project that was in the view; then it is gone from it.
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "update", json!({"status": "completed"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "update", json!({"name": "Sync v1"}))]).unwrap();
    app.dispatch().await;
    let t = texts(&app.mock.calls("chat.postMessage"));
    let posts: Vec<&String> = t.iter().filter(|x| x.contains("In progress")).collect();
    assert_eq!(posts.len(), 1, "{t:?}");
    assert!(posts[0].contains("status changed in"), "{t:?}");

    // A follower with Slack direct messages on hears it in a DM, worded like the Inbox.
    app.store.mutate(&app.admin, None, &[m("team_members", "bo-tng", "create", json!({"team_id": app.team, "user_id": bo}))]).unwrap();
    app.store.mutate(&bo, None, &[m("view_subscriptions", "bo-pv", "create", json!({"view_id": "pv"}))]).unwrap();
    link(&app, "U0BO", &bo);
    app.store.with_conn(|c| c.execute("UPDATE chat_users SET dm = 1 WHERE user_id = ?1", [&bo])).unwrap();
    app.dispatch().await;
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("projects", "p3", "create", json!({"name": "Search", "team_ids": [app.team], "status": "planned"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("projects", "p3", "update", json!({"status": "started"}))]).unwrap();
    app.dispatch().await;
    let dms: Vec<Value> = app.mock.calls("chat.postMessage").into_iter().filter(|c| c.body["channel"] == "U0BO").map(|c| c.body).collect();
    assert_eq!(dms.len(), 1, "{dms:?}");
    let text = dms[0]["text"].as_str().unwrap();
    assert!(text.contains("Ada Admin moved") && text.contains("Search") && text.contains("into “In progress”"), "{text}");
}

// ---- INT-17 --------------------------------------------------------------------------------------

#[tokio::test]
async fn int_17_new_projects_get_a_channel_that_invites_bookmarks_and_renames() {
    let app = app().await;
    let (bo, _) = member(&app).await;
    link(&app, "U0BO", &bo);
    // Off by default.
    app.store.mutate(&app.admin, None, &[m("projects", "p0", "create", json!({"name": "Quiet", "team_ids": [app.team]}))]).unwrap();
    app.dispatch().await;
    assert!(app.mock.calls("conversations.create").is_empty());
    let (_, out) = settings(&app, json!({"project_channels": true})).await;
    assert_eq!(out["settings"]["project_channels"], true);
    // The install needs the new permissions to do it.
    assert!(out["bot_scopes"].as_array().unwrap().contains(&json!("channels:manage")) && out["bot_scopes"].as_array().unwrap().contains(&json!("bookmarks:write")));
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "create", json!({"name": "Faster search: v2", "team_ids": [app.team], "lead_id": bo, "member_ids": [app.admin]}))]).unwrap();
    app.dispatch().await;
    let made = app.mock.calls("conversations.create");
    assert_eq!(made.len(), 1);
    assert_eq!((made[0].body["name"].as_str(), made[0].body["is_private"].as_bool()), (Some("faster-search-v2"), Some(false)));
    let mut invited: Vec<String> = app.mock.calls("conversations.invite")[0].body["users"].as_str().unwrap().split(',').map(str::to_string).collect();
    invited.sort();
    assert_eq!(invited, ["U0ADA", "U0BO"]);
    let bookmark = &app.mock.calls("bookmarks.add")[0].body;
    let channel = bookmark["channel_id"].as_str().unwrap().to_string();
    assert_eq!(bookmark["link"].as_str().unwrap().split("/project/").next(), Some("http://tangent.test"));
    assert_eq!(bookmark["title"], "Faster search: v2");
    // The channel hears the project's updates.
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("project_updates", "pu1", "create", json!({"project_id": "p1", "body": "Index rebuilt", "health": "on_track"}))]).unwrap();
    app.dispatch().await;
    let posts = app.mock.calls("chat.postMessage");
    assert!(posts.iter().any(|p| p.body["channel"] == channel.as_str() && p.body["text"].as_str().unwrap().contains("Index rebuilt")), "{:?}", texts(&posts));
    // Renaming the project renames the channel, once.
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "update", json!({"name": "Instant search"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "update", json!({"description": "Faster"}))]).unwrap();
    app.dispatch().await;
    let renamed = app.mock.calls("conversations.rename");
    assert_eq!(renamed.len(), 1);
    assert_eq!((renamed[0].body["channel"].as_str(), renamed[0].body["name"].as_str()), (Some(channel.as_str()), Some("instant-search")));
    assert_eq!(app.query("SELECT name FROM chat_project_channels WHERE project_id = 'p1'")[0][0], json!("instant-search"));
    assert!(app.mock.calls("conversations.create").is_empty(), "no second channel");
}

// ---- INT-19 --------------------------------------------------------------------------------------

#[tokio::test]
async fn int_19_issue_previews_assign_comment_subscribe_and_sync() {
    let app = app().await;
    let (bo, _) = member(&app).await;
    let mut shared = fixture("event_link_shared");
    shared["event"]["links"][0]["url"] = json!("http://tangent.test/issue/TNG-1");
    app.event(&shared).await;
    let unfurl = &app.mock.calls("chat.unfurl")[0].body["unfurls"]["http://tangent.test/issue/TNG-1"];
    let actions = unfurl["blocks"].as_array().unwrap().iter().find(|b| b["type"] == "actions").expect("actions under the preview");
    let ids: Vec<&str> = actions["elements"].as_array().unwrap().iter().map(|e| e["action_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["unfurl_assign", "unfurl_comment", "unfurl_subscribe", "unfurl_sync"]);
    // Someone not linked to Tangent is told to link first; nothing changes.
    app.mock.clear();
    app.interaction(&issue_action("U0JO", "unfurl_assign", "i1", Some(&bo))).await;
    assert!(app.issue("i1")["assignee_id"].is_null());
    assert!(texts(&app.mock.calls("chat.postEphemeral"))[0].contains("Link your Slack account"));
    // Ada (linked when she installed) assigns Bo, in a form only she sees (wave 30 fix).
    app.mock.clear();
    app.interaction(&issue_action("U0ADA", "unfurl_assign", "i1", None)).await;
    let form = app.mock.calls("views.open")[0].body["view"].clone();
    let submit = json!({
        "type": "view_submission", "team": { "id": WORKSPACE }, "user": { "id": "U0ADA", "team_id": WORKSPACE },
        "view": { "id": "V0A", "callback_id": "unfurl_assign", "private_metadata": form["private_metadata"], "state": { "values": { "assignee": { "assignee": { "type": "static_select", "selected_option": { "value": bo } } } } } },
    });
    app.interaction(&submit).await;
    assert_eq!(app.issue("i1")["assignee_id"], bo.as_str());
    assert_eq!(texts(&app.mock.calls("chat.postEphemeral")), vec!["Assigned <http://tangent.test/issue/TNG-1|TNG-1 Issue 1> to Bo Builder.".to_string()]);
    // Subscribe and unsubscribe: each click flips it.
    let q = format!("SELECT COUNT(*) FROM issue_subscriptions WHERE issue_id = 'i1' AND user_id = '{}'", app.admin);
    let before = app.query(&q)[0][0].as_i64().unwrap();
    app.mock.clear();
    app.interaction(&issue_action("U0ADA", "unfurl_subscribe", "i1", None)).await;
    assert_eq!(app.query(&q)[0][0].as_i64().unwrap(), 1 - before);
    app.interaction(&issue_action("U0ADA", "unfurl_subscribe", "i1", None)).await;
    assert_eq!(app.query(&q)[0][0].as_i64().unwrap(), before);
    let said = texts(&app.mock.calls("chat.postEphemeral"));
    assert!(said.iter().any(|t| t.starts_with("You're subscribed to")) && said.iter().any(|t| t.starts_with("You unsubscribed from")), "{said:?}");
    // Comment: a form, then the comment as Ada.
    app.mock.clear();
    app.interaction(&issue_action("U0ADA", "unfurl_comment", "i1", None)).await;
    let form = app.mock.calls("views.open")[0].body["view"].clone();
    assert_eq!(form["callback_id"], "unfurl_comment");
    let submit = json!({
        "type": "view_submission", "team": { "id": WORKSPACE }, "user": { "id": "U0ADA", "team_id": WORKSPACE },
        "view": { "id": "V0C", "callback_id": "unfurl_comment", "private_metadata": form["private_metadata"], "state": { "values": { "body": { "body": { "type": "plain_text_input", "value": "Looking at it *now*" } } } } },
    });
    let (s, out, _) = app.interaction(&submit).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    let c = app.query("SELECT body, user_id FROM comments WHERE issue_id = 'i1'");
    assert_eq!(c, vec![vec![json!("Looking at it *now*"), json!(app.admin)]]);
    // Sync thread: the conversation the preview is in becomes a synced thread.
    app.mock.clear();
    app.interaction(&issue_action("U0ADA", "unfurl_sync", "i1", None)).await;
    assert_eq!(app.query("SELECT channel, thread_ts, synced FROM chat_threads WHERE issue_id = 'i1'"), vec![vec![json!("C0ENG"), json!("1765229300.000500"), json!(1)]]);
    assert!(texts(&app.mock.calls("chat.postMessage"))[0].contains("This thread now syncs with"));
    app.event(&message_event("EvSyncR", "C0ENG", "U0ADA", "1765229301.1", Some("1765229300.000500"), "Reply from Slack")).await;
    assert_eq!(app.query("SELECT COUNT(*) FROM comments WHERE issue_id = 'i1' AND body = 'Reply from Slack'")[0][0], json!(1));
}

// ---- INT-20 --------------------------------------------------------------------------------------

#[tokio::test]
async fn int_20_typed_issue_ids_get_a_link_once_per_thread_per_hour() {
    let app = app().await;
    let t0 = 1_765_300_000_000;
    app.store.set_now(Some(t0));
    let (sec, _) = tangent_server::seed::create_team(&app.store, &app.admin, "SEC", "Security", "#000").unwrap();
    app.store.mutate(&app.admin, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "s1", "create", json!({"team_id": sec, "title": "Embargoed"}))]).unwrap();
    app.mock.clear();
    let say = |id: &str, ts: &str, thread: Option<&str>, text: &str| message_event(id, "C0ENG", "U0JO", ts, thread, text);
    app.event(&say("EvI1", "1765300000.1", None, "Is TNG-2 related to SEC-1? see also tng-3")).await;
    let posts = app.mock.calls("chat.postMessage");
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].body["thread_ts"], "1765300000.1");
    assert_eq!(posts[0].body["text"], "<http://tangent.test/issue/TNG-2|TNG-2 Issue 2>\n<http://tangent.test/issue/TNG-3|TNG-3 Issue 3>", "a private team's issue is never named");
    // The same thread within the hour: nothing; TNG-1 is new there.
    app.mock.clear();
    app.event(&say("EvI2", "1765300100.1", Some("1765300000.1"), "TNG-2 again, and TNG-1")).await;
    assert_eq!(texts(&app.mock.calls("chat.postMessage")), vec!["<http://tangent.test/issue/TNG-1|TNG-1 Issue 1>".to_string()]);
    // Another message's thread gets its own reply.
    app.mock.clear();
    app.event(&say("EvI3", "1765300200.1", None, "TNG-2")).await;
    assert_eq!(app.mock.calls("chat.postMessage")[0].body["thread_ts"], "1765300200.1");
    // After 60 minutes the first thread hears it again.
    app.store.set_now(Some(t0 + 61 * 60 * 1000));
    app.mock.clear();
    app.event(&say("EvI4", "1765303700.1", Some("1765300000.1"), "TNG-2?")).await;
    assert_eq!(app.mock.calls("chat.postMessage").len(), 1);
    // Switched off: nothing.
    settings(&app, json!({"issue_id_links": false})).await;
    app.mock.clear();
    app.event(&say("EvI5", "1765303800.1", None, "TNG-3")).await;
    assert!(app.mock.calls("chat.postMessage").is_empty());
    app.store.set_now(None);
}

// ---- INT-21 --------------------------------------------------------------------------------------

#[tokio::test]
async fn int_21_slash_command_files_and_confirms_privately() {
    let app = app().await;
    let form = serde_urlencoded::to_string([
        ("team_id", WORKSPACE), ("channel_id", "C0OPS"), ("channel_name", "ops"), ("user_id", "U0ADA"), ("command", "/tangent"),
        ("text", "file Printer jams"), ("trigger_id", "13345224609.738474920.8088930838d88f008e0"), ("response_url", "https://hooks.slack.com/commands/T0ACME/1/abc"),
    ])
    .unwrap();
    let (s, _, body) = app.send(app.signed_with("/api/slack/commands", "application/x-www-form-urlencoded", form.into_bytes(), SECRET, app.now_secs())).await;
    assert_eq!((s, body.as_str()), (StatusCode::OK, ""));
    let view = app.mock.calls("views.open")[0].body["view"].clone();
    assert_eq!(view["callback_id"], "create_issue");
    assert_eq!(blocks(&view), ["team", "title", "description", "priority", "assignee"], "no thread to sync");
    assert!(view.to_string().contains("Printer jams"));
    app.mock.clear();
    let mut sub = submission(&app.team);
    sub["view"]["private_metadata"] = view["private_metadata"].clone();
    sub["view"]["state"]["values"]["title"]["title"]["value"] = json!("Printer jams");
    let (s, out, _) = app.interaction(&sub).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    let issue = app.newest_issue();
    assert_eq!((issue["title"].as_str(), issue["creator_id"].as_str()), (Some("Printer jams"), Some(app.admin.as_str())));
    let ident = app.identifier(&issue);
    let private = app.mock.calls("chat.postEphemeral");
    assert_eq!(texts(&private), vec![format!("Created <http://tangent.test/issue/{ident}|{ident} Printer jams>.")]);
    assert_eq!((private[0].body["channel"].as_str(), private[0].body["user"].as_str()), (Some("C0OPS"), Some("U0ADA")));
    assert!(app.mock.calls("chat.postMessage").is_empty(), "nothing in the channel");
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_threads")[0][0], json!(0));
}

// ---- INT-22 --------------------------------------------------------------------------------------

/// `attachmentLinkSlack(syncToCommentThread: true)` links a thread already in progress and turns
/// on comment sync, also with several Slack workspaces connected (the channel names its own).
#[tokio::test]
async fn int_22_api_links_a_slack_thread_and_turns_on_sync() {
    use tower::ServiceExt;
    let app = app().await;
    let key = tangent_server::compat::create_personal_key(&app.store, &app.admin, "Script").unwrap();
    let gql = |q: &str, v: Value| {
        let req = axum::http::Request::builder().method("POST").uri("/graphql").header("authorization", key.clone()).header("content-type", "application/json").body(axum::body::Body::from(json!({"query": q, "variables": v}).to_string())).unwrap();
        let router = app.router.clone();
        async move { body(router.oneshot(req).await.unwrap()).await.1 }
    };
    // A second workspace, Beta; #support (Acme) is connected to the team.
    *app.mock.state.oauth.lock().unwrap() = Some(json!({"access_token": "xoxb-beta-token", "bot_user_id": "U0BOTB", "team": { "id": "T0BETA", "name": "Beta" }, "authed_user": { "id": "U0ADAB" }}));
    app.install().await;
    *app.mock.state.oauth.lock().unwrap() = None;
    let route = json!({"target_kind": "team", "target_id": app.team, "channel_id": "C0SUPPORT", "channel_name": "support", "events": ["issue_created"], "workspace_id": WORKSPACE});
    assert_eq!(app.api("POST", "/api/slack/subscriptions", &app.admin_token, Some(route)).await.0, StatusCode::OK);
    let q = "mutation($u: String!) { attachmentLinkSlack(issueId: \"i2\", url: $u, syncToCommentThread: true) { success attachment { sourceType title } } }";
    let out = gql(q, json!({"u": "https://acme.slack.com/archives/C0SUPPORT/p1765229000000200"})).await;
    assert_eq!(out["data"]["attachmentLinkSlack"]["success"], true, "{out}");
    assert_eq!(app.query("SELECT workspace_id, channel, thread_ts, synced FROM chat_threads WHERE issue_id = 'i2'"), vec![vec![json!("T0ACME"), json!("C0SUPPORT"), json!("1765229000.000200"), json!(1)]]);
    app.dispatch().await;
    app.mock.clear();
    // Comments on the issue reach the thread with Acme's bot.
    app.store.mutate(&app.admin, None, &[m("comments", "c-api", "create", json!({"issue_id": "i2", "body": "On it"}))]).unwrap();
    app.dispatch().await;
    let posts = app.mock.calls("chat.postMessage");
    assert!(posts.iter().any(|p| p.body["channel"] == "C0SUPPORT" && p.body["thread_ts"] == "1765229000.000200" && p.body["text"] == "On it" && p.token.as_deref() != Some("xoxb-beta-token")), "{:?}", texts(&posts));
}

// ---- wave 30 fix pass -------------------------------------------------------------------------------

/// A model speaking the Anthropic Messages shape: answers in order (then "Done."), requests kept.
async fn scripted_model(app: &App, answers: &[&str]) -> std::sync::Arc<std::sync::Mutex<Vec<Value>>> {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let queue = std::sync::Arc::new(std::sync::Mutex::new(answers.iter().map(|s| s.to_string()).collect::<std::collections::VecDeque<String>>()));
    let (s2, q2) = (seen.clone(), queue.clone());
    let router = axum::Router::new().fallback(move |body: String| {
        let (s2, q2) = (s2.clone(), q2.clone());
        async move {
            s2.lock().unwrap().push(serde_json::from_str::<Value>(&body).unwrap_or(Value::Null));
            let text = q2.lock().unwrap().pop_front().unwrap_or_else(|| "Done.".into());
            axum::Json(json!({"content": [{"type": "text", "text": text}], "usage": {"input_tokens": 1, "output_tokens": 1}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    app.store.set_allow_private_outbound(true);
    let (s, out, _) = app.api("POST", "/api/ai/providers", &app.admin_token, Some(json!({"kind": "anthropic", "api_key": "sk-test", "base_url": format!("http://{addr}")}))).await;
    assert_eq!(s, StatusCode::CREATED, "{out}");
    seen
}

/// Defect 2 (AUTO-22): "Enable the agent in Slack" gates the @mention agent and `/tangent`
/// questions. On by default; switched off, a question gets no agent answer, only a private note.
#[tokio::test]
async fn wave30_fix_the_agent_switch_gates_the_mention_agent() {
    let app = app().await;
    let seen = scripted_model(&app, &["TNG-1 is open.", "TNG-1 is open."]).await;
    app.event(&mention_event("EvAg1", "C0ENG", "U0ADA", "1765260000.1", None, "what is open?")).await;
    assert_eq!(seen.lock().unwrap().len(), 1, "on by default");
    assert!(texts(&app.mock.calls("chat.postEphemeral")).iter().any(|t| t == "TNG-1 is open."));
    // An admin switches the agent off for this Slack workspace.
    let (s, out, _) = app.api("PUT", "/api/automations/slack", &app.admin_token, Some(json!({"workspace_id": WORKSPACE, "agent": false}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    app.mock.clear();
    app.event(&mention_event("EvAg2", "C0ENG", "U0ADA", "1765260001.1", None, "what is open?")).await;
    assert_eq!(seen.lock().unwrap().len(), 1, "no agent call with the switch off");
    let said = texts(&app.mock.calls("chat.postEphemeral"));
    assert_eq!(said, vec![tangent_server::chat::actions::AGENT_OFF.to_string()]);
    assert!(app.mock.calls("chat.postMessage").is_empty(), "nothing in the channel");
    // The slash command's questions too.
    app.mock.clear();
    let form = serde_urlencoded::to_string([("team_id", WORKSPACE), ("channel_id", "C0ENG"), ("channel_name", "eng"), ("user_id", "U0ADA"), ("command", "/tangent"), ("text", "what is open?"), ("trigger_id", "1.2.3")]).unwrap();
    app.send(app.signed_with("/api/slack/commands", "application/x-www-form-urlencoded", form.into_bytes(), SECRET, app.now_secs())).await;
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_eq!(texts(&app.mock.calls("chat.postEphemeral")), vec![tangent_server::chat::actions::AGENT_OFF.to_string()]);
    // Filing with the quick verb isn't the agent: it still works.
    app.event(&mention_event("EvAg3", "C0ENG", "U0ADA", "1765260002.1", None, "file Still works")).await;
    assert_eq!(app.newest_issue()["title"], "Still works");
}

/// Defect 4 (INT-17): a project only private teams see gets no channel, and a project channel
/// never carries a private team's news (the project moved into a private team, say).
#[tokio::test]
async fn wave30_fix_project_channels_never_carry_private_team_news() {
    let app = app().await;
    let (sec, _) = tangent_server::seed::create_team(&app.store, &app.admin, "SEC", "Security", "#000").unwrap();
    app.store.mutate(&app.admin, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    settings(&app, json!({"project_channels": true})).await;
    app.dispatch().await;
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("projects", "p-sec", "create", json!({"name": "Embargoed fix", "team_ids": [sec]}))]).unwrap();
    app.dispatch().await;
    assert!(app.mock.calls("conversations.create").is_empty(), "no channel for a private team's project");
    // A public project gets one; once it moves into the private team, its updates stay out.
    app.store.mutate(&app.admin, None, &[m("projects", "p-pub", "create", json!({"name": "Open work", "team_ids": [app.team]}))]).unwrap();
    app.dispatch().await;
    let channel = app.mock.calls("conversations.create")[0].body["name"].as_str().unwrap().to_string();
    assert_eq!(channel, "open-work");
    app.store.mutate(&app.admin, None, &[m("projects", "p-pub", "update", json!({"team_ids": [sec], "name": "Embargoed rewrite"}))]).unwrap();
    app.mock.clear();
    app.dispatch().await;
    app.store.mutate(&app.admin, None, &[m("project_updates", "pu-sec", "create", json!({"project_id": "p-pub", "body": "Secret progress", "health": "on_track"}))]).unwrap();
    app.dispatch().await;
    let posts = texts(&app.mock.calls("chat.postMessage"));
    assert!(!posts.iter().any(|t| t.contains("Secret progress")), "{posts:?}");
    assert!(app.mock.calls("conversations.rename").is_empty(), "a private project's new name isn't shown either");
}

/// Defect 5 (INT-19): a channel's preview carries no names. Assign opens a form only a linked
/// person sees, with the team's people.
#[tokio::test]
async fn wave30_fix_unfurl_assignee_names_go_only_to_a_linked_person() {
    let app = app().await;
    let (bo, _) = member(&app).await;
    let mut shared = fixture("event_link_shared");
    shared["event"]["links"][0]["url"] = json!("http://tangent.test/issue/TNG-1");
    app.event(&shared).await;
    let unfurl = app.mock.calls("chat.unfurl")[0].body["unfurls"]["http://tangent.test/issue/TNG-1"].to_string();
    assert!(!unfurl.contains("Bo Builder") && !unfurl.contains(&bo), "no names in what the channel sees: {unfurl}");
    // Someone not linked: told to link, no form.
    app.mock.clear();
    app.interaction(&issue_action("U0JO", "unfurl_assign", "i1", None)).await;
    assert!(app.mock.calls("views.open").is_empty());
    assert!(texts(&app.mock.calls("chat.postEphemeral"))[0].contains("Link your Slack account"));
    // Ada (linked) gets a form with the team's people, and picking Bo assigns him.
    app.mock.clear();
    app.interaction(&issue_action("U0ADA", "unfurl_assign", "i1", None)).await;
    let form = app.mock.calls("views.open")[0].body["view"].clone();
    assert_eq!(form["callback_id"], "unfurl_assign");
    assert!(form.to_string().contains("Bo Builder"));
    let submit = json!({
        "type": "view_submission", "team": { "id": WORKSPACE }, "user": { "id": "U0ADA", "team_id": WORKSPACE },
        "view": { "id": "V0A", "callback_id": "unfurl_assign", "private_metadata": form["private_metadata"], "state": { "values": { "assignee": { "assignee": { "type": "static_select", "selected_option": { "value": bo } } } } } },
    });
    let (s, out, _) = app.interaction(&submit).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(app.issue("i1")["assignee_id"], bo.as_str());
    assert_eq!(texts(&app.mock.calls("chat.postEphemeral")), vec!["Assigned <http://tangent.test/issue/TNG-1|TNG-1 Issue 1> to Bo Builder.".to_string()]);
}

/// Defect 6 (INT-04): with agent guidance written, the quick `file` verb picks team, status and
/// project the way the guidance says (the agent's pick, checked against what the person may use).
#[tokio::test]
async fn wave30_fix_the_file_verb_follows_the_agent_guidance() {
    let app = app().await;
    let (ops, ops_states) = tangent_server::seed::create_team(&app.store, &app.admin, "OPS", "Zulu Operations", "#111").unwrap();
    let in_progress = ops_states.iter().find(|(n, _)| n == "In Progress").unwrap().1.clone();
    app.store.mutate(&app.admin, None, &[m("projects", "p-rel", "create", json!({"name": "Reliability", "team_ids": [ops]}))]).unwrap();
    settings(&app, json!({"agent_guidance": "Anything about outages goes to the OPS team, In Progress, project Reliability."})).await;
    let seen = scripted_model(&app, &["{\"team\": \"OPS\", \"status\": \"In Progress\", \"project\": \"Reliability\"}"]).await;
    app.event(&mention_event("EvF1", "C0ENG", "U0ADA", "1765261000.1", None, "file Outage in eu-west")).await;
    let issue = app.newest_issue();
    assert_eq!(issue["title"], "Outage in eu-west");
    assert_eq!((issue["team_id"].as_str(), issue["state_id"].as_str(), issue["project_id"].as_str()), (Some(ops.as_str()), Some(in_progress.as_str()), Some("p-rel")));
    let system = seen.lock().unwrap()[0].to_string();
    assert!(system.contains("Anything about outages goes to the OPS team"), "{system}");
    // A pick the person can't use is ignored: the usual team, no project.
    let _ = scripted_model(&app, &["{\"team\": \"NOPE\", \"status\": \"Shipped\", \"project\": \"Nowhere\"}"]).await;
    app.event(&mention_event("EvF2", "C0ENG", "U0ADA", "1765261001.1", None, "file Typo on the pricing page")).await;
    let issue = app.newest_issue();
    assert_eq!((issue["title"].as_str(), issue["team_id"].as_str()), (Some("Typo on the pricing page"), Some(app.team.as_str())));
    assert!(issue["project_id"].is_null());
}

/// Defect 7: a settings change that fails validation changes nothing, the unfurl switch included.
#[tokio::test]
async fn wave30_fix_slack_settings_validate_before_changing_anything() {
    let app = app().await;
    let ids: Vec<String> = (0..11).map(|n| format!("t{n}")).collect();
    for id in &ids {
        template(&app, id, None, id, json!({}));
    }
    let (s, _) = settings(&app, json!({"unfurls": false, "issue_id_links": false, "templates": ids})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (_, st, _) = app.api("GET", "/api/slack", &app.admin_token, None).await;
    assert_eq!(st["installs"][0]["unfurls"], true, "unfurls unchanged");
    assert_eq!(st["settings"]["issue_id_links"], true);
    let (s, _) = settings(&app, json!({"unfurls": "no"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

/// Defect 8: removing a view route by saving it with no events forgets its members too.
#[tokio::test]
async fn wave30_fix_a_view_route_saved_empty_leaves_no_members() {
    let app = app().await;
    let urgent = json!({"match": "all", "conditions": [{"field": "priority", "op": "in", "values": ["1"]}]});
    app.store.mutate(&app.admin, None, &[m("views", "v-u", "create", json!({"name": "Urgent", "team_id": app.team, "shared": true, "filters": urgent}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "i1", "update", json!({"priority": 1}))]).unwrap();
    let route = |events: Value| json!({"target_kind": "view", "target_id": "v-u", "channel_id": "C0ENG", "channel_name": "eng", "events": events});
    app.api("POST", "/api/slack/subscriptions", &app.admin_token, Some(route(json!(["view_entered"])))).await;
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_view_members")[0][0], json!(1));
    let (s, _, _) = app.api("POST", "/api/slack/subscriptions", &app.admin_token, Some(route(json!([])))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_subscriptions WHERE target_kind = 'view'")[0][0], json!(0));
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_view_members")[0][0], json!(0), "no orphan members");
}

mod code_qa;

#[tokio::test]
async fn code_questions_require_slack_opt_in_and_an_internal_channel() {
    let app = app().await;
    code_qa::setup(&app).await;
    for (i, (enabled, external, offered)) in [(false, false, false), (true, false, true), (true, true, false), (false, false, false)]
        .into_iter()
        .enumerate()
    {
        code_qa::policy(&app, enabled, true).await;
        app.mock
            .state
            .channels
            .lock()
            .unwrap()
            .insert("C0ENG".into(), json!({"id":"C0ENG","name":"eng","is_ext_shared":external}));
        app.event(&mention_event(
            &format!("EvCode{i}"),
            "C0ENG",
            "U0ADA",
            &format!("176526000{i}.1"),
            None,
            "how does sync work?",
        ))
        .await;
        let expected = if offered { code_qa::ANSWER } else { code_qa::REFUSAL };
        let sent = texts(&app.mock.calls("chat.postEphemeral"));
        assert_eq!(sent[i], expected, "{sent:?}");
    }
    assert_eq!(app.mock.calls("chat.postEphemeral").len(), 4);
    assert!(app.mock.calls("chat.postMessage").is_empty());
}
