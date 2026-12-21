//! The Linear-compatible API over every Tangent entity (API-01, API-02, API-19, API-20, API-24,
//! IMP-08): projects, cycles, milestones, relations, views, notifications, favorites,
//! attachments, project links and labels, team memberships. Reads respect private teams,
//! guests and private rows; writes go through `Store::mutate` and reach sync clients live.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth;
use tangent_server::compat::{self, Config};
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

const T0: i64 = 1_800_000_000_000;
const HOUR: i64 = 3_600_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Olga owns the workspace. Mia is a member of the public team TNG, Gus a guest of TNG, and Pia
/// a member of the private team SEC. Each has a personal API key.
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    keys: std::collections::HashMap<String, String>,
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#333").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let gus = store.create_user("Gus Guest", Some("gus@example.com"), "#444").unwrap();
    auth::set_role(&store, &gus, "guest").unwrap();
    let pia = store.create_user("Pia Private", Some("pia@example.com"), "#555").unwrap();
    auth::set_role(&store, &pia, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &gus), (&sec, &pia)] {
        store.mutate(&owner, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    let mut keys = std::collections::HashMap::new();
    for u in [&owner, &mia, &gus, &pia] {
        keys.insert(u.clone(), compat::create_personal_key(&store, u, "test").unwrap());
    }
    let store = Arc::new(store);
    let router = router_with(store.clone(), Config::new("http://tangent.test"));
    App { router, store, owner, mia, gus, pia, tng, sec, keys }
}

impl App {
    async fn gql(&self, user: &str, query: &str, variables: Value) -> Value {
        let req = Request::post("/graphql")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, self.keys[user].clone())
            .body(Body::from(json!({ "query": query, "variables": variables }).to_string()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }

    async fn ok(&self, user: &str, query: &str, variables: Value) -> Value {
        let body = self.gql(user, query, variables).await;
        assert!(body.get("errors").is_none(), "unexpected errors: {body}");
        body["data"].clone()
    }

    fn tick(&self, hours: i64) {
        let now = self.store.now_ms();
        self.store.set_now(Some(now + hours * HOUR));
    }
}

fn nodes<'a>(v: &'a Value, path: &str) -> &'a Vec<Value> {
    let mut cur = v;
    for p in path.split('.') {
        cur = &cur[p];
    }
    cur["nodes"].as_array().unwrap_or_else(|| panic!("no nodes at {path}: {v}"))
}

fn names(v: &Value, path: &str, key: &str) -> Vec<String> {
    nodes(v, path).iter().map(|n| n[key].as_str().unwrap_or_default().to_string()).collect()
}

fn error_message(body: &Value) -> String {
    body["errors"][0]["message"].as_str().unwrap_or_default().to_string()
}

