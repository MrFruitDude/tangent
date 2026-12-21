//! Agent frameworks and AI products that work in the tracker: Google ADK (DIR-049) and Postman
//! Agent Mode (DIR-060) over MCP; Agno (DIR-057), CleanSlate (DIR-050), Hookshot Proteges
//! (DIR-053), type.com (DIR-061), ContextStream (DIR-086), NEXUPIRA (DIR-123) and LangSmith Agent
//! Builder (DIR-152) over the GraphQL API, signed in the way each product's
//! directory page describes (an API key, a person's OAuth grant, or an admin's app install).
//! Myeline (DIR-071) is an external server covered in mcp_connectors.rs.

use crate::kit::*;
use crate::mcp_editors::seed_work;
use crate::mcp_kit::*;
use base64::Engine;
use serde_json::{Value, json};
use sha2::Digest;

/// A project spec page, a workspace page, and Sam's private page (Ada must not see it).
fn seed_documents(s: &Server) {
    s.native(&[
        m("documents", "d-spec", "create", json!({"title": "Sync v2 spec", "body": "# Goals\n\nSync must resume within 2 seconds after wake.\n\n## Out of scope\n\nOffline merge UI.", "project_id": "p-sync"})),
        m("documents", "d-handbook", "create", json!({"title": "Release handbook", "body": "Cut releases on Tuesdays.", "workspace": true})),
    ]);
    s.store.mutate(&s.sam, None, &[m("documents", "d-sam", "create", json!({"title": "Sam's scratch notes", "body": "salary thoughts"}))]).unwrap();
}

fn adk() -> McpProfile {
    McpProfile {
        product: "Google ADK",
        // McpToolset over StreamableHTTPConnectionParams: the MCP Python SDK's ClientSession.
        client_info: json!({"name": "mcp", "version": "0.1.0"}),
        asks: "2025-11-25",
        expects: "2025-11-25",
        capabilities: json!({}),
        user_agent: "python-httpx/0.28.1",
        opens_stream: true,
        lists_everything: false,
        // Gemini function declarations: names of at most 64 characters, starting with a letter.
        tool_prefix: "",
        max_tool_name: 64,
    }
}

fn postman() -> McpProfile {
    McpProfile {
        product: "Postman Agent Mode",
        client_info: json!({"name": "Postman", "version": "11.70.0"}),
        asks: "2025-06-18",
        expects: "2025-06-18",
        capabilities: json!({"roots": {"listChanged": false}}),
        user_agent: "PostmanRuntime/7.49.1",
        opens_stream: true,
        // Its MCP client shows tools, prompts and resources side by side.
        lists_everything: true,
        tool_prefix: "",
        max_tool_name: 64,
    }
}

/// DIR-049 Google ADK: an `McpToolset` agent with the API key in an `Authorization: Bearer`
/// header reads teams, states, the project and its documents, files and updates an issue and
/// discusses it in comments.
#[tokio::test]
async fn dir_049_google_adk_agent_over_mcp() {
    let s = Server::start().await;
    seed_work(&s);
    seed_documents(&s);
    let mut c = McpSession::connect(&s.base, &s.key, adk()).await;
    assert_eq!(list_of(&c.call("list_teams", json!({})).await, "items")[0]["key"], "TNG");
    let states = c.call("list_states", json!({"team": "TNG"})).await;
    assert!(list_of(&states, "items").iter().any(|st| st["name"] == "In Progress"));
    let project = c.call("get_project", json!({"project": "Sync v2"})).await;
    assert_eq!(project["name"], "Sync v2");
    // Documents: the project's pages and the workspace's, never another person's private page.
    let docs = c.call("list_documents", json!({})).await;
    let titles: Vec<&str> = list_of(&docs, "documents").iter().map(|d| d["title"].as_str().unwrap()).collect();
    assert!(titles.contains(&"Sync v2 spec") && titles.contains(&"Release handbook"), "{titles:?}");
    assert!(!titles.contains(&"Sam's scratch notes"));
    let in_project = c.call("list_documents", json!({"project": "Sync v2"})).await;
    assert_eq!(list_of(&in_project, "documents").len(), 1);
    let spec_id = list_of(&in_project, "documents")[0]["id"].as_str().unwrap().to_string();
    assert_eq!(list_of(&in_project, "documents")[0]["project"], "Sync v2");
    let found = c.call("list_documents", json!({"query": "tuesdays"})).await;
    assert_eq!(list_of(&found, "documents")[0]["title"], "Release handbook");
    let spec = c.call("get_document", json!({"document": spec_id})).await;
    assert!(spec["content"].as_str().unwrap().contains("resume within 2 seconds"));
    assert_eq!(spec["creator"]["email"], "ada@example.com");
    assert!(c.call_err("get_document", json!({"document": "d-sam"})).await.contains("no document"));
    // Work from the spec.
    let made = c.call("create_issue", json!({"team": "TNG", "title": "Resume sync within 2 s of wake", "description": "From the Sync v2 spec.", "project": "Sync v2", "state": "Todo"})).await;
    assert_eq!(made["identifier"], "TNG-4");
    c.call("update_issue", json!({"issue": "TNG-4", "state": "In Progress", "assignee": "me", "due_date": "2027-01-08"})).await;
    c.call("add_comment", json!({"issue": "TNG-4", "body": "Plan: debounce the reachability callback."})).await;
    let thread = c.call("list_comments", json!({"issue": "TNG-4"})).await;
    assert_eq!(thread["comments"].as_array().unwrap().len(), 1);
    let issue = s.issue("TNG-4");
    assert_eq!(issue["due_date"], "2027-01-08");
    assert_eq!(issue["assignee_id"], s.admin.as_str());
}

