//! Asks in Slack (server/src/chat/asks.rs), driven by signed Events API, interactivity and slash
//! command requests against the mock Slack Web API (tests/slack_kit). One test per feature ID.

mod slack_kit;

use axum::http::StatusCode;
use serde_json::{Value, json};
use slack_kit::*;
use tangent_server::chat::asks::PUBLIC_CHANNEL_ID;

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

struct W {
    app: App,
    /// A private team for Private Asks, and a second public team.
    ppl: String,
    ops: String,
}

impl std::ops::Deref for W {
    type Target = App;
    fn deref(&self) -> &App {
        &self.app
    }
}

impl W {
    fn one(&self, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        self.store.mutate(&self.admin, None, &[m(entity, id, kind, data)]).map(|_| ()).map_err(|e| e.message)
    }

    fn level(&self, level: &str) {
        self.one("asks_settings", "asks", "update", json!({ "level": level })).unwrap();
    }

    fn connect(&self, channel: &str, teams: Value) {
        self.one("intake_channels", channel, "update", json!({ "teams": teams })).unwrap();
    }

    fn template(&self, team: &str, name: &str, form: Value) -> String {
        let id = uid();
        let kind = if form.as_array().is_some_and(|a| !a.is_empty()) { "form" } else { "standard" };
        self.one("templates", &id, "create", json!({ "name": name, "team_id": team, "kind": kind, "form": form, "description": "" })).unwrap();
        id
    }

    /// The newest Ask: (ask row, issue row).
    fn newest_ask(&self) -> (Value, Value) {
        let id = self.query("SELECT id FROM asks ORDER BY created_at DESC, rowid DESC LIMIT 1")[0][0].as_str().unwrap().to_string();
        let ask = self.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::asks::ASKS, &id).unwrap().unwrap());
        let issue = self.issue(ask["issue_id"].as_str().unwrap());
        (ask, issue)
    }

    fn ask_count(&self) -> i64 {
        self.query("SELECT COUNT(*) FROM asks")[0][0].as_i64().unwrap()
    }

    fn state_type(&self, issue: &Value) -> String {
        let id = issue["state_id"].as_str().unwrap();
        self.query(&format!("SELECT type FROM workflow_states WHERE id = '{id}'"))[0][0].as_str().unwrap().to_string()
    }

    fn state_named(&self, team: &str, name: &str) -> String {
        self.query(&format!("SELECT id FROM workflow_states WHERE team_id = '{team}' AND name = '{name}'"))[0][0].as_str().unwrap().to_string()
    }

    /// Slack posts the mock saw (method, channel, thread, text).
    fn posts(&self) -> Vec<(String, String, String)> {
        self.mock.calls("chat.postMessage").iter().map(|c| (c.body["channel"].as_str().unwrap_or_default().to_string(), c.body["thread_ts"].as_str().unwrap_or_default().to_string(), c.body["text"].as_str().unwrap_or_default().to_string())).collect()
    }

    fn ephemerals(&self) -> Vec<String> {
        self.mock.calls("chat.postEphemeral").iter().map(|c| c.body["text"].as_str().unwrap_or_default().to_string()).collect()
    }

    fn remember_message(&self, ts: &str, msg: Value) {
        self.mock.state.messages.lock().unwrap().insert(ts.to_string(), msg);
    }

    fn private_channel(&self, id: &str, name: &str) {
        self.mock.state.channels.lock().unwrap().insert(id.into(), json!({ "id": id, "name": name, "is_private": true }));
    }

    async fn bot_joins(&self, event_id: &str, channel: &str) {
        let (s, _, _) = self.event(&json!({ "team_id": WORKSPACE, "type": "event_callback", "event_id": event_id, "event": { "type": "member_joined_channel", "user": "U0BOT", "channel": channel } })).await;
        assert_eq!(s, StatusCode::OK);
    }

    async fn react(&self, event_id: &str, user: &str, channel: &str, ts: &str) {
        let (s, _, _) = self
            .event(&json!({ "team_id": WORKSPACE, "type": "event_callback", "event_id": event_id, "event": { "type": "reaction_added", "user": user, "reaction": "ticket", "item": { "type": "message", "channel": channel, "ts": ts }, "event_ts": ts } }))
            .await;
        assert_eq!(s, StatusCode::OK);
    }

    async fn api_json(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, v, _) = self.api(method, path, &self.admin_token, body).await;
        (s, v)
    }

    async fn block_action(&self, user: &str, action: &str, ask: &str, value: Option<&str>, home: bool) {
        let mut a = json!({ "action_id": action, "block_id": format!("ask:{ask}"), "value": ask });
        if let Some(v) = value {
            a["selected_option"] = json!({ "value": v });
        }
        let mut p = json!({ "type": "block_actions", "team": { "id": WORKSPACE }, "user": { "id": user, "team_id": WORKSPACE }, "trigger_id": "trig", "actions": [a] });
        if home {
            p["view"] = json!({ "type": "home" });
        } else {
            p["channel"] = json!({ "id": "C0SUPPORT", "name": "support" });
        }
        let (s, _, _) = self.interaction(&p).await;
        assert_eq!(s, StatusCode::OK);
    }
}

/// Slack installed in Acme, Asks on (advanced level), TNG connected to "All public Slack
/// channels", the private team PPL (Ada is in it) and the public team OPS.
async fn world() -> W {
    let app = app().await;
    let (ppl, _) = tangent_server::seed::create_team(&app.store, &app.admin, "PPL", "People", "#111").unwrap();
    let (ops, _) = tangent_server::seed::create_team(&app.store, &app.admin, "OPS", "Ops", "#222").unwrap();
    app.store.mutate(&app.admin, None, &[m("teams", &ppl, "update", json!({ "private": true }))]).unwrap();
    let w = W { app, ppl, ops };
    w.one("asks_settings", "asks", "update", json!({ "enabled": true, "level": "advanced" })).unwrap();
    w.connect(PUBLIC_CHANNEL_ID, json!([{ "team_id": w.team }]));
    w.mock.clear();
    w
}

fn ticket_message(event_id: &str, channel: &str, user: &str, ts: &str, text: &str) -> Value {
    message_event(event_id, channel, user, ts, None, text)
}

#[tokio::test]
async fn ask_07_teams_connect_to_all_public_channels_and_private_asks() {
    let w = world().await;
    // The reserved channels: "All public Slack channels" and Private Asks.
    let (s, cfg) = w.api_json("GET", "/api/slack/asks-config", None).await;
    assert_eq!(s, StatusCode::OK, "{cfg}");
    assert_eq!(cfg["public_channel_id"], PUBLIC_CHANNEL_ID);
    assert_eq!(w.query("SELECT name, kind FROM intake_channels WHERE id = 'slack-public'")[0], vec![json!("All public Slack channels"), json!("slack")]);
    // It can't be deleted.
    assert!(w.one("intake_channels", PUBLIC_CHANNEL_ID, "delete", json!({})).unwrap_err().contains("cannot be deleted"));

    // Invited to a public channel, the bot introduces itself.
    w.bot_joins("Ev7JOIN", "C0SUPPORT").await;
    assert!(w.posts().iter().any(|(ch, _, t)| ch == "C0SUPPORT" && t.contains("React to a message with :ticket:")), "{:?}", w.posts());

    // A 🎫 on Jo's message in a public channel files an Ask into TNG's triage.
    w.remember_message("1765300000.000100", json!({ "ts": "1765300000.000100", "user": "U0JO", "text": "The VPN drops every hour" }));
    w.react("Ev7R1", "U0ADA", "C0SUPPORT", "1765300000.000100").await;
    let (ask, issue) = w.newest_ask();
    assert_eq!((ask["channel_id"].as_str(), ask["requester_name"].as_str(), ask["requester_external_id"].as_str()), (Some(PUBLIC_CHANNEL_ID), Some("Jo Requester"), Some("U0JO")));
    assert_eq!(issue["team_id"], json!(w.team));
    assert_eq!(issue["title"], "The VPN drops every hour");
    assert_eq!(w.state_type(&issue), "triage");
    // A synced thread on the message, and the status message in it, with quick actions.
    assert_eq!(w.query("SELECT channel, thread_ts, synced FROM chat_threads")[0], vec![json!("C0SUPPORT"), json!("1765300000.000100"), json!(1)]);
    let post = w.mock.calls("chat.postMessage").into_iter().find(|c| c.body["blocks"].is_array()).expect("a status message");
    assert_eq!(post.body["thread_ts"], "1765300000.000100");
    let text = post.body["text"].as_str().unwrap();
    assert!(text.contains("Thanks <@U0JO>") && text.contains("Status: Triage") && text.contains("Assignee: Unassigned"), "{text}");

    // Private Asks: a DM files into a private team only.
    let dm = |id: &str, ts: &str, text: &str| {
        let mut e = message_event(id, "D0JO", "U0JO", ts, None, text);
        e["event"]["channel_type"] = json!("im");
        e
    };
    w.mock.clear();
    w.event(&dm("Ev7DM1", "1765300100.000100", "Can I take Friday off?")).await;
    assert!(w.posts().iter().any(|(_, _, t)| t.contains("Private Asks aren't set up yet")), "{:?}", w.posts());
    assert!(w.one("intake_channels", "private-asks", "update", json!({ "teams": [{ "team_id": w.team }] })).unwrap_err().contains("private teams only"));
    w.connect("private-asks", json!([{ "team_id": w.ppl }]));
    w.event(&dm("Ev7DM2", "1765300200.000100", "Can I take Friday off?")).await;
    let (ask, issue) = w.newest_ask();
    assert_eq!((ask["private"].as_bool(), ask["channel_id"].as_str()), (Some(true), Some("private-asks")));
    assert_eq!(issue["team_id"], json!(w.ppl));
    assert!(w.posts().iter().any(|(ch, th, t)| ch == "D0JO" && th == "1765300200.000100" && t.contains("Status: Triage")), "{:?}", w.posts());
    // Asks off: nothing is filed.
    w.one("asks_settings", "asks", "update", json!({ "enabled": false })).unwrap();
    let before = w.ask_count();
    w.react("Ev7R2", "U0ADA", "C0SUPPORT", "1765300000.000100").await;
    w.event(&dm("Ev7DM3", "1765300300.000100", "Another")).await;
    assert_eq!(w.ask_count(), before);
}

