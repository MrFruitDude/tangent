//! "Announce completed work" consumers: services that subscribe to Tangent's signed webhooks
//! and react when an issue, a project or a cycle is finished (social posts, launch pages,
//! ship notices). Each test runs the consumer's logic against verified deliveries from a real
//! Tangent server; the consumer reads more detail back through GraphQL or MCP, as the vendor
//! would. The social networks themselves are not contacted: a post is a draft the consumer
//! would hand to its scheduler.

use crate::kit::*;
use serde_json::{Value, json};

/// The consumer's trigger: an issue that just moved into a completed state (not an edit to an
/// issue that was already done, and not a cancellation).
fn newly_completed_issue(p: &Value) -> bool {
    p["type"] == "Issue"
        && p["action"] == "update"
        && p["data"]["state"]["type"] == "completed"
        && p["updatedFrom"].get("stateId").is_some()
        && p["updatedFrom"].get("completedAt").is_some_and(Value::is_null)
}

/// A project whose status just became completed.
fn newly_completed_project(p: &Value) -> bool {
    p["type"] == "Project" && p["action"] == "update" && p["data"]["state"] == "completed" && p["updatedFrom"].get("completedAt").is_some_and(Value::is_null)
}

/// A cycle that just ended.
fn newly_completed_cycle(p: &Value) -> bool {
    p["type"] == "Cycle" && p["action"] == "update" && p["data"]["completedAt"].is_string() && p["updatedFrom"].get("completedAt").is_some_and(Value::is_null)
}

#[derive(Debug, Clone, PartialEq)]
struct Post {
    channel: String,
    text: String,
    scheduled_for: Option<String>,
}

/// Draft a short post for a finished issue, trimmed to the channel's limit.
fn draft(channel: &str, limit: usize, p: &Value, schedule: Option<&str>) -> Post {
    let d = &p["data"];
    let url = d["url"].as_str().unwrap();
    let head = format!("Shipped: {} ({})", d["title"].as_str().unwrap(), d["identifier"].as_str().unwrap());
    let room = limit.saturating_sub(url.chars().count() + 1);
    let head: String = if head.chars().count() > room { head.chars().take(room.saturating_sub(1)).collect::<String>() + "…" } else { head };
    Post { channel: channel.into(), text: format!("{head} {url}"), scheduled_for: schedule.map(str::to_string) }
}

fn mutation_create_issue(s: &Server, id: &str, title: &str, state: &str) {
    s.native(&[m("issues", id, "create", json!({"team_id": s.team, "title": title, "state_id": s.state(state)}))]);
}

fn set_state(s: &Server, id: &str, state: &str) {
    s.native(&[m("issues", id, "update", json!({"state_id": s.state(state)}))]);
}

/// DIR-126 AdaptlyPost: drafts or schedules social posts announcing completed issues.
#[tokio::test]
async fn dir_126_social_post_drafts() {
    let s = Server::start().await;
    let hook = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&hook.url, &["Issue"]).await;

    mutation_create_issue(&s, "i1", "Offline mode for the iOS app", "started");
    mutation_create_issue(&s, "i2", "Rename settings tab", "started");
    set_state(&s, "i1", "completed"); // shipped
    set_state(&s, "i2", "canceled"); // not shipped
    s.native(&[m("issues", "i1", "update", json!({"title": "Offline mode for iOS"}))]); // edit after shipping
    let deliveries = hook.verified(&secret, 5).await;
    assert_eq!(hook.settle().await, 5, "create ×2, complete, cancel, edit");

    // The consumer drafts one post per shipped issue, and schedules it for the next slot.
    let posts: Vec<Post> = deliveries.iter().filter(|p| newly_completed_issue(p)).map(|p| draft("x", 280, p, Some("2026-12-09T15:00:00Z"))).collect();
    assert_eq!(posts.len(), 1, "only the transition into Done announces; the cancel and the later edit do not");
    assert!(posts[0].text.starts_with("Shipped: Offline mode for the iOS app (TNG-1) "), "{posts:?}");
    assert!(posts[0].text.ends_with(&format!("{}/issue/TNG-1", s.base)));
    assert_eq!(posts[0].scheduled_for.as_deref(), Some("2026-12-09T15:00:00Z"));
}

