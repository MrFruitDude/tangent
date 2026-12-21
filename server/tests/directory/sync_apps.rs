//! Two-way sync apps (wave 15, process-bots-sync): Unito, Capybara, Secoda, Vindaris, Coffee.
//! Each mirrors issues (and comments, where its listing says so) between Tangent and another
//! product, keeps the other product's id on the issue (a link attachment, found again with
//! `attachmentsForURL`) and must not echo: its own write in Tangent fires a webhook, and its own
//! write in the other product fires that product's event. `sync_loop!` runs both sides until
//! neither has anything new and fails if that takes more than a few rounds.
//!
//! Three ways of telling an echo apart appear, as real sync tools use them:
//! - an app installed as its own actor compares the webhook's `actor.id` with its own user;
//! - a connection that writes as the person who authorized it cannot use the actor (the
//!   person's own edits carry it too), so it remembers the ids of what it wrote (Capybara) or
//!   compares the delivery with the values it last synced (Vindaris);
//! - on the other product's side, events carry their author, and the bot skips its own.

use crate::bots_kit::*;
use crate::kit::*;
use crate::sync_loop;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn s_(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn ext_status(state_type: &str) -> &'static str {
    match state_type {
        "started" => "In Progress",
        "completed" => "Done",
        "canceled" => "Won't Do",
        _ => "To Do",
    }
}

fn state_type(status: &str) -> &'static str {
    match status {
        "In Progress" => "started",
        "Done" | "Resolved" => "completed",
        "Won't Do" => "canceled",
        _ => "unstarted",
    }
}

/// The other product's id of an issue, from its link attachment.
async fn ext_id(bot: &mut Bot, issue: &str, base: &str) -> Option<String> {
    let i = bot.issue(issue).await;
    i["attachments"]["nodes"].as_array()?.iter().find_map(|a| a["url"].as_str().and_then(|u| u.strip_prefix(base)).map(str::to_string))
}

// ---- DIR-128 Unito -----------------------------------------------------------------------------

async fn unito_tangent(bot: &mut Bot, jira: &mut External, e: Value) {
    if bot.mine(&e) {
        return;
    }
    let base = jira.base_url;
    match (e["type"].as_str(), e["action"].as_str()) {
        (Some("Issue"), Some("update")) => {
            let Some(id) = ext_id(bot, e["data"]["id"].as_str().unwrap(), base).await else { return };
            let from = &e["updatedFrom"];
            if from.get("title").is_some() {
                jira.set("unito", &id, "summary", e["data"]["title"].clone());
            }
            if from.get("stateId").is_some() {
                jira.set("unito", &id, "status", json!(ext_status(e["data"]["state"]["type"].as_str().unwrap())));
            }
            // Due dates flow one way: tracker to Jira.
            if from.get("dueDate").is_some() {
                jira.set("unito", &id, "due", e["data"]["dueDate"].clone());
            }
        }
        (Some("Comment"), Some("create")) => {
            let Some(id) = ext_id(bot, e["data"]["issueId"].as_str().unwrap(), base).await else { return };
            jira.comment("unito", &id, &format!("{} (in Tangent): {}", e["actor"]["name"].as_str().unwrap_or("Someone"), e["data"]["body"].as_str().unwrap()));
        }
        _ => {}
    }
}

async fn unito_external(bot: &mut Bot, jira: &mut External, s: &Server, x: ExtEvent, links: &mut BTreeMap<String, String>) {
    if x.author == "unito" {
        return; // its own write, coming back from Jira
    }
    match x.kind {
        "created" => {
            let f = jira.get(&x.item).fields.clone();
            let issue = bot
                .create(json!({"teamId": s.team, "title": f["summary"], "description": f["description"], "stateId": s.state(state_type(f["status"].as_str().unwrap()))}))
                .await;
            bot.attach(issue["id"].as_str().unwrap(), &jira.url(&x.item), &x.item, json!({"externalId": x.item, "source": "jira"})).await;
            links.insert(x.item.clone(), s_(&issue["id"]));
        }
        "updated" => {
            let Some(issue) = bot.linked(&jira.url(&x.item)).await else { return };
            match x.field.as_deref() {
                Some("summary") => {
                    bot.update(&issue, json!({"title": x.value})).await;
                }
                Some("status") => {
                    bot.update(&issue, json!({"stateId": s.state(state_type(x.value.as_str().unwrap()))})).await;
                }
                _ => {} // due date: not synced from Jira
            }
        }
        "commented" => {
            let Some(issue) = bot.linked(&jira.url(&x.item)).await else { return };
            bot.ok(
                "mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }",
                json!({"i": {"issueId": issue, "body": x.value, "createAsUser": format!("{} (Jira)", x.author), "displayIconUrl": "https://acme.atlassian.example/avatar.png"}}),
            )
            .await;
        }
        _ => {}
    }
}

