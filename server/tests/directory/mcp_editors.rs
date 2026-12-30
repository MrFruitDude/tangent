//! Editors and coding CLIs that connect to `/mcp` with a bearer header: Cursor (DIR-042),
//! Windsurf (DIR-046), Codex (DIR-067), VS Code (DIR-072) and Zed (DIR-083). Each scenario
//! replays the client's handshake from its profile (`mcp_kit.rs`), then the calls its agent
//! makes while a developer works an issue from the editor. The config each client needs is in
//! docs/integrations/mcp.md.

use crate::kit::*;
use crate::mcp_kit::*;
use serde_json::{Value, json};

/// TNG-1 (Todo, Ada), TNG-2 (Backlog, Sam) in project "Sync v2"; TNG-3 (Todo, unassigned) with
/// a comment by Sam.
pub fn seed_work(s: &Server) {
    let todo = s.state("unstarted");
    let backlog = s.state("backlog");
    s.native(&[
        m("projects", "p-sync", "create", json!({"name": "Sync v2", "team_ids": [s.team]})),
        m("issues", "i-1", "create", json!({"team_id": s.team, "title": "Board crashes when a column has 500 cards", "description": "Open TNG board with 500 Todo cards: the window closes.", "state_id": todo, "assignee_id": s.admin, "priority": 2, "project_id": "p-sync"})),
        m("issues", "i-2", "create", json!({"team_id": s.team, "title": "Settings window forgets its size", "state_id": backlog, "assignee_id": s.sam, "project_id": "p-sync"})),
        m("issues", "i-3", "create", json!({"team_id": s.team, "title": "Search ignores archived projects", "state_id": todo})),
    ]);
    s.store.mutate(&s.sam, None, &[m("comments", "c-sam", "create", json!({"issue_id": "i-3", "body": "Seen on 1.4 too."}))]).unwrap();
}

pub fn cursor() -> McpProfile {
    McpProfile {
        product: "Cursor",
        client_info: json!({"name": "cursor-vscode", "version": "1.0.0"}),
        asks: "2025-06-18",
        expects: "2025-06-18",
        capabilities: json!({"roots": {"listChanged": false}, "elicitation": {}}),
        user_agent: "node",
        opens_stream: true,
        lists_everything: false,
        // Cursor caps the server name plus the tool name at 60 characters.
        tool_prefix: "tangent",
        max_tool_name: 60,
    }
}

pub fn windsurf() -> McpProfile {
    McpProfile {
        product: "Windsurf",
        client_info: json!({"name": "windsurf-client", "version": "1.0.0"}),
        asks: "2025-03-26",
        expects: "2025-03-26",
        capabilities: json!({}),
        // Through the `mcp-remote` bridge editors use, or `serverUrl` directly.
        user_agent: "node",
        opens_stream: true,
        lists_everything: false,
        tool_prefix: "mcp_tangent_",
        max_tool_name: 64,
    }
}

pub fn codex() -> McpProfile {
    McpProfile {
        product: "Codex",
        client_info: json!({"name": "codex-mcp-client", "title": "Codex", "version": "0.63.0"}),
        asks: "2025-06-18",
        expects: "2025-06-18",
        capabilities: json!({"elicitation": {}}),
        user_agent: "codex_cli_rs/0.63.0",
        opens_stream: true,
        // Its list_mcp_resources tool lists resources and templates on every server.
        lists_everything: true,
        // Tools reach the model as mcp__<server>__<tool>, at most 64 characters.
        tool_prefix: "mcp__tangent__",
        max_tool_name: 64,
    }
}

pub fn vscode() -> McpProfile {
    McpProfile {
        product: "VS Code",
        client_info: json!({"name": "Visual Studio Code", "version": "1.107.0"}),
        asks: "2025-11-25",
        expects: "2025-11-25",
        capabilities: json!({"roots": {"listChanged": true}, "sampling": {}, "elicitation": {"form": {}, "url": {}}}),
        user_agent: "node",
        opens_stream: true,
        lists_everything: false,
        tool_prefix: "mcp_tangent_",
        max_tool_name: 64,
    }
}

