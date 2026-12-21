//! The workspace the knowledge, whiteboard and portal scenarios (`knowledge.rs`) read: a public
//! team TNG and a private team SEC, three TNG issues and one secret one, a project with two
//! milestones, an update and a page, an initiative over two projects (one in SEC), a saved view
//! and the outside apps' own clients.
//!
//! Nothing here reaches a vendor. Each scenario plays the app the way its listing and public
//! docs describe it using a workspace: an OAuth sign-in (a person's grant, or an admin's
//! `actor=app` install), GraphQL reads and writes, and webhooks.

#![allow(dead_code)]

use crate::kit::*;
use serde_json::{Value, json};

pub struct World {
    /// Sam: a member of TNG only (not SEC, not an admin).
    pub sam: String,
    pub sam_token: String,
    pub sam_key: String,
    pub sec: String,
    /// TNG-1 "Login fails on Safari" (started, High, Sam, Bug, Mobile launch / Beta).
    pub login: Value,
    /// TNG-2 "Export to CSV" (backlog, Mobile launch / GA).
    pub export: Value,
    /// TNG-3 "Dark mode" (done).
    pub dark: Value,
    /// SEC-1 "Rotate signing keys", in the private team.
    pub secret: Value,
    pub project: String,
    pub project_slug: String,
    pub android: String,
    pub secret_project: String,
    pub beta: String,
    pub ga: String,
    pub initiative: String,
    pub initiative_slug: String,
    pub view: String,
    pub doc: String,
}

