//! Link previews, knowledge search and share portals (wave 20, knowledge-previews).
//!
//! - INT-79 Notion: the OAuth-protected unfurl endpoint (`notion.rs`) Notion's Link Preview
//!   connection calls with each person's token.
//! - Knowledge tools that crawl the tracker (DIR-220 Glean, DIR-245 Guru) or search it
//!   (DIR-237 Cardinal), with `updatedAt` cursors.
//! - Docs and whiteboards that embed or preview tracker links (DIR-226 Slab, DIR-275 Slite,
//!   DIR-281 GitBook, DIR-259 Whimsical, DIR-273 Hypercontext), and Miro, which also creates and
//!   changes issues from the board (DIR-241).
//! - Read-only share portals and roadmaps built outside the tracker (DIR-248 SteelSync,
//!   DIR-252 Lindie, DIR-261 Helium Rooms, DIR-227 Roadmark, DIR-282 Lucidlane, DIR-257
//!   Alignear, DIR-236 CardBoard).
//!
//! Each scenario acts as the app over HTTP: it signs in with OAuth the way that app does, sends
//! the GraphQL it needs and checks the answers the way its UI would use them.

use crate::kit::*;
use crate::knowledge_kit::*;
use crate::mcp_kit::*;
use serde_json::{Value, json};

// ---- INT-79 Notion -------------------------------------------------------------------------

/// Where Notion's sign-in returns to (a stand-in on Notion's host; Tangent knows Notion's app by
/// that host, `notion::NOTION_HOSTS`).
const NOTION_CALLBACK: &str = "https://www.notion.so/externalintegrationauthcallback";

async fn notion_post(s: &Server, path: &str, auth: Option<&str>, body: Value) -> (u16, reqwest::header::HeaderMap, Value) {
    let mut req = s.http.post(format!("{}{path}", s.base)).header("content-type", "application/json").body(body.to_string());
    if let Some(a) = auth {
        req = req.bearer_auth(a);
    }
    let res = req.send().await.unwrap();
    let status = res.status().as_u16();
    let headers = res.headers().clone();
    (status, headers, body_json(res).await)
}

async fn notion_listing(s: &Server) -> Value {
    let res = s.http.get(format!("{}/api/integrations/directory", s.base)).bearer_auth(&s.token).send().await.unwrap();
    let d = body_json(res).await;
    d["entries"].as_array().unwrap().iter().find(|e| e["id"] == "notion").cloned().expect("a Notion listing")
}

fn attr<'a>(body: &'a Value, id: &str) -> &'a Value {
    let set = body["operations"][0]["set"].as_array().unwrap_or_else(|| panic!("no attributes: {body}"));
    set.iter().find(|a| a["id"] == id).unwrap_or_else(|| panic!("no `{id}` attribute in {body}"))
}

fn ids(body: &Value) -> Vec<String> {
    body["operations"][0]["set"].as_array().unwrap().iter().map(|a| s_(&a["id"])).collect()
}