/// DIR-128 Unito: a no-code two-way sync, connected by an admin as its own app. A Jira issue
/// becomes a tracker issue linked by a Jira link (its id kept in the attachment metadata);
/// title and status sync both ways, the due date only from the tracker to Jira, and comments
/// both ways (Jira authors shown by name through `createAsUser`). Every write on either side
/// comes back as an event; none is mirrored again.
#[tokio::test]
async fn dir_128_unito_two_way_sync() {
    let s = Server::start().await;
    let (_, _, sam_key) = teammate(&s, "Sam Rivera", "sam.rivera@example.com");
    let sam = person(&s, &sam_key);
    let mut bot = Bot::install(&s, "Unito", "read,write").await;
    let mut jira = External::new("JIRA", "https://acme.atlassian.example/browse/");
    let mut links: BTreeMap<String, String> = BTreeMap::new();
    macro_rules! run {
        () => {
            sync_loop!(bot, jira, 4, |e| { unito_tangent(&mut bot, &mut jira, e).await; }, |x| { unito_external(&mut bot, &mut jira, &s, x, &mut links).await; })
        };
    }

    // 1. Alice files JIRA-1.
    let j = jira.create("alice", json!({"summary": "Invoices show the wrong VAT rate", "description": "Customers in Austria see 19%.", "status": "To Do"}));
    let rounds = run!();
    assert!(rounds <= 2, "{rounds}");
    let issue = links[&j].clone();
    let row = s.issue(&issue);
    assert_eq!(row["title"], "Invoices show the wrong VAT rate");
    assert_eq!(s.attachments(&issue)[0]["url"], json!(jira.url(&j)));
    let writes_after_create = bot.writes;
    assert_eq!(writes_after_create, 2, "create and link, nothing echoed");

    // 2. Sam starts it and comments in Tangent.
    set_state(&sam, &issue, &s.state("started")).await;
    sam.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": issue, "body": "Reproduced with an Austrian test account."}})).await;
    let rounds = run!();
    assert!(rounds <= 2, "{rounds}");
    assert_eq!(jira.get(&j).fields["status"], "In Progress");
    assert_eq!(jira.get(&j).comments, vec![("unito".to_string(), "Sam Rivera (in Tangent): Reproduced with an Austrian test account.".to_string())]);
    assert_eq!(bot.writes, writes_after_create, "Jira's echoes of Unito's own writes were dropped");

    // 3. Alice renames it and comments in Jira.
    jira.set("alice", &j, "summary", json!("Invoices use the German VAT rate for Austria"));
    jira.comment("alice", &j, "Rates table is cached per region.");
    let rounds = run!();
    assert!(rounds <= 2, "{rounds}");
    assert_eq!(s.issue(&issue)["title"], "Invoices use the German VAT rate for Austria");
    let comments = s.comments(&issue);
    assert_eq!(comments.len(), 2, "{comments:?}");
    assert_eq!(comments[1], "Rates table is cached per region.");
    let created_as: String = s.store.with_conn(|c| c.query_row("SELECT created_as FROM comments WHERE body = 'Rates table is cached per region.'", [], |r| r.get(0))).unwrap();
    assert!(created_as.contains("alice (Jira)"), "{created_as}");
    assert_eq!(jira.get(&j).comments.len(), 2, "the mirrored comment did not go back to Jira");

    // 4. Due dates: Jira's is not synced; the tracker's is.
    jira.set("alice", &j, "due", json!("2027-02-01"));
    sam.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": issue, "i": {"dueDate": "2027-01-15"}})).await;
    run!();
    assert_eq!(s.issue(&issue)["due_date"], "2027-01-15");
    assert_eq!(jira.get(&j).fields["due"], "2027-01-15");
    assert!(bot.echoes >= 4, "Unito saw its own writes come back: {}", bot.echoes);
}