/// DIR-060 Postman Agent Mode: connects to the remote MCP server with OAuth (discovery, dynamic
/// registration with Postman's callback, PKCE), files an issue from failing API test results,
/// assigns and moves it, reads it back and adds the details; the refresh token keeps it working.
#[tokio::test]
async fn dir_060_postman_agent_mode_over_oauth_mcp() {
    let s = Server::start().await;
    seed_work(&s);
    let http = &s.http;
    // Discovery from the 401.
    let res = http.post(format!("{}/mcp", s.base)).header("content-type", "application/json").body(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 401);
    let challenge = res.headers()["www-authenticate"].to_str().unwrap().to_string();
    let prm_url = challenge.split('"').nth(1).unwrap().to_string();
    let prm = body_json(http.get(&prm_url).send().await.unwrap()).await;
    assert_eq!(prm["resource"], format!("{}/mcp", s.base));
    let asm = body_json(http.get(format!("{}/.well-known/oauth-authorization-server", prm["authorization_servers"][0].as_str().unwrap())).send().await.unwrap()).await;
    // Registration with Postman's OAuth callback; a public client.
    let callback = "https://oauth.pstmn.io/v1/callback";
    let res = http
        .post(asm["registration_endpoint"].as_str().unwrap())
        .header("content-type", "application/json")
        .body(json!({"client_name": "Postman", "redirect_uris": [callback], "token_endpoint_auth_method": "none", "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"]}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let client_id = body_json(res).await["client_id"].as_str().unwrap().to_string();
    let verifier = format!("pm-{}-{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let code_challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    let resource = format!("{}/mcp", s.base);
    let flow: Vec<(&str, String)> = vec![
        ("client_id", client_id.clone()),
        ("redirect_uri", callback.into()),
        ("response_type", "code".into()),
        ("scope", "read write".into()),
        ("state", "pm".into()),
        ("code_challenge", code_challenge),
        ("code_challenge_method", "S256".into()),
        ("resource", resource.clone()),
    ];
    let cookie = format!("tangent_oauth={}", s.token);
    let page = http.get(format!("{}?{}", asm["authorization_endpoint"].as_str().unwrap(), serde_urlencoded::to_string(&flow).unwrap())).header("cookie", &cookie).send().await.unwrap().text().await.unwrap();
    let at = page.find("name=\"csrf\" value=\"").expect("consent page") + 19;
    let csrf = page[at..at + page[at..].find('"').unwrap()].to_string();
    let mut form = flow.clone();
    form.extend([("csrf", csrf), ("decision", "approve".into()), ("team_mode", "all".into())]);
    let res = http.post(format!("{}/oauth/authorize", s.base)).header("cookie", &cookie).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(&form).unwrap()).send().await.unwrap();
    let loc = res.headers()["location"].to_str().unwrap().to_string();
    assert!(loc.starts_with(callback));
    let code = serde_urlencoded::from_str::<Vec<(String, String)>>(loc.split_once('?').unwrap().1).unwrap().into_iter().find(|(k, _)| k == "code").unwrap().1;
    let token_form = [("grant_type", "authorization_code"), ("code", &code), ("client_id", &client_id), ("redirect_uri", callback), ("code_verifier", &verifier), ("resource", &resource)];
    let tokens = body_json(http.post(asm["token_endpoint"].as_str().unwrap()).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(token_form).unwrap()).send().await.unwrap()).await;
    let access = tokens["access_token"].as_str().expect("access token").to_string();

    let mut c = McpSession::connect(&s.base, &access, postman()).await;
    let made = c
        .call(
            "create_issue",
            json!({"team": "TNG", "title": "GET /issues returns 500 when the team is archived", "labels": ["Bug"], "priority": "high",
                   "description": "Collection run *Issues API*, request `GET /issues?team=OLD`:\n\n- expected 200\n- got 500 `team archived`"}),
        )
        .await;
    assert_eq!(made["identifier"], "TNG-4");
    let moved = c.call("update_issue", json!({"issue": "TNG-4", "state": "In Progress", "assignee": "Sam Lee"})).await;
    assert_eq!(moved["assignee"]["name"], "Sam Lee");
    c.call("add_comment", json!({"issue": "TNG-4", "body": "Response body attached from run #482: `{\"error\":\"team archived\"}`"})).await;
    let back = c.call("get_issue", json!({"issue": "TNG-4"})).await;
    assert_eq!(back["state"], "In Progress");
    assert_eq!(back["comments"].as_array().unwrap().len(), 1);
    // A refreshed token carries on in the same session settings.
    let fresh = body_json(
        http.post(asm["token_endpoint"].as_str().unwrap())
            .header("content-type", "application/x-www-form-urlencoded")
            .body(serde_urlencoded::to_string([("grant_type", "refresh_token"), ("refresh_token", tokens["refresh_token"].as_str().unwrap()), ("client_id", &client_id)]).unwrap())
            .send()
            .await
            .unwrap(),
    )
    .await;
    c.auth = format!("Bearer {}", fresh["access_token"].as_str().unwrap());
    assert_eq!(c.call("search_issues", json!({"text": "archived"})).await["issues"][0]["identifier"], "TNG-4");
    assert_eq!(s.store.with_conn(|cn| cn.query_row("SELECT creator_id FROM issues WHERE number = 4", [], |r| r.get::<_, String>(0))).unwrap(), s.admin);
}