/// INT-79 Notion: paste a tracker link (issue, project, initiative, view) into Notion and it
/// shows as a live preview or mention. Per-person setup: each person signs in once through
/// OAuth (Notion is an ordinary OAuth app with `read`); Notion then posts `{"uri"}` with that
/// person's token and renders the unfurl attributes.
#[tokio::test]
async fn int_79_notion_link_previews() {
    let s = Server::start().await;
    let w = world(&s).await;
    // An admin registers Notion's connection once (its sign-in returns to Notion); each person
    // then approves it for themselves the first time they paste a link. Sam goes first.
    let notion = register_at(&s, "Notion", None, NOTION_CALLBACK).await;
    let sam = authorize(&s, &notion, &w.sam_token, "read", NOTION_CALLBACK, &[]).await;
    let ident = s_(&w.login["identifier"]);
    let issue_url = format!("{}/issue/{ident}/login-fails-on-safari", s.base);

    // The issue: title, the Tangent mark, identifier and status colour for the mention, the
    // status as an enum, a body line, the assignee and the last change.
    let (st, _, body) = notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"uri": issue_url})).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["uri"], issue_url, "the answer names the address Notion asked for");
    assert_eq!(body["operations"][0]["path"], json!(["attributes"]));
    assert_eq!(ids(&body)[..2], ["title", "dev"], "title and dev come first; Notion requires both");
    assert_eq!(attr(&body, "title")["inline"]["title"], json!({"value": "Login fails on Safari", "section": "title"}));
    assert_eq!(attr(&body, "dev")["inline"]["plain_text"], json!({"value": "Tangent", "section": "secondary"}));
    assert_eq!(attr(&body, "itemId")["inline"]["plain_text"], json!({"value": ident, "section": "identifier"}), "the mention's left side");
    let started = s.state("started");
    let started_color = s.store.with_conn(|c| c.query_row("SELECT color FROM workflow_states WHERE id = ?1", [&started], |r| r.get::<_, String>(0))).unwrap();
    let rgb = attr(&body, "itemIcon")["inline"]["color"].clone();
    assert_eq!(rgb["section"], "entity");
    let hex = format!("#{:02x}{:02x}{:02x}", rgb["value"]["r"].as_u64().unwrap(), rgb["value"]["g"].as_u64().unwrap(), rgb["value"]["b"].as_u64().unwrap());
    assert_eq!(hex, started_color.to_lowercase(), "the status colour as Notion's r/g/b");
    let state = &attr(&body, "state")["inline"]["enum"];
    assert_eq!((state["value"].as_str(), state["section"].as_str()), (Some("In Progress"), Some("primary")), "{state}");
    assert!(state["color"]["r"].is_u64());
    assert_eq!(attr(&body, "description")["inline"]["plain_text"]["value"], "Safari 18 shows a blank page after sign-in.");
    assert_eq!(attr(&body, "owner")["inline"]["plain_text"], json!({"value": "Sam Rivera", "section": "avatar"}));
    let at = &attr(&body, "updated_at")["inline"]["datetime"];
    assert_eq!(at["section"], "secondary");
    assert!(at["value"].as_str().unwrap().starts_with("20"), "{at}");
    for a in body["operations"][0]["set"].as_array().unwrap() {
        assert_eq!(a["type"], "inline");
        let sub = a["inline"].as_object().unwrap();
        assert_eq!(sub.len(), 1, "one sub-type per attribute");
        let (kind, v) = sub.iter().next().unwrap();
        assert!(["title", "plain_text", "enum", "datetime", "date", "color"].contains(&kind.as_str()), "{kind}");
        assert!(["title", "identifier", "entity", "primary", "secondary", "body", "avatar"].contains(&v["section"].as_str().unwrap()), "{a}");
    }

    // Live: the next refresh shows the change.
    let api = s.api_key();
    api.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": w.login["id"], "i": {"stateId": s.state("completed"), "title": "Login fails on Safari 18"}})).await;
    let (_, _, again) = notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"uri": issue_url})).await;
    assert_eq!(attr(&again, "state")["inline"]["enum"]["value"], "Done");
    assert_eq!(attr(&again, "title")["inline"]["title"]["value"], "Login fails on Safari 18");

    // A project, an initiative, a saved view and a page.
    let (st, _, p) = notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"uri": format!("{}/project/{}", s.base, w.project_slug)})).await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(attr(&p, "title")["inline"]["title"]["value"], "Mobile launch");
    assert_eq!(attr(&p, "state")["inline"]["enum"]["value"], "Started");
    assert_eq!(attr(&p, "owner")["inline"]["plain_text"]["value"], "Ada Admin", "the lead");
    assert_eq!(attr(&p, "itemIcon")["inline"]["color"]["value"], json!({"r": 94, "g": 106, "b": 210}), "the project's own colour");
    assert_eq!(attr(&p, "description")["inline"]["plain_text"]["value"], "Ship the iOS app to the store.");
    let (st, _, i) = notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"uri": format!("{}/initiative/{}", s.base, w.initiative_slug)})).await;
    assert_eq!(st, 200, "{i}");
    assert_eq!(attr(&i, "title")["inline"]["title"]["value"], "Grow mobile");
    assert_eq!(attr(&i, "state")["inline"]["enum"]["value"], "Active");
    assert_eq!(attr(&i, "owner")["inline"]["plain_text"]["value"], "Ada Admin");
    let view_url = format!("{}/view/{}", s.base, w.view);
    let (st, _, v) = notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"uri": view_url})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(attr(&v, "title")["inline"]["title"]["value"], "Open bugs");
    assert_eq!(attr(&v, "itemId")["inline"]["plain_text"]["value"], "View");
    assert_eq!(attr(&v, "state")["inline"]["enum"]["value"], "0 open of 2", "TNG-1 is now done, TNG-3 was");
    assert_eq!(attr(&v, "state")["name"], "Issues");
    let (st, _, d) = notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"uri": format!("{}/document/{}", s.base, w.doc)})).await;
    assert_eq!(st, 200, "{d}");
    assert_eq!(attr(&d, "title")["inline"]["title"]["value"], "Release checklist");

    // What Sam may not see, and what is not a Tangent address, stays a plain link (404).
    let secret_url = format!("{}/issue/{}", s.base, s_(&w.secret["identifier"]));
    assert_eq!(notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"uri": secret_url})).await.0, 404, "a private team's issue");
    let ada = authorize(&s, &notion, &s.token, "read", NOTION_CALLBACK, &[]).await;
    assert_eq!(notion_post(&s, "/api/notion/unfurl", Some(&ada.access), json!({"uri": secret_url})).await.0, 200, "its member sees it");
    assert_eq!(notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"uri": "https://elsewhere.example/issue/TNG-1"})).await.0, 404);
    assert_eq!(notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"uri": format!("{}/settings", s.base)})).await.0, 404);
    assert_eq!(notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"nope": 1})).await.0, 400);
    // A form body works too.
    let res = s.http.post(format!("{}/api/notion/unfurl", s.base)).bearer_auth(&sam.access).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string([("uri", &issue_url)]).unwrap()).send().await.unwrap();
    assert_eq!(res.status(), 200);
    // Other spellings of the same links (a query string, a fragment, the identifier or id, the
    // short `/doc/` path) are the same preview, not new ones.
    for variant in [
        format!("{issue_url}?utm_source=notion#comment-1"),
        format!("{}/issue/{ident}", s.base),
        format!("{}/issue/{}", s.base, s_(&w.login["id"])),
        format!("{}/project/{}?tab=updates", s.base, w.project_slug),
        format!("{}/doc/{}#heading", s.base, w.doc),
    ] {
        assert_eq!(notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"uri": variant})).await.0, 200, "{variant}");
    }

    // Live previews are counted per person for Settings › Integrations, until Notion removes one.
    let live = |s: &Server| s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM link_unfurls WHERE deleted_at IS NULL", [], |r| r.get::<_, i64>(0)).unwrap());
    assert_eq!(live(&s), 6, "issue, project, initiative, view, page (Sam) and SEC-1 (Ada), whatever the spelling");
    // Another app may call the same endpoint, but its previews are not Notion's.
    let other = oauth_user(&s, &w.sam_token, "Notion clipper", "read").await;
    assert_eq!(notion_post(&s, "/api/notion/unfurl", Some(&other.access), json!({"uri": issue_url})).await.0, 200);
    assert_eq!(live(&s), 7, "the other app's preview is stored for that app");
    let entry = notion_listing(&s).await;
    assert_eq!((entry["health"]["state"].as_str(), entry["health"]["detail"].as_str()), (Some("connected"), Some("6 live previews for 2 people")));
    let (st, _, _) = notion_post(&s, "/api/notion/unfurl/delete", Some(&sam.access), json!({"uri": format!("{view_url}?ref=notion")})).await;
    assert_eq!(st, 200);
    assert_eq!(live(&s), 6, "removed under another spelling of the same link");
    assert_eq!(notion_listing(&s).await["health"]["detail"], "5 live previews for 2 people");
    let (st, _, _) = notion_post(&s, "/api/notion/unfurl/delete", Some(&sam.access), json!({"uri": format!("{}/issue/{}", s.base, s_(&w.login["id"]))})).await;
    assert_eq!(st, 200);
    assert_eq!(notion_listing(&s).await["health"]["detail"], "4 live previews for 2 people", "the issue, removed by its id address");

    // The preview contract is an app's: a personal API key or a native token gets 403.
    let key = s.api_key();
    let personal = key.auth.trim_start_matches("Bearer ").to_string();
    for token in [personal.as_str(), w.sam_token.as_str()] {
        let (st, _, body) = notion_post(&s, "/api/notion/unfurl", Some(token), json!({"uri": issue_url})).await;
        assert_eq!(st, 403, "{body}");
        assert_eq!(notion_post(&s, "/api/notion/unfurl/delete", Some(token), json!({"uri": issue_url})).await.0, 403);
    }
    assert_eq!(notion_listing(&s).await["health"]["detail"], "4 live previews for 2 people");

    // No token, a wrong one, or a revoked grant: 401 with a challenge, so Notion asks the
    // person to connect again.
    let (st, h, _) = notion_post(&s, "/api/notion/unfurl", None, json!({"uri": issue_url})).await;
    assert_eq!(st, 401);
    assert!(h["www-authenticate"].to_str().unwrap().starts_with("Bearer realm=\"tangent\""), "{:?}", h["www-authenticate"]);
    assert_eq!(notion_post(&s, "/api/notion/unfurl", Some("not-a-token"), json!({"uri": issue_url})).await.0, 401);
    sam.revoke().await;
    assert_eq!(notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"uri": issue_url})).await.0, 401);
    assert_eq!(notion_post(&s, "/api/notion/unfurl/delete", Some(&sam.access), json!({"uri": issue_url})).await.0, 401);
}