// ---- DIR-142 Capybara --------------------------------------------------------------------------

/// DIR-142 Capybara: a Jira app. From the Capybara panel on a Jira task a person connects (logs
/// in to the tracker with OAuth) and creates a new issue or links an existing one; Jira
/// comments are mirrored as comments, and comments and status changes in the tracker go back to
/// Jira. It writes as the person who connected, so the webhook actor cannot tell its echoes
/// from that person's own edits: it remembers the ids of the comments it wrote.
#[tokio::test]
async fn dir_142_capybara_mirrors_jira_tasks() {
    let s = Server::start().await;
    let mut bot = Bot::connect(&s, &s.token, "Capybara", "read,write", &["Issue", "Comment"]).await;
    let mut jira = External::new("OPS", "https://acme.atlassian.example/browse/");
    let mut wrote: BTreeSet<String> = BTreeSet::new();
    let existing = s.api_key().create_issue(json!({"teamId": s.team, "title": "Customer cannot reset password"})).await;
    bot.inbox.next().await;

    // Panel actions on two Jira tasks: create, and link to an existing issue.
    let t1 = jira.create("lena", json!({"summary": "SSO login fails for Globex", "status": "To Do"}));
    let t2 = jira.create("lena", json!({"summary": "Password reset (JSM ticket)", "status": "To Do"}));
    jira.take_events();
    let made = bot.create(json!({"teamId": s.team, "title": jira.get(&t1).fields["summary"], "description": "Created from Jira."})).await;
    bot.attach(made["id"].as_str().unwrap(), &jira.url(&t1), &t1, json!({"externalId": t1})).await;
    bot.attach(existing["id"].as_str().unwrap(), &jira.url(&t2), &t2, json!({"externalId": t2})).await;

    jira.comment("lena", &t1, "Globex uses Okta with a custom domain.");
    s.api_key().ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": made["id"], "body": "Looking at the SAML response now."}})).await;
    set_state(&s.api_key(), existing["id"].as_str().unwrap(), &s.state("completed")).await;

    let base = jira.base_url;
    let rounds = sync_loop!(
        bot,
        jira,
        4,
        |e| {
            let cid = s_(&e["data"]["id"]);
            match (e["type"].as_str(), e["action"].as_str()) {
                (Some("Comment"), Some("create")) if wrote.contains(&cid) => bot.echoes += 1,
                (Some("Comment"), Some("create")) => {
                    if let Some(t) = ext_id(&mut bot, e["data"]["issueId"].as_str().unwrap(), base).await {
                        jira.comment("capybara", &t, &format!("[Tracker] {}", e["data"]["body"].as_str().unwrap()));
                    }
                }
                (Some("Issue"), Some("update")) if e["updatedFrom"].get("stateId").is_some() => {
                    if let Some(t) = ext_id(&mut bot, &s_(&e["data"]["id"]), base).await {
                        jira.set("capybara", &t, "status", json!(ext_status(e["data"]["state"]["type"].as_str().unwrap())));
                    }
                }
                _ => {}
            }
        },
        |x| {
            if x.author == "capybara" || x.kind != "commented" {
                continue;
            }
            if let Some(issue) = bot.linked(&jira.url(&x.item)).await {
                let c = bot.comment(&issue, x.value.as_str().unwrap()).await;
                wrote.insert(s_(&c["id"]));
            }
        }
    );
    assert!(rounds <= 3, "{rounds}");
    assert_eq!(jira.get(&t2).fields["status"], "Done");
    assert_eq!(jira.get(&t1).comments, vec![("lena".to_string(), "Globex uses Okta with a custom domain.".to_string()), ("capybara".to_string(), "[Tracker] Looking at the SAML response now.".to_string())]);
    let mirrored = s.comments(made["id"].as_str().unwrap());
    assert_eq!(mirrored.len(), 2, "{mirrored:?}");
    assert!(mirrored.contains(&"Globex uses Okta with a custom domain.".to_string()));
    assert_eq!(bot.echoes, 1, "its own mirrored comment came back once and was recognised by id");
}

