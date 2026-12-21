//! Hosted AI clients that add Tangent by URL and sign in with OAuth (wave 20): ChatGPT deep
//! research (DIR-043), Claude (DIR-044), v0 (DIR-045), Lovable over MCP (DIR-052, DIR-079),
//! Systemprompt.io (DIR-064), Gemini Enterprise (DIR-065), Attio Agents (DIR-070), Notion
//! Custom Agents (DIR-075), Figma Make (DIR-077), Builder.io (DIR-082), 11.ai (DIR-085) and
//! Canva (DIR-358) over `/mcp` with discovery, dynamic registration, PKCE and refresh
//! (`mcp_oauth_kit.rs`); Replit (DIR-047), Clark (DIR-063), Super (DIR-076) and Graph (DIR-080)
//! as OAuth apps on the GraphQL API; Dust (DIR-048) with an API key.
//!
//! Each product's callback, client name and requested scopes follow its public setup page where
//! it gives them; where it does not, the values are plausible stand-ins (the server treats every
//! registered client alike). Mixpanel MCP (DIR-100) is an MCP *server* the tracker's own agent
//! would call, which needs external connectors (AI-51); it has no scenario.

use crate::kit::*;
use crate::mcp_editors::seed_work;
use crate::mcp_kit::*;
use crate::mcp_oauth_kit::*;
use serde_json::{Value, json};
use tangent_server::time::format_ts;

/// The workspace these clients find: `seed_work` (project Sync v2, TNG-1..3), a current cycle
/// with TNG-1 and TNG-2 in it, a finished issue, a project spec page, a workspace page, Sam's
/// private page, and a private team SEC (Ada is in it, Sam is not) with one issue.
fn seed(s: &Server) -> String {
    seed_work(s);
    let now = s.store.now_ms();
    let day = 24 * 3600 * 1000;
    s.native(&[
        m("teams", &s.team, "update", json!({"cycles_enabled": true})),
        m("cycles", "cy-now", "create", json!({"team_id": s.team, "starts_at": format_ts(now - 3 * day), "ends_at": format_ts(now + 11 * day)})),
        m("issues", "i-1", "update", json!({"cycle_id": "cy-now"})),
        m("issues", "i-2", "update", json!({"cycle_id": "cy-now"})),
        m("issues", "i-4", "create", json!({"team_id": s.team, "title": "Export to CSV drops the header row", "state_id": s.state("completed"), "assignee_id": s.sam, "project_id": "p-sync", "cycle_id": "cy-now"})),
        m("documents", "d-spec", "create", json!({"title": "Sync v2 spec", "body": "# Goals\n\nSync must resume within 2 seconds after wake.\n\n## Out of scope\n\nOffline merge UI.", "project_id": "p-sync"})),
        m("documents", "d-handbook", "create", json!({"title": "Release handbook", "body": "Cut releases on Tuesdays after the sync check.", "workspace": true})),
    ]);
    s.store.mutate(&s.sam, None, &[m("documents", "d-sam", "create", json!({"title": "Sam's sync notes", "body": "sync salary thoughts"}))]).unwrap();
    s.native(&[m("documents", "d-ada", "create", json!({"title": "Ada's retro draft", "body": "What blocked sync after wake: my notes."}))]);
    let (sec, _) = tangent_server::seed::create_team(&s.store, &s.admin, "SEC", "Security", "#a00").unwrap();
    s.native(&[m("teams", &sec, "update", json!({"private": true})), m("issues", "i-sec", "create", json!({"team_id": sec, "title": "Rotate the sync signing key", "state_id": null}))]);
    sec
}

fn connector(profile: McpProfile, client_name: &'static str, callback: &'static str, auth: ClientAuth, scope: &'static str) -> McpConnector {
    McpConnector { profile, client_name, callback, auth, scope, logo: None, site: None }
}

/// Writes recorded by the op log under client `mcp` for `entity` since `from` ops.
fn mcp_writes(s: &Server, entity: &str) -> usize {
    mcp_ops(s, entity).len()
}

/// The person a connection writes as: an issue's creator.
fn creator_of(s: &Server, r: &str) -> String {
    s.issue(r)["creator_id"].as_str().unwrap().to_string()
}

// ---- ChatGPT ----------------------------------------------------------------------------

/// DIR-043 ChatGPT: added from Connector settings by URL; it registers dynamically, signs the
/// person in with PKCE on its stable callback (Tangent returns `iss`), asks for no scope (the
/// registration's default applies), and then deep research calls `search` and `fetch` in the
/// shape OpenAI documents: `{results: [{id, title, url}]}` and `{id, title, text, url,
/// metadata}`, with absolute URLs to cite. Private pages and private teams stay hidden from
/// Sam, and the connection refreshes after a day.
#[tokio::test]
async fn dir_043_chatgpt_deep_research() {
    let s = Server::start().await;
    seed(&s);
    let sam = s.store.create_token(&s.sam, "native").unwrap();
    let chatgpt = connector(
        hosted("ChatGPT", json!({"name": "openai-mcp", "version": "1.0.0"}), "2025-06-18", "openai-mcp/1.0.0"),
        "ChatGPT",
        "https://chatgpt.com/connector_platform_oauth_redirect",
        ClientAuth::Public,
        "",
    );
    let mut c = OAuthMcp::connect(&s, &sam, chatgpt).await;
    assert_eq!(c.scope, "read write", "no scope asked: the registered default");
    for name in ["search", "fetch"] {
        let t = c.session.tools.iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("{name} is listed"));
        assert_eq!(t["annotations"]["readOnlyHint"], true, "{name} is read-only, so deep research may use it");
        assert!(t["outputSchema"]["properties"].is_object(), "{name} declares its output shape");
    }
    // A research question, not keywords: issues that have most of its words come first.
    let found = c.session.call("search", json!({"query": "what is blocking sync after wake?"})).await;
    let results = found["results"].as_array().unwrap();
    assert!(!results.is_empty(), "{found}");
    for r in results {
        assert!(r["id"].is_string() && r["title"].is_string(), "{r}");
        assert!(r["url"].as_str().unwrap().starts_with(&s.base), "absolute, citable URL: {r}");
    }
    let ids: Vec<&str> = results.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"document:d-spec"), "the spec page that mentions wake: {ids:?}");
    assert!(!ids.contains(&"document:d-ada"), "never another person's private page");
    // Keywords find issues, projects and pages.
    let sync = c.session.call("search", json!({"query": "sync"})).await;
    let ids: Vec<String> = sync["results"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
    assert!(ids.contains(&"project:p-sync".to_string()), "{ids:?}");
    assert!(ids.contains(&"document:d-handbook".to_string()), "{ids:?}");
    assert!(!ids.iter().any(|i| i.starts_with("SEC-")), "Sam is not in the private team: {ids:?}");
    assert!(ids.contains(&"document:d-sam".to_string()), "Sam's own private page is his to search");
    // fetch: an issue with its comments, a project with its issues, a page's text.
    let crash = c.session.call("search", json!({"query": "board crashes"})).await;
    assert_eq!(crash["results"][0]["id"], "TNG-1");
    let issue = c.session.call("fetch", json!({"id": "TNG-3"})).await;
    assert_eq!(issue["id"], "TNG-3");
    assert_eq!(issue["url"], format!("{}/issue/TNG-3", s.base));
    assert!(issue["text"].as_str().unwrap().contains("Seen on 1.4 too."), "comments are part of the text: {issue}");
    assert_eq!(issue["metadata"]["type"], "issue");
    let project = c.session.call("fetch", json!({"id": "project:p-sync"})).await;
    assert!(project["text"].as_str().unwrap().contains("TNG-1 Board crashes"), "{project}");
    let spec = c.session.call("fetch", json!({"id": "document:d-spec"})).await;
    assert!(spec["text"].as_str().unwrap().contains("within 2 seconds"));
    assert_eq!(spec["url"], format!("{}/document/d-spec", s.base));
    assert!(c.session.call_err("fetch", json!({"id": "SEC-1"})).await.contains("no issue"), "a private team's issue can't be fetched");
    // The citation URL opens: the web link resolves for the person.
    let res = s.http.get(issue["url"].as_str().unwrap()).send().await.unwrap();
    assert!(res.status().is_success() || res.status().is_redirection(), "{}", res.status());
    // Deep research only reads: nothing was written.
    assert_eq!(mcp_writes(&s, "issues") + mcp_writes(&s, "comments"), 0);
    c.expire_and_recover(&s).await;
    assert_eq!(c.session.call("fetch", json!({"id": "TNG-1"})).await["id"], "TNG-1");
}