/// DIR-057 Agno: the `LinearTools` toolkit with a personal API key (sent bare), running each of
/// its functions: user details, issue details, create, update, a user's assigned issues, a
/// workflow state's issues and the high-priority issues.
#[tokio::test]
async fn dir_057_agno_linear_tools() {
    let s = Server::start().await;
    seed_work(&s);
    let api = s.api_key();
    let me = api.ok("query Me { viewer { id name email } }", json!({})).await;
    assert_eq!(me["viewer"]["email"], "ada@example.com");
    let detail = api.ok("query IssueDetails ($issueId: String!) { issue(id: $issueId) { id title description } }", json!({"issueId": "TNG-1"})).await;
    assert!(detail["issue"]["description"].as_str().unwrap().contains("500"));
    let created = api
        .ok(
            "mutation IssueCreate ($title: String!, $description: String!, $teamId: String!, $projectId: String!, $assigneeId: String!) { issueCreate(input: {title: $title, description: $description, teamId: $teamId, projectId: $projectId, assigneeId: $assigneeId}) { success issue { id title url } } }",
            json!({"title": "Triage: crash on launch with corrupted replica", "description": "Filed by the triage agent.", "teamId": s.team, "projectId": "p-sync", "assigneeId": s.sam}),
        )
        .await;
    assert_eq!(created["issueCreate"]["success"], true);
    let new_id = created["issueCreate"]["issue"]["id"].as_str().unwrap().to_string();
    assert!(created["issueCreate"]["issue"]["url"].as_str().unwrap().ends_with("/issue/TNG-4"));
    let updated = api
        .ok("mutation IssueUpdate ($issueId: String!, $title: String!) { issueUpdate(id: $issueId, input: {title: $title}) { success issue { id title state { id name } } } }", json!({"issueId": new_id, "title": "Crash on launch with a corrupted replica"}))
        .await;
    assert_eq!(updated["issueUpdate"]["issue"]["title"], "Crash on launch with a corrupted replica");
    let assigned = api.ok("query UserAssignedIssues($userId: String!) { user(id: $userId) { id name assignedIssues { nodes { id title } } } }", json!({"userId": s.sam})).await;
    let titles: Vec<&str> = assigned["user"]["assignedIssues"]["nodes"].as_array().unwrap().iter().map(|n| n["title"].as_str().unwrap()).collect();
    assert_eq!(titles.len(), 2, "{titles:?}");
    let todo = s.state("unstarted");
    let in_state = api.ok("query WorkflowStateIssues($workflowId: String!) { workflowState(id: $workflowId) { issues { nodes { title id } } } }", json!({"workflowId": todo})).await;
    // TNG-1, TNG-3 and the new issue (a new issue starts in the team's first unstarted state).
    assert_eq!(in_state["workflowState"]["issues"]["nodes"].as_array().unwrap().len(), 3);
    let high = api.ok("query HighPriorityIssues { issues(filter: { priority: {lte: 2} }) { nodes { id title priority } } }", json!({})).await;
    let high: Vec<&Value> = high["issues"]["nodes"].as_array().unwrap().iter().filter(|n| n["priority"].as_i64().unwrap_or(0) > 0).collect();
    assert_eq!(high.len(), 1);
    assert_eq!(high[0]["title"], "Board crashes when a column has 500 cards");
}