/// DIR-156 Fuxux: completed issues become social posts, including issues completed through
/// the API by another tool.
#[tokio::test]
async fn dir_156_completed_to_social() {
    let s = Server::start().await;
    let hook = WebhookReceiver::start().await;
    let api = s.api_key();
    let (_, secret) = api.webhook(&hook.url, &["Issue"]).await;

    let issue = api.create_issue(json!({"teamId": s.team, "title": "Faster search on large workspaces", "stateId": s.state("started")})).await;
    let done = s.state("completed");
    let d = api.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success issue { state { type } } } }", json!({"id": issue["id"], "i": {"stateId": done}})).await;
    assert_eq!(d["issueUpdate"]["issue"]["state"]["type"], "completed");
    let deliveries = hook.verified(&secret, 2).await;
    let shipped: Vec<&Value> = deliveries.iter().filter(|p| newly_completed_issue(p)).collect();
    assert_eq!(shipped.len(), 1);
    assert_eq!(shipped[0]["actor"]["email"], "ada@example.com", "who shipped it, for the post's credit line");
    let post = draft("linkedin", 3000, shipped[0], None);
    assert_eq!(post.text, format!("Shipped: Faster search on large workspaces (TNG-1) {}/issue/TNG-1", s.base));
}

/// DIR-357 BulkPublish: shipped work is shared to several social channels at once, each post
/// fitted to its channel, with the issue's description read back through MCP.
#[tokio::test]
async fn dir_357_share_shipped_work() {
    let s = Server::start().await;
    let hook = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&hook.url, &["Issue"]).await;
    let long = "Keyboard-first command menu that finds any issue, project or setting across every team you belong to";
    s.native(&[m("issues", "i1", "create", json!({"team_id": s.team, "title": long, "description": "Press ⌘K anywhere.", "state_id": s.state("started")}))]);
    set_state(&s, "i1", "completed");
    let deliveries = hook.verified(&secret, 2).await;
    let shipped = deliveries.iter().find(|p| newly_completed_issue(p)).expect("a completion event");

    let mut mcp = s.mcp();
    mcp.initialize().await;
    let detail = mcp.tool("get_issue", json!({"issue": shipped["data"]["identifier"]})).await;
    assert_eq!(detail["description"], "Press ⌘K anywhere.");

    let channels = [("x", 140usize), ("mastodon", 500), ("bluesky", 300)];
    let posts: Vec<Post> = channels.iter().map(|(c, limit)| draft(c, *limit, shipped, None)).collect();
    assert_eq!(posts.len(), 3);
    for (post, (_, limit)) in posts.iter().zip(channels) {
        assert!(post.text.chars().count() <= limit, "{post:?}");
        assert!(post.text.ends_with(&format!("{}/issue/TNG-1", s.base)));
    }
    assert!(posts[0].text.contains('…'), "the short channel gets a trimmed title");
    assert!(posts[1].text.contains(long), "the long channel keeps it whole");
}

/// DIR-129 Shipam: launch pages drafted from finished projects and finished cycles.
#[tokio::test]
async fn dir_129_launch_pages() {
    let s = Server::start().await;
    let hook = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&hook.url, &["Project", "Cycle"]).await;

    // A project with two shipped issues and one dropped.
    s.native(&[
        m("projects", "p1", "create", json!({"name": "Offline mode", "status": "started", "team_ids": [s.team], "lead_id": s.admin})),
        m("issues", "a", "create", json!({"team_id": s.team, "title": "Queue writes while offline", "project_id": "p1", "state_id": s.state("completed")})),
        m("issues", "b", "create", json!({"team_id": s.team, "title": "Conflict banner", "project_id": "p1", "state_id": s.state("completed")})),
        m("issues", "c", "create", json!({"team_id": s.team, "title": "Offline search", "project_id": "p1", "state_id": s.state("canceled")})),
    ]);
    s.native(&[m("projects", "p1", "update", json!({"status": "completed"}))]);
    let deliveries = hook.verified(&secret, 2).await;
    let finished = deliveries.iter().find(|p| newly_completed_project(p)).expect("a project completion event");
    assert_eq!(finished["data"]["name"], "Offline mode");
    assert_eq!(finished["data"]["teams"][0]["key"], "TNG");
    assert!(finished["data"]["completedAt"].is_string());

    let mut mcp = s.mcp();
    mcp.initialize().await;
    let page = launch_page(&mut mcp, finished["data"]["name"].as_str().unwrap(), json!({"project": finished["data"]["id"], "state": "completed"})).await;
    assert!(page.starts_with("# Offline mode is here"), "{page}");
    assert!(page.contains("- Queue writes while offline (TNG-1)") && page.contains("- Conflict banner (TNG-2)"), "{page}");
    assert!(!page.contains("Offline search"), "dropped work is not announced");

    // A cycle: turn cycles on at a fixed time, finish an issue in it, then let it end.
    let day = 86_400_000i64;
    let start = s.store.now_ms();
    s.store.set_now(Some(start));
    s.native(&[m("teams", &s.team, "update", json!({"cycles_enabled": true, "cycle_duration_weeks": 1, "upcoming_cycle_count": 1}))]);
    let cycle: String = s.store.with_conn(|c| c.query_row("SELECT id FROM cycles WHERE team_id = ?1 ORDER BY number LIMIT 1", [&s.team], |r| r.get(0)).unwrap());
    s.native(&[m("issues", "d", "create", json!({"team_id": s.team, "title": "Faster cold start", "cycle_id": cycle, "state_id": s.state("completed")}))]);
    s.store.set_now(Some(start + 8 * day));
    s.store.tick().unwrap();
    s.store.set_now(None);
    let mut ended = None;
    for _ in 0..40 {
        ended = hook.verified(&secret, 1).await.into_iter().find(|p| newly_completed_cycle(p) && p["data"]["id"] == json!(cycle));
        if ended.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let ended = ended.expect("a cycle completion event");
    assert_eq!(ended["data"]["id"], json!(cycle));
    assert_eq!(ended["data"]["team"]["key"], "TNG");
    let title = format!("Cycle {}", ended["data"]["number"]);
    let page = launch_page(&mut mcp, &title, json!({"cycle": cycle, "state": "completed"})).await;
    assert!(page.starts_with("# Cycle 1 is here") && page.contains("- Faster cold start (TNG-4)"), "{page}");
}