#[tokio::test]
async fn projects_cycles_milestones_and_relations_read_write_and_filter() {
    let a = app();
    let o = a.owner.clone();
    // Projects: team keys work for teamIds, statusId takes a ProjectStatus id.
    let d = a
        .ok(
            &o,
            "mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { success project { id name slugId url state status { id name type } lead { id } teams { nodes { key } } startDate targetDate targetDateResolution } } }",
            json!({ "i": { "name": "Sync engine", "teamIds": ["TNG"], "statusId": "started", "leadId": a.mia, "startDate": "2027-01-04", "targetDate": "2027-03-10", "targetDateResolution": "quarter" } }),
        )
        .await;
    let p = &d["projectCreate"]["project"];
    let project = p["id"].as_str().unwrap().to_string();
    assert_eq!(p["status"]["type"], "started");
    assert_eq!(p["state"], "started");
    assert_eq!(p["lead"]["id"], json!(a.mia));
    assert_eq!(p["teams"]["nodes"], json!([{ "key": "TNG" }]));
    assert_eq!(p["targetDateResolution"], "quarter");
    assert_eq!(p["targetDate"], "2027-03-31", "a quarter target snaps to the quarter's end, as in the apps");
    assert!(p["slugId"].as_str().unwrap().starts_with("P-"), "{p}");
    let statuses = a.ok(&o, "{ projectStatuses { nodes { id type name } } }", json!({})).await;
    assert_eq!(nodes(&statuses, "projectStatuses").len(), 6);

    // Milestones, resources, project labels.
    let d = a
        .ok(
            &o,
            "mutation($i: ProjectMilestoneCreateInput!) { projectMilestoneCreate(input: $i) { projectMilestone { id name project { id } } } }",
            json!({ "i": { "name": "Alpha", "projectId": project, "targetDate": "2027-02-01" } }),
        )
        .await;
    let milestone = d["projectMilestoneCreate"]["projectMilestone"]["id"].as_str().unwrap().to_string();
    a.ok(
        &o,
        "mutation($i: EntityExternalLinkCreateInput!) { entityExternalLinkCreate(input: $i) { success } }",
        json!({ "i": { "label": "Spec", "url": "https://example.com/spec", "projectId": project } }),
    )
    .await;
    let d = a.ok(&o, "mutation { projectLabelCreate(input: { name: \"Infra\", color: \"#123456\" }) { projectLabel { id } } }", json!({})).await;
    let plabel = d["projectLabelCreate"]["projectLabel"]["id"].as_str().unwrap().to_string();
    a.ok(&o, "mutation($p: String!, $l: String!) { projectAddLabel(id: $p, labelId: $l) { success } }", json!({ "p": project, "l": plabel })).await;

    // Cycles. T0 is 2027-01-15.
    let cycle = "mutation($i: CycleCreateInput!) { cycleCreate(input: $i) { cycle { id number isActive isFuture isPast team { key } } } }";
    let d = a.ok(&o, cycle, json!({ "i": { "teamId": "TNG", "startsAt": "2027-01-01T00:00:00Z", "endsAt": "2027-01-08T00:00:00Z" } })).await;
    assert_eq!(d["cycleCreate"]["cycle"]["isPast"], true);
    let d = a.ok(&o, cycle, json!({ "i": { "teamId": a.tng, "startsAt": "2027-01-14T00:00:00Z", "endsAt": "2027-01-16T00:00:00Z" } })).await;
    let current = d["cycleCreate"]["cycle"]["id"].as_str().unwrap().to_string();
    assert_eq!(d["cycleCreate"]["cycle"]["isActive"], true);
    assert_eq!(d["cycleCreate"]["cycle"]["number"], 2.0);
    let d = a.ok(&o, cycle, json!({ "i": { "teamId": a.tng, "startsAt": "2027-01-20T00:00:00Z", "endsAt": "2027-02-01T00:00:00Z", "name": "Later" } })).await;
    assert_eq!(d["cycleCreate"]["cycle"]["isFuture"], true);
    assert_eq!(d["cycleCreate"]["cycle"]["team"]["key"], "TNG");
    let d = a.ok(&o, "{ team(id: \"TNG\") { activeCycle { id } cycles { nodes { id } } } }", json!({})).await;
    assert_eq!(d["team"]["activeCycle"]["id"], json!(current));
    assert_eq!(nodes(&d, "team.cycles").len(), 3);

    // Issues filed into all three, and a relation between two of them.
    let create = |title: &str, extra: Value| {
        let mut i = json!({ "teamId": a.tng, "title": title });
        for (k, v) in extra.as_object().unwrap() {
            i[k] = v.clone();
        }
        i
    };
    let q = "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { issue { id identifier } } }";
    let d = a.ok(&o, q, json!({ "i": create("Planned work", json!({ "projectId": project, "cycleId": current, "projectMilestoneId": milestone })) })).await;
    let planned = d["issueCreate"]["issue"]["identifier"].as_str().unwrap().to_string();
    let d = a.ok(&o, q, json!({ "i": create("Loose end", json!({})) })).await;
    let loose = d["issueCreate"]["issue"]["identifier"].as_str().unwrap().to_string();
    let d = a
        .ok(
            &o,
            "mutation($i: IssueRelationCreateInput!) { issueRelationCreate(input: $i) { issueRelation { id type issue { identifier } relatedIssue { identifier } } } }",
            json!({ "i": { "issueId": planned, "relatedIssueId": loose, "type": "blocks" } }),
        )
        .await;
    assert_eq!(d["issueRelationCreate"]["issueRelation"]["relatedIssue"]["identifier"], json!(loose));

    let d = a
        .ok(
            &o,
            "query($id: String!) { issue(id: $id) { project { name } cycle { id isActive } projectMilestone { name } relations { nodes { type relatedIssue { identifier } } } } }",
            json!({ "id": planned }),
        )
        .await;
    assert_eq!(d["issue"]["project"]["name"], "Sync engine");
    assert_eq!(d["issue"]["cycle"]["id"], json!(current));
    assert_eq!(d["issue"]["projectMilestone"]["name"], "Alpha");
    assert_eq!(d["issue"]["relations"]["nodes"][0]["type"], "blocks");
    let d = a.ok(&o, "query($id: String!) { issue(id: $id) { inverseRelations { nodes { issue { identifier } } } } }", json!({ "id": loose })).await;
    assert_eq!(d["issue"]["inverseRelations"]["nodes"][0]["issue"]["identifier"], json!(planned));

    let d = a
        .ok(
            &o,
            "query($id: String!) { project(id: $id) { issues { nodes { identifier } } projectMilestones { nodes { name status issues { nodes { identifier } } } } externalLinks { nodes { label url } } labels { nodes { name } } labelIds progress scope } }",
            json!({ "id": project }),
        )
        .await;
    assert_eq!(names(&d, "project.issues", "identifier"), vec![planned.clone()]);
    assert_eq!(d["project"]["projectMilestones"]["nodes"][0]["issues"]["nodes"][0]["identifier"], json!(planned));
    assert_eq!(d["project"]["externalLinks"]["nodes"][0]["label"], "Spec");
    assert_eq!(names(&d, "project.labels", "name"), vec!["Infra"]);
    assert_eq!(d["project"]["scope"], 1.0);
    assert_eq!(d["project"]["progress"], 0.0);

    // Filters across the new relations (API-19): nested, null checks, and/or, relative dates.
    let count = |d: &Value, path: &str| nodes(d, path).len();
    let d = a.ok(&o, "{ issues(filter: { project: { name: { eq: \"Sync engine\" } } }) { nodes { id } } }", json!({})).await;
    assert_eq!(count(&d, "issues"), 1);
    let d = a.ok(&o, "{ issues(filter: { project: { null: true }, cycle: { null: true } }) { nodes { identifier } } }", json!({})).await;
    assert_eq!(names(&d, "issues", "identifier"), vec![loose.clone()]);
    let d = a
        .ok(&o, "{ issues(filter: { cycle: { isActive: { eq: true } }, projectMilestone: { name: { startsWith: \"Al\" } } }) { nodes { identifier } } }", json!({}))
        .await;
    assert_eq!(names(&d, "issues", "identifier"), vec![planned.clone()]);
    let d = a
        .ok(
            &o,
            "query($m: ID) { projects(filter: { and: [{ status: { type: { eq: \"started\" } } }, { lead: { id: { eq: $m } } }, { targetDate: { lt: \"P1Y\" } }, { or: [{ name: { containsIgnoreCase: \"SYNC\" } }, { slugId: { eq: \"nope\" } }] }] }) { nodes { name } } }",
            json!({ "m": a.mia }),
        )
        .await;
    assert_eq!(names(&d, "projects", "name"), vec!["Sync engine"]);
    let d = a
        .ok(&o, "{ projects(filter: { issues: { some: { title: { eq: \"Planned work\" } } }, labels: { some: { name: { eq: \"Infra\" } } } }) { nodes { name } } }", json!({}))
        .await;
    assert_eq!(count(&d, "projects"), 1);
    let d = a.ok(&o, "{ projects(filter: { status: { type: { eq: \"planned\" } } }) { nodes { name } } }", json!({})).await;
    assert_eq!(count(&d, "projects"), 0);
    let d = a.ok(&o, "{ cycles(filter: { team: { key: { eq: \"TNG\" } }, isActive: { eq: true } }) { nodes { id } } }", json!({})).await;
    assert_eq!(nodes(&d, "cycles")[0]["id"], json!(current));
    let d = a.ok(&o, "{ cycles(filter: { or: [{ isFuture: { eq: true } }, { number: { eq: 1 } }] }) { nodes { id } } }", json!({})).await;
    assert_eq!(count(&d, "cycles"), 2);
    let d = a
        .ok(&o, "query($p: ID) { projectMilestones(filter: { project: { id: { eq: $p } }, targetDate: { gt: \"2027-01-01\" } }) { nodes { name } } }", json!({ "p": project }))
        .await;
    assert_eq!(names(&d, "projectMilestones", "name"), vec!["Alpha"]);
    let body = a.gql(&o, "{ projects(filter: { health: { eq: \"onTrack\" } }) { nodes { id } } }", json!({})).await;
    assert!(error_message(&body).contains("health"), "unknown filter keys fail loudly: {body}");

    // Updates and Recently deleted.
    let d = a
        .ok(
            &o,
            "mutation($id: String!) { projectUpdate(id: $id, input: { name: \"Sync engine v2\", statusId: \"completed\" }) { project { name status { type } completedAt } } }",
            json!({ "id": project }),
        )
        .await;
    assert_eq!(d["projectUpdate"]["project"]["status"]["type"], "completed");
    assert!(d["projectUpdate"]["project"]["completedAt"].is_string());
    a.ok(&o, "mutation($id: String!) { projectDelete(id: $id) { success } }", json!({ "id": project })).await;
    let d = a.ok(&o, "{ projects { nodes { id } } }", json!({})).await;
    assert_eq!(count(&d, "projects"), 0, "deleted projects leave lists");
    let d = a.ok(&o, "{ projects(includeArchived: true) { nodes { id trashed archivedAt } } }", json!({})).await;
    assert_eq!(nodes(&d, "projects")[0]["trashed"], true);
    a.ok(&o, "mutation($id: String!) { projectUnarchive(id: $id) { success } }", json!({ "id": project })).await;
    let d = a.ok(&o, "{ projects { nodes { id trashed } } }", json!({})).await;
    assert_eq!(nodes(&d, "projects")[0]["trashed"], false);

    // Relations and milestones delete.
    let d = a.ok(&o, "{ issueRelations { nodes { id } } }", json!({})).await;
    let rel = nodes(&d, "issueRelations")[0]["id"].clone();
    a.ok(&o, "mutation($id: String!) { issueRelationDelete(id: $id) { success } }", json!({ "id": rel })).await;
    a.ok(&o, "mutation($id: String!) { projectMilestoneDelete(id: $id) { success } }", json!({ "id": milestone })).await;
    let d = a.ok(&o, "query($id: String!) { issue(id: $id) { projectMilestone { id } relations { nodes { id } } } }", json!({ "id": planned })).await;
    assert!(d["issue"]["projectMilestone"].is_null());
    assert_eq!(nodes(&d, "issue.relations").len(), 0);
}

