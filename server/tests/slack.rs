//! The Slack connector, driven by signed fixture payloads (tests/fixtures/slack/) against a mock
//! Slack Web API (tests/slack_kit). Each test is named after the feature ID it proves.

mod slack_kit;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use slack_kit::*;
use tangent_server::chat::actions::{COMMAND_HELP, HELP, LINK_FIRST};
use tangent_server::chat::slack::{BOT_SCOPES, SLACK_USER_ID};

fn texts(calls: &[Call]) -> Vec<String> {
    calls.iter().map(|c| c.body["text"].as_str().unwrap_or_default().to_string()).collect()
}

/// Create an issue from the message action fixture as `user`, synced. Returns the issue row.
async fn file_from_message(app: &App, user: &str) -> Value {
    let mut action = fixture("message_action");
    action["user"]["id"] = json!(user);
    let (status, _, _) = app.interaction(&action).await;
    assert_eq!(status, StatusCode::OK);
    let mut sub = submission(&app.team);
    sub["user"]["id"] = json!(user);
    let (status, out, text) = app.interaction(&sub).await;
    assert_eq!(status, StatusCode::OK, "{out} {text}");
    assert!(text.is_empty(), "a successful submission closes the modal: {text}");
    app.newest_issue()
}

#[tokio::test]
async fn signatures_are_required_and_checked() {
    let app = app().await;
    let body = json!({ "type": "url_verification", "challenge": "3eZbrw1aBm2rZgRNFdxV2595E9CY3gmdALWMmHkvFXO7tYXAYM8P" }).to_string().into_bytes();
    // Signed: the challenge comes back.
    let (status, out, _) = app.send(app.signed_with("/api/slack/events", "application/json", body.clone(), SECRET, app.now_secs())).await;
    assert_eq!((status, out["challenge"].as_str()), (StatusCode::OK, Some("3eZbrw1aBm2rZgRNFdxV2595E9CY3gmdALWMmHkvFXO7tYXAYM8P")));
    // Wrong secret, stale timestamp, no signature: refused.
    let (status, _, _) = app.send(app.signed_with("/api/slack/events", "application/json", body.clone(), "wrong", app.now_secs())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, out, _) = app.send(app.signed_with("/api/slack/events", "application/json", body.clone(), SECRET, app.now_secs() - 600)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{out}");
    let req = Request::builder().method("POST").uri("/api/slack/interactions").body(Body::from("payload=%7B%7D")).unwrap();
    assert_eq!(app.send(req).await.0, StatusCode::UNAUTHORIZED);
    // A tampered body fails the signature made for the original.
    let ts = app.now_secs().to_string();
    let sig = tangent_server::chat::sign_v0(SECRET, &ts, &body);
    let req = Request::builder().method("POST").uri("/api/slack/events").header("x-slack-request-timestamp", &ts).header("x-slack-signature", sig).body(Body::from(b"{\"type\":\"url_verification\",\"challenge\":\"x\"}".to_vec())).unwrap();
    assert_eq!(app.send(req).await.0, StatusCode::UNAUTHORIZED);
    // A server without the signing secret refuses everything.
    let mut config = slack_kit::config(&app.mock);
    config.slack.signing_secret = None;
    let bare = tangent_server::router_with(app.store.clone(), config);
    let res = tower::ServiceExt::oneshot(bare, app.signed_with("/api/slack/events", "application/json", body, SECRET, app.now_secs())).await.unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(app.mock.all().is_empty(), "nothing reached Slack");
}

#[tokio::test]
async fn int_01_install_and_reauthorize() {
    let app = app_uninstalled().await;
    app.admins_manage_integrations().await;
    // A member who doesn't manage integrations can't install.
    let bo = app.store.create_user("Bo Builder", Some("bo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&app.store, &bo, "member").unwrap();
    let bo_token = app.store.create_token(&bo, "t").unwrap();
    assert_eq!(app.api("POST", "/api/slack/install", &bo_token, None).await.0, StatusCode::FORBIDDEN);
    let (_, status, _) = app.api("GET", "/api/slack", &bo_token, None).await;
    assert!(status["install"].is_null() && status["configured"]["install"] == true, "{status}");

    // Install with one scope missing: connected, but it needs re-authorizing.
    *app.mock.state.scope.lock().unwrap() = Some("app_mentions:read,channels:history,chat:write,commands".into());
    let (_, start, _) = app.api("POST", "/api/slack/install", &app.admin_token, None).await;
    let url = start["url"].as_str().unwrap();
    assert!(url.starts_with("https://slack.com/oauth/v2/authorize?client_id=1234.5678&scope="), "{url}");
    assert!(url.contains("redirect_uri=http%3A%2F%2Ftangent.test%2Fapi%2Fslack%2Foauth%2Fcallback"), "{url}");
    let state = url.split("state=").nth(1).unwrap().to_string();
    // A made-up state is refused without calling Slack.
    let (_, _, page) = app.send(Request::builder().uri("/api/slack/oauth/callback?code=x&state=forged").body(Body::empty()).unwrap()).await;
    assert!(page.contains("Slack was not connected") && app.mock.calls("oauth.v2.access").is_empty(), "{page}");
    let (_, _, page) = app.send(Request::builder().uri(format!("/api/slack/oauth/callback?code=c0de&state={state}")).body(Body::empty()).unwrap()).await;
    assert!(page.contains("Slack connected") && page.contains("Acme"), "{page}");
    let exchange = &app.mock.calls("oauth.v2.access")[0];
    assert_eq!(exchange.body["code"], "c0de");
    assert_eq!(exchange.body["client_secret"], "client-secret");
    // The same state can't be used twice.
    let (_, _, page) = app.send(Request::builder().uri(format!("/api/slack/oauth/callback?code=c0de&state={state}")).body(Body::empty()).unwrap()).await;
    assert!(page.contains("expired or was already used"), "{page}");

    let (_, status, _) = app.api("GET", "/api/slack", &app.admin_token, None).await;
    let install = &status["install"];
    assert_eq!(install["workspace_name"], "Acme");
    assert_eq!(install["needs_reauthorize"], true);
    assert!(install["missing_scopes"].as_array().unwrap().contains(&json!("links:write")), "{install}");
    assert_eq!(status["me"]["linked"], true, "the installer's Slack account is linked to them");
    // The bot token is encrypted at rest.
    let creds = app.query("SELECT credentials FROM integration_connections WHERE provider = 'slack'");
    assert!(creds[0][0].as_str().unwrap().starts_with("v1:") && !creds[0][0].as_str().unwrap().contains("xoxb-"));

    // Re-authorize with every scope: the same install, now complete.
    *app.mock.state.scope.lock().unwrap() = None;
    let (_, again, _) = app.api("POST", "/api/slack/install", &app.admin_token, None).await;
    assert_eq!(again["reauthorize"], true);
    app.install().await;
    let (_, status, _) = app.api("GET", "/api/slack", &app.admin_token, None).await;
    assert_eq!(status["install"]["needs_reauthorize"], false, "{status}");
    assert_eq!(status["install"]["scopes"].as_array().unwrap().len(), BOT_SCOPES.len());
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_installs")[0][0], json!(1));
    assert_eq!(app.query("SELECT COUNT(*) FROM integration_connections WHERE provider = 'slack'")[0][0], json!(1));

    // The directory shows Slack connected.
    let (_, dir, _) = app.api("GET", "/api/integrations/directory", &app.admin_token, None).await;
    let slack = dir["entries"].as_array().unwrap().iter().find(|e| e["id"] == "slack").unwrap();
    assert_eq!(slack["health"]["state"], "connected", "{slack}");

    // Removing the app from Slack forgets the install.
    let uninstalled = json!({ "team_id": WORKSPACE, "type": "event_callback", "event_id": "Ev0GONE", "event": { "type": "app_uninstalled" } });
    app.event(&uninstalled).await;
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_installs")[0][0], json!(0));
    assert_eq!(app.query("SELECT status FROM integration_connections WHERE provider = 'slack'")[0][0], json!("disconnected"));
}

#[tokio::test]
async fn int_07_create_issue_from_message_action() {
    let app = app().await;
    // The message action opens the form.
    let (status, _, _) = app.interaction(&fixture("message_action")).await;
    assert_eq!(status, StatusCode::OK);
    let open = &app.mock.calls("views.open")[0];
    assert_eq!(open.body["trigger_id"], "13345224609.738474920.8088930838d88f008e0");
    let view = &open.body["view"];
    assert_eq!(view["callback_id"], "create_issue");
    let blocks: Vec<&str> = view["blocks"].as_array().unwrap().iter().map(|b| b["block_id"].as_str().unwrap()).collect();
    assert_eq!(blocks, ["team", "title", "description", "priority", "assignee", "sync"]);
    let description = view["blocks"][2]["element"]["initial_value"].as_str().unwrap();
    assert!(description.contains("[gift card](https://shop.example/gift)"), "Slack links become Markdown: {description}");
    assert_eq!(view["blocks"][0]["element"]["options"][0]["value"], app.team.as_str());
    assert!(view["blocks"][5]["element"]["initial_options"].is_array(), "sync is on by default");

    // A submission without a title is sent back with an error on the field.
    let mut empty = submission(&app.team);
    empty["view"]["state"]["values"]["title"]["title"]["value"] = json!("  ");
    let (_, out, _) = app.interaction(&empty).await;
    assert_eq!(out["response_action"], "errors");
    assert!(out["errors"]["title"].is_string());

    // Submitted: the issue exists with the form's fields, filed by Ada (her Slack email matches).
    let (status, _, text) = app.interaction(&submission(&app.team)).await;
    assert_eq!((status, text.as_str()), (StatusCode::OK, ""));
    let issue = app.newest_issue();
    assert_eq!(issue["title"], "Checkout fails with gift cards");
    assert_eq!(issue["priority"], 2);
    assert_eq!(issue["team_id"], app.team.as_str());
    assert_eq!(issue["source"], "slack");
    assert_eq!(issue["creator_id"], app.admin.as_str());
    assert!(issue["description"].as_str().unwrap().contains("gift card"));
    let ident = app.identifier(&issue);
    // The message is attached, and the thread is synced.
    let link = app.query(&format!("SELECT source, external_id, url, metadata FROM attachments WHERE issue_id = '{}'", issue["id"].as_str().unwrap()));
    assert_eq!(link[0][0], "slack");
    assert_eq!(link[0][1], "C0SUPPORT/1765229000.000200");
    assert_eq!(link[0][2], "https://acme.slack.com/archives/C0SUPPORT/p1765229000000200");
    assert!(link[0][3].as_str().unwrap().contains("\"synced\":true"));
    assert_eq!(app.query("SELECT channel, thread_ts, synced FROM chat_threads")[0], vec![json!("C0SUPPORT"), json!("1765229000.000200"), json!(1)]);
    // The thread hears about it.
    let posts = app.mock.calls("chat.postMessage");
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].body["thread_ts"], "1765229000.000200");
    assert!(posts[0].body["text"].as_str().unwrap().contains(&format!("<http://tangent.test/issue/{ident}|{ident} Checkout fails with gift cards>")), "{}", posts[0].body);

    // Someone whose Slack account matches nobody files as the connector, under their own name.
    app.mock.clear();
    let jo_issue = file_from_message(&app, "U0JO").await;
    assert_eq!(jo_issue["creator_id"], SLACK_USER_ID);
    assert_eq!(jo_issue["created_as"]["name"], "Jo Requester");
    assert_eq!(jo_issue["created_as"]["icon_url"], "https://avatars.slack-edge.com/jo_72.png");
}

#[tokio::test]
async fn int_09_synced_threads_mirror_both_ways() {
    let app = app().await;
    let issue = file_from_message(&app, "U0ADA").await;
    let id = issue["id"].as_str().unwrap().to_string();
    app.dispatch().await;
    app.mock.clear();

    // A reply in the thread becomes a comment, written for Jo by the connector.
    let (status, _, _) = app.event(&fixture("event_message_reply")).await;
    assert_eq!(status, StatusCode::OK);
    let comments = app.query(&format!("SELECT body, user_id, created_as FROM comments WHERE issue_id = '{id}'"));
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0][0], "It also happens with [store credit](https://shop.example/store-credit).");
    assert_eq!(comments[0][1], SLACK_USER_ID);
    assert!(comments[0][2].as_str().unwrap().contains("Jo Requester"));
    // Slack retries the same event: still one comment.
    app.event(&fixture("event_message_reply")).await;
    assert_eq!(app.query(&format!("SELECT COUNT(*) FROM comments WHERE issue_id = '{id}'"))[0][0], json!(1));
    // That comment is not posted back to the thread it came from.
    app.dispatch().await;
    assert!(app.mock.calls("chat.postMessage").is_empty(), "{:?}", app.mock.all());
    // A reply in an unrelated thread and a bot's own message are ignored.
    app.event(&message_event("Ev0OTHER", "C0SUPPORT", "U0JO", "1765229500.1", Some("1765220000.9"), "unrelated")).await;
    let mut bot = message_event("Ev0BOT", "C0SUPPORT", "U0BOT", "1765229600.1", Some("1765229000.000200"), "from the bot");
    bot["event"]["bot_id"] = json!("B0BOT");
    app.event(&bot).await;
    assert_eq!(app.query(&format!("SELECT COUNT(*) FROM comments WHERE issue_id = '{id}'"))[0][0], json!(1));

    // A comment made in Tangent goes to the thread, under the author's name.
    app.store.mutate(&app.admin, None, &[m("comments", "c-app", "create", json!({"issue_id": id, "body": "Fixed in [the release](https://example.com/r) **today**"}))]).unwrap();
    assert_eq!(app.dispatch().await, 1);
    let posts = app.mock.calls("chat.postMessage");
    assert_eq!(posts[0].body["channel"], "C0SUPPORT");
    assert_eq!(posts[0].body["thread_ts"], "1765229000.000200");
    assert_eq!(posts[0].body["username"], "Ada Admin");
    assert_eq!(posts[0].body["text"], "Fixed in <https://example.com/r|the release> *today*");
    // The posted message is remembered as that comment's mirror; nothing is posted twice.
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_messages WHERE comment_id = 'c-app'")[0][0], json!(1));
    assert_eq!(app.dispatch().await, 0);
}

