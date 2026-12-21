//! Feedback boards, roadmaps and CRMs (wave 15, package feedback-crm-clients). Each scenario
//! plays the vendor's side over HTTP the way its listing and public docs describe its tracker
//! integration: it connects (an app installed with `actor=app` and a webhook URL, a member's
//! OAuth grant, or a personal API key), files or links issues, records demand as customer
//! requests through the customer API (`compat/customers.rs`, API-26), and closes the loop when
//! the issue's state changes (the app's signed webhook, or polling).
//!
//! The first test covers the customer API itself; DIR-276 (Featurebase) and DIR-312 (Canny) also
//! drive the board's own webhooks into an inbound address (`feedback_hooks.rs`).

use crate::kit::*;
use crate::mcp_kit::{make_owner, oauth_install};
use base64::Engine;
use serde_json::{Value, json};
use std::collections::HashMap;

// ---- helpers ------------------------------------------------------------------------------

/// A server with Ada as owner and customer tracking on (the default tiers and statuses exist).
async fn world() -> Server {
    let s = Server::start().await;
    make_owner(&s);
    s.store.mutate("", None, &[m("customer_settings", "customers", "update", json!({"enabled": true}))]).unwrap();
    s
}

/// A vendor app Ada installed for the workspace (`actor=app`), with its webhook receiver.
struct App {
    api: ApiKeyClient,
    me: String,
    rx: WebhookReceiver,
    secret: String,
}

async fn install(s: &Server, name: &str, scope: &str) -> App {
    let rx = WebhookReceiver::start().await;
    let t = oauth_install(s, name, scope, Some(&rx.url)).await;
    let me = t.api.ok("{ viewer { id name } }", json!({})).await;
    assert_eq!(me["viewer"]["name"], name);
    App { api: t.api, me: me["viewer"]["id"].as_str().unwrap().to_string(), rx, secret: t.webhook_secret.expect("a webhook secret") }
}

impl App {
    /// The newest verified delivery matching `what` (waits up to ten seconds).
    async fn event(&self, what: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..40 {
            let n = self.rx.settle().await;
            if n > 0
                && let Some(e) = self.rx.verified(&self.secret, n).await.into_iter().rev().find(|e| what(e))
            {
                return e;
            }
        }
        panic!("no matching delivery");
    }

    /// Every verified delivery so far.
    async fn all(&self) -> Vec<Value> {
        let n = self.rx.settle().await;
        if n == 0 { vec![] } else { self.rx.verified(&self.secret, n).await }
    }
}

/// An Issue update that moved `issue` into a state of type `ty`.
fn moved(e: &Value, issue: &str, ty: &str) -> bool {
    e["type"] == "Issue" && e["action"] == "update" && e["data"]["id"] == issue && e["data"]["state"]["type"] == ty && e["updatedFrom"].get("stateId").is_some()
}

const CUSTOMER: &str = "id name domains externalIds revenue size slugId url tier { name } status { name } owner { name } approximateNeedCount";
const NEED: &str = "id priority body content url customer { id name } issue { id identifier title state { type } } project { name } creator { name }";

async fn upsert(api: &ApiKeyClient, input: Value) -> Value {
    let d = api.ok(&format!("mutation($i: CustomerUpsertInput!) {{ customerUpsert(input: $i) {{ success customer {{ {CUSTOMER} }} }} }}"), json!({"i": input})).await;
    assert_eq!(d["customerUpsert"]["success"], true);
    d["customerUpsert"]["customer"].clone()
}

async fn need(api: &ApiKeyClient, input: Value) -> Value {
    let d = api.ok(&format!("mutation($i: CustomerNeedCreateInput!) {{ customerNeedCreate(input: $i) {{ success need {{ {NEED} }} }} }}"), json!({"i": input})).await;
    assert_eq!(d["customerNeedCreate"]["success"], true);
    d["customerNeedCreate"]["need"].clone()
}

async fn needs_on(api: &ApiKeyClient, issue: &str) -> Vec<Value> {
    let d = api.ok(&format!("query($id: String!) {{ issue(id: $id) {{ needs {{ nodes {{ {NEED} }} }} }} }}"), json!({"id": issue})).await;
    d["issue"]["needs"]["nodes"].as_array().cloned().unwrap_or_default()
}

fn customer_names(needs: &[Value]) -> Vec<String> {
    let mut v: Vec<String> = needs.iter().filter_map(|n| n["customer"]["name"].as_str().map(str::to_string)).collect();
    v.sort();
    v.dedup();
    v
}

async fn set_state(api: &ApiKeyClient, issue: &str, state: &str) -> Value {
    let d = api.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success issue { id state { type name } priority } } }", json!({"id": issue, "i": {"stateId": state}})).await;
    assert_eq!(d["issueUpdate"]["success"], true);
    d["issueUpdate"]["issue"].clone()
}

async fn update_issue(api: &ApiKeyClient, issue: &str, input: Value) -> Value {
    let d = api.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success issue { id identifier priority description state { type } } } }", json!({"id": issue, "i": input})).await;
    assert_eq!(d["issueUpdate"]["success"], true);
    d["issueUpdate"]["issue"].clone()
}

async fn link(api: &ApiKeyClient, issue: &str, url: &str, title: &str, subtitle: &str) -> Value {
    let d = api
        .ok("mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id url title subtitle } } }", json!({"i": {"issueId": issue, "url": url, "title": title, "subtitle": subtitle}}))
        .await;
    assert_eq!(d["attachmentCreate"]["success"], true);
    d["attachmentCreate"]["attachment"].clone()
}

async fn comment(api: &ApiKeyClient, issue: &str, body: &str) -> Value {
    let d = api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success comment { id body user { id name } } } }", json!({"i": {"issueId": issue, "body": body}})).await;
    assert_eq!(d["commentCreate"]["success"], true);
    d["commentCreate"]["comment"].clone()
}

async fn project(api: &ApiKeyClient, input: Value) -> Value {
    let d = api.ok("mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { success project { id name url targetDate } } }", json!({"i": input})).await;
    assert_eq!(d["projectCreate"]["success"], true);
    d["projectCreate"]["project"].clone()
}

async fn label(api: &ApiKeyClient, team: &str, name: &str) -> String {
    let d = api.ok("mutation($i: IssueLabelCreateInput!) { issueLabelCreate(input: $i) { success issueLabel { id } } }", json!({"i": {"teamId": team, "name": name}})).await;
    d["issueLabelCreate"]["issueLabel"]["id"].as_str().unwrap().to_string()
}

fn label_id(s: &Server, name: &str) -> String {
    s.store.with_conn(|c| c.query_row("SELECT id FROM labels WHERE name = ?1", [name], |r| r.get(0)).unwrap())
}