// ---- Claude -----------------------------------------------------------------------------

/// DIR-044 Claude: a custom connector in Claude (claude.ai, desktop, mobile) by URL. Claude
/// registers as a confidential client (`client_secret_post`) with its callback, signs Ada in
/// with PKCE, then reads (teams, search, an issue with its thread) and acts: files an issue in a
/// project with labels and priority, moves and assigns it, comments, and updates a project. The
/// writes are Ada's and reach the apps through the op log; a refresh keeps the session going.
#[tokio::test]
async fn dir_044_claude_reads_and_acts() {
    let s = Server::start().await;
    seed(&s);
    let claude = McpConnector {
        logo: Some("https://claude.ai/images/claude_app_icon.png"),
        site: Some("https://claude.ai"),
        ..connector(hosted("Claude", json!({"name": "claude-ai", "version": "0.1.0"}), "2025-06-18", "Claude-User"), "Claude", "https://claude.ai/api/mcp/auth_callback", ClientAuth::SecretPost, "read write")
    };
    let mut c = OAuthMcp::connect(&s, &s.token, claude).await;
    let teams = c.session.call("list_teams", json!({})).await;
    assert!(list_of(&teams, "teams").iter().any(|t| t["key"] == "SEC"), "Ada sees her private team");
    let found = c.session.call("search_issues", json!({"text": "board crashes"})).await;
    assert_eq!(found["issues"][0]["identifier"], "TNG-1");
    let thread = c.session.call("get_issue", json!({"issue": "TNG-3"})).await;
    assert_eq!(thread["comments"][0]["body"], "Seen on 1.4 too.");
    let made = c
        .session
        .call("create_issue", json!({"team": "TNG", "title": "Claude: sync badge stays red after reconnect", "project": "Sync v2", "labels": ["Bug"], "priority": 2, "description": "From a chat about the sync status badge."}))
        .await;
    let id = made["identifier"].as_str().unwrap().to_string();
    assert_eq!(made["project"], "Sync v2");
    let moved = c.session.call("update_issue", json!({"issue": id, "state": "In Progress", "assignee": "sam@example.com"})).await;
    assert_eq!(moved["state"], "In Progress");
    assert_eq!(moved["assignee"]["name"], "Sam Lee");
    c.session.call("add_comment", json!({"issue": id, "body": "Repro: toggle Wi-Fi twice; the badge never clears."})).await;
    let p = c.session.call("update_project", json!({"project": "Sync v2", "status": "started"})).await;
    assert_eq!(p["status"], "started", "{p}");
    assert_eq!(creator_of(&s, &id), s.admin, "Claude acts as the person who connected it");
    assert!(mcp_writes(&s, "issues") >= 2 && mcp_writes(&s, "comments") == 1, "writes are in the op log as client mcp");
    c.expire_and_recover(&s).await;
    assert_eq!(c.session.call("get_issue", json!({"issue": id})).await["comments"].as_array().unwrap().len(), 1);
}

// ---- v0 ---------------------------------------------------------------------------------

/// DIR-045 v0 MCP connector: connected in v0's MCP connection settings (an AI SDK MCP client,
/// `client_secret_basic`), then toggled on from the prompt. It pulls an issue, its project and
/// the spec page as context, builds, and hands the preview back as a link on the issue (the
/// `links` argument), without leaving v0.
#[tokio::test]
async fn dir_045_v0_pulls_issue_context() {
    let s = Server::start().await;
    seed(&s);
    let v0 = connector(
        hosted("v0", json!({"name": "ai-sdk-mcp-client", "version": "1.0.0"}), "2025-06-18", "v0"),
        "v0",
        "https://v0.app/chat/settings/mcp-connections/callback",
        ClientAuth::SecretBasic,
        "read write",
    );
    let mut c = OAuthMcp::connect(&s, &s.token, v0).await;
    let issue = c.session.call("get_issue", json!({"issue": "TNG-1"})).await;
    assert!(issue["description"].as_str().unwrap().contains("500 Todo cards"));
    let project = c.session.call("get_project", json!({"project": issue["project"].as_str().unwrap()})).await;
    assert_eq!(project["name"], "Sync v2");
    let docs = c.session.call("list_documents", json!({"project": "Sync v2"})).await;
    assert_eq!(docs["documents"][0]["title"], "Sync v2 spec");
    let spec = c.session.call("get_document", json!({"document": "d-spec"})).await;
    assert!(spec["content"].as_str().unwrap().contains("Offline merge UI"));
    // The generated app's preview goes back on the issue, once (a re-run keeps one link).
    let preview = "https://v0.app/chat/board-virtualized-columns-a1b2";
    for _ in 0..2 {
        c.session.call("update_issue", json!({"issue": "TNG-1", "links": [{"url": preview, "title": "v0 preview: virtualized board columns"}]})).await;
    }
    let back = c.session.call("get_issue", json!({"issue": "TNG-1"})).await;
    let links: Vec<&Value> = back["attachments"].as_array().unwrap().iter().filter(|a| a["url"] == preview).collect();
    assert_eq!(links.len(), 1, "{back}");
    assert_eq!(links[0]["title"], "v0 preview: virtualized board columns");
    assert_eq!(links[0]["kind"], "link");
    assert_eq!(mcp_writes(&s, "attachments"), 1);
    assert!(c.session.call_err("update_issue", json!({"issue": "TNG-1", "links": [{"url": "javascript:alert(1)"}]})).await.contains("http(s)"));
    c.refresh().await;
    assert_eq!(c.session.call("search_issues", json!({"text": "board"})).await["issues"][0]["identifier"], "TNG-1");
}