const CREATE: &str = "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success issue { id identifier title priority assignee { name } state { name } project { name } labels { nodes { name } } } } }";
const UPDATE: &str = "mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success issue { id identifier title priority assignee { name } state { name type } } } }";
const COMMENT: &str = "mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success comment { id body user { name } } } }";

fn state_named(s: &Server, name: &str) -> String {
    s.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND name = ?2", [&s.team, name], |r| r.get(0))).unwrap()
}

/// DIR-050 CleanSlate: connected with OAuth from its Plugins page; its agents list teams, find
/// issues by title, identifier or context, file one, change status, priority and owner, and post
/// a decision as a comment.
#[tokio::test]
async fn dir_050_cleanslate_agents() {
    let s = Server::start().await;
    seed_work(&s);
    let app = oauth_user(&s, &s.token, "CleanSlate", "read,write").await;
    let api = &app.api;
    let teams = api.ok("{ teams { nodes { id key name } } }", json!({})).await;
    assert_eq!(teams["teams"]["nodes"][0]["key"], "TNG");
    let by_title = api.find_issues("settings window").await;
    assert_eq!(by_title[0]["identifier"], "TNG-2");
    let by_id = api.ok("query($id: String!) { issue(id: $id) { identifier title } }", json!({"id": "TNG-3"})).await;
    assert_eq!(by_id["issue"]["title"], "Search ignores archived projects");
    let by_context = api.ok("query($t: String!) { searchIssues(term: $t) { nodes { identifier } } }", json!({"t": "column 500 cards"})).await;
    assert_eq!(by_context["searchIssues"]["nodes"][0]["identifier"], "TNG-1");
    let made = api.ok(CREATE, json!({"i": {"teamId": s.team, "title": "Onboarding checklist skips the import step", "description": "From the #support thread."}})).await;
    let id = made["issueCreate"]["issue"]["id"].as_str().unwrap().to_string();
    let changed = api.ok(UPDATE, json!({"id": id, "i": {"stateId": state_named(&s, "In Progress"), "priority": 1, "assigneeId": s.sam}})).await;
    let issue = &changed["issueUpdate"]["issue"];
    assert_eq!((issue["state"]["name"].as_str(), issue["priority"].as_i64(), issue["assignee"]["name"].as_str()), (Some("In Progress"), Some(1), Some("Sam Lee")));
    let note = api.ok(COMMENT, json!({"i": {"issueId": id, "body": "Decision: ship the fix in 1.5; Sam owns it."}})).await;
    assert_eq!(note["commentCreate"]["comment"]["user"]["name"], "Ada Admin", "a person's connection acts as that person");
}

