//! Test-management and QA tools (wave 20, testing-tools): products that link test cases, runs
//! and results to issues, file defects from failed tests, post results back and keep defect
//! status in step. Each test plays one product the way its listing and public docs
//! describe it, over Tangent's GraphQL API, webhooks and page addresses. The
//! product's own records (test cases, runs, defects) live in the test; only Tangent is real.

use crate::bots_kit::{Bot, Inbox, External, person, teammate};
use crate::bug_kit::{self, PNG, Report, Tool, check, console_log, details, ev, label, label_names, link, webm};
use crate::kit::*;
use crate::mcp_kit::{OAuthTokens, oauth_install, oauth_user};
use crate::settle;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const ISSUE: &str = "query($id: String!) { issue(id: $id) { id identifier title description url priority creator { id name } \
    state { id name type } assignee { id name } project { name } cycle { id number } parent { identifier } labels { nodes { name } } \
    comments { nodes { body user { id name } } } attachments { nodes { id url title subtitle metadata } } \
    relations { nodes { type relatedIssue { identifier } } } children { nodes { identifier title labels { nodes { name } } } } } }";

fn s_(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

async fn read(api: &ApiKeyClient, id: &str) -> Value {
    api.ok(ISSUE, json!({"id": id})).await["issue"].clone()
}

/// A tool signed in with an OAuth grant, as the bug kit's [`Tool`].
fn tool(s: &Server, name: &str, t: &OAuthTokens) -> Tool {
    Tool { name: name.into(), api: ApiKeyClient { http: s.http.clone(), url: format!("{}/graphql", s.base), auth: format!("Bearer {}", t.access) }, base: s.base.clone() }
}

async fn viewer(api: &ApiKeyClient) -> String {
    s_(&api.ok("{ viewer { id } }", json!({})).await["viewer"]["id"])
}

/// Link `url` on an issue (`attachmentCreate`, one per URL); returns the attachment.
async fn attach(api: &ApiKeyClient, issue: &str, url: &str, title: &str, subtitle: &str, metadata: Value) -> Value {
    let d = api
        .ok(
            "mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id url title subtitle metadata } } }",
            json!({"i": {"issueId": issue, "url": url, "title": title, "subtitle": subtitle, "metadata": metadata}}),
        )
        .await;
    assert_eq!(d["attachmentCreate"]["success"], true);
    d["attachmentCreate"]["attachment"].clone()
}

/// State name and type of each issue, by identifier: the status column test tools show next to
/// linked issues (`issues(filter: {id: {in: [...]}})`, identifiers accepted).
async fn statuses(api: &ApiKeyClient, ids: &[String]) -> BTreeMap<String, (String, String)> {
    let d = api.ok("query($f: IssueFilter) { issues(filter: $f, first: 100) { nodes { identifier state { name type } } } }", json!({"f": {"id": {"in": ids}}})).await;
    d["issues"]["nodes"].as_array().unwrap().iter().map(|n| (s_(&n["identifier"]), (s_(&n["state"]["name"]), s_(&n["state"]["type"])))).collect()
}

/// The workflow state of TNG with this name, as a tool reads it from the team's states.
async fn state_named(api: &ApiKeyClient, name: &str) -> String {
    let d = api.ok("{ teams { nodes { key states { nodes { id name } } } } }", json!({})).await;
    let team = d["teams"]["nodes"].as_array().unwrap().iter().find(|t| t["key"] == "TNG").unwrap().clone();
    s_(&team["states"]["nodes"].as_array().unwrap().iter().find(|s| s["name"] == name).unwrap()["id"])
}

async fn move_to(api: &ApiKeyClient, issue: &str, state: &str) {
    api.ok("mutation($id: String!, $s: String!) { issueUpdate(id: $id, input: { stateId: $s }) { success } }", json!({"id": issue, "s": state})).await;
}

/// The issue identifiers (`ABC-123`) in a piece of text, in order, upper-cased (branch names
/// are lower case).
pub fn issue_keys(text: &str) -> Vec<String> {
    let up = text.to_uppercase();
    let b = up.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_uppercase() && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let start = i;
            while i < b.len() && b[i].is_ascii_uppercase() {
                i += 1;
            }
            if i - start >= 2 && i < b.len() && b[i] == b'-' && i + 1 < b.len() && b[i + 1].is_ascii_digit() {
                let mut j = i + 1;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
                let key = up[start..j].to_string();
                if !out.contains(&key) {
                    out.push(key);
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// A failed result's Markdown, as test tools lay out a defect: the case, steps with expected and
/// actual result, the environment and the link back to the run.
fn defect_body(case: &str, steps: &[(&str, &str)], actual: &str, env: &[(&str, &str)], run: (&str, &str)) -> String {
    let mut out = format!("**Test case:** {case}\n\n**Steps**\n");
    for (n, (step, expected)) in steps.iter().enumerate() {
        out.push_str(&format!("{}. {step} — expected: {expected}\n", n + 1));
    }
    out.push_str(&format!("\n**Actual result:** {actual}\n\n| Environment | Value |\n|---|---|"));
    for (k, v) in env {
        out.push_str(&format!("\n| {k} | {v} |"));
    }
    out.push_str(&format!("\n\n[{}]({})", run.0, run.1));
    out
}

// ---- DIR-150 Testomat -------------------------------------------------------------------------

/// DIR-150 Testomat: a personal API key in Testomat's Issue Management settings. Requirements,
/// manual and automated tests and checklists are linked to issues (automated tests by an
/// `@TNG-1` tag in their title, manual ones with the Plus button). Each run keeps the links up to
/// date: the same attachment per test shows its last result, never a second one. A failed test
/// with no issue is filed from the run with the Plus button. Testomat's reports read the linked
/// issues back (coverage, defects), and both sides link to each other.
#[tokio::test]
async fn dir_150_testomat_links_tests_and_keeps_issues_current() {
    let s = Server::start().await;
    let tm = bug_kit::keyed(&s, "Testomat.io");
    let api = &tm.api;
    let saved = api.create_issue(json!({"teamId": s.team, "title": "Checkout with saved cards", "description": "Shoppers pay with a card saved on their account."})).await;
    let coupon = api.create_issue(json!({"teamId": s.team, "title": "Coupon codes at checkout"})).await;
    let project = "https://app.testomat.io/projects/acme-shop";
    struct T {
        id: &'static str,
        title: &'static str,
        kind: &'static str,
        automated: bool,
        linked_by_hand: Option<&'static str>,
    }
    let tests = [
        T { id: "Ta1b2c3d4", title: "Pay with a saved Visa @TNG-1", kind: "test", automated: true, linked_by_hand: None },
        T { id: "Tb2c3d4e5", title: "Saved card list shows the last four digits", kind: "test", automated: false, linked_by_hand: Some("TNG-1") },
        T { id: "Cc3d4e5f6", title: "Checkout smoke checklist", kind: "checklist", automated: false, linked_by_hand: Some("TNG-1") },
        T { id: "Td4e5f6a7", title: "Apply a 10% coupon @TNG-2", kind: "test", automated: true, linked_by_hand: None },
        T { id: "Te5f6a7b8", title: "Pay with Apple Pay", kind: "test", automated: true, linked_by_hand: None },
    ];
    let url_of = |t: &T| format!("{project}/test/{}", t.id);
    let kind_label = |t: &T| match (t.kind, t.automated) {
        ("checklist", _) => "Checklist",
        (_, true) => "Automated test",
        _ => "Manual test",
    };
    // Import / linking: tags and the Plus button point each test at its issue.
    let mut links: BTreeMap<&str, String> = BTreeMap::new(); // test id -> issue id
    for t in &tests {
        let key = issue_keys(t.title).into_iter().next().or(t.linked_by_hand.map(str::to_string));
        let Some(key) = key else { continue };
        let issue = read(api, &key).await;
        attach(api, s_(&issue["id"]).as_str(), &url_of(t), &format!("Testomat: {}", t.title.replace(&format!(" @{key}"), "")), &format!("{} · not run yet", kind_label(t)), json!({"testId": t.id, "type": t.kind, "automated": t.automated})).await;
        links.insert(t.id, s_(&issue["id"]));
    }
    assert_eq!(links.len(), 4, "Apple Pay has no issue yet");

    // Run #41 reports: each linked issue is brought up to date.
    let results41 = [("Ta1b2c3d4", "passed"), ("Tb2c3d4e5", "passed"), ("Cc3d4e5f6", "passed"), ("Td4e5f6a7", "failed"), ("Te5f6a7b8", "failed")];
    let info: Vec<(String, String, String, String)> = tests.iter().map(|t| (t.id.to_string(), url_of(t), kind_label(t).to_string(), format!("Testomat: {}", t.title.split(" @").next().unwrap()))).collect();
    async fn report(api: &ApiKeyClient, links: &BTreeMap<&str, String>, info: &[(String, String, String, String)], results: &[(&str, &str)], n: u32) {
        for (id, status) in results {
            let Some(issue) = links.get(id) else { continue };
            let (_, url, kind, title) = info.iter().find(|t| t.0 == *id).unwrap();
            api.ok(
                "mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success } }",
                json!({"i": {"issueId": issue, "url": url, "title": title, "subtitle": format!("{kind} · {status} · Run #{n}"), "metadata": {"testId": id, "lastStatus": status, "run": n}}}),
            )
            .await;
        }
    }
    report(api, &links, &info, &results41, 41).await;
    // The failed Apple Pay test has no issue: the tester files one from the run (Plus button).
    let (run_title, run_url) = ("Run #41".to_string(), format!("{project}/runs/41"));
    let defect = tm
        .file(json!({
            "teamId": s.team,
            "title": "Pay with Apple Pay fails",
            "labelIds": [label(&s, "Bug")],
            "description": defect_body("Pay with Apple Pay (Te5f6a7b8)", &[("Open checkout", "payment sheet"), ("Choose Apple Pay", "wallet opens")], "TimeoutError: waiting for selector `#apple-pay` (30000 ms)\n    at checkout.spec.ts:48", &[("Browser", "WebKit 18"), ("Build", "web@4f2c1a9")], (&run_title, &run_url)),
        }))
        .await;
    let te = &tests[4];
    attach(api, s_(&defect["id"]).as_str(), &url_of(te), "Testomat: Pay with Apple Pay", "Automated test · failed · Run #41", json!({"testId": te.id, "lastStatus": "failed", "run": 41})).await;
    links.insert(te.id, s_(&defect["id"]));

    // Run #42: the coupon test passes now; the issue shows it on the same attachment.
    report(api, &links, &info, &[("Td4e5f6a7", "passed"), ("Ta1b2c3d4", "passed")], 42).await;

    let saved_now = read(api, s_(&saved["id"]).as_str()).await;
    let mine: Vec<&Value> = saved_now["attachments"]["nodes"].as_array().unwrap().iter().filter(|a| s_(&a["url"]).starts_with(project)).collect();
    assert_eq!(mine.len(), 3, "requirement TNG-1 links its automated test, manual test and checklist once each");
    let subs: Vec<String> = mine.iter().map(|a| s_(&a["subtitle"])).collect();
    assert!(subs.contains(&"Automated test · passed · Run #42".to_string()) && subs.contains(&"Checklist · passed · Run #41".to_string()), "{subs:?}");
    let coupon_now = read(api, s_(&coupon["id"]).as_str()).await;
    let a = &coupon_now["attachments"]["nodes"].as_array().unwrap()[0];
    assert_eq!(coupon_now["attachments"]["nodes"].as_array().unwrap().len(), 1, "one attachment per test, kept current");
    assert_eq!((s_(&a["title"]), s_(&a["subtitle"])), ("Testomat: Apply a 10% coupon".into(), "Automated test · passed · Run #42".into()));
    assert_eq!(a["metadata"]["lastStatus"], "passed");
    let d = read(api, s_(&defect["id"]).as_str()).await;
    assert_eq!(label_names(&d), vec!["Bug"]);
    assert!(s_(&d["description"]).contains("TimeoutError") && s_(&d["description"]).contains(&run_url));

    // Reports: coverage (issues with Testomat tests) and defects (Bug issues Testomat filed).
    let all = api.ok("query { issues(first: 50) { nodes { identifier creator { id } labels { nodes { name } } attachments { nodes { url } } } } }", json!({})).await;
    let nodes = all["issues"]["nodes"].as_array().unwrap();
    let covered: Vec<String> = nodes.iter().filter(|n| n["attachments"]["nodes"].as_array().unwrap().iter().any(|a| s_(&a["url"]).starts_with(project))).map(|n| s_(&n["identifier"])).collect();
    assert_eq!(covered.len(), 3);
    let me = viewer(api).await;
    let defects: Vec<String> = nodes.iter().filter(|n| n["creator"]["id"] == me.as_str() && n["labels"]["nodes"].as_array().unwrap().iter().any(|l| l["name"] == "Bug")).map(|n| s_(&n["identifier"])).collect();
    assert_eq!(defects, vec![s_(&defect["identifier"])]);
    // Navigation both ways: Testomat's link to the issue opens it in Tangent.
    let res = s.http.get(s_(&d["url"])).send().await.unwrap();
    assert!(res.status().is_redirection(), "{}", res.status());
    assert_eq!(res.headers()["location"].to_str().unwrap(), format!("tangent://issue/{}", s_(&d["identifier"])));
}

trait CloneClient {
    fn clone_client(&self) -> ApiKeyClient;
}

impl CloneClient for ApiKeyClient {
    fn clone_client(&self) -> ApiKeyClient {
        ApiKeyClient { http: self.http.clone(), url: self.url.clone(), auth: self.auth.clone() }
    }
}

// ---- DIR-165 Testiny --------------------------------------------------------------------------

/// DIR-165 Testiny: an admin adds the integration (OAuth, as a web service with its client
/// secret). Issues are attached to test cases, runs and results, each as a requirement or a
/// defect: an existing issue is linked, or a new one is created from a failed result. Testiny
/// adds a link back on the issue naming the role, and its overviews and reports show the linked
/// issues with their current status.
#[tokio::test]
async fn dir_165_testiny_requirements_and_defects() {
    let s = Server::start().await;
    let grant = oauth_user(&s, &s.token, "Testiny", "read,write").await;
    let t = tool(&s, "Testiny", &grant);
    let base = "https://app.testiny.io/acme";
    let sso = s.api_key().create_issue(json!({"teamId": s.team, "title": "Sign in with SSO"})).await;
    let slow = s.api_key().create_issue(json!({"teamId": s.team, "title": "Login page loads slowly"})).await;
    // Testiny's own records: which issue is attached to what, and as what.
    let mut links: Vec<(String, &str, &str)> = vec![]; // (issue identifier, entity, role)

    // TC-4 "Login with Okta" covers TNG-1: attached as its requirement.
    let req = read(&t.api, "TNG-1").await;
    attach(&t.api, s_(&req["id"]).as_str(), &format!("{base}/testcases/TC-4"), "Testiny: TC-4 Login with Okta", "Requirement of test case", json!({"role": "requirement", "entity": "testcase", "id": "TC-4"})).await;
    links.push(("TNG-1".into(), "TC-4", "requirement"));

    // Run R-12: TC-4 fails; a new issue is created from the result and attached as its defect.
    let team = t.team_id("TNG").await;
    let result_url = format!("{base}/testruns/R-12/results/TC-4");
    let f = t
        .send(
            &team,
            Report {
                title: "TC-4 Login with Okta: redirect loops".into(),
                body: defect_body("TC-4 Login with Okta", &[("Open /login", "login page"), ("Choose Okta", "Okta sign-in"), ("Sign in", "dashboard")], "Redirects back to /login forever", &[("Run", "R-12 Release 2.3 regression"), ("Browser", "Chrome 131")], ("Result in Testiny", &result_url)),
                evidence: vec![ev("Screenshot", PNG, "image/png", "tc-4.png")],
                details: vec![],
                input: json!({"labelIds": [label(&s, "Bug")]}),
                link: link(&result_url, "Testiny: R-12 › TC-4", "Defect of test result", json!({"role": "defect", "entity": "result", "run": "R-12", "case": "TC-4"})),
            },
        )
        .await;
    check(&s, &t, &f).await;
    let defect_key = s_(&f.issue["identifier"]);
    links.push((defect_key.clone(), "R-12/TC-4", "defect"));
    // An existing issue is attached to the whole run as a defect.
    attach(&t.api, s_(&slow["id"]).as_str(), &format!("{base}/testruns/R-12"), "Testiny: R-12 Release 2.3 regression", "Defect of test run", json!({"role": "defect", "entity": "testrun", "id": "R-12"})).await;
    links.push(("TNG-2".into(), "R-12", "defect"));

    // The run overview: linked issues with their status, refreshed after a developer's change.
    let ids: Vec<String> = links.iter().map(|l| l.0.clone()).collect();
    let before = statuses(&t.api, &ids).await;
    assert_eq!(before.len(), 3);
    s.native(&[m("issues", s_(&f.issue["id"]).as_str(), "update", json!({"state_id": s.state("completed")}))]);
    let after = statuses(&t.api, &ids).await;
    assert_eq!(after[&defect_key], ("Done".to_string(), "completed".to_string()));
    let report: Vec<String> = links.iter().map(|(k, e, r)| format!("{e} {r} {k} {}", after[k].0)).collect();
    assert!(report.contains(&format!("R-12/TC-4 defect {defect_key} Done")), "{report:?}");
    // Each issue names its role on the link back.
    let r = read(&t.api, s_(&sso["id"]).as_str()).await;
    assert_eq!(r["attachments"]["nodes"][0]["metadata"]["role"], "requirement");
    let d = read(&t.api, s_(&f.issue["id"]).as_str()).await;
    let a = d["attachments"]["nodes"].as_array().unwrap().iter().find(|a| s_(&a["url"]) == result_url).unwrap().clone();
    assert_eq!((s_(&a["subtitle"]), a["metadata"]["role"].clone()), ("Defect of test result".into(), json!("defect")));
}

// ---- DIR-169 TestLodge -------------------------------------------------------------------------

/// DIR-169 TestLodge: connected with an API key; each TestLodge project names the team issues go
/// to, with the assignee, label, priority and status chosen in TestLodge. A failed test in a run
/// creates an issue with what a developer needs; a failure whose existing issue ID the tester
/// enters adds a comment there instead. Statuses come back (bi-directional): TestLodge follows
/// an Issue webhook and marks a fixed issue's test as ready to re-test.
#[tokio::test]
async fn dir_169_testlodge_failed_runs_create_issues() {
    let s = Server::start().await;
    let (dev, _, _) = teammate(&s, "Dev Kim", "dev@example.com");
    let tl = bug_kit::keyed(&s, "TestLodge");
    let me = viewer(&tl.api).await;
    let mut inbox = Inbox::start().await;
    let (_, secret) = tl.api.webhook(&inbox.url, &["Issue"]).await;
    inbox.secret = secret;
    let existing = s.api_key().create_issue(json!({"teamId": s.team, "title": "Password reset email is not sent"})).await;
    inbox.next().await;
    // Project settings in TestLodge.
    let todo = state_named(&tl.api, "Todo").await;
    let defaults = json!({"teamId": s.team, "assigneeId": dev, "labelIds": [label(&s, "Bug")], "priority": 2, "stateId": todo});
    let run_url = "https://acme.testlodge.com/projects/12/runs/88";
    struct Case {
        id: &'static str,
        title: &'static str,
        passed: bool,
        actual: &'static str,
        existing: Option<&'static str>,
    }
    let cases = [
        Case { id: "TC1", title: "Sign up with email", passed: true, actual: "", existing: None },
        Case { id: "TC2", title: "Reset password", passed: false, actual: "No email arrives within 5 minutes", existing: Some("TNG-1") },
        Case { id: "TC3", title: "Change avatar", passed: false, actual: "Upload spinner never stops", existing: None },
        Case { id: "TC4", title: "Delete account", passed: false, actual: "500 on confirm", existing: None },
    ];
    let mut opened: BTreeMap<&str, String> = BTreeMap::new(); // case -> issue id
    for c in cases.iter().filter(|c| !c.passed) {
        let body = defect_body(&format!("{} {}", c.id, c.title), &[("Follow the case's steps", "the expected result")], c.actual, &[("Test run", "Sprint 14 regression"), ("Tester", "Ada Admin")], ("Test run in TestLodge", run_url));
        if let Some(key) = c.existing {
            let i = read(&tl.api, key).await;
            tl.comment(s_(&i["id"]).as_str(), &format!("Failed again in TestLodge run Sprint 14 regression.\n\n{body}")).await;
            opened.insert(c.id, s_(&i["id"]));
            continue;
        }
        let mut input = defaults.clone();
        input["title"] = json!(format!("{}: {}", c.title, c.actual));
        input["description"] = json!(body);
        let i = tl.file(input).await;
        opened.insert(c.id, s_(&i["id"]));
    }
    // TC3 is executed again in the same run and fails again: no second issue.
    let before = s.issue_count();
    if opened.contains_key("TC3") {
        tl.comment(opened["TC3"].as_str(), "Re-executed in Sprint 14 regression: still failing.").await;
    }
    assert_eq!(s.issue_count(), before);
    assert_eq!(s.issue_count(), 3, "TC3 and TC4 created issues; TC2 commented on TNG-1");
    let tc3 = read(&tl.api, opened["TC3"].as_str()).await;
    assert_eq!((s_(&tc3["assignee"]["name"]), tc3["priority"].as_i64(), s_(&tc3["state"]["name"])), ("Dev Kim".into(), Some(2), "Todo".into()));
    assert_eq!(label_names(&tc3), vec!["Bug"]);
    assert!(s_(&tc3["description"]).contains("Upload spinner never stops") && s_(&tc3["description"]).contains(run_url));
    assert!(s.comments(s_(&existing["id"]).as_str())[0].contains("No email arrives"));

    // A developer fixes TC4's issue; the webhook tells TestLodge it is ready to re-test.
    let mut retest: BTreeMap<String, &str> = BTreeMap::new();
    let first = inbox.next().await;
    assert!(first.iter().all(|e| e["actor"]["id"] == me.as_str()), "TestLodge's own writes come back first");
    let dev_api = person(&s, &tangent_server::compat::create_personal_key(&s.store, &dev, "dev").unwrap());
    move_to(&dev_api, opened["TC4"].as_str(), &state_named(&dev_api, "Done").await).await;
    for e in inbox.next().await {
        if e["type"] == "Issue" && e["actor"]["id"] != me.as_str() && e["updatedFrom"].get("stateId").is_some() {
            let case = opened.iter().find(|(_, id)| e["data"]["id"] == id.as_str()).map(|(c, _)| *c).unwrap();
            retest.insert(case.to_string(), if e["data"]["state"]["type"] == "completed" { "Ready to re-test" } else { "Open" });
        }
    }
    assert_eq!(retest, BTreeMap::from([("TC4".to_string(), "Ready to re-test")]));
}

// ---- DIR-178 QA Sphere -------------------------------------------------------------------------

/// DIR-178 QA Sphere: a workspace admin authorizes it with OAuth and picks the team for new
/// issues. While recording results, a tester creates an issue from a failed result (title and
/// description drafted from the test case and the result comment) or links an existing one; QA
/// Sphere adds a link back to the test case in the issue description, once, and keeps each
/// action in the run's history.
#[tokio::test]
async fn dir_178_qa_sphere_files_and_links_from_results() {
    let s = Server::start().await;
    let grant = oauth_user(&s, &s.token, "QA Sphere", "read,write").await;
    let api = &grant.api;
    let existing = s.api_key().create_issue(json!({"teamId": s.team, "title": "Search ignores accents", "description": "Searching for 'cafe' misses 'café'."})).await;
    let teams = api.ok("{ teams { nodes { id key } } }", json!({})).await;
    let team = s_(&teams["teams"]["nodes"].as_array().unwrap().iter().find(|t| t["key"] == "TNG").unwrap()["id"]);
    let case_url = |id: &str| format!("https://acme.eu1.qasphere.com/project/WEB/tcase/{id}");
    let mut history: Vec<String> = vec![];

    // TC-31 fails with a comment; the issue is drafted from it.
    let case = ("WEB-31", "Filter products by price", vec!["Open the catalog", "Set max price 50", "Apply"], "Items above 50 still listed");
    let mut desc = format!("Test case **{} {}** failed in run *Smoke 1.8*.\n\nSteps:\n", case.0, case.1);
    for (n, st) in case.2.iter().enumerate() {
        desc.push_str(&format!("{}. {st}\n", n + 1));
    }
    desc.push_str(&format!("\nResult comment: {}\n\nQA Sphere test case: {}", case.3, case_url(case.0)));
    let made = api.create_issue(json!({"teamId": team, "title": format!("{}: {}", case.1, case.3), "description": desc})).await;
    history.push(format!("created {} from {} in Smoke 1.8", s_(&made["identifier"]), case.0));

    // TC-32 fails too; the tester links the existing TNG-1. The link back goes into its
    // description; linking it again (another result) does not repeat it.
    for _ in 0..2 {
        let i = read(api, "TNG-1").await;
        let back = format!("QA Sphere test case: {}", case_url("WEB-32"));
        let d = s_(&i["description"]);
        if !d.contains(&back) {
            api.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": i["id"], "i": {"description": format!("{d}\n\n{back}")}})).await;
        }
        history.push(format!("linked {} to WEB-32 in Smoke 1.8", s_(&i["identifier"])));
    }
    let linked = s.issue(s_(&existing["id"]).as_str());
    let d = s_(&linked["description"]);
    assert!(d.starts_with("Searching for 'cafe' misses 'café'."), "the reporter's text is kept: {d}");
    assert_eq!(d.matches("tcase/WEB-32").count(), 1, "{d}");
    let made = s.issue(s_(&made["id"]).as_str());
    assert!(s_(&made["description"]).contains(&case_url("WEB-31")) && s_(&made["description"]).contains("3. Apply"));
    assert_eq!(history.len(), 3);
    assert!(history[0].starts_with("created TNG-2 from WEB-31"));
}

// ---- DIR-179 Currents --------------------------------------------------------------------------

/// DIR-179 Currents: a workspace admin approves Currents' OAuth install (workspace-wide, tokens
/// refreshed automatically, revoked on uninstall). Any project member can then turn a failing
/// test into an issue (team, project, assignee chosen) pre-filled with the error, stack trace and
/// git context, or link it to an issue that already tracks it. Currents flags tests that have a
/// linked issue, with that issue's status.
#[tokio::test]
async fn dir_179_currents_failed_ci_tests_become_issues() {
    let s = Server::start().await;
    crate::mcp_kit::make_owner(&s);
    let (dev, _, _) = teammate(&s, "Dev Kim", "dev@example.com");
    s.native(&[m("projects", "web", "create", json!({"name": "Web checkout", "status": "started", "team_ids": [s.team]}))]);
    let tracked = s.api_key().create_issue(json!({"teamId": s.team, "title": "Cart totals flaky on Firefox"})).await;
    let mut app = oauth_install(&s, "Currents", "read,write", None).await;
    let app_user = viewer(&app.api).await;
    app.refresh().await;
    let picker = app.api.ok("{ teams { nodes { id key members { nodes { id name } } } } projects { nodes { id name } } }", json!({})).await;
    let project = s_(&picker["projects"]["nodes"].as_array().unwrap().iter().find(|p| p["name"] == "Web checkout").unwrap()["id"]);

    let test_url = |spec: &str| format!("https://app.currents.dev/test/acme-web/{spec}");
    let git = [("Branch", "feat/coupons"), ("Commit", "9f1c2ab Add coupon field"), ("Author", "Maya"), ("CI build", "https://github.com/acme/web/actions/runs/7712")];
    let error = "Error: expect(locator).toHaveText(\"-10%\")\nExpected: \"-10%\"\nReceived: \"\"\n    at coupon.spec.ts:31:5";
    let failing = ("checkout-applies-coupon", "checkout › applies a coupon");
    let mut body = format!("**{}** failed in run #1204 (Playwright, chromium).\n\n```\n{error}\n```\n\n| Git | |\n|---|---|", failing.1);
    for (k, v) in git {
        body.push_str(&format!("\n| {k} | {v} |"));
    }
    body.push_str(&format!("\n\n[Test in Currents]({})", test_url(failing.0)));
    let d = app
        .api
        .ok(
            "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success issue { id identifier url creator { id } } } }",
            json!({"i": {"teamId": s.team, "projectId": project, "assigneeId": dev, "title": format!("Failing test: {}", failing.1), "description": body}}),
        )
        .await;
    let issue = d["issueCreate"]["issue"].clone();
    assert_eq!(issue["creator"]["id"], app_user.as_str(), "the issue comes from the Currents app");
    attach(&app.api, s_(&issue["id"]).as_str(), &test_url(failing.0), "Currents: checkout › applies a coupon", "Failed in run #1204", json!({"run": 1204, "spec": "coupon.spec.ts"})).await;
    // A second failure is already tracked: linked to TNG-1.
    attach(&app.api, s_(&tracked["id"]).as_str(), &test_url("cart-totals"), "Currents: cart › totals", "Failed in run #1204", json!({"run": 1204, "spec": "cart.spec.ts"})).await;

    // Currents' test list flags the tests with an issue, and its status.
    let flag = |api: ApiKeyClient, url: String| async move {
        let d = api.ok("query($u: String!) { attachmentsForURL(url: $u) { nodes { issue { identifier state { name } } } } }", json!({"u": url})).await;
        d["attachmentsForURL"]["nodes"].as_array().unwrap().first().map(|n| format!("{} {}", s_(&n["issue"]["identifier"]), s_(&n["issue"]["state"]["name"])))
    };
    assert_eq!(flag(app.api.clone_client(), test_url("cart-totals")).await, Some("TNG-1 Todo".into()));
    assert_eq!(flag(app.api.clone_client(), test_url("search-suggestions")).await, None, "a test nobody linked has no flag");
    s.native(&[m("issues", s_(&issue["id"]).as_str(), "update", json!({"state_id": s.state("completed")}))]);
    assert_eq!(flag(app.api.clone_client(), test_url(failing.0)).await, Some(format!("{} Done", s_(&issue["identifier"]))));
    let stored = s.issue(s_(&issue["id"]).as_str());
    assert_eq!((stored["project_id"].as_str(), stored["assignee_id"].as_str()), (Some("web"), Some(dev.as_str())));
    assert!(s_(&stored["description"]).contains("coupon.spec.ts:31:5") && s_(&stored["description"]).contains("9f1c2ab"));
    // Uninstall revokes the grant.
    app.revoke().await;
    let after = app.api.gql("{ viewer { id } }", json!({})).await;
    assert!(after.get("errors").is_some() || after["data"]["viewer"].is_null(), "{after}");
}

// ---- DIR-188 Testmo ----------------------------------------------------------------------------

/// DIR-188 Testmo: a link-based issue tracker integration. An admin adds a custom issue tracker
/// with a "new issue" link (`<server>/team/<KEY>/new`) and a "view issue" link
/// (`<server>/issue/$(id)`). Testers link test cases, results and sessions to issue IDs; "+ New
/// issues" opens the composer in the team; each linked ID opens the issue; coverage and defect
/// reports list the IDs. Testmo makes no API calls, so these addresses are the whole contract.
#[tokio::test]
async fn dir_188_testmo_links_results_to_issues() {
    let s = Server::start().await;
    let tracker = json!({"name": "Tangent", "newIssueLink": format!("{}/team/TNG/new", s.base), "viewIssueLink": format!("{}/issue/$(id)", s.base)});
    s.api_key().create_issue(json!({"teamId": s.team, "title": "Export to CSV drops accents"})).await;
    // "+ New issues" from a failed result opens the composer in TNG.
    let res = s.http.get(tracker["newIssueLink"].as_str().unwrap()).send().await.unwrap();
    assert!(res.status().is_redirection(), "{}", res.status());
    assert_eq!(res.headers()["location"].to_str().unwrap(), "tangent://new?team=TNG");
    // The tester files TNG-2 there (the app's own write) and enters "TNG-1, TNG-2" in Issue IDs.
    s.native(&[m("issues", "filed", "create", json!({"team_id": s.team, "title": "Login button misaligned on Safari"}))]);
    let entered = "TNG-1, tng-2";
    let ids = issue_keys(entered);
    assert_eq!(ids, vec!["TNG-1", "TNG-2"]);
    let mut linked: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    linked.insert("result R-7/C-31", ids.clone());
    linked.insert("session S-3", vec!["TNG-2".into()]);
    // Each ID renders as the view link, which opens that issue in the app.
    for id in &ids {
        let url = tracker["viewIssueLink"].as_str().unwrap().replace("$(id)", id);
        let res = s.http.get(&url).send().await.unwrap();
        assert!(res.status().is_redirection());
        assert_eq!(res.headers()["location"].to_str().unwrap(), format!("tangent://issue/{id}"));
        assert!(s.issue(id)["title"].is_string(), "{id} exists");
    }
    // A browser that asked for the hand-off page gets it, still pointing at the issue.
    let page = s.http.get(format!("{}/issue/TNG-2", s.base)).header("cookie", "tangent_open_in_app=0").send().await.unwrap();
    assert_eq!(page.status(), 200);
    assert!(page.text().await.unwrap().contains("tangent://issue/TNG-2"));
    // The defect report: issues by linked entity.
    let report: usize = linked.values().map(Vec::len).sum();
    assert_eq!(report, 3);
}

// ---- DIR-193 TestDino --------------------------------------------------------------------------

/// DIR-193 TestDino: connected from its Connect page (OAuth). From a failed or flaky test on the
/// Test Runs page, it opens a bug form pre-filled from the run's analytics (team, label,
/// priority, summary, failure reason, code snippet, recent history, console output, links to the
/// run and CI), the person edits and submits, and TestDino confirms with the issue's ID and link.
#[tokio::test]
async fn dir_193_testdino_bugs_from_test_analytics() {
    let s = Server::start().await;
    s.native(&[m("labels", "flaky", "create", json!({"team_id": s.team, "name": "Flaky"}))]);
    let grant = oauth_user(&s, &s.token, "TestDino", "read,issues:create").await;
    let t = tool(&s, "TestDino", &grant);
    let setup = t.setup().await;
    let team = setup["teams"]["nodes"].as_array().unwrap().iter().find(|n| n["key"] == "TNG").unwrap().clone();
    let labels: BTreeMap<String, String> = team["labels"]["nodes"].as_array().unwrap().iter().map(|l| (s_(&l["name"]), s_(&l["id"]))).collect();
    // The form, pre-filled; the person picks Flaky as well and raises the priority.
    let history = ["✓ #311", "✗ #312", "✓ #313", "✗ #314", "✗ #315"];
    let mut form = json!({
        "teamId": team["id"],
        "title": "Flaky: profile › saves avatar (3/5 recent runs failed)",
        "priority": 3,
        "labelIds": [labels["Bug"]],
    });
    let mut desc = String::from("**Failure reason:** Timeout (likely network), seen in 3 of the last 5 runs.\n\n```ts\nawait page.getByRole('button', { name: 'Save' }).click();\nawait expect(page.getByText('Saved')).toBeVisible(); // ← times out\n```\n\n");
    desc.push_str(&format!("**Recent history:** {}\n\n```\n[console] PUT /api/avatar 504 (Gateway Timeout)\n```\n\n", history.join(" · ")));
    desc.push_str("[Test run #315](https://app.testdino.com/acme/runs/315) · [CI job](https://github.com/acme/web/actions/runs/9921)");
    form["description"] = json!(desc);
    form["priority"] = json!(2);
    form["labelIds"] = json!([labels["Bug"], labels["Flaky"]]);
    let made = t.file(form).await;
    // Confirmation: the internal ID and a direct link.
    let confirm = format!("Created {} — {}", s_(&made["identifier"]), s_(&made["url"]));
    assert_eq!(confirm, format!("Created TNG-1 — {}/issue/TNG-1", s.base));
    assert_eq!(label_names(&made), vec!["Bug", "Flaky"]);
    assert_eq!(made["priority"], 2);
    let stored = s.issue("TNG-1");
    assert!(s_(&stored["description"]).contains("✗ #315") && s_(&stored["description"]).contains("504 (Gateway Timeout)") && s_(&stored["description"]).contains("runs/9921"));
    // A narrow grant: it files, it does not edit others' issues.
    let other = s.api_key().create_issue(json!({"teamId": s.team, "title": "Unrelated"})).await;
    let denied = t.api.gql("mutation($id: String!) { issueUpdate(id: $id, input: { title: \"x\" }) { success } }", json!({"id": other["id"]})).await;
    assert!(denied.get("errors").is_some(), "{denied}");
}

// ---- DIR-206 ContextQA -------------------------------------------------------------------------

/// DIR-206 ContextQA: a person authorizes their account. They pick an issue; its title
/// and description (the acceptance criteria) become generated test cases, reviewed before they
/// run. When a generated test fails, an issue is created from the result with the execution
/// evidence (screenshot, video, steps), related to the issue the test came from, so requirement
/// and result stay connected.
#[tokio::test]
async fn dir_206_contextqa_tests_from_issues_failures_back() {
    let s = Server::start().await;
    let grant = oauth_user(&s, &s.token, "ContextQA", "read,write").await;
    let t = tool(&s, "ContextQA", &grant);
    let story = s
        .api_key()
        .create_issue(json!({"teamId": s.team, "title": "Guest checkout", "description": "Acceptance criteria:\n- A guest can buy without an account\n- The order email goes to the address entered\n- Guests can create an account after paying"}))
        .await;
    // Pick the issue by searching, then generate one test per criterion.
    let found = t.api.ok("query($t: String!) { searchIssues(term: $t) { nodes { id identifier title description } } }", json!({"t": "guest checkout"})).await;
    let src = found["searchIssues"]["nodes"][0].clone();
    assert_eq!(src["id"], story["id"]);
    let criteria: Vec<String> = s_(&src["description"]).lines().filter_map(|l| l.strip_prefix("- ")).map(str::to_string).collect();
    let tests: Vec<(String, bool)> = criteria.iter().enumerate().map(|(i, c)| (format!("Verify: {c}"), i != 1)).collect();
    assert_eq!(tests.len(), 3);
    // Run: the order-email test fails; an issue is created from the result.
    let team = t.team_id("TNG").await;
    let (title, _) = tests.iter().find(|(_, ok)| !ok).unwrap();
    let f = t
        .send(
            &team,
            Report {
                title: format!("{title} failed"),
                body: format!("Generated from {} \"{}\".\n\nStep 6 of 8: the confirmation page shows \"sent to ada@…\", but the email went to the account on file.", s_(&src["identifier"]), s_(&src["title"])),
                evidence: vec![ev("Screenshot at failure", PNG, "image/png", "step-6.png"), ev("Execution video", &webm("cqa-run-77"), "video/webm", "run-77.webm")],
                details: details(&[("Execution", "#77"), ("Browser", "Chrome 131"), ("Environment", "staging")]),
                input: json!({"labelIds": [label(&s, "Bug")]}),
                link: link("https://app.contextqa.com/executions/77", "ContextQA execution #77", "1 of 3 tests failed", json!({"execution": 77, "source": s_(&src["identifier"])})),
            },
        )
        .await;
    check(&s, &t, &f).await;
    // Relate the failure to its source unless Tangent already did (the description mentions it).
    let now = read(&t.api, s_(&f.issue["id"]).as_str()).await;
    if !now["relations"]["nodes"].as_array().unwrap().iter().any(|r| r["relatedIssue"]["identifier"] == src["identifier"]) {
        t.api
            .ok("mutation($i: IssueRelationCreateInput!) { issueRelationCreate(input: $i) { success } }", json!({"i": {"issueId": f.issue["id"], "relatedIssueId": src["id"], "type": "related"}}))
            .await;
    }
    let back = read(&t.api, s_(&story["id"]).as_str()).await;
    let defect = read(&t.api, s_(&f.issue["id"]).as_str()).await;
    let rels: Vec<String> = defect["relations"]["nodes"].as_array().unwrap().iter().map(|r| format!("{} {}", s_(&r["type"]), s_(&r["relatedIssue"]["identifier"]))).collect();
    assert_eq!(rels, vec![format!("related {}", s_(&back["identifier"]))]);
    assert!(s_(&defect["description"]).contains("Generated from TNG-1"));
    assert_eq!(s.issue_count(), 2, "one issue per failed test");
}

// ---- DIR-210 TestCollab ------------------------------------------------------------------------

/// DIR-210 TestCollab: an admin authorizes the workspace and maps a TestCollab project to a team
/// and project. A defect logged during execution is created as an issue (or linked to an existing
/// one), with a link back to the defect; TestCollab subscribes to Issue webhooks, so the defect
/// shows the issue's status, and a defect it reopens after a failed re-test moves the issue back.
/// Its own writes come back as webhooks and are recognized.
#[tokio::test]
async fn dir_210_testcollab_defects_in_sync() {
    let s = Server::start().await;
    s.native(&[m("projects", "mobile", "create", json!({"name": "Mobile 3.0", "status": "started", "team_ids": [s.team]}))]);
    crate::mcp_kit::make_owner(&s);
    let mut bot = Bot::authorize(&s, &s.token, "TestCollab", "read,write,admin").await;
    let (_, secret) = bot.api.webhook(&bot.inbox.url, &["Issue"]).await;
    bot.inbox.secret = secret;
    let mut tc = External::new("DEF", "https://acme.testcollab.io/defects/");
    let existing = s.api_key().create_issue(json!({"teamId": s.team, "title": "Push notifications arrive twice"})).await;
    bot.inbox.next().await;

    // Two defects from execution: one new, one linked to the existing issue.
    let d1 = tc.create("Priya (QA)", json!({"title": "Crash when rotating on the cart screen", "status": "New", "steps": "Open cart, rotate the phone"}));
    let d2 = tc.create("Priya (QA)", json!({"title": "Duplicate push", "status": "New"}));
    let mut map: BTreeMap<String, String> = BTreeMap::new(); // defect -> issue id
    let started = state_named(&bot.api, "In Progress").await;
    let todo = state_named(&bot.api, "Todo").await;
    let status_of = |ty: &str| match ty {
        "completed" => "Fixed",
        "canceled" => "Rejected",
        "started" => "In progress",
        _ => "Open",
    };
    let rounds = crate::sync_loop!(bot, tc, 4, |e| {
        if bot.mine(&e) || e["type"] != "Issue" {
            continue;
        }
        let Some((defect, _)) = map.iter().find(|(_, id)| e["data"]["id"] == id.as_str()).map(|(d, i)| (d.clone(), i.clone())) else { continue };
        let want = status_of(e["data"]["state"]["type"].as_str().unwrap_or_default());
        if tc.get(&defect).fields.get("status") != Some(&json!(want)) {
            tc.set("TestCollab sync", &defect, "status", json!(want));
        }
    }, |x| {
        if x.author == "TestCollab sync" {
            continue;
        }
        match (x.kind, x.field.as_deref()) {
            ("created", _) if x.item == d2 => {
                bot.attach(s_(&existing["id"]).as_str(), &tc.url(&x.item), &format!("TestCollab {}", x.item), json!({"defect": x.item})).await;
                map.insert(x.item.clone(), s_(&existing["id"]));
            }
            ("created", _) => {
                let i = bot.create(json!({"teamId": s.team, "projectId": "mobile", "title": x.value["title"], "description": format!("{}\n\n[{} in TestCollab]({})", s_(&x.value["steps"]), x.item, tc.url(&x.item))})).await;
                bot.attach(s_(&i["id"]).as_str(), &tc.url(&x.item), &format!("TestCollab {}", x.item), json!({"defect": x.item})).await;
                map.insert(x.item.clone(), s_(&i["id"]));
            }
            ("updated", Some("status")) if x.value == "Reopened" => {
                let id = map[&x.item].clone();
                bot.update(&id, json!({"stateId": todo})).await;
            }
            _ => {}
        }
    });
    assert!(rounds <= 3, "{rounds}");
    assert_eq!(map.len(), 2);
    assert_eq!(s.issue_count(), 2, "the linked defect reused TNG-1");

    // A developer starts and fixes the crash: the defect follows.
    let (_, _, dev_key) = teammate(&s, "Dev Kim", "dev@example.com");
    let dev = person(&s, &dev_key);
    let crash = map[&d1].clone();
    move_to(&dev, &crash, &started).await;
    move_to(&dev, &crash, &state_named(&dev, "Done").await).await;
    let rounds = crate::sync_loop!(bot, tc, 3, |e| {
        if bot.mine(&e) || e["type"] != "Issue" {
            continue;
        }
        let Some(defect) = map.iter().find(|(_, id)| e["data"]["id"] == id.as_str()).map(|(d, _)| d.clone()) else { continue };
        let want = status_of(e["data"]["state"]["type"].as_str().unwrap_or_default());
        if tc.get(&defect).fields.get("status") != Some(&json!(want)) {
            tc.set("TestCollab sync", &defect, "status", json!(want));
        }
    }, |_x| {});
    assert!(rounds <= 2);
    assert_eq!(tc.get(&d1).fields["status"], "Fixed");
    // Re-test fails: QA reopens the defect and the issue goes back to Todo; the echo of that
    // write is TestCollab's own and does not bounce.
    tc.set("Priya (QA)", &d1, "status", json!("Reopened"));
    let rounds = crate::sync_loop!(bot, tc, 4, |e| {
        if bot.mine(&e) || e["type"] != "Issue" {
            continue;
        }
        let _ = e;
    }, |x| {
        if x.author != "TestCollab sync" && x.field.as_deref() == Some("status") && x.value == "Reopened" {
            let id = map[&x.item].clone();
            bot.update(&id, json!({"stateId": todo})).await;
        }
    });
    assert!(rounds <= 3);
    assert_eq!(s_(&s.issue(&crash)["state_id"]), todo);
    let i = read(&bot.api, &crash).await;
    assert_eq!(i["attachments"]["nodes"][0]["url"], tc.url(&d1).as_str());
    assert_eq!(i["project"]["name"], "Mobile 3.0");
}

// ---- DIR-215 Kualitee --------------------------------------------------------------------------

/// DIR-215 Kualitee: an admin pastes a personal access token and saves; Kualitee imports the
/// team's issues as Defects, then keeps both sides in step with its fixed field mapping (title,
/// description, status). Defects created in Kualitee become issues; status changes flow both
/// ways. Kualitee's docs mention no webhooks, so its sync polls `updatedAt`; a change it made
/// itself is not sent back.
#[tokio::test]
async fn dir_215_kualitee_two_way_defects() {
    let s = Server::start().await;
    let api = bug_kit::keyed(&s, "Kualitee").api;
    let me = viewer(&api).await;
    s.api_key().create_issue(json!({"teamId": s.team, "title": "Report export times out", "description": "Over 10k rows"})).await;
    s.api_key().create_issue(json!({"teamId": s.team, "title": "Wrong currency symbol"})).await;
    // Hard-coded mapping.
    let to_k = |ty: &str| match ty {
        "completed" => "Closed",
        "canceled" => "Rejected",
        "started" => "In Progress",
        _ => "New",
    };
    let todo = state_named(&api, "Todo").await;
    let started = state_named(&api, "In Progress").await;
    let done = state_named(&api, "Done").await;
    let from_k = |st: &str| match st {
        "Closed" => done.clone(),
        "In Progress" => started.clone(),
        _ => todo.clone(),
    };
    let mut k = External::new("DF", "https://acme.kualitee.com/defects/");
    let mut map: BTreeMap<String, String> = BTreeMap::new(); // defect -> issue id
    const POLL: &str = "query($f: IssueFilter) { issues(filter: $f, first: 100) { nodes { id identifier title description updatedAt state { type } attachments { nodes { url } } } } }";
    // Initial import.
    let all = api.ok(POLL, json!({"f": {"team": {"key": {"eq": "TNG"}}}})).await;
    let mut last = String::new();
    for n in all["issues"]["nodes"].as_array().unwrap() {
        let id = k.create("Kualitee sync", json!({"title": n["title"], "description": n["description"], "status": to_k(n["state"]["type"].as_str().unwrap())}));
        attach(&api, s_(&n["id"]).as_str(), &k.url(&id), &format!("Kualitee {id}"), "Defect", json!({"defect": id})).await;
        map.insert(id, s_(&n["id"]));
        last = last.max(s_(&n["updatedAt"]));
    }
    k.take_events();
    assert_eq!(k.items.len(), 2);

    // One sync pass: Kualitee's changes go to Tangent, then Tangent's changes since the last poll
    // come to Kualitee (skipping the ones it made itself).
    async fn pass(api: &ApiKeyClient, me: &str, k: &mut External, map: &mut BTreeMap<String, String>, last: &mut String, team: &str, from_k: &dyn Fn(&str) -> String, to_k: &dyn Fn(&str) -> &'static str) -> usize {
        let mut changes = 0;
        for x in k.take_events() {
            if x.author == "Kualitee sync" {
                continue;
            }
            changes += 1;
            match (x.kind, x.field.as_deref()) {
                ("created", _) => {
                    let i = api.create_issue(json!({"teamId": team, "title": x.value["title"], "description": x.value["description"], "stateId": from_k(x.value["status"].as_str().unwrap_or("New"))})).await;
                    attach(api, s_(&i["id"]).as_str(), &k.url(&x.item), &format!("Kualitee {}", x.item), "Defect", json!({"defect": x.item})).await;
                    map.insert(x.item.clone(), s_(&i["id"]));
                }
                ("updated", Some("status")) => {
                    move_to(api, &map[&x.item], &from_k(x.value.as_str().unwrap())).await;
                }
                _ => {}
            }
        }
        let since = api.ok(POLL, json!({"f": {"updatedAt": {"gt": last.clone()}}})).await;
        for n in since["issues"]["nodes"].as_array().unwrap() {
            *last = last.clone().max(s_(&n["updatedAt"]));
            let Some(defect) = map.iter().find(|(_, id)| n["id"] == id.as_str()).map(|(d, _)| d.clone()) else { continue };
            let want = to_k(n["state"]["type"].as_str().unwrap());
            if k.get(&defect).fields.get("status") != Some(&json!(want)) {
                k.set("Kualitee sync", &defect, "status", json!(want));
                changes += 1;
            }
        }
        // What the sync itself wrote into Kualitee is not a change to send back.
        k.take_events();
        let _ = me;
        changes
    }
    // A tester logs a defect in Kualitee; a developer starts and closes an imported one.
    let new = k.create("Omar (QA)", json!({"title": "Date picker skips February", "description": "Pick 31 Jan, press next", "status": "New"}));
    let export = map.iter().find(|(d, _)| k.get(d).fields["title"] == "Report export times out").map(|(d, i)| (d.clone(), i.clone())).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    move_to(&s.api_key(), &export.1, &started).await;
    let mut rounds = 0;
    loop {
        rounds += 1;
        assert!(rounds <= 4, "the sync did not settle");
        if pass(&api, &me, &mut k, &mut map, &mut last, &s.team, &from_k, &to_k).await == 0 {
            break;
        }
    }
    assert_eq!(k.get(&export.0).fields["status"], "In Progress");
    let filed = s.issue(&map[&new]);
    assert_eq!((s_(&filed["title"]), s_(&filed["state_id"])), ("Date picker skips February".into(), todo.clone()));
    // Kualitee closes the new defect after verifying the fix; the issue follows; and the
    // developer's own close of the export issue reaches Kualitee.
    k.set("Omar (QA)", &new, "status", json!("Closed"));
    move_to(&s.api_key(), &export.1, &done).await;
    let mut rounds = 0;
    loop {
        rounds += 1;
        assert!(rounds <= 4, "the sync did not settle");
        if pass(&api, &me, &mut k, &mut map, &mut last, &s.team, &from_k, &to_k).await == 0 {
            break;
        }
    }
    assert_eq!(s_(&s.issue(&map[&new])["state_id"]), done);
    assert_eq!(k.get(&export.0).fields["status"], "Closed");
    assert_eq!(s.issue_count(), 3);
    assert_eq!(k.items.len(), 3);
}

// ---- DIR-217 TestMu AI -------------------------------------------------------------------------

/// DIR-217 TestMu AI (formerly LambdaTest): an API token pasted under Integrations › Bug
/// Tracker. During a real-time browser test, "Mark as bug" files the issue in one click into the
/// chosen team and project: the annotated screenshot, the bug details and the test configuration
/// (browser, OS, resolution, URL), with a link back to the session.
#[tokio::test]
async fn dir_217_testmu_one_click_bug() {
    let s = Server::start().await;
    s.native(&[m("projects", "site", "create", json!({"name": "Marketing site", "status": "started", "team_ids": [s.team]}))]);
    let t = bug_kit::keyed(&s, "TestMu AI");
    let setup = t.setup().await;
    let project = s_(&setup["projects"]["nodes"].as_array().unwrap().iter().find(|p| p["name"] == "Marketing site").unwrap()["id"]);
    let team = t.team_id("TNG").await;
    let session = "https://app.testmuai.com/test?testID=RT-55021";
    let f = t
        .send(
            &team,
            Report {
                title: "Hero video overlaps the sign-up button".into(),
                body: "Marked as bug during a real-time test. The video covers the button below 1280 px.".into(),
                evidence: vec![ev("Annotated screenshot", PNG, "image/png", "rt-55021.png")],
                details: details(&[("Browser", "Edge 131"), ("OS", "Windows 11"), ("Resolution", "1280x800"), ("URL", "https://acme.test/")]),
                input: json!({"projectId": project, "labelIds": [label(&s, "Bug")], "priority": 3}),
                link: link(session, "TestMu AI real-time test", "Edge 131 · Windows 11 · 1280x800", json!({"testID": "RT-55021"})),
            },
        )
        .await;
    check(&s, &t, &f).await;
    assert_eq!(f.issue["project"]["name"], "Marketing site");
    let d = s_(&s.issue(s_(&f.issue["id"]).as_str())["description"]);
    assert!(d.contains("| Resolution | 1280x800 |") && d.contains("![Annotated screenshot]"), "{d}");
}

// ---- DIR-218 Reflect ---------------------------------------------------------------------------

/// DIR-218 Reflect: Connect, approve access (OAuth), pick the default team. From a test run,
/// "Create Issue" files an issue in that team with the failing step, the steps that ran, the
/// console and network logs and the run's video, linked back to the run.
#[tokio::test]
async fn dir_218_reflect_issue_from_test_run() {
    let s = Server::start().await;
    let app = s.public_oauth_app("Reflect").await;
    let api = app.authorize_confidential("read,write").await;
    let t = Tool { name: "Reflect".into(), api, base: s.base.clone() };
    let default_team = t.team_id("TNG").await;
    let run = "https://app.reflect.run/runs/48213";
    let steps = ["Navigate to /pricing", "Click \"Yearly\"", "Assert text \"$96/yr\" visible"];
    let mut body = String::from("Test **Pricing toggle** failed at step 3.\n\n");
    for (n, st) in steps.iter().enumerate() {
        body.push_str(&format!("{}. {st}{}\n", n + 1, if n == 2 { " ✗" } else { " ✓" }));
    }
    let f = t
        .send(
            &default_team,
            Report {
                title: "Reflect: Pricing toggle failed at \"Assert text $96/yr visible\"".into(),
                body,
                evidence: vec![
                    ev("Run video", &webm("reflect-48213"), "video/webm", "run-48213.webm"),
                    ev("Console log", &console_log(&["TypeError: price is undefined at toggle.js:12"]), "text/plain", "console.log"),
                    ev("Network log", &bug_kit::har("https://acme.test/api/prices", 500), "application/json", "network.har"),
                ],
                details: details(&[("Suite", "Nightly"), ("Browser", "Chrome")]),
                input: json!({"labelIds": [label(&s, "Bug")]}),
                link: link(run, "Reflect test run #48213", "Failed · step 3 of 3", json!({"run": 48213, "test": "Pricing toggle"})),
            },
        )
        .await;
    check(&s, &t, &f).await;
    let stored = s.issue(s_(&f.issue["id"]).as_str());
    assert_eq!(stored["team_id"], json!(s.team));
    assert!(s_(&stored["description"]).contains("3. Assert text \"$96/yr\" visible ✗"));
}

// ---- DIR-330 TestOrchestrator ------------------------------------------------------------------

/// DIR-330 TestOrchestrator: a workspace admin authorizes it once (OAuth app install, refreshed
/// tokens, disconnect revokes). Test cases, runs and exploratory sessions get issues attached by
/// a live keyword search, and the issue gets a link back; "Generate tests" drafts test cases from
/// an issue. When a run closes with the QA Agent on, it posts a run summary on each linked issue
/// and takes the low-risk actions itself (a regression moves to In Progress and gets a needs-fix
/// label); a bug sub-issue waits for approval and is created once approved.
#[tokio::test]
async fn dir_330_testorchestrator_results_posted_back() {
    let s = Server::start().await;
    crate::mcp_kit::make_owner(&s);
    s.native(&[m("labels", "needs-fix", "create", json!({"team_id": s.team, "name": "needs-fix"}))]);
    let invoices = s.api_key().create_issue(json!({"teamId": s.team, "title": "Invoice PDF download", "description": "Users download any past invoice as a PDF from Billing."})).await;
    let refunds = s.api_key().create_issue(json!({"teamId": s.team, "title": "Partial refunds"})).await;
    s.native(&[m("issues", s_(&invoices["id"]).as_str(), "update", json!({"state_id": s.state("completed")}))]);
    let mut bot = Bot::install(&s, "TestOrchestrator", "read,write").await;
    bot.tokens.refresh().await;
    bot.api = bot.tokens.api.clone_client();
    bot.inbox.next().await;
    let to = "https://app.testorchestrator.example/acme";

    // Link from a test case by live search; the issue gets a link back.
    let found = bot.ok("query($t: String!) { searchIssues(term: $t, first: 5) { nodes { id identifier title } } }", json!({"t": "invoice"})).await;
    let hit = found["searchIssues"]["nodes"][0].clone();
    assert_eq!(hit["id"], invoices["id"]);
    bot.attach(s_(&hit["id"]).as_str(), &format!("{to}/cases/TC-101"), "TestOrchestrator TC-101 Download invoice PDF", json!({"entity": "case"})).await;
    bot.attach(s_(&refunds["id"]).as_str(), &format!("{to}/sessions/EX-9"), "TestOrchestrator exploratory session EX-9", json!({"entity": "session"})).await;
    // "Generate tests" in the issue's sidebar: the app's own issue action. Its owner adds it to
    // the app; anyone who sees the issue (and isn't a guest) gets it there while the app is
    // installed and can see the issue; using it sends the app an `AppIssueAction` delivery with
    // the issue and the person, and the app drafts cases from the description and posts back.
    let client = bot.tokens.client_id.clone();
    let put = |body: Value| {
        let (s, client) = (&s, client.clone());
        async move {
            let res = s.http.put(format!("{}/api/oauth/apps/{client}/issue-actions", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
            (res.status().as_u16(), serde_json::from_slice::<Value>(&res.bytes().await.unwrap()).unwrap())
        }
    };
    let (st, bad) = put(json!({"actions": [{"key": "Generate tests!", "label": "Generate tests"}]})).await;
    assert_eq!(st, 400, "{bad}");
    let (st, saved) = put(json!({"actions": [{"key": "generate-tests", "label": "Generate tests", "description": "Draft test cases from this issue"}]})).await;
    assert_eq!(st, 200, "{saved}");
    let actions_url = format!("{}/api/issues/{}/app-actions", s.base, s_(&invoices["id"]));
    let response = s.http.get(&actions_url).bearer_auth(&s.token).send().await.unwrap();
    let listed: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    let a = &listed["actions"][0];
    assert_eq!((a["app"].as_str(), a["label"].as_str(), a["key"].as_str()), (Some("TestOrchestrator"), Some("Generate tests"), Some("generate-tests")), "{listed}");
    let res = s.http.post(format!("{actions_url}/{}/generate-tests", a["app_id"].as_str().unwrap())).bearer_auth(&s.token).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 202);
    let got = bot.inbox.next().await;
    let ev = got.iter().find(|e| e["type"] == "AppIssueAction").unwrap_or_else(|| panic!("the app hears about it: {got:?}"));
    assert_eq!((ev["action"].as_str(), ev["actionKey"].as_str()), (Some("triggered"), Some("generate-tests")));
    assert_eq!(ev["issue"]["id"], invoices["id"]);
    assert_eq!(ev["actor"]["name"], "Ada Admin");
    // The app drafts cases from the issue it was handed and links them back.
    let source = bot.issue(s_(&ev["issueId"]).as_str()).await;
    let drafted: Vec<String> = vec![format!("Download the latest invoice ({})", s_(&source["identifier"])), "Download an invoice from last year".into(), "PDF opens with the right totals".into()];
    bot.comment(s_(&ev["issueId"]).as_str(), &format!("**Drafted {} test cases** from this issue:\n\n{}", drafted.len(), drafted.iter().map(|d| format!("- {d}")).collect::<Vec<_>>().join("\n"))).await;
    bot.inbox.next().await;
    // An action the app doesn't offer is 404.
    let res = s.http.post(format!("{actions_url}/{}/nope", a["app_id"].as_str().unwrap())).bearer_auth(&s.token).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 404);

    // Run R-31 closes: TC-101 regressed (the issue is Done), EX-9's session passed.
    let results = [(s_(&invoices["id"]), "TC-101", false), (s_(&refunds["id"]), "EX-9", true)];
    let in_progress = state_named(&bot.api, "In Progress").await;
    let needs_fix = bug_kit::label(&s, "needs-fix");
    let mut queue: Vec<(String, String)> = vec![]; // approval queue: (issue, action)
    for (issue, case, passed) in &results {
        let i = bot.issue(issue).await;
        bot.comment(issue, &format!("**Run R-31 closed** — {case}: {}.\n\n[Run summary]({to}/runs/R-31)", if *passed { "passed" } else { "failed" })).await;
        if !*passed && i["state"]["type"] == "completed" {
            bot.update(issue, json!({"stateId": in_progress, "addedLabelIds": [needs_fix]})).await;
            queue.push((issue.clone(), "create bug sub-issue".into()));
        }
    }
    // An admin approves the queued action.
    for (issue, action) in queue.drain(..) {
        assert_eq!(action, "create bug sub-issue");
        bot.create(json!({"teamId": s.team, "parentId": issue, "title": "Regression: invoice PDF download fails (R-31, TC-101)", "labelIds": [label(&s, "Bug")]})).await;
    }
    let writes = bot.writes;
    let rounds = settle!(bot, 2, |e| {
        assert!(bot.mine(&e), "only its own writes come back: {e}");
    });
    assert!(rounds <= 1);
    assert_eq!(bot.writes, writes);
    let inv = read(&bot.api, s_(&invoices["id"]).as_str()).await;
    assert_eq!(s_(&inv["state"]["name"]), "In Progress");
    assert_eq!(label_names(&inv), vec!["needs-fix"]);
    assert!(inv["comments"]["nodes"].as_array().unwrap().iter().any(|c| s_(&c["body"]).contains("TC-101: failed")));
    assert!(inv["comments"]["nodes"].as_array().unwrap().iter().any(|c| s_(&c["body"]).contains("Drafted 3 test cases")), "posted back after the sidebar action");
    assert_eq!(inv["comments"]["nodes"][0]["user"]["id"], bot.me.as_str(), "posted as the app");
    assert_eq!(inv["children"]["nodes"].as_array().unwrap().len(), 1);
    let rf = read(&bot.api, s_(&refunds["id"]).as_str()).await;
    assert!(s_(&rf["comments"]["nodes"][0]["body"]).contains("EX-9: passed"));
    assert_eq!(s_(&rf["state"]["name"]), "Todo", "a pass changes nothing");
    // A still-open issue must not let an app act after its team access is removed.
    s.store.with_conn(|c| c.execute("UPDATE app_installs SET team_reach = '[]' WHERE client_id = ?1", [&client])).unwrap();
    let response = s.http.get(&actions_url).bearer_auth(&s.token).send().await.unwrap();
    let hidden: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(hidden["actions"], json!([]));
    let stale = s.http.post(format!("{actions_url}/{client}/generate-tests")).bearer_auth(&s.token).send().await.unwrap();
    assert_eq!(stale.status().as_u16(), 404);
    let anonymous = s.http.get(&actions_url).send().await.unwrap();
    assert_eq!(anonymous.status().as_u16(), 401);
    // Disconnect revokes.
    bot.tokens.revoke().await;
    let after = bot.tokens.api.gql("{ viewer { id } }", json!({})).await;
    assert!(after.get("errors").is_some() || after["data"]["viewer"].is_null(), "{after}");
}

// ---- DIR-340 Test Management by Testsigma ------------------------------------------------------

/// DIR-340 Test Management by Testsigma: an admin points a webhook at Testsigma and pairs a
/// Testsigma project with the team; Testsigma reads through its OAuth grant. When a cycle starts
/// (the previous one rolls over and the Cycle webhook arrives), it generates test cases for every
/// issue in the active cycle and links each issue to them for traceability; a single issue can be
/// generated by hand too. A failed test auto-logs a bug with reproduction steps and the source
/// issue's acceptance criteria, in the same cycle.
#[tokio::test]
async fn dir_340_testsigma_cycle_tests_traceable() {
    let s = Server::start().await;
    let hook = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&hook.url, &["Cycle", "Issue"]).await;
    // Cycles on; cycle 1 runs now with two issues; cycle 2 is next.
    let start = s.store.now_ms();
    s.store.set_now(Some(start));
    s.native(&[m("teams", &s.team, "update", json!({"cycles_enabled": true, "cycle_duration_weeks": 1, "upcoming_cycle_count": 1}))]);
    let cycles: Vec<String> = s.store.with_conn(|c| {
        let mut st = c.prepare("SELECT id FROM cycles WHERE team_id = ?1 ORDER BY number").unwrap();
        st.query_map([&s.team], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    });
    s.native(&[
        m("issues", "a", "create", json!({"team_id": s.team, "title": "Two-factor sign-in", "description": "Acceptance criteria:\n- A code is asked after the password\n- Wrong codes are refused", "cycle_id": cycles[0], "state_id": s.state("completed")})),
        m("issues", "b", "create", json!({"team_id": s.team, "title": "Session timeout", "description": "Acceptance criteria:\n- Idle 30 minutes signs out", "cycle_id": cycles[1]})),
        m("issues", "c", "create", json!({"team_id": s.team, "title": "Remember device", "description": "Acceptance criteria:\n- Skip the code for 30 days", "cycle_id": cycles[1]})),
    ]);
    hook.settle().await;
    let seen_before = hook.settle().await;
    // The first cycle ends and cycle 2 starts.
    let ends: String = s.store.with_conn(|c| c.query_row("SELECT ends_at FROM cycles WHERE id = ?1", [&cycles[0]], |r| r.get(0)).unwrap());
    let ends = tangent_server::time::parse_ts(&ends).expect("a timestamp");
    s.store.set_now(Some(ends + 60_000));
    s.store.tick().unwrap();
    s.store.set_now(None);
    let mut started = None;
    for _ in 0..40 {
        let all = hook.verified(&secret, seen_before + 1).await;
        if all[seen_before..].iter().any(|p| p["type"] == "Cycle") {
            started = Some(());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(started.is_some(), "a Cycle event arrives at the rollover");
    // Testsigma acts at that moment (the server's clock stays there for the rest of the test).
    s.store.set_now(Some(ends + 120_000));
    let grant = oauth_user(&s, &s.token, "Testsigma", "read,write").await;
    let api = &grant.api;
    // Testsigma looks up the cycle that is active now and its issues.
    let d = api.ok("{ teams { nodes { key activeCycle { id number issues { nodes { id identifier title description } } } } } }", json!({})).await;
    let team = d["teams"]["nodes"].as_array().unwrap().iter().find(|t| t["key"] == "TNG").unwrap().clone();
    let active = &team["activeCycle"];
    assert_eq!(active["id"], json!(cycles[1]), "cycle 2 is active");
    let issues = active["issues"]["nodes"].as_array().unwrap().clone();
    let titles: Vec<String> = issues.iter().map(|i| s_(&i["title"])).collect();
    assert!(titles.contains(&"Session timeout".to_string()) && titles.contains(&"Remember device".to_string()) && !titles.contains(&"Two-factor sign-in".to_string()), "{titles:?}");
    let mut cases: BTreeMap<String, Vec<String>> = BTreeMap::new(); // issue -> test case ids
    let mut n = 100;
    for i in &issues {
        let criteria: Vec<&str> = i["description"].as_str().unwrap_or_default().lines().filter_map(|l| l.strip_prefix("- ")).collect();
        let ids: Vec<String> = criteria.iter().map(|_| {
            n += 1;
            format!("TC-{n}")
        }).collect();
        attach(api, s_(&i["id"]).as_str(), &format!("https://testsigma.example/acme/requirements/{}", s_(&i["identifier"])), "Testsigma test cases", &format!("{} generated · Cycle {}", ids.len(), active["number"]), json!({"testCases": ids, "cycle": active["number"]})).await;
        cases.insert(s_(&i["identifier"]), ids);
    }
    // One issue generated by hand, with a prompt (outside the cycle).
    let a = read(api, "TNG-1").await;
    attach(api, s_(&a["id"]).as_str(), "https://testsigma.example/acme/requirements/TNG-1", "Testsigma test cases", "2 generated · on request", json!({"testCases": ["TC-201", "TC-202"], "prompt": "cover lockout"})).await;
    // A failed test: Atto logs a bug in the same cycle, related to its source.
    let src = issues.iter().find(|i| i["title"] == "Session timeout").unwrap();
    let bug = api
        .create_issue(json!({
            "teamId": s.team, "cycleId": active["id"], "labelIds": [label(&s, "Bug")],
            "title": "Session timeout: still signed in after 35 idle minutes",
            "description": format!("Failed test {} (generated from {}).\n\n**Steps**\n1. Sign in\n2. Stay idle 35 minutes\n3. Reload\n\n**Acceptance criteria**\n{}", cases[&s_(&src["identifier"])][0], s_(&src["identifier"]), s_(&src["description"])),
        }))
        .await;
    let now = read(api, s_(&bug["id"]).as_str()).await;
    if !now["relations"]["nodes"].as_array().unwrap().iter().any(|r| r["relatedIssue"]["identifier"] == src["identifier"]) {
        api.ok("mutation($i: IssueRelationCreateInput!) { issueRelationCreate(input: $i) { success } }", json!({"i": {"issueId": bug["id"], "relatedIssueId": src["id"], "type": "related"}})).await;
    }
    let b = read(api, s_(&bug["id"]).as_str()).await;
    assert_eq!(b["cycle"]["id"], json!(cycles[1]));
    assert!(s_(&b["description"]).contains("Idle 30 minutes signs out"));
    // Traceability: each cycle issue links its test cases.
    let st = read(api, s_(&src["id"]).as_str()).await;
    assert_eq!(st["attachments"]["nodes"][0]["metadata"]["testCases"], json!(cases[&s_(&src["identifier"])]));
    assert_eq!(cases.values().map(Vec::len).sum::<usize>(), 2);
    s.store.set_now(None);
}