// ---- Replit -----------------------------------------------------------------------------

/// DIR-047 Replit: a Replit-built app that uses its connector (log in once; the app
/// gets the person's OAuth token and calls the GraphQL API with the official SDK's
/// operations). The app lists the person's open issues and a team's backlog, an automation
/// files an issue from a form, and a scheduled run the next day refreshes the token first.
#[tokio::test]
async fn dir_047_replit_app_and_automation() {
    let s = Server::start().await;
    seed(&s);
    let mut t = oauth_user(&s, &s.token, "Replit", "read,write").await;
    let me = t.api.ok("query { viewer { id name assignedIssues(filter: {state: {type: {nin: [\"completed\", \"canceled\"]}}}) { nodes { identifier title state { name } } } } }", json!({})).await;
    assert_eq!(me["viewer"]["name"], "Ada Admin");
    assert_eq!(me["viewer"]["assignedIssues"]["nodes"][0]["identifier"], "TNG-1");
    let backlog = t.api.ok("query($k: String!) { issues(filter: {team: {key: {eq: $k}}, state: {type: {eq: \"backlog\"}}}) { nodes { identifier assignee { name } } } }", json!({"k": "TNG"})).await;
    assert_eq!(backlog["issues"]["nodes"][0]["identifier"], "TNG-2");
    let team_id = t.api.ok("query { teams { nodes { id key } } }", json!({})).await["teams"]["nodes"].as_array().unwrap().iter().find(|n| n["key"] == "TNG").unwrap()["id"].clone();
    let made = t.api.create_issue(json!({"teamId": team_id, "title": "Replit: feedback form says the CSV export is empty", "description": "Submitted through the Replit feedback app."})).await;
    assert_eq!(made["identifier"], "TNG-5");
    // The next morning's automation: the access token has expired, so it refreshes first.
    s.store.set_now(Some(s.store.now_ms() + 25 * 3600 * 1000));
    let stale = t.api.gql("query { viewer { id } }", json!({})).await;
    assert!(stale["errors"].is_array(), "an expired token is refused: {stale}");
    t.refresh().await;
    let open = t.api.ok("query { issues(filter: {title: {startsWith: \"Replit:\"}}) { nodes { identifier } } }", json!({})).await;
    assert_eq!(open["issues"]["nodes"][0]["identifier"], "TNG-5");
    s.store.set_now(None);
}

// ---- Dust -------------------------------------------------------------------------------

/// DIR-048 Dust: the dust-labs sync script, run with a personal API key in its `.env`, pages
/// through issues changed since its last run and reads each with what it upserts into a Dust
/// data source: comments, attachments, labels, relations, history, subscribers, parent and
/// children, cycle, project and the organization. A second run picks up only what changed.
#[tokio::test]
async fn dir_048_dust_syncs_issue_data() {
    let s = Server::start().await;
    seed(&s);
    s.native(&[
        m("issues", "i-1", "update", json!({"label_ids": ["bug"]})),
        m("issues", "i-child", "create", json!({"team_id": s.team, "title": "Virtualize board columns", "parent_id": "i-1"})),
        m("issue_relations", "r-1", "create", json!({"issue_id": "i-3", "related_issue_id": "i-1", "type": "blocks"})),
        m("attachments", "a-1", "create", json!({"issue_id": "i-1", "kind": "link", "url": "https://crash.example/report/42", "title": "Crash report 42"})),
    ]);
    // Sam picks it up: a history entry.
    s.store.mutate(&s.sam, None, &[m("issues", "i-1", "update", json!({"state_id": s.state("started")}))]).unwrap();
    let api = s.api_key();
    let org = api.ok("query { organization { name urlKey } }", json!({})).await;
    assert!(org["organization"]["name"].is_string());
    let q = "query Sync($after: String, $since: DateTimeOrDuration) { issues(first: 2, after: $after, filter: {updatedAt: {gte: $since}}, orderBy: updatedAt) {
        pageInfo { hasNextPage endCursor }
        nodes { id identifier title description url updatedAt priorityLabel state { name } team { key } project { name } cycle { number }
          labels { nodes { name } } parent { identifier } children { nodes { identifier } }
          comments { nodes { body user { name } } } attachments { nodes { title url } }
          relations { nodes { type relatedIssue { identifier } } } inverseRelations { nodes { type issue { identifier } } }
          subscribers { nodes { name } } history { nodes { createdAt } } } } }";
    let mut seen: Vec<Value> = vec![];
    let mut after = Value::Null;
    let since = "-P1Y";
    loop {
        let page = api.ok(q, json!({"after": after, "since": since})).await;
        seen.extend(page["issues"]["nodes"].as_array().unwrap().iter().cloned());
        if page["issues"]["pageInfo"]["hasNextPage"] != true {
            break;
        }
        after = page["issues"]["pageInfo"]["endCursor"].clone();
    }
    let by = |id: &str| seen.iter().find(|n| n["identifier"] == id).unwrap_or_else(|| panic!("{id} synced")).clone();
    assert!(seen.len() >= 5, "paged through every issue: {}", seen.len());
    let one = by("TNG-1");
    assert_eq!(one["labels"]["nodes"][0]["name"], "Bug");
    assert_eq!(one["children"]["nodes"][0]["identifier"], "TNG-5");
    assert_eq!(one["attachments"]["nodes"][0]["title"], "Crash report 42");
    assert_eq!(one["inverseRelations"]["nodes"][0]["issue"]["identifier"], "TNG-3");
    assert_eq!(one["cycle"]["number"].as_f64(), Some(1.0), "Cycle.number is a Float");
    assert_eq!(one["project"]["name"], "Sync v2");
    assert!(!one["subscribers"]["nodes"].as_array().unwrap().is_empty());
    assert!(!one["history"]["nodes"].as_array().unwrap().is_empty());
    assert_eq!(by("TNG-3")["comments"]["nodes"][0]["body"], "Seen on 1.4 too.");
    assert_eq!(by("TNG-5")["parent"]["identifier"], "TNG-1");
    // The next run: only issues changed since the last sync.
    let mark = seen.iter().map(|n| n["updatedAt"].as_str().unwrap().to_string()).max().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    s.native(&[m("issues", "i-2", "update", json!({"title": "Settings window forgets its size and position"}))]);
    let next = api.ok("query($since: DateTimeOrDuration) { issues(filter: {updatedAt: {gt: $since}}) { nodes { identifier title } } }", json!({"since": mark})).await;
    let changed: Vec<&str> = next["issues"]["nodes"].as_array().unwrap().iter().map(|n| n["identifier"].as_str().unwrap()).collect();
    assert_eq!(changed, vec!["TNG-2"]);
}

