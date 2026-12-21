//! DIR-171 Asks for Slack: requests posted in a chosen Slack channel become triage issues in a
//! team, and the requester hears back in the thread (chat/actions.rs `ask`). Email requests are
//! the email intake (DIR-120). Driven with signed Slack fixtures against a mock Web API.

use super::slack_kit::*;
use axum::http::StatusCode;
use serde_json::json;
use tangent_server::chat::slack::SLACK_USER_ID;

#[tokio::test]
async fn dir_171_asks_for_slack() {
    let app = app().await;
    // Triage on for TNG, and #help-desk feeds it.
    app.store.mutate(&app.admin, None, &[m("teams", &app.team, "update", json!({"triage_enabled": true}))]).unwrap();
    let (status, out, _) = app.api("POST", "/api/slack/asks", &app.admin_token, Some(json!({"channel_id": "C0HELP", "channel_name": "#help-desk", "team_id": "TNG"}))).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["asks"][0]["channel_name"], "help-desk");
    assert_eq!(out["asks"][0]["team_key"], "TNG");
    // The directory lists the Asks listing.
    let (_, dir, _) = app.api("GET", "/api/integrations/directory", &app.admin_token, None).await;
    assert!(dir["entries"].as_array().unwrap().iter().any(|e| e["id"] == "slack-asks" && e["health"]["state"] == "connected"), "{dir}");

    // Jo (not a Tangent user) asks in the channel: a triage issue filed for Jo, with a synced thread.
    let ask = message_event("EvAsk1", "C0HELP", "U0JO", "1765230000.000100", None, "My VPN token expired and I can't reach <https://wiki.example/vpn|the VPN page>.\nCan someone reset it?");
    app.event(&ask).await;
    let issue = app.newest_issue();
    let ident = app.identifier(&issue);
    // The title is plain text (the link's text); the description keeps the link.
    assert_eq!(issue["title"], "My VPN token expired and I can't reach the VPN page.");
    assert!(issue["description"].as_str().unwrap().contains("[the VPN page](https://wiki.example/vpn)"));
    assert!(issue["description"].as_str().unwrap().ends_with("Can someone reset it?"));
    assert_eq!(issue["source"], "slack");
    assert_eq!(issue["creator_id"], SLACK_USER_ID);
    assert_eq!(issue["created_as"]["name"], "Jo Requester");
    let triage = app.query(&format!("SELECT type FROM workflow_states WHERE id = '{}'", issue["state_id"].as_str().unwrap()));
    assert_eq!(triage[0][0], "triage");
    // The requester gets the identifier in the thread.
    let posts = app.mock.calls("chat.postMessage");
    assert_eq!(posts[0].body["channel"], "C0HELP");
    assert_eq!(posts[0].body["thread_ts"], "1765230000.000100");
    assert!(posts[0].body["text"].as_str().unwrap().starts_with(&format!("Thanks <@U0JO>, your request is <http://tangent.test/issue/{ident}|{ident}>")));
    // A retried delivery files nothing new; replies in the thread are comments, not new asks.
    app.event(&ask).await;
    app.event(&message_event("EvAsk2", "C0HELP", "U0JO", "1765230100.000200", Some("1765230000.000100"), "It's the laptop one, not the phone.")).await;
    let id = issue["id"].as_str().unwrap().to_string();
    assert_eq!(app.query("SELECT COUNT(*) FROM issues WHERE source = 'slack'")[0][0], json!(1));
    assert_eq!(app.query(&format!("SELECT body FROM comments WHERE issue_id = '{id}'"))[0][0], "It's the laptop one, not the phone.");

    // The team answers on the issue; the requester sees it in the thread, and hears when it's done.
    app.dispatch().await;
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("comments", "c-reply", "create", json!({"issue_id": id, "body": "Reset. Try again in five minutes."}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", &id, "update", json!({"state_id": app.state("Done")}))]).unwrap();
    app.dispatch().await;
    let posts = app.mock.calls("chat.postMessage");
    assert_eq!(posts.len(), 2, "{posts:?}");
    assert!(posts.iter().all(|p| p.body["thread_ts"] == "1765230000.000100"));
    assert_eq!(posts[0].body["text"], "Reset. Try again in five minutes.");
    assert!(posts[1].body["text"].as_str().unwrap().contains("is done (Done)"));

    // A message in a channel without Asks files nothing; removing the channel stops intake.
    app.event(&message_event("EvAsk3", "C0ENG", "U0JO", "1765230200.1", None, "random chatter")).await;
    assert_eq!(app.api("DELETE", "/api/slack/asks/C0HELP", &app.admin_token, None).await.0, StatusCode::NO_CONTENT);
    app.event(&message_event("EvAsk4", "C0HELP", "U0JO", "1765230300.1", None, "another request")).await;
    assert_eq!(app.query("SELECT COUNT(*) FROM issues WHERE source = 'slack'")[0][0], json!(1));
}
