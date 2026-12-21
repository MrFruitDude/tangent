//! Read-only share portals, client portals and roadmaps built outside the tracker (wave 20,
//! knowledge-previews): DIR-248 SteelSync, DIR-252 Lindie, DIR-261 Helium Rooms, DIR-227
//! Roadmark, DIR-236 CardBoard, DIR-282 Lucidlane, DIR-257 Alignear.
//!
//! Each app signs in with OAuth (a person's grant, or an admin's `actor=app` install when it
//! acts as itself and files requests for outside people with `createAsUser`), reads what its
//! page shows over GraphQL and keeps it current through an `updatedAt` cursor or signed
//! webhooks. What a portal shows publicly is the app's choice; what it can read is never more
//! than the grant allows.

use crate::kit::*;
use crate::knowledge_kit::*;
use crate::mcp_kit::*;
use serde_json::{Value, json};

async fn issue_update(api: &ApiKeyClient, id: &Value, input: Value) -> Value {
    api.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": id, "i": input})).await
}

/// Deliveries of `type`/`action` for the issue with this title (`data.title`).
fn deliveries<'a>(all: &'a [Value], ty: &str, action: &str) -> Vec<&'a Value> {
    all.iter().filter(|d| d["type"] == ty && d["action"] == action).collect()
}

/// DIR-248 SteelSync: share tracker data through private or public boards. An admin connects
/// SteelSync (OAuth, read); a board is a filter over teams with columns by status. The public
/// board leaves out private teams' work and shows titles and status only; the private board
/// (for signed-in colleagues) shows everything the grant reads. Boards refresh with an
/// `updatedAt` cursor.
#[tokio::test]
async fn dir_248_steelsync_public_and_private_boards() {
    let s = Server::start().await;
    let w = world(&s).await;
    let steel = oauth_user(&s, &s.token, "SteelSync", "read").await;
    let api = &steel.api;
    const BOARD: &str = "identifier title updatedAt priority state { name type position } team { key private } project { name }";
    let all = crawl(api, "issues", "orderBy: updatedAt, filter: $f", ", $f: IssueFilter", json!({"f": {"team": {"key": {"in": ["TNG", "SEC"]}}}}), BOARD, 50).await;
    assert_eq!(all.len(), 4, "the private board: everything Ada's grant reads");
    let public: Vec<&Value> = all.iter().filter(|i| i["team"]["private"] == false).collect();
    let mut columns: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for i in &public {
        columns.entry(s_(&i["state"]["name"])).or_default().push(s_(&i["title"]));
    }
    assert_eq!(
        columns,
        [("Done".to_string(), vec!["Dark mode".to_string()]), ("In Progress".into(), vec!["Login fails on Safari".into()]), ("Todo".into(), vec!["Export to CSV".into()])].into_iter().collect(),
        "the public board: TNG only, by status"
    );

    // Refresh: only new or changed cards.
    let since = cursor(&all);
    tick().await;
    let admin = s.api_key();
    admin.create_issue(json!({"teamId": s.team, "title": "Offline mode"})).await;
    let fresh = crawl(api, "issues", "orderBy: updatedAt, filter: $f", ", $f: IssueFilter", json!({"f": {"team": {"key": {"in": ["TNG", "SEC"]}}, "updatedAt": {"gt": since}}}), BOARD, 50).await;
    assert_eq!(titles(&fresh, "title"), ["Offline mode"]);
    // A member's own grant cannot widen a board past what that member sees.
    let sam = oauth_user(&s, &w.sam_token, "SteelSync (Sam)", "read").await;
    let theirs = crawl(&sam.api, "issues", "filter: $f", ", $f: IssueFilter", json!({"f": {"team": {"key": {"in": ["TNG", "SEC"]}}}}), "title", 50).await;
    assert!(!titles(&theirs, "title").contains(&"Rotate signing keys".to_string()));
}