// ---- Lovable over MCP --------------------------------------------------------------------

/// DIR-052 Lovable MCP: Lovable's own MCP server sits beside the tracker's in one agent session
/// (here Claude Code, which signs in on a loopback callback). The agent reads the issue and its
/// spec from Tangent, has Lovable build and deploy, then hands the live URL back to the team:
/// a link on the issue, a comment, and the issue moved to In Review.
#[tokio::test]
async fn dir_052_lovable_mcp_session_hands_back_the_app() {
    let s = Server::start().await;
    seed(&s);
    let claude_code = connector(
        McpProfile { opens_stream: true, ..hosted("Claude Code", json!({"name": "claude-code", "version": "2.0.30"}), "2025-06-18", "claude-code/2.0.30") },
        "Claude Code",
        "http://localhost:54871/callback",
        ClientAuth::Public,
        "read write",
    );
    let mut c = OAuthMcp::connect(&s, &s.token, claude_code).await;
    let issue = c.session.call("get_issue", json!({"issue": "TNG-2"})).await;
    assert_eq!(issue["title"], "Settings window forgets its size");
    let spec = c.session.call("list_documents", json!({"project": "Sync v2"})).await;
    assert_eq!(spec["count"], 1);
    // Lovable built it (its own server, not Tangent's); the live URL comes back.
    let live = "https://settings-size-keeper.lovable.app";
    let after = c.session.call("update_issue", json!({"issue": "TNG-2", "state": "In Review", "links": [{"url": live, "title": "Lovable app: settings size keeper"}]})).await;
    assert_eq!(after["state"], "In Review");
    assert_eq!(after["attachments"][0]["url"], live);
    c.session.call("add_comment", json!({"issue": "TNG-2", "body": format!("Prototype is live at {live}; please try resizing and reopening.")})).await;
    assert_eq!(s.comments("i-2").len(), 1);
    c.refresh().await;
}

// ---- Clark ------------------------------------------------------------------------------

/// DIR-063 Clark: the person connects their workspace and approves read and issue-creation
/// permissions only. Clark identifies the workspace, lists teams, reads an issue by identifier,
/// searches, and files a focused issue from a chat. It may not update issues or comment; the
/// workspace may require an owner's approval first.
#[tokio::test]
async fn dir_063_clark_reads_and_files() {
    let s = Server::start().await;
    seed(&s);
    let t = oauth_user(&s, &s.token, "Clark", "read,issues:create").await;
    let org = t.api.ok("query { viewer { name } organization { name urlKey } teams { nodes { id key name } } }", json!({})).await;
    assert_eq!(org["viewer"]["name"], "Ada Admin");
    assert!(org["organization"]["urlKey"].is_string());
    let tng = org["teams"]["nodes"].as_array().unwrap().iter().find(|n| n["key"] == "TNG").unwrap()["id"].clone();
    let one = t.api.ok("query { issue(id: \"TNG-1\") { identifier title url } }", json!({})).await;
    assert_eq!(one["issue"]["title"], "Board crashes when a column has 500 cards");
    let hits = t.api.ok("query { searchIssues(term: \"archived projects\") { nodes { identifier } } }", json!({})).await;
    assert_eq!(hits["searchIssues"]["nodes"][0]["identifier"], "TNG-3");
    let made = t.api.create_issue(json!({"teamId": tng, "title": "Clark: onboarding checklist skips the invite step", "description": "From a chat with Priya about onboarding."})).await;
    let id = made["id"].as_str().unwrap().to_string();
    let upd = t.api.gql("mutation($id: String!) { issueUpdate(id: $id, input: {title: \"x\"}) { success } }", json!({"id": id})).await;
    assert!(upd["errors"].is_array(), "no updates with read + issues:create: {upd}");
    let cm = t.api.gql("mutation($id: String!) { commentCreate(input: {issueId: $id, body: \"x\"}) { success } }", json!({"id": id})).await;
    assert!(cm["errors"].is_array(), "no comments: {cm}");
}

// ---- Systemprompt.io ----------------------------------------------------------------------