#[tokio::test]
async fn ask_09_a_channel_configuration_overrides_and_reaches_private_channels() {
    let w = world().await;
    w.private_channel("C0PRIV", "hr-private");
    w.bot_joins("Ev9J1", "C0PRIV").await;
    w.bot_joins("Ev9J2", "C0ENG").await;
    // Basic level: no configuration for a single channel.
    w.level("basic");
    let (s, out) = w.api_json("POST", "/api/slack/asks-channels", Some(json!({ "channel_id": "C0PRIV" }))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{out}");
    w.level("advanced");
    // A member can't configure channels (manage_asks is admins only).
    let bo = w.store.create_user("Bo Builder", Some("bo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&w.store, &bo, "member").unwrap();
    let bo_token = w.store.create_token(&bo, "t").unwrap();
    assert_eq!(w.api("POST", "/api/slack/asks-channels", &bo_token, Some(json!({ "channel_id": "C0PRIV" }))).await.0, StatusCode::FORBIDDEN);
    // A channel the bot isn't in is refused.
    let (s, _) = w.api_json("POST", "/api/slack/asks-channels", Some(json!({ "channel_id": "C0NOPE" }))).await;
    assert_eq!(s, StatusCode::CONFLICT);

    // Without its own configuration, a private channel files nothing (only public channels
    // share "All public Slack channels").
    w.remember_message("1765310000.000100", json!({ "ts": "1765310000.000100", "user": "U0JO", "text": "Payroll question" }));
    w.react("Ev9R1", "U0JO", "C0PRIV", "1765310000.000100").await;
    assert_eq!(w.ask_count(), 0);

    let (s, out) = w.api_json("POST", "/api/slack/asks-channels", Some(json!({ "workspace_id": WORKSPACE, "channel_id": "C0PRIV" }))).await;
    assert_eq!(s, StatusCode::CREATED, "{out}");
    let priv_id = out["id"].as_str().unwrap().to_string();
    assert_eq!(w.query(&format!("SELECT name, kind, external_ref FROM intake_channels WHERE id = '{priv_id}'"))[0], vec![json!("#hr-private"), json!("slack"), json!("C0PRIV")]);
    w.connect(&priv_id, json!([{ "team_id": w.ops }]));
    w.react("Ev9R2", "U0JO", "C0PRIV", "1765310000.000100").await;
    let (ask, issue) = w.newest_ask();
    assert_eq!((ask["channel_id"].as_str(), issue["team_id"].as_str()), (Some(priv_id.as_str()), Some(w.ops.as_str())));

    // A public channel's own configuration overrides "All public Slack channels".
    let (_, out) = w.api_json("POST", "/api/slack/asks-channels", Some(json!({ "channel_id": "C0ENG" }))).await;
    let eng = out["id"].as_str().unwrap().to_string();
    w.connect(&eng, json!([{ "team_id": w.ops }]));
    w.remember_message("1765310100.000100", json!({ "ts": "1765310100.000100", "user": "U0JO", "text": "Build is red" }));
    w.react("Ev9R3", "U0JO", "C0ENG", "1765310100.000100").await;
    let (ask, issue) = w.newest_ask();
    assert_eq!((ask["channel_id"].as_str(), issue["team_id"].as_str()), (Some(eng.as_str()), Some(w.ops.as_str())));
    // Others still go through "All public Slack channels".
    w.remember_message("1765310200.000100", json!({ "ts": "1765310200.000100", "user": "U0JO", "text": "Badge broken" }));
    w.react("Ev9R4", "U0JO", "C0SUPPORT", "1765310200.000100").await;
    assert_eq!(w.newest_ask().1["team_id"], json!(w.team));
    // The settings list the channels with their configuration; configuring one is audited.
    let (_, cfg) = w.api_json("GET", "/api/slack/asks-config", None).await;
    let priv_row = cfg["channels"].as_array().unwrap().iter().find(|c| c["channel_id"] == "C0PRIV").unwrap().clone();
    assert_eq!((priv_row["is_private"].as_bool(), priv_row["intake_channel_id"].as_str()), (Some(true), Some(priv_id.as_str())));
    assert_eq!(w.query("SELECT COUNT(*) FROM audit_events WHERE type = 'asks.slack_channel_configured'")[0][0], json!(2));
}

#[tokio::test]
async fn ask_13_template_matching_picks_the_best_template_from_the_message() {
    let w = world().await;
    let hardware = w.template(&w.team, "Hardware request", json!([{ "id": "device", "label": "Device", "type": "dropdown", "options": ["Laptop", "Monitor", "Phone"] }]));
    let access = w.template(&w.team, "Access request", json!([{ "id": "system", "label": "Which system", "type": "text" }]));
    w.connect(PUBLIC_CHANNEL_ID, json!([{ "team_id": w.team, "template_ids": [hardware, access] }]));
    // 🎫 without a default template: the best match files the Ask.
    w.remember_message("1765313000.000100", json!({ "ts": "1765313000.000100", "user": "U0JO", "text": "I need access to the billing system" }));
    w.react("Ev13R1", "U0JO", "C0SUPPORT", "1765313000.000100").await;
    assert_eq!(w.newest_ask().0["template_id"], json!(access));
    w.remember_message("1765313100.000100", json!({ "ts": "1765313100.000100", "user": "U0JO", "text": "My laptop monitor flickers" }));
    w.react("Ev13R2", "U0JO", "C0SUPPORT", "1765313100.000100").await;
    assert_eq!(w.newest_ask().0["template_id"], json!(hardware));
    // Nothing matches: template-free (the channel allows it).
    w.remember_message("1765313200.000100", json!({ "ts": "1765313200.000100", "user": "U0JO", "text": "Lunch order for Friday" }));
    w.react("Ev13R3", "U0JO", "C0SUPPORT", "1765313200.000100").await;
    assert!(w.newest_ask().0["template_id"].is_null());
    // The Create Ask form starts on the matching template.
    let mut action = fixture("message_action");
    action["callback_id"] = json!("create_ask");
    action["message"]["text"] = json!("Please grant me access to the analytics system");
    action["message"]["ts"] = json!("1765313300.000100");
    w.interaction(&action).await;
    let view = &w.mock.calls("views.open")[0].body["view"];
    let block = view["blocks"].as_array().unwrap().iter().find(|b| b["block_id"] == "template").unwrap();
    assert_eq!(block["element"]["initial_option"]["value"], json!(access), "{block}");
}

#[tokio::test]
async fn ask_14_ticket_emoji_prefix_switch_and_auto_join() {
    let w = world().await;
    // A 🎫 reaction (on by default) files the message; a retry or second 🎫 files nothing new.
    w.remember_message("1765314000.000100", json!({ "ts": "1765314000.000100", "user": "U0JO", "text": "Printer on 3 is out of toner" }));
    w.react("Ev14R1", "U0BO", "C0SUPPORT", "1765314000.000100").await;
    w.react("Ev14R2", "U0ADA", "C0SUPPORT", "1765314000.000100").await;
    assert_eq!(w.ask_count(), 1);
    assert_eq!(w.newest_ask().0["requester_name"], "Jo Requester", "the message's author is the requester, not the reactor");
    // A message that starts with 🎫, even a bot's post.
    let mut bot = ticket_message("Ev14B1", "C0SUPPORT", "", "1765314100.000100", ":ticket: Disk on build-7 is 95% full");
    bot["event"]["bot_id"] = json!("B0MONITOR");
    bot["event"]["subtype"] = json!("bot_message");
    bot["event"]["username"] = json!("Disk Monitor");
    bot["event"].as_object_mut().unwrap().remove("user");
    w.event(&bot).await;
    let (ask, issue) = w.newest_ask();
    assert_eq!((issue["title"].as_str(), ask["requester_name"].as_str()), (Some("Disk on build-7 is 95% full"), Some("Disk Monitor")));
    assert!(ask["requester_user_id"].is_null());
    w.event(&ticket_message("Ev14P1", "C0SUPPORT", "U0JO", "1765314150.000100", "🎫 Wifi in room B is slow")).await;
    assert_eq!(w.newest_ask().1["title"], "Wifi in room B is slow");
    // The default template is used for 🎫 Asks.
    let tpl = w.template(&w.team, "IT ticket", json!([]));
    w.connect(PUBLIC_CHANNEL_ID, json!([{ "team_id": w.team, "template_ids": [tpl] }]));
    w.one("intake_channels", PUBLIC_CHANNEL_ID, "update", json!({ "default_template_id": tpl })).unwrap();
    w.event(&ticket_message("Ev14P2", "C0SUPPORT", "U0JO", "1765314160.000100", ":ticket: Mouse broken")).await;
    assert_eq!(w.newest_ask().0["template_id"], json!(tpl));
    // Turned off for the channel: no Ask from 🎫.
    let (s, _) = w.api_json("PATCH", &format!("/api/slack/asks-channels/{PUBLIC_CHANNEL_ID}"), Some(json!({ "emoji": false }))).await;
    assert_eq!(s, StatusCode::OK);
    let n = w.ask_count();
    w.remember_message("1765314200.000100", json!({ "ts": "1765314200.000100", "user": "U0JO", "text": "Another" }));
    w.react("Ev14R3", "U0JO", "C0SUPPORT", "1765314200.000100").await;
    w.event(&ticket_message("Ev14B2", "C0SUPPORT", "U0JO", "1765314300.000100", ":ticket: Another")).await;
    assert_eq!(w.ask_count(), n);
    // Auto-join: off by default; on, the bot joins new and unarchived public channels — while
    // "All public Slack channels" files on 🎫.
    let created = |id: &str, ch: &str| json!({ "team_id": WORKSPACE, "type": "event_callback", "event_id": id, "event": { "type": "channel_created", "channel": { "id": ch, "name": "new-team" } } });
    w.event(&created("Ev14C1", "C0NEW1")).await;
    assert!(w.mock.calls("conversations.join").is_empty());
    w.api_json("PATCH", "/api/slack/asks-config", Some(json!({ "auto_join": true }))).await;
    w.event(&created("Ev14C2", "C0NEW2")).await;
    assert!(w.mock.calls("conversations.join").is_empty(), "🎫 is off for All public Slack channels");
    w.api_json("PATCH", &format!("/api/slack/asks-channels/{PUBLIC_CHANNEL_ID}"), Some(json!({ "emoji": true }))).await;
    w.event(&created("Ev14C3", "C0NEW3")).await;
    w.event(&json!({ "team_id": WORKSPACE, "type": "event_callback", "event_id": "Ev14U1", "event": { "type": "channel_unarchive", "channel": "C0OLD" } })).await;
    let joined: Vec<String> = w.mock.calls("conversations.join").iter().map(|c| c.body["channel"].as_str().unwrap().to_string()).collect();
    assert_eq!(joined, vec!["C0NEW3", "C0OLD"]);
}

#[tokio::test]
async fn ask_15_every_message_becomes_an_ask_with_a_megaphone_opt_out() {
    let w = world().await;
    w.bot_joins("Ev15J1", "C0HELP").await;
    let (_, out) = w.api_json("POST", "/api/slack/asks-channels", Some(json!({ "channel_id": "C0HELP" }))).await;
    let help = out["id"].as_str().unwrap().to_string();
    w.connect(&help, json!([{ "team_id": w.team }]));
    // Advanced and the workspace switch first.
    assert!(w.one("intake_channels", &help, "update", json!({ "auto_create": true })).unwrap_err().contains("advanced"));
    w.one("asks_settings", "asks", "update", json!({ "slack_advanced": true })).unwrap();
    // Not on "All public Slack channels": every message needs a channel of its own.
    assert!(w.one("intake_channels", PUBLIC_CHANNEL_ID, "update", json!({ "auto_create": true })).unwrap_err().contains("single Slack channel"));
    w.one("intake_channels", &help, "update", json!({ "auto_create": true })).unwrap();
    w.event(&message_event("Ev15M1", "C0HELP", "U0JO", "1765315000.000100", None, "Can't log in to the wiki")).await;
    assert_eq!(w.ask_count(), 1);
    assert_eq!(w.newest_ask().1["title"], "Can't log in to the wiki");
    // 📢 / 📣 opt a post out; thread replies and other channels file nothing.
    w.event(&message_event("Ev15M2", "C0HELP", "U0JO", "1765315100.000100", None, ":mega: Office closed on Monday")).await;
    w.event(&message_event("Ev15M3", "C0HELP", "U0JO", "1765315200.000100", None, "📣 Fire drill at 3")).await;
    w.event(&message_event("Ev15M4", "C0HELP", "U0JO", "1765315300.000100", Some("1765315000.000100"), "Still broken")).await;
    w.event(&message_event("Ev15M5", "C0SUPPORT", "U0JO", "1765315400.000100", None, "Just chatting")).await;
    assert_eq!(w.ask_count(), 1);
    // The thread reply went to the Ask as a comment instead.
    assert_eq!(w.query("SELECT COUNT(*) FROM comments WHERE body = 'Still broken'")[0][0], json!(1));
    // Never in private channels.
    w.private_channel("C0PRIV", "hr-private");
    w.bot_joins("Ev15J2", "C0PRIV").await;
    let (_, out) = w.api_json("POST", "/api/slack/asks-channels", Some(json!({ "channel_id": "C0PRIV" }))).await;
    let priv_id = out["id"].as_str().unwrap().to_string();
    w.connect(&priv_id, json!([{ "team_id": w.team }]));
    // Switching it on is refused (wave 23 fix); a channel switched on before it went private
    // still files nothing.
    assert!(w.one("intake_channels", &priv_id, "update", json!({ "auto_create": true })).unwrap_err().contains("public Slack channels only"));
    w.store.with_conn(|c| c.execute("UPDATE intake_channels SET auto_create = 1 WHERE id = ?1", [&priv_id])).unwrap();
    let mut e = message_event("Ev15M6", "C0PRIV", "U0JO", "1765315500.000100", None, "Private message");
    e["event"]["channel_type"] = json!("group");
    w.event(&e).await;
    assert_eq!(w.ask_count(), 1);
    // The workspace switch off pauses it.
    w.one("asks_settings", "asks", "update", json!({ "slack_advanced": false })).unwrap();
    w.event(&message_event("Ev15M7", "C0HELP", "U0JO", "1765315600.000100", None, "Paused?")).await;
    assert_eq!(w.ask_count(), 1);
}

#[tokio::test]
async fn ask_16_message_menu_slash_command_and_dm() {
    let w = world().await;
    // More actions › Create Ask on a message: the form, then the Ask in that message's thread.
    let mut action = fixture("message_action");
    action["callback_id"] = json!("create_ask");
    w.interaction(&action).await;
    let open = w.mock.calls("views.open");
    let view = &open[0].body["view"];
    assert_eq!((view["callback_id"].as_str(), view["title"]["text"].as_str()), (Some("create_ask"), Some("Create Ask")));
    let ids: Vec<&str> = view["blocks"].as_array().unwrap().iter().filter_map(|b| b["block_id"].as_str()).collect();
    assert_eq!(ids, vec!["template", "title", "details"]);
    let meta = view["private_metadata"].as_str().unwrap().to_string();
    let submit = |meta: &str, title: &str, user: &str| {
        json!({ "type": "view_submission", "team": { "id": WORKSPACE }, "user": { "id": user, "team_id": WORKSPACE }, "view": { "callback_id": "create_ask", "private_metadata": meta, "state": { "values": {
            "template": { "template": { "type": "static_select", "selected_option": { "value": "none" } } },
            "title": { "title": { "type": "plain_text_input", "value": title } },
            "details": { "details": { "type": "plain_text_input", "value": "Steps: add a gift card, press Pay." } } } } } })
    };
    // An empty title is a field error.
    let (_, out, _) = w.interaction(&submit(&meta, " ", "U0ADA")).await;
    assert_eq!(out["response_action"], "errors");
    w.interaction(&submit(&meta, "Checkout fails with gift cards", "U0ADA")).await;
    let (ask, issue) = w.newest_ask();
    assert_eq!(issue["title"], "Checkout fails with gift cards");
    assert_eq!(ask["requester_external_id"], "U0ADA");
    assert_eq!(ask["requester_user_id"], json!(w.admin), "Slack vouches for a member's email");
    let ident = w.identifier(&issue);
    assert!(w.posts().iter().any(|(ch, th, t)| ch == "C0SUPPORT" && th == "1765229000.000200" && t.contains(&ident)), "{:?}", w.posts());

    // `/ask` in a channel: the form, then a message in the channel whose thread is the Ask's.
    w.mock.clear();
    let form = serde_urlencoded::to_string([("command", "/ask"), ("text", "Projector in room 4"), ("team_id", WORKSPACE), ("channel_id", "C0SUPPORT"), ("channel_name", "support"), ("user_id", "U0JO"), ("trigger_id", "trig-1")]).unwrap();
    let req = w.signed_with("/api/slack/commands", "application/x-www-form-urlencoded", form.into_bytes(), SECRET, w.now_secs());
    assert_eq!(w.send(req).await.0, StatusCode::OK);
    let view = &w.mock.calls("views.open")[0].body["view"];
    let title = view["blocks"].as_array().unwrap().iter().find(|b| b["block_id"] == "title").unwrap();
    assert_eq!(title["element"]["initial_value"], "Projector in room 4");
    let meta = view["private_metadata"].as_str().unwrap().to_string();
    w.interaction(&submit(&meta, "Projector in room 4 is dead", "U0JO")).await;
    let posts = w.posts();
    let lead = posts.iter().find(|(_, th, t)| th.is_empty() && t.contains("asked:")).expect("the channel message").clone();
    assert!(lead.2.contains("<@U0JO> asked: *Projector in room 4 is dead*"), "{lead:?}");
    let (_, issue) = w.newest_ask();
    assert_eq!(issue["title"], "Projector in room 4 is dead");
    let thread = w.query("SELECT thread_ts FROM slack_ask_threads ORDER BY created_at DESC LIMIT 1")[0][0].as_str().unwrap().to_string();
    assert!(posts.iter().any(|(_, th, t)| th == &thread && t.contains(&w.identifier(&issue))), "the bot replies in the thread with the link: {posts:?}");

    // A DM to the bot: a Private Ask, answered in its thread.
    w.connect("private-asks", json!([{ "team_id": w.ppl }]));
    let mut dm = message_event("Ev16DM", "D0JO", "U0JO", "1765316000.000100", None, "My payslip is wrong");
    dm["event"]["channel_type"] = json!("im");
    w.event(&dm).await;
    let (ask, issue) = w.newest_ask();
    assert_eq!((ask["private"].as_bool(), issue["team_id"].as_str()), (Some(true), Some(w.ppl.as_str())));
    assert!(w.posts().iter().any(|(ch, th, t)| ch == "D0JO" && th == "1765316000.000100" && t.contains(&w.identifier(&issue))));
    // A channel that isn't set up says so.
    w.mock.clear();
    w.connect(PUBLIC_CHANNEL_ID, json!([]));
    w.interaction(&action).await;
    assert!(w.ephemerals().iter().any(|t| t.contains("isn't set up for Asks")), "{:?}", w.ephemerals());
}

#[tokio::test]
async fn ask_06_the_bot_collects_missing_required_fields() {
    let w = world().await;
    let hardware = w.template(
        &w.team,
        "Hardware request",
        json!([
            { "id": "intro", "label": "Tell us about the device", "type": "instructions" },
            { "id": "device", "label": "Device", "type": "dropdown", "options": ["Laptop", "Monitor", "Phone"], "required": true },
            { "id": "tag", "label": "Asset tag", "type": "text", "required": true },
            { "id": "need", "label": "Needed by", "type": "date" }
        ]),
    );
    let access = w.template(&w.team, "Access request", json!([{ "id": "system", "label": "Which system", "type": "text", "required": true }]));
    w.connect(PUBLIC_CHANNEL_ID, json!([{ "team_id": w.team, "template_ids": [access, hardware] }]));
    // The default template is not what the bot uses: it reads the conversation.
    w.one("intake_channels", PUBLIC_CHANNEL_ID, "update", json!({ "default_template_id": access })).unwrap();
    w.event(&mention_event("Ev6M1", "C0SUPPORT", "U0JO", "1765306000.000100", None, "my laptop screen cracked")).await;
    assert_eq!(w.ask_count(), 0);
    let q = w.posts();
    assert!(q.last().unwrap().1 == "1765306000.000100" && q.last().unwrap().2.contains("*Hardware request*") && q.last().unwrap().2.contains("*Device*") && q.last().unwrap().2.contains("Laptop, Monitor, Phone"), "{q:?}");
    let reply = |id: &str, ts: &str, user: &str, text: &str| message_event(id, "C0SUPPORT", user, ts, Some("1765306000.000100"), text);
    // Someone else's reply isn't an answer.
    w.event(&reply("Ev6A0", "1765306050.000100", "U0BO", "Phone")).await;
    // A wrong answer is asked again.
    w.event(&reply("Ev6A1", "1765306100.000100", "U0JO", "tablet")).await;
    assert!(w.posts().last().unwrap().2.starts_with("Pick one of: Laptop, Monitor, Phone."), "{:?}", w.posts().last());
    w.event(&reply("Ev6A2", "1765306200.000100", "U0JO", "laptop")).await;
    assert!(w.posts().last().unwrap().2.contains("*Asset tag*"));
    w.event(&reply("Ev6A3", "1765306300.000100", "U0JO", "A-1234")).await;
    let (ask, issue) = w.newest_ask();
    assert_eq!(ask["template_id"], json!(hardware));
    let d = issue["description"].as_str().unwrap();
    assert!(d.contains("my laptop screen cracked") && d.contains("**Device**\nLaptop") && d.contains("**Asset tag**\nA-1234"), "{d}");
    assert_eq!(w.query("SELECT COUNT(*) FROM slack_ask_drafts")[0][0], json!(0));
    // Later replies in the thread are comments on the Ask.
    w.event(&reply("Ev6A4", "1765306400.000100", "U0JO", "It's the 14 inch one")).await;
    assert_eq!(w.query(&format!("SELECT COUNT(*) FROM comments WHERE issue_id = '{}'", issue["id"].as_str().unwrap()))[0][0], json!(1));
    // Everything answered up front files at once; `cancel` stops the flow.
    w.event(&mention_event("Ev6M2", "C0ENG", "U0JO", "1765306500.000100", None, "ask access to the payroll system")).await;
    assert!(w.posts().last().unwrap().2.contains("*Which system*"));
    w.event(&message_event("Ev6C1", "C0ENG", "U0JO", "1765306600.000100", Some("1765306500.000100"), "cancel")).await;
    assert!(w.posts().last().unwrap().2.contains("no Ask was created"));
    assert_eq!(w.ask_count(), 1);
    // A mention in a thread takes the thread's first message as context.
    w.remember_message("1765306700.000100", json!({ "ts": "1765306700.000100", "user": "U0JO", "text": "Our printer jams constantly" }));
    w.event(&mention_event("Ev6M3", "C0ENG", "U0BO", "1765306800.000100", Some("1765306700.000100"), "can you log this?")).await;
    let (_, issue) = w.newest_ask();
    assert!(issue["description"].as_str().unwrap().starts_with("Our printer jams constantly"), "{issue}");
    // Turning the agent off leaves plain mentions to the issue bot (`ask …` still works).
    w.api_json("PATCH", "/api/slack/asks-config", Some(json!({ "agent": false }))).await;
    let n = w.ask_count();
    w.event(&mention_event("Ev6M4", "C0ENG", "U0JO", "1765306900.000100", None, "where are the docs?")).await;
    assert_eq!(w.ask_count(), n);
}

#[tokio::test]
async fn ask_17_replies_and_files_flow_both_ways() {
    let w = world().await;
    let dir = std::env::temp_dir().join(format!("tangent-slack-asks-{}", uid()));
    std::fs::create_dir_all(&dir).unwrap();
    w.store.set_files_dir(Some(dir));
    w.event(&ticket_message("Ev17T", "C0SUPPORT", "U0JO", "1765317000.000100", ":ticket: Screen flickers")).await;
    let (_, issue) = w.newest_ask();
    let issue_id = issue["id"].as_str().unwrap().to_string();
    // A text reply becomes a comment as Jo.
    w.event(&message_event("Ev17R1", "C0SUPPORT", "U0JO", "1765317100.000100", Some("1765317000.000100"), "It started after the update")).await;
    // A reply with a file: the file comes into Tangent with the comment.
    let mut file = message_event("Ev17R2", "C0SUPPORT", "U0JO", "1765317200.000100", Some("1765317000.000100"), "Here's a photo");
    file["event"]["subtype"] = json!("file_share");
    file["event"]["files"] = json!([{ "id": "F0PHOTO", "name": "screen.png", "mimetype": "image/png", "url_private_download": format!("{}/files/screen.png", w.mock.url), "permalink": "https://acme.slack.com/files/U0JO/F0PHOTO/screen.png" }]);
    w.event(&file).await;
    let comments = w.query(&format!("SELECT body, json_extract(created_as, '$.name') FROM comments WHERE issue_id = '{issue_id}' ORDER BY created_at, rowid"));
    assert_eq!(comments[0], vec![json!("It started after the update"), json!("Jo Requester")]);
    let body = comments[1][0].as_str().unwrap();
    assert!(body.starts_with("Here's a photo\n\n![screen.png](/api/files/"), "{body}");
    assert_eq!(comments[1][1], json!("Jo Requester"));
    assert_eq!(w.query("SELECT filename, content_type FROM files")[0], vec![json!("screen.png"), json!("image/png")]);
    // A Tangent comment goes to the thread under the author's name, with its files uploaded.
    let file_id = w.query("SELECT id FROM files")[0][0].as_str().unwrap().to_string();
    w.mock.clear();
    w.store.mutate(&w.admin, None, &[m("comments", &uid(), "create", json!({ "issue_id": issue_id, "body": format!("Try this driver: [driver.png](/api/files/{file_id})") }))]).unwrap();
    w.dispatch().await;
    let posted = w.mock.calls("chat.postMessage");
    assert!(posted.iter().any(|c| c.body["thread_ts"] == "1765317000.000100" && c.body["username"] == "Ada Admin" && c.body["text"].as_str().unwrap().contains("Try this driver")), "{posted:?}");
    assert_eq!(w.mock.calls("files.getUploadURLExternal")[0].body["filename"], "screen.png");
    assert_eq!(w.mock.calls("file.upload").len(), 1);
    let done = &w.mock.calls("files.completeUploadExternal")[0].body;
    assert_eq!((done["channel_id"].as_str(), done["thread_ts"].as_str()), (Some("C0SUPPORT"), Some("1765317000.000100")));
    // Comments that came from the thread are not sent back.
    assert!(!posted.iter().any(|c| c.body["text"].as_str().unwrap_or_default().contains("after the update")));
}

/// Wave 23 fix: a Tangent comment carries a file into the Ask's thread only when its author may
/// fetch that file, and never a private team's file into a channel shared with another
/// organization.
#[tokio::test]
async fn ask_17_files_reach_slack_only_when_the_author_may_fetch_them() {
    let w = world().await;
    let dir = std::env::temp_dir().join(format!("tangent-slack-asks-{}", uid()));
    std::fs::create_dir_all(&dir).unwrap();
    w.store.set_files_dir(Some(dir));
    let mo = w.store.create_user("Mo Member", Some("mo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&w.store, &mo, "member").unwrap();
    w.one("team_members", &uid(), "create", json!({ "team_id": w.team, "user_id": mo })).unwrap();
    w.event(&ticket_message("Ev17F", "C0SUPPORT", "U0JO", "1765317500.000100", ":ticket: Printer jams")).await;
    let (_, issue) = w.newest_ask();
    let issue_id = issue["id"].as_str().unwrap().to_string();
    // A file Ada uploaded for a private PPL issue: Mo isn't in PPL, so he can't fetch it.
    let secret = tangent_server::files::save(&w.store, b"salary bands", "text/plain", "salaries.txt", Some(&w.admin)).unwrap()["id"].as_str().unwrap().to_string();
    w.one("issues", &uid(), "create", json!({ "team_id": w.ppl, "title": "Bands", "description": format!("[salaries.txt](/api/files/{secret})") })).unwrap();
    assert!(!tangent_server::compat::uploads::may_fetch(&w.store, &mo, &secret));
    w.dispatch().await;
    w.mock.clear();
    w.store.mutate(&mo, None, &[m("comments", &uid(), "create", json!({ "issue_id": issue_id, "body": format!("See [this](/api/files/{secret})") }))]).unwrap();
    w.dispatch().await;
    assert_eq!(w.mock.calls("files.getUploadURLExternal").len(), 0, "Mo can't fetch it, so it isn't uploaded");
    // His own file goes.
    let own = tangent_server::files::save(&w.store, b"jam photo", "text/plain", "jam.txt", Some(&mo)).unwrap()["id"].as_str().unwrap().to_string();
    w.store.mutate(&mo, None, &[m("comments", &uid(), "create", json!({ "issue_id": issue_id, "body": format!("Photo: [jam.txt](/api/files/{own})") }))]).unwrap();
    w.dispatch().await;
    assert_eq!(w.mock.calls("files.getUploadURLExternal").len(), 1);
    assert_eq!(w.mock.calls("files.getUploadURLExternal")[0].body["filename"], "jam.txt");
    // The Ask moves to the private PPL team while #support is shared with another organization:
    // even Ada's own file stays in Tangent.
    w.one("issues", &issue_id, "update", json!({ "team_id": w.ppl })).unwrap();
    w.store.with_conn(|c| c.execute("INSERT INTO slack_ask_channels (workspace_id, channel_id, name, is_shared, updated_at) VALUES (?1, 'C0SUPPORT', 'support', 1, '') ON CONFLICT(workspace_id, channel_id) DO UPDATE SET is_shared = 1", [WORKSPACE])).unwrap();
    w.dispatch().await;
    w.mock.clear();
    let mine = tangent_server::files::save(&w.store, b"floor plan", "text/plain", "plan.txt", Some(&w.admin)).unwrap()["id"].as_str().unwrap().to_string();
    w.one("comments", &uid(), "create", json!({ "issue_id": issue_id, "body": format!("Plan: [plan.txt](/api/files/{mine})") })).unwrap();
    w.dispatch().await;
    assert_eq!(w.mock.calls("files.getUploadURLExternal").len(), 0, "a private team's file never goes to a shared channel");
}

#[tokio::test]
async fn ask_18_requesters_see_status_and_get_the_pings_their_channel_picked() {
    let w = world().await;
    w.event(&ticket_message("Ev18T", "C0SUPPORT", "U0JO", "1765318000.000100", ":ticket: Keyboard missing keys")).await;
    let (_, issue) = w.newest_ask();
    let id = issue["id"].as_str().unwrap().to_string();
    let status_ts = w.query("SELECT status_ts FROM slack_ask_threads")[0][0].as_str().unwrap().to_string();
    w.dispatch().await;
    w.mock.clear();
    // Accepting out of triage and assigning: the status message updates, Jo is pinged.
    let todo = w.state_named(&w.team, "Todo");
    w.store.mutate(&w.admin, None, &[m("issues", &id, "update", json!({ "state_id": todo, "assignee_id": w.admin }))]).unwrap();
    w.dispatch().await;
    let update = &w.mock.calls("chat.update")[0].body;
    assert_eq!(update["ts"], json!(status_ts));
    assert!(update["text"].as_str().unwrap().contains("Status: Todo · Assignee: Ada Admin"), "{update}");
    let pings: Vec<String> = w.posts().into_iter().filter(|(_, th, _)| th == "1765318000.000100").map(|p| p.2).collect();
    assert_eq!(pings.len(), 1, "{pings:?}");
    assert!(pings[0].starts_with("<@U0JO> The team picked up") && pings[0].contains("Todo"), "{pings:?}");
    // The channel picks only "completed": In Progress updates the status message, no ping.
    let (s, _) = w.api_json("PATCH", &format!("/api/slack/asks-channels/{PUBLIC_CHANNEL_ID}"), Some(json!({ "pings": ["completed"] }))).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = w.api_json("PATCH", &format!("/api/slack/asks-channels/{PUBLIC_CHANNEL_ID}"), Some(json!({ "pings": ["sometimes"] }))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    w.mock.clear();
    let started = w.state_named(&w.team, "In Progress");
    w.store.mutate(&w.admin, None, &[m("issues", &id, "update", json!({ "state_id": started }))]).unwrap();
    w.dispatch().await;
    assert_eq!(w.mock.calls("chat.update").len(), 1);
    assert!(w.posts().is_empty(), "{:?}", w.posts());
    // A title edit changes nothing in Slack.
    w.store.mutate(&w.admin, None, &[m("issues", &id, "update", json!({ "title": "Keyboard missing two keys" }))]).unwrap();
    w.dispatch().await;
    assert_eq!(w.mock.calls("chat.update").len(), 1);
    // Done: one ping (the Ask's, not also the generic close-out).
    let done = w.state_named(&w.team, "Done");
    w.store.mutate(&w.admin, None, &[m("issues", &id, "update", json!({ "state_id": done }))]).unwrap();
    w.dispatch().await;
    let posts = w.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(posts[0].2.starts_with("<@U0JO> ") && posts[0].2.contains("is done (Done)"), "{posts:?}");
    // Canceled is not picked: silent.
    w.mock.clear();
    let canceled = w.state_named(&w.team, "Canceled");
    w.store.mutate(&w.admin, None, &[m("issues", &id, "update", json!({ "state_id": canceled }))]).unwrap();
    w.dispatch().await;
    assert!(w.posts().is_empty());
}

#[tokio::test]
async fn ask_19_quick_actions_change_status_and_self_assign() {
    let w = world().await;
    w.event(&ticket_message("Ev19T", "C0SUPPORT", "U0JO", "1765319000.000100", ":ticket: Badge reader dead")).await;
    let (ask, issue) = w.newest_ask();
    let (ask_id, id) = (ask["id"].as_str().unwrap().to_string(), issue["id"].as_str().unwrap().to_string());
    // The status message carries the actions.
    let blocks = w.mock.calls("chat.postMessage").into_iter().find(|c| c.body["blocks"].is_array()).unwrap().body["blocks"].clone();
    let actions: Vec<&str> = blocks[1]["elements"].as_array().unwrap().iter().map(|e| e["action_id"].as_str().unwrap()).collect();
    assert_eq!(actions, vec!["ask_status", "ask_priority", "ask_assign"]);
    assert_eq!(blocks[1]["block_id"], json!(format!("ask:{ask_id}")));
    // Ada (linked) assigns it to herself and moves it.
    w.block_action("U0ADA", "ask_assign", &ask_id, None, false).await;
    let todo = w.state_named(&w.team, "Todo");
    w.block_action("U0ADA", "ask_status", &ask_id, Some(&todo), false).await;
    let issue = w.issue(&id);
    assert_eq!((issue["assignee_id"].as_str(), issue["state_id"].as_str()), (Some(w.admin.as_str()), Some(todo.as_str())));
    let actors = w.query(&format!("SELECT DISTINCT actor_id FROM ops WHERE entity = 'issues' AND entity_id = '{id}' AND client_id = 'slack'"));
    assert_eq!(actors, vec![vec![json!(w.admin)]], "written as the linked person");
    assert!(!w.mock.calls("chat.update").is_empty(), "the status message refreshes");
    // A status of another team is refused.
    let other = w.state_named(&w.ops, "Todo");
    w.block_action("U0ADA", "ask_status", &ask_id, Some(&other), false).await;
    assert!(w.ephemerals().iter().any(|t| t.contains("this team's statuses")));
    // Jo has no Tangent account: no self-assign, no status change (by default).
    w.mock.clear();
    w.block_action("U0JO", "ask_assign", &ask_id, None, false).await;
    w.block_action("U0JO", "ask_status", &ask_id, Some(&w.state_named(&w.team, "Done")), false).await;
    let e = w.ephemerals();
    assert!(e[0].contains("Link your Slack account") && e[1].contains("Only people with a Tangent account"), "{e:?}");
    assert_eq!(w.issue(&id)["state_id"], json!(todo));
}

#[tokio::test]
async fn ask_04_slack_people_without_an_account_may_change_status_and_priority_when_allowed() {
    let w = world().await;
    w.event(&ticket_message("Ev4T", "C0SUPPORT", "U0JO", "1765304000.000100", ":ticket: Coffee machine leaks")).await;
    let (ask, issue) = w.newest_ask();
    let (ask_id, id) = (ask["id"].as_str().unwrap().to_string(), issue["id"].as_str().unwrap().to_string());
    w.block_action("U0JO", "ask_priority", &ask_id, Some("2"), false).await;
    assert_ne!(w.issue(&id)["priority"].as_i64(), Some(2));
    // Only admins change the option; members are refused.
    let bo = w.store.create_user("Bo Builder", Some("bo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&w.store, &bo, "member").unwrap();
    let bo_token = w.store.create_token(&bo, "t").unwrap();
    assert_eq!(w.api("PATCH", "/api/slack/asks-config", &bo_token, Some(json!({ "external_actions": true }))).await.0, StatusCode::FORBIDDEN);
    let (s, cfg) = w.api_json("PATCH", "/api/slack/asks-config", Some(json!({ "external_actions": true }))).await;
    assert_eq!((s, cfg["options"]["external_actions"].as_bool()), (StatusCode::OK, Some(true)));
    assert_eq!(w.query("SELECT COUNT(*) FROM audit_events WHERE type = 'asks.slack_options_changed'")[0][0], json!(1));
    w.block_action("U0JO", "ask_priority", &ask_id, Some("2"), false).await;
    let todo = w.state_named(&w.team, "Todo");
    w.block_action("U0JO", "ask_status", &ask_id, Some(&todo), false).await;
    let issue = w.issue(&id);
    assert_eq!((issue["priority"].as_i64(), issue["state_id"].as_str()), (Some(2), Some(todo.as_str())));
    assert_eq!(w.query(&format!("SELECT DISTINCT actor_id FROM ops WHERE entity = 'issues' AND entity_id = '{id}' AND client_id = 'slack'")), vec![vec![json!("system-slack")]]);
    // Self-assigning still needs an account.
    w.block_action("U0JO", "ask_assign", &ask_id, None, false).await;
    assert!(w.issue(&id)["assignee_id"].is_null());
}

#[tokio::test]
async fn ask_05_the_customer_picker_shows_to_the_chosen_audiences() {
    let w = world().await;
    w.one("customer_settings", "customers", "update", json!({ "enabled": true })).unwrap();
    w.one("customers", "acme", "create", json!({ "name": "Acme Corp", "domains": ["acme.test"] })).unwrap();
    let fields_for = |user: &'static str| {
        let w = &w;
        async move {
            w.mock.clear();
            let mut action = fixture("message_action");
            action["callback_id"] = json!("create_ask");
            action["user"]["id"] = json!(user);
            w.interaction(&action).await;
            w.mock.calls("views.open").first().map(|c| c.body["view"]["blocks"].as_array().unwrap().iter().filter_map(|b| b["block_id"].as_str().map(str::to_string)).collect::<Vec<_>>())
        }
    };
    let has = |f: &Option<Vec<String>>| f.as_ref().is_some_and(|f| f.iter().any(|x| x == "customer"));
    // Default: Tangent users only.
    assert!(has(&fields_for("U0ADA").await));
    assert!(!has(&fields_for("U0JO").await));
    w.api_json("PATCH", "/api/slack/asks-config", Some(json!({ "customer_visibility": "slack_members" }))).await;
    assert!(has(&fields_for("U0JO").await));
    assert!(!has(&fields_for("U0GUEST").await), "guests aren't Slack members");
    // Members and guests when a template has a customer input.
    w.api_json("PATCH", "/api/slack/asks-config", Some(json!({ "customer_visibility": "members_and_guests_template" }))).await;
    assert!(!has(&fields_for("U0GUEST").await));
    let tpl = w.template(&w.team, "Customer bug", json!([{ "id": "co", "label": "Company", "type": "text", "maps_to": "customer" }]));
    w.connect(PUBLIC_CHANNEL_ID, json!([{ "team_id": w.team, "template_ids": [tpl] }]));
    assert!(has(&fields_for("U0GUEST").await));
    // Slack Connect participants never get the form (and so never the picker).
    assert!(fields_for("U0EXT").await.is_none());
    assert!(w.ephemerals().iter().any(|t| t.contains("outside this Slack workspace")));
    // A bad value is refused.
    let (s, _) = w.api_json("PATCH", "/api/slack/asks-config", Some(json!({ "customer_visibility": "everyone" }))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Picking a customer records the request on it.
    let mut action = fixture("message_action");
    action["callback_id"] = json!("create_ask");
    w.mock.clear();
    w.interaction(&action).await;
    let meta = w.mock.calls("views.open")[0].body["view"]["private_metadata"].as_str().unwrap().to_string();
    let sub = json!({ "type": "view_submission", "team": { "id": WORKSPACE }, "user": { "id": "U0ADA", "team_id": WORKSPACE }, "view": { "callback_id": "create_ask", "private_metadata": meta, "state": { "values": {
        "template": { "template": { "selected_option": { "value": "none" } } }, "title": { "title": { "value": "Exports fail for Acme" } },
        "details": { "details": { "value": "CSV is empty" } }, "customer": { "customer": { "selected_option": { "value": "acme" } } } } } } });
    w.interaction(&sub).await;
    let (_, issue) = w.newest_ask();
    assert_eq!(w.query(&format!("SELECT customer_id FROM customer_requests WHERE issue_id = '{}'", issue["id"].as_str().unwrap()))[0][0], json!("acme"));
}

/// Wave 23 fix: Close and Mark urgent are the requester's, as their labels say. A linked Tangent
/// person who isn't the requester can't use them (the team changes status with the status menu).
/// Wave 23 fix (clean room): the "Tangent users only" audience is `tangent_users` on the wire,
/// and a value stored under the old name is migrated when the server opens its database.
/// Wave 23 fix: a private channel's configuration can't switch on "Create an Ask from every
/// message" (the server never files every message of a private channel).
#[tokio::test]
async fn ask_15_private_channels_refuse_every_message() {
    let w = world().await;
    w.private_channel("C0PRIV", "hr-private");
    w.bot_joins("Ev15P1", "C0PRIV").await;
    w.bot_joins("Ev15P2", "C0HELP").await;
    w.one("asks_settings", "asks", "update", json!({ "slack_advanced": true })).unwrap();
    let (_, out) = w.api_json("POST", "/api/slack/asks-channels", Some(json!({ "channel_id": "C0PRIV" }))).await;
    let private = out["id"].as_str().unwrap().to_string();
    let e = w.one("intake_channels", &private, "update", json!({ "auto_create": true })).unwrap_err();
    assert!(e.contains("public Slack channels only"), "{e}");
    assert_eq!(w.query(&format!("SELECT auto_create FROM intake_channels WHERE id = '{private}'"))[0][0], json!(0));
    // A public channel of its own still can.
    let (_, out) = w.api_json("POST", "/api/slack/asks-channels", Some(json!({ "channel_id": "C0HELP" }))).await;
    w.one("intake_channels", out["id"].as_str().unwrap(), "update", json!({ "auto_create": true })).unwrap();
}

#[tokio::test]
async fn ask_05_the_tangent_users_audience_has_its_own_name() {
    let w = world().await;
    let (_, v) = w.api_json("GET", "/api/slack/asks-config", None).await;
    assert_eq!(v["options"]["customer_visibility"], "tangent_users", "{v}");
    let (s, _) = w.api_json("PATCH", "/api/slack/asks-config", Some(json!({ "customer_visibility": "linear_users" }))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "the old name isn't a value any more");
    let (s, v) = w.api_json("PATCH", "/api/slack/asks-config", Some(json!({ "customer_visibility": "tangent_users" }))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // A database written before the rename.
    let path = std::env::temp_dir().join(format!("tangent-asks-{}.db", uid()));
    let path = path.to_str().unwrap().to_string();
    {
        let store = tangent_server::Store::open(&path).unwrap();
        store.with_conn(|c| c.execute("INSERT OR REPLACE INTO slack_asks_options (key, value) VALUES ('customer_visibility', 'linear_users')", [])).unwrap();
    }
    let store = tangent_server::Store::open(&path).unwrap();
    let stored: String = store.with_conn(|c| c.query_row("SELECT value FROM slack_asks_options WHERE key = 'customer_visibility'", [], |r| r.get(0))).unwrap();
    assert_eq!(stored, "tangent_users");
    assert_eq!(store.with_conn(tangent_server::chat::asks::options).customer_visibility, "tangent_users");
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn ask_20_only_the_requester_closes_or_marks_urgent() {
    let w = world().await;
    w.event(&ticket_message("Ev20R1", "C0SUPPORT", "U0JO", "1765320500.000100", ":ticket: Projector flickers")).await;
    let (ask, issue) = w.newest_ask();
    let (ask_id, id) = (ask["id"].as_str().unwrap().to_string(), issue["id"].as_str().unwrap().to_string());
    w.mock.clear();
    // Ada is linked to Tangent but didn't ask.
    w.block_action("U0ADA", "ask_close", &ask_id, None, false).await;
    assert_eq!(w.state_type(&w.issue(&id)), "triage", "Ada can't close Jo's Ask");
    w.block_action("U0ADA", "ask_urgent", &ask_id, None, false).await;
    assert!(w.mock.calls("reactions.add").is_empty(), "Ada can't mark Jo's Ask urgent");
    assert_eq!(w.query(&format!("SELECT urgent FROM slack_ask_threads WHERE ask_id = '{ask_id}'"))[0][0], json!(0));
    // Jo can.
    w.block_action("U0JO", "ask_urgent", &ask_id, None, false).await;
    assert_eq!(w.mock.calls("reactions.add").len(), 1);
    w.block_action("U0JO", "ask_close", &ask_id, None, false).await;
    assert_eq!(w.state_type(&w.issue(&id)), "canceled");
}

#[tokio::test]
async fn ask_20_the_requester_home_lists_closes_and_marks_urgent() {
    let w = world().await;
    w.event(&ticket_message("Ev20T1", "C0SUPPORT", "U0JO", "1765320000.000100", ":ticket: Desk lamp broken")).await;
    let (a1, i1) = w.newest_ask();
    w.event(&ticket_message("Ev20T2", "C0SUPPORT", "U0JO", "1765320100.000100", ":ticket: Chair squeaks")).await;
    let (a2, i2) = w.newest_ask();
    let (a1, a2) = (a1["id"].as_str().unwrap().to_string(), a2["id"].as_str().unwrap().to_string());
    let done = w.state_named(&w.team, "Done");
    w.store.mutate(&w.admin, None, &[m("issues", i2["id"].as_str().unwrap(), "update", json!({ "state_id": done }))]).unwrap();
    w.mock.clear();
    let home = |id: &str| json!({ "team_id": WORKSPACE, "type": "event_callback", "event_id": id, "event": { "type": "app_home_opened", "user": "U0JO", "channel": "D0JO", "tab": "home" } });
    w.event(&home("Ev20H1")).await;
    let publish = &w.mock.calls("views.publish")[0].body;
    assert_eq!(publish["user_id"], "U0JO");
    let text: Vec<String> = publish["view"]["blocks"].as_array().unwrap().iter().filter_map(|b| b["text"]["text"].as_str().map(str::to_string)).collect();
    let joined = text.join("\n");
    let (active, closed) = joined.split_once("*Closed*").unwrap();
    assert!(active.contains(&w.identifier(&i1)) && active.contains("Status: *Triage*"), "{joined}");
    assert!(closed.contains(&w.identifier(&i2)) && closed.contains("Status: *Done*"), "{joined}");
    let buttons: Vec<String> = publish["view"]["blocks"].as_array().unwrap().iter().flat_map(|b| b["elements"].as_array().cloned().unwrap_or_default()).filter_map(|e| e["action_id"].as_str().map(str::to_string)).collect();
    assert_eq!(buttons, vec!["ask_new", "ask_open_thread", "ask_close", "ask_urgent", "ask_open_thread"]);
    // Mark urgent: the 🚨 reaction on the message, once.
    w.mock.clear();
    w.block_action("U0JO", "ask_urgent", &a1, None, true).await;
    w.block_action("U0JO", "ask_urgent", &a1, None, true).await;
    let r = w.mock.calls("reactions.add");
    assert_eq!(r.len(), 1);
    assert_eq!((r[0].body["name"].as_str(), r[0].body["timestamp"].as_str()), (Some("rotating_light"), Some("1765320000.000100")));
    // Someone else (no account, not the requester) can't.
    w.event(&ticket_message("Ev20T3", "C0SUPPORT", "U0JO", "1765320200.000100", ":ticket: Window stuck")).await;
    let a3 = w.newest_ask().0["id"].as_str().unwrap().to_string();
    w.mock.clear();
    w.block_action("U0BO", "ask_urgent", &a3, None, true).await;
    assert!(w.mock.calls("reactions.add").is_empty());
    // Closing their own Ask cancels it, and the home moves it to Closed.
    w.mock.clear();
    w.block_action("U0JO", "ask_close", &a1, None, true).await;
    assert_eq!(w.state_type(&w.issue(i1["id"].as_str().unwrap())), "canceled");
    let publish = &w.mock.calls("views.publish")[0].body;
    let joined: String = publish["view"]["blocks"].as_array().unwrap().iter().filter_map(|b| b["text"]["text"].as_str()).collect::<Vec<_>>().join("\n");
    assert!(joined.split_once("*Closed*").unwrap().1.contains(&w.identifier(&i1)), "{joined}");
    // New Ask from the home opens the Private Asks form.
    w.connect("private-asks", json!([{ "team_id": w.ppl }]));
    w.mock.clear();
    let p = json!({ "type": "block_actions", "team": { "id": WORKSPACE }, "user": { "id": "U0JO" }, "trigger_id": "trig-home", "view": { "type": "home" }, "actions": [{ "action_id": "ask_new", "value": "new" }] });
    w.interaction(&p).await;
    let view = &w.mock.calls("views.open")[0].body["view"];
    assert_eq!(view["callback_id"], "create_ask");
    let meta: Value = serde_json::from_str(view["private_metadata"].as_str().unwrap()).unwrap();
    assert_eq!(meta["intake"], "private-asks");
    let _ = a2;
}

#[tokio::test]
async fn ask_21_people_in_shared_channels_file_by_emoji_mention_and_auto_create() {
    let w = world().await;
    // Eve (another organization, Slack Connect) posts in our shared channel.
    let mut e = ticket_message("Ev21T", "C0SUPPORT", "U0EXT", "1765321000.000100", ":ticket: Your API returns 502s");
    e["event"]["user_team"] = json!("T0PARTNER");
    w.event(&e).await;
    let (ask, issue) = w.newest_ask();
    assert_eq!((ask["requester_name"].as_str(), ask["requester_email"].as_str()), (Some("Eve"), Some("eve@partner.example")));
    assert!(ask["requester_user_id"].is_null(), "a Connect participant is never vouched for");
    assert_eq!(issue["title"], "Your API returns 502s");
    // A mention starts the guided flow for her too.
    let mut mention = mention_event("Ev21M", "C0SUPPORT", "U0EXT", "1765321100.000100", None, "ask webhooks are delayed");
    mention["event"]["user_team"] = json!("T0PARTNER");
    w.event(&mention).await;
    assert_eq!(w.newest_ask().1["title"], "webhooks are delayed");
    // Auto-create picks up her messages in an auto-create channel.
    w.bot_joins("Ev21J", "C0HELP").await;
    let (_, out) = w.api_json("POST", "/api/slack/asks-channels", Some(json!({ "channel_id": "C0HELP" }))).await;
    let help = out["id"].as_str().unwrap().to_string();
    w.connect(&help, json!([{ "team_id": w.team }]));
    w.one("asks_settings", "asks", "update", json!({ "slack_advanced": true })).unwrap();
    w.one("intake_channels", &help, "update", json!({ "auto_create": true })).unwrap();
    let mut msg = message_event("Ev21A", "C0HELP", "U0EXT", "1765321200.000100", None, "Login page is blank");
    msg["event"]["user_team"] = json!("T0PARTNER");
    w.event(&msg).await;
    assert_eq!(w.newest_ask().0["requester_external_id"], "U0EXT");
    // The message menu isn't for her.
    w.mock.clear();
    let mut action = fixture("message_action");
    action["callback_id"] = json!("create_ask");
    action["user"]["id"] = json!("U0EXT");
    w.interaction(&action).await;
    assert!(w.mock.calls("views.open").is_empty());
    assert!(w.ephemerals()[0].contains("reacting with :ticket: or mentioning the bot"));
}

#[tokio::test]
async fn ask_22_several_workspaces_and_enterprise_grid_need_the_advanced_level() {
    let w = world().await;
    // A second workspace, Beta.
    *w.mock.state.oauth.lock().unwrap() = Some(json!({ "team": { "id": "T0BETA", "name": "Beta" }, "access_token": "xoxb-beta", "bot_user_id": "U0BOTB", "authed_user": { "id": "U0SAM" } }));
    w.install().await;
    let beta = |id: &str, ts: &str, text: &str| {
        let mut e = ticket_message(id, "C0BETA", "U0SAM", ts, text);
        e["team_id"] = json!("T0BETA");
        e
    };
    w.level("basic");
    let (_, cfg) = w.api_json("GET", "/api/slack/asks-config", None).await;
    let ws: Vec<(String, bool)> = cfg["workspaces"].as_array().unwrap().iter().map(|x| (x["workspace_id"].as_str().unwrap().to_string(), x["asks_allowed"].as_bool().unwrap())).collect();
    assert_eq!(ws, vec![("T0ACME".to_string(), true), ("T0BETA".to_string(), false)]);
    w.event(&beta("Ev22B1", "1765322000.000100", ":ticket: Beta request")).await;
    assert_eq!(w.ask_count(), 0);
    // Acme still works at the basic level.
    w.event(&ticket_message("Ev22A1", "C0SUPPORT", "U0JO", "1765322050.000100", ":ticket: Acme request")).await;
    assert_eq!(w.ask_count(), 1);
    w.level("advanced");
    w.event(&beta("Ev22B2", "1765322100.000100", ":ticket: Beta request")).await;
    assert_eq!(w.newest_ask().1["title"], "Beta request");
    let thread = w.query("SELECT workspace_id FROM slack_ask_threads ORDER BY created_at DESC LIMIT 1");
    assert_eq!(thread[0][0], json!("T0BETA"));
    let token = w.mock.calls("chat.postMessage").last().unwrap().token.clone();
    assert_eq!(token.as_deref(), Some("xoxb-beta"), "Beta's thread gets Beta's bot");

    // An Enterprise Grid organization-wide install: events from any workspace in the grid.
    *w.mock.state.oauth.lock().unwrap() = Some(json!({ "team": null, "is_enterprise_install": true, "enterprise": { "id": "E0GRID", "name": "Acme Grid" }, "access_token": "xoxb-grid", "bot_user_id": "U0BOTG", "authed_user": { "id": "U0GRIDADA" } }));
    w.install().await;
    assert_eq!(w.query("SELECT workspace_name FROM chat_installs WHERE workspace_id = 'E0GRID'")[0][0], json!("Acme Grid"));
    let mut g = ticket_message("Ev22G1", "C0GRID", "U0JO", "1765322200.000100", ":ticket: Grid request");
    g["team_id"] = json!("T0GRIDWS1");
    g["enterprise_id"] = json!("E0GRID");
    w.event(&g).await;
    assert_eq!(w.newest_ask().1["title"], "Grid request");
    assert_eq!(w.query("SELECT workspace_id FROM slack_ask_threads ORDER BY created_at DESC LIMIT 1")[0][0], json!("E0GRID"));
}

#[tokio::test]
async fn ask_23_ask_links_unfurl_only_when_switched_on_and_never_for_private_teams() {
    let w = world().await;
    w.event(&ticket_message("Ev23T", "C0SUPPORT", "U0JO", "1765323000.000100", ":ticket: Elevator alarm")).await;
    let (ask, issue) = w.newest_ask();
    let url = format!("{PUBLIC_URL}/issue/{}", w.identifier(&issue));
    let share = |id: &str, url: &str| {
        let mut v = fixture("event_link_shared");
        v["event_id"] = json!(id);
        v["event"]["links"][0]["url"] = json!(url);
        v
    };
    // Off by default: the Ask doesn't unfurl, an ordinary issue still does.
    w.mock.clear();
    w.event(&share("Ev23L1", &url)).await;
    assert!(w.mock.calls("chat.unfurl").is_empty());
    w.event(&share("Ev23L2", &format!("{PUBLIC_URL}/issue/TNG-1"))).await;
    assert_eq!(w.mock.calls("chat.unfurl").len(), 1);
    // On: the preview carries the Ask's quick actions.
    w.api_json("PATCH", "/api/slack/asks-config", Some(json!({ "unfurls": true }))).await;
    w.mock.clear();
    w.event(&share("Ev23L3", &url)).await;
    let unfurl = &w.mock.calls("chat.unfurl")[0].body["unfurls"][&url];
    let blocks = unfurl["blocks"].as_array().unwrap();
    assert_eq!(blocks.last().unwrap()["block_id"], json!(format!("ask:{}", ask["id"].as_str().unwrap())), "{unfurl}");
    // An Ask in a private team never previews.
    w.connect("private-asks", json!([{ "team_id": w.ppl }]));
    let mut dm = message_event("Ev23DM", "D0JO", "U0JO", "1765323100.000100", None, "Private matter");
    dm["event"]["channel_type"] = json!("im");
    w.event(&dm).await;
    let private_url = format!("{PUBLIC_URL}/issue/{}", w.identifier(&w.newest_ask().1));
    w.mock.clear();
    w.event(&share("Ev23L4", &private_url)).await;
    assert!(w.mock.calls("chat.unfurl").is_empty());
}

#[tokio::test]
async fn cust_16_a_channel_tied_to_a_customer_defaults_its_asks_to_it() {
    let w = world().await;
    w.one("customer_settings", "customers", "update", json!({ "enabled": true })).unwrap();
    w.one("customers", "acme", "create", json!({ "name": "Acme Corp", "domains": ["acme.test"] })).unwrap();
    w.one("customers", "globex", "create", json!({ "name": "Globex", "domains": ["outside.example"] })).unwrap();
    w.bot_joins("Ev16J", "C0LAUNCH").await;
    let (_, out) = w.api_json("POST", "/api/slack/asks-channels", Some(json!({ "channel_id": "C0LAUNCH" }))).await;
    let ch = out["id"].as_str().unwrap().to_string();
    w.connect(&ch, json!([{ "team_id": w.team }]));
    // Only a single channel takes a customer, and only one that exists.
    let (s, _) = w.api_json("PATCH", &format!("/api/slack/asks-channels/{PUBLIC_CHANNEL_ID}"), Some(json!({ "customer_id": "acme" }))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = w.api_json("PATCH", &format!("/api/slack/asks-channels/{ch}"), Some(json!({ "customer_id": "nobody" }))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, cfg) = w.api_json("PATCH", &format!("/api/slack/asks-channels/{ch}"), Some(json!({ "customer_id": "acme" }))).await;
    assert_eq!((s, cfg["channel_options"][&ch]["customer_id"].as_str()), (StatusCode::OK, Some("acme")));
    // Jo's email is on Globex's domain, but the channel's customer wins.
    w.event(&ticket_message("EvC16T", "C0LAUNCH", "U0JO", "1765326000.000100", ":ticket: Launch checklist missing")).await;
    let (_, issue) = w.newest_ask();
    let reqs = w.query(&format!("SELECT customer_id, requester_name FROM customer_requests WHERE issue_id = '{}'", issue["id"].as_str().unwrap()));
    assert_eq!(reqs, vec![vec![json!("acme"), json!("Jo Requester")]]);
    // Elsewhere, the requester's domain picks the customer.
    w.event(&ticket_message("EvC16U", "C0SUPPORT", "U0JO", "1765326100.000100", ":ticket: Other thing")).await;
    let (_, issue) = w.newest_ask();
    assert_eq!(w.query(&format!("SELECT customer_id FROM customer_requests WHERE issue_id = '{}'", issue["id"].as_str().unwrap()))[0][0], json!("globex"));
    // Cleared: back to the domain.
    w.api_json("PATCH", &format!("/api/slack/asks-channels/{ch}"), Some(json!({ "customer_id": null }))).await;
    assert!(w.query(&format!("SELECT customer_id FROM slack_ask_channel_options WHERE channel_id = '{ch}'"))[0][0].is_null());
    assert_eq!(w.query("SELECT COUNT(*) FROM audit_events WHERE type = 'asks.slack_channel_options_changed'")[0][0], json!(2));
    // A Private Ask stays between the requester and the team: no customer from the domain.
    w.connect("private-asks", json!([{ "team_id": w.ppl }]));
    let mut dm = message_event("EvC16DM", "D0JO", "U0JO", "1765326200.000100", None, "My payslip is wrong");
    dm["event"]["channel_type"] = json!("im");
    w.event(&dm).await;
    let (ask, issue) = w.newest_ask();
    assert_eq!(ask["private"], json!(true));
    assert_eq!(w.query(&format!("SELECT COUNT(*) FROM customer_requests WHERE issue_id = '{}'", issue["id"].as_str().unwrap()))[0][0], json!(0));
}

#[tokio::test]
async fn cust15_slack_asks_follow_the_thread_starter_and_their_own_switch() {
    let w = world().await;
    w.one("customer_settings","customers","update",json!({"enabled":true, "disabled_sources":["slack"]})).unwrap();
    let mut action = fixture("message_action");
    action["callback_id"] = json!("create_ask");
    let ts = action["message"]["ts"].as_str().unwrap();
    w.remember_message(ts, action["message"].clone());
    w.interaction(&action).await;
    let meta = w.mock.calls("views.open")[0].body["view"]["private_metadata"].as_str().unwrap().to_string();
    let sub = json!({"type":"view_submission", "team":{"id":WORKSPACE}, "user":{"id":"U0ADA","team_id":WORKSPACE},
      "view":{"callback_id":"create_ask", "private_metadata":meta, "state":{"values":{
        "title":{"title":{"value":"From customer"}}, "details":{"details":{"value":"Internal text"}}}}}});
    w.interaction(&sub).await;
    let reqs = w.query("SELECT requester_email, body, source_url FROM customer_requests");
    assert_eq!(reqs.len(),1);
    assert_eq!(reqs[0][0],"jo@outside.example");
    assert!(reqs[0][1].as_str().unwrap().contains("gift card"));
    assert!(reqs[0][2].is_string());
    w.one("customer_settings","customers","update",json!({"disabled_sources":["slack_asks"]})).unwrap();
    w.event(&ticket_message("EvCust15", "C0SUPPORT","U0JO","1765326100.000100",":ticket: Another report")).await;
    assert_eq!(w.ask_count(),2);
    assert_eq!(w.query("SELECT COUNT(*) FROM customer_requests")[0][0],1);
}

/// A message action identifies the person who opened the form. That user
/// cannot supply a fallback domain for somebody else's missing thread.
#[tokio::test]
async fn cust15_slack_unavailable_history_does_not_credit_the_filer() {
    let w = world().await;
    w.one("customer_settings", "customers", "update", json!({"enabled":true})).unwrap();
    let mut action = fixture("message_action");
    action["callback_id"] = json!("create_ask");
    w.interaction(&action).await;
    let meta = w.mock.calls("views.open")[0].body["view"]["private_metadata"].as_str().unwrap().to_string();
    let sub = json!({
        "type":"view_submission", "team":{"id":WORKSPACE}, "user":{"id":"U0ADA", "team_id":WORKSPACE},
        "view":{"callback_id":"create_ask", "private_metadata":meta, "state":{"values":{
            "title":{"title":{"value":"Customer report"}}, "details":{"details":{"value":"Internal text"}}
        }}}
    });
    w.interaction(&sub).await;
    assert_eq!(w.ask_count(), 1);
    assert_eq!(w.query("SELECT COUNT(*) FROM customers")[0][0], 0);
    assert_eq!(w.query("SELECT COUNT(*) FROM customer_requests")[0][0], 0);
}