#[tokio::test]
async fn int_10_close_out_messages() {
    let app = app().await;
    let a = file_from_message(&app, "U0ADA").await;
    let a_id = a["id"].as_str().unwrap().to_string();
    let a_ident = app.identifier(&a);
    app.dispatch().await;
    app.mock.clear();

    // Done: the thread is told once; a later edit says nothing more.
    app.store.mutate(&app.admin, None, &[m("issues", &a_id, "update", json!({"state_id": app.state("Done")}))]).unwrap();
    app.dispatch().await;
    app.store.mutate(&app.admin, None, &[m("issues", &a_id, "update", json!({"title": "Checkout fails with gift cards (fixed)"}))]).unwrap();
    app.dispatch().await;
    let posts = texts(&app.mock.calls("chat.postMessage"));
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(posts[0].contains(&format!("{a_ident} Checkout fails with gift cards")) && posts[0].contains("is done (Done)"), "{posts:?}");
    assert_eq!(app.mock.calls("chat.postMessage")[0].body["thread_ts"], "1765229000.000200");

    // Reopened, then canceled: told again.
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("issues", &a_id, "update", json!({"state_id": app.state("Todo")}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", &a_id, "update", json!({"state_id": app.state("Canceled")}))]).unwrap();
    app.dispatch().await;
    let posts = texts(&app.mock.calls("chat.postMessage"));
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(posts[0].contains("was canceled (Canceled)"), "{posts:?}");

    // B is filed from another message and marked a duplicate of TNG-1.
    app.mock.clear();
    let mut action = fixture("message_action");
    action["message"]["ts"] = json!("1765229900.000900");
    app.interaction(&action).await;
    let mut sub = submission(&app.team);
    sub["view"]["private_metadata"] = json!("{\"channel\":\"C0SUPPORT\",\"ts\":\"1765229900.000900\",\"thread_ts\":\"1765229900.000900\",\"author\":\"U0JO\"}");
    app.interaction(&sub).await;
    let b = app.newest_issue();
    let b_id = b["id"].as_str().unwrap().to_string();
    app.dispatch().await;
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("issue_relations", "rel-dup", "create", json!({"issue_id": b_id, "related_issue_id": "i1", "type": "duplicate"}))]).unwrap();
    app.dispatch().await;
    let posts = app.mock.calls("chat.postMessage");
    assert_eq!(posts.len(), 1, "{:?}", texts(&posts));
    assert_eq!(posts[0].body["thread_ts"], "1765229900.000900");
    assert!(posts[0].body["text"].as_str().unwrap().contains("was marked as a duplicate of <http://tangent.test/issue/TNG-1|TNG-1 Issue 1>"), "{}", posts[0].body);

    // The canonical issue TNG-1 completes: the duplicate's thread hears it.
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("issues", "i1", "update", json!({"state_id": app.state("Done")}))]).unwrap();
    app.dispatch().await;
    let posts = app.mock.calls("chat.postMessage");
    assert_eq!(posts.len(), 1, "{:?}", texts(&posts));
    assert_eq!(posts[0].body["thread_ts"], "1765229900.000900");
    assert!(posts[0].body["text"].as_str().unwrap().contains("TNG-1 Issue 1>, which this issue duplicates, is done (Done)."), "{}", posts[0].body);
}