/// DIR-064 Systemprompt.io: the mobile voice app signs in with OAuth (an app callback scheme)
/// and turns spoken requests into MCP calls: an issue with a detailed description, assignee,
/// priority and labels; a follow-up that the first one blocks (its dependency); several issues
/// updated at once; and a status report across a project and the current cycle.
#[tokio::test]
async fn dir_064_systemprompt_voice_commands() {
    let s = Server::start().await;
    seed(&s);
    let sp = connector(hosted("Systemprompt", json!({"name": "systemprompt-mcp-client", "version": "1.4.0"}), "2025-03-26", "systemprompt/1.4.0 (iOS)"), "systemprompt", "systemprompt://oauth/callback", ClientAuth::Public, "read write");
    let mut c = OAuthMcp::connect(&s, &s.token, sp).await;
    let first = c
        .session
        .call("create_issue", json!({"team": "TNG", "title": "Systemprompt: offline banner flickers on launch", "description": "Spoken: the offline banner flashes for a second on every cold launch, even online.", "assignee": "Sam Lee", "priority": "high", "labels": ["Bug"]}))
        .await;
    let a = first["identifier"].as_str().unwrap().to_string();
    let second = c.session.call("create_issue", json!({"team": "TNG", "title": "Systemprompt: add a launch reachability check", "blocked_by": [a.clone()], "related_to": ["TNG-1"]})).await;
    let b = second["identifier"].as_str().unwrap().to_string();
    assert_eq!(second["relations"]["blocked_by"], json!([a.clone()]));
    assert_eq!(second["relations"]["related"], json!(["TNG-1"]));
    let back = c.session.call("get_issue", json!({"issue": a})).await;
    assert_eq!(back["relations"]["blocks"], json!([b.clone()]), "the dependency shows from both ends");
    // Asking twice adds nothing.
    c.session.call("update_issue", json!({"issue": b, "blocked_by": [a.clone()]})).await;
    assert_eq!(s.store.with_conn(|cn| cn.query_row("SELECT COUNT(*) FROM issue_relations", [], |r| r.get::<_, i64>(0))).unwrap(), 2);
    // Two issues can't block each other: the reverse is refused, from either end, and so is
    // asking for both directions in one call.
    let err = c.session.call_err("update_issue", json!({"issue": a, "blocked_by": [b.clone()]})).await;
    assert!(err.contains("already blocks"), "{err}");
    let err = c.session.call_err("update_issue", json!({"issue": b, "blocks": [a.clone()]})).await;
    assert!(err.contains("already blocks"), "{err}");
    let err = c.session.call_err("create_issue", json!({"team": "TNG", "title": "Systemprompt: loop", "blocks": ["TNG-1"], "blocked_by": ["TNG-1"]})).await;
    assert!(err.contains("can't also block"), "{err}");
    assert_eq!(s.store.with_conn(|cn| cn.query_row("SELECT COUNT(*) FROM issue_relations WHERE type = 'blocks'", [], |r| r.get::<_, i64>(0))).unwrap(), 1, "only A blocks B");
    // "Move everything in Sync v2 that's in Todo to In Progress."
    let todo = c.session.call("search_issues", json!({"project": "Sync v2", "state": "Todo"})).await;
    for i in todo["issues"].as_array().unwrap() {
        c.session.call("update_issue", json!({"issue": i["identifier"], "state": "In Progress"})).await;
    }
    assert_eq!(c.session.call("search_issues", json!({"project": "Sync v2", "state": "Todo"})).await["count"], 0);
    // "How are Sync v2 and this cycle going?"
    let report = c.session.call("get_project", json!({"project": "Sync v2"})).await;
    assert_eq!(report["issues_by_status_type"]["started"], 1, "issue counts by status: {report}");
    let cycle = c.session.call("search_issues", json!({"team": "TNG", "cycle": "current"})).await;
    assert_eq!(cycle["count"], 3);
    assert!(c.session.call_err("create_issue", json!({"team": "TNG", "title": "x", "blocks": ["TNG-99"]})).await.contains("no issue"), "a dependency must be an issue that exists");
    c.refresh().await;
}

// ---- Gemini Enterprise ---------------------------------------------------------------------

/// DIR-065 Gemini Enterprise: the data source is authenticated per person. Gemini
/// searches, summarizes and analyzes: it finds issues and projects for a question, reads them
/// in full to summarize, counts the open work by priority, and creates an issue from the chat.
#[tokio::test]
async fn dir_065_gemini_enterprise() {
    let s = Server::start().await;
    seed(&s);
    let gemini = connector(hosted("Gemini Enterprise", json!({"name": "gemini-enterprise", "version": "1.0"}), "2025-06-18", "Google-Gemini-Enterprise"), "Gemini Enterprise", "https://vertexaisearch.cloud.google.com/oauth-redirect", ClientAuth::SecretPost, "read write");
    let mut c = OAuthMcp::connect(&s, &s.token, gemini).await;
    let hits = c.session.call("search", json!({"query": "sync"})).await;
    assert!(hits["results"].as_array().unwrap().iter().any(|r| r["id"] == "project:p-sync"));
    let summary = c.session.call("fetch", json!({"id": "project:p-sync"})).await;
    assert!(summary["metadata"]["issue_count"].as_u64().unwrap() >= 3);
    let open = c.session.call("search_issues", json!({"team": "TNG", "limit": 100})).await;
    let urgent_or_high = open["issues"].as_array().unwrap().iter().filter(|i| i["priority"].as_i64().is_some_and(|p| (1..=2).contains(&p))).count();
    assert_eq!(urgent_or_high, 1, "analysis: one high-priority issue open");
    let made = c.session.call("create_issue", json!({"team": "TNG", "title": "Gemini: summarize sync incidents weekly", "description": "Created from Gemini Enterprise."})).await;
    assert!(made["url"].as_str().unwrap().starts_with(&s.base));
    c.expire_and_recover(&s).await;
}

// ---- Attio --------------------------------------------------------------------------------

/// DIR-070 Attio Agents: a custom agent block in an Attio workflow calls the MCP server with
/// only the tools picked for it (read-only ones here): it searches issues, projects and
/// comments for what a customer reported, using the CRM record's words, and cites them.
#[tokio::test]
async fn dir_070_attio_agents() {
    let s = Server::start().await;
    seed(&s);
    s.store.mutate(&s.sam, None, &[m("comments", "c-acme", "create", json!({"issue_id": "i-1", "body": "Acme Corp hits this daily on their 600-card board."}))]).unwrap();
    let attio = connector(hosted("Attio", json!({"name": "attio", "version": "1.0.0"}), "2025-06-18", "Attio-Agents/1.0"), "Attio", "https://app.attio.com/oauth/mcp/callback", ClientAuth::Public, "read");
    let mut c = OAuthMcp::connect(&s, &s.token, attio).await;
    assert_eq!(c.scope, "read");
    let picked = ["search_issues", "get_issue", "list_comments", "get_project"];
    for t in picked {
        assert_eq!(c.session.tools.iter().find(|x| x["name"] == t).unwrap()["annotations"]["readOnlyHint"], true, "{t} can be enabled as a read tool");
    }
    let found = c.session.call("search_issues", json!({"text": "Acme"})).await;
    assert_eq!(found["issues"][0]["identifier"], "TNG-1", "comments are searched too");
    let thread = c.session.call("list_comments", json!({"issue": "TNG-1"})).await;
    assert!(thread["comments"][0]["body"].as_str().unwrap().contains("Acme Corp"));
    let project = c.session.call("get_project", json!({"project": found["issues"][0]["project"].as_str().unwrap()})).await;
    assert_eq!(project["name"], "Sync v2");
    assert!(found["issues"][0]["url"].as_str().unwrap().ends_with("/issue/TNG-1"), "a link to cite in the CRM");
    assert!(c.session.call_err("add_comment", json!({"issue": "TNG-1", "body": "x"})).await.contains("read-only"));
    c.refresh().await;
}