/// INT-79: a grant limited to some teams previews only those teams' work.
#[tokio::test]
async fn int_79_notion_team_limited_grant() {
    let s = Server::start().await;
    let w = world(&s).await;
    // Ada limits her Notion grant to SEC on the consent page.
    let notion = register_at(&s, "Notion", None, NOTION_CALLBACK).await;
    let token = authorize(&s, &notion, &s.token, "read", NOTION_CALLBACK, &[w.sec.as_str()]).await.access;
    let issue = format!("{}/issue/{}", s.base, s_(&w.login["identifier"]));
    let secret = format!("{}/issue/{}", s.base, s_(&w.secret["identifier"]));
    assert_eq!(notion_post(&s, "/api/notion/unfurl", Some(&token), json!({"uri": secret})).await.0, 200);
    assert_eq!(notion_post(&s, "/api/notion/unfurl", Some(&token), json!({"uri": issue})).await.0, 404, "TNG is outside the grant's teams");
}

/// INT-79 (privacy): a saved view that is not shared is its owner's alone. Sam sees the team it
/// lives in, but Ada's personal view in TNG never previews for him; it does for Ada.
#[tokio::test]
async fn int_79_notion_personal_view_stays_private() {
    let s = Server::start().await;
    let w = world(&s).await;
    s.store
        .mutate(&s.admin, None, &[m("views", "v-ada-own", "create", json!({"name": "Ada's triage", "shared": false, "team_id": s.team, "owner_id": s.admin, "filters": {"match": "all", "conditions": []}, "display": {}}))])
        .unwrap();
    let notion = register_at(&s, "Notion", None, NOTION_CALLBACK).await;
    let sam = authorize(&s, &notion, &w.sam_token, "read", NOTION_CALLBACK, &[]).await;
    let ada = authorize(&s, &notion, &s.token, "read", NOTION_CALLBACK, &[]).await;
    let url = format!("{}/view/v-ada-own", s.base);
    assert_eq!(notion_post(&s, "/api/notion/unfurl", Some(&sam.access), json!({"uri": url})).await.0, 404, "someone else's unshared view");
    let (st, _, body) = notion_post(&s, "/api/notion/unfurl", Some(&ada.access), json!({"uri": url})).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(attr(&body, "title")["inline"]["title"]["value"], "Ada's triage");
    // The apps' own preview call follows the same rule.
    let get = |token: &str| s.http.get(format!("{}/api/link-preview", s.base)).query(&[("url", &url)]).bearer_auth(token).send();
    assert_eq!(get(&w.sam_token).await.unwrap().status(), 404);
    assert_eq!(get(&s.token).await.unwrap().status(), 200);
}

// ---- knowledge search: Glean, Guru, Cardinal -------------------------------------------------

const CRAWL_ISSUE: &str = "id identifier title description url updatedAt archivedAt trashed team { id key private } labels { nodes { name } } comments { nodes { body user { email } } }";

fn emails(team: &Value) -> Vec<String> {
    let mut e: Vec<String> = team["members"]["nodes"].as_array().unwrap().iter().map(|u| s_(&u["email"])).collect();
    e.sort();
    e
}