// ---- DIR-103 Secoda ----------------------------------------------------------------------------

/// DIR-103 Secoda: data requests (questions) sync both ways with issues. A question escalated
/// to the data team becomes an issue linked to the question; an assignee chosen in Secoda is
/// set in the tracker by matching the email; a status change in the tracker updates the
/// question, and an assignee change in the tracker updates it too. Installed as its own app, it
/// drops its own echoes by actor.
#[tokio::test]
async fn dir_103_secoda_data_requests() {
    let s = Server::start().await;
    let (dana, _, dana_key) = teammate(&s, "Dana Ortiz", "dana@example.com");
    let mut bot = Bot::install(&s, "Secoda", "read,write").await;
    let mut secoda = External::new("Q", "https://acme.secoda.example/questions/");
    let mut links: BTreeMap<String, String> = BTreeMap::new();
    let users = bot.ok("{ users { nodes { id email } } }", json!({})).await["users"]["nodes"].clone();
    let id_of = |email: &str| users.as_array().unwrap().iter().find(|u| u["email"] == email).map(|u| s_(&u["id"]));
    let email_of = |id: &str| users.as_array().unwrap().iter().find(|u| u["id"] == id).map(|u| s_(&u["email"]));

    let q = secoda.create("marta", json!({"title": "Why did weekly actives drop on Nov 3?", "status": "Open", "escalated": false}));
    secoda.set("marta", &q, "escalated", json!(true));
    secoda.set("marta", &q, "assignee", json!("dana@example.com"));
    let base = secoda.base_url;
    macro_rules! run {
        () => {
            sync_loop!(
                bot,
                secoda,
                4,
                |e| {
                    if bot.mine(&e) || e["type"] != "Issue" || e["action"] != "update" {
                        continue;
                    }
                    let Some(qid) = ext_id(&mut bot, &s_(&e["data"]["id"]), base).await else { continue };
                    if e["updatedFrom"].get("stateId").is_some() {
                        let st = if e["data"]["state"]["type"] == "completed" { "Resolved" } else { "Open" };
                        secoda.set("secoda", &qid, "status", json!(st));
                    }
                    if e["updatedFrom"].get("assigneeId").is_some() {
                        let email = e["data"]["assigneeId"].as_str().and_then(|a| email_of(a));
                        secoda.set("secoda", &qid, "assignee", json!(email));
                    }
                },
                |x| {
                    if x.author == "secoda" {
                        continue;
                    }
                    match x.field.as_deref() {
                        Some("escalated") if x.value == true && !links.contains_key(&x.item) => {
                            let f = secoda.get(&x.item).fields.clone();
                            let issue = bot.create(json!({"teamId": s.team, "title": f["title"], "description": "Escalated from Secoda."})).await;
                            bot.attach(issue["id"].as_str().unwrap(), &secoda.url(&x.item), &format!("Secoda question {}", x.item), json!({"externalId": x.item})).await;
                            links.insert(x.item.clone(), s_(&issue["id"]));
                        }
                        Some("assignee") => {
                            if let (Some(issue), Some(user)) = (links.get(&x.item).cloned(), x.value.as_str().and_then(|e| id_of(e))) {
                                bot.update(&issue, json!({"assigneeId": user})).await;
                            }
                        }
                        _ => {}
                    }
                }
            )
        };
    }
    let rounds = run!();
    assert!(rounds <= 3, "{rounds}");
    let issue = links[&q].clone();
    assert_eq!(s.issue(&issue)["assignee_id"], json!(dana), "matched by email");

    // Dana resolves it in the tracker and hands a follow-up to Ada.
    let dana_api = person(&s, &dana_key);
    set_state(&dana_api, &issue, &s.state("completed")).await;
    dana_api.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": issue, "i": {"assigneeId": s.admin}})).await;
    let writes = bot.writes;
    let rounds = run!();
    assert!(rounds <= 2, "{rounds}");
    assert_eq!(secoda.get(&q).fields["status"], "Resolved");
    assert_eq!(secoda.get(&q).fields["assignee"], "ada@example.com");
    assert_eq!(bot.writes, writes, "Secoda's own updates to the question were not mirrored back");
    assert_eq!(s.issue_count(), 1);
}

// ---- DIR-124 Vindaris --------------------------------------------------------------------------