/// DIR-053 Hookshot Proteges: an admin installs it for the workspace (writes appear as the app)
/// with its webhook; new issues, comments and status changes reach it signed; it reads the issue
/// with its project and comments, comments and moves the status as the app. A personal
/// connection acts as the person. Disconnecting revokes the token.
#[tokio::test]
async fn dir_053_hookshot_proteges() {
    let s = Server::start().await;
    make_owner(&s);
    seed_work(&s);
    let hook = WebhookReceiver::start().await;
    let app = oauth_install(&s, "Hookshot Proteges", "read,write", Some(&hook.url)).await;
    let secret = app.webhook_secret.clone().expect("the app has a signing secret");
    let me = app.api.ok("{ viewer { id name app } }", json!({})).await;
    assert_eq!((me["viewer"]["name"].as_str(), me["viewer"]["app"].as_bool()), (Some("Hookshot Proteges"), Some(true)));
    // Trigger: a new issue.
    s.native(&[m("issues", "i-new", "create", json!({"team_id": s.team, "title": "Invoice export shows the wrong currency", "project_id": "p-sync", "state_id": s.state("unstarted")}))]);
    let got = hook.verified(&secret, 1).await;
    let created = got.iter().find(|p| p["type"] == "Issue" && p["action"] == "create").expect("an Issue create event");
    assert_eq!(created["data"]["title"], "Invoice export shows the wrong currency");
    // Tool (read), then tool (write) as the app.
    let read = app.api.ok("query($id: String!) { issue(id: $id) { identifier project { name } comments { nodes { body } } } }", json!({"id": created["data"]["id"]})).await;
    assert_eq!(read["issue"]["project"]["name"], "Sync v2");
    let c = app.api.ok(COMMENT, json!({"i": {"issueId": "TNG-4", "body": "Protege: currency comes from the workspace locale; routing to billing."}})).await;
    assert_eq!(c["commentCreate"]["comment"]["user"]["name"], "Hookshot Proteges");
    app.api.ok(UPDATE, json!({"id": "TNG-4", "i": {"stateId": state_named(&s, "In Progress")}})).await;
    // Triggers: a person's comment and status change.
    s.native(&[m("comments", "c-ada", "create", json!({"issue_id": "i-new", "body": "Thanks, billing owns it."}))]);
    s.native(&[m("issues", "i-new", "update", json!({"state_id": state_named(&s, "Done")}))]);
    let got = hook.verified(&secret, 5).await;
    assert!(got.iter().any(|p| p["type"] == "Comment" && p["action"] == "create" && p["data"]["body"] == "Thanks, billing owns it."));
    assert!(got.iter().any(|p| p["type"] == "Issue" && p["action"] == "update" && p["updatedFrom"].get("stateId").is_some() && p["data"]["state"]["name"] == "Done"), "{got:#?}");
    // A personal connection acts as the person who connected.
    let personal = oauth_user(&s, &s.token, "Hookshot Proteges (personal)", "read,write").await;
    let c = personal.api.ok(COMMENT, json!({"i": {"issueId": "TNG-4", "body": "Personal Protege: closing note."}})).await;
    assert_eq!(c["commentCreate"]["comment"]["user"]["name"], "Ada Admin");
    // Disconnect: the revoked token no longer works.
    personal.revoke().await;
    let after = personal.api.gql("{ viewer { id } }", json!({})).await;
    assert!(after.get("errors").is_some() || after["data"]["viewer"].is_null(), "{after}");
}