/// DIR-220 Glean: enterprise search indexes the tracker. An admin connects Glean's OAuth app
/// (read); Glean crawls people and teams (for permissions: a private team's work is searchable
/// only by its members), then issues with their comments, projects and pages, page by page and
/// ordered by `updatedAt`, then only what changed since the last crawl (`updatedAt` cursor),
/// including trashed issues so it can drop them from the index.
#[tokio::test]
async fn dir_220_glean_crawl_with_permissions() {
    let s = Server::start().await;
    let w = world(&s).await;
    let glean = oauth_user(&s, &s.token, "Glean", "read").await;
    let api = &glean.api;

    // Identity crawl: people and team membership, to rebuild permissions.
    let d = api.ok("{ users { nodes { id name email active } } teams { nodes { id key name private members { nodes { id email } } } } }", json!({})).await;
    let people = titles(d["users"]["nodes"].as_array().unwrap(), "email");
    assert_eq!(people, ["ada@example.com", "sam.rivera@example.com", "sam@example.com"]);
    let teams = d["teams"]["nodes"].as_array().unwrap();
    let team = |k: &str| teams.iter().find(|t| t["key"] == k).cloned().unwrap();
    assert_eq!(team("SEC")["private"], true);
    assert_eq!(emails(&team("SEC")), ["ada@example.com"], "only SEC's members may find SEC's work");
    assert_eq!(team("TNG")["private"], false);

    // Full crawl, two at a time.
    let issues = crawl(api, "issues", "orderBy: updatedAt, includeArchived: true", "", json!({}), CRAWL_ISSUE, 2).await;
    assert_eq!(titles(&issues, "title"), ["Dark mode", "Export to CSV", "Login fails on Safari", "Rotate signing keys"]);
    let login = issues.iter().find(|i| i["title"] == "Login fails on Safari").unwrap();
    assert!(login["url"].as_str().unwrap().starts_with(&format!("{}/issue/TNG-", s.base)), "{login}");
    assert_eq!(login["comments"]["nodes"][0]["body"], "Happens only with third-party cookies blocked.");
    assert_eq!(login["comments"]["nodes"][0]["user"]["email"], "ada@example.com");
    let secret = issues.iter().find(|i| i["title"] == "Rotate signing keys").unwrap();
    assert_eq!(secret["team"]["private"], true, "Glean restricts this document to SEC's members");
    let projects = crawl(api, "projects", "orderBy: updatedAt", "", json!({}), "id name description url updatedAt lead { email } status { name type }", 2).await;
    assert_eq!(titles(&projects, "name"), ["Android beta", "Mobile launch", "Pen test"]);
    let docs = crawl(api, "documents", "orderBy: updatedAt", "", json!({}), "id title content url updatedAt creator { email } project { name }", 2).await;
    assert_eq!(titles(&docs, "title"), ["Release checklist"]);
    assert_eq!(docs[0]["url"], format!("{}/document/{}", s.base, w.doc), "a web address Glean can link to");
    assert!(docs[0]["content"].as_str().unwrap().contains("store review"));
    assert_eq!(docs[0]["project"]["name"], "Mobile launch");

    // Incremental crawl: only what changed since the last one.
    let (since, doc_since) = (cursor(&issues), cursor(&docs));
    tick().await;
    let admin = s.api_key();
    admin.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": w.export["id"], "i": {"title": "Export to CSV and XLSX"}})).await;
    s.native(&[m("documents", "d-faq", "create", json!({"title": "Beta FAQ", "body": "Who gets the beta?", "project_id": w.project}))]);
    let changed = crawl(api, "issues", "orderBy: updatedAt, includeArchived: true, filter: $f", ", $f: IssueFilter", json!({"f": {"updatedAt": {"gt": since}}}), CRAWL_ISSUE, 50).await;
    assert_eq!(titles(&changed, "title"), ["Export to CSV and XLSX"]);
    let new_docs = crawl(api, "documents", "orderBy: updatedAt, filter: $f", ", $f: DocumentFilter", json!({"f": {"updatedAt": {"gt": doc_since}}}), "id title url updatedAt", 50).await;
    assert_eq!(titles(&new_docs, "title"), ["Beta FAQ"]);

    // A trashed issue comes back flagged, so Glean removes it.
    let since = cursor(&changed);
    tick().await;
    admin.ok("mutation($id: String!) { issueDelete(id: $id) { success } }", json!({"id": w.dark["id"]})).await;
    let changed = crawl(api, "issues", "orderBy: updatedAt, includeArchived: true, filter: $f", ", $f: IssueFilter", json!({"f": {"updatedAt": {"gt": since}}}), CRAWL_ISSUE, 50).await;
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert_eq!((changed[0]["title"].as_str(), changed[0]["trashed"].as_bool()), (Some("Dark mode"), Some(true)));
    let live = crawl(api, "issues", "", "", json!({}), "title", 50).await;
    assert!(!titles(&live, "title").contains(&"Dark mode".to_string()), "a default crawl leaves it out");
}