#[tokio::test]
async fn views_notifications_favorites_and_memberships() {
    let a = app();
    let (o, mia) = (a.owner.clone(), a.mia.clone());
    // Assigning Mia an issue notifies her.
    let d = a
        .ok(
            &o,
            "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { issue { id identifier } } }",
            json!({ "i": { "teamId": a.tng, "title": "For Mia", "assigneeId": mia, "priority": 1 } }),
        )
        .await;
    let issue = d["issueCreate"]["issue"]["identifier"].as_str().unwrap().to_string();
    let q = "{ notifications { nodes { id type category readAt user { id } actor { id } ... on IssueNotification { issue { identifier } team { key } } } } }";
    let d = a.ok(&mia, q, json!({})).await;
    let n = &nodes(&d, "notifications")[0];
    assert_eq!(n["type"], "issueAssignedToYou");
    assert_eq!(n["category"], "assignments");
    assert_eq!(n["issue"]["identifier"], json!(issue));
    assert_eq!(n["team"]["key"], "TNG");
    assert_eq!(n["actor"]["id"], json!(o));
    let nid = n["id"].as_str().unwrap().to_string();
    // Nobody else sees Mia's notifications, even the owner.
    let d = a.ok(&o, "{ notifications { nodes { id } } }", json!({})).await;
    assert!(nodes(&d, "notifications").iter().all(|n| n["id"] != json!(nid)));
    let body = a.gql(&o, "query($id: String!) { notification(id: $id) { id } }", json!({ "id": nid })).await;
    assert!(error_message(&body).contains("not found"), "{body}");

    let d = a
        .ok(&mia, "mutation($id: String!) { notificationUpdate(id: $id, input: { readAt: \"2027-01-15T10:00:00Z\" }) { notification { readAt } } }", json!({ "id": nid }))
        .await;
    assert!(d["notificationUpdate"]["notification"]["readAt"].is_string());
    let d = a
        .ok(&mia, "mutation($i: String) { notificationMarkUnreadAll(input: { issueId: $i }) { success notifications { id readAt } } }", json!({ "i": issue }))
        .await;
    assert!(d["notificationMarkUnreadAll"]["notifications"][0]["readAt"].is_null());
    a.ok(&mia, "mutation($id: String!) { notificationArchive(id: $id) { success } }", json!({ "id": nid })).await;
    let d = a.ok(&mia, "{ notifications { nodes { id } } }", json!({})).await;
    assert_eq!(nodes(&d, "notifications").len(), 0);
    let d = a
        .ok(&mia, "{ notifications(includeArchived: true, filter: { type: { eq: \"issueAssignedToYou\" } }) { nodes { id archivedAt } } }", json!({}))
        .await;
    assert!(nodes(&d, "notifications")[0]["archivedAt"].is_string());

    // Favorites are private too.
    let d = a
        .ok(&mia, "mutation($i: String) { favoriteCreate(input: { issueId: $i }) { favorite { id type issue { identifier } owner { id } } } }", json!({ "i": issue }))
        .await;
    assert_eq!(d["favoriteCreate"]["favorite"]["type"], "issue");
    assert_eq!(d["favoriteCreate"]["favorite"]["issue"]["identifier"], json!(issue));
    let d = a.ok(&o, "{ favorites { nodes { id } } }", json!({})).await;
    assert_eq!(nodes(&d, "favorites").len(), 0, "the owner does not see Mia's favorites");

    // Views: unshared ones are their owner's alone; `issues` follows the view's filter.
    a.store
        .mutate(
            &mia,
            None,
            &[m(
                "views",
                "v-mine",
                "create",
                json!({"name": "Urgent", "filters": {"match": "all", "conditions": [{"field": "priority", "op": "in", "values": ["1"]}]}}),
            )],
        )
        .unwrap();
    let d = a.ok(&mia, "{ customViews { nodes { id name shared modelName owner { id } issues { nodes { identifier } } filterData } } }", json!({})).await;
    let v = &nodes(&d, "customViews")[0];
    assert_eq!(v["shared"], false);
    assert_eq!(v["owner"]["id"], json!(mia));
    assert_eq!(names(v, "issues", "identifier"), vec![issue.clone()]);
    assert_eq!(v["filterData"]["conditions"][0]["field"], "priority");
    let d = a.ok(&o, "{ customViews { nodes { id } } }", json!({})).await;
    assert_eq!(nodes(&d, "customViews").len(), 0);
    let d = a.ok(&o, "mutation { customViewCreate(input: { name: \"Team board\", shared: true, teamId: \"TNG\" }) { customView { id team { key } shared } } }", json!({})).await;
    assert_eq!(d["customViewCreate"]["customView"]["team"]["key"], "TNG");
    let d = a.ok(&mia, "{ customViews(filter: { shared: { eq: true } }) { nodes { name } } }", json!({})).await;
    assert_eq!(names(&d, "customViews", "name"), vec!["Team board"]);
    let body = a.gql(&o, "mutation { customViewCreate(input: { name: \"x\", filterData: { priority: { eq: 1 } } }) { success } }", json!({})).await;
    assert!(error_message(&body).contains("filter format"), "{body}");

    // Memberships.
    let d = a.ok(&o, "{ team(id: \"TNG\") { members { nodes { id } } memberships { nodes { user { id } } } private visibility } }", json!({})).await;
    assert!(nodes(&d, "team.members").iter().any(|u| u["id"] == json!(mia)));
    assert_eq!(d["team"]["private"], false);
    let d = a
        .ok(
            &o,
            "mutation($u: String!) { teamMembershipCreate(input: { teamId: \"SEC\", userId: $u }) { teamMembership { id team { key private visibility } user { id } } } }",
            json!({ "u": mia }),
        )
        .await;
    let ms = d["teamMembershipCreate"]["teamMembership"].clone();
    assert_eq!(ms["team"]["private"], true);
    assert_eq!(ms["team"]["visibility"], "private");
    let d = a.ok(&mia, "{ viewer { teams { nodes { key } } } }", json!({})).await;
    let mut keys = names(&d, "viewer.teams", "key");
    keys.sort();
    assert_eq!(keys, vec!["SEC", "TNG"]);
    a.ok(&o, "mutation($id: String!) { teamMembershipDelete(id: $id) { success } }", json!({ "id": ms["id"] })).await;
    let d = a.ok(&mia, "{ teams { nodes { key } } }", json!({})).await;
    assert_eq!(names(&d, "teams", "key"), vec!["TNG"]);
}