/// DIR-061 type.com: a Space admin signs in with OAuth; automations file issues with team,
/// project, priority, assignee and labels, move and edit them, comment, create a project with a
/// milestone, link related issues, attach a PR and a doc, and react to issue and comment events
/// through a webhook.
#[tokio::test]
async fn dir_061_type_automations() {
    let s = Server::start().await;
    make_owner(&s);
    seed_work(&s);
    let app = oauth_user(&s, &s.token, "type", "read,write,admin").await;
    let api = &app.api;
    let hook = WebhookReceiver::start().await;
    let (_, secret) = api.webhook(&hook.url, &["Issue", "Comment"]).await;
    let made = api.ok(CREATE, json!({"i": {"teamId": s.team, "title": "QA: checkout fails on Safari 18", "projectId": "p-sync", "priority": 2, "assigneeId": s.sam, "labelIds": ["bug"]}})).await;
    let issue = &made["issueCreate"]["issue"];
    assert_eq!((issue["project"]["name"].as_str(), issue["assignee"]["name"].as_str(), issue["labels"]["nodes"][0]["name"].as_str()), (Some("Sync v2"), Some("Sam Lee"), Some("Bug")));
    let id = issue["id"].as_str().unwrap().to_string();
    let moved = api.ok(UPDATE, json!({"id": id, "i": {"stateId": state_named(&s, "In Review"), "title": "QA: checkout fails on Safari 18.1"}})).await;
    assert_eq!(moved["issueUpdate"]["issue"]["state"]["name"], "In Review");
    api.ok(COMMENT, json!({"i": {"issueId": id, "body": "QA findings: reproducible on 18.1 only."}})).await;
    let project = api.ok("mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { success project { id name } } }", json!({"i": {"name": "Checkout reliability", "teamIds": [s.team]}})).await;
    let pid = project["projectCreate"]["project"]["id"].as_str().unwrap().to_string();
    let ms = api.ok("mutation($i: ProjectMilestoneCreateInput!) { projectMilestoneCreate(input: $i) { success projectMilestone { id name } } }", json!({"i": {"projectId": pid, "name": "Safari fixed", "targetDate": "2027-01-15"}})).await;
    assert_eq!(ms["projectMilestoneCreate"]["projectMilestone"]["name"], "Safari fixed");
    let rel = api.ok("mutation($i: IssueRelationCreateInput!) { issueRelationCreate(input: $i) { success } }", json!({"i": {"issueId": id, "relatedIssueId": "TNG-1", "type": "related"}})).await;
    assert_eq!(rel["issueRelationCreate"]["success"], true);
    let pr = api.ok("mutation($id: String!, $u: String!, $t: String) { attachmentLinkURL(issueId: $id, url: $u, title: $t) { success } }", json!({"id": id, "u": "https://github.com/acme/shop/pull/88", "t": "Fix Safari checkout"})).await;
    assert_eq!(pr["attachmentLinkURL"]["success"], true);
    let doc = api.ok("mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success } }", json!({"i": {"issueId": id, "url": "https://docs.example.com/qa/safari", "title": "QA run notes"}})).await;
    assert_eq!(doc["attachmentCreate"]["success"], true);
    assert_eq!(s.attachments(&id).len(), 2);
    let rels: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issue_relations WHERE issue_id = ?1", [&id], |r| r.get(0))).unwrap();
    assert_eq!(rels, 1);
    // Events for its automations: a new issue and an incoming comment.
    s.store.mutate(&s.sam, None, &[m("issues", "i-sam", "create", json!({"team_id": s.team, "title": "Customer can't apply coupon"})), m("comments", "c-sam2", "create", json!({"issue_id": "i-1", "body": "Still crashing on 1.4.2"}))]).unwrap();
    // Its own create, update and comment were delivered too; Sam's two events follow them.
    let got = hook.verified(&secret, 5).await;
    assert!(got.iter().any(|p| p["type"] == "Issue" && p["data"]["title"] == "Customer can't apply coupon"), "{got:#?}");
    assert!(got.iter().any(|p| p["type"] == "Comment" && p["data"]["body"] == "Still crashing on 1.4.2"));
}