/// DIR-245 Guru: AI answers from a knowledge base connected to the tracker. Each Guru user
/// connects their own account (OAuth with PKCE), so answers only draw on what that person can
/// see. Guru syncs issues and pages, answers a question from `searchIssues` (comments
/// included) and `searchDocuments` with links to cite, keeps up through an `updatedAt` cursor on
/// comments, and stops when the person disconnects.
#[tokio::test]
async fn dir_245_guru_answers_from_the_tracker() {
    let s = Server::start().await;
    let w = world(&s).await;
    let guru = oauth_user(&s, &w.sam_token, "Guru", "read").await;
    let api = &guru.api;

    let issues = crawl(api, "issues", "orderBy: updatedAt", "", json!({}), "id identifier title description url updatedAt", 50).await;
    assert_eq!(titles(&issues, "title"), ["Dark mode", "Export to CSV", "Login fails on Safari"], "SEC's work never reaches Sam's answers");
    let docs = crawl(api, "documents", "orderBy: updatedAt", "", json!({}), "id title content url updatedAt", 50).await;
    assert_eq!(titles(&docs, "title"), ["Release checklist"]);

    // "Why does login fail on Safari?" — the matching issue (by its comment) and a page, cited.
    let hits = api.ok("query($t: String!) { searchIssues(term: $t, first: 5, includeComments: true) { nodes { identifier title url comments { nodes { body } } } } }", json!({"t": "cookies"})).await;
    let nodes = hits["searchIssues"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1, "{hits}");
    assert_eq!(nodes[0]["identifier"], w.login["identifier"]);
    assert_eq!(nodes[0]["url"], format!("{}/issue/{}", s.base, s_(&w.login["identifier"])));
    let pages = api.ok("query($t: String!) { searchDocuments(term: $t, first: 5) { totalCount nodes { title url } } }", json!({"t": "store review"})).await;
    assert_eq!(pages["searchDocuments"]["nodes"], json!([{"title": "Release checklist", "url": format!("{}/document/{}", s.base, w.doc)}]));
    let none = api.ok("query($t: String!) { searchIssues(term: $t) { nodes { title } } }", json!({"t": "signing keys"})).await;
    assert_eq!(none["searchIssues"]["nodes"], json!([]), "the private team's issue is not an answer for Sam");

    // A new comment reaches Guru through the comments cursor.
    let comments = crawl(api, "comments", "orderBy: updatedAt", "", json!({}), "id body updatedAt issue { identifier }", 50).await;
    let since = cursor(&comments);
    tick().await;
    s.api_key().ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": w.login["id"], "body": "Fixed in Safari 18.2."}})).await;
    let fresh = crawl(api, "comments", "orderBy: updatedAt, filter: $f", ", $f: CommentFilter", json!({"f": {"updatedAt": {"gt": since}}}), "body issue { identifier }", 50).await;
    assert_eq!(fresh, vec![json!({"body": "Fixed in Safari 18.2.", "issue": {"identifier": w.login["identifier"]}})]);

    // Disconnecting stops the sync.
    guru.revoke().await;
    let after = guru.api.gql("{ issues { nodes { id } } }", json!({})).await;
    assert!(after["errors"].is_array(), "{after}");
}

/// DIR-237 Cardinal: find specs and customer feedback to align teams. Cardinal connects with
/// OAuth (read) and, for a topic, finds the specs (pages, searched and through their project)
/// and the projects, and the customer requests attached to the issues, so a team sees the spec
/// and the demand side by side.
#[tokio::test]
async fn dir_237_cardinal_specs_and_feedback() {
    let s = Server::start().await;
    let w = world(&s).await;
    s.store.mutate("", None, &[m("customer_settings", "customers", "update", json!({"enabled": true}))]).unwrap();
    let admin = s.api_key();
    let acme = admin.ok("mutation($i: CustomerCreateInput!) { customerCreate(input: $i) { customer { id } } }", json!({"i": {"name": "Acme", "domains": ["acme.com"]}})).await;
    admin
        .ok(
            "mutation($i: CustomerNeedCreateInput!) { customerNeedCreate(input: $i) { success } }",
            json!({"i": {"customerId": acme["customerCreate"]["customer"]["id"], "issueId": w.login["id"], "body": "Our iPad fleet runs Safari only.", "priority": 1}}),
        )
        .await;
    let cardinal = oauth_user(&s, &s.token, "Cardinal", "read").await;
    let api = &cardinal.api;

    // Specs for "beta": pages by text, projects by name, and the project's own pages.
    let found = api
        .ok(
            "query($t: String!, $p: String!) { searchDocuments(term: $t) { nodes { title url project { name } } } searchProjects(term: $p) { nodes { name url documents { nodes { title } } } } }",
            json!({"t": "beta", "p": "mobile"}),
        )
        .await;
    assert_eq!(found["searchDocuments"]["nodes"], json!([{"title": "Release checklist", "url": format!("{}/document/{}", s.base, w.doc), "project": {"name": "Mobile launch"}}]));
    assert_eq!(found["searchProjects"]["nodes"][0]["name"], "Mobile launch");
    assert_eq!(found["searchProjects"]["nodes"][0]["documents"]["nodes"], json!([{"title": "Release checklist"}]));
    assert_eq!(found["searchProjects"]["nodes"].as_array().unwrap().len(), 1);

    // Feedback beside the work: each issue's customer requests and its project's spec.
    let d = api
        .ok(
            "query($id: String!) { issue(id: $id) { identifier title needs { nodes { body priority customer { name } } } project { name documents { nodes { title url } } } } }",
            json!({"id": w.login["identifier"]}),
        )
        .await;
    let issue = &d["issue"];
    assert_eq!(issue["needs"]["nodes"], json!([{"body": "Our iPad fleet runs Safari only.", "priority": 1.0, "customer": {"name": "Acme"}}]));
    assert_eq!(issue["project"]["documents"]["nodes"][0]["title"], "Release checklist");
    // Pages filtered by title, as Cardinal's spec picker does.
    let picked = api.ok("query($f: DocumentFilter) { documents(filter: $f) { nodes { title } } }", json!({"f": {"title": {"containsIgnoreCase": "checklist"}}})).await;
    assert_eq!(picked["documents"]["nodes"], json!([{"title": "Release checklist"}]));
}

// ---- embeds and previews: Slab, Slite, GitBook, Whimsical, Hypercontext, Miro --------------

const ISSUE_CARD: &str = "identifier title url priorityLabel updatedAt state { name color type } assignee { name displayName } labels { nodes { name } }";