pub fn zed() -> McpProfile {
    McpProfile {
        product: "Zed",
        client_info: json!({"name": "Zed", "version": "0.214.0"}),
        asks: "2025-03-26",
        expects: "2025-03-26",
        capabilities: json!({}),
        user_agent: "Zed/0.214.0",
        opens_stream: true,
        lists_everything: false,
        tool_prefix: "",
        max_tool_name: 64,
    }
}

/// DIR-042 Cursor MCP: the agent picks up the developer's own Todo issue, reads it, moves it to
/// In Progress, reports progress and then puts it in review.
#[tokio::test]
async fn dir_042_cursor_works_an_issue_from_the_editor() {
    let s = Server::start().await;
    seed_work(&s);
    let mut c = McpSession::connect(&s.base, &s.key, cursor()).await;
    let mine = c.call("search_issues", json!({"assignee": "me", "state": "unstarted"})).await;
    assert_eq!(mine["count"], 1);
    assert_eq!(mine["issues"][0]["identifier"], "TNG-1");
    let issue = c.call("get_issue", json!({"issue": "TNG-1"})).await;
    assert!(issue["description"].as_str().unwrap().contains("500 Todo cards"));
    let moved = c.call("update_issue", json!({"issue": "TNG-1", "state": "In Progress"})).await;
    assert_eq!(moved["state"], "In Progress");
    let note = c.call("add_comment", json!({"issue": "TNG-1", "body": "Reproduced: the column view builds every card at once. Switching it to a lazy stack."})).await;
    assert_eq!(note["issue"], "TNG-1");
    let review = c.call("update_issue", json!({"issue": "TNG-1", "state": "In Review"})).await;
    assert_eq!(review["state"], "In Review");
    let comments = c.call("list_comments", json!({"issue": "TNG-1"})).await;
    assert_eq!(comments["comments"][0]["author"]["owner"]["email"], "ada@example.com");
    // Every write is Ada's, recorded under the `mcp` client, so the apps receive it.
    assert!(mcp_ops(&s, "issues").contains(&"i-1".to_string()));
    assert_eq!(mcp_ops(&s, "comments").len(), 1);
    assert_eq!(s.store.with_conn(|cn| cn.query_row("SELECT w.name FROM issues i JOIN workflow_states w ON w.id = i.state_id WHERE i.id = 'i-1'", [], |r| r.get::<_, String>(0))).unwrap(), "In Review");
    // A missing header is a 401 with the challenge Cursor turns into "Needs login".
    let res = reqwest::Client::new().post(format!("{}/mcp", s.base)).header("content-type", "application/json").body(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 401);
    assert!(res.headers()["www-authenticate"].to_str().unwrap().starts_with("Bearer resource_metadata="));
}

/// DIR-046 Windsurf: Cascade looks at teams and projects, then files a bug in the project the
/// developer is working on and reads it back.
#[tokio::test]
async fn dir_046_windsurf_files_into_a_project() {
    let s = Server::start().await;
    seed_work(&s);
    let mut c = McpSession::connect(&s.base, &s.key, windsurf()).await;
    assert_eq!(list_of(&c.call("list_teams", json!({})).await, "items")[0]["key"], "TNG");
    let projects = c.call("list_projects", json!({})).await;
    assert_eq!(list_of(&projects, "items")[0]["name"], "Sync v2");
    let in_project = c.call("search_issues", json!({"project": "Sync v2"})).await;
    assert_eq!(in_project["count"], 2);
    let made = c
        .call("create_issue", json!({"team": "TNG", "title": "Sync stalls after the laptop wakes", "description": "Steps from Cascade: sleep 10 min, wake, edit an issue.", "project": "Sync v2", "labels": ["Bug"], "priority": "medium"}))
        .await;
    assert_eq!(made["identifier"], "TNG-4");
    assert_eq!(made["project"], "Sync v2");
    assert_eq!(made["labels"], json!(["Bug"]));
    let back = c.call("get_issue", json!({"issue": "TNG-4"})).await;
    assert_eq!(back["priority_label"], "Medium");
    assert_eq!(back["creator"]["owner"]["email"], "ada@example.com");
    assert_eq!(s.issue("TNG-4")["project_id"], "p-sync");
}