/// DIR-252 Lindie: read-only share links for projects. Lindie reads a project (status, dates,
/// lead, progress), its milestones with their issues, its updates and its pages, and renders a
/// page anyone with the link can read. Revoking Lindie's access ends the link.
#[tokio::test]
async fn dir_252_lindie_project_share_link() {
    let s = Server::start().await;
    let w = world(&s).await;
    let lindie = oauth_user(&s, &s.token, "Lindie", "read").await;
    let page = lindie
        .api
        .ok(
            "query($id: String!) { project(id: $id) { name description url progress startDate targetDate status { name } lead { name }
               projectMilestones { nodes { name targetDate } }
               issues { nodes { identifier title state { name type } projectMilestone { name } } }
               projectUpdates { nodes { body health user { name } } }
               documents { nodes { title content } } } }",
            json!({"id": w.project_slug}),
        )
        .await;
    let p = &page["project"];
    assert_eq!((p["name"].as_str(), p["status"]["name"].as_str(), p["lead"]["name"].as_str()), (Some("Mobile launch"), Some("In Progress"), Some("Ada Admin")));
    let mut ms: Vec<(String, String)> = p["projectMilestones"]["nodes"].as_array().unwrap().iter().map(|m| (s_(&m["name"]), s_(&m["targetDate"]))).collect();
    ms.sort();
    assert_eq!(ms, [("Beta".to_string(), "2027-02-01".to_string()), ("GA".into(), "2027-03-31".into())]);
    let mut by_ms: Vec<(String, String)> = p["issues"]["nodes"].as_array().unwrap().iter().map(|i| (s_(&i["projectMilestone"]["name"]), s_(&i["title"]))).collect();
    by_ms.sort();
    assert_eq!(by_ms, [("Beta".to_string(), "Login fails on Safari".to_string()), ("GA".into(), "Export to CSV".into())]);
    assert_eq!(p["projectUpdates"]["nodes"], json!([{"body": "Beta build is with QA.", "health": "onTrack", "user": {"name": "Ada Admin"}}]));
    assert_eq!(p["documents"]["nodes"][0]["title"], "Release checklist");
    assert!(p["documents"]["nodes"][0]["content"].as_str().unwrap().contains("press kit"));

    lindie.revoke().await;
    let gone = lindie.api.gql("query($id: String!) { project(id: $id) { name } }", json!({"id": w.project_slug})).await;
    assert!(gone["errors"].is_array(), "the share link stops working: {gone}");
}

/// DIR-261 Helium Rooms: share boards with clients. An admin installs Helium Rooms as an app
/// (`actor=app`, `read,write`, webhook URL). A room shows a saved view's issues by status; a
/// client's comment from the room is posted as the app on the client's behalf
/// (`createAsUser`); changes in the tracker reach the room as signed webhooks.
#[tokio::test]
async fn dir_261_helium_rooms_client_boards() {
    let s = Server::start().await;
    let w = world(&s).await;
    let hook = WebhookReceiver::start().await;
    let helium = oauth_install(&s, "Helium Rooms", "read,write", Some(&hook.url)).await;
    let api = &helium.api;

    let room = api.ok("query($id: String!) { customView(id: $id) { name issues { nodes { id identifier title state { name type } } } } }", json!({"id": w.view})).await;
    assert_eq!(room["customView"]["name"], "Open bugs");
    assert_eq!(titles(room["customView"]["issues"]["nodes"].as_array().unwrap(), "title"), ["Dark mode", "Login fails on Safari"]);

    let c = api
        .ok(
            "mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success comment { id body botActor { name } } } }",
            json!({"i": {"issueId": w.login["id"], "body": "We still see this on our iPads.", "createAsUser": "Dana (Acme)", "displayIconUrl": "https://rooms.example/avatars/dana.png"}}),
        )
        .await;
    assert_eq!(c["commentCreate"]["comment"]["body"], "We still see this on our iPads.");
    let bot = c["commentCreate"]["comment"]["botActor"]["name"].as_str().unwrap_or_default().to_string();
    assert!(bot.contains("Dana (Acme)"), "the client is named on the comment: {c}");
    assert_eq!(s.comments(w.login["id"].as_str().unwrap()).last().unwrap(), "We still see this on our iPads.");

    // A teammate moves the issue: the room hears it.
    issue_update(&s.api_key(), &w.login["id"], json!({"stateId": s.state("completed")})).await;
    let secret = helium.webhook_secret.clone().expect("the app's signing secret");
    let mut got = vec![];
    for _ in 0..40 {
        got = hook.verified(&secret, 1).await;
        if !deliveries(&got, "Issue", "update").is_empty() {
            break;
        }
        tick().await;
    }
    let upd = deliveries(&got, "Issue", "update");
    assert!(upd.iter().any(|d| d["data"]["title"] == "Login fails on Safari" && d["data"]["state"]["name"] == "Done"), "{got:?}");
}