/// DIR-226 Slab: a knowledge base that embeds tracker content. Each Slab user connects with
/// OAuth (PKCE); a pasted issue or project link becomes a card (status, assignee, priority,
/// labels), and Slab's unified search lists issues, projects and pages. A link the person may
/// not open stays a plain link.
#[tokio::test]
async fn dir_226_slab_embeds_and_search() {
    let s = Server::start().await;
    let w = world(&s).await;
    let slab = oauth_user(&s, &w.sam_token, "Slab", "read").await;
    let api = &slab.api;
    let ident = s_(&w.login["identifier"]);

    let pasted = format!("{}/issue/{ident}/login-fails-on-safari", s.base);
    let key = issue_key(&pasted).unwrap();
    let card = api.ok(&format!("query($id: String!) {{ issue(id: $id) {{ {ISSUE_CARD} }} }}"), json!({"id": key})).await;
    let card = &card["issue"];
    assert_eq!(card["title"], "Login fails on Safari");
    assert_eq!(card["url"], format!("{}/issue/{ident}", s.base));
    assert_eq!((card["state"]["name"].as_str(), card["state"]["type"].as_str()), (Some("In Progress"), Some("started")));
    assert!(card["state"]["color"].as_str().unwrap().starts_with('#'));
    assert_eq!(card["assignee"]["name"], "Sam Rivera");
    assert_eq!(card["priorityLabel"], "High");
    assert_eq!(card["labels"]["nodes"], json!([{"name": "Bug"}]));

    let (kind, key) = link_key(&format!("{}/project/{}", s.base, w.project_slug)).unwrap();
    assert_eq!(kind, "project");
    let p = api.ok("query($id: String!) { project(id: $id) { name url progress targetDate lead { name } status { name type } } }", json!({"id": key})).await;
    assert_eq!(p["project"]["name"], "Mobile launch");
    assert_eq!(p["project"]["url"], format!("{}/project/{}", s.base, w.project_slug));
    assert_eq!((p["project"]["status"]["type"].as_str(), p["project"]["lead"]["name"].as_str(), p["project"]["targetDate"].as_str()), (Some("started"), Some("Ada Admin"), Some("2027-03-31")));

    // Unified search.
    let found = api
        .ok("query($t: String!) { searchIssues(term: $t) { nodes { identifier title } } searchProjects(term: $t) { nodes { name } } searchDocuments(term: $t) { nodes { title } } }", json!({"t": "beta"}))
        .await;
    assert_eq!(found["searchDocuments"]["nodes"], json!([{"title": "Release checklist"}]));
    let found = api.ok("query($t: String!) { searchIssues(term: $t) { nodes { title } } searchProjects(term: $t) { nodes { name } } }", json!({"t": "csv"})).await;
    assert_eq!(found["searchIssues"]["nodes"], json!([{"title": "Export to CSV"}]));
    assert_eq!(found["searchProjects"]["nodes"], json!([]));
    let found = api.ok("query($t: String!) { searchProjects(term: $t) { nodes { name } } }", json!({"t": "pen test"})).await;
    assert_eq!(found["searchProjects"]["nodes"], json!([]), "SEC's project is not Sam's to find");

    // A private team's link: not found, so Slab leaves it a plain link.
    let secret = api.gql("query($id: String!) { issue(id: $id) { title } }", json!({"id": w.secret["identifier"]})).await;
    assert!(secret["errors"].is_array() && secret["data"]["issue"].is_null(), "{secret}");
}

async fn slite_poll(api: &ApiKeyClient, embedded: &[String], since: &str) -> Vec<Value> {
    let d = api.ok("query($f: IssueFilter) { issues(filter: $f, includeArchived: true) { nodes { id title trashed updatedAt state { name } } } }", json!({"f": {"id": {"in": embedded}, "updatedAt": {"gt": since}}})).await;
    d["issues"]["nodes"].as_array().cloned().unwrap()
}

/// DIR-275 Slite: embed and preview issues in Slite docs. The embed is a card with the
/// description's opening and the due date; previews stay current by asking only for embedded
/// issues changed since the last look (`id in` + `updatedAt gt`), and an issue moved to the trash
/// shows as removed.
#[tokio::test]
async fn dir_275_slite_embeds_stay_current() {
    let s = Server::start().await;
    let w = world(&s).await;
    let slite = oauth_user(&s, &w.sam_token, "Slite", "read").await;
    let api = &slite.api;
    let embedded = [s_(&w.login["id"]), s_(&w.export["id"])];

    let first = api.ok("query($f: IssueFilter) { issues(filter: $f) { nodes { id identifier title description dueDate url updatedAt trashed state { name color } assignee { name } } } }", json!({"f": {"id": {"in": embedded}}})).await;
    let nodes = first["issues"]["nodes"].as_array().unwrap();
    assert_eq!(titles(nodes, "title"), ["Export to CSV", "Login fails on Safari"]);
    let login = nodes.iter().find(|n| n["id"] == embedded[0]).unwrap();
    assert!(login["description"].as_str().unwrap().starts_with("Safari 18 shows a blank page"));
    let since = cursor(nodes);

    // Nothing changed: nothing to redraw.
    assert!(slite_poll(api, &embedded, &since).await.is_empty());
    tick().await;
    let admin = s.api_key();
    admin.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": w.login["id"], "i": {"stateId": s.state("completed")}})).await;
    let changed = slite_poll(api, &embedded, &since).await;
    assert_eq!(changed.len(), 1);
    assert_eq!((changed[0]["title"].as_str(), changed[0]["state"]["name"].as_str()), (Some("Login fails on Safari"), Some("Done")));

    // Trashed: the embed says so.
    let since = cursor(&changed);
    tick().await;
    admin.ok("mutation($id: String!) { issueDelete(id: $id) { success } }", json!({"id": w.export["id"]})).await;
    let changed = slite_poll(api, &embedded, &since).await;
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert_eq!((changed[0]["title"].as_str(), changed[0]["trashed"].as_bool()), (Some("Export to CSV"), Some(true)));
}

/// The GitBook integration's own query (integrations/linear/src/linear/operations.graphql
/// in GitbookIO/integrations, MIT): the `Issue` fragment its embed block renders.
const GITBOOK_ISSUE: &str = r#"
fragment Issue on Issue {
    __typename trashed url identifier priorityLabel previousIdentifiers customerTicketCount branchName
    cycle { id } dueDate estimate description title number updatedAt boardOrder sortOrder subIssueSortOrder
    parent { id } priority project { id } team { id } archivedAt createdAt autoArchivedAt autoClosedAt
    canceledAt completedAt startedAt snoozedUntilAt id
    assignee { id name displayName avatarUrl }
    creator { id } snoozedBy { id }
    state { type name color position }
}
query issue($id: String!) { issue(id: $id) { ...Issue } }
"#;