/// A workspace member (role `member`) with a personal API key.
fn member(s: &Server, name: &str, email: &str) -> (String, String) {
    let id = s.store.create_user(name, Some(email), "#336699").unwrap();
    tangent_server::auth::set_role(&s.store, &id, "member").unwrap();
    let key = tangent_server::compat::create_personal_key(&s.store, &id, "feedback").unwrap();
    (id, key)
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

// ---- the customer API (API-26) ------------------------------------------------------------

/// Create, upsert (by id, external ID, domain), filter, request and delete customers through the
/// GraphQL API, with the native rules intact (unique domains, the switch, guests).
#[tokio::test]
async fn customer_api_create_upsert_needs_and_filters() {
    let s = world().await;
    let api = s.api_key();

    let acme = api
        .ok(
            &format!("mutation($i: CustomerCreateInput!) {{ customerCreate(input: $i) {{ success customer {{ {CUSTOMER} }} }} }}"),
            json!({"i": {"name": "Acme", "domains": ["https://www.Acme.com/about"], "externalIds": ["crm-1"], "revenue": 120000, "size": 50}}),
        )
        .await["customerCreate"]["customer"]
        .clone();
    assert_eq!(acme["domains"], json!(["acme.com"]), "domains are normalized");
    assert_eq!(acme["status"]["name"], "Active", "the first status by position");
    assert!(acme["url"].as_str().unwrap().ends_with(&format!("/customer/{}", acme["slugId"].as_str().unwrap())));
    let dup = api.gql("mutation($i: CustomerCreateInput!) { customerCreate(input: $i) { success } }", json!({"i": {"name": "Acme 2", "domains": ["acme.com"]}})).await;
    assert!(dup["errors"][0]["message"].as_str().unwrap().contains("already belongs to Acme"), "{dup}");
    let free = api.gql("mutation($i: CustomerCreateInput!) { customerCreate(input: $i) { success } }", json!({"i": {"name": "Gmail", "domains": ["gmail.com"]}})).await;
    assert!(free["errors"][0]["message"].as_str().unwrap().contains("excluded"), "{free}");

    // Upsert by external ID updates; `tierName` reuses or makes a tier.
    let again = upsert(&api, json!({"externalId": "crm-1", "revenue": 150000, "tierName": "Enterprise"})).await;
    assert_eq!(again["id"], acme["id"]);
    assert_eq!((again["revenue"].as_i64(), again["tier"]["name"].as_str()), (Some(150000), Some("Enterprise")));
    let globex = upsert(&api, json!({"externalId": "crm-2", "name": "Globex", "domains": ["globex.io"], "tierName": "tier 1"})).await;
    assert_eq!(globex["externalIds"], json!(["crm-2"]));
    assert_eq!(globex["tier"]["name"], "Tier 1", "an existing tier, matched without case");
    let by_domain = upsert(&api, json!({"domains": ["globex.io"], "size": 300})).await;
    assert_eq!((by_domain["id"].clone(), by_domain["size"].as_f64()), (globex["id"].clone(), Some(300.0)));
    // A match by domain or by id records the given external ID, so the CRM's next upsert by
    // that external ID alone finds the same customer rather than making a second one.
    let linked = upsert(&api, json!({"domains": ["globex.io"], "externalId": "hubspot-77"})).await;
    assert_eq!((linked["id"].clone(), linked["externalIds"].clone()), (globex["id"].clone(), json!(["crm-2", "hubspot-77"])));
    let later = upsert(&api, json!({"externalId": "hubspot-77", "name": "Globex Corp"})).await;
    assert_eq!(later["id"], globex["id"], "found by the external ID recorded on the domain match");
    let by_id = upsert(&api, json!({"id": acme["id"], "externalId": "attio-9"})).await;
    assert_eq!(by_id["externalIds"], json!(["crm-1", "attio-9"]));
    let later = upsert(&api, json!({"externalId": "attio-9", "name": "Acme"})).await;
    assert_eq!(later["id"], acme["id"]);
    let count = api.ok("{ customers { nodes { id } } }", json!({})).await["customers"]["nodes"].as_array().unwrap().len();
    assert_eq!(count, 2, "no duplicates");
    let globex = upsert(&api, json!({"externalId": "crm-2", "name": "Globex"})).await;
    let nameless = api.gql("mutation($i: CustomerUpsertInput!) { customerUpsert(input: $i) { success } }", json!({"i": {"externalId": "crm-404"}})).await;
    assert!(nameless["errors"][0]["message"].as_str().unwrap().contains("`name` is required"));
    let both = api.gql("mutation($i: CustomerUpsertInput!) { customerUpsert(input: $i) { success } }", json!({"i": {"externalId": "crm-1", "tierId": "x", "tierName": "y"}})).await;
    assert!(both["errors"].is_array());

    // Filters, including the array comparators on domains and external IDs.
    let found = api.ok("query($f: CustomerFilter) { customers(filter: $f) { nodes { name } } }", json!({"f": {"domains": {"some": {"eq": "acme.com"}}}})).await;
    assert_eq!(found["customers"]["nodes"], json!([{"name": "Acme"}]));
    let found = api.ok("query($f: CustomerFilter) { customers(filter: $f) { nodes { name } } }", json!({"f": {"externalIds": {"some": {"eq": "crm-2"}}}})).await;
    assert_eq!(found["customers"]["nodes"], json!([{"name": "Globex"}]));
    let found = api.ok("query($f: CustomerFilter) { customers(filter: $f) { nodes { name } } }", json!({"f": {"revenue": {"gt": 140000}, "tier": {"displayName": {"eq": "Enterprise"}}}})).await;
    assert_eq!(found["customers"]["nodes"], json!([{"name": "Acme"}]));
    let by_slug = api.ok("query($id: String!) { customer(id: $id) { name } }", json!({"id": acme["slugId"]})).await;
    assert_eq!(by_slug["customer"]["name"], "Acme");
    let tiers = api.ok("{ customerTiers { nodes { name position } } customerStatuses { nodes { name } } }", json!({})).await;
    assert!(tiers["customerTiers"]["nodes"].as_array().unwrap().iter().any(|t| t["name"] == "Enterprise"));
    assert_eq!(tiers["customerStatuses"]["nodes"].as_array().unwrap().len(), 3);

    // Requests: by customer external ID or id, on an issue (UUID or identifier).
    let issue = api.create_issue(json!({"teamId": s.team, "title": "Bulk export"})).await;
    let n1 = need(&api, json!({"customerExternalId": "crm-2", "issueId": issue["identifier"], "body": "We export weekly.", "attachmentUrl": "https://support.example/t/1", "priority": 1})).await;
    assert_eq!((n1["priority"].as_f64(), n1["url"].as_str(), n1["customer"]["name"].as_str()), (Some(1.0), Some("https://support.example/t/1"), Some("Globex")));
    assert_eq!((n1["content"].as_str(), n1["issue"]["identifier"].clone()), (Some("We export weekly."), issue["identifier"].clone()));
    let n2 = need(&api, json!({"customerId": globex["id"], "issueId": issue["id"], "body": "Also CSV please."})).await;
    assert_eq!(n2["priority"], 0.0);
    need(&api, json!({"customerId": acme["id"], "issueId": issue["id"]})).await;
    let on = needs_on(&api, issue["id"].as_str().unwrap()).await;
    assert_eq!(on.len(), 3);
    assert_eq!(customer_names(&on), vec!["Acme", "Globex"]);
    let counted = api.ok("query($id: String!) { customer(id: $id) { approximateNeedCount needs { id } } }", json!({"id": globex["id"]})).await;
    assert_eq!((counted["customer"]["approximateNeedCount"].as_f64(), counted["customer"]["needs"].as_array().unwrap().len()), (Some(1.0), 2), "two requests, one issue");
    let up = api
        .ok("mutation($id: String!, $i: CustomerNeedUpdateInput!) { customerNeedUpdate(id: $id, input: $i) { success need { priority } updatedRelatedNeeds { id priority } } }", json!({"id": n2["id"], "i": {"priority": 1, "applyPriorityToRelatedNeeds": true}}))
        .await;
    assert_eq!(up["customerNeedUpdate"]["need"]["priority"], 1.0);
    assert_eq!(up["customerNeedUpdate"]["updatedRelatedNeeds"], json!([{"id": n1["id"], "priority": 1.0}]));
    let important = api.ok("query($f: CustomerNeedFilter) { customerNeeds(filter: $f) { nodes { id } } }", json!({"f": {"priority": {"eq": 1}, "customer": {"name": {"eq": "Globex"}}}})).await;
    assert_eq!(important["customerNeeds"]["nodes"].as_array().unwrap().len(), 2);
    let no_issue = api.gql("mutation($i: CustomerNeedCreateInput!) { customerNeedCreate(input: $i) { success } }", json!({"i": {"customerId": acme["id"], "body": "orphan"}})).await;
    assert!(no_issue["errors"][0]["message"].as_str().unwrap().contains("issueId"));
    let created_as = api.gql("mutation($i: CustomerNeedCreateInput!) { customerNeedCreate(input: $i) { success } }", json!({"i": {"customerId": acme["id"], "issueId": issue["id"], "createAsUser": "Dana"}})).await;
    assert_eq!(created_as["errors"][0]["extensions"]["type"], "forbidden", "createAsUser is for apps acting as themselves");

    // The app sees the same rows (the native request rows), and the native rules hold.
    let rows: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM customer_requests WHERE issue_id = ?1", [issue["id"].as_str().unwrap()], |r| r.get(0)).unwrap());
    assert_eq!(rows, 3);
    let cleared = api.ok(&format!("mutation($id: String!, $i: CustomerUpdateInput!) {{ customerUpdate(id: $id, input: $i) {{ customer {{ {CUSTOMER} }} }} }}"), json!({"id": acme["id"], "i": {"ownerId": s.admin}})).await;
    assert_eq!(cleared["customerUpdate"]["customer"]["owner"]["name"], "Ada Admin");
    let cleared = api.ok(&format!("mutation($id: String!, $i: CustomerUpdateInput!) {{ customerUpdate(id: $id, input: $i) {{ customer {{ {CUSTOMER} }} }} }}"), json!({"id": acme["id"], "i": {"ownerId": null}})).await;
    assert!(cleared["customerUpdate"]["customer"]["owner"].is_null());
    let slack = api.gql("mutation($id: String!, $i: CustomerUpdateInput!) { customerUpdate(id: $id, input: $i) { success } }", json!({"id": acme["id"], "i": {"slackChannelId": "C1"}})).await;
    assert!(slack["errors"][0]["message"].as_str().unwrap().contains("Slack channels"), "{slack}");

    // Guests see none of it and cannot write; a member can.
    let (gus, gus_key) = member(&s, "Gus Guest", "gus@example.com");
    tangent_server::auth::set_role(&s.store, &gus, "guest").unwrap();
    let guest = ApiKeyClient { http: s.http.clone(), url: format!("{}/graphql", s.base), auth: gus_key };
    assert_eq!(guest.ok("{ customers { nodes { id } } customerNeeds { nodes { id } } }", json!({})).await, json!({"customers": {"nodes": []}, "customerNeeds": {"nodes": []}}));
    assert!(guest.gql("mutation($i: CustomerUpsertInput!) { customerUpsert(input: $i) { success } }", json!({"i": {"name": "Sneaky"}})).await["errors"].is_array());

    // Deleting a customer removes its requests; with the switch off nothing new is made.
    let del = api.ok("mutation($id: String!) { customerDelete(id: $id) { success entityId } }", json!({"id": globex["id"]})).await;
    assert_eq!(del["customerDelete"]["success"], true);
    assert_eq!(needs_on(&api, issue["id"].as_str().unwrap()).await.len(), 1);
    s.store.mutate("", None, &[m("customer_settings", "customers", "update", json!({"enabled": false}))]).unwrap();
    let off = api.gql("mutation($i: CustomerUpsertInput!) { customerUpsert(input: $i) { success } }", json!({"i": {"name": "Initech"}})).await;
    assert!(off["errors"][0]["message"].as_str().unwrap().contains("turned off"), "{off}");
}

/// A trashed issue's customer requests leave `Customer.needs`,
/// `approximateNeedCount`, `Project.needs` and `customerNeeds`, and come back on restore.
#[tokio::test]
async fn trashed_issues_drop_out_of_customer_requests() {
    let s = world().await;
    let api = s.api_key();
    let acme = upsert(&api, json!({"externalId": "crm-1", "name": "Acme"})).await;
    let p = project(&api, json!({"name": "Exports", "teamIds": [s.team]})).await;
    let kept = api.create_issue(json!({"teamId": s.team, "title": "CSV export", "projectId": p["id"]})).await;
    let gone = api.create_issue(json!({"teamId": s.team, "title": "PDF export", "projectId": p["id"]})).await;
    need(&api, json!({"customerId": acme["id"], "issueId": kept["id"], "body": "csv"})).await;
    need(&api, json!({"customerId": acme["id"], "issueId": gone["id"], "body": "pdf"})).await;
    let read = || async {
        let d = api
            .ok(
                "query($c: String!, $p: String!) { customer(id: $c) { approximateNeedCount needs { body } } project(id: $p) { needs { nodes { body } } } customerNeeds { nodes { body } } }",
                json!({"c": acme["id"], "p": p["id"]}),
            )
            .await;
        let bodies = |v: &Value| -> Vec<String> {
            let mut b: Vec<String> = v.as_array().unwrap().iter().map(|n| n["body"].as_str().unwrap_or_default().to_string()).collect();
            b.sort();
            b
        };
        (d["customer"]["approximateNeedCount"].as_f64(), bodies(&d["customer"]["needs"]), bodies(&d["project"]["needs"]["nodes"]), bodies(&d["customerNeeds"]["nodes"]))
    };
    let both = vec!["csv".to_string(), "pdf".to_string()];
    assert_eq!(read().await, (Some(2.0), both.clone(), both.clone(), both.clone()));
    let d = api.ok("mutation($id: String!) { issueDelete(id: $id) { success } }", json!({"id": gone["id"]})).await;
    assert_eq!(d["issueDelete"]["success"], true);
    let csv = vec!["csv".to_string()];
    assert_eq!(read().await, (Some(1.0), csv.clone(), csv.clone(), csv.clone()), "the trashed issue's request drops out");
    let filtered = api.ok("query($f: CustomerFilter) { customers(filter: $f) { nodes { name } } }", json!({"f": {"needs": {"some": {"issue": {"id": {"eq": gone["id"]}}}}}})).await;
    assert_eq!(filtered["customers"]["nodes"], json!([]), "filters skip it too");
}

/// A board event whose write fails (here: the database refuses new comments and requests) is
/// not marked as seen, so the vendor's redelivery applies it: the author's request, a vote, a
/// status change and a comment each land once, after the failure clears.
#[tokio::test]
async fn feedback_hooks_apply_a_failed_write_on_redelivery() {
    let s = world().await;
    upsert(&s.api_key(), json!({"name": "Acme", "domains": ["acme.com"]})).await;
    let addr = s.inbound(json!({"label": "Canny"})).await;
    let post = json!({"id": "p_9", "title": "Dark mode", "details": "Please.", "url": "https://feedback.example/canny/p/dark", "score": 1, "status": "open", "author": {"name": "Wile E.", "email": "wile@acme.com"}});
    let send = |ev: Value| {
        let addr = &addr;
        async move { addr.adapter("canny", "application/json", ev.to_string().into_bytes(), &[]).await }
    };
    let fail = |on: bool| {
        s.store.with_conn(|c| {
            if on {
                c.execute_batch(
                    "CREATE TRIGGER fail_comments BEFORE INSERT ON comments BEGIN SELECT RAISE(ABORT, 'disk full'); END;
                     CREATE TRIGGER fail_requests BEFORE INSERT ON customer_requests BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
                )
            } else {
                c.execute_batch("DROP TRIGGER fail_comments; DROP TRIGGER fail_requests;")
            }
            .unwrap()
        })
    };
    let created = json!({"created": "x", "object": post, "objectType": "post", "type": "post.created"});
    let mut changed = post.clone();
    changed["status"] = json!("planned");
    let events = [
        json!({"created": "x", "object": {"id": "vote_1", "post": post, "voter": {"name": "road", "email": "road@acme.com"}}, "objectType": "vote", "type": "vote.created"}),
        json!({"created": "x", "object": changed, "objectType": "post", "type": "post.status_changed"}),
        json!({"created": "x", "object": {"id": "c_1", "value": "Week view too.", "post": post, "author": {"name": "Road Runner"}}, "objectType": "comment", "type": "comment.created"}),
    ];
    fail(true);
    let r = send(created.clone()).await;
    assert!(r.status >= 400, "the author's request fails to save: {} {}", r.status, r.body);
    for ev in &events {
        let r = send(ev.clone()).await;
        assert!(r.status >= 400, "{} {}", r.status, r.body);
    }
    fail(false);
    let r = send(created).await;
    let issue = r.body["id"].as_str().unwrap().to_string();
    assert_eq!(r.body["demand"], 1, "the redelivered post adds the author's request: {}", r.body);
    let r = send(events[0].clone()).await;
    assert_eq!((r.body["duplicate"].clone(), r.body["demand"].clone()), (Value::Null, json!(2)), "the redelivered vote counts: {}", r.body);
    for ev in &events[1..] {
        let r = send(ev.clone()).await;
        assert_eq!(r.body["commented"], true, "{}", r.body);
    }
    let notes = s.comments(&issue);
    assert!(notes.iter().any(|c| c.contains("Status on Canny is now \u{201c}planned\u{201d}")), "{notes:?}");
    assert!(notes.iter().any(|c| c.contains("Road Runner commented on Canny")), "{notes:?}");
    // And once applied, a further repeat is a duplicate.
    let r = send(events[0].clone()).await;
    assert_eq!((r.body["duplicate"].clone(), r.body["demand"].clone()), (json!(true), json!(2)));
    let r = send(events[2].clone()).await;
    assert_eq!(r.body["commented"], false);
}

// ---- DIR rows -------------------------------------------------------------------------------

/// DIR-184 Sleekplan: a feedback board post becomes an issue (filed as the post's author, linked
/// to the post), and the issue's status flows back to the post through the app's webhook.
#[tokio::test]
async fn dir_184_sleekplan_posts_and_status_back() {
    let s = world().await;
    let sp = install(&s, "Sleekplan", "read,write").await;
    let mut posts: HashMap<String, (String, String)> = HashMap::new(); // issue id -> (post id, status)
    for (pid, title, who) in [("sp-41", "Dark mode for the widget", "Mira (Northwind)"), ("sp-42", "Export votes as CSV", "Jon (Initech)")] {
        let issue = sp.api.create_issue(json!({"teamId": s.team, "title": title, "description": format!("Posted on the Sleekplan board.\n\nhttps://feedback.example/sleekplan/{pid}"), "createAsUser": who})).await;
        link(&sp.api, issue["id"].as_str().unwrap(), &format!("https://feedback.example/sleekplan/{pid}"), &format!("Sleekplan: {title}"), "open").await;
        posts.insert(issue["id"].as_str().unwrap().to_string(), (pid.to_string(), "open".into()));
    }
    let (first, second) = {
        let mut ids: Vec<&String> = posts.keys().collect();
        ids.sort_by_key(|i| s.issue(i)["number"].as_i64());
        (ids[0].clone(), ids[1].clone())
    };
    let shown = sp.api.ok("query($id: String!) { issue(id: $id) { botActor { name } creator { name } attachments { nodes { url } } } }", json!({"id": first})).await;
    assert_eq!(shown["issue"]["botActor"]["name"], "Mira (Northwind)", "shown as the post's author");
    assert_eq!(shown["issue"]["attachments"]["nodes"][0]["url"], "https://feedback.example/sleekplan/sp-41");

    // The team works it; each move reaches Sleekplan, which maps the state type to a post status.
    let ada = s.api_key();
    let status_for = |ty: &str| match ty {
        "started" => "in progress",
        "completed" => "done",
        "canceled" => "closed",
        _ => "planned",
    };
    for (issue, ty) in [(&first, "started"), (&first, "completed"), (&second, "canceled")] {
        set_state(&ada, issue, &s.state(ty)).await;
        let e = sp.event(|e| moved(e, issue, ty)).await;
        // Sleekplan finds its post through the link it made.
        let found = sp.api.ok("query($id: String!) { issue(id: $id) { attachments { nodes { url } } } }", json!({"id": e["data"]["id"]})).await;
        let url = found["issue"]["attachments"]["nodes"][0]["url"].as_str().unwrap().to_string();
        let entry = posts.get_mut(issue.as_str()).unwrap();
        assert!(url.ends_with(&entry.0));
        entry.1 = status_for(e["data"]["state"]["type"].as_str().unwrap()).to_string();
        // It keeps the link's subtitle in step (same URL updates the attachment).
        link(&sp.api, issue, &url, "Sleekplan post", &entry.1).await;
    }
    assert_eq!(posts[&first].1, "done");
    assert_eq!(posts[&second].1, "closed");
    let subtitle = s.attachments(&first).into_iter().map(|a| a["subtitle"].as_str().unwrap_or_default().to_string()).collect::<Vec<_>>();
    assert_eq!(subtitle, vec!["done"], "one attachment, updated in place");
}

/// DIR-221 Attio: the CRM syncs companies as customers (record id as external ID, domains,
/// revenue, size, tier) and adds customer requests and issues from a record.
#[tokio::test]
async fn dir_221_attio_crm_sync_and_requests() {
    let s = world().await;
    let attio = install(&s, "Attio", "read,write,customer:write").await;
    // A first full sync of three company records, then a re-sync that changes one.
    for (rec, name, domain, arr, size) in [("rec_01", "Northwind", "northwind.io", 480000, 900), ("rec_02", "Initech", "initech.com", 36000, 40), ("rec_03", "Umbrella", "umbrella.co", 92000, 210)] {
        let c = upsert(&attio.api, json!({"externalId": rec, "name": name, "domains": [domain], "revenue": arr, "size": size})).await;
        assert_eq!(c["externalIds"], json!([rec]));
    }
    let resync = upsert(&attio.api, json!({"externalId": "rec_01", "revenue": 520000, "domains": ["northwind.io", "northwind.com"]})).await;
    assert_eq!((resync["name"].as_str(), resync["revenue"].as_i64()), (Some("Northwind"), Some(520000)));
    assert_eq!(resync["domains"], json!(["northwind.io", "northwind.com"]), "the domain list is replaced");
    let all = attio.api.ok("{ customers { nodes { name } } }", json!({})).await;
    assert_eq!(all["customers"]["nodes"].as_array().unwrap().len(), 3);

    // From the Northwind record: a new issue with the request, and a request on an existing one.
    let issue = attio.api.create_issue(json!({"teamId": s.team, "title": "SAML group sync", "description": "Raised from the Northwind record in Attio."})).await;
    let n = need(&attio.api, json!({"customerExternalId": "rec_01", "issueId": issue["id"], "body": "Needs SAML groups before renewal.", "attachmentUrl": "https://crm.example/attio/rec_01", "priority": 1, "createAsUser": "Priya Shah"})).await;
    assert_eq!((n["customer"]["name"].as_str(), n["priority"].as_f64()), (Some("Northwind"), Some(1.0)));
    let existing = s.api_key().create_issue(json!({"teamId": s.team, "title": "Audit log export"})).await;
    need(&attio.api, json!({"customerExternalId": "rec_02", "issueId": existing["identifier"], "body": "Compliance asked for it."})).await;
    let row = s.store.with_conn(|c| c.query_row("SELECT requester_name FROM customer_requests WHERE id = ?1", [n["id"].as_str().unwrap()], |r| r.get::<_, String>(0)).unwrap());
    assert_eq!(row, "Priya Shah", "createAsUser names the contact");

    // Attio shows the record's issues and their status (read back by external ID).
    let back = attio.api.ok("query($f: CustomerFilter) { customers(filter: $f) { nodes { name needs { issue { identifier title state { type } } } } } }", json!({"f": {"externalIds": {"some": {"eq": "rec_01"}}}})).await;
    let shown = &back["customers"]["nodes"][0];
    assert_eq!(shown["needs"][0]["issue"]["title"], "SAML group sync");
    set_state(&s.api_key(), issue["id"].as_str().unwrap(), &s.state("completed")).await;
    attio.event(|e| moved(e, issue["id"].as_str().unwrap(), "completed")).await;
    let back = attio.api.ok("query($id: String!) { issue(id: $id) { state { type } needs { nodes { customer { externalIds } } } } }", json!({"id": issue["id"]})).await;
    assert_eq!(back["issue"]["needs"]["nodes"][0]["customer"]["externalIds"], json!(["rec_01"]), "the completion maps back to the Attio record");
}

/// DIR-224 Productlane: a request portal (requests from customers onto issues), a public roadmap
/// read from projects and their issues, and release notes, all from tracker data.
#[tokio::test]
async fn dir_224_productlane_portal_roadmap_release_notes() {
    let s = world().await;
    let pl = install(&s, "Productlane", "read,write,customer:write").await;
    let ada = s.api_key();
    // The team's roadmap: two projects with work in them, and a shipped release with notes.
    let sso = project(&ada, json!({"name": "Enterprise SSO", "teamIds": [s.team], "targetDate": "2027-03-01", "description": "SAML and SCIM."})).await;
    let mobile = project(&ada, json!({"name": "Offline mobile", "teamIds": [s.team]})).await;
    let saml = ada.create_issue(json!({"teamId": s.team, "title": "SAML login", "projectId": sso["id"]})).await;
    let scim = ada.create_issue(json!({"teamId": s.team, "title": "SCIM provisioning", "projectId": sso["id"]})).await;
    ada.create_issue(json!({"teamId": s.team, "title": "Offline cache", "projectId": mobile["id"]})).await;
    set_state(&ada, saml["id"].as_str().unwrap(), &s.state("completed")).await;
    let pipeline = uuid::Uuid::new_v4().to_string();
    let release = uuid::Uuid::new_v4().to_string();
    s.native(&[m("release_pipelines", &pipeline, "create", json!({"name": "Web", "type": "continuous"}))]);
    s.native(&[m("releases", &release, "create", json!({"pipeline_id": pipeline, "name": "2026.12", "version": "2026.12.0"}))]);
    s.native(&[m("issue_releases", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": saml["id"], "release_id": release}))]);
    s.native(&[m("release_notes", &uuid::Uuid::new_v4().to_string(), "create", json!({"pipeline_id": pipeline, "title": "December update", "content": "SAML login is here.", "release_ids": [release]}))]);

    // Portal: a customer submits a request; Productlane matches the company and links the request.
    upsert(&pl.api, json!({"name": "Northwind", "domains": ["northwind.io"]})).await;
    let n = need(&pl.api, json!({"customerId": upsert(&pl.api, json!({"domains": ["northwind.io"]})).await["id"], "issueId": scim["id"], "body": "We provision 900 seats through Okta.", "attachmentUrl": "https://portal.example/productlane/r/77", "createAsUser": "Ola from Northwind", "displayIconUrl": "https://portal.example/avatar/ola.png"})).await;
    assert_eq!(n["issue"]["title"], "SCIM provisioning");

    // Public roadmap: projects with status, target date, progress, and who asked.
    let road = pl.api.ok("{ projects { nodes { name targetDate progress status { type } issues { nodes { title state { type } } } needs { nodes { customer { name } } } } } }", json!({})).await;
    let nodes = road["projects"]["nodes"].as_array().unwrap();
    let sso_row = nodes.iter().find(|p| p["name"] == "Enterprise SSO").unwrap();
    assert_eq!(sso_row["targetDate"], "2027-03-01");
    assert_eq!(sso_row["issues"]["nodes"].as_array().unwrap().len(), 2);
    assert!(sso_row["progress"].as_f64().unwrap() > 0.0, "one of two issues is done");
    assert_eq!(sso_row["needs"]["nodes"][0]["customer"]["name"], "Northwind", "a project's needs include its issues'");
    assert_eq!(nodes.iter().find(|p| p["name"] == "Offline mobile").unwrap()["needs"]["nodes"], json!([]));

    // Release notes, with the issues each release shipped.
    let notes = pl.api.ok("{ releaseNotes { nodes { title releases { name version issues { nodes { title } } } } } }", json!({})).await;
    assert_eq!(notes["releaseNotes"]["nodes"][0]["title"], "December update");
    assert_eq!(notes["releaseNotes"]["nodes"][0]["releases"][0]["issues"]["nodes"][0]["title"], "SAML login");

    // When SCIM ships, Productlane tells the requesters' companies.
    set_state(&ada, scim["id"].as_str().unwrap(), &s.state("completed")).await;
    let e = pl.event(|e| moved(e, scim["id"].as_str().unwrap(), "completed")).await;
    let tell = customer_names(&needs_on(&pl.api, e["data"]["id"].as_str().unwrap()).await);
    assert_eq!(tell, vec!["Northwind"]);
}

/// DIR-234 Olvy: a piece of user feedback becomes an issue with its full context: the quote, who
/// said it, where, the account, a link back, and the customer request.
#[tokio::test]
async fn dir_234_olvy_feedback_with_context() {
    let s = world().await;
    let olvy = s.public_oauth_app("Olvy").await.authorize_pkce("read,write").await;
    let feedback = json!({"id": "olvy-fb-9001", "text": "The weekly digest arrives at 3am our time.", "user": "lena@globex.io", "source": "Intercom", "sentiment": "negative", "url": "https://feedback.example/olvy/fb/9001"});
    let customer = upsert(&olvy, json!({"name": "Globex", "domains": ["globex.io"]})).await;
    let description = format!(
        "> {}\n\n- From: {}\n- Account: {}\n- Source: {}\n- Sentiment: {}\n- Olvy: {}",
        feedback["text"].as_str().unwrap(),
        feedback["user"].as_str().unwrap(),
        customer["name"].as_str().unwrap(),
        feedback["source"].as_str().unwrap(),
        feedback["sentiment"].as_str().unwrap(),
        feedback["url"].as_str().unwrap()
    );
    let issue = olvy.create_issue(json!({"teamId": s.team, "title": "Digest is sent at the wrong local time", "description": description, "labelIds": [label_id(&s, "Feedback")]})).await;
    link(&olvy, issue["id"].as_str().unwrap(), feedback["url"].as_str().unwrap(), "Olvy feedback", "Intercom · negative").await;
    need(&olvy, json!({"customerId": customer["id"], "issueId": issue["id"], "body": feedback["text"], "attachmentUrl": feedback["url"]})).await;

    let full = olvy
        .ok("query($id: String!) { issue(id: $id) { description labels { nodes { name } } attachments { nodes { url subtitle } } needs { nodes { content url customer { name domains } } } } }", json!({"id": issue["id"]}))
        .await;
    let i = &full["issue"];
    assert!(i["description"].as_str().unwrap().contains("Source: Intercom"));
    assert_eq!(i["labels"]["nodes"], json!([{"name": "Feedback"}]));
    assert_eq!(i["attachments"]["nodes"][0]["subtitle"], "Intercom · negative");
    assert_eq!(i["needs"]["nodes"][0]["content"], "The weekly digest arrives at 3am our time.");
    assert_eq!(i["needs"]["nodes"][0]["customer"]["domains"], json!(["globex.io"]));
    // The same feedback again (Olvy retries): found by its link, not filed twice.
    let again = olvy.ok("query($url: String!) { attachmentsForURL(url: $url) { nodes { issue { identifier } } } }", json!({"url": feedback["url"]})).await;
    assert_eq!(again["attachmentsForURL"]["nodes"][0]["issue"]["identifier"], issue["identifier"]);
    assert_eq!(s.issue_count(), 1);
}

/// DIR-235 Cycle: feedback linked to an existing issue from several customers; when the issue
/// is done, Cycle reads who asked and closes the loop with each of them.
#[tokio::test]
async fn dir_235_cycle_closes_the_loop() {
    let s = world().await;
    let cycle = install(&s, "Cycle", "read,write,customer:write").await;
    let ada = s.api_key();
    let target = ada.create_issue(json!({"teamId": s.team, "title": "Slack notifications for mentions"})).await;
    let tid = target["id"].as_str().unwrap().to_string();
    // Cycle's inbox: three pieces of feedback; it finds the matching issue by search.
    let inbox = [("Northwind", "northwind.io", "Ping me in Slack when someone mentions me"), ("Initech", "initech.com", "Slack notifications would save us email"), ("Umbrella", "umbrella.co", "Dark mode please")];
    let mut contacts: HashMap<String, String> = HashMap::new(); // need id -> who to tell
    for (company, domain, text) in inbox {
        let c = upsert(&cycle.api, json!({"name": company, "domains": [domain]})).await;
        let term = if text.to_lowercase().contains("slack") { "Slack notifications" } else { "dark mode" };
        let hits = cycle.api.ok("query($t: String!) { searchIssues(term: $t) { nodes { id title } } }", json!({"t": term})).await;
        let hit = hits["searchIssues"]["nodes"].as_array().unwrap().first().and_then(|i| i["id"].as_str().map(str::to_string));
        let Some(issue) = hit else { continue };
        let n = need(&cycle.api, json!({"customerId": c["id"], "issueId": issue, "body": text})).await;
        contacts.insert(n["id"].as_str().unwrap().to_string(), format!("success@{domain}"));
    }
    assert_eq!(contacts.len(), 2, "the dark-mode note matched nothing");
    set_state(&ada, &tid, &s.state("completed")).await;
    let e = cycle.event(|e| moved(e, &tid, "completed")).await;
    let asked = needs_on(&cycle.api, e["data"]["id"].as_str().unwrap()).await;
    let mut told: Vec<String> = asked.iter().map(|n| contacts[n["id"].as_str().unwrap()].clone()).collect();
    told.sort();
    assert_eq!(told, vec!["success@initech.com", "success@northwind.io"]);
    // Cycle leaves a note on the issue that the loop is closed.
    let note = comment(&cycle.api, &tid, &format!("Shipped: told {} customers who asked for this.", told.len())).await;
    assert_eq!(note["user"]["id"], cycle.me);
    assert!(s.comments(&tid).iter().any(|c| c.contains("told 2 customers")));
}

/// DIR-260 Leanbe: product ideas feed delivery: an accepted idea becomes an issue in the
/// delivery project, votes are recorded as requests, and delivery progress moves the idea.
#[tokio::test]
async fn dir_260_leanbe_ideas_into_delivery() {
    let s = world().await;
    let leanbe = install(&s, "Leanbe", "read,write,customer:write").await;
    let delivery = project(&leanbe.api, json!({"name": "Q1 delivery", "teamIds": [s.team]})).await;
    let mut ideas: HashMap<String, &str> = HashMap::new();
    let idea = leanbe.api.create_issue(json!({"teamId": s.team, "title": "Recurring invoices", "projectId": delivery["id"], "description": "Idea #312 in Leanbe, 14 votes."})).await;
    let iid = idea["id"].as_str().unwrap().to_string();
    ideas.insert(iid.clone(), "accepted");
    for (company, domain) in [("Northwind", "northwind.io"), ("Initech", "initech.com")] {
        let c = upsert(&leanbe.api, json!({"name": company, "domains": [domain]})).await;
        need(&leanbe.api, json!({"customerId": c["id"], "issueId": iid, "body": "Voted for recurring invoices in Leanbe."})).await;
    }
    let p = leanbe.api.ok("query($id: String!) { project(id: $id) { issues { nodes { title } } needs { nodes { id } } } }", json!({"id": delivery["id"]})).await;
    assert_eq!(p["project"]["issues"]["nodes"], json!([{"title": "Recurring invoices"}]));
    assert_eq!(p["project"]["needs"]["nodes"].as_array().unwrap().len(), 2);
    let ada = s.api_key();
    for (ty, stage) in [("started", "in development"), ("completed", "released")] {
        set_state(&ada, &iid, &s.state(ty)).await;
        let e = leanbe.event(|e| moved(e, &iid, ty)).await;
        ideas.insert(e["data"]["id"].as_str().unwrap().to_string(), stage);
    }
    assert_eq!(ideas[&iid], "released");
}

/// DIR-266 Feedvote: a client portal (each client sees their own requests and their status) and
/// a public roadmap read from the tracker (issues labelled for it, by state).
#[tokio::test]
async fn dir_266_feedvote_portal_and_roadmap() {
    let s = world().await;
    let fv = s.public_oauth_app("Feedvote").await.authorize_confidential("read,write").await;
    let ada = s.api_key();
    let roadmap = label(&ada, &s.team, "Roadmap").await;
    let mut ids = vec![];
    for (title, ty) in [("Calendar sync", "unstarted"), ("Team spaces", "started"), ("Public API", "completed"), ("Internal refactor", "started")] {
        let labels = if title == "Internal refactor" { json!([]) } else { json!([roadmap]) };
        let i = ada.create_issue(json!({"teamId": s.team, "title": title, "labelIds": labels})).await;
        set_state(&ada, i["id"].as_str().unwrap(), &s.state(ty)).await;
        ids.push(i);
    }
    // Public roadmap: three columns, only what is labelled for it.
    let mut columns: HashMap<&str, Vec<String>> = HashMap::new();
    for (col, types) in [("Planned", json!(["backlog", "unstarted"])), ("In progress", json!(["started"])), ("Shipped", json!(["completed"]))] {
        let d = fv.ok("query($f: IssueFilter) { issues(filter: $f) { nodes { title } } }", json!({"f": {"labels": {"some": {"name": {"eq": "Roadmap"}}}, "state": {"type": {"in": types}}}})).await;
        columns.insert(col, d["issues"]["nodes"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap().to_string()).collect());
    }
    assert_eq!(columns["Planned"], vec!["Calendar sync"]);
    assert_eq!(columns["In progress"], vec!["Team spaces"], "the unlabelled refactor stays private");
    assert_eq!(columns["Shipped"], vec!["Public API"]);

    // Client portal: a client files a request; it lands on the issue and shows in their portal.
    let client = upsert(&fv, json!({"name": "Northwind", "domains": ["northwind.io"], "externalId": "fv-client-7"})).await;
    let new = fv.create_issue(json!({"teamId": s.team, "title": "Bulk edit tags", "description": "Requested in the Feedvote client portal."})).await;
    need(&fv, json!({"customerExternalId": "fv-client-7", "issueId": new["id"], "body": "Bulk edit would save us hours."})).await;
    need(&fv, json!({"customerExternalId": "fv-client-7", "issueId": ids[1]["id"], "body": "Upvoted Team spaces."})).await;
    let portal = fv.ok("query($id: String!) { customer(id: $id) { name needs { issue { title state { type } } } } }", json!({"id": client["id"]})).await;
    let mut mine: Vec<(String, String)> =
        portal["customer"]["needs"].as_array().unwrap().iter().map(|n| (n["issue"]["title"].as_str().unwrap().to_string(), n["issue"]["state"]["type"].as_str().unwrap().to_string())).collect();
    mine.sort();
    assert_eq!(mine, vec![("Bulk edit tags".to_string(), "unstarted".to_string()), ("Team spaces".to_string(), "started".to_string())]);
}

/// DIR-268 Ducalis: imports the backlog (paged), writes prioritization results back, captures
/// requests onto issues, and builds a changelog from what was completed recently.
#[tokio::test]
async fn dir_268_ducalis_prioritize_capture_changelog() {
    let s = world().await;
    let ducalis = s.public_oauth_app("Ducalis").await.authorize_pkce("read,write").await;
    let ada = s.api_key();
    for t in ["Faster search", "Saved filters", "Audit log", "Webhooks retry", "Bulk archive"] {
        ada.create_issue(json!({"teamId": s.team, "title": t})).await;
    }
    // Import, two at a time.
    let mut backlog = vec![];
    let mut after: Option<String> = None;
    loop {
        let d = ducalis.ok("query($a: String) { issues(first: 2, after: $a, filter: { state: { type: { nin: [\"completed\", \"canceled\"] } } }) { nodes { id title } pageInfo { hasNextPage endCursor } } }", json!({"a": after})).await;
        backlog.extend(d["issues"]["nodes"].as_array().unwrap().iter().cloned());
        if d["issues"]["pageInfo"]["hasNextPage"] != true {
            break;
        }
        after = d["issues"]["pageInfo"]["endCursor"].as_str().map(str::to_string);
    }
    assert_eq!(backlog.len(), 5);
    // The team scores them (impact x confidence / effort); the result goes back as priority.
    let scores = HashMap::from([("Faster search", 18.0), ("Saved filters", 9.5), ("Audit log", 4.0), ("Webhooks retry", 12.0), ("Bulk archive", 1.0)]);
    for i in &backlog {
        let score = scores[i["title"].as_str().unwrap()];
        let priority = if score >= 15.0 { 1 } else if score >= 10.0 { 2 } else if score >= 5.0 { 3 } else { 4 };
        update_issue(&ducalis, i["id"].as_str().unwrap(), json!({"priority": priority})).await;
        comment(&ducalis, i["id"].as_str().unwrap(), &format!("Ducalis score: {score}")).await;
    }
    let urgent = ducalis.issues(json!({"priority": {"eq": 1}})).await;
    assert_eq!(urgent.iter().map(|i| i["title"].as_str().unwrap()).collect::<Vec<_>>(), vec!["Faster search"]);
    // A request captured from the voting board.
    let c = upsert(&ducalis, json!({"name": "Initech", "domains": ["initech.com"]})).await;
    let audit = backlog.iter().find(|i| i["title"] == "Audit log").unwrap();
    need(&ducalis, json!({"customerId": c["id"], "issueId": audit["id"], "body": "Captured on the Ducalis voting board."})).await;
    // Two ship; the changelog lists what was completed in the last week, newest first.
    for t in ["Faster search", "Webhooks retry"] {
        let i = backlog.iter().find(|i| i["title"] == t).unwrap();
        set_state(&ada, i["id"].as_str().unwrap(), &s.state("completed")).await;
    }
    let log = ducalis.ok("{ issues(filter: { completedAt: { gte: \"-P7D\" } }) { nodes { title completedAt } } }", json!({})).await;
    let mut titles: Vec<&str> = log["issues"]["nodes"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap()).collect();
    titles.sort();
    assert_eq!(titles, vec!["Faster search", "Webhooks retry"]);
}

/// Sign a Featurebase delivery: hex HMAC-SHA256 of `timestamp.body`.
fn featurebase_headers(secret: &str, ts: i64, body: &[u8]) -> Vec<(&'static str, String)> {
    let mut signed = format!("{ts}.").into_bytes();
    signed.extend_from_slice(body);
    vec![("x-webhook-signature", hmac(secret, &signed).0), ("x-webhook-timestamp", ts.to_string())]
}

/// DIR-276 Featurebase: public feature-request boards feed issues. As an installed app it files a
/// post as an issue (shown as the post's author), syncs status both ways, and tells voters when it
/// ships; its own webhooks into an inbound address file posts and record votes as requests.
#[tokio::test]
async fn dir_276_featurebase_boards_feed_issues() {
    let s = world().await;
    let fb = install(&s, "Featurebase", "read,write,customer:write").await;
    upsert(&fb.api, json!({"name": "Northwind", "domains": ["northwind.io"]})).await;
    // Client side: "Create issue" on a post.
    let post_url = "https://feedback.example/featurebase/p/bulk-tags";
    let issue = fb.api.create_issue(json!({"teamId": s.team, "title": "Bulk edit tags", "description": "From the Featurebase board, 31 upvotes.", "createAsUser": "Ola (Northwind)"})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    link(&fb.api, &iid, post_url, "Featurebase: Bulk edit tags", "31 upvotes").await;
    need(&fb.api, json!({"customerId": upsert(&fb.api, json!({"domains": ["northwind.io"]})).await["id"], "issueId": iid, "body": "31 upvotes on the board.", "attachmentUrl": post_url})).await;
    // Featurebase → tracker: the post is marked In progress on the board.
    let moved_by_fb = set_state(&fb.api, &iid, &s.state("started")).await;
    assert_eq!(moved_by_fb["state"]["type"], "started");
    // Tracker → Featurebase: done in the tracker; voters are told.
    set_state(&s.api_key(), &iid, &s.state("completed")).await;
    let e = fb.event(|e| moved(e, &iid, "completed")).await;
    assert_ne!(e["actor"]["id"], fb.me.as_str(), "a change Featurebase did not make itself");
    assert_eq!(customer_names(&needs_on(&fb.api, &iid).await), vec!["Northwind"]);

    // Board webhooks (Featurebase → inbound address), signed.
    let addr = s.inbound(json!({"label": "Featurebase board", "signing_secret": "fb-secret-1"})).await;
    let created = json!({"topic": "post.created", "id": "evt_1", "data": {"item": {"id": "fb-post-9", "title": "Export to Notion", "content": "We keep our docs in Notion.", "upvotes": 1, "postUrl": "https://feedback.example/featurebase/p/export-notion", "postStatus": {"name": "In Review"}, "postCategory": {"category": "Integrations"}, "user": {"name": "Ola", "email": "ola@northwind.io"}}}});
    let body = created.to_string().into_bytes();
    let r = addr.adapter("featurebase", "application/json", body.clone(), &featurebase_headers("fb-secret-1", now_secs(), &body)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["demand"], 1, "the author's company asked first");
    let posted = s.issue(r.body["id"].as_str().unwrap());
    assert_eq!(posted["title"], "Export to Notion");
    assert!(posted["description"].as_str().unwrap().contains("Board: Integrations"));
    assert_eq!(s.attachments(posted["id"].as_str().unwrap())[0]["url"], "https://feedback.example/featurebase/p/export-notion");
    // A bad signature, a stale timestamp, a redelivery.
    let bad = addr.adapter("featurebase", "application/json", body.clone(), &featurebase_headers("wrong", now_secs(), &body)).await;
    assert_eq!(bad.status, 401);
    let stale = addr.adapter("featurebase", "application/json", body.clone(), &featurebase_headers("fb-secret-1", now_secs() - 3600, &body)).await;
    assert_eq!(stale.status, 401);
    let again = addr.adapter("featurebase", "application/json", body.clone(), &featurebase_headers("fb-secret-1", now_secs(), &body)).await;
    assert_eq!((again.status, again.body["duplicate"].clone()), (200, json!(true)));
    // Votes: a known company becomes a request; a free-mail voter a comment; each vote counts once.
    for (vote, email, want_request) in [("v1", "kim@northwind.io", true), ("v2", "someone@gmail.com", false), ("v1", "kim@northwind.io", true)] {
        let ev = json!({"topic": "post.voted", "id": format!("evt_{vote}"), "data": {"item": {"vote": {"id": vote}, "post": {"id": "fb-post-9", "title": "Export to Notion", "upvotes": 3}, "user": {"name": "Voter", "email": email}}}});
        let b = ev.to_string().into_bytes();
        let r = addr.adapter("featurebase", "application/json", b.clone(), &featurebase_headers("fb-secret-1", now_secs(), &b)).await;
        assert_eq!(r.status, 200, "{}", r.body);
        if r.body["duplicate"] != true {
            assert_eq!(r.body["request"].is_string(), want_request, "{}", r.body);
        }
    }
    assert_eq!(s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM customer_requests WHERE issue_id = ?1", [posted["id"].as_str().unwrap()], |r| r.get::<_, i64>(0)).unwrap()), 2);
    // A status change on the board and a portal comment are noted on the issue, once each.
    for ev in [
        json!({"topic": "post.updated", "data": {"item": {"id": "fb-post-9", "title": "Export to Notion", "postStatus": {"name": "Planned"}}}}),
        json!({"topic": "post.updated", "data": {"item": {"id": "fb-post-9", "title": "Export to Notion", "postStatus": {"name": "Planned"}}}}),
        json!({"topic": "comment.created", "data": {"item": {"id": "c-1", "content": "Notion databases too, please.", "postId": "fb-post-9", "author": {"name": "Kim"}}}}),
        json!({"topic": "changelog.published", "data": {"item": {"id": "cl-1"}}}),
    ] {
        let b = ev.to_string().into_bytes();
        let r = addr.adapter("featurebase", "application/json", b.clone(), &featurebase_headers("fb-secret-1", now_secs(), &b)).await;
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let notes = s.comments(posted["id"].as_str().unwrap());
    assert_eq!(notes.iter().filter(|c| c.contains("Status on Featurebase is now \u{201c}Planned\u{201d}")).count(), 1);
    assert!(notes.iter().any(|c| c.contains("Kim commented on Featurebase") && c.contains("Notion databases too")));
    assert!(notes.iter().any(|c| c.contains("Voter voted for this on Featurebase (3 votes now)")));
}

/// DIR-284 HubSpot Sync by IssueLinker: a HubSpot ticket and an issue stay in step both ways:
/// creation with a link, comments each way (never echoed back), and status each way.
#[tokio::test]
async fn dir_284_hubspot_two_way_ticket_sync() {
    let s = world().await;
    let hs = install(&s, "HubSpot Sync by IssueLinker", "read,write,customer:write").await;
    // HubSpot's side, as the connector keeps it.
    let mut ticket = json!({"id": "4821", "subject": "Invoice PDF is blank", "status": "New", "company": {"name": "Initech", "domain": "initech.com", "hs_id": "hs-co-77"}, "comments": []});
    let to_ticket_status = |ty: &str| match ty {
        "started" => "In progress",
        "completed" | "canceled" => "Closed",
        _ => "Waiting on us",
    };

    // 1. Ticket → issue, linked, with the company as customer and the ticket as its request.
    let issue = hs.api.create_issue(json!({"teamId": s.team, "title": ticket["subject"], "description": "Customer reports the invoice PDF renders blank in Safari."})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    let url = "https://crm.example/hubspot/tickets/4821";
    link(&hs.api, &iid, url, "HubSpot ticket #4821", "New").await;
    let company = upsert(&hs.api, json!({"externalId": "hs-co-77", "name": "Initech", "domains": ["initech.com"]})).await;
    need(&hs.api, json!({"customerId": company["id"], "issueId": iid, "attachmentUrl": url, "body": "Ticket #4821"})).await;

    // 2. A comment in the tracker reaches the ticket; the connector's own comments are skipped.
    let ada = s.api_key();
    comment(&ada, &iid, "Reproduced in Safari 18; fix is in review.").await;
    let mine = comment(&hs.api, &iid, "From HubSpot (Dana): customer says it also fails in Preview.").await;
    hs.event(|e| e["type"] == "Comment" && e["data"]["id"] == mine["id"]).await;
    for e in &hs.all().await {
        if e["type"] == "Comment" && e["action"] == "create" && e["data"]["issueId"] == iid.as_str() && e["actor"]["id"] != hs.me.as_str() {
            let body = e["data"]["body"].as_str().unwrap().to_string();
            if !ticket["comments"].as_array().unwrap().iter().any(|c| c == &json!(body)) {
                ticket["comments"].as_array_mut().unwrap().push(json!(body));
            }
        }
    }
    assert_eq!(ticket["comments"], json!(["Reproduced in Safari 18; fix is in review."]), "no echo of the connector's own comment");

    // 3. Status: tracker → ticket.
    set_state(&ada, &iid, &s.state("started")).await;
    let e = hs.event(|e| moved(e, &iid, "started")).await;
    ticket["status"] = json!(to_ticket_status(e["data"]["state"]["type"].as_str().unwrap()));
    link(&hs.api, &iid, url, "HubSpot ticket #4821", ticket["status"].as_str().unwrap()).await;
    assert_eq!(ticket["status"], "In progress");
    // 4. Status: ticket → tracker (the agent closes the ticket in HubSpot).
    ticket["status"] = json!("Closed");
    let done = set_state(&hs.api, &iid, &s.state("completed")).await;
    assert_eq!(done["state"]["type"], "completed");
    let echo = hs.event(|e| moved(e, &iid, "completed")).await;
    assert_eq!(echo["actor"]["id"], hs.me.as_str(), "the connector recognizes its own change and does not write the ticket again");
    // An app acting as itself is an OAuth client actor, not a user (Linear's
    // `OauthClientActorWebhookPayload`: id, name, type); a person's change stays a `user`.
    assert_eq!((echo["actor"]["type"].as_str(), echo["actor"]["name"].as_str()), (Some("oauthClient"), Some("HubSpot Sync by IssueLinker")), "{}", echo["actor"]);
    assert!(echo["actor"].get("email").is_none(), "{}", echo["actor"]);
    let subtitle: Vec<String> = s.attachments(&iid).into_iter().map(|a| a["subtitle"].as_str().unwrap_or_default().to_string()).collect();
    assert_eq!(subtitle, vec!["In progress"]);
    // The issue shows the ticket and the company that raised it.
    let shown = hs.api.ok("query($id: String!) { issue(id: $id) { state { type } attachments { nodes { title } } needs { nodes { customer { name externalIds } } } } }", json!({"id": iid})).await;
    assert_eq!(shown["issue"]["needs"]["nodes"][0]["customer"], json!({"name": "Initech", "externalIds": ["hs-co-77"]}));
    assert_eq!(shown["issue"]["attachments"]["nodes"][0]["title"], "HubSpot ticket #4821");
}

/// DIR-285 ProdPad: an initiative becomes a project, its ideas issues and their user stories
/// sub-issues; workflow changes on ideas sync back, initiatives do not.
#[tokio::test]
async fn dir_285_prodpad_ideas_and_initiatives() {
    let s = world().await;
    let pp = install(&s, "ProdPad", "read,write").await;
    let initiative = project(&pp.api, json!({"name": "Self-serve onboarding", "teamIds": [s.team], "description": "ProdPad initiative: reduce time to first value.", "targetDate": "2027-02-15"})).await;
    let idea = pp.api.create_issue(json!({"teamId": s.team, "title": "Guided setup checklist", "projectId": initiative["id"], "description": "ProdPad idea I-118."})).await;
    let iid = idea["id"].as_str().unwrap().to_string();
    let mut stories = vec![];
    for t in ["As an admin I can invite my team from the checklist", "As a member I see my first issue pre-filled"] {
        stories.push(pp.api.create_issue(json!({"teamId": s.team, "title": t, "parentId": iid, "projectId": initiative["id"]})).await);
    }
    let tree = pp.api.ok("query($id: String!) { issue(id: $id) { project { name targetDate } children { nodes { title parent { id } } } } }", json!({"id": iid})).await;
    assert_eq!(tree["issue"]["project"]["name"], "Self-serve onboarding");
    assert_eq!(tree["issue"]["children"]["nodes"].as_array().unwrap().len(), 2);
    // Workflow sync back: the idea's stage follows its issue.
    let mut stage = "Queued for development";
    let ada = s.api_key();
    set_state(&ada, &iid, &s.state("started")).await;
    let e = pp.event(|e| moved(e, &iid, "started")).await;
    if e["data"]["state"]["type"] == "started" {
        stage = "In development";
    }
    assert_eq!(stage, "In development");
    // A story moving is a sub-issue update; ProdPad sees its parent and updates the story only.
    let sid = stories[0]["id"].as_str().unwrap().to_string();
    set_state(&ada, &sid, &s.state("completed")).await;
    let e = pp.event(|e| moved(e, &sid, "completed")).await;
    assert_eq!(e["data"]["parentId"], iid.as_str());
    // A project (initiative) change is delivered, and ProdPad ignores it for workflow.
    ada.ok("mutation($id: String!, $i: ProjectUpdateInput!) { projectUpdate(id: $id, input: $i) { success } }", json!({"id": initiative["id"], "i": {"description": "Renamed in the tracker."}})).await;
    let pe = pp.event(|e| e["type"] == "Project" && e["action"] == "update").await;
    assert_eq!(pe["data"]["id"], initiative["id"]);
    assert_eq!(stage, "In development", "initiatives have no workflow status in ProdPad");
}

/// DIR-286 Lane: customer signals become issues ranked by priority; a repeated signal adds a
/// request to the same issue and can raise its priority.
#[tokio::test]
async fn dir_286_lane_signals_ranked() {
    let s = world().await;
    let lane = install(&s, "Lane", "read,write,customer:write").await;
    let signals = [
        ("sig-1", "Northwind", "northwind.io", 520000, "SSO login loop", 0.92),
        ("sig-2", "Initech", "initech.com", 36000, "CSV export misses columns", 0.40),
        ("sig-3", "Umbrella", "umbrella.co", 92000, "Mobile push delayed", 0.65),
        ("sig-4", "Initech", "initech.com", 36000, "SSO login loop", 0.88),
    ];
    let rank = |score: f64| if score >= 0.85 { 1 } else if score >= 0.6 { 2 } else if score >= 0.3 { 3 } else { 4 };
    let mut topic_issue: HashMap<&str, String> = HashMap::new();
    for (sig, company, domain, arr, topic, score) in signals {
        let c = upsert(&lane.api, json!({"name": company, "domains": [domain], "revenue": arr})).await;
        let issue = match topic_issue.get(topic) {
            Some(id) => {
                let cur = s.issue(id)["priority"].as_i64().unwrap();
                if rank(score) < cur {
                    update_issue(&lane.api, id, json!({"priority": rank(score)})).await;
                }
                id.clone()
            }
            None => {
                let i = lane.api.create_issue(json!({"teamId": s.team, "title": topic, "priority": rank(score), "description": format!("Lane signal score {score}.")})).await;
                let id = i["id"].as_str().unwrap().to_string();
                topic_issue.insert(topic, id.clone());
                id
            }
        };
        need(&lane.api, json!({"customerId": c["id"], "issueId": issue, "body": format!("Signal {sig} (score {score})"), "priority": if score >= 0.85 { 1 } else { 0 }})).await;
    }
    assert_eq!(s.issue_count(), 3, "the repeated SSO signal joined its issue");
    let ranked = lane.api.ok("{ issues { nodes { title priority needs { nodes { customer { name } } } } } }", json!({})).await;
    let mut rows: Vec<(i64, String, usize)> = ranked["issues"]["nodes"].as_array().unwrap().iter().map(|i| (i["priority"].as_i64().unwrap(), i["title"].as_str().unwrap().to_string(), i["needs"]["nodes"].as_array().unwrap().len())).collect();
    rows.sort();
    assert_eq!(rows, vec![(1, "SSO login loop".into(), 2), (2, "Mobile push delayed".into(), 1), (3, "CSV export misses columns".into(), 1)]);
}

/// DIR-289 Feedovate: customer feedback becomes issues (a personal API key; the feedback text,
/// its link and the customer request).
#[tokio::test]
async fn dir_289_feedovate_feedback_to_issues() {
    let s = world().await;
    let (_, key) = member(&s, "Fay Feedback", "fay@example.com");
    let fo = ApiKeyClient { http: s.http.clone(), url: format!("{}/graphql", s.base), auth: key };
    let c = upsert(&fo, json!({"name": "Umbrella", "domains": ["umbrella.co"]})).await;
    let mut filed = vec![];
    for (fid, text) in [("fo-1", "Search should find archived issues"), ("fo-2", "Let me snooze notifications until Monday")] {
        let url = format!("https://feedback.example/feedovate/{fid}");
        let (issue, created) = fo.upsert_by_marker(&url, json!({"teamId": s.team, "title": text, "description": format!("Feedback from Umbrella via Feedovate: {url}"), "labelIds": [label_id(&s, "Feedback")]})).await;
        assert!(created);
        need(&fo, json!({"customerId": c["id"], "issueId": issue["id"], "body": text, "attachmentUrl": url})).await;
        filed.push(issue);
    }
    // A sync rerun files nothing new.
    let (_, created) = fo.upsert_by_marker("https://feedback.example/feedovate/fo-1", json!({"teamId": s.team, "title": "dup"})).await;
    assert!(!created);
    let fb = fo.issues(json!({"labels": {"some": {"name": {"eq": "Feedback"}}}})).await;
    assert_eq!(fb.len(), 2);
    let n = needs_on(&fo, filed[1]["id"].as_str().unwrap()).await;
    assert_eq!((n[0]["url"].as_str(), n[0]["creator"]["name"].as_str()), (Some("https://feedback.example/feedovate/fo-2"), Some("Fay Feedback")));
}

/// DIR-295 Lightfield: the CRM files issues from customer conversations: the account becomes a
/// customer (owner matched by email), the conversation an issue with the excerpt as request, and
/// a later conversation on the same topic joins that issue.
#[tokio::test]
async fn dir_295_lightfield_issues_from_conversations() {
    let s = world().await;
    let (sam, _) = member(&s, "Sam Owner", "sam.owner@example.com");
    let lf = install(&s, "Lightfield", "read,write,customer:write").await;
    let owner = lf.api.ok("query($f: UserFilter) { users(filter: $f) { nodes { id } } }", json!({"f": {"email": {"eq": "sam.owner@example.com"}}})).await;
    let owner_id = owner["users"]["nodes"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(owner_id, sam);
    let acct = upsert(&lf.api, json!({"externalId": "lf-acct-12", "name": "Northwind", "domains": ["northwind.io"], "ownerId": owner_id, "size": 900})).await;
    assert_eq!(acct["owner"]["name"], "Sam Owner");
    let calls = [
        ("call-1", "Renewal call", "They cannot rotate API keys without downtime.", "API key rotation without downtime"),
        ("call-2", "QBR", "Rotation of keys keeps breaking their CI.", "API key rotation without downtime"),
    ];
    for (cid, kind, excerpt, topic) in calls {
        let hits = lf.api.ok("query($t: String!) { searchIssues(term: $t) { nodes { id title } } }", json!({"t": topic})).await;
        let issue = match hits["searchIssues"]["nodes"].as_array().unwrap().iter().find(|i| i["title"] == topic) {
            Some(i) => i["id"].as_str().unwrap().to_string(),
            None => lf.api.create_issue(json!({"teamId": s.team, "title": topic, "description": format!("From a Lightfield {kind} with Northwind.")})).await["id"].as_str().unwrap().to_string(),
        };
        need(&lf.api, json!({"customerExternalId": "lf-acct-12", "issueId": issue, "body": excerpt, "attachmentUrl": format!("https://crm.example/lightfield/conversations/{cid}"), "createAsUser": "Northwind (Lightfield)"})).await;
    }
    assert_eq!(s.issue_count(), 1);
    let c = lf.api.ok("query($id: String!) { customer(id: $id) { approximateNeedCount needs { body url } } }", json!({"id": acct["id"]})).await;
    assert_eq!(c["customer"]["approximateNeedCount"], 1.0);
    assert_eq!(c["customer"]["needs"].as_array().unwrap().len(), 2);
}

/// DIR-301 Alta: feedback and integration requests become issues; integration requests carry
/// their own label and are grouped per integration (a second ask joins the first issue).
#[tokio::test]
async fn dir_301_alta_feedback_and_integration_requests() {
    let s = world().await;
    let alta = s.public_oauth_app("Alta").await.authorize_pkce("read,write").await;
    let integration_label = label(&alta, &s.team, "Integration request").await;
    let feedback_label = label_id(&s, "Feedback");
    let asks = [
        ("Northwind", "northwind.io", "integration", "Salesforce", "Sync opportunities with Salesforce"),
        ("Initech", "initech.com", "integration", "Salesforce", "We need Salesforce too"),
        ("Initech", "initech.com", "feedback", "", "Onboarding emails are too long"),
        ("Umbrella", "umbrella.co", "integration", "HubSpot", "HubSpot deals sync"),
    ];
    for (company, domain, kind, app, text) in asks {
        let c = upsert(&alta, json!({"name": company, "domains": [domain]})).await;
        let issue = if kind == "integration" {
            let title = format!("Integration: {app}");
            match alta.issues(json!({"title": {"eq": title}, "labels": {"some": {"id": {"eq": integration_label}}}})).await.into_iter().next() {
                Some(i) => i["id"].as_str().unwrap().to_string(),
                None => alta.create_issue(json!({"teamId": s.team, "title": title, "labelIds": [integration_label]})).await["id"].as_str().unwrap().to_string(),
            }
        } else {
            alta.create_issue(json!({"teamId": s.team, "title": text, "labelIds": [feedback_label]})).await["id"].as_str().unwrap().to_string()
        };
        need(&alta, json!({"customerId": c["id"], "issueId": issue, "body": text})).await;
    }
    let ints = alta.issues(json!({"labels": {"some": {"name": {"eq": "Integration request"}}}})).await;
    let mut titles: Vec<&str> = ints.iter().map(|i| i["title"].as_str().unwrap()).collect();
    titles.sort();
    assert_eq!(titles, vec!["Integration: HubSpot", "Integration: Salesforce"]);
    let sf = ints.iter().find(|i| i["title"] == "Integration: Salesforce").unwrap();
    assert_eq!(customer_names(&needs_on(&alta, sf["id"].as_str().unwrap()).await), vec!["Initech", "Northwind"]);
    assert_eq!(alta.issues(json!({"labels": {"some": {"name": {"eq": "Feedback"}}}})).await.len(), 1);
}

/// DIR-309 Warpix: feature requests become issues that show demand: each request is a customer
/// request on the issue, and demand is read back per issue and per customer.
#[tokio::test]
async fn dir_309_warpix_requests_show_demand() {
    let s = world().await;
    let wp = install(&s, "Warpix", "read,customer:write,issues:create").await;
    let features = [("Gantt view", vec![("Northwind", "northwind.io"), ("Initech", "initech.com"), ("Umbrella", "umbrella.co")]), ("Two-factor login", vec![("Initech", "initech.com")])];
    let mut issues = vec![];
    for (title, askers) in features {
        let i = wp.api.create_issue(json!({"teamId": s.team, "title": title, "description": format!("Warpix feature request; {} customers asked.", askers.len())})).await;
        for (company, domain) in askers {
            let c = upsert(&wp.api, json!({"name": company, "domains": [domain]})).await;
            need(&wp.api, json!({"customerId": c["id"], "issueId": i["id"], "body": format!("{company} wants {title}"), "priority": if company == "Northwind" { 1 } else { 0 }})).await;
        }
        issues.push(i);
    }
    // `customer:write` without `write`: it cannot change issues.
    let denied = wp.api.gql("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": issues[0]["id"], "i": {"title": "x"}})).await;
    assert_eq!(denied["errors"][0]["extensions"]["type"], "forbidden");
    // Demand per issue (most asked first) and the important ones.
    let d = wp.api.ok("{ issues { nodes { title needs { nodes { priority customer { name } } } } } }", json!({})).await;
    let mut demand: Vec<(usize, String, usize)> = d["issues"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            let n = i["needs"]["nodes"].as_array().unwrap();
            (n.len(), i["title"].as_str().unwrap().to_string(), n.iter().filter(|x| x["priority"] == 1.0).count())
        })
        .collect();
    demand.sort_by(|a, b| b.cmp(a));
    assert_eq!(demand, vec![(3, "Gantt view".into(), 1), (1, "Two-factor login".into(), 0)]);
    let initech = wp.api.ok("query($f: CustomerFilter) { customers(filter: $f) { nodes { approximateNeedCount } } }", json!({"f": {"name": {"eq": "Initech"}}})).await;
    assert_eq!(initech["customers"]["nodes"][0]["approximateNeedCount"], 2.0);
}

/// Standard Webhooks headers, as Canny signs.
fn canny_headers(secret: &str, id: &str, ts: i64, body: &[u8]) -> Vec<(&'static str, String)> {
    use hmac::Mac;
    let key = base64::engine::general_purpose::STANDARD.decode(secret.trim_start_matches("whsec_")).unwrap();
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(&key).unwrap();
    mac.update(format!("{id}.{ts}.").as_bytes());
    mac.update(body);
    let sig = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    vec![("webhook-id", id.to_string()), ("webhook-timestamp", ts.to_string()), ("webhook-signature", format!("v1,bm90LXRoaXMtb25l v1,{sig}"))]
}

/// DIR-312 Canny: board posts synced to issues to update customers. As an installed app it links
/// a post to an issue and keeps statuses in step both ways (voters hear about it); Canny's own
/// webhooks (Standard Webhooks signatures) file posts, record votes as customer requests and
/// note status changes and comments.
#[tokio::test]
async fn dir_312_canny_posts_votes_and_status() {
    let s = world().await;
    let canny = install(&s, "Canny", "read,write,customer:write").await;
    let acme = upsert(&canny.api, json!({"name": "Acme", "domains": ["acme.com"]})).await;
    // Link an existing issue to a post ("Linked issues" on the idea).
    let ada = s.api_key();
    let existing = ada.create_issue(json!({"teamId": s.team, "title": "Keyboard shortcuts for triage"})).await;
    let eid = existing["id"].as_str().unwrap().to_string();
    let post_url = "https://feedback.example/canny/p/keyboard-triage";
    link(&canny.api, &eid, post_url, "Canny: Keyboard shortcuts for triage", "12 votes").await;
    need(&canny.api, json!({"customerId": acme["id"], "issueId": eid, "body": "12 votes on Canny", "attachmentUrl": post_url})).await;
    // Canny → tracker: the idea is marked "in progress" in Canny.
    set_state(&canny.api, &eid, &s.state("started")).await;
    // Tracker → Canny: done; Canny marks the post complete and emails the voters.
    set_state(&ada, &eid, &s.state("completed")).await;
    let e = canny.event(|e| moved(e, &eid, "completed")).await;
    let post_status = match e["data"]["state"]["type"].as_str().unwrap() {
        "completed" => "complete",
        "started" => "in progress",
        "canceled" => "closed",
        _ => "planned",
    };
    assert_eq!(post_status, "complete");
    let voters = customer_names(&needs_on(&canny.api, &eid).await);
    assert_eq!(voters, vec!["Acme"]);
    // Linking an idea to a project works the same way (Canny reads its status).
    let proj = project(&ada, json!({"name": "Triage speed", "teamIds": [s.team]})).await;
    let p = canny.api.ok("query($id: String!) { project(id: $id) { name status { type } url } }", json!({"id": proj["id"]})).await;
    assert_eq!(p["project"]["name"], "Triage speed");

    // Canny's webhooks into an inbound address.
    let secret = format!("whsec_{}", base64::engine::general_purpose::STANDARD.encode(b"canny-signing-key-0042"));
    let addr = s.inbound(json!({"label": "Canny", "signing_secret": secret})).await;
    let post = json!({"id": "p_553", "title": "Gantt chart view", "details": "Plan releases on a timeline.", "url": "https://feedback.example/canny/p/gantt", "score": 1, "status": "open", "board": {"name": "Feature Requests"}, "author": {"name": "Wile E.", "email": "wile@acme.com"}});
    let created = json!({"created": "2026-12-09T10:00:00.000Z", "object": post, "objectType": "post", "type": "post.created"});
    let body = created.to_string().into_bytes();
    let r = addr.adapter("canny", "application/json", body.clone(), &canny_headers(&secret, "msg_1", now_secs(), &body)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["demand"], 1);
    let gantt = r.body["id"].as_str().unwrap().to_string();
    assert!(s.issue(&gantt)["description"].as_str().unwrap().contains("Board: Feature Requests"));
    // Unsigned, wrongly signed, replayed from an hour ago: refused.
    assert_eq!(addr.adapter("canny", "application/json", body.clone(), &[]).await.status, 401);
    assert_eq!(addr.adapter("canny", "application/json", body.clone(), &canny_headers(&format!("whsec_{}", base64::engine::general_purpose::STANDARD.encode(b"other")), "msg_1", now_secs(), &body)).await.status, 401);
    assert_eq!(addr.adapter("canny", "application/json", body.clone(), &canny_headers(&secret, "msg_1", now_secs() - 3600, &body)).await.status, 401);
    // Votes.
    let vote = |id: &str, email: &str, score: i64| {
        let mut p = post.clone();
        p["score"] = json!(score);
        json!({"created": "2026-12-09T10:05:00.000Z", "object": {"id": id, "post": p, "voter": {"name": email.split('@').next().unwrap(), "email": email}}, "objectType": "vote", "type": "vote.created"})
    };
    let mut demand = 0;
    for (i, (id, email)) in [("vote_1", "road@acme.com"), ("vote_2", "pat@hotmail.com"), ("vote_1", "road@acme.com")].iter().enumerate() {
        let b = vote(id, email, i as i64 + 2).to_string().into_bytes();
        let r = addr.adapter("canny", "application/json", b.clone(), &canny_headers(&secret, &format!("msg_v{i}"), now_secs(), &b)).await;
        assert_eq!(r.status, 200, "{}", r.body);
        demand = r.body["demand"].as_i64().unwrap();
    }
    assert_eq!(demand, 2, "the author and one Acme vote; the free-mail vote is a comment; the repeat counts once");
    let names = customer_names(&needs_on(&ada, &gantt).await);
    assert_eq!(names, vec!["Acme"]);
    // Status change and a comment on the post.
    let mut changed = post.clone();
    changed["status"] = json!("planned");
    for (i, ev) in [
        json!({"created": "x", "object": changed, "objectType": "post", "type": "post.status_changed"}),
        json!({"created": "x", "object": {"id": "c_1", "value": "Would love week view too.", "post": post, "author": {"name": "Road Runner"}}, "objectType": "comment", "type": "comment.created"}),
        json!({"created": "x", "object": {"id": "t_1"}, "objectType": "post", "type": "post.tag_added"}),
    ]
    .iter()
    .enumerate()
    {
        let b = ev.to_string().into_bytes();
        let r = addr.adapter("canny", "application/json", b.clone(), &canny_headers(&secret, &format!("msg_s{i}"), now_secs(), &b)).await;
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let notes = s.comments(&gantt);
    assert!(notes.iter().any(|c| c.contains("Status on Canny is now \u{201c}planned\u{201d}")));
    assert!(notes.iter().any(|c| c.contains("Road Runner commented on Canny") && c.contains("week view")));
    assert!(notes.iter().any(|c| c.contains("pat voted for this on Canny")));
    // The adapter is listed for addresses.
    let listed: Value = body_json(s.http.get(format!("{}/api/inbound-tokens", s.base)).bearer_auth(&s.token).send().await.unwrap()).await;
    assert!(listed.to_string().contains("\"canny\"") && listed.to_string().contains("\"featurebase\""));
}

/// DIR-314 Harvestr: prioritized feedback (discoveries with a score) becomes issues with the
/// score as priority; the feedback behind each is linked as requests; status flows back.
#[tokio::test]
async fn dir_314_harvestr_prioritized_feedback() {
    let s = world().await;
    let hv = install(&s, "Harvestr", "read,write,customer:write").await;
    let discoveries = [("disc-1", "Approval workflows", 87, vec![("Northwind", "northwind.io", true), ("Umbrella", "umbrella.co", false)]), ("disc-2", "Emoji reactions", 22, vec![("Initech", "initech.com", false)])];
    let mut status: HashMap<String, &str> = HashMap::new();
    for (did, title, score, feedback) in discoveries {
        let priority = match score {
            80.. => 1,
            50..=79 => 2,
            20..=49 => 3,
            _ => 4,
        };
        let i = hv.api.create_issue(json!({"teamId": s.team, "title": title, "priority": priority, "description": format!("Harvestr discovery {did}, score {score}.")})).await;
        link(&hv.api, i["id"].as_str().unwrap(), &format!("https://feedback.example/harvestr/discoveries/{did}"), "Harvestr discovery", &format!("Score {score}")).await;
        for (company, domain, important) in feedback {
            let c = upsert(&hv.api, json!({"name": company, "domains": [domain]})).await;
            need(&hv.api, json!({"customerId": c["id"], "issueId": i["id"], "body": format!("Feedback from {company}"), "priority": if important { 1 } else { 0 }})).await;
        }
        status.insert(i["id"].as_str().unwrap().to_string(), "To do");
    }
    let top = hv.api.issues(json!({"priority": {"eq": 1}})).await;
    assert_eq!(top[0]["title"], "Approval workflows");
    let tid = top[0]["id"].as_str().unwrap().to_string();
    let n = needs_on(&hv.api, &tid).await;
    assert_eq!(n.iter().filter(|x| x["priority"] == 1.0).count(), 1);
    set_state(&s.api_key(), &tid, &s.state("started")).await;
    let e = hv.event(|e| moved(e, &tid, "started")).await;
    status.insert(e["data"]["id"].as_str().unwrap().to_string(), "In progress");
    assert_eq!(status[&tid], "In progress");
}

/// DIR-315 BuildBetter: customer insights become issues; when one is completed, the customers
/// behind it are updated.
#[tokio::test]
async fn dir_315_buildbetter_insights_and_completion() {
    let s = world().await;
    let bb = install(&s, "BuildBetter", "read,write,customer:write").await;
    // Insights from calls: the account, the contact and the quote.
    let insights = [("Northwind", "northwind.io", "ana@northwind.io", "Reporting is too slow for our board meeting."), ("Initech", "initech.com", "bo@initech.com", "We export to Excel because reports time out.")];
    let issue = bb.api.create_issue(json!({"teamId": s.team, "title": "Reports time out on large workspaces", "description": "Insight cluster from BuildBetter: 2 calls."})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    let mut contacts: HashMap<String, String> = HashMap::new();
    for (company, domain, contact, quote) in insights {
        let c = upsert(&bb.api, json!({"name": company, "domains": [domain]})).await;
        let n = need(&bb.api, json!({"customerId": c["id"], "issueId": iid, "body": quote, "attachmentUrl": format!("https://calls.example/buildbetter/{domain}"), "createAsUser": contact})).await;
        contacts.insert(n["id"].as_str().unwrap().to_string(), contact.to_string());
    }
    // Starting work tells nobody; completing it tells each contact behind the issue.
    let mut outbox: Vec<String> = vec![];
    let ada = s.api_key();
    set_state(&ada, &iid, &s.state("started")).await;
    let started = bb.event(|e| moved(e, &iid, "started")).await;
    assert_ne!(started["data"]["state"]["type"], "completed");
    set_state(&ada, &iid, &s.state("completed")).await;
    let done = bb.event(|e| moved(e, &iid, "completed")).await;
    for n in needs_on(&bb.api, done["data"]["id"].as_str().unwrap()).await {
        outbox.push(contacts[n["id"].as_str().unwrap()].clone());
    }
    outbox.sort();
    assert_eq!(outbox, vec!["ana@northwind.io", "bo@initech.com"]);
    let requesters: Vec<String> = s.store.with_conn(|c| {
        let mut st = c.prepare("SELECT requester_name FROM customer_requests WHERE issue_id = ?1 ORDER BY requester_name").unwrap();
        st.query_map([&iid], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    });
    assert_eq!(requesters, vec!["ana@northwind.io", "bo@initech.com"]);
}

/// DIR-322 feedback.tools: feedback becomes issues, and completion is synced back by polling
/// for issues completed since the last sync.
#[tokio::test]
async fn dir_322_feedback_tools_completion_synced_back() {
    let s = world().await;
    let ft = s.public_oauth_app("feedback.tools").await.authorize_pkce("read,write").await;
    let mut widget: HashMap<String, (String, &str)> = HashMap::new(); // issue id -> (feedback id, status)
    for (fid, text) in [("ft-1", "Widget overlaps the chat bubble"), ("ft-2", "Allow screenshots in feedback")] {
        let i = ft.create_issue(json!({"teamId": s.team, "title": text, "description": format!("feedback.tools {fid}")})).await;
        link(&ft, i["id"].as_str().unwrap(), &format!("https://feedback.example/tools/{fid}"), "feedback.tools", "open").await;
        widget.insert(i["id"].as_str().unwrap().to_string(), (fid.to_string(), "open"));
    }
    let since = ft.ok("{ issues(first: 1) { nodes { createdAt } } }", json!({})).await["issues"]["nodes"][0]["createdAt"].as_str().unwrap().to_string();
    let first = widget.keys().min_by_key(|i| s.issue(i)["number"].as_i64()).unwrap().clone();
    set_state(&s.api_key(), &first, &s.state("completed")).await;
    // The sync job: what was completed since the last run, among the issues it filed.
    let done = ft.ok("query($since: DateTimeOrDuration!) { issues(filter: { completedAt: { gte: $since } }) { nodes { id attachments { nodes { url } } } } }", json!({"since": since})).await;
    for i in done["issues"]["nodes"].as_array().unwrap() {
        if let Some(entry) = widget.get_mut(i["id"].as_str().unwrap()) {
            assert!(i["attachments"]["nodes"][0]["url"].as_str().unwrap().ends_with(&entry.0));
            entry.1 = "completed";
        }
    }
    let statuses: Vec<&str> = {
        let mut v: Vec<(i64, &str)> = widget.iter().map(|(id, (_, st))| (s.issue(id)["number"].as_i64().unwrap(), *st)).collect();
        v.sort();
        v.into_iter().map(|(_, st)| st).collect()
    };
    assert_eq!(statuses, vec!["completed", "open"]);
}

/// DIR-349 Modem: issues from customer feedback: Modem searches for an existing issue first and
/// adds the feedback as a request there, else files a new issue as the customer.
#[tokio::test]
async fn dir_349_modem_issues_from_feedback() {
    let s = world().await;
    let modem = install(&s, "Modem", "read,write,customer:write").await;
    s.api_key().create_issue(json!({"teamId": s.team, "title": "Webhook deliveries are delayed"})).await;
    let feedback = [
        ("Northwind", "northwind.io", "webhook delayed", "Our webhook deliveries arrive minutes late."),
        ("Initech", "initech.com", "dark mode", "Please add dark mode to the dashboard."),
        ("Umbrella", "umbrella.co", "webhook delayed", "Webhooks are delayed during peak hours."),
    ];
    for (company, domain, term, text) in feedback {
        let c = upsert(&modem.api, json!({"name": company, "domains": [domain]})).await;
        let hits = modem.api.ok("query($t: String!) { searchIssues(term: $t, first: 5) { nodes { id title } } }", json!({"t": term})).await;
        let issue = match hits["searchIssues"]["nodes"].as_array().unwrap().first() {
            Some(i) => i["id"].as_str().unwrap().to_string(),
            None => modem.api.create_issue(json!({"teamId": s.team, "title": text.trim_end_matches('.'), "createAsUser": format!("{company} (via Modem)")})).await["id"].as_str().unwrap().to_string(),
        };
        need(&modem.api, json!({"customerId": c["id"], "issueId": issue, "body": text})).await;
    }
    assert_eq!(s.issue_count(), 2);
    let all = modem.api.ok("{ issues { nodes { title botActor { name } needs { nodes { customer { name } } } } } }", json!({})).await;
    let nodes = all["issues"]["nodes"].as_array().unwrap();
    let webhook = nodes.iter().find(|i| i["title"] == "Webhook deliveries are delayed").unwrap();
    assert_eq!(customer_names(webhook["needs"]["nodes"].as_array().unwrap()), vec!["Northwind", "Umbrella"]);
    let dark = nodes.iter().find(|i| i["title"] == "Please add dark mode to the dashboard").unwrap();
    assert_eq!(dark["botActor"]["name"], "Initech (via Modem)");
}

#[tokio::test]
async fn cust07_feedback_creates_one_company_then_reuses_it() {
    let s = world().await;
    s.store
        .mutate(
            "",
            None,
            &[m("customer_settings", "customers", "update", json!({"excluded_domains":["personal.test"], "excluded_emails":["omit@other.test"]}))],
        )
        .unwrap();
    let secret = format!("whsec_{}", base64::engine::general_purpose::STANDARD.encode(b"canny-test-domain"));
    let addr = s.inbound(json!({"label":"Canny","signing_secret":secret})).await;
    let post = json!({"id":"first","title":"Ship a Mac app","author":{"name":"Rey","email":"Rey@Seabird.test"}});
    let event = json!({"object":post,"type":"post.created","objectType":"post"});
    let b = event.to_string().into_bytes();
    let r = addr.adapter("canny", "application/json", b.clone(), &canny_headers(&secret, "post1", now_secs(), &b)).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["demand"], 1, "{}", r.body);
    for (id, email, expected) in [
        ("1", "mira@eu.seabird.test", 2),
        ("1", "mira@eu.seabird.test", 2),
        ("2", "x@sub.personal.test", 2),
        ("3", "omit@other.test", 2),
        ("4", "not-an-email", 2),
        ("5", "a@another.test", 3),
        ("6", "x@not-a-domain.test/path", 3),
    ] {
        let b =
            json!({"object":{"id":id,"post":post,"voter":{"name":"Another","email":email}},"objectType":"vote","type":"vote.created"}).to_string().into_bytes();
        let r = addr.adapter("canny", "application/json", b.clone(), &canny_headers(&secret, id, now_secs(), &b)).await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(r.body["demand"], expected, "{email} {}", r.body);
    }
    // Two separate deliveries for a new domain may race. Both requests
    // should persist, linked to the same customer.
    let event = |id: &str| {
        json!({"object":{"id":id, "title":"Export", "author":{"email":format!("{id}@racing.test")}}, "type":"post.created","objectType":"post"})
            .to_string()
            .into_bytes()
    };
    let a = event("one");
    let b = event("two");
    let ha = canny_headers(&secret, "one", now_secs(), &a);
    let hb = canny_headers(&secret, "two", now_secs(), &b);
    let (first, second) = tokio::join!(addr.adapter("canny", "application/json", a, &ha), addr.adapter("canny", "application/json", b, &hb));
    assert_eq!(first.body["demand"], 1, "{}", first.body);
    assert_eq!(second.body["demand"], 1, "{}", second.body);
    s.store.mutate("", None, &[m("customer_settings", "customers", "update", json!({"enabled":false}))]).unwrap();
    let b = json!({"object":{"id":"off","post":post,"voter":{"email":"user@off.test"}},"objectType":"vote","type":"vote.created"}).to_string().into_bytes();
    let r = addr.adapter("canny", "application/json", b.clone(), &canny_headers(&secret, "off", now_secs(), &b)).await;
    assert_eq!(r.body["demand"], 3);
    s.store.with_conn(|c| {
        let counts: (i64, i64) = c
            .query_row("SELECT COUNT(*), SUM((SELECT COUNT(*) FROM customer_requests WHERE customer_id = customers.id)) FROM customers", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(counts, (3, 5));
        let matches: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM customer_requests r JOIN customers c ON c.id = r.customer_id WHERE json_extract(c.domains,'$[0]')='seabird.test'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(matches, 2);
    });
}