/// DIR-227 Roadmark: a shareable roadmap generated from an initiative. Roadmark reads the
/// initiative (owner, status, target date, latest update) and its projects, laid out by target
/// date with each project's status and progress. It reads as the person who connected it, so a
/// private team's project stays off a roadmap that person shares.
#[tokio::test]
async fn dir_227_roadmark_initiative_roadmap() {
    let s = Server::start().await;
    let w = world(&s).await;
    let roadmark = oauth_user(&s, &w.sam_token, "Roadmark", "read").await;
    const ROADMAP: &str = "query($id: String!) { initiative(id: $id) { name description url status targetDate owner { name }
        initiativeUpdates { nodes { body health } }
        projects { nodes { name url startDate targetDate progress status { name type } lead { name } } } } }";
    let d = roadmark.api.ok(ROADMAP, json!({"id": w.initiative_slug})).await;
    let i = &d["initiative"];
    assert_eq!((i["name"].as_str(), i["status"].as_str(), i["targetDate"].as_str(), i["owner"]["name"].as_str()), (Some("Grow mobile"), Some("Active"), Some("2027-06-30"), Some("Ada Admin")));
    assert_eq!(i["url"], format!("{}/initiative/{}", s.base, w.initiative_slug));
    assert_eq!(i["initiativeUpdates"]["nodes"], json!([{"body": "iOS beta next month.", "health": "onTrack"}]));
    let mut lanes: Vec<(String, String, String)> = i["projects"]["nodes"].as_array().unwrap().iter().map(|p| (s_(&p["targetDate"]), s_(&p["name"]), s_(&p["status"]["type"]))).collect();
    lanes.sort();
    assert_eq!(lanes, [("2027-03-31".to_string(), "Mobile launch".to_string(), "started".to_string()), ("2027-05-15".into(), "Android beta".into(), "planned".into())], "Pen test (SEC) is not Sam's to share");
    // Ada's roadmap of the same initiative includes it.
    let ada = oauth_user(&s, &s.token, "Roadmark (Ada)", "read").await;
    let d = ada.api.ok(ROADMAP, json!({"id": w.initiative_slug})).await;
    assert_eq!(d["initiative"]["projects"]["nodes"].as_array().unwrap().len(), 3);
    // The roadmap follows the tracker on its next refresh.
    s.native(&[m("projects", &w.android, "update", json!({"status": "started", "target_date": "2027-04-30"}))]);
    let d = roadmark.api.ok(ROADMAP, json!({"id": w.initiative_slug})).await;
    let android = d["initiative"]["projects"]["nodes"].as_array().unwrap().iter().find(|p| p["name"] == "Android beta").cloned().unwrap();
    assert_eq!((android["targetDate"].as_str(), android["status"]["type"].as_str()), (Some("2027-04-30"), Some("started")));
}

/// DIR-236 CardBoard: a release story map linked to issues. Rows are releases (the project's
/// milestones); CardBoard imports the project's issues under their milestone, pushes a new card
/// as an issue in a release with a link back to the card, moves a card to another release, and
/// picks up status changes through an `updatedAt` cursor.
#[tokio::test]
async fn dir_236_cardboard_release_story_map() {
    let s = Server::start().await;
    let w = world(&s).await;
    let cb = oauth_user(&s, &w.sam_token, "CardBoard", "read,write").await;
    let api = &cb.api;
    let map = api
        .ok(
            "query($id: String!) { project(id: $id) { id name teams { nodes { id key } } projectMilestones { nodes { id name targetDate } } issues { nodes { id identifier title updatedAt projectMilestone { name } state { name } } } } }",
            json!({"id": w.project_slug}),
        )
        .await;
    let p = &map["project"];
    let mut rows: Vec<String> = p["projectMilestones"]["nodes"].as_array().unwrap().iter().map(|m| s_(&m["name"])).collect();
    rows.sort();
    assert_eq!(rows, ["Beta", "GA"]);
    let issues = p["issues"]["nodes"].as_array().cloned().unwrap();
    let since = cursor(&issues);
    let team = s_(&p["teams"]["nodes"][0]["id"]);

    // A new card in the Beta release becomes an issue there, linked back to the card.
    let card = "https://app.cardboardit.example/maps/m-77/cards/c-12";
    let made = api.create_issue(json!({"teamId": team, "title": "Push notification opt-in", "projectId": w.project, "projectMilestoneId": w.beta})).await;
    api.ok("mutation($i: String!, $u: String!, $t: String) { attachmentLinkURL(issueId: $i, url: $u, title: $t) { success } }", json!({"i": made["id"], "u": card, "t": "CardBoard card"})).await;
    let row = s.issue(made["id"].as_str().unwrap());
    assert_eq!((row["project_id"].as_str(), row["milestone_id"].as_str()), (Some(w.project.as_str()), Some(w.beta.as_str())));
    // Moving a card to GA moves the issue.
    issue_update(api, &made["id"], json!({"projectMilestoneId": w.ga})).await;
    assert_eq!(s.issue(made["id"].as_str().unwrap())["milestone_id"], w.ga);

    // Status changes come back on refresh.
    tick().await;
    issue_update(&s.api_key(), &w.login["id"], json!({"stateId": s.state("completed")})).await;
    let fresh = api
        .ok("query($f: IssueFilter) { issues(filter: $f) { nodes { identifier state { type } projectMilestone { name } } } }", json!({"f": {"project": {"id": {"eq": w.project}}, "updatedAt": {"gt": since}}}))
        .await;
    let mut got: Vec<String> = fresh["issues"]["nodes"].as_array().unwrap().iter().map(|n| format!("{} {} {}", s_(&n["projectMilestone"]["name"]), s_(&n["state"]["type"]), s_(&n["identifier"]))).collect();
    got.sort();
    assert_eq!(got, [format!("Beta completed {}", s_(&w.login["identifier"])), format!("GA unstarted {}", s_(&made["identifier"]))]);
}