/// GitBook's `extractLinearIssueIdFromLink`, with its domain pointed at this server: the path
/// must read `/<workspace>/issue/<id>`.
fn gitbook_issue_id(link: &str, host: &str) -> Option<String> {
    let (scheme_host, path) = link.split_once("://").map(|(_, r)| r.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((r, "/".into())))?;
    if scheme_host != host {
        return None;
    }
    let parts: Vec<&str> = path.split(['?', '#']).next()?.split('/').skip(1).collect();
    let (issue_path, issue_id) = (parts.get(1)?, parts.get(2)?);
    (*issue_path == "issue").then(|| issue_id.to_string())
}

/// DIR-281 GitBook: embed issues in documentation pages. GitBook's integration is a
/// confidential OAuth app (client secret, default `read`); a link pasted in the editor unfurls
/// through its URL parser and the embed block renders the result of its `issue` query. Tangent
/// serves the address the parser expects (`/<workspace>/issue/<id>/<slug>`) as an
/// alias of `/issue/<id>`.
#[tokio::test]
async fn dir_281_gitbook_embeds_issues() {
    let s = Server::start().await;
    let w = world(&s).await;
    let gitbook = oauth_user(&s, &s.token, "GitBook", "read").await;
    let host = s.base.trim_start_matches("http://").to_string();
    let ident = s_(&w.login["identifier"]);
    let link = format!("{}/tangent/issue/{ident}/login-fails-on-safari", s.base);
    let id = gitbook_issue_id(&link, &host).expect("the parser finds the identifier");
    assert_eq!(id, ident);
    assert_eq!(gitbook_issue_id("https://elsewhere.example/acme/issue/TNG-1", &host), None);
    // The same address opens the issue in a browser (the embed's "open" action).
    let res = s.http.get(&link).header("accept", "text/html").send().await.unwrap();
    assert!(res.status().is_success() || res.status().is_redirection(), "{}", res.status());
    let body = res.text().await.unwrap_or_default();
    assert!(body.contains(&format!("tangent://issue/{ident}")) || body.is_empty(), "the hand-off page names the issue: {body}");

    let d = gitbook.api.gql(GITBOOK_ISSUE, json!({"id": id})).await;
    assert!(d.get("errors").is_none(), "every field of GitBook's fragment resolves: {d}");
    let i = &d["data"]["issue"];
    assert_eq!(i["__typename"], "Issue");
    assert_eq!((i["title"].as_str(), i["identifier"].as_str(), i["trashed"].as_bool()), (Some("Login fails on Safari"), Some(ident.as_str()), Some(false)));
    assert_eq!((i["state"]["name"].as_str(), i["priorityLabel"].as_str(), i["assignee"]["name"].as_str()), (Some("In Progress"), Some("High"), Some("Sam Rivera")));
    assert!(i["description"].as_str().unwrap().contains("blank page"));
    assert_eq!(i["previousIdentifiers"], json!([]));
    assert!(i["project"]["id"].is_string() && i["team"]["id"].is_string());
    // Disconnected: the embed falls back to its generic card.
    gitbook.revoke().await;
    assert!(gitbook.api.gql(GITBOOK_ISSUE, json!({"id": id})).await["errors"].is_array());
}

/// DIR-259 Whimsical: preview issues and projects inside Whimsical boards. Each person connects
/// with OAuth (PKCE); an issue link becomes a card, a project link a card with its status,
/// dates, lead and a progress bar counted from its issues' states. Cards refresh on open.
#[tokio::test]
async fn dir_259_whimsical_issue_and_project_cards() {
    let s = Server::start().await;
    let w = world(&s).await;
    let whimsical = oauth_user(&s, &w.sam_token, "Whimsical", "read").await;
    let api = &whimsical.api;
    let card = api.ok("query($id: String!) { issue(id: $id) { identifier title url priority estimate state { name type color } assignee { name } } }", json!({"id": w.login["identifier"]})).await;
    assert_eq!((card["issue"]["title"].as_str(), card["issue"]["priority"].as_f64()), (Some("Login fails on Safari"), Some(2.0)));

    const PROJECT: &str = "query($id: String!) { project(id: $id) { name color icon url startDate targetDate progress status { name type color } lead { name } issues { nodes { state { type } } } } }";
    let p = api.ok(PROJECT, json!({"id": w.project_slug})).await;
    let p = &p["project"];
    assert_eq!((p["name"].as_str(), p["color"].as_str(), p["startDate"].as_str(), p["targetDate"].as_str()), (Some("Mobile launch"), Some("#5e6ad2"), Some("2027-01-04"), Some("2027-03-31")));
    assert_eq!(p["status"]["name"], "In Progress");
    let mut types: Vec<String> = p["issues"]["nodes"].as_array().unwrap().iter().map(|n| s_(&n["state"]["type"])).collect();
    types.sort();
    assert_eq!(types, ["started", "unstarted"]);
    let before = p["progress"].as_f64().unwrap();

    s.api_key().ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": w.export["id"], "i": {"stateId": s.state("completed")}})).await;
    let p = api.ok(PROJECT, json!({"id": w.project_slug})).await;
    assert!(p["project"]["progress"].as_f64().unwrap() > before, "the bar moves on refresh: {p}");
    // A project in a private team: no card.
    assert!(api.gql("query($id: String!) { project(id: $id) { name } }", json!({"id": w.secret_project})).await["errors"].is_array());
}

