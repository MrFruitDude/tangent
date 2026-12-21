//! Delegated and @mentioned agents that don't write code (DIR rows for Sentry's Seer, ChatPRD,
//! Minds, Sanity, TerraLab, SpecStream, Dash0, Solo and the others). Each scenario installs the
//! vendor as an app actor through OAuth (`agents_kit::Hub::install`), triggers it the way that
//! product's listing says it is used (delegation, "assign", an @mention in a comment or the
//! description, an issue moving to a state, or the agent picking work up itself), and plays the
//! agent's side over HTTP: the session event, the activities it posts, follow-up replies in the
//! session thread, and the end state it writes (a reply, a rewritten description, sub-issues,
//! attachments, pages, a state change, or nothing at all for read-only agents).
//!
//! As in `agents.rs`, no vendor is reached: what the agent finds is scripted; every call it makes
//! to Tangent and every delivery Tangent makes to it is real.

use crate::agents_kit::*;
use crate::kit::{body_json, m};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const BOTH: &str = "read,write,app:assignable,app:mentionable";
const MENTIONABLE: &str = "read,write,app:mentionable";

const ACTIVITY: &str = "mutation($i: AgentActivityCreateInput!) { agentActivityCreate(input: $i) { success } }";

// ---- the agent's side ------------------------------------------------------------------------

async fn act(a: &RefAgent, job: &Job, content: Value, extra: Value) {
    let mut input = json!({"agentSessionId": job.session, "content": content});
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        input[k] = v;
    }
    let d = a.api.ok(ACTIVITY, json!({"i": input})).await;
    assert_eq!(d["agentActivityCreate"]["success"], true);
}

/// An elicitation with no signal: a plain question the agent waits on.
async fn ask(a: &RefAgent, job: &Job, body: &str) {
    act(a, job, json!({"type": "elicitation", "body": body}), json!({})).await;
}

/// The `auth` signal: ask the person to link their account with the vendor.
async fn ask_to_link(a: &RefAgent, job: &Job, body: &str, url: &str, provider: &str, user: &str) {
    act(a, job, json!({"type": "elicitation", "body": body}), json!({"signal": "auth", "signalMetadata": {"url": url, "providerName": provider, "userId": user}})).await;
}

/// A thought shown only until the next activity (the live thought stream).
async fn passing_thought(a: &RefAgent, job: &Job, body: &str) {
    act(a, job, json!({"type": "thought", "body": body}), json!({"ephemeral": true})).await;
}

async fn issue_update(a: &RefAgent, id: &str, input: Value) -> Value {
    a.api.gql("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success issue { id title description state { name } } } }", json!({"id": id, "i": input})).await
}

async fn issue_create(a: &RefAgent, input: Value) -> Value {
    let d = a.api.ok("mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success issue { id identifier title parent { id } delegate { id } } } }", json!({"i": input})).await;
    assert_eq!(d["issueCreate"]["success"], true);
    d["issueCreate"]["issue"].clone()
}

async fn attach(a: &RefAgent, issue: &str, url: &str, title: &str, subtitle: &str) -> Value {
    let d = a
        .api
        .ok("mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id url title subtitle } } }", json!({"i": {"issueId": issue, "url": url, "title": title, "subtitle": subtitle}}))
        .await;
    assert_eq!(d["attachmentCreate"]["success"], true);
    d["attachmentCreate"]["attachment"].clone()
}

async fn comment(a: &RefAgent, issue: &str, body: &str, parent: Option<&str>) -> String {
    let mut i = json!({"issueId": issue, "body": body});
    if let Some(p) = parent {
        i["parentId"] = json!(p);
    }
    let d = a.api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success comment { id } } }", json!({"i": i})).await;
    d["commentCreate"]["comment"]["id"].as_str().unwrap().to_string()
}

/// `documentCreate`: a page in a team, project or issue.
async fn document(a: &RefAgent, input: Value) -> Value {
    let d = a.api.ok("mutation($i: DocumentCreateInput!) { documentCreate(input: $i) { success document { id title url content issue { id } project { id } creator { id } } } }", json!({"i": input})).await;
    assert_eq!(d["documentCreate"]["success"], true);
    d["documentCreate"]["document"].clone()
}

/// `fileUpload` and a `PUT` to the presigned URL; returns the asset URL.
async fn upload(a: &RefAgent, bytes: &[u8], content_type: &str, filename: &str) -> String {
    let d = a
        .api
        .ok(
            "mutation($c: String!, $f: String!, $s: Int!) { fileUpload(contentType: $c, filename: $f, size: $s) { success uploadFile { uploadUrl assetUrl headers { key value } } } }",
            json!({"c": content_type, "f": filename, "s": bytes.len()}),
        )
        .await;
    let f = &d["fileUpload"]["uploadFile"];
    let mut put = a.api.http.put(f["uploadUrl"].as_str().unwrap()).body(bytes.to_vec());
    for h in f["headers"].as_array().unwrap() {
        put = put.header(h["key"].as_str().unwrap(), h["value"].as_str().unwrap());
    }
    assert_eq!(put.send().await.unwrap().status(), 200, "PUT of {filename}");
    f["assetUrl"].as_str().unwrap().to_string()
}

/// What the agent reads before it answers: the issue with its comments.
async fn read_with_comments(a: &RefAgent, issue: &str) -> Value {
    a.api.ok("query($id: String!) { issue(id: $id) { title description labels { nodes { name } } assignee { id name } comments { nodes { body user { name } } } } }", json!({"id": issue})).await["issue"].clone()
}

/// A session event the agent did not ask for (it starts one itself).
async fn start_on_issue(a: &RefAgent, issue: &str, identifier: &str) -> Job {
    let d = a.api.ok("mutation($i: AgentSessionCreateOnIssue!) { agentSessionCreateOnIssue(input: $i) { success agentSession { id } } }", json!({"i": {"issueId": issue}})).await;
    Job {
        session: d["agentSessionCreateOnIssue"]["agentSession"]["id"].as_str().unwrap().to_string(),
        issue_id: issue.to_string(),
        identifier: identifier.to_string(),
        source: "api".into(),
        prompt: String::new(),
        guidance: vec![],
        via: Delivery::Webhook,
    }
}

// ---- reading back ----------------------------------------------------------------------------

fn status(h: &Hub, job: &Job) -> String {
    h.session(&job.session)["status"].as_str().unwrap().to_string()
}

/// The root comment of the session's thread.
fn thread_of(h: &Hub, job: &Job) -> String {
    h.session(&job.session)["comment_id"].as_str().expect("the session has a thread").to_string()
}