/// DIR-086 ContextStream: a read-only connection checks it is live, searches issues, lists them
/// by team, status, priority, assignee and having a due date, and reads recent activity. It
/// cannot write.
#[tokio::test]
async fn dir_086_contextstream_reads_context() {
    let s = Server::start().await;
    seed_work(&s);
    s.native(&[m("issues", "i-1", "update", json!({"due_date": "2026-12-31"}))]);
    let app = oauth_user(&s, &s.token, "ContextStream", "read").await;
    let api = &app.api;
    let me = api.ok("{ viewer { id name email } }", json!({})).await;
    assert_eq!(me["viewer"]["email"], "ada@example.com");
    let found = api.ok("query($t: String!) { searchIssues(term: $t, first: 10) { nodes { identifier title } } }", json!({"t": "settings"})).await;
    assert_eq!(found["searchIssues"]["nodes"][0]["identifier"], "TNG-2");
    let q = "query($f: IssueFilter) { issues(filter: $f, first: 50) { nodes { identifier } } }";
    let ids = |v: &Value| v["issues"]["nodes"].as_array().unwrap().iter().map(|n| n["identifier"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(ids(&api.ok(q, json!({"f": {"team": {"key": {"eq": "TNG"}}, "state": {"type": {"eq": "unstarted"}}}})).await).len(), 2);
    assert_eq!(ids(&api.ok(q, json!({"f": {"priority": {"eq": 2}}})).await), ["TNG-1"]);
    assert_eq!(ids(&api.ok(q, json!({"f": {"assignee": {"email": {"eq": "sam@example.com"}}}})).await), ["TNG-2"]);
    assert_eq!(ids(&api.ok(q, json!({"f": {"dueDate": {"null": false}}})).await), ["TNG-1"]);
    let recent = api.ok("{ issues(first: 5, orderBy: updatedAt) { nodes { identifier updatedAt state { name } comments { nodes { body } } } } }", json!({})).await;
    assert_eq!(recent["issues"]["nodes"][0]["identifier"], "TNG-1", "the most recently changed first");
    let refused = api.gql(CREATE, json!({"i": {"teamId": s.team, "title": "should not exist"}})).await;
    assert!(refused.get("errors").is_some(), "a read grant cannot write: {refused}");
    assert_eq!(s.issue_count(), 3);
}

/// DIR-123 NEXUPIRA: each person connects with OAuth (refresh tokens); a side-effect-free probe
/// confirms the link, then requests become issues, status changes, searches across teams and
/// projects, and comments. A refreshed token keeps working; disconnecting revokes it.
#[tokio::test]
async fn dir_123_nexupira_per_user_oauth() {
    let s = Server::start().await;
    seed_work(&s);
    s.native(&[m("team_members", "tm-sam", "create", json!({"team_id": s.team, "user_id": s.sam}))]);
    let sam_token = s.store.create_token(&s.sam, "native").unwrap();
    let mut app = oauth_user(&s, &sam_token, "NEXUPIRA", "read,write").await;
    assert!(app.refresh.is_some(), "a refresh token comes with the grant");
    let before = s.issue_count();
    let probe = app.api.ok("{ viewer { id name } organization { name } }", json!({})).await;
    assert_eq!(probe["viewer"]["name"], "Sam Lee");
    assert_eq!(s.issue_count(), before, "the probe changes nothing");
    let made = app.api.ok(CREATE, json!({"i": {"teamId": s.team, "title": "Add SSO to the admin console", "description": "Requested in chat: \"we need SSO for admins by Q1\".", "projectId": "p-sync"}})).await;
    let id = made["issueCreate"]["issue"]["id"].as_str().unwrap().to_string();
    app.refresh().await;
    let moved = app.api.ok(UPDATE, json!({"id": id, "i": {"stateId": state_named(&s, "Todo")}})).await;
    assert_eq!(moved["issueUpdate"]["issue"]["state"]["name"], "Todo");
    let found = app.api.ok("query($t: String!) { searchIssues(term: $t) { nodes { identifier team { key } project { name } } } }", json!({"t": "SSO"})).await;
    assert_eq!(found["searchIssues"]["nodes"][0]["project"]["name"], "Sync v2");
    let c = app.api.ok(COMMENT, json!({"i": {"issueId": id, "body": "Workflow step: notified #platform."}})).await;
    assert_eq!(c["commentCreate"]["comment"]["user"]["name"], "Sam Lee");
    app.revoke().await;
    let after = app.api.gql("{ viewer { id } }", json!({})).await;
    assert!(after.get("errors").is_some() || after["data"]["viewer"].is_null(), "{after}");
}

/// DIR-152 LangSmith Agent Builder: an issue tool added to an agent, connected with OAuth, turns
/// a PRD into issues, updates and assigns one, deletes another, and reads issues to summarize.
#[tokio::test]
async fn dir_152_langsmith_agent_builder() {
    let s = Server::start().await;
    seed_work(&s);
    let app = oauth_user(&s, &s.token, "LangSmith Agent Builder", "read,write").await;
    let api = &app.api;
    let prd = ["Export a board as CSV", "Import CSV into a team", "Show import errors inline"];
    let mut ids = vec![];
    for title in prd {
        let made = api.ok(CREATE, json!({"i": {"teamId": s.team, "title": title, "description": "From PRD: CSV round-trip."}})).await;
        ids.push(made["issueCreate"]["issue"]["id"].as_str().unwrap().to_string());
    }
    let upd = api.ok(UPDATE, json!({"id": ids[0], "i": {"title": "Export a board or list as CSV", "assigneeId": s.sam, "priority": 3}})).await;
    assert_eq!(upd["issueUpdate"]["issue"]["assignee"]["name"], "Sam Lee");
    let del = api.ok("mutation($id: String!) { issueDelete(id: $id) { success } }", json!({"id": ids[2]})).await;
    assert_eq!(del["issueDelete"]["success"], true);
    let left = api.issues(json!({"description": {"contains": "From PRD"}})).await;
    let titles: Vec<&str> = left.iter().map(|i| i["title"].as_str().unwrap()).collect();
    assert_eq!(titles.len(), 2, "{titles:?}");
    assert!(!titles.contains(&"Show import errors inline"));
    let summary = api.ok("{ issues(first: 50) { nodes { identifier title description state { name } assignee { name } } } }", json!({})).await;
    assert!(summary["issues"]["nodes"].as_array().unwrap().len() >= 5);
}

/// Wave 14 defects (mcp-header-clients): an `initialize` sent with a newer revision's
/// `MCP-Protocol-Version` header negotiates down instead of a 400 (later requests with an
/// unsupported header stay 400); `list_documents` reads each page's issue, initiative and team
/// in one pass with the same answers; `User.app` is right for every row of a list.
#[tokio::test]
async fn mcp_wave14_negotiation_document_places_and_app_users() {
    let s = Server::start().await;
    make_owner(&s);
    seed_work(&s);
    seed_documents(&s);
    let init = |header: &str, body: Value| {
        s.http
            .post(format!("{}/mcp", s.base))
            .header("authorization", format!("Bearer {}", s.key))
            .header("content-type", "application/json")
            .header("mcp-protocol-version", header.to_string())
            .body(body.to_string())
            .send()
    };
    let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2099-01-01", "capabilities": {}, "clientInfo": {"name": "future", "version": "9"}}});
    let res = init("2099-01-01", hello.clone()).await.unwrap();
    assert_eq!(res.status(), 200, "initialize negotiates, whatever the header says");
    assert_eq!(body_json(res).await["result"]["protocolVersion"], "2025-11-25");
    let res = init("2099-01-01", json!([hello])).await.unwrap();
    assert_eq!(res.status(), 200);
    let res = init("2099-01-01", json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).await.unwrap();
    assert_eq!(res.status(), 400, "other requests with an unsupported header stay 400");
    let res = init("2099-01-01", json!([hello, {"jsonrpc": "2.0", "id": 3, "method": "tools/list"}])).await.unwrap();
    assert_eq!(res.status(), 400, "a batch is negotiated only when it's all initialize");

    // Pages on issues and initiatives, listed together.
    let res = s.http.put(format!("{}/api/workspace/initiatives", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(json!({"enabled": true}).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 200);
    s.native(&[
        m("initiatives", "n-rel", "create", json!({"name": "Reliability"})),
        m("documents", "d-i1", "create", json!({"title": "Crash notes", "body": "500 cards", "issue_id": "i-1"})),
        m("documents", "d-i3", "create", json!({"title": "Search notes", "body": "archived", "issue_id": "i-3"})),
        m("documents", "d-sub", "create", json!({"title": "Crash repro", "body": "steps", "parent_id": "d-i1"})),
        m("documents", "d-n", "create", json!({"title": "Reliability plan", "body": "uptime", "initiative_id": "n-rel"})),
        m("documents", "d-t", "create", json!({"title": "Team notes", "body": "rota", "team_id": s.team})),
    ]);
    let mut c = McpSession::connect(&s.base, &s.key, adk()).await;
    let docs = c.call("list_documents", json!({})).await;
    let by_title = |t: &str| list_of(&docs, "documents").into_iter().find(|d| d["title"] == t).unwrap_or_else(|| panic!("{t} listed"));
    let crash = by_title("Crash notes");
    assert_eq!(crash["issue"], "TNG-1");
    assert_eq!(by_title("Crash repro")["issue"], "TNG-1", "a sub-page lives where its top page lives");
    assert_eq!(by_title("Team notes")["team"], "TNG");
    assert_eq!(by_title("Search notes")["issue"], "TNG-3");
    assert_eq!(by_title("Reliability plan")["initiative"], "Reliability");
    assert_eq!(by_title("Sync v2 spec")["project"], "Sync v2");
    let one = c.call("get_document", json!({"document": "d-sub"})).await;
    assert_eq!((one["issue"].as_str(), one["parent"]["title"].as_str()), (Some("TNG-1"), Some("Crash notes")));

    // `User.app` across a list: true for the installed app's user only.
    let app = oauth_install(&s, "Hookshot Proteges", "read,write", None).await;
    app.api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": "TNG-3", "body": "Triaged by the app"}})).await;
    s.api_key().ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": "TNG-3", "body": "Thanks"}})).await;
    let thread = s.api_key().ok("{ issue(id: \"TNG-3\") { comments { nodes { user { name app } } } } }", json!({})).await;
    let apps: Vec<(String, bool)> = thread["issue"]["comments"]["nodes"].as_array().unwrap().iter().map(|c| (c["user"]["name"].as_str().unwrap().to_string(), c["user"]["app"].as_bool().unwrap())).collect();
    assert_eq!(apps.len(), 3, "{apps:?}");
    assert!(apps.contains(&("Hookshot Proteges".into(), true)), "{apps:?}");
    assert!(apps.iter().filter(|(n, _)| n != "Hookshot Proteges").all(|(_, app)| !app), "{apps:?}");
}