/// DIR-273 Hypercontext: preview tracker content in meeting agendas. The person's open
/// assigned issues are offered for the agenda; a pasted issue or project link shows its status
/// (and a project's latest update); before the meeting the agenda's issues are refreshed in one
/// query.
#[tokio::test]
async fn dir_273_hypercontext_agenda_previews() {
    let s = Server::start().await;
    let w = world(&s).await;
    let hc = oauth_user(&s, &w.sam_token, "Hypercontext", "read").await;
    let api = &hc.api;
    let mine = api
        .ok("query($f: IssueFilter) { viewer { name assignedIssues(filter: $f) { nodes { identifier title url state { name } } } } }", json!({"f": {"state": {"type": {"nin": ["completed", "canceled"]}}}}))
        .await;
    assert_eq!(mine["viewer"]["name"], "Sam Rivera");
    assert_eq!(titles(mine["viewer"]["assignedIssues"]["nodes"].as_array().unwrap(), "title"), ["Login fails on Safari"]);

    let pasted = api.ok("query($id: String!) { issue(id: $id) { identifier title url state { name } assignee { name } } }", json!({"id": w.export["identifier"]})).await;
    assert_eq!((pasted["issue"]["title"].as_str(), pasted["issue"]["state"]["name"].as_str()), (Some("Export to CSV"), Some("Todo")));
    let project = api.ok("query($id: String!) { project(id: $id) { name status { name } projectUpdates(first: 1) { nodes { body health } } } }", json!({"id": w.project_slug})).await;
    assert_eq!(project["project"]["projectUpdates"]["nodes"], json!([{"body": "Beta build is with QA.", "health": "onTrack"}]));

    let agenda = [s_(&w.login["id"]), s_(&w.export["id"])];
    s.api_key().ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": w.export["id"], "i": {"stateId": s.state("started")}})).await;
    let fresh = api.ok("query($f: IssueFilter) { issues(filter: $f) { nodes { identifier state { name } } } }", json!({"f": {"id": {"in": agenda}}})).await;
    let mut states: Vec<String> = fresh["issues"]["nodes"].as_array().unwrap().iter().map(|n| s_(&n["state"]["name"])).collect();
    states.sort();
    assert_eq!(states, ["In Progress", "In Progress"]);
}

/// DIR-241 Miro: bring in, create and manage issues on Miro boards. A person connects with
/// OAuth (`read,write`); the board lists teams, statuses, people and projects, imports a
/// project's issues as cards, turns a sticky note into an issue linked back to the board item,
/// changes status, assignee and priority from a card, and refreshes cards that changed in the
/// tracker since the board last looked.
#[tokio::test]
async fn dir_241_miro_cards_create_and_manage() {
    let s = Server::start().await;
    let w = world(&s).await;
    let miro = oauth_user(&s, &w.sam_token, "Miro", "read,write").await;
    let api = &miro.api;

    let setup = api.ok("{ teams { nodes { id key name states { nodes { id name type } } members { nodes { id name } } } } projects { nodes { id name } } }", json!({})).await;
    let tng = setup["teams"]["nodes"].as_array().unwrap().iter().find(|t| t["key"] == "TNG").cloned().unwrap();
    let state_id = |name: &str| tng["states"]["nodes"].as_array().unwrap().iter().find(|n| n["name"] == name).map(|n| s_(&n["id"])).unwrap();
    assert!(tng["members"]["nodes"].as_array().unwrap().iter().any(|m| m["name"] == "Sam Rivera"));
    assert_eq!(titles(setup["projects"]["nodes"].as_array().unwrap(), "name"), ["Android beta", "Mobile launch"]);

    // Import a project's issues as cards.
    let cards = api.ok("query($f: IssueFilter) { issues(filter: $f) { nodes { id identifier title url updatedAt state { name } assignee { name } priority } } }", json!({"f": {"project": {"id": {"eq": w.project}}}})).await;
    let cards = cards["issues"]["nodes"].as_array().cloned().unwrap();
    assert_eq!(titles(&cards, "title"), ["Export to CSV", "Login fails on Safari"]);
    let since = cursor(&cards);

    // A sticky note becomes an issue, linked back to the board item.
    let created = api.create_issue(json!({"teamId": tng["id"], "title": "Onboarding checklist", "description": "From the Q1 planning board.", "projectId": w.project})).await;
    let board_item = "https://miro.com/app/board/uXjVO_example=/?moveToWidget=3458764512345";
    let link = api.ok("mutation($i: String!, $u: String!, $t: String) { attachmentLinkURL(issueId: $i, url: $u, title: $t) { success attachment { url title } } }", json!({"i": created["id"], "u": board_item, "t": "Miro board"})).await;
    assert_eq!(link["attachmentLinkURL"]["attachment"]["url"], board_item);
    let row = s.issue(created["id"].as_str().unwrap());
    assert_eq!((row["title"].as_str(), row["creator_id"].as_str()), (Some("Onboarding checklist"), Some(w.sam.as_str())), "made as the person who connected");
    assert_eq!(s.attachments(created["id"].as_str().unwrap())[0]["url"], board_item);

    // Manage from a card: status, assignee, priority.
    let upd = api
        .ok(
            "mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success issue { state { name } assignee { name } priority } } }",
            json!({"id": created["id"], "i": {"stateId": state_id("In Progress"), "assigneeId": w.sam, "priority": 1}}),
        )
        .await;
    assert_eq!(upd["issueUpdate"]["issue"], json!({"state": {"name": "In Progress"}, "assignee": {"name": "Sam Rivera"}, "priority": 1}));

    // Someone moves a card's issue in the tracker: the next refresh brings it back.
    tick().await;
    s.api_key().ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": w.export["id"], "i": {"stateId": s.state("completed")}})).await;
    let ids: Vec<Value> = cards.iter().map(|c| c["id"].clone()).collect();
    let changed = api.ok("query($f: IssueFilter) { issues(filter: $f) { nodes { identifier state { name } } } }", json!({"f": {"id": {"in": ids}, "updatedAt": {"gt": since}}})).await;
    assert_eq!(changed["issues"]["nodes"], json!([{"identifier": w.export["identifier"], "state": {"name": "Done"}}]));
}