// ---- Notion ---------------------------------------------------------------------------------

/// DIR-075 Notion Custom Agents: added under Tools and access; Connect redirects to Tangent's
/// consent page. The agent turns a PRD into a project with issues, writes a weekly report of
/// milestones and blockers, and lists the tasks that still have no documentation.
#[tokio::test]
async fn dir_075_notion_custom_agents() {
    let s = Server::start().await;
    seed(&s);
    s.native(&[m("issue_relations", "r-b", "create", json!({"issue_id": "i-3", "related_issue_id": "i-1", "type": "blocks"})), m("milestones", "ms-1", "create", json!({"project_id": "p-sync", "name": "Beta"}))]);
    let notion = connector(hosted("Notion", json!({"name": "notion-mcp-client", "version": "1.0.0"}), "2025-06-18", "Notion-Agent"), "Notion", "https://www.notion.so/mcpoauthcallback", ClientAuth::SecretPost, "read write");
    let mut c = OAuthMcp::connect(&s, &s.token, notion).await;
    let project = c.session.call("create_project", json!({"name": "Shared inbox", "teams": ["TNG"], "description": "From the Notion PRD *Shared inbox*.", "status": "planned"})).await;
    assert_eq!(project["name"], "Shared inbox");
    for title in ["Notion: inbox data model", "Notion: assignment rules", "Notion: inbox empty state"] {
        let i = c.session.call("create_issue", json!({"team": "TNG", "title": title, "project": "Shared inbox"})).await;
        assert_eq!(i["project"], "Shared inbox");
    }
    let report = c.session.call("get_project", json!({"project": "Sync v2"})).await;
    assert!(report.to_string().contains("Beta"), "milestones: {report}");
    let blocked = c.session.call("get_issue", json!({"issue": "TNG-1"})).await;
    assert_eq!(blocked["relations"]["blocked_by"], json!(["TNG-3"]), "blockers for the report");
    // Tasks without documentation: issues of Sync v2 no page lives on.
    let issues = c.session.call("search_issues", json!({"project": "Sync v2"})).await;
    let mut undocumented = vec![];
    for i in issues["issues"].as_array().unwrap() {
        let docs = c.session.call("list_documents", json!({"issue": i["identifier"]})).await;
        if docs["count"] == 0 {
            undocumented.push(i["identifier"].as_str().unwrap().to_string());
        }
    }
    assert_eq!(undocumented.len(), 3);
    c.refresh().await;
}

// ---- Super ----------------------------------------------------------------------------------

/// DIR-076 Super: an admin connects the workspace; Super indexes a year of issues, comments and
/// projects (paged, `updatedAt` window), keeps it fresh from verified webhooks, and answers each
/// person only from what they can see: Sam's own grant never returns the private team's issue.
#[tokio::test]
async fn dir_076_super_indexes_with_permissions() {
    let s = Server::start().await;
    seed(&s);
    let ada = oauth_user(&s, &s.token, "Super", "read,admin").await;
    let mut index: Vec<String> = vec![];
    let mut after = Value::Null;
    loop {
        let page = ada.api.ok("query($a: String) { issues(first: 3, after: $a, filter: {updatedAt: {gte: \"-P1Y\"}}) { pageInfo { hasNextPage endCursor } nodes { identifier priority team { key } state { type } assignee { email } comments { nodes { body } } } } }", json!({"a": after})).await;
        index.extend(page["issues"]["nodes"].as_array().unwrap().iter().map(|n| n["identifier"].as_str().unwrap().to_string()));
        if page["issues"]["pageInfo"]["hasNextPage"] != true {
            break;
        }
        after = page["issues"]["pageInfo"]["endCursor"].clone();
    }
    assert!(index.contains(&"SEC-1".to_string()) && index.contains(&"TNG-3".to_string()), "{index:?}");
    let projects = ada.api.ok("query { projects { nodes { name status { name } } } }", json!({})).await;
    assert_eq!(projects["projects"]["nodes"][0]["name"], "Sync v2");
    // Real-time updates.
    let hook = WebhookReceiver::start().await;
    let (_, secret) = ada.api.webhook(&hook.url, &["Issue", "Comment"]).await;
    s.store.mutate(&s.sam, None, &[m("comments", "c-new", "create", json!({"issue_id": "i-2", "body": "Still happens after the resize fix."}))]).unwrap();
    let got = hook.verified(&secret, 1).await;
    assert_eq!(got[0]["type"], "Comment");
    // Filters a person asks with, answered with that person's own grant.
    let sam_token = s.store.create_token(&s.sam, "native").unwrap();
    let sam = oauth_user(&s, &sam_token, "Super", "read").await;
    let mine = sam.api.ok("query { issues(filter: {team: {key: {eq: \"TNG\"}}, priority: {lte: 2}, assignee: {email: {eq: \"ada@example.com\"}}}) { nodes { identifier } } }", json!({})).await;
    assert_eq!(mine["issues"]["nodes"][0]["identifier"], "TNG-1");
    let sams = sam.api.ok("query { issues(first: 100) { nodes { identifier } } }", json!({})).await;
    assert!(!sams.to_string().contains("SEC-1"), "Sam sees no private-team issue: {sams}");
    let hidden = sam.api.gql("query { searchIssues(term: \"signing key\") { nodes { identifier } } }", json!({})).await;
    assert!(!hidden.to_string().contains("SEC-1"));
}

// ---- Figma Make -------------------------------------------------------------------------------

/// DIR-077 Figma Make: each person adds and authenticates the MCP server from the chat box's
/// Connectors. It pulls issues, projects and documents into a prototype's context, then pushes
/// changes back: creates an issue with the prototype link and updates a project.
#[tokio::test]
async fn dir_077_figma_make() {
    let s = Server::start().await;
    seed(&s);
    let figma = connector(hosted("Figma Make", json!({"name": "figma-make", "version": "1.0.0"}), "2025-06-18", "Figma"), "Figma Make", "https://www.figma.com/mcp/oauth/callback", ClientAuth::Public, "read write");
    let mut c = OAuthMcp::connect(&s, &s.token, figma).await;
    let issue = c.session.call("get_issue", json!({"issue": "TNG-1"})).await;
    let project = c.session.call("get_project", json!({"project": "Sync v2"})).await;
    let doc = c.session.call("get_document", json!({"document": "Sync v2 spec"})).await;
    assert!(issue["title"].is_string() && project["name"] == "Sync v2" && doc["content"].as_str().unwrap().contains("2 seconds"));
    let proto = "https://www.figma.com/make/abc123/Board-Columns";
    let made = c.session.call("create_issue", json!({"team": "TNG", "title": "Figma Make: board column prototype review", "project": "Sync v2", "links": [{"url": proto, "title": "Figma Make prototype"}]})).await;
    assert_eq!(made["attachments"][0]["url"], proto);
    let p = c.session.call("update_project", json!({"project": "Sync v2", "description": "Prototype: board columns (Figma Make)."})).await;
    assert!(p.to_string().contains("Figma Make"), "{p}");
    c.expire_and_recover(&s).await;
}