/// The fields Vindaris keeps in step, by name: title, description, due date, status type.
const VINDARIS_FIELDS: [(&str, &str); 4] = [("title", "title"), ("description", "description"), ("dueDate", "dueDate"), ("stateId", "state")];

fn vindaris_value(d: &Value, field: &str) -> String {
    if field == "state" { s_(&d["state"]["type"]) } else { s_(&d[field]) }
}

fn vindaris_fields(d: &Value) -> BTreeMap<&'static str, String> {
    VINDARIS_FIELDS.iter().map(|(_, f)| (*f, vindaris_value(d, f))).collect()
}

/// DIR-124 Vindaris: any member authorizes it through OAuth (no admin); it reads only what that
/// person can see, over GraphQL, for the teams they choose. Status (by state type), due date,
/// title and description stay in step both ways; each issue keeps its comment thread as
/// context and a note written in Vindaris posts back as a comment. Issues and projects are
/// linked to the goal they serve (a link on each). It writes as the person, so it recognises
/// its echoes by comparing a delivery with the values it last synced.
#[tokio::test]
async fn dir_124_vindaris_goals_and_issues() {
    let s = Server::start().await;
    let (_, sam_token, sam_key) = teammate(&s, "Sam Rivera", "sam.rivera@example.com");
    let (sec, _) = tangent_server::seed::create_team(&s.store, &s.admin, "SEC", "Security", "#a00").unwrap();
    s.native(&[m("teams", &sec, "update", json!({"private": true}))]);
    let api = s.api_key();
    api.create_issue(json!({"teamId": sec, "title": "Rotate keys"})).await;
    let a = api.create_issue(json!({"teamId": s.team, "title": "Self-serve trials", "description": "Let visitors start a trial.", "dueDate": "2027-01-31"})).await;
    api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": a["id"], "body": "Sales wants a 14-day default."}})).await;
    let project = api.ok("mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { project { id } } }", json!({"i": {"name": "Growth Q1", "teamIds": [s.team]}})).await;
    let project = s_(&project["projectCreate"]["project"]["id"]);
    let mut bot = Bot::connect(&s, &sam_token, "Vindaris", "read,write", &["Issue", "Comment"]).await;

    // Initial read: what Sam sees, with comment threads.
    let d = bot.ok("{ issues(first: 100) { nodes { id identifier title description dueDate state { type } team { key } comments(first: 200) { nodes { id body } } } } }", json!({})).await;
    let nodes = d["issues"]["nodes"].as_array().unwrap().clone();
    assert_eq!(nodes.len(), 1, "the private SEC issue is not visible to Sam");
    let issue = s_(&nodes[0]["id"]);
    assert_eq!(nodes[0]["comments"]["nodes"][0]["body"], "Sales wants a 14-day default.");
    // What Vindaris last synced per issue, field by field, and its own copy (the Work Graph).
    let mut synced: BTreeMap<String, BTreeMap<&str, String>> = BTreeMap::new();
    synced.insert(issue.clone(), vindaris_fields(&nodes[0]));
    let mut work_graph = synced.clone();
    let mut notes_posted: BTreeSet<String> = BTreeSet::new();
    // Goal links, approved by the user: on the issue and on its project.
    let goal = "https://app.vindaris.example/goals/activation";
    bot.attach(&issue, goal, "Goal: Activation", json!({"kpi": "trial-to-paid"})).await;
    bot.ok("mutation($i: EntityExternalLinkCreateInput!) { entityExternalLinkCreate(input: $i) { success } }", json!({"i": {"projectId": project, "url": goal, "label": "Vindaris goal: Activation"}})).await;

    // Sam edits the title in Tangent himself (same actor as Vindaris's writes).
    let sam = person(&s, &sam_key);
    sam.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": issue, "i": {"title": "Self-serve trials (no card)"}})).await;
    // In Vindaris: status to "In progress", a new due date, and a note.
    let mut vindaris_changes: Vec<(&str, Value)> = vec![("state", json!("started")), ("dueDate", json!("2027-02-14")), ("note", json!("Trial length agreed: 14 days."))];
    let mut echoes = 0;
    let mut rounds = 0;
    loop {
        let events = bot.inbox.next().await;
        let changes = std::mem::take(&mut vindaris_changes);
        if events.is_empty() && changes.is_empty() {
            break;
        }
        rounds += 1;
        assert!(rounds <= 4, "Vindaris did not settle");
        for e in events {
            let id = s_(&e["data"]["id"]);
            match e["type"].as_str() {
                Some("Issue") => {
                    // The synced fields this delivery changed, with their new values.
                    let changed: Vec<(&str, String)> = VINDARIS_FIELDS.iter().filter(|(from, _)| e["updatedFrom"].get(*from).is_some()).map(|(_, f)| (*f, vindaris_value(&e["data"], f))).collect();
                    let last = synced.entry(id.clone()).or_default();
                    if changed.iter().all(|(f, v)| last.get(f) == Some(v)) {
                        echoes += 1; // exactly what Vindaris wrote itself
                        continue;
                    }
                    for (f, v) in changed {
                        last.insert(f, v.clone());
                        work_graph.entry(id.clone()).or_default().insert(f, v);
                    }
                }
                Some("Comment") if notes_posted.contains(&id) => echoes += 1,
                _ => {}
            }
        }
        for (field, value) in changes {
            if field == "note" {
                let c = bot.comment(&issue, value.as_str().unwrap()).await;
                notes_posted.insert(s_(&c["id"]));
                continue;
            }
            synced.get_mut(&issue).unwrap().insert(field, s_(&value));
            work_graph.get_mut(&issue).unwrap().insert(field, s_(&value));
            let input = if field == "state" { json!({"stateId": s.state(value.as_str().unwrap())}) } else { json!({field: value}) };
            bot.update(&issue, input).await;
        }
    }
    assert!(rounds <= 3, "{rounds}");
    assert_eq!(echoes, 3, "status, due date and note came back and were recognised");
    assert_eq!(work_graph[&issue]["title"], "Self-serve trials (no card)", "Sam's own edit reached Vindaris");
    let row = s.issue(&issue);
    assert_eq!((row["due_date"].as_str(), row["state_id"].as_str()), (Some("2027-02-14"), Some(s.state("started").as_str())));
    assert_eq!(s.comments(&issue).last().unwrap(), "Trial length agreed: 14 days.");
    let links = bot.ok("query($id: String!) { project(id: $id) { externalLinks { nodes { url label } } } }", json!({"id": project})).await;
    assert_eq!(links["project"]["externalLinks"]["nodes"][0]["url"], goal);
}