/// DIR-067 Codex MCP: a Codex run reads the issue it was asked about, lists resources (none),
/// makes two tool calls in parallel, closes the issue and leaves a summary.
#[tokio::test]
async fn dir_067_codex_closes_the_loop() {
    let s = Server::start().await;
    seed_work(&s);
    let mut c = McpSession::connect(&s.base, &s.key, codex()).await;
    let issue = c.call("get_issue", json!({"issue": "tng-3"})).await;
    assert_eq!(issue["comments"][0]["body"], "Seen on 1.4 too.");
    // Parallel tool calls arrive as concurrent requests on the same connection settings.
    let a = c.send(json!({"jsonrpc": "2.0", "id": 101, "method": "tools/call", "params": {"name": "list_states", "arguments": {"team": "TNG"}}}));
    let b = c.send(json!({"jsonrpc": "2.0", "id": 102, "method": "tools/call", "params": {"name": "list_labels", "arguments": {"team": "TNG"}}}));
    let (a, b) = tokio::join!(a, b);
    let (a, b): (Value, Value) = (body_json(a).await, body_json(b).await);
    assert_eq!((a["id"].clone(), b["id"].clone()), (json!(101), json!(102)));
    assert_eq!(a["result"]["isError"], false);
    assert_eq!(b["result"]["structuredContent"]["items"][0]["name"], "Bug");
    let done = c.call("update_issue", json!({"issue": "TNG-3", "state": "Done", "assignee": "me"})).await;
    assert_eq!(done["state_type"], "completed");
    assert!(done["completed_at"].is_string());
    c.call("add_comment", json!({"issue": "TNG-3", "body": "Archived projects are now indexed; added a regression test."})).await;
    let after = c.call("get_issue", json!({"issue": "TNG-3"})).await;
    assert_eq!(after["comments"].as_array().unwrap().len(), 2);
    assert_eq!(after["assignee"]["email"], "ada@example.com");
}

/// DIR-072 Visual Studio Code MCP: Copilot's agent mode (newest protocol revision) files an
/// issue with properties, finds it by text and relabels it. Read-only tools are marked so VS
/// Code runs them without asking; the destructive one is marked so it asks.
#[tokio::test]
async fn dir_072_vscode_agent_mode() {
    let s = Server::start().await;
    seed_work(&s);
    let mut c = McpSession::connect(&s.base, &s.key, vscode()).await;
    let hint = |name: &str, key: &str| c.tools.iter().find(|t| t["name"] == name).map(|t| t["annotations"][key] == true).unwrap();
    assert!(hint("search_issues", "readOnlyHint") && hint("get_issue", "readOnlyHint") && hint("list_comments", "readOnlyHint"));
    assert!(hint("delete_comment", "destructiveHint"));
    assert!(!hint("create_issue", "readOnlyHint"));
    let made = c
        .call("create_issue", json!({"team": "TNG", "title": "Command palette misses recent files", "assignee": "sam@example.com", "labels": ["Bug"], "due_date": "2026-12-20", "priority": 3}))
        .await;
    assert_eq!(made["identifier"], "TNG-4");
    assert_eq!(made["assignee"]["email"], "sam@example.com");
    let found = c.call("search_issues", json!({"text": "command palette"})).await;
    assert_eq!(found["issues"][0]["identifier"], "TNG-4");
    let relabeled = c.call("update_issue", json!({"issue": "TNG-4", "labels": ["Feedback"]})).await;
    assert_eq!(relabeled["labels"], json!(["Feedback"]));
    assert_eq!(s.issue("TNG-4")["due_date"], "2026-12-20");
    // Sam hears about the assignment, as from any other edit.
    let n: i64 = s.store.with_conn(|cn| cn.query_row("SELECT COUNT(*) FROM notifications WHERE user_id = ?1 AND kind = 'assigned'", [&s.sam], |r| r.get(0))).unwrap();
    assert!(n >= 1);
}