#[tokio::test]
async fn int_11_link_message_to_existing_issue() {
    let app = app().await;
    let mut action = fixture("message_action");
    action["callback_id"] = json!("link_issue");
    app.interaction(&action).await;
    let view = &app.mock.calls("views.open")[0].body["view"];
    assert_eq!(view["callback_id"], "link_issue");
    assert_eq!(view["blocks"][0]["element"]["type"], "external_select");

    // Search as you type finds the issue by identifier and by words.
    let mut q = fixture("block_suggestion");
    q["value"] = json!("TNG-2");
    let (_, out, _) = app.interaction(&q).await;
    assert_eq!(out["options"][0]["value"], "i2", "{out}");
    assert_eq!(out["options"][0]["text"]["text"], "TNG-2 Issue 2");
    q["value"] = json!("Issue 3");
    let (_, out, _) = app.interaction(&q).await;
    assert!(out["options"].as_array().unwrap().iter().any(|o| o["value"] == "i3"), "{out}");

    // Submitting links the message to TNG-2 as a plain link: no synced thread.
    let sub = json!({
        "type": "view_submission", "team": { "id": WORKSPACE }, "user": { "id": "U0ADA", "team_id": WORKSPACE },
        "view": { "id": "V0LINK", "callback_id": "link_issue", "private_metadata": "{\"channel\":\"C0SUPPORT\",\"ts\":\"1765229000.000200\",\"thread_ts\":\"1765229000.000200\",\"author\":\"U0JO\"}",
          "state": { "values": { "issue": { "issue": { "type": "external_select", "selected_option": { "text": { "type": "plain_text", "text": "TNG-2 Issue 2" }, "value": "i2" } } } } } }
    });
    let (status, _, text) = app.interaction(&sub).await;
    assert_eq!((status, text.as_str()), (StatusCode::OK, ""));
    let link = app.query("SELECT source, external_id, title, subtitle, metadata FROM attachments WHERE issue_id = 'i2'");
    assert_eq!(link.len(), 1);
    assert_eq!(link[0][0], "slack");
    assert_eq!(link[0][2], "Slack message from Jo Requester");
    assert!(link[0][4].as_str().unwrap().contains("\"synced\":false"));
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_threads")[0][0], json!(0));
    let eph = app.mock.calls("chat.postEphemeral");
    assert_eq!(eph[0].body["user"], "U0ADA");
    assert!(eph[0].body["text"].as_str().unwrap().contains("Linked this message to <http://tangent.test/issue/TNG-2|TNG-2 Issue 2>"));
    // Linking again changes nothing (one link per message per issue).
    app.interaction(&sub).await;
    assert_eq!(app.query("SELECT COUNT(*) FROM attachments WHERE issue_id = 'i2'")[0][0], json!(1));
    // Comments on TNG-2 are not posted to that thread.
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("comments", "c2", "create", json!({"issue_id": "i2", "body": "Looking"}))]).unwrap();
    app.dispatch().await;
    assert!(app.mock.calls("chat.postMessage").is_empty());
}