/// Rows of a private team: a project, cycle, milestone, resource, relation and attachment, plus
/// Pia's own favorite and unshared view.
fn private_rows(a: &App) -> Vec<(&'static str, String)> {
    let (o, sec) = (a.owner.as_str(), a.sec.as_str());
    let (project, cycle, milestone, link, i1, i2, rel, att, fav, view) = (uid(), uid(), uid(), uid(), uid(), uid(), uid(), uid(), uid(), uid());
    a.store
        .mutate(
            o,
            None,
            &[
                m("projects", &project, "create", json!({"name": "Secret plan", "team_ids": [sec]})),
                m("cycles", &cycle, "create", json!({"team_id": sec, "starts_at": "2027-01-10T00:00:00Z", "ends_at": "2027-01-20T00:00:00Z"})),
                m("milestones", &milestone, "create", json!({"project_id": project, "name": "Hidden"})),
                m("project_links", &link, "create", json!({"project_id": project, "url": "https://example.com/secret"})),
                m("issues", &i1, "create", json!({"team_id": sec, "title": "Hush", "project_id": project, "cycle_id": cycle})),
                m("issues", &i2, "create", json!({"team_id": sec, "title": "Quiet", "assignee_id": a.pia})),
                m("issue_relations", &rel, "create", json!({"issue_id": i1, "related_issue_id": i2, "type": "related"})),
                m("attachments", &att, "create", json!({"issue_id": i1, "kind": "link", "url": "https://example.com/secret-pr", "title": "PR"})),
            ],
        )
        .unwrap();
    let pia = a.pia.as_str();
    a.store
        .mutate(pia, None, &[m("favorites", &fav, "create", json!({"kind": "issue", "target_id": i1})), m("views", &view, "create", json!({"name": "Pia's view"}))])
        .unwrap();
    vec![
        ("project", project),
        ("cycle", cycle),
        ("projectMilestone", milestone),
        ("entityExternalLink", link),
        ("issueRelation", rel),
        ("attachment", att),
        ("favorite", fav),
        ("customView", view),
    ]
}

#[tokio::test]
async fn private_rows_stay_hidden_from_guests_and_outsiders() {
    let a = app();
    let rows = private_rows(&a);
    let keys = ["projects", "cycles", "projectMilestones", "issueRelations", "attachments", "favorites", "customViews", "notifications", "attachmentsForURL"];
    let lists = "{ projects { nodes { id } } cycles { nodes { id } } projectMilestones { nodes { id } } issueRelations { nodes { id } } attachments { nodes { id } } favorites { nodes { id } } customViews { nodes { id } } notifications { nodes { id } } attachmentsForURL(url: \"https://example.com/secret-pr\") { nodes { id } } }";
    // Pia sees every row, including her assignment notification.
    let d = a.ok(&a.pia, lists, json!({})).await;
    for key in keys {
        assert_eq!(nodes(&d, key).len(), 1, "Pia sees her team's {key}: {d}");
    }
    // Mia (a member outside SEC) and Gus (a guest).
    for (who, user) in [("outsider", a.mia.clone()), ("guest", a.gus.clone())] {
        let d = a.ok(&user, lists, json!({})).await;
        for key in keys {
            assert_eq!(nodes(&d, key).len(), 0, "the {who} sees no {key}: {d}");
        }
        for (field, id) in &rows {
            let body = a.gql(&user, &format!("query($id: String!) {{ {field}(id: $id) {{ id }} }}"), json!({ "id": id })).await;
            assert!(error_message(&body).contains("not found"), "the {who} cannot read {field} by id: {body}");
        }
        let body = a.gql(&user, "mutation($id: String!) { projectUpdate(id: $id, input: { name: \"x\" }) { success } }", json!({ "id": rows[0].1 })).await;
        assert!(error_message(&body).contains("not found"), "the {who} cannot edit a hidden project: {body}");
        let body = a.gql(&user, "mutation($id: String!) { attachmentDelete(id: $id) { success } }", json!({ "id": rows[5].1 })).await;
        assert!(error_message(&body).contains("not found"), "the {who} cannot delete a hidden attachment: {body}");
    }
    let d = a.ok(&a.owner, "{ favorites { nodes { id } } customViews { nodes { id } } }", json!({})).await;
    assert_eq!(nodes(&d, "favorites").len() + nodes(&d, "customViews").len(), 0, "private rows stay private from the owner too");
}

#[tokio::test]
async fn ordering_by_updated_at_and_including_archived() {
    let a = app();
    let o = a.owner.clone();
    let q = "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { issue { identifier } } }";
    for t in ["First", "Second", "Third"] {
        a.ok(&o, q, json!({ "i": { "teamId": a.tng, "title": t } })).await;
        a.tick(1);
    }
    let d = a.ok(&o, "{ issues(orderBy: createdAt) { nodes { title } } }", json!({})).await;
    assert_eq!(names(&d, "issues", "title"), vec!["Third", "Second", "First"]);
    // Editing the oldest moves it to the front when ordering by updatedAt.
    a.ok(&o, "mutation { issueUpdate(id: \"TNG-1\", input: { priority: 2 }) { success } }", json!({})).await;
    let d = a.ok(&o, "{ issues(orderBy: updatedAt) { nodes { title } } }", json!({})).await;
    assert_eq!(names(&d, "issues", "title"), vec!["First", "Third", "Second"]);
    let d = a.ok(&o, "{ issues(orderBy: updatedAt, first: 1) { nodes { title } pageInfo { hasNextPage endCursor } } }", json!({})).await;
    let cursor = d["issues"]["pageInfo"]["endCursor"].clone();
    let d = a.ok(&o, "query($c: String) { issues(orderBy: updatedAt, first: 5, after: $c) { nodes { title } } }", json!({ "c": cursor })).await;
    assert_eq!(names(&d, "issues", "title"), vec!["Third", "Second"]);

    // Archived issues come back only with includeArchived.
    a.tick(1);
    a.ok(&o, "mutation { issueArchive(id: \"TNG-2\") { success } }", json!({})).await;
    let d = a.ok(&o, "{ issues { nodes { title } } }", json!({})).await;
    assert_eq!(names(&d, "issues", "title"), vec!["Third", "First"]);
    let d = a.ok(&o, "{ issues(includeArchived: true) { nodes { title archivedAt } } }", json!({})).await;
    assert_eq!(names(&d, "issues", "title"), vec!["Third", "Second", "First"]);
    let d = a.ok(&o, "{ team(id: \"TNG\") { issues(includeArchived: true, orderBy: updatedAt) { nodes { title } } } }", json!({})).await;
    assert_eq!(names(&d, "team.issues", "title")[0], "Second", "archiving is the latest change");
}

#[tokio::test]
async fn introspection_lists_the_schema() {
    let a = app();
    let d = a
        .ok(
            &a.owner,
            "{ __schema { queryType { name } mutationType { name } types { name } } project: __type(name: \"Project\") { kind fields { name } } input: __type(name: \"ProjectFilter\") { inputFields { name } } }",
            json!({}),
        )
        .await;
    assert_eq!(d["__schema"]["queryType"]["name"], "Query");
    assert_eq!(d["__schema"]["mutationType"]["name"], "Mutation");
    assert!(d["__schema"]["types"].as_array().unwrap().len() > 500);
    let fields: Vec<&str> = d["project"]["fields"].as_array().unwrap().iter().filter_map(|f| f["name"].as_str()).collect();
    for f in ["issues", "projectMilestones", "status", "lead", "targetDate"] {
        assert!(fields.contains(&f), "Project.{f} is introspectable");
    }
    assert!(d["input"]["inputFields"].as_array().unwrap().iter().any(|f| f["name"] == "status"));
}