// ---- DIR-231 Coffee ----------------------------------------------------------------------------

/// DIR-231 Coffee: a Coffee project maps to a team, in the direction chosen (two-way here).
/// "Sync now" backfills existing tasks both ways. After that task titles, descriptions, due
/// dates and new comments sync; statuses, assignees and labels stay separate, and comment edits
/// are not imported. Tracker changes arrive through its app webhook. A paused mapping syncs
/// nothing; disconnecting revokes the authorization and leaves existing tasks and issues.
#[tokio::test]
async fn dir_231_coffee_tasks_and_comments() {
    let s = Server::start().await;
    let mut bot = Bot::install(&s, "Coffee", "read,write").await;
    let mut coffee = External::new("CF", "https://coffee.example/tasks/");
    let api = s.api_key();
    let pre = api.create_issue(json!({"teamId": s.team, "title": "Hero image is blurry", "dueDate": "2027-01-20"})).await;
    let task = coffee.create("rae", json!({"title": "Write launch blog post", "description": "800 words.", "due": "2027-01-25"}));
    coffee.take_events();
    bot.inbox.next().await;
    let mut paused = false;
    let base = coffee.base_url;

    // Sync now: export Coffee's task, import the tracker's issue.
    let made = bot.create(json!({"teamId": s.team, "title": "Write launch blog post", "description": "800 words.", "dueDate": "2027-01-25"})).await;
    bot.attach(made["id"].as_str().unwrap(), &coffee.url(&task), &task, json!({"externalId": task})).await;
    let blog_state = s.issue(made["id"].as_str().unwrap())["state_id"].clone();
    let imported = coffee.create("coffee", json!({"title": pre["title"], "description": "", "due": pre["dueDate"]}));
    bot.attach(pre["id"].as_str().unwrap(), &coffee.url(&imported), &imported, json!({"externalId": imported})).await;

    macro_rules! run {
        () => {
            sync_loop!(
                bot,
                coffee,
                4,
                |e| {
                    if bot.mine(&e) || paused {
                        continue;
                    }
                    let issue_id = if e["type"] == "Comment" { s_(&e["data"]["issueId"]) } else { s_(&e["data"]["id"]) };
                    let Some(t) = ext_id(&mut bot, &issue_id, base).await else { continue };
                    match (e["type"].as_str(), e["action"].as_str()) {
                        (Some("Issue"), Some("update")) => {
                            for (from, to) in [("title", "title"), ("description", "description"), ("dueDate", "due")] {
                                if e["updatedFrom"].get(from).is_some() {
                                    coffee.set("coffee", &t, to, e["data"][from].clone());
                                }
                            }
                        }
                        (Some("Comment"), Some("create")) => coffee.comment("coffee", &t, e["data"]["body"].as_str().unwrap()),
                        _ => {} // comment edits and everything else stay put
                    }
                },
                |x| {
                    if x.author == "coffee" || paused {
                        continue;
                    }
                    let Some(issue) = bot.linked(&coffee.url(&x.item)).await else { continue };
                    match (x.kind, x.field.as_deref()) {
                        ("updated", Some("title")) => {
                            bot.update(&issue, json!({"title": x.value})).await;
                        }
                        ("updated", Some("description")) => {
                            bot.update(&issue, json!({"description": x.value})).await;
                        }
                        ("updated", Some("due")) => {
                            bot.update(&issue, json!({"dueDate": x.value})).await;
                        }
                        ("commented", _) => {
                            bot.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": issue, "body": x.value, "createAsUser": format!("{} (Coffee)", x.author)}})).await;
                        }
                        _ => {} // status and assignee are managed separately
                    }
                }
            )
        };
    }
    let rounds = run!();
    assert!(rounds <= 2, "{rounds}");
    assert_eq!(coffee.get(&imported).fields["due"], "2027-01-20");

    // New activity both ways.
    coffee.set("rae", &task, "due", json!("2027-01-27"));
    coffee.set("rae", &task, "status", json!("Doing"));
    coffee.comment("rae", &task, "Draft is in the doc.");
    let c = api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { comment { id } } }", json!({"i": {"issueId": pre["id"], "body": "Use the 2x export."}})).await;
    api.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": pre["id"], "i": {"title": "Hero image is blurry on retina", "assigneeId": s.sam}})).await;
    let rounds = run!();
    assert!(rounds <= 3, "{rounds}");
    let blog = s.issue(made["id"].as_str().unwrap());
    assert_eq!(blog["due_date"], "2027-01-27");
    assert_eq!(blog["state_id"], blog_state, "status is not synced");
    assert_eq!(s.comments(made["id"].as_str().unwrap()), vec!["Draft is in the doc."]);
    let hero = coffee.get(&imported);
    assert_eq!(hero.fields["title"], "Hero image is blurry on retina");
    assert!(!hero.fields.contains_key("assignee"));
    assert_eq!(hero.comments, vec![("coffee".to_string(), "Use the 2x export.".to_string())]);
    assert_eq!(coffee.get(&task).comments.len(), 1, "the mirrored comment did not go back");

    // A comment edit is not imported.
    api.ok("mutation($id: String!, $i: CommentUpdateInput!) { commentUpdate(id: $id, input: $i) { success } }", json!({"id": c["commentCreate"]["comment"]["id"], "i": {"body": "Use the 3x export."}})).await;
    run!();
    assert_eq!(coffee.get(&imported).comments[0].1, "Use the 2x export.");

    // Paused: nothing moves. Then disconnect: the token stops working, records stay.
    paused = true;
    coffee.set("rae", &task, "title", json!("Write the launch post"));
    run!();
    assert_eq!(s.issue(made["id"].as_str().unwrap())["title"], "Write launch blog post");
    let _ = paused;
    bot.tokens.revoke().await;
    let after = bot.api.gql("{ viewer { id } }", json!({})).await;
    assert!(after["errors"].is_array() || after["data"].is_null(), "{after}");
    assert_eq!(s.issue_count(), 2);
    assert_eq!(coffee.items.len(), 2);
}