// ---- Lovable --------------------------------------------------------------------------------

/// DIR-079 Lovable: added from the connectors panel; after OAuth the person picks which teams
/// Lovable may access (only TNG here). It reads the current cycle's issues, projects and cycles
/// to build a sprint view, creates and updates issues as it goes, and never sees SEC.
#[tokio::test]
async fn dir_079_lovable_builds_from_issues() {
    let s = Server::start().await;
    seed(&s);
    let lovable = connector(hosted("Lovable", json!({"name": "lovable", "version": "1.0.0"}), "2025-06-18", "Lovable"), "Lovable", "https://lovable.dev/oauth/callback", ClientAuth::Public, "read write");
    let team = s.team.clone();
    let mut c = OAuthMcp::connect_with(&s, &s.token, lovable, Teams::Only(&[team.as_str()])).await;
    let teams = c.session.call("list_teams", json!({})).await;
    let keys: Vec<&str> = list_of(&teams, "teams").iter().map(|t| t["key"].as_str().unwrap()).collect();
    assert_eq!(keys, vec!["TNG"], "only the picked team");
    let cycles = c.session.call("list_cycles", json!({"team": "TNG"})).await;
    assert_eq!(list_of(&cycles, "cycles")[0]["status"], "current");
    let sprint = c.session.call("search_issues", json!({"team": "TNG", "cycle": "current"})).await;
    assert_eq!(sprint["count"], 3);
    let projects = c.session.call("list_projects", json!({})).await;
    assert_eq!(list_of(&projects, "projects")[0]["name"], "Sync v2");
    let made = c.session.call("create_issue", json!({"team": "TNG", "title": "Lovable: sprint board prototype", "cycle": "current"})).await;
    c.session.call("update_issue", json!({"issue": made["identifier"], "state": "In Progress", "links": [{"url": "https://sprint-view.lovable.app", "title": "Sprint view"}]})).await;
    assert!(c.session.call_err("search_issues", json!({"team": "SEC"})).await.contains("no team"));
    assert!(c.session.call_err("create_issue", json!({"team": "SEC", "title": "x"})).await.contains("no team"));
    c.refresh().await;
    assert_eq!(list_of(&c.session.call("list_teams", json!({})).await, "teams").len(), 1, "the team limit survives a refresh");
}

// ---- Graph ------------------------------------------------------------------------------------

/// DIR-080 Graph: the Slack app's admin connects the workspace; Graph answers about sprint
/// progress (the active cycle's progress and scope history), stale tickets, cycle time from
/// started and completed times, and drafts release notes from completed work.
#[tokio::test]
async fn dir_080_graph_engineering_insights() {
    let s = Server::start().await;
    seed(&s);
    s.native(&[m("issues", "i-3", "update", json!({"state_id": s.state("started")}))]);
    s.native(&[m("issues", "i-3", "update", json!({"state_id": s.state("completed")}))]);
    let t = oauth_user(&s, &s.token, "Graph", "read").await;
    let sprint = t.api.ok("query { teams(filter: {key: {eq: \"TNG\"}}) { nodes { activeCycle { number progress scopeHistory completedScopeHistory issues { nodes { identifier state { type } } } } } } }", json!({})).await;
    let cycle = &sprint["teams"]["nodes"][0]["activeCycle"];
    assert_eq!(cycle["number"].as_f64(), Some(1.0));
    assert!(cycle["progress"].as_f64().unwrap() > 0.0, "one of three done: {cycle}");
    assert_eq!(cycle["issues"]["nodes"].as_array().unwrap().len(), 3);
    let later = format_ts(s.store.now_ms() + 30 * 24 * 3600 * 1000);
    let stale = t.api.ok("query($t: DateTimeOrDuration) { issues(filter: {updatedAt: {lt: $t}, completedAt: {null: true}}) { nodes { identifier } } }", json!({"t": later})).await;
    assert!(stale["issues"]["nodes"].as_array().unwrap().len() >= 2, "{stale}");
    let done = t.api.ok("query { issues(filter: {completedAt: {null: false}}) { nodes { identifier title startedAt completedAt } } }", json!({})).await;
    let three = done["issues"]["nodes"].as_array().unwrap().iter().find(|n| n["identifier"] == "TNG-3").unwrap().clone();
    assert!(three["startedAt"].is_string() && three["completedAt"].as_str() >= three["startedAt"].as_str(), "cycle time: {three}");
    let notes: Vec<String> = done["issues"]["nodes"].as_array().unwrap().iter().map(|n| format!("- {} ({})", n["title"].as_str().unwrap(), n["identifier"].as_str().unwrap())).collect();
    assert!(notes.iter().any(|l| l.contains("Search ignores archived projects (TNG-3)")));
}

// ---- Builder.io --------------------------------------------------------------------------------

/// DIR-082 Builder.io: the server is added by URL in Builder's MCP settings and an admin
/// authenticates and approves scopes. In Fusion, the agent shows the person's open and assigned
/// issues, reads one for context, and starts work on it (assign to me, In Progress).
#[tokio::test]
async fn dir_082_builder_io() {
    let s = Server::start().await;
    seed(&s);
    let builder = connector(hosted("Builder.io", json!({"name": "builder-fusion", "version": "1.0.0"}), "2025-06-18", "Builder.io-Fusion"), "Builder.io", "https://builder.io/api/v1/mcp/oauth/callback", ClientAuth::SecretBasic, "read write");
    let mut c = OAuthMcp::connect(&s, &s.token, builder).await;
    let mine = c.session.call("search_issues", json!({"assignee": "me", "state": "unstarted"})).await;
    assert_eq!(mine["issues"][0]["identifier"], "TNG-1");
    let open = c.session.call("search_issues", json!({"assignee": "none"})).await;
    assert!(open["issues"].as_array().unwrap().iter().any(|i| i["identifier"] == "TNG-3"));
    let ctx = c.session.call("get_issue", json!({"issue": "TNG-3"})).await;
    assert_eq!(ctx["comments"].as_array().unwrap().len(), 1);
    let started = c.session.call("update_issue", json!({"issue": "TNG-3", "assignee": "me", "state": "In Progress"})).await;
    assert_eq!(started["assignee"]["name"], "Ada Admin");
    assert_eq!(started["state"], "In Progress");
    c.refresh().await;
}