/// DIR-083 Zed: the assistant panel finds an issue by text, reads its thread and replies to the
/// comment in that thread.
#[tokio::test]
async fn dir_083_zed_reads_and_replies() {
    let s = Server::start().await;
    seed_work(&s);
    let mut c = McpSession::connect(&s.base, &s.key, zed()).await;
    let found = c.call("search_issues", json!({"text": "archived projects"})).await;
    assert_eq!(found["issues"][0]["identifier"], "TNG-3");
    let thread = c.call("list_comments", json!({"issue": "TNG-3"})).await;
    let parent = thread["comments"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(thread["comments"][0]["author"]["name"], "Sam Lee");
    c.call("add_comment", json!({"issue": "TNG-3", "body": "Which build exactly? 1.4.0 or 1.4.2?", "parent": parent})).await;
    let thread = c.call("list_comments", json!({"issue": "TNG-3"})).await;
    assert_eq!(thread["comments"][1]["parent"], parent.as_str());
    assert_eq!(thread["comments"][1]["author"]["owner"]["name"], "Ada Admin");
}

/// Protocol behaviour every client above relies on (no feature ID of its own): version
/// negotiation, the protocol-version header, batches, and client-sent responses.
#[tokio::test]
async fn mcp_protocol_negotiation_batches_and_responses() {
    let s = Server::start().await;
    seed_work(&s);
    // Every supported revision is echoed; an unknown one gets the newest.
    for (asks, gets) in [("2025-11-25", "2025-11-25"), ("2025-06-18", "2025-06-18"), ("2025-03-26", "2025-03-26"), ("2024-11-05", "2024-11-05"), ("2099-01-01", "2025-11-25")] {
        let mut p = zed();
        p.asks = asks;
        p.expects = gets;
        McpSession::connect(&s.base, &s.key, p).await;
    }
    let c = McpSession::connect(&s.base, &s.key, codex()).await;
    // An unsupported MCP-Protocol-Version header on a later request is a 400.
    let res = c
        .http
        .post(&c.url)
        .header("authorization", &c.auth)
        .header("content-type", "application/json")
        .header("mcp-protocol-version", "1999-01-01")
        .body(json!({"jsonrpc": "2.0", "id": 9, "method": "tools/list"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
    // A batch (2025-03-26 clients may send one): replies for requests only, in order.
    let (status, replies) = c
        .post(json!([
            {"jsonrpc": "2.0", "id": "a", "method": "tools/call", "params": {"name": "get_issue", "arguments": {"issue": "TNG-1"}}},
            {"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progressToken": 1, "progress": 1}},
            {"jsonrpc": "2.0", "id": "b", "method": "ping"}
        ]))
        .await;
    assert_eq!(status, 200);
    let replies = replies.as_array().unwrap();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["id"], "a");
    assert_eq!(replies[0]["result"]["structuredContent"]["identifier"], "TNG-1");
    assert_eq!(replies[1]["id"], "b");
    // Notifications only, or a client's response to a server request: 202, no body.
    assert_eq!(c.send(json!([{"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 3}}])).await.status(), 202);
    assert_eq!(c.send(json!({"jsonrpc": "2.0", "id": 7, "result": {}})).await.status(), 202);
    assert_eq!(c.send(json!({"jsonrpc": "2.0", "id": 8, "error": {"code": -1, "message": "declined"}})).await.status(), 202);
}