/// DIR-282 Lucidlane: branded client portals for tracker requests. An admin installs Lucidlane
/// (`actor=app`, `read,write`, webhook URL). A client's request becomes an issue made by the app
/// for the client (`createAsUser`) with a link to the portal ticket; the portal lists the
/// client's requests by that link with their status and the team's replies; the client's reply
/// is a comment in their name; a status change reaches the portal as a signed webhook.
#[tokio::test]
async fn dir_282_lucidlane_client_portal() {
    let s = Server::start().await;
    let w = world(&s).await;
    let hook = WebhookReceiver::start().await;
    let lucid = oauth_install(&s, "Lucidlane", "read,write", Some(&hook.url)).await;
    let api = &lucid.api;
    let portal = "https://acme.portal.lucidlane.example/requests";

    let req = api
        .create_issue(json!({"teamId": s.team, "title": "Add SSO for our staff", "description": "Requested by Priya Shah (Acme) through the client portal.", "labelIds": ["feedback"], "createAsUser": "Priya Shah (Acme)", "displayIconUrl": "https://acme.example/logo.png"}))
        .await;
    let ticket = format!("{portal}/r-101");
    api.ok("mutation($i: String!, $u: String!, $t: String) { attachmentLinkURL(issueId: $i, url: $u, title: $t) { success } }", json!({"i": req["id"], "u": ticket, "t": "Lucidlane request r-101"})).await;
    let row = s.issue(req["id"].as_str().unwrap());
    assert_eq!(row["title"], "Add SSO for our staff");
    let who = api.ok("query($id: String!) { issue(id: $id) { botActor { name } creator { name } labels { nodes { name } } } }", json!({"id": req["id"]})).await;
    assert!(who["issue"]["botActor"]["name"].as_str().unwrap_or_default().contains("Priya Shah (Acme)"), "{who}");
    assert_eq!(who["issue"]["labels"]["nodes"], json!([{"name": "Feedback"}]));

    // The team replies inside the tracker; the client answers from the portal.
    s.api_key().ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": req["id"], "body": "Which identity provider do you use?"}})).await;
    api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": req["id"], "body": "Okta.", "createAsUser": "Priya Shah (Acme)"}})).await;

    // The portal's list: the client's requests by their portal link, status and thread.
    let mine = api
        .ok("query($u: String!) { attachmentsForURL(url: $u) { nodes { issue { identifier title state { name } comments { nodes { body } } } } } }", json!({"u": ticket}))
        .await;
    let issue = &mine["attachmentsForURL"]["nodes"][0]["issue"];
    assert_eq!(issue["title"], "Add SSO for our staff");
    assert_eq!(issue["state"]["name"], "Triage", "an app's request lands in triage");
    let mut thread: Vec<String> = issue["comments"]["nodes"].as_array().unwrap().iter().map(|c| s_(&c["body"])).collect();
    thread.sort();
    assert_eq!(thread, ["Okta.", "Which identity provider do you use?"]);

    // Done in the tracker: the portal hears it.
    issue_update(&s.api_key(), &req["id"], json!({"stateId": s.state("completed")})).await;
    let secret = lucid.webhook_secret.clone().unwrap();
    let mut got = vec![];
    for _ in 0..40 {
        got = hook.verified(&secret, 1).await;
        if deliveries(&got, "Issue", "update").iter().any(|d| d["data"]["state"]["type"] == "completed") {
            break;
        }
        tick().await;
    }
    assert!(deliveries(&got, "Issue", "update").iter().any(|d| d["data"]["title"] == "Add SSO for our staff" && d["data"]["state"]["type"] == "completed"), "{got:?}");
    let _ = w;
}