// ---- 11.ai -------------------------------------------------------------------------------------

/// DIR-085 11.ai: the voice assistant connects the integration and asks to use the MCP tools.
/// By voice: search issues, create one, and update it.
#[tokio::test]
async fn dir_085_eleven_ai_voice() {
    let s = Server::start().await;
    seed(&s);
    let eleven = connector(hosted("11.ai", json!({"name": "11ai", "version": "1.0.0"}), "2025-06-18", "ElevenLabs-11ai"), "11.ai", "https://11.ai/oauth/callback", ClientAuth::Public, "read write");
    let mut c = OAuthMcp::connect(&s, &s.token, eleven).await;
    let found = c.session.call("search_issues", json!({"text": "settings window"})).await;
    assert_eq!(found["issues"][0]["identifier"], "TNG-2");
    let made = c.session.call("create_issue", json!({"team": "TNG", "title": "11.ai: remind me to check the release notes", "assignee": "me", "due_date": "2030-01-10"})).await;
    let up = c.session.call("update_issue", json!({"issue": made["identifier"], "priority": "urgent"})).await;
    assert_eq!(up["priority_label"], "Urgent");
    c.expire_and_recover(&s).await;
}

// ---- Canva -------------------------------------------------------------------------------------

/// DIR-358 Canva AI Connector: any person connects with a standard OAuth flow (no admin needed)
/// and Canva AI pulls issues, projects and team data to design a sprint review from recently
/// completed issues and a status report from the current cycle. It only reads; a `read` grant
/// can't write. Disconnecting (revoking) ends the connection.
#[tokio::test]
async fn dir_358_canva_ai_connector() {
    let s = Server::start().await;
    seed(&s);
    let sam = s.store.create_token(&s.sam, "native").unwrap();
    let canva = connector(hosted("Canva", json!({"name": "canva-ai", "version": "1.0.0"}), "2025-06-18", "Canva-AI"), "Canva", "https://www.canva.com/apps/oauth/authorized", ClientAuth::Public, "read");
    let mut c = OAuthMcp::connect(&s, &sam, canva).await;
    let done = c.session.call("search_issues", json!({"state": "completed"})).await;
    assert_eq!(done["issues"][0]["identifier"], "TNG-4", "recently completed work for a sprint review");
    let cycle = c.session.call("search_issues", json!({"team": "TNG", "cycle": "current"})).await;
    let by_state: std::collections::BTreeMap<String, usize> = cycle["issues"].as_array().unwrap().iter().fold(Default::default(), |mut m, i| {
        *m.entry(i["state"].as_str().unwrap().to_string()).or_default() += 1;
        m
    });
    assert_eq!(by_state.values().sum::<usize>(), 3, "{by_state:?}");
    let teams = c.session.call("list_teams", json!({})).await;
    assert_eq!(list_of(&teams, "teams").len(), 1, "Sam's teams only");
    let users = c.session.call("list_users", json!({})).await;
    assert!(list_of(&users, "users").len() >= 2);
    assert!(c.session.call_err("create_issue", json!({"team": "TNG", "title": "x"})).await.contains("read-only"));
    c.refresh().await;
    let res = s.http.post(format!("{}/oauth/revoke", s.base)).header("content-type", "application/x-www-form-urlencoded").body(format!("token={}", c.access)).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(c.status_with(&c.access).await, 401, "disconnected");
}

// ---- "via <app>" ----------------------------------------------------------------------------

/// Wave 20 fix: an issue a person files through an app's OAuth grant (CodeRabbit over GraphQL,
/// Claude over MCP) records the app (`created_via`), so activity reads "Ada created the issue via
/// CodeRabbit" and `botActor` names the app. An app installed as its own actor
/// needs no marker (its actor is named after it), and a personal API key sets none.
#[tokio::test]
async fn person_grant_issues_say_which_app() {
    let s = Server::start().await;
    seed(&s);
    make_owner(&s);
    let via = |id: &str| s.store.with_conn(|c| c.query_row("SELECT created_via FROM issues WHERE id = ?1", [id], |r| r.get::<_, Option<String>>(0))).unwrap().map(|v| serde_json::from_str::<Value>(&v).unwrap());
    let create = "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { issue { id creator { name } botActor { name type } } } }";

    let rabbit = oauth_user(&s, &s.token, "CodeRabbit", "read write").await;
    let made = rabbit.api.ok(create, json!({"i": {"teamId": s.team, "title": "CodeRabbit: null check missing in sync resume"}})).await;
    let issue = &made["issueCreate"]["issue"];
    assert_eq!(issue["creator"]["name"], "Ada Admin", "the person is still the creator");
    assert_eq!(issue["botActor"], json!({"name": "CodeRabbit", "type": "oauthClient"}), "{made}");
    let id = issue["id"].as_str().unwrap();
    assert_eq!(via(id).unwrap()["name"], "CodeRabbit");
    assert_eq!(via(id).unwrap()["client_id"], rabbit.client_id.as_str());

    let claude = connector(hosted("Claude", json!({"name": "claude-ai", "version": "0.1.0"}), "2025-06-18", "Claude-User"), "Claude", "https://claude.ai/api/mcp/auth_callback", ClientAuth::SecretPost, "read write");
    let mut c = OAuthMcp::connect(&s, &s.token, claude).await;
    let made = c.session.call("create_issue", json!({"team": "TNG", "title": "Claude: sync badge flickers"})).await;
    let id = s.store.with_conn(|cn| cn.query_row("SELECT id FROM issues WHERE title = 'Claude: sync badge flickers'", [], |r| r.get::<_, String>(0))).unwrap();
    assert_eq!(via(&id).unwrap()["name"], "Claude", "{made}");

    // An install that acts as itself, and a personal key: no marker.
    let bot = oauth_install(&s, "TestOrchestrator", "read write", None).await;
    let made = bot.api.ok(create, json!({"i": {"teamId": s.team, "title": "Install: flaky test"}})).await;
    assert_eq!(via(made["issueCreate"]["issue"]["id"].as_str().unwrap()), None);
    let made = s.api_key().ok(create, json!({"i": {"teamId": s.team, "title": "Key: script issue"}})).await;
    assert_eq!(via(made["issueCreate"]["issue"]["id"].as_str().unwrap()), None);
    assert_eq!(made["issueCreate"]["issue"]["botActor"], Value::Null);
}