pub fn s_(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

pub async fn world(s: &Server) -> World {
    // Ada owns the workspace (she installs apps for it); Sam is an ordinary member.
    crate::mcp_kit::make_owner(s);
    let (sam, sam_token, sam_key) = crate::bots_kit::teammate(s, "Sam Rivera", "sam.rivera@example.com");
    tangent_server::auth::set_role(&s.store, &sam, "member").unwrap();
    let (sec, _) = tangent_server::seed::create_team(&s.store, &s.admin, "SEC", "Security", "#a00").unwrap();
    s.native(&[m("teams", &sec, "update", json!({"private": true}))]);
    s.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    s.native(&[
        m(
            "projects",
            "p-mobile",
            "create",
            json!({"name": "Mobile launch", "description": "Ship the iOS app to the store.\nSecond line.", "team_ids": [s.team], "lead_id": s.admin, "status": "started", "start_date": "2027-01-04", "target_date": "2027-03-31", "color": "#5e6ad2"}),
        ),
        m("projects", "p-android", "create", json!({"name": "Android beta", "team_ids": [s.team], "status": "planned", "target_date": "2027-05-15"})),
        m("projects", "p-secret", "create", json!({"name": "Pen test", "team_ids": [sec], "status": "started"})),
        m("milestones", "ms-beta", "create", json!({"project_id": "p-mobile", "name": "Beta", "target_date": "2027-02-01"})),
        m("milestones", "ms-ga", "create", json!({"project_id": "p-mobile", "name": "GA", "target_date": "2027-03-31"})),
        m("project_updates", "pu-1", "create", json!({"project_id": "p-mobile", "body": "Beta build is with QA.", "health": "on_track"})),
        m("initiatives", "in-grow", "create", json!({"name": "Grow mobile", "description": "Half of new sign-ups on phones.", "owner_id": s.admin, "status": "active", "target_date": "2027-06-30"})),
        m("initiative_projects", "ip-1", "create", json!({"initiative_id": "in-grow", "project_id": "p-mobile", "sort_order": 1.0})),
        m("initiative_projects", "ip-2", "create", json!({"initiative_id": "in-grow", "project_id": "p-android", "sort_order": 2.0})),
        m("initiative_projects", "ip-3", "create", json!({"initiative_id": "in-grow", "project_id": "p-secret", "sort_order": 3.0})),
        m("initiative_updates", "iu-1", "create", json!({"initiative_id": "in-grow", "body": "iOS beta next month.", "health": "on_track"})),
        m("documents", "d-spec", "create", json!({"title": "Release checklist", "body": "Steps before the beta: QA pass, store review, press kit.", "project_id": "p-mobile"})),
        m(
            "views",
            "v-bugs",
            "create",
            json!({"name": "Open bugs", "description": "Every bug in TNG.", "shared": true, "team_id": s.team, "color": "#eb5757", "filters": {"match": "all", "conditions": [{"field": "label", "op": "in", "values": ["bug"]}]}, "display": {}}),
        ),
    ]);
    let api = s.api_key();
    let login = api
        .create_issue(json!({"teamId": s.team, "title": "Login fails on Safari", "description": "Safari 18 shows a blank page after sign-in.\n\nSteps: open /login.", "priority": 2, "assigneeId": sam, "stateId": s.state("started"), "labelIds": ["bug"], "projectId": "p-mobile", "projectMilestoneId": "ms-beta"}))
        .await;
    let export = api.create_issue(json!({"teamId": s.team, "title": "Export to CSV", "description": "Customers want their data.", "projectId": "p-mobile", "projectMilestoneId": "ms-ga"})).await;
    let dark = api.create_issue(json!({"teamId": s.team, "title": "Dark mode", "stateId": s.state("completed"), "labelIds": ["bug"]})).await;
    let secret = api.create_issue(json!({"teamId": sec, "title": "Rotate signing keys", "projectId": "p-secret"})).await;
    api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": login["id"], "body": "Happens only with third-party cookies blocked."}})).await;
    let (project_slug, initiative_slug) = s.store.with_conn(|c| {
        (
            c.query_row("SELECT identifier FROM projects WHERE id = 'p-mobile'", [], |r| r.get::<_, Option<String>>(0)).unwrap().unwrap_or_else(|| "p-mobile".into()),
            c.query_row("SELECT identifier FROM initiatives WHERE id = 'in-grow'", [], |r| r.get::<_, Option<String>>(0)).unwrap().unwrap_or_else(|| "in-grow".into()),
        )
    });
    World {
        sam,
        sam_token,
        sam_key,
        sec,
        login,
        export,
        dark,
        secret,
        project: "p-mobile".into(),
        project_slug,
        android: "p-android".into(),
        secret_project: "p-secret".into(),
        beta: "ms-beta".into(),
        ga: "ms-ga".into(),
        initiative: "in-grow".into(),
        initiative_slug,
        view: "v-bugs".into(),
        doc: "d-spec".into(),
    }
}

/// The identifier in a pasted tracker link: `<host>/issue/TNG-1/<slug>` (also `/<org>/issue/…`,
/// the shape GitBook's and Slab's parsers expect), or None.
pub fn issue_key(url: &str) -> Option<String> {
    let path = url.split_once("://")?.1.split_once('/')?.1;
    let parts: Vec<&str> = path.split(['?', '#']).next()?.split('/').collect();
    let at = parts.iter().position(|p| *p == "issue")?;
    parts.get(at + 1).map(|s| s.to_string())
}

/// `(kind, key)` of a pasted link: issue, project, initiative, document or view.
pub fn link_key(url: &str) -> Option<(String, String)> {
    let path = url.split_once("://")?.1.split_once('/')?.1;
    let parts: Vec<&str> = path.split(['?', '#']).next()?.split('/').collect();
    for (i, p) in parts.iter().enumerate() {
        if ["issue", "project", "initiative", "document", "view"].contains(p) {
            return Some((p.to_string(), parts.get(i + 1)?.to_string()));
        }
    }
    None
}

/// Wait until `ms` milliseconds pass, so an `updatedAt` cursor taken now is strictly before
/// the next write.
pub async fn tick() {
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
}

/// Every node of a paged connection: `field(first: page, after: cursor, …)` until `hasNextPage`
/// is false. `args` is the rest of the argument list (`orderBy: updatedAt, …`).
pub async fn crawl(api: &ApiKeyClient, field: &str, args: &str, vars_decl: &str, vars: Value, selection: &str, page: usize) -> Vec<Value> {
    let mut out = vec![];
    let mut after: Option<String> = None;
    loop {
        let q = format!(
            "query($after: String{vars_decl}) {{ {field}(first: {page}, after: $after{}{args}) {{ nodes {{ {selection} }} pageInfo {{ hasNextPage endCursor }} }} }}",
            if args.is_empty() { "" } else { ", " }
        );
        let mut v = vars.clone();
        v["after"] = json!(after);
        let d = api.ok(&q, v).await;
        let conn = &d[field];
        out.extend(conn["nodes"].as_array().cloned().unwrap_or_default());
        if conn["pageInfo"]["hasNextPage"] != true {
            break;
        }
        after = conn["pageInfo"]["endCursor"].as_str().map(str::to_string);
        assert!(after.is_some(), "a next page has a cursor");
    }
    out
}

pub fn titles(nodes: &[Value], key: &str) -> Vec<String> {
    let mut t: Vec<String> = nodes.iter().map(|n| n[key].as_str().unwrap_or_default().to_string()).collect();
    t.sort();
    t
}

/// The latest `updatedAt` of these nodes: an incremental crawl's next cursor.
pub fn cursor(nodes: &[Value]) -> String {
    nodes.iter().filter_map(|n| n["updatedAt"].as_str()).max().unwrap().to_string()
}