async fn launch_page(mcp: &mut McpClient, title: &str, filter: Value) -> String {
    let found = mcp.tool("search_issues", filter).await;
    let issues = found.get("issues").or(found.get("items")).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut lines = vec![format!("# {title} is here"), String::new(), "What shipped:".into()];
    let mut items: Vec<String> = issues.iter().map(|i| format!("- {} ({})", i["title"].as_str().unwrap(), i["identifier"].as_str().unwrap())).collect();
    items.sort();
    lines.extend(items);
    lines.join("\n")
}

/// DIR-294 Arkweaver: when a project ships, the customers who asked for its work and the
/// colleagues on it are told.
#[tokio::test]
async fn dir_294_project_shipped_notice() {
    let s = Server::start().await;
    let hook = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&hook.url, &["Project"]).await;

    s.native(&[m("projects", "p1", "create", json!({"name": "CSV export", "status": "started", "team_ids": [s.team], "lead_id": s.admin}))]);
    // A customer request that came in through a form, and an internal task.
    let form = s.inbound(json!({})).await;
    let r = form.post(json!({"title": "Export issues to CSV", "description": "**Email:** buyer@customer.test\n\nWe need this for audits."})).await;
    assert_eq!(r.status, 201);
    let requested = s.issue("TNG-1");
    s.native(&[
        m("issues", requested["id"].as_str().unwrap(), "update", json!({"project_id": "p1", "state_id": s.state("completed"), "assignee_id": s.sam})),
        m("issues", "t", "create", json!({"team_id": s.team, "title": "Stream large exports", "project_id": "p1", "state_id": s.state("completed"), "assignee_id": s.admin})),
    ]);
    s.native(&[m("projects", "p1", "update", json!({"status": "completed"}))]);
    let deliveries = hook.verified(&secret, 2).await;
    let shipped = deliveries.iter().find(|p| newly_completed_project(p)).expect("a project completion event");
    assert_eq!(shipped["data"]["lead"]["email"], "ada@example.com");

    // The consumer: customers are the requesters named in the project's issues, colleagues are
    // the lead and everyone who worked on it.
    let mut mcp = s.mcp();
    mcp.initialize().await;
    let found = mcp.tool("search_issues", json!({"project": shipped["data"]["id"]})).await;
    let issues = found.get("issues").or(found.get("items")).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut customers = Vec::new();
    let mut colleagues = vec![shipped["data"]["lead"]["email"].as_str().unwrap().to_string()];
    for i in &issues {
        let full = mcp.tool("get_issue", json!({"issue": i["identifier"]})).await;
        for word in full["description"].as_str().unwrap_or_default().split_whitespace() {
            if word.contains('@') && word.contains('.') {
                customers.push(word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '@' && c != '.').to_string());
            }
        }
        if let Some(e) = i["assignee"]["email"].as_str() {
            colleagues.push(e.to_string());
        }
    }
    colleagues.sort();
    colleagues.dedup();
    assert_eq!(customers, vec!["buyer@customer.test".to_string()]);
    assert_eq!(colleagues, vec!["ada@example.com".to_string(), "sam@example.com".to_string()]);
    let notice = format!("{} has shipped: {}", shipped["data"]["name"].as_str().unwrap(), shipped["data"]["url"].as_str().unwrap());
    assert_eq!(notice, format!("CSV export has shipped: {}/project/p1", s.base));
}