/// Every list the API serves can be paged to its end, so a backup script gets every record
/// (IMP-08). Page sizes of 2 force many pages.
#[tokio::test]
async fn export_pages_every_kind_to_the_end() {
    let a = app();
    private_rows(&a);
    let o = a.owner.clone();
    for i in 0..5 {
        a.ok(
            &o,
            "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success } }",
            json!({ "i": { "teamId": a.tng, "title": format!("Export {i}"), "assigneeId": a.mia } }),
        )
        .await;
        a.ok(&o, "mutation { commentCreate(input: { issueId: \"TNG-1\", body: \"note\" }) { success } }", json!({})).await;
    }
    for name in ["Bug", "Feature", "Chore"] {
        a.ok(&o, &format!("mutation {{ issueLabelCreate(input: {{ name: \"{name}\" }}) {{ success }} projectLabelCreate(input: {{ name: \"{name}\" }}) {{ success }} }}"), json!({})).await;
    }
    let count = |sql: &str| a.store.with_conn(|c| c.query_row(sql, [], |r| r.get::<_, i64>(0))).unwrap() as usize;
    let lists = [
        ("projectLabels", count("SELECT COUNT(*) FROM project_labels")),
        ("issues", count("SELECT COUNT(*) FROM issues")),
        ("comments", count("SELECT COUNT(*) FROM comments")),
        ("teams", count("SELECT COUNT(*) FROM teams")),
        ("users", count("SELECT COUNT(*) FROM users WHERE kind = 'person'")),
        ("workflowStates", count("SELECT COUNT(*) FROM workflow_states")),
        ("issueLabels", count("SELECT COUNT(*) FROM labels")),
        ("projects", count("SELECT COUNT(*) FROM projects")),
        ("cycles", count("SELECT COUNT(*) FROM cycles")),
        ("projectMilestones", count("SELECT COUNT(*) FROM milestones")),
        ("issueRelations", count("SELECT COUNT(*) FROM issue_relations")),
        ("attachments", count("SELECT COUNT(*) FROM attachments")),
        ("teamMemberships", count("SELECT COUNT(*) FROM team_members")),
        ("projectStatuses", 6),
    ];
    for (field, expected) in lists {
        let mut after: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        loop {
            let d = a
                .ok(&o, &format!("query($a: String) {{ {field}(first: 2, after: $a) {{ nodes {{ id }} pageInfo {{ hasNextPage endCursor }} }} }}"), json!({ "a": after }))
                .await;
            for n in nodes(&d, field) {
                assert!(seen.insert(n["id"].as_str().unwrap().to_string()), "{field}: no record twice");
            }
            if d[field]["pageInfo"]["hasNextPage"] == false {
                break;
            }
            after = d[field]["pageInfo"]["endCursor"].as_str().map(str::to_string);
        }
        assert!(expected > 0, "{field}: the fixture has rows");
        assert_eq!(seen.len(), expected, "{field}: every record exported");
    }
    // Private rows export for their owner.
    for (user, field, table, col) in
        [(a.mia.clone(), "notifications", "notifications", "user_id"), (a.pia.clone(), "favorites", "favorites", "user_id"), (a.pia.clone(), "customViews", "views", "owner_id")]
    {
        let d = a.ok(&user, &format!("{{ {field}(first: 250) {{ nodes {{ id }} }} }}"), json!({})).await;
        let expected = a.store.with_conn(|c| c.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE {col} = ?1"), [&user], |r| r.get::<_, i64>(0))).unwrap();
        assert!(expected > 0);
        assert_eq!(nodes(&d, field).len() as i64, expected, "{field} for their owner");
    }
}

/// An API write reaches a second client's sync WebSocket while it is connected (API-01).
#[tokio::test]
async fn api_writes_reach_sync_clients_live() {
    let a = app();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, a.router.clone()).into_future());
    let token = a.store.create_token(&a.mia, "app").unwrap();
    let seq = a.store.with_conn(|c| c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get::<_, i64>(0))).unwrap();
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/sync?since={seq}&token={token}")).await.unwrap();
    let ready: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(ready["type"], "ready");

    let key = a.keys[&a.owner].clone();
    let query = format!("mutation {{ projectCreate(input: {{ name: \"Live project\", teamIds: [\"{}\"] }}) {{ success }} }}", a.tng);
    let out = {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let body = json!({ "query": query }).to_string();
        let req = format!(
            "POST /graphql HTTP/1.1\r\nHost: {addr}\r\nAuthorization: {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    };
    assert!(out.contains("\"success\":true"), "{out}");
    let pushed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let msg: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            if let Some(op) = msg["ops"].as_array().and_then(|ops| ops.iter().find(|o| o["entity"] == "projects").cloned()) {
                return op;
            }
        }
    })
    .await
    .expect("the project reaches the connected client");
    assert_eq!(pushed["data"]["name"], "Live project");
    assert_eq!(pushed["client_id"], compat::mutation::CLIENT_ID);
}

#[tokio::test]
async fn attachments_are_idempotent_per_url_with_icon_and_metadata() {
    let a = app();
    let o = a.owner.clone();
    a.ok(&o, "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success } }", json!({ "i": { "teamId": a.tng, "title": "Crash on launch" } })).await;
    let q = "mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id title subtitle url metadata source sourceType creator { id } issue { identifier } } } }";
    let first = a
        .ok(
            &o,
            q,
            json!({ "i": { "issueId": "TNG-1", "url": "https://errors.example.com/e/42", "title": "Error 42", "subtitle": "3 events", "iconUrl": "https://errors.example.com/icon.png", "metadata": { "events": 3 } } }),
        )
        .await;
    let att = first["attachmentCreate"]["attachment"].clone();
    assert_eq!(att["issue"]["identifier"], "TNG-1");
    assert_eq!(att["source"]["iconUrl"], "https://errors.example.com/icon.png");
    assert_eq!(att["metadata"], json!({ "events": 3 }));
    assert_eq!(att["creator"]["id"], json!(o));
    // The same URL on the same issue updates the attachment rather than adding another.
    let again = a
        .ok(&o, q, json!({ "i": { "issueId": "TNG-1", "url": "https://errors.example.com/e/42", "title": "Error 42", "subtitle": "7 events", "metadata": { "events": 7 } } }))
        .await;
    assert_eq!(again["attachmentCreate"]["attachment"]["id"], att["id"]);
    assert_eq!(again["attachmentCreate"]["attachment"]["subtitle"], "7 events");
    assert_eq!(again["attachmentCreate"]["attachment"]["metadata"], json!({ "events": 7 }));
    assert_eq!(again["attachmentCreate"]["attachment"]["source"]["iconUrl"], "https://errors.example.com/icon.png", "an update keeps the icon");
    let d = a
        .ok(&o, "{ issue(id: \"TNG-1\") { attachments { nodes { id } } } attachmentsForURL(url: \"https://errors.example.com/e/42\") { nodes { id issue { identifier } } } }", json!({}))
        .await;
    assert_eq!(nodes(&d, "issue.attachments").len(), 1);
    assert_eq!(nodes(&d, "attachmentsForURL")[0]["issue"]["identifier"], "TNG-1");

    // Linking a plain URL, and an attachment with a comment.
    let d = a.ok(&o, "mutation { attachmentLinkURL(issueId: \"TNG-1\", url: \"https://docs.example.com/runbook\") { attachment { id title } } }", json!({})).await;
    assert_eq!(d["attachmentLinkURL"]["attachment"]["title"], "https://docs.example.com/runbook");
    a.ok(&o, "mutation { attachmentCreate(input: { issueId: \"TNG-1\", url: \"https://chat.example.com/t/1\", title: \"Thread\", commentBody: \"Linked the thread\" }) { success } }", json!({}))
        .await;
    let d = a.ok(&o, "{ issue(id: \"TNG-1\") { attachments { nodes { title } } comments { nodes { body } } } }", json!({})).await;
    assert_eq!(nodes(&d, "issue.attachments").len(), 3);
    assert_eq!(names(&d, "issue.comments", "body"), vec!["Linked the thread"]);

    // Update and delete.
    let id = att["id"].as_str().unwrap();
    let d = a
        .ok(
            &o,
            "mutation($id: String!) { attachmentUpdate(id: $id, input: { title: \"Error 42 (resolved)\", iconUrl: \"https://errors.example.com/ok.png\" }) { attachment { title source } } }",
            json!({ "id": id }),
        )
        .await;
    assert_eq!(d["attachmentUpdate"]["attachment"]["title"], "Error 42 (resolved)");
    assert_eq!(d["attachmentUpdate"]["attachment"]["source"]["iconUrl"], "https://errors.example.com/ok.png");
    let body = a.gql(&o, q, json!({ "i": { "issueId": "TNG-1", "url": "https://x.example.com", "title": "x", "iconUrl": "javascript:alert(1)" } })).await;
    assert!(error_message(&body).contains("iconUrl"), "{body}");
    a.ok(&o, "mutation($id: String!) { attachmentDelete(id: $id) { success } }", json!({ "id": id })).await;
    let d = a.ok(&o, "{ attachmentsForURL(url: \"https://errors.example.com/e/42\") { nodes { id } } }", json!({})).await;
    assert_eq!(nodes(&d, "attachmentsForURL").len(), 0);
}