/// `(author, body)` of the comments in a thread (root first), oldest first.
fn thread(h: &Hub, root: &str) -> Vec<(String, String)> {
    h.s.store.with_conn(|c| {
        let mut st = c.prepare("SELECT user_id, body FROM comments WHERE id = ?1 OR parent_id = ?1 ORDER BY created_at, rowid").unwrap();
        st.query_map([root], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
    })
}

/// The agent's replies in a thread.
fn replies_by(h: &Hub, root: &str, agent: &RefAgent) -> Vec<String> {
    thread(h, root).into_iter().filter(|(u, _)| u == &agent.user_id).map(|(_, b)| b).collect()
}

fn title_and_description(h: &Hub, issue: &str) -> (String, String) {
    h.s.store.with_conn(|c| c.query_row("SELECT title, COALESCE(description, '') FROM issues WHERE id = ?1", [issue], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap()
}

fn activities_of(h: &Hub, job: &Job, kind: &str) -> Vec<String> {
    h.activities(&job.session).into_iter().filter(|(k, _, _)| k == kind).map(|(_, b, _)| b).collect()
}

fn mention_md(agent: &RefAgent) -> String {
    format!("[@{}](tangent://user/{})", agent.name, agent.user_id)
}

/// A workspace admin uninstalls the agent (Settings › Applications).
async fn uninstall(h: &Hub, agent: &RefAgent) {
    let res = h.s.http.delete(format!("{}/api/agents/{}", h.s.base, agent.client_id)).bearer_auth(&h.s.token).send().await.unwrap();
    assert_eq!(res.status(), 200, "{}", body_json(res).await);
}

fn quiet_signatures(agent: &RefAgent) {
    assert_eq!(agent.bad_signatures.load(Ordering::SeqCst), 0, "every delivery verified");
}

// ---- scenarios -------------------------------------------------------------------------------

/// DIR-005 Sentry Agent: mentioned on an issue, Seer asks the person to link their Sentry
/// account, runs a root-cause analysis and posts it back with the Sentry issue linked; asked
/// for a fix in the thread, it opens one.
#[tokio::test]
async fn dir_005_sentry_seer_finds_the_root_cause_and_fixes_it() {
    let h = hub().await;
    let mut seer = h.install("Sentry", MENTIONABLE, Delivery::Webhook).await;
    let issue = h.issue("Checkout crashes on an empty cart", "Sentry: https://acme.sentry.io/issues/4511/ TypeError: reading 'total' of undefined");
    let root = h.mention(&issue, &seer, "what went wrong here?");
    let job = seer.next_job().await;
    assert_eq!(job.source, "mention");
    assert!(job.prompt.contains("what went wrong"), "{}", job.prompt);
    // Every person links their own Sentry account first.
    ask_to_link(&seer, &job, "Link your Sentry account so I can read this issue for you.", "https://sentry.example/linear/link?session=1", "Sentry", &h.s.admin).await;
    assert_eq!(status(&h, &job), "awaitingInput");
    // Ada links it on Sentry's side; the agent carries on by itself.
    seer.thought(&job, "Account linked. Reading Sentry issue 4511").await;
    assert_eq!(status(&h, &job), "active");
    seer.action(&job, "Started Seer run", "acme/web 4511", "root cause found").await;
    seer.link(&job, "Seer analysis", "https://acme.sentry.io/issues/4511/?seerDrawer=true").await;
    attach(&seer, &issue, "https://acme.sentry.io/issues/4511/", "TypeError: reading 'total' of undefined", "Sentry · 214 events · 38 users").await;
    seer.respond(&job, "Root cause: `CartSummary` reads `cart.total` before the cart has loaded, so an empty cart is `undefined`. Fix: default the cart to an empty one in `useCart`.").await;
    assert_eq!(status(&h, &job), "complete");
    let replies = replies_by(&h, &root, &seer);
    assert!(replies.iter().any(|r| r.starts_with("Root cause:")), "the analysis is Seer's reply in the mention's thread: {replies:?}");
    assert!(h.s.attachments(&issue).iter().any(|a| a["url"] == "https://acme.sentry.io/issues/4511/"), "the Sentry issue is linked");
    // A fix: Ada asks in the same thread, Seer opens a PR on the issue's branch.
    h.reply(&issue, &root, "Please open a fix.");
    let ev = seer.next_prompt().await;
    assert_eq!(ev["agentActivity"]["content"]["body"], "Please open a fix.");
    let pr = seer.open_pr(&job, false).await;
    seer.respond(&job, &format!("Opened a fix: {}", pr.url)).await;
    h.assert_pr_run(&seer, &job, &pr);
    assert_eq!(h.state_name(&issue), "Todo", "a mention does not move the issue");
}

/// DIR-007 ChatPRD: assigned an issue, it rewrites the title and description to a spec, adds
/// discipline sub-issues with done criteria, replies with what is missing, and refines on a
/// follow-up in the thread.
#[tokio::test]
async fn dir_007_chatprd_drafts_the_spec_and_sub_issues() {
    let h = hub().await;
    let mut prd = h.install("ChatPRD", BOTH, Delivery::Webhook).await;
    let issue = h.issue("export", "people keep asking for an export");
    h.assign(&issue, &prd);
    assert_eq!(h.delegate_of(&issue), (Some(h.s.admin.clone()), Some(prd.user_id.clone())), "Ada stays the assignee");
    let job = prd.next_job().await;
    assert_eq!(job.source, "delegation");
    assert!(job.prompt.contains("people keep asking"), "{}", job.prompt);
    prd.thought(&job, "Reviewing the request against the team's spec template").await;
    let spec = "## Problem\nPeople copy issues into spreadsheets by hand.\n\n## Proposal\nExport the current issue list as CSV.\n\n## Done when\n- The list's columns are exported in order\n- Filters apply to the export";
    let out = issue_update(&prd, &issue, json!({"title": "Export the issue list as CSV", "description": spec})).await;
    assert!(out.get("errors").is_none(), "{out}");
    prd.action(&job, "Rewrote the issue", "title and description", "spec template").await;
    let mut children = vec![];
    for (t, d) in [("Design: export entry point", "Done when: the menu item is placed and reviewed"), ("Engineering: CSV export", "Done when: a filtered list exports"), ("QA: export test plan", "Done when: the plan covers filters and columns")] {
        let c = issue_create(&prd, json!({"teamId": h.s.team, "title": t, "description": d, "parentId": issue})).await;
        assert_eq!(c["parent"]["id"], json!(issue));
        children.push(c);
    }
    prd.action(&job, "Created sub-issues", "design, engineering, QA", "3 sub-issues").await;
    prd.respond(&job, "Rewrote the issue as a spec and added three sub-issues.\n\nMissing: which columns are exported, and whether archived issues count.").await;
    assert_eq!(status(&h, &job), "complete");
    let root = thread_of(&h, &job);
    // Refine in the same thread.
    h.reply(&issue, &root, "Add a criterion for lists of 10k issues.");
    let ev = prd.next_prompt().await;
    assert!(ev["agentActivity"]["content"]["body"].as_str().unwrap().contains("10k"));
    issue_update(&prd, &issue, json!({"description": format!("{spec}\n- Exports of 10k issues finish within 5 s")})).await;
    prd.respond(&job, "Added the 10k criterion to Done when.").await;
    let (title, description) = title_and_description(&h, &issue);
    assert_eq!(title, "Export the issue list as CSV");
    assert!(description.contains("## Done when") && description.contains("10k issues"), "{description}");
    let subs: Vec<(String, String)> = h.s.store.with_conn(|c| c.prepare("SELECT title, creator_id FROM issues WHERE parent_id = ?1 ORDER BY number")?.query_map([&issue], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()).unwrap();
    assert_eq!(subs.len(), 3);
    assert!(subs.iter().all(|(_, by)| by == &prd.user_id), "ChatPRD filed the sub-issues: {subs:?}");
    assert_eq!(replies_by(&h, &root, &prd).len(), 2, "both answers are ChatPRD's replies in one thread");
    assert_eq!(h.delegate_of(&issue).0, Some(h.s.admin.clone()));
    quiet_signatures(&prd);
}

/// DIR-013 Minds: mentioned with an audience, it reads the issue and its comments, proposes a
/// study and waits for "run", then posts the verdict, attributed quotes and a link to the study.
/// It only reads the issue, and as a mention-only install it can't be delegated work.
#[tokio::test]
async fn dir_013_minds_runs_an_audience_study_on_request() {
    let h = hub().await;
    let mut minds = h.install("Minds", MENTIONABLE, Delivery::Webhook).await;
    let issue = h.issue("Raise the Plus plan to 12 EUR", "From 9 to 12 EUR per seat, with a yearly discount.");
    h.s.store.mutate(&h.s.sam, None, &[m("comments", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": issue, "body": "Worried about small teams."}))]).unwrap();
    let before = title_and_description(&h, &issue);
    let root = h.mention(&issue, &minds, "ask our 'German IKEA Shoppers' if this pricing change feels fair");
    let job = minds.next_job().await;
    let read = read_with_comments(&minds, &issue).await;
    assert!(read["comments"]["nodes"].as_array().unwrap().iter().any(|c| c["body"] == "Worried about small teams."), "it reads the comments: {read}");
    ask(&minds, &job, "Study plan: 12 personas from German IKEA Shoppers, 3 questions about the 12 EUR price. Reply run to start.").await;
    assert_eq!(status(&h, &job), "awaitingInput", "nothing runs before the go-ahead");
    h.reply(&issue, &root, "run");
    let ev = minds.next_prompt().await;
    assert_eq!(ev["agentActivity"]["content"]["body"], "run");
    minds.action(&job, "Asked the panel", "12 personas", "12 answers").await;
    let study = "https://minds.example/studies/st-88";
    minds.link(&job, "Full study", study).await;
    minds.respond(&job, &format!("Verdict: mostly fair (8 of 12).\n\n> \"Fine if the yearly plan stays cheaper.\" (Lena, 34, Hamburg)\n> \"Too much for two seats.\" (Jonas, 41, Köln)\n\nFull study: {study}")).await;
    assert_eq!(status(&h, &job), "complete");
    let last = replies_by(&h, &root, &minds).pop().unwrap();
    assert!(last.starts_with("Verdict:") && last.contains("(Lena, 34, Hamburg)") && last.contains(study), "{last}");
    assert_eq!(title_and_description(&h, &issue), before, "Minds only reads the issue");
    assert!(h.s.attachments(&issue).is_empty());
    let refused = h.s.store.mutate(&h.s.admin, None, &[m("issues", &issue, "update", json!({"delegate_id": minds.user_id}))]).unwrap_err();
    assert!(refused.message.contains("mentioned only"), "{}", refused.message);
    quiet_signatures(&minds);
}

/// DIR-016 Sanity Content Agent: assigned a content task (the person stays assignee, Sanity
/// becomes the delegate), it drafts in Sanity and asks before publishing; mentioned in an
/// issue's description, it answers in the issue.
#[tokio::test]
async fn dir_016_sanity_drafts_and_publishes_on_confirmation() {
    let h = hub().await;
    let mut sanity = h.install("Sanity", BOTH, Delivery::Webhook).await;
    let issue = h.issue("Update the pricing page copy", "New plan names: Starter, Team, Business.");
    h.assign(&issue, &sanity);
    assert_eq!(h.delegate_of(&issue), (Some(h.s.admin.clone()), Some(sanity.user_id.clone())), "ownership doesn't move");
    let job = sanity.next_job().await;
    sanity.thought(&job, "Finding the pricing page in the studio").await;
    sanity.action(&job, "Created draft", "pricing page", "drafts.pricing-page").await;
    sanity.link(&job, "Draft in Sanity Studio", "https://acme.sanity.studio/structure/page;drafts.pricing-page").await;
    sanity.ask(&job, "The draft is ready for review. Publish it?", &["Publish", "Keep as draft"]).await;
    assert_eq!(status(&h, &job), "awaitingInput", "publishing waits for a person");
    h.session_action(&job.session, "select", json!({"value": "Publish"})).await;
    let ev = sanity.next_prompt().await;
    assert_eq!(ev["agentActivity"]["content"]["body"], "Publish");
    sanity.action(&job, "Published", "pricing page", "revision 42").await;
    sanity.respond(&job, "Published the pricing page with the new plan names.").await;
    assert_eq!(status(&h, &job), "complete");
    let root = thread_of(&h, &job);
    let replies = replies_by(&h, &root, &sanity);
    assert!(replies.iter().any(|r| r.contains("Publish it?")) && replies.last().unwrap().starts_with("Published"), "{replies:?}");
    // A mention in another issue's description hands it one task.
    let other = h.issue("Content audit", "");
    h.s.native(&[m("issues", &other, "update", json!({"description": format!("{} find posts missing a description", mention_md(&sanity))}))]);
    let job2 = sanity.next_job().await;
    assert_eq!((job2.source.as_str(), job2.issue_id.as_str()), ("mention", other.as_str()));
    sanity.action(&job2, "Queried documents", "posts without a description", "3 found").await;
    sanity.respond(&job2, "Three posts have no description: Launch week, Pricing FAQ, Hiring.").await;
    assert_eq!(status(&h, &job2), "complete");
    assert!(h.comments_by(&other, &sanity.user_id).iter().any(|c| c.starts_with("Three posts")));
    assert_eq!(h.delegate_of(&issue).0, Some(h.s.admin.clone()), "the delegated issue stays in Ada's issues");
    quiet_signatures(&sanity);
}

/// DIR-017 TerraLab: mentioned (or delegated) with a location, it answers with figures, source
/// and license, a map and download links, without editing the issue; a reply adjusts the query.
#[tokio::test]
async fn dir_017_terralab_answers_with_location_data() {
    let h = hub().await;
    let mut terra = h.install("TerraLab", BOTH, Delivery::Webhook).await;
    let issue = h.issue("Site survey: Lyon warehouse", "Location 45.7640, 4.8357");
    let before = title_and_description(&h, &issue);
    let root = h.mention(&issue, &terra, "building footprints within 500 m, as GeoJSON");
    let job = terra.next_job().await;
    terra.action(&job, "Queried", "building footprints, 500 m around 45.7640, 4.8357", "312 buildings").await;
    let png = b"\x89PNG\r\n\x1a\n terralab map preview";
    let map = upload(&terra, png, "image/png", "lyon-500m.png").await;
    let geojson = "https://terralab.example/d/lyon-500m.geojson";
    terra.link(&job, "GeoJSON download", geojson).await;
    terra.respond(&job, &format!("312 buildings, median height 14 m.\n\n![Map of the 500 m radius]({map})\n\nSource: OpenStreetMap, license ODbL. Download: [GeoJSON]({geojson})")).await;
    let first = replies_by(&h, &root, &terra).pop().unwrap();
    assert!(first.contains("ODbL") && first.contains(geojson) && first.contains("![Map"), "{first}");
    // The map is a file in Tangent that teammates can open.
    let map_url = first.split("](").nth(1).unwrap().split(')').next().unwrap().to_string();
    let res = h.s.http.get(&map_url).bearer_auth(&h.s.token).send().await.unwrap();
    assert_eq!(res.status(), 200, "{map_url}");
    assert_eq!(res.bytes().await.unwrap().as_ref(), png);
    // Adjust in the thread.
    h.reply(&issue, &root, "Make it 1 km and CSV please");
    let ev = terra.next_prompt().await;
    assert!(ev["agentActivity"]["content"]["body"].as_str().unwrap().contains("1 km"));
    terra.action(&job, "Queried", "building footprints, 1 km", "1,204 buildings").await;
    terra.respond(&job, "1,204 buildings within 1 km. Download: [CSV](https://terralab.example/d/lyon-1km.csv)").await;
    assert_eq!(replies_by(&h, &root, &terra).len(), 2);
    assert_eq!(title_and_description(&h, &issue), before, "TerraLab never edits the issue");
    // Delegated: the title and description are the request.
    let elev = h.issue("Elevation around 45.0, 5.0", "Need an elevation profile, 2 km radius");
    h.delegate(&elev, &terra);
    let job2 = terra.next_job().await;
    assert!(job2.prompt.contains("Elevation around 45.0, 5.0"), "{}", job2.prompt);
    terra.respond(&job2, "Elevation 180 to 412 m. Source: Copernicus DEM. Download: [GeoTIFF](https://terralab.example/d/elev.tif)").await;
    assert_eq!(status(&h, &job2), "complete");
    quiet_signatures(&terra);
}

/// DIR-018 Coco by Cotera: @mentioned in an issue, it picks and chains its tools and delivers a
/// summary in the issue. It is installed to be mentioned, not assigned.
#[tokio::test]
async fn dir_018_coco_runs_tools_and_summarizes() {
    let h = hub().await;
    let mut coco = h.install("Coco", MENTIONABLE, Delivery::Webhook).await;
    let issue = h.issue("Prospect: Globex", "Inbound lead from the webinar.");
    let root = h.mention(&issue, &coco, "research Globex and summarize what customers say about them");
    let job = coco.next_job().await;
    coco.plan(&job, &[("Web search", "completed"), ("Review sentiment", "inProgress"), ("Summary", "pending")], None, None).await;
    coco.action(&job, "Web search", "Globex", "14 sources").await;
    coco.action(&job, "Review sentiment", "G2 and Trustpilot", "71% positive").await;
    coco.plan(&job, &[("Web search", "completed"), ("Review sentiment", "completed"), ("Summary", "completed")], None, None).await;
    coco.respond(&job, "Globex: 1,200 employees, logistics software. Reviews are 71% positive; complaints are about onboarding. Good fit for the Team plan.").await;
    assert_eq!(status(&h, &job), "complete");
    assert!(replies_by(&h, &root, &coco).iter().any(|r| r.starts_with("Globex:")));
    let entries = h.session(&job.session)["plan"]["entries"].clone();
    assert!(entries.as_array().unwrap().iter().all(|e| e["status"] == "completed"), "{entries}");
    assert!(h.s.store.mutate(&h.s.admin, None, &[m("issues", &issue, "update", json!({"assignee_id": coco.user_id}))]).is_err(), "Coco can't be assigned");
    quiet_signatures(&coco);
}

/// DIR-020 SpecStream: assigned (or mentioned), it restates the request with a price cap and
/// runs only after "yes"; any other reply is a revised request with a new price; it shows
/// progress with a link to the list, posts results each linked to its source, and a second
/// "yes" starts nothing.
#[tokio::test]
async fn dir_020_specstream_quotes_then_runs_once() {
    let h = hub().await;
    let mut spec = h.install("SpecStream", BOTH, Delivery::Webhook).await;
    let issue = h.issue("Find pricing pages of European project tools", "Plan names and monthly price per seat.");
    h.delegate(&issue, &spec);
    let job = spec.next_job().await;
    assert!(job.prompt.contains("European project tools") && job.prompt.contains("price per seat"), "the title and description are the request: {}", job.prompt);
    ask(&spec, &job, "I'll find project tools based in Europe and read each plan's monthly price per seat. Up to 40 results, at most 4.00 EUR. Reply yes to start.").await;
    assert_eq!(status(&h, &job), "awaitingInput");
    let root = thread_of(&h, &job);
    // A reply other than yes revises the request.
    h.reply(&issue, &root, "Only tools with a free plan");
    let ev = spec.next_prompt().await;
    assert_ne!(ev["agentActivity"]["content"]["body"], "yes");
    ask(&spec, &job, "Revised: European project tools with a free plan. Up to 25 results, at most 2.50 EUR. Reply yes to start.").await;
    h.reply(&issue, &root, "yes");
    let ev = spec.next_prompt().await;
    assert_eq!(ev["agentActivity"]["content"]["body"], "yes");
    let list = "https://specstream.example/lists/l-17";
    spec.action(&job, "Started run", "European project tools with a free plan", "run r-17").await;
    spec.link(&job, "Results list", list).await;
    spec.action(&job, "Found results", "r-17", "9 so far").await;
    spec.respond(&job, &format!("Found 12 tools.\n\n- Tool A: 8 EUR ([source](https://a.example/pricing))\n- Tool B: 6 EUR ([source](https://b.example/pricing))\n\nFull list: {list}")).await;
    assert_eq!(status(&h, &job), "complete");
    // A second yes never starts a second run.
    h.reply(&issue, &root, "yes");
    spec.next_prompt().await;
    spec.respond(&job, "That request already ran; nothing new was started.").await;
    let started = h.activities(&job.session).into_iter().filter(|(k, b, _)| k == "action" && b == "Started run").count();
    assert_eq!(started, 1, "one run");
    let prompts = activities_of(&h, &job, "prompt");
    assert_eq!(prompts, vec!["Only tools with a free plan", "yes", "yes"]);
    let last = replies_by(&h, &root, &spec);
    assert!(last.iter().any(|r| r.contains("([source](https://a.example/pricing))")), "every value links its source: {last:?}");
    assert_eq!(h.session(&job.session)["external_links"][0]["url"], list);
    quiet_signatures(&spec);
}

/// DIR-023 Camber: in the teams an admin approved, delegate or mention it with a data question;
/// it links its Camber Session, posts progress and a completion notice, and continues the same
/// session on a follow-up. Outside its teams it can't be delegated or reached by a mention.
#[tokio::test]
async fn dir_023_camber_runs_analysis_in_approved_teams() {
    let h = hub().await;
    let mut camber = h.install("Camber", BOTH, Delivery::Webhook).await;
    let (ops, _) = tangent_server::seed::create_team(&h.s.store, &h.s.admin, "OPS", "Operations", "#111").unwrap();
    let outside = uuid::Uuid::new_v4().to_string();
    h.s.native(&[m("issues", &outside, "create", json!({"team_id": ops, "title": "Churn by region"}))]);
    let refused = h.s.store.mutate(&h.s.admin, None, &[m("issues", &outside, "update", json!({"delegate_id": camber.user_id}))]).unwrap_err();
    assert!(refused.message.contains("can't work in this team"), "{}", refused.message);
    h.mention(&outside, &camber, "churn by region?");
    assert!(h.sessions_on(&outside).is_empty(), "no session outside the approved teams");

    let issue = h.issue("Weekly active teams by plan", "Last 8 weeks, split by plan.");
    h.delegate(&issue, &camber);
    let job = camber.next_job().await;
    let session_url = "https://app.camber.example/sessions/cs-301";
    camber.link(&job, "Camber Session", session_url).await;
    camber.thought(&job, "Planning the query: weekly active teams, 8 weeks, by plan").await;
    camber.action(&job, "Ran query", "warehouse.events", "8 weeks × 3 plans").await;
    camber.respond(&job, "Done: weekly active teams grew 12% over 8 weeks; Business grew fastest. Full analysis in the Camber Session.").await;
    assert_eq!(status(&h, &job), "complete");
    let root = thread_of(&h, &job);
    h.reply(&issue, &root, "Only the Team plan, compare with the 8 weeks before");
    camber.next_prompt().await;
    camber.link(&job, "Camber Session", session_url).await;
    camber.action(&job, "Ran query", "warehouse.events", "Team plan, 16 weeks").await;
    camber.respond(&job, "Done: Team plan active teams are up 9% on the 8 weeks before.").await;
    let links = h.session(&job.session)["external_links"].as_array().unwrap().clone();
    assert_eq!(links.len(), 1, "the same session stays linked: {links:?}");
    assert_eq!(links[0]["label"], "Camber Session");
    assert_eq!(replies_by(&h, &root, &camber).iter().filter(|r| r.starts_with("Done:")).count(), 2);
    quiet_signatures(&camber);
}

/// DIR-024 POD Benchmark: assigned or mentioned with a product, it answers with the cheapest
/// supplier first and every supplier's price, sets the comparison as the session's link,
/// compares again on a follow-up, asks which product when a link is ambiguous, and removing
/// the app revokes its access.
#[tokio::test]
async fn dir_024_pod_benchmark_compares_supplier_prices() {
    let h = hub().await;
    let mut pod = h.install("POD Benchmark", BOTH, Delivery::Webhook).await;
    let issue = h.issue("Cheapest supplier for our tee", "Gildan 5000 black M to Germany");
    h.assign(&issue, &pod);
    let job = pod.next_job().await;
    assert!(job.prompt.contains("Gildan 5000"), "{}", job.prompt);
    pod.action(&job, "Matched product", "Gildan 5000 · Black · M · DE", "10 suppliers").await;
    let cmp = "https://podbenchmark.com/compare/gildan-5000?color=black&size=m&to=de";
    let set = pod.api.ok("mutation($id: String!, $i: AgentSessionUpdateInput!) { agentSessionUpdate(id: $id, input: $i) { success } }", json!({"id": job.session, "i": {"externalUrls": [{"label": "Full comparison", "url": cmp}]}})).await;
    assert_eq!(set["agentSessionUpdate"]["success"], true);
    pod.respond(&job, &format!("Cheapest: Printful, 12.40 EUR + 4.99 EUR shipping, 3–5 days.\n\n- Printify: +0.80 EUR\n- Gelato: no price (not counted)\n\nPrices checked 2026-12-10 09:00 UTC. Full comparison: {cmp}")).await;
    let root = thread_of(&h, &job);
    h.reply(&issue, &root, "size L");
    pod.next_prompt().await;
    let cmp_l = cmp.replace("size=m", "size=l");
    pod.api.ok("mutation($id: String!, $i: AgentSessionUpdateInput!) { agentSessionUpdate(id: $id, input: $i) { success } }", json!({"id": job.session, "i": {"externalUrls": [{"label": "Full comparison", "url": cmp_l}]}})).await;
    pod.respond(&job, &format!("Cheapest for L: Printful, 13.10 EUR + 4.99 EUR shipping. Full comparison: {cmp_l}")).await;
    let links = h.session(&job.session)["external_links"].clone();
    assert_eq!(links, json!([{"label": "Full comparison", "url": cmp_l}]), "the session links the latest comparison");
    assert!(replies_by(&h, &root, &pod)[0].starts_with("Cheapest: Printful"));
    // An ambiguous product link: it asks which one.
    let other = h.issue("Hoodie pricing", "");
    h.mention(&other, &pod, "https://supplier.example/bella-canvas-3001 to UK");
    let job2 = pod.next_job().await;
    pod.ask(&job2, "That link matches two products. Which one?", &["Bella+Canvas 3001", "Bella+Canvas 3001CVC"]).await;
    h.session_action(&job2.session, "select", json!({"value": "Bella+Canvas 3001CVC"})).await;
    let ev = pod.next_prompt().await;
    assert_eq!(ev["agentActivity"]["content"]["body"], "Bella+Canvas 3001CVC");
    pod.respond(&job2, "Cheapest for Bella+Canvas 3001CVC to the UK: Prodigi, 9.20 GBP + 3.50 GBP shipping.").await;
    assert_eq!(status(&h, &job2), "complete");
    // Removing the app deletes its access and its delegation.
    uninstall(&h, &pod).await;
    let after = pod.api.gql("{ viewer { id } }", json!({})).await;
    assert!(after.get("errors").is_some() || after.is_null(), "the token no longer works: {after}");
    assert_eq!(h.delegate_of(&issue), (Some(h.s.admin.clone()), None));
    quiet_signatures(&pod);
}

/// DIR-025 Pixelesq: picked from the assignee menu (the person stays owner), it reads the brief,
/// starts the issue, shares its plan and progress, updates the issue with a preview link, and
/// iterates on a comment.
#[tokio::test]
async fn dir_025_pixelesq_builds_a_preview_and_iterates() {
    let h = hub().await;
    let mut px = h.install("Pixelesq", BOTH, Delivery::Webhook).await;
    let issue = h.issue("Add a pricing FAQ to the website", "Brief: https://docs.example/faq-brief. Six questions, under the plans table.");
    h.assign(&issue, &px);
    let job = px.next_job().await;
    assert!(job.prompt.contains("faq-brief"));
    px.thought(&job, "Reading the brief and the current pricing page").await;
    assert_eq!(px.begin(&job).await, "In Progress");
    px.plan(&job, &[("Write the questions", "completed"), ("Design the section", "inProgress"), ("Deploy a preview", "pending")], Some("Pricing FAQ"), None).await;
    px.action(&job, "Wrote copy", "6 questions", "approved tone").await;
    px.action(&job, "Built section", "pricing page", "FAQ accordion under the plans table").await;
    let preview = "https://preview.pixelesq.example/acme/pricing-faq-1";
    px.link(&job, "Preview", preview).await;
    attach(&px, &issue, preview, "Preview: pricing FAQ", "Pixelesq · version 1").await;
    px.plan(&job, &[("Write the questions", "completed"), ("Design the section", "completed"), ("Deploy a preview", "completed")], None, None).await;
    px.respond(&job, &format!("The FAQ section is live on the preview: {preview}")).await;
    let root = thread_of(&h, &job);
    h.reply(&issue, &root, "Make the headings shorter");
    let ev = px.next_prompt().await;
    assert_eq!(ev["agentActivity"]["content"]["body"], "Make the headings shorter");
    px.action(&job, "Updated section", "headings", "6 headings shortened").await;
    attach(&px, &issue, preview, "Preview: pricing FAQ", "Pixelesq · version 2").await;
    px.respond(&job, "Shortened the headings; the preview is updated.").await;
    assert_eq!(status(&h, &job), "complete");
    assert_eq!(h.delegate_of(&issue), (Some(h.s.admin.clone()), Some(px.user_id.clone())), "the person stays the owner");
    assert_eq!(h.state_name(&issue), "In Progress");
    let previews: Vec<Value> = h.s.attachments(&issue).into_iter().filter(|a| a["url"] == preview).collect();
    assert_eq!(previews.len(), 1, "one preview attachment, updated in place");
    assert_eq!(previews[0]["subtitle"], "Pixelesq · version 2");
    assert_eq!(replies_by(&h, &root, &px).len(), 2);
    quiet_signatures(&px);
}

/// DIR-026 TierZero: assigned a ticket it routes to the runbook for its label (a mention with no
/// matching runbook gets a general session), investigates and answers with findings and a
/// patch, linking the full conversation.
#[tokio::test]
async fn dir_026_tierzero_debugs_by_runbook() {
    let h = hub().await;
    let mut tz = h.install("TierZero", BOTH, Delivery::Webhook).await;
    let bug = h.issue("500s on /api/checkout", "Since 09:40 UTC.");
    h.s.native(&[m("issues", &bug, "update", json!({"label_ids": ["bug"]}))]);
    h.assign(&bug, &tz);
    let job = tz.next_job().await;
    let read = read_with_comments(&tz, &bug).await;
    let labels: Vec<&str> = read["labels"]["nodes"].as_array().unwrap().iter().filter_map(|l| l["name"].as_str()).collect();
    let runbook = if labels.contains(&"Bug") { "Bug runbook" } else { "general" };
    assert_eq!(runbook, "Bug runbook");
    tz.action(&job, "Routed", runbook, "label Bug").await;
    tz.action(&job, "Queried logs", "checkout-api 09:30–10:00", "NullPointer in CouponService.apply").await;
    tz.action(&job, "Read code", "CouponService.java", "expired coupons return null").await;
    tz.link(&job, "TierZero conversation", "https://app.tierzero.example/c/7781").await;
    tz.respond(&job, "Finding: expired coupons make `CouponService.apply` return null.\n\nPatch:\n```diff\n- return coupon.discount();\n+ return coupon == null ? Discount.NONE : coupon.discount();\n```").await;
    assert_eq!(status(&h, &job), "complete");
    let reply = h.comments_by(&bug, &tz.user_id).pop().unwrap();
    assert!(reply.contains("```diff"), "{reply}");
    // No runbook matches a mention on an unlabeled issue: a general session.
    let q = h.issue("Is the queue backed up?", "");
    h.mention(&q, &tz, "check the job queue");
    let job2 = tz.next_job().await;
    let read = read_with_comments(&tz, &q).await;
    assert!(read["labels"]["nodes"].as_array().unwrap().is_empty());
    tz.action(&job2, "Routed", "general", "no runbook matched").await;
    tz.respond(&job2, "The queue is healthy: 12 jobs waiting, oldest 4 s.").await;
    for j in [&job, &job2] {
        assert!(h.activities(&j.session).iter().any(|(k, b, _)| k == "action" && b == "Routed"), "each session says where it was routed");
        assert_eq!(status(&h, j), "complete");
    }
    quiet_signatures(&tz);
}

/// DIR-027 Reflag: mentioned on an issue, it creates a feature flag named for the work, then
/// changes who has access on request, and shares access changes as comments on the issue.
#[tokio::test]
async fn dir_027_reflag_creates_and_maintains_flags() {
    let h = hub().await;
    let mut rf = h.install("Reflag", MENTIONABLE, Delivery::Webhook).await;
    let issue = h.issue("New onboarding checklist", "Behind a flag until it is tested.");
    let root = h.mention(&issue, &rf, "create a feature flag for this");
    let job = rf.next_job().await;
    rf.action(&job, "Created flag", "onboarding-checklist", "off for everyone").await;
    rf.link(&job, "Flag onboarding-checklist", "https://app.reflag.example/acme/flags/onboarding-checklist").await;
    rf.respond(&job, "Created the flag `onboarding-checklist`, off for everyone.").await;
    let root2 = h.mention(&issue, &rf, "give Acme access to this feature");
    let job2 = rf.next_job().await;
    assert_ne!(job.session, job2.session, "a new mention is a new session");
    rf.action(&job2, "Updated access", "onboarding-checklist", "Acme: on").await;
    rf.respond(&job2, "Acme now has `onboarding-checklist`.").await;
    // Access changes made in Reflag are shared on the issue.
    let note = comment(&rf, &issue, "Access changed in Reflag: `onboarding-checklist` is on for Acme and Globex (by Ada Admin).", None).await;
    assert!(replies_by(&h, &root, &rf).iter().any(|r| r.contains("Created the flag")));
    assert!(replies_by(&h, &root2, &rf).iter().any(|r| r.contains("Acme now has")));
    let shared = thread(&h, &note);
    assert_eq!(shared[0].0, rf.user_id, "the access note is Reflag's comment");
    assert_eq!((status(&h, &job), status(&h, &job2)), ("complete".to_string(), "complete".to_string()));
    quiet_signatures(&rf);
}

/// DIR-028 Stilla: mentioned, it brings meeting context into the issue, breaks the work into
/// sub-issues, and drafts a PR; from recorded meetings it files and updates issues itself.
#[tokio::test]
async fn dir_028_stilla_brings_meeting_context_and_drafts_code() {
    let h = hub().await;
    let mut st = h.install("Stilla", MENTIONABLE, Delivery::Webhook).await;
    let issue = h.issue("Offline mode for the mobile app", "Read and edit issues without a connection.");
    h.mention(&issue, &st, "when did we last discuss this and what did we decide?");
    let job = st.next_job().await;
    st.action(&job, "Searched meetings", "offline mode", "Product sync, 2026-12-03").await;
    st.respond(&job, "Last discussed in the Product sync on 2026-12-03: ship read-only offline first, editing in Q2.").await;
    h.mention(&issue, &st, "break this down");
    let job2 = st.next_job().await;
    for t in ["Cache issues for offline reading", "Queue edits made offline"] {
        issue_create(&st, json!({"teamId": h.s.team, "title": t, "parentId": issue})).await;
    }
    st.respond(&job2, "Added two sub-issues: offline reading, then queued edits.").await;
    h.mention(&issue, &st, "draft a pull request for the reading part");
    let job3 = st.next_job().await;
    st.thought(&job3, "Using the 2026-12-03 decision: read-only first").await;
    let pr = st.open_pr(&job3, true).await;
    st.respond(&job3, &format!("Drafted {}", pr.url)).await;
    h.assert_pr_run(&st, &job3, &pr);
    assert_eq!(h.pr_meta(&issue, &pr.url)["state"], "draft");
    // From a recorded meeting, with no mention: a new issue and an update to this one.
    let filed = issue_create(&st, json!({"teamId": h.s.team, "title": "Decision: sync conflicts keep both versions", "description": "From Design review, 2026-12-09."})).await;
    issue_update(&st, &issue, json!({"description": "Read and edit issues without a connection.\n\nDecided 2026-12-09: conflicts keep both versions."})).await;
    let creator: String = h.s.store.with_conn(|c| c.query_row("SELECT creator_id FROM issues WHERE id = ?1", [filed["id"].as_str().unwrap()], |r| r.get(0))).unwrap();
    assert_eq!(creator, st.user_id);
    assert!(title_and_description(&h, &issue).1.contains("conflicts keep both versions"));
    let subs: i64 = h.s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issues WHERE parent_id = ?1", [&issue], |r| r.get(0))).unwrap();
    assert_eq!(subs, 2);
    assert_eq!(h.sessions_on(&issue).len(), 3, "one session per mention");
    quiet_signatures(&st);
}

/// DIR-029 Panaptico: it files an issue per exposed instance with a vulnerability page on each;
/// delegated one, it makes the infrastructure change, records it in a change-record page on
/// the issue, and resolves the issue.
#[tokio::test]
async fn dir_029_panaptico_changes_infrastructure_and_records_it() {
    let h = hub().await;
    let mut pan = h.install("Panaptico", BOTH, Delivery::Webhook).await;
    let mut filed = vec![];
    for (inst, cve) in [("i-0a1f", "CVE-2024-6387 (OpenSSH)"), ("i-0b2e", "CVE-2023-38408 (ssh-agent)")] {
        let i = issue_create(&pan, json!({"teamId": h.s.team, "title": format!("EC2 {inst} is exposed to the internet"), "description": format!("Port 22 open to 0.0.0.0/0. Image affected by {cve}.")})).await;
        let doc = document(&pan, json!({"title": format!("Vulnerabilities: {inst}"), "content": format!("## Exposure\nPort 22 to the internet.\n\n## Risks\n{cve}"), "issueId": i["id"]})).await;
        assert_eq!(doc["issue"]["id"], i["id"]);
        assert_eq!(doc["creator"]["id"], json!(pan.user_id));
        filed.push(i);
    }
    let issue = filed[0]["id"].as_str().unwrap().to_string();
    h.delegate(&issue, &pan);
    let job = pan.next_job().await;
    assert_eq!(job.issue_id, issue);
    assert_eq!(pan.begin(&job).await, "In Progress");
    pan.plan(&job, &[("Close port 22 to the internet", "inProgress"), ("Record the change", "pending")], None, None).await;
    pan.action(&job, "Updated security group", "sg-0c4d", "removed 0.0.0.0/0 on port 22").await;
    let record = document(&pan, json!({"title": "Change record: close SSH on i-0a1f", "content": "sg-0c4d: removed ingress 0.0.0.0/0:22. Bastion access kept.", "issueId": issue})).await;
    pan.plan(&job, &[("Close port 22 to the internet", "completed"), ("Record the change", "completed")], None, None).await;
    let issue_read = pan.read_issue(&issue).await;
    let done = issue_read["team"]["states"]["nodes"].as_array().unwrap().iter().find(|s| s["type"] == "completed").unwrap()["id"].clone();
    let out = issue_update(&pan, &issue, json!({"stateId": done})).await;
    assert!(out.get("errors").is_none(), "{out}");
    pan.respond(&job, &format!("Closed port 22 to the internet on i-0a1f. Change record: {}", record["url"].as_str().unwrap())).await;
    assert_eq!(status(&h, &job), "complete");
    assert_eq!(h.state_name(&issue), "Done");
    let pages: Vec<(String, String)> = h.s.store.with_conn(|c| c.prepare("SELECT title, creator_id FROM documents WHERE issue_id = ?1 ORDER BY created_at, rowid")?.query_map([&issue], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()).unwrap();
    assert_eq!(pages.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), vec!["Vulnerabilities: i-0a1f", "Change record: close SSH on i-0a1f"]);
    assert!(pages.iter().all(|(_, by)| by == &pan.user_id));
    // Ada reads the change record through the API like any page on the issue.
    let ada = crate::kit::ApiKeyClient { http: h.s.http.clone(), url: format!("{}/graphql", h.s.base), auth: h.s.key.clone() };
    let d = ada.ok("query($id: String!) { document(id: $id) { title content issue { identifier } } }", json!({"id": record["id"]})).await;
    assert_eq!(d["document"]["issue"]["identifier"], filed[0]["identifier"]);
    quiet_signatures(&pan);
}

/// DIR-032 Solo: tagged on an issue, it reads the thread, searches the codebase and docs, and
/// replies with the answer for a person to review.
#[tokio::test]
async fn dir_032_solo_answers_codebase_questions() {
    let h = hub().await;
    let mut solo = h.install("Solo", MENTIONABLE, Delivery::Webhook).await;
    let issue = h.issue("Do guests get SSO?", "A customer asks whether guests can use their SSO.");
    h.s.store.mutate(&h.s.sam, None, &[m("comments", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": issue, "body": "I think guests use email codes."}))]).unwrap();
    let before = title_and_description(&h, &issue);
    let root = h.mention(&issue, &solo, "how does guest sign-in work today?");
    let job = solo.next_job().await;
    let read = read_with_comments(&solo, &issue).await;
    assert_eq!(read["comments"]["nodes"].as_array().unwrap().len(), 2, "the whole conversation");
    passing_thought(&solo, &job, "Searching the codebase and docs").await;
    solo.action(&job, "Searched", "guest sign-in", "auth/guest.rs, docs/sso.md").await;
    solo.respond(&job, "Guests sign in with one-time email codes (`auth/guest.rs`); SSO applies to members only (`docs/sso.md`). Sam is right.").await;
    assert_eq!(status(&h, &job), "complete");
    assert!(replies_by(&h, &root, &solo).iter().any(|r| r.contains("auth/guest.rs")));
    assert_eq!(title_and_description(&h, &issue), before);
    let ephemeral: i64 = h.s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM agent_activities WHERE session_id = ?1 AND ephemeral = 1", [&job.session], |r| r.get(0))).unwrap();
    assert_eq!(ephemeral, 1);
    quiet_signatures(&solo);
}

/// DIR-034 CellCog: assigned or mentioned, a session starts within seconds; it streams thoughts,
/// asks in the session when unclear and waits, and replies with the artifacts as links.
/// Disconnecting it ends any session still running with an error.
#[tokio::test]
async fn dir_034_cellcog_delivers_artifacts_as_links() {
    let h = hub().await;
    let mut cc = h.install("CellCog", BOTH, Delivery::Webhook).await;
    let issue = h.issue("Competitive deck for Q1", "Ten slides for the board.");
    let t0 = std::time::Instant::now();
    h.assign(&issue, &cc);
    let job = cc.next_job().await;
    assert!(t0.elapsed() < std::time::Duration::from_secs(5), "the session starts within seconds");
    passing_thought(&cc, &job, "Outlining ten slides").await;
    passing_thought(&cc, &job, "Collecting public numbers").await;
    ask(&cc, &job, "Which competitors should the deck cover?").await;
    assert_eq!(status(&h, &job), "awaitingInput");
    let root = thread_of(&h, &job);
    h.reply(&issue, &root, "Acme and Globex");
    cc.next_prompt().await;
    cc.action(&job, "Generated slides", "10 slides", "deck ready").await;
    let deck = "https://cellcog.example/a/deck-q1";
    cc.link(&job, "Q1 competitive deck", deck).await;
    cc.respond(&job, &format!("Here is the deck: [Q1 competitive deck]({deck}), plus the chart: [market share](https://cellcog.example/a/chart-q1)")).await;
    assert_eq!(status(&h, &job), "complete");
    assert!(replies_by(&h, &root, &cc).last().unwrap().contains(deck));
    // A task still running when CellCog is disconnected ends with an error.
    let other = h.issue("Explainer video", "");
    h.mention(&other, &cc, "make a 30 s explainer");
    let job2 = cc.next_job().await;
    cc.thought(&job2, "Writing the script").await;
    uninstall(&h, &cc).await;
    let row = h.session(&job2.session);
    assert_eq!(row["status"], "stale", "{row}");
    assert!(row["ended_at"].is_string());
    assert!(activities_of(&h, &job2, "error").iter().any(|e| e.contains("uninstalled")));
    assert_eq!(status(&h, &job), "complete", "finished work stays");
    quiet_signatures(&cc);
}

/// DIR-036 Testifly: it follows issue changes; when an issue moves to the review state it starts
/// a session itself, generates and runs end-to-end tests, heals a selector, and says which tests
/// to update or add; the project gets the run summary.
#[tokio::test]
async fn dir_036_testifly_tests_issues_ready_for_review() {
    let h = hub().await;
    let mut tf = h.install("Testifly", BOTH, Delivery::Webhook).await;
    h.s.native(&[m("projects", "checkout", "create", json!({"name": "Checkout revamp", "status": "started", "team_ids": [h.s.team], "lead_id": h.s.admin}))]);
    let issue = h.issue_in_state("Apply coupon at checkout", "Coupon field under the order total.", Some("started"));
    h.s.native(&[m("issues", &issue, "update", json!({"project_id": "checkout"}))]);
    let review: String = h.s.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND name = 'In Review'", [&h.s.team], |r| r.get(0))).unwrap();
    h.s.native(&[m("issues", &issue, "update", json!({"state_id": review}))]);
    let ev = tf
        .next_event(|e| e["type"] == "Issue" && e["action"] == "update" && e["data"]["id"] == json!(issue) && e["updatedFrom"].get("stateId").is_some() && e["data"]["stateId"] == json!(review))
        .await;
    assert_eq!(ev["data"]["id"], json!(issue));
    let read = tf.read_issue(&issue).await;
    let job = start_on_issue(&tf, &issue, read["identifier"].as_str().unwrap()).await;
    assert_eq!(h.session(&job.session)["source"], "api");
    tf.thought(&job, "Reviewing the change for test impact").await;
    tf.action(&job, "Generated test", "coupon.spec.ts", "3 steps").await;
    tf.action(&job, "Ran tests", "Chrome, Safari, Firefox", "2 passed, 1 failed").await;
    tf.action(&job, "Healed selector", "#coupon-input", "now [name=coupon]").await;
    tf.link(&job, "Test run", "https://app.testifly.example/runs/552").await;
    tf.respond(&job, "Created `coupon.spec.ts` (passes in all browsers after healing a selector). Update `checkout.spec.ts`: it still expects the old total.").await;
    assert_eq!(status(&h, &job), "complete");
    let d = tf.api.gql("mutation($i: ProjectUpdateCreateInput!) { projectUpdateCreate(input: $i) { success } }", json!({"i": {"projectId": "checkout", "body": "End-to-end: 14 of 15 tests pass. `checkout.spec.ts` needs an update.", "health": "atRisk"}})).await;
    assert_eq!(d["data"]["projectUpdateCreate"]["success"], true, "{d}");
    let by: String = h.s.store.with_conn(|c| c.query_row("SELECT user_id FROM project_updates WHERE project_id = 'checkout'", [], |r| r.get(0))).unwrap();
    assert_eq!(by, tf.user_id);
    assert_eq!(h.state_name(&issue), "In Review", "Testifly leaves the state to people");
    quiet_signatures(&tf);
}

/// DIR-037 Dash0: mentioned in an issue or comment, it reads the issue, queries telemetry and
/// replies in the same thread with a deep link to the full session. Its access is read-only:
/// it can't create issues, change state or reassign.
#[tokio::test]
async fn dir_037_dash0_answers_health_questions_read_only() {
    let h = hub().await;
    let mut d0 = h.install("Dash0", "read,comments:create,app:mentionable", Delivery::Webhook).await;
    let issue = h.issue("Checkout feels slow", "Customers report slow checkout since this morning.");
    let root = h.mention(&issue, &d0, "what's happening with checkout latency?");
    let job = d0.next_job().await;
    assert!(job.prompt.contains("checkout latency"));
    d0.action(&job, "Queried telemetry", "p95 latency, checkout-api, last 6 h", "1.8 s (usually 300 ms) since 07:10 UTC").await;
    let deep = "https://app.dash0.example/agent0/sessions/a0-19?org=acme&dataset=prod&from=2026-12-10T04:00Z&to=2026-12-10T10:00Z";
    d0.respond(&job, &format!("checkout-api p95 latency is 1.8 s since 07:10 UTC (usually 300 ms), after deploy 4f2a. Full session: {deep}")).await;
    assert_eq!(status(&h, &job), "complete");
    let reply = replies_by(&h, &root, &d0).pop().unwrap();
    assert!(reply.contains(deep), "the reply keeps the deep link: {reply}");
    // Read-only: no state change, no reassignment, no new issues.
    let done: String = h.s.state("completed");
    let refused = issue_update(&d0, &issue, json!({"stateId": done})).await;
    assert!(refused.get("errors").is_some(), "{refused}");
    let refused = issue_update(&d0, &issue, json!({"assigneeId": h.s.sam})).await;
    assert!(refused.get("errors").is_some(), "{refused}");
    let refused = d0.api.gql("mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success } }", json!({"i": {"teamId": h.s.team, "title": "x"}})).await;
    assert!(refused.get("errors").is_some(), "{refused}");
    assert_eq!(h.state_name(&issue), "Todo");
    assert_eq!(h.delegate_of(&issue), (None, None));
    quiet_signatures(&d0);
}

/// DIR-039 Jellyfish Agent: when an issue moves to Done it asks the assignee about the
/// experience, sorts the answer into a theme, files an actionable follow-up delegated to a
/// coding agent, and keeps a weekly summary page in the project.
#[tokio::test]
async fn dir_039_jellyfish_gathers_developer_experience_feedback() {
    let h = hub().await;
    let mut jf = h.install("Jellyfish Agent", BOTH, Delivery::Webhook).await;
    let mut codex = h.install("Codex", "read,write,app:assignable", Delivery::Webhook).await;
    h.s.native(&[m("projects", "platform", "create", json!({"name": "Platform", "status": "started", "team_ids": [h.s.team], "lead_id": h.s.admin}))]);
    let issue = h.issue_in_state("Sign webhook payloads", "HMAC-SHA256 over the body.", Some("started"));
    h.s.native(&[m("issues", &issue, "update", json!({"assignee_id": h.s.sam, "project_id": "platform"}))]);
    let done = h.s.state("completed");
    h.s.store.mutate(&h.s.sam, None, &[m("issues", &issue, "update", json!({"state_id": done}))]).unwrap();
    jf.next_event(|e| e["type"] == "Issue" && e["data"]["id"] == json!(issue) && e["data"]["stateId"] == json!(done)).await;
    let read = read_with_comments(&jf, &issue).await;
    assert_eq!(read["assignee"]["id"], json!(h.s.sam));
    let ask_id = comment(&jf, &issue, &format!("[@Sam Lee](tangent://user/{}) how was working on this one? Anything that slowed you down?", h.s.sam), None).await;
    let answer = uuid::Uuid::new_v4().to_string();
    h.s.store.mutate(&h.s.sam, None, &[m("comments", &answer, "create", json!({"issue_id": issue, "parent_id": ask_id, "body": "The local webhook setup isn't documented; I lost an hour."}))]).unwrap();
    let ev = jf.next_event(|e| e["type"] == "Comment" && e["action"] == "create" && e["data"]["parentId"] == json!(ask_id)).await;
    assert!(ev["data"]["body"].as_str().unwrap().contains("isn't documented"));
    comment(&jf, &issue, "Thanks. Filed under Documentation.", Some(&ask_id)).await;
    // Actionable: a follow-up issue, delegated to the coding agent.
    let follow = issue_create(&jf, json!({"teamId": h.s.team, "title": "Docs: local webhook setup", "description": "From developer feedback on the signed webhooks work.", "delegateId": codex.user_id})).await;
    assert_eq!(follow["delegate"]["id"], json!(codex.user_id));
    let job = codex.next_job().await;
    assert_eq!((job.source.as_str(), job.issue_id.as_str()), ("delegation", follow["id"].as_str().unwrap()), "the coding agent got the follow-up");
    // The weekly summary is a page in the project.
    let page = document(&jf, json!({"title": "Developer experience: week 50", "content": "## Themes\n- Documentation: 1 (local webhook setup)", "projectId": "platform"})).await;
    assert_eq!(page["project"]["id"], "platform");
    let comments = h.comments_by(&issue, &jf.user_id);
    assert_eq!(comments.len(), 2, "{comments:?}");
    assert!(h.sessions_on(&issue).is_empty(), "feedback is plain comments, not a session");
    quiet_signatures(&jf);
    quiet_signatures(&codex);
}

/// Wave 21 fix: removing an agent as delegate dismisses its open delegation sessions on the
/// issue even when an app makes the change, as when a person does: an agent that hands the
/// issue on (A to B) leaves no open session for A, and one that clears its own delegation
/// leaves none for itself.
#[tokio::test]
async fn app_redelegation_dismisses_the_old_delegates_sessions() {
    let h = hub().await;
    let a = h.install("Relay Agent", BOTH, Delivery::Poll).await;
    let b = h.install("Second Agent", BOTH, Delivery::Poll).await;
    let issue = h.issue("Hand this on", "Two agents in a row.");
    h.delegate(&issue, &a);
    let open = |agent: &RefAgent| -> i64 {
        h.s.store
            .with_conn(|c| c.query_row("SELECT COUNT(*) FROM agent_sessions WHERE app_user_id = ?1 AND issue_id = ?2 AND dismissed_at IS NULL", [&agent.user_id, &issue], |r| r.get(0)))
            .unwrap()
    };
    assert_eq!(open(&a), 1, "delegating starts A's session");
    // A hands the issue to B through the API.
    let d = issue_update(&a, &issue, json!({"delegateId": b.user_id})).await;
    assert_eq!(d["data"]["issueUpdate"]["success"], true, "{d}");
    assert_eq!(h.delegate_of(&issue).1, Some(b.user_id.clone()));
    assert_eq!(open(&a), 0, "A's session is dismissed when A hands the issue on");
    assert_eq!(open(&b), 1, "B gets a delegation session");
    // B clears its own delegation.
    let d = issue_update(&b, &issue, json!({"delegateId": null})).await;
    assert_eq!(d["data"]["issueUpdate"]["success"], true, "{d}");
    assert_eq!(h.delegate_of(&issue).1, None);
    assert_eq!(open(&b), 0, "B's session is dismissed when B clears its delegation");
    let by: String = h.s.store.with_conn(|c| c.query_row("SELECT dismissed_by FROM agent_sessions WHERE app_user_id = ?1 AND issue_id = ?2", [&b.user_id, &issue], |r| r.get(0))).unwrap();
    assert_eq!(by, b.user_id, "recorded as dismissed by the agent that cleared it");
}

/// Wave 21 fix: an agent's directory listing reads its own app. Another app being registered
/// (here a relay agent that is not in the catalog) leaves Camber "Not installed yet"; once
/// Camber's own app is installed through the consent page it reads as installed.
#[tokio::test]
async fn agent_listings_read_their_own_app() {
    let h = hub().await;
    let camber = |dir: &Value| dir["entries"].as_array().unwrap().iter().find(|e| e["id"] == "camber").cloned().unwrap();
    let directory = || async { body_json(h.s.http.get(format!("{}/api/integrations/directory", h.s.base)).bearer_auth(&h.s.token).send().await.unwrap()).await };
    let _other = h.install("Relay Agent", BOTH, Delivery::Poll).await;
    let c = camber(&directory().await);
    assert_eq!((c["health"]["state"].as_str(), c["health"]["detail"].as_str()), (Some("available"), Some("Not installed yet")), "another app doesn't make Camber ready: {c}");
    let _camber = h.install("Camber", BOTH, Delivery::Poll).await;
    let c = camber(&directory().await);
    assert_eq!(c["health"]["state"], "connected", "{c}");
    assert!(c["health"]["detail"].as_str().unwrap().starts_with("Installed for the workspace"), "{c}");
    // Listings that aren't agents keep their shared method's health.
    let dir = directory().await;
    let api = dir["entries"].as_array().unwrap().iter().find(|e| e["id"] == "retool").cloned().unwrap();
    assert!(api["health"]["detail"].as_str().unwrap().starts_with("Through the API"), "{api}");
}