#[tokio::test]
async fn int_12_slack_permalink_is_a_plain_link() {
    let app = app().await;
    // A Slack permalink pasted onto an issue is a link like any other, named after Slack.
    app.store
        .mutate(&app.admin, None, &[m("attachments", "a-perma", "create", json!({"issue_id": "i1", "kind": "link", "title": "Thread about checkout", "url": "https://acme.slack.com/archives/C0SUPPORT/p1765229000000200"}))])
        .unwrap();
    let row = app.query("SELECT source, kind, url FROM attachments WHERE id = 'a-perma'");
    assert_eq!(row[0], vec![json!("slack"), json!("link"), json!("https://acme.slack.com/archives/C0SUPPORT/p1765229000000200")]);
    // Nothing goes back to Slack: no synced thread, no message, even after comments.
    app.store.mutate(&app.admin, None, &[m("comments", "c1", "create", json!({"issue_id": "i1", "body": "Seen"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "i1", "update", json!({"state_id": app.state("Done")}))]).unwrap();
    assert_eq!(app.dispatch().await, 0);
    assert!(app.mock.all().is_empty(), "{:?}", app.mock.all());
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_threads")[0][0], json!(0));
}

#[tokio::test]
async fn int_13_team_channel_notifications() {
    let app = app().await;
    // Channels to pick from come from Slack.
    let (_, ch, _) = app.api("GET", "/api/slack/channels", &app.admin_token, None).await;
    assert!(ch["channels"].as_array().unwrap().iter().any(|c| c["name"] == "eng"));
    // A member who doesn't own the team (nor manage integrations) can't route it.
    app.admins_manage_integrations().await;
    let bo = app.store.create_user("Bo Builder", Some("bo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&app.store, &bo, "member").unwrap();
    let bo_token = app.store.create_token(&bo, "t").unwrap();
    let route = json!({"target_kind": "team", "target_id": app.team, "channel_id": "C0ENG", "channel_name": "#eng"});
    assert_eq!(app.api("POST", "/api/slack/subscriptions", &bo_token, Some(route.clone())).await.0, StatusCode::FORBIDDEN);
    let mut bad = route.clone();
    bad["events"] = json!(["initiative_update"]);
    assert_eq!(app.api("POST", "/api/slack/subscriptions", &app.admin_token, Some(bad)).await.0, StatusCode::BAD_REQUEST);
    // All events by default.
    let (status, out, _) = app.api("POST", "/api/slack/subscriptions", &app.admin_token, Some(route)).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["subscriptions"][0]["events"], json!(["issue_created", "issue_status", "issue_comment", "project_update"]));
    assert_eq!(out["subscriptions"][0]["channel_name"], "eng");
    app.mock.clear();

    app.store.mutate(&app.admin, None, &[m("issues", "i9", "create", json!({"team_id": app.team, "title": "Search is slow", "priority": 1}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "i9", "update", json!({"state_id": app.state("In Progress")}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("comments", "c9", "create", json!({"issue_id": "i9", "body": "Profiling now"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "create", json!({"name": "Faster search", "team_ids": [app.team]}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("project_updates", "u1", "create", json!({"project_id": "p1", "health": "on_track", "body": "Index rebuilt.\nNext: caching."}))]).unwrap();
    app.dispatch().await;
    let posts = app.mock.calls("chat.postMessage");
    assert!(posts.iter().all(|p| p.body["channel"] == "C0ENG" && p.body["thread_ts"].is_null()));
    let t = texts(&posts);
    assert_eq!(t.len(), 4, "{t:?}");
    assert_eq!(t[0], "New issue <http://tangent.test/issue/TNG-4|TNG-4 Search is slow> by Ada Admin · Urgent");
    assert_eq!(t[1], "<http://tangent.test/issue/TNG-4|TNG-4 Search is slow> moved to In Progress by Ada Admin");
    assert_eq!(t[2], "Ada Admin commented on <http://tangent.test/issue/TNG-4|TNG-4 Search is slow>: Profiling now");
    assert!(t[3].starts_with("Project update for <http://tangent.test/project/") && t[3].ends_with("|Faster search> · On track, by Ada Admin: Index rebuilt. Next: caching."), "{}", t[3]);

    // Only the events picked: a status change is not posted any more.
    let only_new = json!({"target_kind": "team", "target_id": app.team, "channel_id": "C0ENG", "events": ["issue_created"]});
    app.api("POST", "/api/slack/subscriptions", &app.admin_token, Some(only_new)).await;
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("issues", "i9", "update", json!({"state_id": app.state("Done")}))]).unwrap();
    app.dispatch().await;
    assert!(app.mock.calls("chat.postMessage").is_empty());
    // Removing the route.
    let (_, list, _) = app.api("GET", &format!("/api/slack/subscriptions?target_kind=team&target_id={}", app.team), &app.admin_token, None).await;
    let id = list["subscriptions"][0]["id"].as_str().unwrap();
    assert_eq!(app.api("DELETE", &format!("/api/slack/subscriptions/{id}"), &app.admin_token, None).await.0, StatusCode::NO_CONTENT);
    app.store.mutate(&app.admin, None, &[m("issues", "i10", "create", json!({"team_id": app.team, "title": "Quiet"}))]).unwrap();
    app.dispatch().await;
    assert!(app.mock.calls("chat.postMessage").is_empty());
}

#[tokio::test]
async fn int_14_project_and_initiative_bell_routing() {
    let app = app().await;
    app.admins_manage_integrations().await;
    app.enable_initiatives().await;
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "create", json!({"name": "Mobile launch", "team_ids": [app.team]}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("initiatives", "n1", "create", json!({"name": "Grow mobile"}))]).unwrap();
    // A member who can see the project routes its bell to #launch: updates and new issues only.
    let bo = app.store.create_user("Bo Builder", Some("bo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&app.store, &bo, "member").unwrap();
    let bo_token = app.store.create_token(&bo, "t").unwrap();
    let (status, out, _) = app
        .api("POST", "/api/slack/subscriptions", &bo_token, Some(json!({"target_kind": "project", "target_id": "p1", "channel_id": "C0LAUNCH", "channel_name": "launch", "events": ["project_update", "issue_created", "project_status"]})))
        .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["subscriptions"][0]["target_name"], "Mobile launch");
    let (status, _, _) = app.api("POST", "/api/slack/subscriptions", &bo_token, Some(json!({"target_kind": "initiative", "target_id": "n1", "channel_id": "C0LAUNCH", "events": ["initiative_update", "project_added", "initiative_status"]}))).await;
    assert_eq!(status, StatusCode::OK);
    app.mock.clear();

    app.store.mutate(&app.admin, None, &[m("issues", "i7", "create", json!({"team_id": app.team, "title": "App store screenshots", "project_id": "p1"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "i7", "update", json!({"state_id": app.state("Done")}))]).unwrap(); // not picked
    app.store.mutate(&app.admin, None, &[m("issues", "i8", "create", json!({"team_id": app.team, "title": "Not in the project"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("project_updates", "u1", "create", json!({"project_id": "p1", "health": "at_risk", "body": "Review is slow."}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "update", json!({"status": "completed"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("initiative_projects", "ip1", "create", json!({"initiative_id": "n1", "project_id": "p1"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("initiative_updates", "nu1", "create", json!({"initiative_id": "n1", "health": "on_track", "body": "Launched in two markets."}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("initiatives", "n1", "update", json!({"status": "done"}))]).unwrap();
    app.dispatch().await;
    let t = texts(&app.mock.calls("chat.postMessage"));
    assert_eq!(t.len(), 6, "{t:?}");
    assert_eq!(t[0], "New issue <http://tangent.test/issue/TNG-4|TNG-4 App store screenshots> by Ada Admin");
    assert!(t[1].starts_with("Project update for <http://tangent.test/project/") && t[1].contains("|Mobile launch> · At risk, by Ada Admin: Review is slow."), "{}", t[1]);
    assert!(t[2].contains("|Mobile launch> is now completed, by Ada Admin"), "{}", t[2]);
    assert!(t[3].contains("|Mobile launch> was added to <http://tangent.test/initiative/") && t[3].ends_with("|Grow mobile> by Ada Admin"), "{}", t[3]);
    assert!(t[4].starts_with("Initiative update for <http://tangent.test/initiative/") && t[4].ends_with("by Ada Admin: Launched in two markets."), "{}", t[4]);
    assert!(t[5].contains("|Grow mobile> is now done, by Ada Admin"), "{}", t[5]);
    assert!(app.mock.calls("chat.postMessage").iter().all(|p| p.body["channel"] == "C0LAUNCH"));
}

#[tokio::test]
async fn int_15_personal_notifications_as_dms() {
    let app = app().await;
    let bo = app.store.create_user("Bo Builder", Some("bo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&app.store, &bo, "member").unwrap();
    let bo_token = app.store.create_token(&bo, "t").unwrap();
    // Bo hasn't linked Slack: no DMs for him.
    assert_eq!(app.api("PATCH", "/api/slack/me", &bo_token, Some(json!({"dm": true}))).await.0, StatusCode::CONFLICT);
    // Bo links his account through Slack, then Ada (linked at install) turns DMs on.
    let (_, start, _) = app.api("POST", "/api/slack/connect", &bo_token, None).await;
    let url = start["url"].as_str().unwrap();
    assert!(url.contains("user_scope=users%3Aread") && !url.contains("&scope="), "{url}");
    let (status, me, _) = app.api("PATCH", "/api/slack/me", &app.admin_token, Some(json!({"dm": true}))).await;
    assert_eq!((status, &me["me"]["dm"]), (StatusCode::OK, &json!(true)), "{me}");
    app.mock.clear();

    // Bo assigns Ada, mentions her and comments: each inbox item is a DM to Ada's Slack account.
    app.store.mutate(&bo, None, &[m("issues", "i1", "update", json!({"assignee_id": app.admin}))]).unwrap();
    app.store.mutate(&bo, None, &[m("comments", "cb", "create", json!({"issue_id": "i1", "body": format!("[@Ada Admin](tangent://user/{}) can you check?", app.admin)}))]).unwrap();
    app.store.mutate(&bo, None, &[m("issues", "i1", "update", json!({"state_id": app.state("In Progress")}))]).unwrap();
    app.dispatch().await;
    let dms = app.mock.calls("chat.postMessage");
    assert!(dms.iter().all(|d| d.body["channel"] == "U0ADA"), "{dms:?}");
    let t = texts(&dms);
    assert_eq!(t, vec![
        "Bo Builder assigned you <http://tangent.test/issue/TNG-1|TNG-1 Issue 1>".to_string(),
        "Bo Builder mentioned you on <http://tangent.test/issue/TNG-1|TNG-1 Issue 1>: @Ada Admin can you check?".to_string(),
        "Bo Builder moved <http://tangent.test/issue/TNG-1|TNG-1 Issue 1> to In Progress".to_string(),
    ]);
    // The inbox still has them: DMs mirror it, they don't replace it.
    assert_eq!(app.query(&format!("SELECT COUNT(*) FROM notifications WHERE user_id = '{}'", app.admin))[0][0], json!(3));
    // Turned off: nothing more.
    app.api("PATCH", "/api/slack/me", &app.admin_token, Some(json!({"dm": false}))).await;
    app.mock.clear();
    app.store.mutate(&bo, None, &[m("issues", "i1", "update", json!({"state_id": app.state("Done")}))]).unwrap();
    app.dispatch().await;
    assert!(app.mock.calls("chat.postMessage").is_empty());
}

#[tokio::test]
async fn int_18_unfurls_public_only_with_off_switch() {
    let app = app().await;
    let shared = |url: &str, id: &str| {
        let mut v = fixture("event_link_shared");
        v["event"]["links"][0]["url"] = json!(url);
        v["event_id"] = json!(id);
        v
    };
    app.store.mutate(&app.admin, None, &[m("issues", "i1", "update", json!({"description": "Login fails on Safari.\nMore detail.", "priority": 2, "assignee_id": app.admin}))]).unwrap();
    // A public team's issue unfurls, keyed by the exact URL Slack sent.
    app.event(&shared("http://tangent.test/issue/TNG-1/login-fails", "Ev1")).await;
    let call = &app.mock.calls("chat.unfurl")[0];
    assert_eq!(call.body["channel"], "C0ENG");
    assert_eq!(call.body["ts"], "1765229300.000500");
    let card = call.body["unfurls"]["http://tangent.test/issue/TNG-1/login-fails"].to_string();
    assert!(card.contains("TNG-1 Issue 1") && card.contains("Login fails on Safari.") && card.contains("Priority: *High*") && card.contains("Assignee: *Ada Admin*"), "{card}");
    // Projects and initiatives too.
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "create", json!({"name": "Mobile launch", "team_ids": [app.team]}))]).unwrap();
    app.event(&shared("http://tangent.test/project/p1", "Ev2")).await;
    assert!(app.mock.calls("chat.unfurl")[1].body["unfurls"].to_string().contains("Mobile launch"));
    // A page in the public team previews; a personal page doesn't. Initiatives preview too.
    app.store.mutate(&app.admin, None, &[m("documents", "d-team", "create", json!({"title": "Release checklist", "team_id": app.team, "body": "Steps before tagging."}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("documents", "d-mine", "create", json!({"title": "My notes"}))]).unwrap();
    app.enable_initiatives().await;
    app.store.mutate(&app.admin, None, &[m("initiatives", "n1", "create", json!({"name": "Grow mobile"}))]).unwrap();
    app.event(&shared("http://tangent.test/document/d-team", "Ev2d")).await;
    app.event(&shared("http://tangent.test/initiative/n1", "Ev2i")).await;
    let cards = app.mock.calls("chat.unfurl");
    assert!(cards[2].body["unfurls"].to_string().contains("Release checklist") && cards[2].body["unfurls"].to_string().contains("Steps before tagging."), "{}", cards[2].body);
    assert!(cards[3].body["unfurls"].to_string().contains("Grow mobile"), "{}", cards[3].body);
    app.mock.clear();
    app.event(&shared("http://tangent.test/document/d-mine", "Ev2m")).await;
    assert!(app.mock.calls("chat.unfurl").is_empty(), "a personal page never unfurls");
    // Another host is not ours; a private team's issue never unfurls.
    app.mock.clear();
    app.event(&shared("http://elsewhere.test/issue/TNG-1", "Ev3")).await;
    let (sec, _) = tangent_server::seed::create_team(&app.store, &app.admin, "SEC", "Security", "#f00").unwrap();
    app.store.mutate(&app.admin, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "s1", "create", json!({"team_id": sec, "title": "Secret incident"}))]).unwrap();
    app.event(&shared("http://tangent.test/issue/SEC-1", "Ev4")).await;
    assert!(app.mock.calls("chat.unfurl").is_empty());
    // Members still get their own preview in the app.
    let (status, p, _) = app.api("GET", "/api/link-preview?url=http%3A%2F%2Ftangent.test%2Fissue%2FSEC-1", &app.admin_token, None).await;
    assert_eq!((status, p["title"].as_str()), (StatusCode::OK, Some("SEC-1 Secret incident")));
    // The off switch.
    let (_, status, _) = app.api("PATCH", "/api/slack/settings", &app.admin_token, Some(json!({"unfurls": false}))).await;
    assert_eq!(status["install"]["unfurls"], false);
    app.event(&shared("http://tangent.test/issue/TNG-1", "Ev5")).await;
    assert!(app.mock.calls("chat.unfurl").is_empty());
}

/// A saved view that is not shared is its owner's alone: a channel never gets its card, even in a
/// public team, while a shared view in the same team unfurls.
#[tokio::test]
async fn int_18_personal_views_never_unfurl() {
    let app = app().await;
    let shared = |url: &str, id: &str| {
        let mut v = fixture("event_link_shared");
        v["event"]["links"][0]["url"] = json!(url);
        v["event_id"] = json!(id);
        v
    };
    let view = |id: &str, name: &str, shared: bool| m("views", id, "create", json!({"name": name, "shared": shared, "team_id": app.team, "owner_id": app.admin, "filters": {"match": "all", "conditions": []}, "display": {}}));
    app.store.mutate(&app.admin, None, &[view("v-own", "Ada's triage", false), view("v-team", "Team bugs", true)]).unwrap();
    app.event(&shared("http://tangent.test/view/v-own", "EvV1")).await;
    assert!(app.mock.calls("chat.unfurl").is_empty(), "someone's unshared view never unfurls");
    app.event(&shared("http://tangent.test/view/v-team", "EvV2")).await;
    assert!(app.mock.calls("chat.unfurl")[0].body["unfurls"].to_string().contains("Team bugs"));
    // Its owner still gets the preview in the app.
    let (status, p, _) = app.api("GET", "/api/link-preview?url=http%3A%2F%2Ftangent.test%2Fview%2Fv-own", &app.admin_token, None).await;
    assert_eq!((status, p["title"].as_str()), (StatusCode::OK, Some("Ada's triage")));
}

#[tokio::test]
async fn int_03_mention_bot_files_links_and_asks() {
    let app = app().await;
    // `file TNG <title>` files in TNG with a synced thread and answers in the thread.
    app.event(&fixture("event_app_mention")).await;
    let issue = app.newest_issue();
    assert_eq!(issue["title"], "Printer on floor 3 jams on duplex");
    assert_eq!(issue["creator_id"], app.admin.as_str());
    assert_eq!(issue["source"], "slack");
    let ident = app.identifier(&issue);
    let posts = app.mock.calls("chat.postMessage");
    assert_eq!(posts[0].body["channel"], "C0OPS");
    assert_eq!(posts[0].body["thread_ts"], "1765229200.000400");
    assert!(posts[0].body["text"].as_str().unwrap().starts_with(&format!("Filed <http://tangent.test/issue/{ident}|{ident} Printer on floor 3 jams on duplex>")));
    assert_eq!(app.query("SELECT synced FROM chat_threads WHERE channel = 'C0OPS'")[0][0], json!(1));

    // `link TNG-2` in a thread attaches the thread to that issue without syncing it.
    app.mock.clear();
    app.event(&mention_event("Ev0L", "C0OPS", "U0ADA", "1765229210.1", Some("1765229100.5"), "link TNG-2")).await;
    let link = app.query("SELECT external_id, metadata FROM attachments WHERE issue_id = 'i2' AND source = 'slack'");
    assert_eq!(link[0][0], "C0OPS/1765229100.5");
    assert!(link[0][1].as_str().unwrap().contains("\"synced\":false"));
    assert!(texts(&app.mock.calls("chat.postMessage"))[0].contains("Linked this thread to <http://tangent.test/issue/TNG-2|TNG-2 Issue 2>"));

    // A question goes to the agent (here no AI provider is connected, so Ada is told why), in
    // a message only she sees. `int_03_questions_go_to_the_agent_as_the_linked_person` has more.
    app.mock.clear();
    app.event(&mention_event("Ev0Q", "C0OPS", "U0ADA", "1765229220.1", None, "what is blocking the release?")).await;
    assert!(app.mock.calls("chat.postMessage").is_empty());
    let private = app.mock.calls("chat.postEphemeral");
    assert_eq!((private[0].body["channel"].as_str(), private[0].body["user"].as_str()), (Some("C0OPS"), Some("U0ADA")));
    assert!(texts(&private)[0].contains("No AI provider is connected"), "{private:?}");
    app.mock.clear();
    app.event(&mention_event("Ev0H", "C0OPS", "U0ADA", "1765229230.1", None, "help")).await;
    assert_eq!(texts(&app.mock.calls("chat.postMessage")), vec![HELP.to_string()]);
    // Unknown team key: falls back to the first team, title kept whole.
    app.event(&mention_event("Ev0F", "C0OPS", "U0JO", "1765229240.1", None, "file Badge printer offline")).await;
    let jo = app.newest_issue();
    assert_eq!(jo["title"], "Badge printer offline");
    assert_eq!(jo["created_as"]["name"], "Jo Requester");
}


// ---- wave 8 verifier defects ---------------------------------------------------------------------

/// A private team SEC (Ada is in it) and Bo, a member who is in TNG only.
async fn private_team(app: &App) -> (String, String, String) {
    let (sec, _) = tangent_server::seed::create_team(&app.store, &app.admin, "SEC", "Security", "#000").unwrap();
    app.store.mutate(&app.admin, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    let bo = app.store.create_user("Bo Builder", Some("bo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&app.store, &bo, "member").unwrap();
    app.store.mutate(&app.admin, None, &[m("team_members", "bo-tng", "create", json!({"team_id": app.team, "user_id": bo}))]).unwrap();
    let bo_token = app.store.create_token(&bo, "t").unwrap();
    (sec, bo, bo_token)
}

/// A project route only carries issues and comments from public teams and from private teams
/// its creator is in, checked when the message is sent; an initiative route likewise only
/// names projects its creator can see.
#[tokio::test]
async fn project_routes_never_carry_private_team_news_the_creator_cannot_see() {
    let app = app().await;
    app.enable_initiatives().await;
    let (sec, bo, bo_token) = private_team(&app).await;
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "create", json!({"name": "Launch", "team_ids": [app.team, sec]}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("projects", "p2", "create", json!({"name": "Pen test", "team_ids": [sec]}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("initiatives", "n1", "create", json!({"name": "Ship it"}))]).unwrap();
    let route = json!({"target_kind": "project", "target_id": "p1", "channel_id": "C0LAUNCH", "events": ["issue_created", "issue_status", "issue_comment"]});
    assert_eq!(app.api("POST", "/api/slack/subscriptions", &bo_token, Some(route)).await.0, StatusCode::OK);
    let route = json!({"target_kind": "initiative", "target_id": "n1", "channel_id": "C0LAUNCH", "events": ["project_added"]});
    assert_eq!(app.api("POST", "/api/slack/subscriptions", &bo_token, Some(route)).await.0, StatusCode::OK);
    app.dispatch().await;
    app.mock.clear();

    app.store.mutate(&app.admin, None, &[m("issues", "pub", "create", json!({"team_id": app.team, "title": "Public launch work", "project_id": "p1"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "sec1", "create", json!({"team_id": sec, "title": "Embargoed CVE", "project_id": "p1"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("comments", "csec", "create", json!({"issue_id": "sec1", "body": "Exploit details"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "sec1", "update", json!({"state_id": app.query(&format!("SELECT id FROM workflow_states WHERE team_id = '{sec}' AND name = 'In Progress'"))[0][0].as_str().unwrap()}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("initiative_projects", "ip2", "create", json!({"initiative_id": "n1", "project_id": "p2"}))]).unwrap();
    app.dispatch().await;
    let t = texts(&app.mock.calls("chat.postMessage"));
    assert_eq!(t.len(), 1, "only the public team's issue: {t:?}");
    assert!(t[0].contains("Public launch work"), "{t:?}");
    assert!(!t.iter().any(|x| x.contains("Embargoed") || x.contains("Exploit") || x.contains("Pen test")), "{t:?}");

    // Bo joins SEC: the route now carries SEC's news (checked at send time)…
    app.store.mutate(&app.admin, None, &[m("team_members", "bo-sec", "create", json!({"team_id": sec, "user_id": bo}))]).unwrap();
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("comments", "csec2", "create", json!({"issue_id": "sec1", "body": "Patched"}))]).unwrap();
    app.dispatch().await;
    assert_eq!(texts(&app.mock.calls("chat.postMessage")).len(), 1);
    // …and stops again when Bo leaves.
    app.store.mutate(&app.admin, None, &[m("team_members", "bo-sec", "delete", json!({}))]).unwrap();
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("comments", "csec3", "create", json!({"issue_id": "sec1", "body": "Disclosed"}))]).unwrap();
    app.dispatch().await;
    assert!(app.mock.calls("chat.postMessage").is_empty());
}

/// Settings list Asks channels (and their team names) only for teams the caller can see.
#[tokio::test]
async fn slack_settings_hide_asks_channels_of_private_teams() {
    let app = app().await;
    let (sec, _, bo_token) = private_team(&app).await;
    for (channel, team) in [("C0HELP", app.team.clone()), ("C0SECOPS", sec.clone())] {
        let (s, out, _) = app.api("POST", "/api/slack/asks", &app.admin_token, Some(json!({"channel_id": channel, "team_id": team}))).await;
        assert_eq!(s, StatusCode::OK, "{out}");
    }
    let (_, ada, _) = app.api("GET", "/api/slack", &app.admin_token, None).await;
    assert_eq!(ada["asks"].as_array().unwrap().len(), 2);
    let (_, bo, text) = app.api("GET", "/api/slack", &bo_token, None).await;
    let asks = bo["asks"].as_array().unwrap();
    assert_eq!(asks.len(), 1, "{bo}");
    assert_eq!(asks[0]["team_key"], "TNG");
    assert!(!text.contains("Security") && !text.contains("C0SECOPS"), "{text}");
}

/// The Create issue form lists assignees only for a Slack person linked to Tangent, and only
/// the members of the team it starts on; outsiders get no list, and a submitted assignee must
/// be in the chosen team.
#[tokio::test]
async fn create_issue_form_names_only_the_teams_members_and_only_to_linked_people() {
    let app = app().await;
    let (_, bo, _) = private_team(&app).await;
    let cy = app.store.create_user("Cy Elsewhere", Some("cy@example.com"), "#333").unwrap();
    tangent_server::auth::set_role(&app.store, &cy, "member").unwrap();
    app.store.with_conn(|c| c.execute("DELETE FROM team_members WHERE user_id = ?1", [&cy])).unwrap();

    // Jo is nobody in Tangent: no assignee field at all.
    let mut action = fixture("message_action");
    action["user"]["id"] = json!("U0JO");
    app.interaction(&action).await;
    let view = &app.mock.calls("views.open")[0].body["view"];
    let blocks: Vec<&str> = view["blocks"].as_array().unwrap().iter().map(|b| b["block_id"].as_str().unwrap()).collect();
    assert_eq!(blocks, ["team", "title", "description", "priority", "sync"], "{view}");
    assert!(!view.to_string().contains("Ada Admin") && !view.to_string().contains("Cy Elsewhere"));

    // Ada is linked: the form starts on Security (first by name), so its members only; Bo
    // (TNG) and Cy (no team) are not named.
    app.mock.clear();
    app.interaction(&fixture("message_action")).await;
    let view = &app.mock.calls("views.open")[0].body["view"];
    assert_eq!(view["blocks"][0]["element"]["initial_option"]["text"]["text"], "Security (SEC)");
    let assignee = view["blocks"].as_array().unwrap().iter().find(|b| b["block_id"] == "assignee").unwrap();
    let names: Vec<&str> = assignee["element"]["options"].as_array().unwrap().iter().map(|o| o["text"]["text"].as_str().unwrap()).collect();
    assert_eq!(names, ["Unassigned", "Ada Admin"], "{assignee}");

    // Someone outside the chosen team can't be submitted as the assignee.
    let mut sub = submission(&app.team);
    sub["view"]["state"]["values"]["assignee"]["assignee"]["selected_option"]["value"] = json!(cy);
    let (_, out, _) = app.interaction(&sub).await;
    assert_eq!(out["response_action"], "errors", "{out}");
    assert!(out["errors"]["assignee"].is_string());
    sub["view"]["state"]["values"]["assignee"]["assignee"]["selected_option"]["value"] = json!(bo);
    let (_, out, text) = app.interaction(&sub).await;
    assert!(text.is_empty(), "{out}");
    assert_eq!(app.newest_issue()["assignee_id"], bo.as_str());
}

/// Slack's callbacks answer before any Web API call returns (Slack waits 3 seconds); the work
/// runs after, and a failure is told to the person as a message only they see.
#[tokio::test]
async fn callbacks_answer_before_slack_api_calls_and_report_failures() {
    let app = app().await;
    app.api("POST", "/api/slack/asks", &app.admin_token, Some(json!({"channel_id": "C0HELP", "team_id": "TNG"}))).await;
    *app.mock.state.delay.lock().unwrap() = Some(std::time::Duration::from_millis(1500));
    let raw = |req| async { tower::ServiceExt::oneshot(app.router.clone(), req).await.unwrap() };

    // An Asks message: users.info, chat.getPermalink and chat.postMessage all wait 1.5 s each.
    let ask = message_event("EvSlow1", "C0HELP", "U0JO", "1765231000.000100", None, "Laptop won't boot");
    let started = std::time::Instant::now();
    let res = raw(app.signed_with("/api/slack/events", "application/json", ask.to_string().into_bytes(), SECRET, app.now_secs())).await;
    let took = started.elapsed();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(took < std::time::Duration::from_millis(1000), "answered after {took:?}");
    app.config.slack.tasks.settle().await;
    assert_eq!(app.newest_issue()["title"], "Laptop won't boot", "the work still happened");
    assert_eq!(app.mock.calls("chat.postMessage").len(), 1);

    // A message action: the form opens after the answer.
    app.mock.clear();
    let started = std::time::Instant::now();
    let form = serde_urlencoded::to_string([("payload", fixture("message_action").to_string())]).unwrap();
    let res = raw(app.signed_with("/api/slack/interactions", "application/x-www-form-urlencoded", form.into_bytes(), SECRET, app.now_secs())).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(started.elapsed() < std::time::Duration::from_millis(1000), "answered after {:?}", started.elapsed());
    app.config.slack.tasks.settle().await;
    assert_eq!(app.mock.calls("views.open").len(), 1);

    // A submission is checked from the database at once, and filed after the answer.
    app.mock.clear();
    let started = std::time::Instant::now();
    let form = serde_urlencoded::to_string([("payload", submission(&app.team).to_string())]).unwrap();
    let res = raw(app.signed_with("/api/slack/interactions", "application/x-www-form-urlencoded", form.into_bytes(), SECRET, app.now_secs())).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(started.elapsed() < std::time::Duration::from_millis(1000), "answered after {:?}", started.elapsed());
    app.config.slack.tasks.settle().await;
    assert_eq!(app.newest_issue()["title"], "Checkout fails with gift cards");

    // A failure after the answer reaches the person as an ephemeral message.
    *app.mock.state.delay.lock().unwrap() = None;
    app.mock.state.failing.lock().unwrap().push("chat.postMessage".into());
    app.mock.clear();
    app.event(&mention_event("EvFail", "C0OPS", "U0ADA", "1765231100.1", None, "file Broken printer")).await;
    let eph = app.mock.calls("chat.postEphemeral");
    assert_eq!(eph.len(), 1, "{:?}", app.mock.all());
    assert_eq!((eph[0].body["channel"].as_str(), eph[0].body["user"].as_str()), (Some("C0OPS"), Some("U0ADA")));
    assert!(eph[0].body["text"].as_str().unwrap().starts_with("Tangent couldn't do that"), "{}", eph[0].body);
}

/// Delivered event ids are forgotten after a week (the server tick).
#[tokio::test]
async fn seen_event_ids_are_pruned_after_a_week() {
    let app = app().await;
    let t0 = 1_796_731_200_000_i64;
    app.store.set_now(Some(t0));
    app.event(&message_event("EvOld", "C0ENG", "U0JO", "1765232000.1", None, "chatter")).await;
    app.store.set_now(Some(t0 + 6 * 86_400_000));
    app.event(&message_event("EvNew", "C0ENG", "U0JO", "1765232001.1", None, "chatter")).await;
    app.store.set_now(Some(t0 + 7 * 86_400_000 + 60_000));
    app.store.tick().unwrap();
    let left: Vec<String> = app.query("SELECT event_id FROM chat_seen_events ORDER BY event_id").into_iter().map(|r| r[0].as_str().unwrap().to_string()).collect();
    assert_eq!(left, ["EvNew"]);
}

// ---- wave 8, still open: several installs, channel names, a slow Slack -----------------------------

/// A second Slack workspace, Beta (T0BETA, its own bot token), installed by Ada as U0ADAB.
async fn install_beta(app: &App) {
    *app.mock.state.oauth.lock().unwrap() = Some(json!({
        "access_token": "xoxb-beta-token", "bot_user_id": "U0BOTB",
        "team": { "id": "T0BETA", "name": "Beta" }, "authed_user": { "id": "U0ADAB" },
    }));
    app.install().await;
    *app.mock.state.oauth.lock().unwrap() = None;
    app.mock.clear();
}

/// Settings calls act on the install they name (`workspace_id`), the first for older apps;
/// `GET /api/slack` lists every install with my own link in each; routes and Asks channels
/// belong to one install and are used only there.
#[tokio::test]
async fn several_installs_each_act_on_the_named_workspace() {
    let app = app().await;
    install_beta(&app).await;
    const ACME_TOKEN: &str = "xoxb-acme-token";

    let (_, st, _) = app.api("GET", "/api/slack", &app.admin_token, None).await;
    let ids: Vec<&str> = st["installs"].as_array().unwrap().iter().map(|i| i["workspace_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["T0ACME", "T0BETA"], "{st}");
    assert_eq!(st["install"]["workspace_id"], "T0ACME", "older apps still get the first");
    assert_eq!(st["installs"][1]["workspace_name"], "Beta");
    assert_eq!(st["installs"][0]["me"]["external_user_id"], "U0ADA");
    assert_eq!(st["installs"][1]["me"]["external_user_id"], "U0ADAB");
    assert_eq!(st["me"]["external_user_id"], "U0ADA");

    // Channels come from the named workspace, with its own token; none named is the first.
    app.api("GET", "/api/slack/channels?workspace_id=T0BETA", &app.admin_token, None).await;
    app.api("GET", "/api/slack/channels", &app.admin_token, None).await;
    let lists = app.mock.calls("conversations.list");
    assert_eq!(lists.iter().map(|c| c.token.as_deref().unwrap()).collect::<Vec<_>>(), ["xoxb-beta-token", ACME_TOKEN]);
    assert_eq!(app.api("GET", "/api/slack/channels?workspace_id=T0NOPE", &app.admin_token, None).await.0, StatusCode::NOT_FOUND);

    // A route in Beta posts with Beta's token.
    let route = json!({"target_kind": "team", "target_id": app.team, "channel_id": "C0BETAENG", "channel_name": "beta-eng", "events": ["issue_created"], "workspace_id": "T0BETA"});
    let (s, out, _) = app.api("POST", "/api/slack/subscriptions", &app.admin_token, Some(route)).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["subscriptions"][0]["workspace_id"], "T0BETA");
    app.dispatch().await;
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("issues", "beta-1", "create", json!({"team_id": app.team, "title": "Heard in Beta"}))]).unwrap();
    app.dispatch().await;
    let posts = app.mock.calls("chat.postMessage");
    assert_eq!(posts.len(), 1, "{:?}", texts(&posts));
    assert_eq!((posts[0].body["channel"].as_str(), posts[0].token.as_deref()), (Some("C0BETAENG"), Some("xoxb-beta-token")));

    // An Asks channel in Beta files only from Beta's messages, and its row says so.
    let (s, out, _) = app.api("POST", "/api/slack/asks", &app.admin_token, Some(json!({"channel_id": "C0ASKB", "team_id": "TNG", "workspace_id": "T0BETA"}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["asks"][0]["workspace_id"], "T0BETA", "{out}");
    let before = app.query("SELECT COUNT(*) FROM issues")[0][0].clone();
    app.event(&message_event("EvAcmeAsk", "C0ASKB", "U0JO", "1765240000.1", None, "Wrong workspace")).await;
    assert_eq!(app.query("SELECT COUNT(*) FROM issues")[0][0], before, "a channel id from another workspace files nothing");
    let mut beta = message_event("EvBetaAsk", "C0ASKB", "U0JO", "1765240001.1", None, "Printer in Beta");
    beta["team_id"] = json!("T0BETA");
    app.event(&beta).await;
    assert_eq!(app.newest_issue()["title"], "Printer in Beta");

    // Unfurls, DMs and the personal link change in the named workspace only.
    let (_, st, _) = app.api("PATCH", "/api/slack/settings", &app.admin_token, Some(json!({"unfurls": false, "workspace_id": "T0BETA"}))).await;
    assert_eq!((st["installs"][0]["unfurls"].as_bool(), st["installs"][1]["unfurls"].as_bool()), (Some(true), Some(false)), "{st}");
    let (_, st, _) = app.api("PATCH", "/api/slack/me", &app.admin_token, Some(json!({"dm": true, "workspace_id": "T0BETA"}))).await;
    assert_eq!((st["installs"][0]["me"]["dm"].as_bool(), st["installs"][1]["me"]["dm"].as_bool()), (Some(false), Some(true)), "{st}");
    assert_eq!(app.api("DELETE", "/api/slack/me?workspace_id=T0BETA", &app.admin_token, None).await.0, StatusCode::NO_CONTENT);
    let (_, st, _) = app.api("GET", "/api/slack", &app.admin_token, None).await;
    assert_eq!((st["installs"][0]["me"]["linked"].as_bool(), st["installs"][1]["me"]["linked"].as_bool()), (Some(true), Some(false)), "{st}");

    // Re-authorizing names the workspace to Slack; disconnecting removes only that one.
    let (_, start, _) = app.api("POST", "/api/slack/install", &app.admin_token, Some(json!({"workspace_id": "T0BETA"}))).await;
    assert_eq!(start["reauthorize"], true);
    assert!(start["url"].as_str().unwrap().contains("team=T0BETA"), "{start}");
    assert_eq!(app.api("DELETE", "/api/slack/install?workspace_id=T0BETA", &app.admin_token, None).await.0, StatusCode::NO_CONTENT);
    let (_, st, _) = app.api("GET", "/api/slack", &app.admin_token, None).await;
    let ids: Vec<&str> = st["installs"].as_array().unwrap().iter().map(|i| i["workspace_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["T0ACME"]);
}

/// Slack link attachments carry the channel's name when it is known: from the message action,
/// else from one `conversations.info` lookup, remembered after.
#[tokio::test]
async fn slack_links_carry_the_channel_name() {
    let app = app().await;
    let issue = file_from_message(&app, "U0ADA").await;
    let meta = app.query(&format!("SELECT metadata FROM attachments WHERE issue_id = '{}'", issue["id"].as_str().unwrap()));
    let meta: Value = serde_json::from_str(meta[0][0].as_str().unwrap()).unwrap();
    assert_eq!(meta["channel_name"], "support", "{meta}");
    assert!(app.mock.calls("conversations.info").is_empty(), "the action said the name");

    // An Asks message carries no name: Slack is asked once.
    app.api("POST", "/api/slack/asks", &app.admin_token, Some(json!({"channel_id": "C0HELP", "team_id": "TNG"}))).await;
    app.event(&message_event("EvName1", "C0HELP", "U0JO", "1765241000.1", None, "VPN is down")).await;
    app.event(&message_event("EvName2", "C0HELP", "U0JO", "1765241001.1", None, "Wifi is down")).await;
    let names = app.query("SELECT json_extract(a.metadata, '$.channel_name') FROM attachments a JOIN issues i ON i.id = a.issue_id WHERE i.title IN ('VPN is down', 'Wifi is down')");
    assert_eq!(names, vec![vec![json!("help-desk")], vec![json!("help-desk")]]);
    assert_eq!(app.mock.calls("conversations.info").len(), 1, "remembered after the first lookup");
}

/// A slow Slack can't expire the create-issue form: it opens right away from the database
/// (Slack's trigger_id lasts 3 seconds), and the person lookup fills it in afterwards.
#[tokio::test]
async fn a_slow_slack_cannot_expire_the_create_issue_form() {
    let app = app().await;
    let bo = app.store.create_user("Bo Builder", Some("bo@example.com"), "#222").unwrap();
    app.store.mutate(&app.admin, None, &[m("team_members", "bo-tng", "create", json!({"team_id": app.team, "user_id": bo}))]).unwrap();
    app.mock.state.slow.lock().unwrap().insert("users.info".into(), std::time::Duration::from_millis(3500));

    // Bo isn't linked yet; Slack's users.info (slow) will match him by email.
    let mut action = fixture("message_action");
    action["user"]["id"] = json!("U0BO");
    let sent = std::time::Instant::now();
    app.interaction(&action).await;
    let open = &app.mock.calls("views.open")[0];
    assert!(open.at.duration_since(sent) < std::time::Duration::from_millis(1000), "views.open after {:?}", open.at.duration_since(sent));
    let blocks = |v: &Value| v["blocks"].as_array().unwrap().iter().map(|b| b["block_id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(blocks(&open.body["view"]), ["team", "title", "description", "priority", "sync"], "opened before the lookup");
    let info = &app.mock.calls("users.info")[0];
    assert!(info.at >= open.at, "the lookup ran after the form opened");
    // The lookup matched Bo: the open form gains the assignee list.
    let update = &app.mock.calls("views.update")[0];
    assert_eq!(update.body["view_id"], "V0OPENED");
    assert_eq!(blocks(&update.body["view"]), ["team", "title", "description", "priority", "assignee", "sync"]);

    // Someone nobody knows: the form opens at once and stays as it is.
    app.mock.clear();
    let mut action = fixture("message_action");
    action["user"]["id"] = json!("U0JO");
    let sent = std::time::Instant::now();
    app.interaction(&action).await;
    assert!(app.mock.calls("views.open")[0].at.duration_since(sent) < std::time::Duration::from_millis(1000));
    assert!(app.mock.calls("views.update").is_empty());
}


// ---- wave 9: the agent in Slack (INT-03, AI-13), `/tangent`, and Slack's notification groups ------------

/// A model speaking the Anthropic Messages shape: scripted replies in order ("Done." after), a
/// reply made only of `<tool name="…">{…}</tool>` lines comes back as `tool_use` blocks.
struct Model {
    base: String,
    seen: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    script: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
}

async fn ai_model(app: &App) -> Model {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let script = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::<String>::new()));
    let (se, sc) = (seen.clone(), script.clone());
    let router = axum::Router::new().fallback(move |body: String| {
        let (se, sc) = (se.clone(), sc.clone());
        async move {
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let n = {
                let mut v = se.lock().unwrap();
                v.push(body);
                v.len()
            };
            let text = sc.lock().unwrap().pop_front().unwrap_or_else(|| "Done.".to_string());
            let re = regex::Regex::new(r#"^<tool name="([a-z_]+)">(.*)</tool>$"#).unwrap();
            let calls: Vec<Value> = text
                .lines()
                .filter_map(|l| re.captures(l.trim()).map(|c| json!({"type": "tool_use", "id": format!("t{n}"), "name": &c[1], "input": serde_json::from_str::<Value>(&c[2]).unwrap()})))
                .collect();
            let content = if calls.is_empty() { json!([{"type": "text", "text": text}]) } else { json!(calls) };
            axum::Json(json!({"content": content, "usage": {"input_tokens": 10, "output_tokens": 5}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    app.store.set_allow_private_outbound(true);
    let base = format!("http://{addr}");
    let (s, out, _) = app.api("POST", "/api/ai/providers", &app.admin_token, Some(json!({"kind": "anthropic", "api_key": "sk-test", "base_url": base}))).await;
    assert_eq!(s, StatusCode::CREATED, "{out}");
    Model { base, seen, script }
}

impl Model {
    fn push(&self, text: &str) {
        self.script.lock().unwrap().push_back(text.to_string());
    }
    fn seen(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }
}

/// Link Slack account `external` to `user` the way the personal OAuth flow does (confirmed).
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

/// `/tangent <text>` from `user` in `channel`, signed.
async fn slash(app: &App, user: &str, channel: &str, text: &str) -> (StatusCode, Value, String) {
    let form = serde_urlencoded::to_string([
        ("team_id", WORKSPACE),
        ("channel_id", channel),
        ("channel_name", "ops"),
        ("user_id", user),
        ("command", "/tangent"),
        ("text", text),
        ("trigger_id", "13345224609.738474920.8088930838d88f008e0"),
        ("response_url", "https://hooks.slack.com/commands/T0ACME/1/abc"),
    ])
    .unwrap();
    let req = app.signed_with("/api/slack/commands", "application/x-www-form-urlencoded", form.into_bytes(), SECRET, app.now_secs());
    app.send(req).await
}

#[tokio::test]
async fn int_03_questions_go_to_the_agent_as_the_linked_person() {
    let app = app().await;
    let model = ai_model(&app).await;
    let (sec, bo, bo_token) = private_team(&app).await;
    app.store.mutate(&app.admin, None, &[m("issues", "sec1", "create", json!({"team_id": sec, "title": "Embargoed CVE"}))]).unwrap();
    // Ada linked her Slack account when she installed the app; her personal guidance applies.
    app.api("PUT", "/api/agent/guidance/personal", &app.admin_token, Some(json!({"body": "Answer like a pirate."}))).await;
    model.push(r#"<tool name="get_issue">{"issue": "TNG-1"}</tool>"#);
    model.push("**TNG-1** is _Issue 1_, in Todo.");
    app.event(&mention_event("EvA1", "C0OPS", "U0ADA", "1765229300.1", None, "what is TNG-1?")).await;
    let seen = model.seen();
    assert_eq!(seen.len(), 2);
    let system = seen[0]["system"].as_str().unwrap();
    assert!(system.contains("Ada Admin <ada@example.com>") && system.contains("Answer like a pirate.") && system.contains("## Channel guidance"), "{system}");
    assert_eq!(seen[0]["messages"][0]["content"], "what is TNG-1?");
    let private = app.mock.calls("chat.postEphemeral");
    assert_eq!(texts(&private), vec!["*TNG-1* is _Issue 1_, in Todo.".to_string()]);
    assert_eq!(private[0].body["user"], "U0ADA");
    assert!(app.mock.calls("chat.postMessage").is_empty(), "the answer is only for the asker");
    // The agent's writes are Ada's own: usage is hers, under feature agent.
    assert_eq!(app.query(&format!("SELECT COUNT(*) FROM ai_usage WHERE feature = 'agent' AND user_id = '{}'", app.admin))[0][0], json!(2));

    // Bo's access applies: the private team's issue is not found for him.
    link(&app, "U0BO", &bo);
    app.mock.clear();
    model.push(r#"<tool name="get_issue">{"issue": "SEC-1"}</tool>"#);
    model.push("I can't find SEC-1.");
    app.event(&mention_event("EvA2", "C0OPS", "U0BO", "1765229310.1", None, "what is SEC-1?")).await;
    let r = model.seen()[3]["messages"].as_array().unwrap().last().unwrap()["content"][0].clone();
    assert_eq!((r["is_error"].as_bool(), r["content"].as_str()), (Some(true), Some("no issue matches that")), "{r}");
    assert!(!model.seen()[3].to_string().contains("Embargoed"));

    // Not linked (an outsider, or someone only matched by email): asked to link first, no model call.
    let calls = model.seen().len();
    app.store.with_conn(|c| c.execute("UPDATE chat_users SET confirmed = 0 WHERE external_user_id = 'U0BO'", [])).unwrap();
    for (ev, user) in [("EvA3", "U0JO"), ("EvA4", "U0BO")] {
        app.mock.clear();
        app.event(&mention_event(ev, "C0OPS", user, "1765229320.1", None, "what is open?")).await;
        assert_eq!(texts(&app.mock.calls("chat.postEphemeral")), vec![LINK_FIRST.to_string()], "{user}");
    }
    assert_eq!(model.seen().len(), calls);

    // The agent's off-switch and the guest block apply.
    app.api("PUT", "/api/agent/settings", &app.admin_token, Some(json!({"enabled": false}))).await;
    app.mock.clear();
    app.event(&mention_event("EvA5", "C0OPS", "U0ADA", "1765229330.1", None, "anything?")).await;
    assert!(texts(&app.mock.calls("chat.postEphemeral"))[0].contains("switched off"));
    app.api("PUT", "/api/agent/settings", &app.admin_token, Some(json!({"enabled": true}))).await;
    tangent_server::auth::set_role(&app.store, &bo, "guest").unwrap();
    link(&app, "U0BO", &bo);
    app.mock.clear();
    app.event(&mention_event("EvA6", "C0OPS", "U0BO", "1765229340.1", None, "anything?")).await;
    assert_eq!(texts(&app.mock.calls("chat.postEphemeral")), vec!["Guests can't use agents in this workspace.".to_string()]);
    assert_eq!(model.seen().len(), calls);
    let _ = (bo_token, model.base);
}

#[tokio::test]
async fn int_03_the_tangent_slash_command_files_asks_and_helps() {
    let app = app().await;
    let model = ai_model(&app).await;
    // A question: the same ask, answered privately.
    model.push("Three issues are open.");
    let (status, _, body) = slash(&app, "U0ADA", "C0OPS", "how many issues are open?").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, ""));
    assert_eq!(model.seen()[0]["messages"][0]["content"], "how many issues are open?");
    assert_eq!(texts(&app.mock.calls("chat.postEphemeral")), vec!["Three issues are open.".to_string()]);
    // Help, and link (which needs a message) say what to do.
    app.mock.clear();
    slash(&app, "U0ADA", "C0OPS", "help").await;
    slash(&app, "U0ADA", "C0OPS", "link TNG-2").await;
    let t = texts(&app.mock.calls("chat.postEphemeral"));
    assert_eq!(t[0], COMMAND_HELP);
    assert!(t[1].contains("Link to issue"), "{t:?}");
    // On its own, or with `file`, it opens the Create issue form.
    app.mock.clear();
    slash(&app, "U0ADA", "C0OPS", "file Printer jams").await;
    let open = app.mock.calls("views.open");
    assert_eq!(open[0].body["trigger_id"], "13345224609.738474920.8088930838d88f008e0");
    let view = &open[0].body["view"];
    assert_eq!(view["callback_id"], "create_issue");
    let blocks = view["blocks"].to_string();
    assert!(blocks.contains("Printer jams") && !blocks.contains("Sync comments"), "no thread to sync from a slash command: {blocks}");
    // Submitting files the issue and confirms it only to the person (INT-21).
    app.mock.clear();
    let mut sub = submission(&app.team);
    sub["view"]["private_metadata"] = view["private_metadata"].clone();
    sub["view"]["state"]["values"]["title"]["title"]["value"] = json!("Printer jams");
    let (status, out, _) = app.interaction(&sub).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let issue = app.newest_issue();
    assert_eq!(issue["title"], "Printer jams");
    assert_eq!(issue["creator_id"], app.admin.as_str());
    assert!(app.mock.calls("chat.postMessage").is_empty(), "nothing in the channel");
    let ident = app.identifier(&issue);
    assert_eq!(texts(&app.mock.calls("chat.postEphemeral")), vec![format!("Created <http://tangent.test/issue/{ident}|{ident} Printer jams>.")]);
    assert!(app.query("SELECT channel FROM chat_threads").is_empty());
    // Unsigned commands are refused.
    let req = app.signed_with("/api/slack/commands", "application/x-www-form-urlencoded", b"team_id=T0ACME&text=hi".to_vec(), "wrong-secret", app.now_secs());
    assert_eq!(app.send(req).await.0, StatusCode::UNAUTHORIZED);
}

/// INBOX-15: Slack direct messages follow the Slack column of the person's notification
/// settings (event groups), like email and push do.
#[tokio::test]
async fn inbox_15_slack_dms_follow_the_notification_groups() {
    let app = app().await;
    let bo = app.store.create_user("Bo Builder", Some("bo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&app.store, &bo, "member").unwrap();
    app.api("PATCH", "/api/slack/me", &app.admin_token, Some(json!({"dm": true}))).await;
    // Ada turns Slack off for status changes and comments, but keeps assignments.
    app.store
        .mutate(&app.admin, None, &[m("user_preferences", "ada-nc", "create", json!({"key": "notification_channels", "value": {"slack": {"off": ["status", "comments"]}}}))])
        .unwrap();
    app.dispatch().await;
    app.mock.clear();
    app.store.mutate(&bo, None, &[m("issues", "i1", "update", json!({"assignee_id": app.admin}))]).unwrap();
    app.store.mutate(&bo, None, &[m("issues", "i1", "update", json!({"state_id": app.state("In Progress")}))]).unwrap();
    app.dispatch().await;
    let t = texts(&app.mock.calls("chat.postMessage"));
    assert_eq!(t, vec!["Bo Builder assigned you <http://tangent.test/issue/TNG-1|TNG-1 Issue 1>".to_string()], "{t:?}");
    // Both are still in her inbox.
    assert_eq!(app.query(&format!("SELECT COUNT(*) FROM notifications WHERE user_id = '{}'", app.admin))[0][0], json!(2));
}

#[tokio::test]
async fn cust15_slack_message_credit_belongs_to_the_author_and_links_are_idempotent() {
    let app = app().await;
    let prefs = |v| app.store.mutate("", None, &[m("customer_settings","customers","update",v)]).unwrap();
    prefs(json!({"enabled":true}));
    let msg = fixture("message_action")["message"].clone();
    app.mock.state.messages.lock().unwrap().insert(msg["ts"].as_str().unwrap().into(),msg);
    file_from_message(&app, "U0ADA").await;
    let reqs = app.query("SELECT requester_email, body, source_url FROM customer_requests");
    assert_eq!(reqs.len(),1);
    assert_eq!(reqs[0][0],"jo@outside.example");
    assert!(reqs[0][1].as_str().unwrap().contains("gift card"));
    assert!(reqs[0][2].as_str().unwrap().starts_with("https://"));
    let mut sub = submission(&app.team);
    sub["view"]["callback_id"] = json!("link_issue");
    sub["view"]["state"]["values"] = json!({"issue":{"issue":{"selected_option":{"value":"i2"}}}});
    for _ in 0..2 { app.interaction(&sub).await; }
    assert_eq!(app.query("SELECT COUNT(*) FROM customer_requests WHERE issue_id='i2'")[0][0],1);
    prefs(json!({"disabled_sources":["slack"]}));
    let other = file_from_message(&app,"U0ADA").await;
    assert_eq!(app.query(&format!("SELECT COUNT(*) FROM customer_requests WHERE issue_id='{}'",other["id"].as_str().unwrap()))[0][0],0);
}