/// A database from before `attachments.icon_url` gains the column and keeps its attachments.
#[test]
fn upgraded_databases_gain_attachment_icons() {
    let dir = std::env::temp_dir().join(format!("tangent-icon-{}", uid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    let path = path.to_str().unwrap();
    let admin = {
        let store = Store::open(path).unwrap();
        let admin = store.create_user("Ada", None, "#000").unwrap();
        let (team, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
        store
            .mutate(
                &admin,
                None,
                &[m("issues", "i1", "create", json!({"team_id": team, "title": "x"})), m("attachments", "a1", "create", json!({"issue_id": "i1", "kind": "link", "url": "https://example.com"}))],
            )
            .unwrap();
        store.with_conn(|c| c.execute_batch("ALTER TABLE attachments DROP COLUMN icon_url")).unwrap();
        admin
    };
    let store = Store::open(path).unwrap();
    let (url, icon): (String, Option<String>) =
        store.with_conn(|c| c.query_row("SELECT url, icon_url FROM attachments WHERE id = 'a1'", [], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!((url.as_str(), icon), ("https://example.com", None));
    store.mutate(&admin, None, &[m("attachments", "a1", "update", json!({"icon_url": "https://example.com/i.png"}))]).unwrap();
    let icon: String = store.with_conn(|c| c.query_row("SELECT icon_url FROM attachments WHERE id = 'a1'", [], |r| r.get(0))).unwrap();
    assert_eq!(icon, "https://example.com/i.png");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn issue_subscribe_and_unsubscribe_follow_and_unfollow() {
    let a = app();
    let o = a.owner.clone();
    let d = a.ok(&o, "mutation($t: String!) { issueCreate(input: { teamId: $t, title: \"Followed\" }) { issue { id } } }", json!({ "t": a.tng })).await;
    let issue = d["issueCreate"]["issue"]["id"].as_str().unwrap().to_string();
    let followers = |d: &Value| names(d, "issue.subscribers", "email");
    let read = "query($i: String!) { issue(id: $i) { subscribers { nodes { email } } } }";
    let before = followers(&a.ok(&o, read, json!({ "i": issue })).await);
    assert!(!before.contains(&"mia@example.com".to_string()));

    // By email, then again: the second call changes nothing.
    for _ in 0..2 {
        let d = a.ok(&o, "mutation($i: String!) { issueSubscribe(id: $i, userEmail: \"MIA@example.com\") { success issue { id } } }", json!({ "i": issue })).await;
        assert_eq!(d["issueSubscribe"]["success"], true);
        assert_eq!(d["issueSubscribe"]["issue"]["id"], issue.as_str());
    }
    let after = followers(&a.ok(&o, read, json!({ "i": issue })).await);
    assert_eq!(after.iter().filter(|e| *e == "mia@example.com").count(), 1, "{after:?}");
    assert_eq!(after.len(), before.len() + 1);
    let rows = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issue_subscriptions WHERE issue_id = ?1 AND user_id = ?2", [&issue, &a.mia], |r| r.get::<_, i64>(0))).unwrap();
    assert_eq!(rows, 1, "the follow is a synced issue_subscriptions row");

    // The caller themself, by default; then by id.
    a.ok(&a.mia.clone(), "mutation($i: String!) { issueUnsubscribe(id: $i) { success } }", json!({ "i": issue })).await;
    assert_eq!(followers(&a.ok(&o, read, json!({ "i": issue })).await), before);
    a.ok(&o, "mutation($i: String!, $u: String) { issueSubscribe(id: $i, userId: $u) { success } }", json!({ "i": issue, "u": a.mia })).await;
    a.ok(&o, "mutation($i: String!, $u: String) { issueUnsubscribe(id: $i, userId: $u) { success } }", json!({ "i": issue, "u": a.mia })).await;
    assert_eq!(followers(&a.ok(&o, read, json!({ "i": issue })).await), before);

    let body = a.gql(&o, "mutation($i: String!, $u: String) { issueSubscribe(id: $i, userId: $u, userEmail: \"mia@example.com\") { success } }", json!({ "i": issue, "u": a.mia })).await;
    assert!(error_message(&body).contains("cannot be combined"), "{body}");
    // An issue the caller cannot see does not exist for them.
    let secret = a.ok(&o, "mutation($t: String!) { issueCreate(input: { teamId: $t, title: \"Hidden\" }) { issue { id } } }", json!({ "t": a.sec })).await;
    let body = a.gql(&a.mia.clone(), "mutation($i: String!) { issueSubscribe(id: $i) { success } }", json!({ "i": secret["issueCreate"]["issue"]["id"] })).await;
    assert!(body.get("errors").is_some(), "{body}");
}

/// Following an issue needs the follower to see it. Nobody, not even the owner, can make an
/// outsider or a guest of another team follow a private-team issue, through the API or through
/// sync; a mention of them in that issue neither subscribes nor notifies them.
#[tokio::test]
async fn people_who_cannot_see_an_issue_cannot_be_made_to_follow_it() {
    let a = app();
    let o = a.owner.clone();
    let d = a.ok(&o, "mutation($t: String!) { issueCreate(input: { teamId: $t, title: \"Secret\" }) { issue { id } } }", json!({ "t": a.sec })).await;
    let issue = d["issueCreate"]["issue"]["id"].as_str().unwrap().to_string();
    let follows = |user: &str| {
        a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issue_subscriptions WHERE issue_id = ?1 AND user_id = ?2", [&issue, user], |r| r.get::<_, i64>(0))).unwrap()
    };
    let notified = |user: &str| {
        a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM notifications WHERE issue_id = ?1 AND user_id = ?2", [&issue, user], |r| r.get::<_, i64>(0))).unwrap()
    };
    for (who, user, email) in [("outsider", a.mia.clone(), "mia@example.com"), ("guest", a.gus.clone(), "gus@example.com")] {
        let body = a.gql(&o, "mutation($i: String!, $u: String) { issueSubscribe(id: $i, userId: $u) { success } }", json!({ "i": issue, "u": user })).await;
        assert!(error_message(&body).contains("cannot see"), "the owner cannot make the {who} follow by id: {body}");
        let body = a.gql(&o, "mutation($i: String!, $e: String) { issueSubscribe(id: $i, userEmail: $e) { success } }", json!({ "i": issue, "e": email })).await;
        assert!(error_message(&body).contains("cannot see"), "the owner cannot make the {who} follow by email: {body}");
        let err = a.store.mutate(&o, None, &[m("issue_subscriptions", &uid(), "create", json!({"issue_id": issue, "user_id": user}))]).unwrap_err();
        assert!(err.message.contains("cannot see"), "sync refuses it too: {}", err.message);
        // A mention in the description or a comment does not subscribe or notify them either.
        let mention = format!("[@{who}](tangent://user/{user})");
        a.store.mutate(&o, None, &[m("issues", &issue, "update", json!({"description": format!("cc {mention}")}))]).unwrap();
        a.store.mutate(&o, None, &[m("comments", &uid(), "create", json!({"issue_id": issue, "body": format!("ping {mention}")}))]).unwrap();
        assert_eq!(follows(&user), 0, "the {who} follows nothing they cannot see");
        assert_eq!(notified(&user), 0, "the {who} is not notified about an issue they cannot see");
    }
    // Pia, in SEC, can be made to follow, and is notified when mentioned.
    a.ok(&o, "mutation($i: String!, $u: String) { issueSubscribe(id: $i, userId: $u) { success } }", json!({ "i": issue, "u": a.pia })).await;
    assert_eq!(follows(&a.pia), 1);
    a.store.mutate(&o, None, &[m("comments", &uid(), "create", json!({"issue_id": issue, "body": format!("ping [@Pia](tangent://user/{})", a.pia)}))]).unwrap();
    assert!(notified(&a.pia) >= 1, "members are still notified");
}

/// Relative dates in filters (`-P1D`) count from the server's clock, the same clock that
/// stamps records, so "created in the last day" means what it says (API-19).
#[tokio::test]
async fn relative_date_filters_count_from_the_store_clock() {
    let a = app();
    let o = a.owner.clone();
    let q = "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { issue { identifier } } }";
    a.ok(&o, q, json!({ "i": { "teamId": a.tng, "title": "Old" } })).await;
    a.tick(48);
    a.ok(&o, q, json!({ "i": { "teamId": a.tng, "title": "New" } })).await;
    a.tick(1);
    let titles = |d: &Value| names(d, "issues", "title");
    let d = a.ok(&o, "{ issues(filter: { createdAt: { gt: \"-P1D\" } }) { nodes { title } } }", json!({})).await;
    assert_eq!(titles(&d), vec!["New"], "created within the last day");
    let d = a.ok(&o, "{ issues(filter: { createdAt: { lt: \"-P1D\" } }) { nodes { title } } }", json!({})).await;
    assert_eq!(titles(&d), vec!["Old"], "created more than a day ago");
    let d = a.ok(&o, "{ issues(filter: { createdAt: { gte: \"-PT50H\" }, updatedAt: { lte: \"PT0S\" } }) { nodes { title } } }", json!({})).await;
    assert_eq!(titles(&d).len(), 2, "both fall within the last 50 hours");
    let d = a.ok(&o, "{ issues(filter: { createdAt: { gt: \"P1D\" } }) { nodes { title } } }", json!({})).await;
    assert!(titles(&d).is_empty(), "nothing is created in the future");
}

/// Backward paging (API-20): `last` takes the end of the list, `before` pages towards its start,
/// and page info says which way more records lie. `first` and `last` cannot be combined.
#[tokio::test]
async fn backward_paging_with_last_and_before() {
    let a = app();
    let o = a.owner.clone();
    let q = "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { issue { identifier } } }";
    for t in ["One", "Two", "Three", "Four", "Five"] {
        a.ok(&o, q, json!({ "i": { "teamId": a.tng, "title": t } })).await;
        a.tick(1);
    }
    // Newest first: Five, Four, Three, Two, One.
    let page = "query($l: Int, $f: Int, $b: String, $a: String) { issues(orderBy: createdAt, last: $l, first: $f, before: $b, after: $a) { nodes { title } pageInfo { hasNextPage hasPreviousPage startCursor endCursor } } }";
    let d = a.ok(&o, page, json!({ "l": 2 })).await;
    assert_eq!(names(&d, "issues", "title"), vec!["Two", "One"], "last: 2 is the end of the list");
    let info = &d["issues"]["pageInfo"];
    assert_eq!((info["hasPreviousPage"].as_bool(), info["hasNextPage"].as_bool()), (Some(true), Some(false)));
    let start = info["startCursor"].clone();
    let d = a.ok(&o, page, json!({ "l": 2, "b": start })).await;
    assert_eq!(names(&d, "issues", "title"), vec!["Four", "Three"], "the two before it");
    let info = &d["issues"]["pageInfo"];
    assert_eq!((info["hasPreviousPage"].as_bool(), info["hasNextPage"].as_bool()), (Some(true), Some(true)));
    let d = a.ok(&o, page, json!({ "l": 5, "b": info["startCursor"] })).await;
    assert_eq!(names(&d, "issues", "title"), vec!["Five"], "only one is left before Four");
    assert_eq!(d["issues"]["pageInfo"]["hasPreviousPage"], false);
    // `first` with `before` takes from the start of what lies before the cursor.
    let d = a.ok(&o, page, json!({ "f": 2, "b": start })).await;
    assert_eq!(names(&d, "issues", "title"), vec!["Five", "Four"]);
    // `after` and `before` together bound a window.
    let d = a.ok(&o, "{ issues(orderBy: createdAt, first: 1) { pageInfo { endCursor } } }", json!({})).await;
    let after_five = d["issues"]["pageInfo"]["endCursor"].clone();
    let d = a.ok(&o, page, json!({ "a": after_five, "b": start })).await;
    assert_eq!(names(&d, "issues", "title"), vec!["Four", "Three"], "between Five and Two");
    let body = a.gql(&o, page, json!({ "f": 1, "l": 1 })).await;
    assert!(error_message(&body).contains("either `first` or `last`"), "{body}");
}

#[tokio::test]
async fn auto_archived_projects_read_as_archived_and_unarchive_restores_them() {
    let a = app();
    let o = a.owner.clone();
    let d = a
        .ok(&o, "mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { project { id archivedAt autoArchivedAt trashed } } }", json!({ "i": { "name": "Shipped", "teamIds": ["TNG"], "statusId": "completed" } }))
        .await;
    let project = d["projectCreate"]["project"]["id"].as_str().unwrap().to_string();
    assert!(d["projectCreate"]["project"]["archivedAt"].is_null());
    assert!(d["projectCreate"]["project"]["autoArchivedAt"].is_null());
    // Six months (the team's default auto-archive period) later the server archives it.
    a.tick(24 * 181);
    a.store.tick().unwrap();
    let d = a.ok(&o, "{ projects { nodes { id } } }", json!({})).await;
    assert!(nodes(&d, "projects").is_empty(), "archived projects leave lists");
    let d = a.ok(&o, "{ projects(includeArchived: true) { nodes { id archivedAt autoArchivedAt trashed } } }", json!({})).await;
    let p = &nodes(&d, "projects")[0];
    assert!(p["archivedAt"].is_string() && p["autoArchivedAt"].is_string(), "{p}");
    assert_eq!(p["trashed"], false, "archived, not in the trash");
    let d = a.ok(&o, "query($id: String!) { project(id: $id) { name archivedAt } }", json!({ "id": project })).await;
    assert_eq!(d["project"]["name"], "Shipped", "still reachable by id");
    // `projectUnarchive` restores it (Linear: it restores archived and trashed projects).
    a.ok(&o, "mutation($id: String!) { projectUnarchive(id: $id) { success } }", json!({ "id": project })).await;
    let d = a.ok(&o, "{ projects { nodes { id archivedAt autoArchivedAt } } }", json!({})).await;
    assert_eq!(nodes(&d, "projects")[0]["id"], json!(project));
    assert!(nodes(&d, "projects")[0]["autoArchivedAt"].is_null());
}

/// `documentCreate` (Linear's `DocumentCreateInput`): a page in one team, project or issue, under
/// a parent page (which keeps the parent's place), or with no place private to its creator.
/// Two places, someone else's private space, or a place the caller can't see are refused.
#[tokio::test]
async fn document_create_puts_pages_in_one_place() {
    let a = app();
    let o = a.owner.clone();
    let mia = a.mia.clone();
    let q = "mutation($i: DocumentCreateInput!) { documentCreate(input: $i) { success document { id title content issue { identifier } team { key } project { id } creator { email } } } }";
    let d = a.ok(&o, "mutation($t: String!) { issueCreate(input: { teamId: $t, title: \"Change\" }) { issue { id identifier } } }", json!({ "t": a.tng })).await;
    let issue = d["issueCreate"]["issue"].clone();
    let d = a.ok(&mia, q, json!({ "i": { "title": "Change record", "content": "Closed port 22.", "issueId": issue["identifier"] } })).await;
    let page = &d["documentCreate"]["document"];
    assert_eq!(d["documentCreate"]["success"], true);
    assert_eq!((page["issue"]["identifier"].clone(), page["content"].clone(), page["creator"]["email"].clone()), (issue["identifier"].clone(), json!("Closed port 22."), json!("mia@example.com")));
    let row: (String, String) = a.store.with_conn(|c| c.query_row("SELECT location, creator_id FROM documents WHERE id = ?1", [page["id"].as_str().unwrap()], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!(row, ("issue".to_string(), mia.clone()));
    // A team page, and a sub-page that stays in its parent's team.
    let d = a.ok(&mia, q, json!({ "i": { "title": "Runbook", "teamId": a.tng } })).await;
    let team_page = d["documentCreate"]["document"]["id"].clone();
    assert_eq!(d["documentCreate"]["document"]["team"]["key"], "TNG");
    let d = a.ok(&mia, "mutation($i: DocumentCreateInput!) { documentCreate(input: $i) { document { id parentDocument { id } } } }", json!({ "i": { "title": "Step 1", "parentDocumentId": team_page } })).await;
    assert_eq!(d["documentCreate"]["document"]["parentDocument"]["id"], team_page);
    // No place: private to the caller (personalUserId must be the caller).
    let d = a.ok(&mia, q, json!({ "i": { "title": "Notes", "personalUserId": mia } })).await;
    let notes = d["documentCreate"]["document"]["id"].as_str().unwrap().to_string();
    let location: String = a.store.with_conn(|c| c.query_row("SELECT location FROM documents WHERE id = ?1", [&notes], |r| r.get(0))).unwrap();
    assert_eq!(location, "personal");
    let body = a.gql(&mia, q, json!({ "i": { "title": "x", "personalUserId": a.owner } })).await;
    assert!(error_message(&body).contains("acting user"), "{body}");
    let body = a.gql(&mia, q, json!({ "i": { "title": "x", "teamId": a.tng, "issueId": issue["id"] } })).await;
    assert!(error_message(&body).contains("one of"), "{body}");
    let body = a.gql(&mia, q, json!({ "i": { "title": "  ", "teamId": a.tng } })).await;
    assert!(error_message(&body).contains("title"), "{body}");
    // A private team Mia isn't in does not exist for her.
    let body = a.gql(&mia, q, json!({ "i": { "title": "x", "teamId": a.sec } })).await;
    assert!(body.get("errors").is_some(), "{body}");
    let body = a.gql(&mia, q, json!({ "i": { "title": "x", "teamId": a.tng, "lastAppliedTemplateId": "t" } })).await;
    assert!(error_message(&body).contains("lastAppliedTemplateId"), "unsupported fields are refused, not dropped: {body}");
}

#[tokio::test]
async fn cycle_archive_is_scoped_reversible_and_releases_issues() {
    let a = app();
    let (cycle, issue) = (uid(), uid());
    a.store.mutate(&a.owner, None, &[
        m("cycles", &cycle, "create", json!({"team_id":a.tng,"name":"Launch","starts_at":"2027-01-10T00:00:00Z","ends_at":"2027-01-21T00:00:00Z"})),
        m("issues", &issue, "create", json!({"team_id":a.tng,"cycle_id":cycle,"title":"Keep this work"}))
    ]).unwrap();
    let request = "mutation($id: String!) { cycleArchive(id:$id) { success entity { id archivedAt isActive } } }";
    let q = json!({"id":cycle});
    assert!(a.gql(&a.mia, request, q.clone()).await["errors"].is_array());
    let result = a.ok(&a.owner, request, q.clone()).await;
    let payload = &result["cycleArchive"];
    assert_eq!(payload["success"], true);
    assert_eq!(payload["entity"]["id"], cycle);
    assert_eq!(payload["entity"]["isActive"], false);
    assert!(payload["entity"]["archivedAt"].is_string());
    let lists = "{ cycles { nodes { id } } all:cycles(includeArchived:true) { nodes { id archivedAt } } issues { nodes { id cycle { id } archivedAt } } }";
    let d = a.ok(&a.owner, lists, json!({})).await;
    assert_eq!(d["cycles"]["nodes"], json!([]));
    assert_eq!(d["all"]["nodes"][0]["id"], cycle);
    assert_eq!(d["issues"]["nodes"][0], json!({"id":issue,"cycle":null,"archivedAt":null}));
    let restore = m("cycles", &cycle, "update", json!({"archived_at":null}));
    assert!(a.store.mutate(&a.mia, None, std::slice::from_ref(&restore)).is_err());
    a.store.mutate(&a.owner, None, &[restore]).unwrap();
    let d = a.ok(&a.owner, lists, json!({})).await;
    assert_eq!(d["cycles"]["nodes"][0]["id"], cycle);
    assert!(d["issues"]["nodes"][0]["cycle"].is_null());
}