/// DIR-257 Alignear: client portal, cycle reports, agent and client requests. An admin installs
/// Alignear (`actor=app`, `read,write`). A cycle report reads the active cycle's issues and
/// progress; a client's request is filed for the client (`createAsUser`); Alignear's agent files
/// a request through the MCP endpoint with the same token; the portal lists both with status.
#[tokio::test]
async fn dir_257_alignear_cycle_reports_and_requests() {
    let s = Server::start().await;
    let w = world(&s).await;
    let admin = s.api_key();
    let now = tangent_server::compat::db::now_ms();
    let fmt = tangent_server::time::format_ts;
    let cycle = admin
        .ok("mutation($i: CycleCreateInput!) { cycleCreate(input: $i) { cycle { id } } }", json!({"i": {"teamId": s.team, "name": "Sprint 12", "startsAt": fmt(now - 3 * 86_400_000), "endsAt": fmt(now + 4 * 86_400_000)}}))
        .await;
    let cycle = s_(&cycle["cycleCreate"]["cycle"]["id"]);
    for i in [&w.login, &w.dark] {
        issue_update(&admin, &i["id"], json!({"cycleId": cycle})).await;
    }
    let alignear = oauth_install(&s, "Alignear", "read,write", None).await;
    let api = &alignear.api;

    // Cycle report.
    let report = api
        .ok(
            "query($f: CycleFilter) { cycles(filter: $f) { nodes { name startsAt endsAt progress issues { nodes { identifier title completedAt state { type } } } } } }",
            json!({"f": {"team": {"key": {"eq": "TNG"}}, "isActive": {"eq": true}}}),
        )
        .await;
    let c = &report["cycles"]["nodes"][0];
    assert_eq!(c["name"], "Sprint 12");
    let issues = c["issues"]["nodes"].as_array().unwrap();
    assert_eq!(titles(issues, "title"), ["Dark mode", "Login fails on Safari"]);
    let done = issues.iter().filter(|i| i["state"]["type"] == "completed" && i["completedAt"].is_string()).count();
    assert_eq!(done, 1);
    assert!((c["progress"].as_f64().unwrap() - 0.5).abs() < 0.26, "{c}");

    // A client's request, filed for the client.
    let client = api.create_issue(json!({"teamId": s.team, "title": "Invoice export in PDF", "createAsUser": "Lee Park (Globex)", "labelIds": ["feedback"]})).await;
    // Alignear's agent files one over MCP with the same token.
    let mut agent = s.mcp();
    agent.token = alignear.access.clone();
    agent.initialize().await;
    let made = agent.tool("create_issue", json!({"team": "TNG", "title": "Agent: weekly status digest for Globex", "description": "Drafted by the Alignear agent from the client call."})).await;
    let made_title = made["title"].as_str().or(made["issue"]["title"].as_str()).unwrap_or_default().to_string();
    assert!(made_title.contains("weekly status digest") || s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issues WHERE title LIKE 'Agent:%'", [], |r| r.get::<_, i64>(0)).unwrap()) == 1, "{made}");

    // The portal: both requests and their status.
    let list = api.ok("query($f: IssueFilter) { issues(filter: $f) { nodes { title state { name } } } }", json!({"f": {"or": [{"labels": {"name": {"eq": "Feedback"}}}, {"title": {"startsWith": "Agent:"}}]}})).await;
    assert_eq!(titles(list["issues"]["nodes"].as_array().unwrap(), "title"), ["Agent: weekly status digest for Globex", "Invoice export in PDF"]);
    let who = api.ok("query($id: String!) { issue(id: $id) { botActor { name } } }", json!({"id": client["id"]})).await;
    assert!(who["issue"]["botActor"]["name"].as_str().unwrap_or_default().contains("Lee Park (Globex)"), "{who}");
}
