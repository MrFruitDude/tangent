//! AI code reviewers and test writers that read issue context for a pull request (wave 20,
//! testing-tools): Tusk, Qodo and CodeRabbit. Each is authorized for the workspace with OAuth.
//! A pull request is opened on GitHub (a signed `pull_request` delivery replayed to Tangent's
//! GitHub connector, which links it to its issue as a pull-request attachment); the product finds
//! the issue the way its docs say (an identifier in the title, branch or description, or the
//! issue's URL), checks it against the pull-request link Tangent recorded (`attachmentsForURL`),
//! and reads the issue's title and description. GitHub is played in the test; only Tangent is
//! real. Where the product writes to the tracker (CodeRabbit's "create issue"), it does so with
//! its own grant.

use crate::agents_kit::{Hub, hub};
use crate::kit::*;
use crate::mcp_kit::oauth_user;
use crate::testing::issue_keys;
use serde_json::{Value, json};

fn s_(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

/// A pull request as GitHub sends it, linked by Tangent's GitHub connector. Returns its URL.
async fn open_pr(h: &Hub, number: u64, title: &str, branch: &str, body: &str) -> String {
    let mut p = fixture_json("github/pull_request_opened.json");
    let repo = s_(&p["repository"]["full_name"]);
    let url = format!("https://github.com/{repo}/pull/{number}");
    let pr = &mut p["pull_request"];
    pr["number"] = json!(number);
    pr["title"] = json!(title);
    pr["body"] = json!(body);
    pr["html_url"] = json!(url);
    pr["head"]["ref"] = json!(branch);
    pr["head"]["sha"] = json!(format!("{number:07x}"));
    p["number"] = json!(number);
    h.github("pull_request", &p).await;
    url
}

const CONTEXT: &str = "query($id: String!) { issue(id: $id) { id identifier title description url } }";
const LINKED: &str = "query($u: String!) { attachmentsForURL(url: $u) { nodes { sourceType metadata issue { id identifier } } } }";

/// The issue a pull request's link on Tangent points at (the GitHub connector's attachment).
async fn linked_issue(api: &ApiKeyClient, pr_url: &str) -> Vec<String> {
    let d = api.ok(LINKED, json!({"u": pr_url})).await;
    d["attachmentsForURL"]["nodes"].as_array().unwrap().iter().map(|n| s_(&n["issue"]["identifier"])).collect()
}

/// The bullet lines of a description: the requirements these products read.
fn bullets(description: &str) -> Vec<String> {
    description.lines().filter_map(|l| l.trim().strip_prefix("- ")).map(str::to_string).collect()
}

fn denied(v: &Value) -> bool {
    v.get("errors").is_some()
}

// ---- DIR-055 Tusk ------------------------------------------------------------------------------

/// DIR-055 Tusk: an admin connects once for the workspace ("Authorize Tusk"). For every
/// pull request, Tusk looks for an issue identifier in the title or the branch name, reads the
/// issue's title and description as business context, and writes unit tests for the code paths
/// and edge cases it names. The tests go into the pull request; nothing is written to the
/// tracker, and its read-only grant could not.
#[tokio::test]
async fn dir_055_tusk_unit_tests_from_issue_context() {
    let h = hub().await;
    let s = &h.s;
    s.native(&[
        m("issues", "up", "create", json!({"team_id": s.team, "title": "Retry failed uploads", "description": "Uploads fail on flaky networks.\n\n- Retry up to 3 times with exponential backoff\n- Give up at once on 4xx, except 429\n- Show a toast after the last failure"})),
        m("comments", "c1", "create", json!({"issue_id": "up", "body": "Internal: the CDN team owns the 5xx budget."})),
    ]);
    let pr = open_pr(&h, 51, "Retry failed uploads", "maya/tng-1-retry-uploads", "Adds backoff to the uploader.").await;
    let tusk = oauth_user(s, &s.token, "Tusk", "read").await;

    let keys = issue_keys(&format!("{} {}", "Retry failed uploads", "maya/tng-1-retry-uploads"));
    assert_eq!(keys, vec!["TNG-1"]);
    let issue = tusk.api.ok(CONTEXT, json!({"id": keys[0]})).await["issue"].clone();
    assert_eq!(linked_issue(&tusk.api, &pr).await, vec!["TNG-1"], "the pull request Tangent linked is this issue's");
    // The context: title and description only. Each requirement becomes a test.
    let tests: Vec<String> = bullets(&s_(&issue["description"])).iter().map(|b| format!("it(\"{}\")", b.to_lowercase())).collect();
    assert_eq!(tests, vec!["it(\"retry up to 3 times with exponential backoff\")", "it(\"give up at once on 4xx, except 429\")", "it(\"show a toast after the last failure\")"]);
    assert!(!tests.iter().any(|t| t.contains("cdn")), "comments are not context");
    // A pull request with no identifier has no issue context.
    let bare = open_pr(&h, 52, "Bump dependencies", "chore/deps", "").await;
    assert!(issue_keys("Bump dependencies chore/deps").is_empty());
    assert!(linked_issue(&tusk.api, &bare).await.is_empty());
    // Read-only: nothing in the tracker changes.
    let tried = tusk.api.gql("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": issue["id"], "body": "Tusk generated 3 tests"}})).await;
    assert!(denied(&tried), "{tried}");
    assert_eq!(s.comments("up").len(), 1);
}

// ---- DIR-062 Qodo ------------------------------------------------------------------------------

/// DIR-062 Qodo: connected from the Qodo admin portal. It finds issue IDs in the branch name or
/// the pull request description, reads the issue's requirements and reports each as fully
/// compliant, partially compliant or needing verification; with no linked issue it can infer
/// requirements from the code instead. The review goes to the pull request, not the tracker.
#[tokio::test]
async fn dir_062_qodo_reviews_against_issue_requirements() {
    let h = hub().await;
    let s = &h.s;
    s.native(&[m(
        "issues",
        "exp",
        "create",
        json!({"team_id": s.team, "title": "CSV export for reports", "description": "- Export the visible columns\n- Use the workspace's date format\n- Stream files over 10 MB"}),
    )]);
    let body = "Implements TNG-1.\n\nAdds an Export button to reports.";
    let pr = open_pr(&h, 61, "Report export", "feature/export-button", body).await;
    let qodo = oauth_user(s, &s.token, "Qodo", "read").await;
    let keys = issue_keys(&format!("feature/export-button\n{body}"));
    assert_eq!(keys, vec!["TNG-1"], "found in the description");
    assert_eq!(linked_issue(&qodo.api, &pr).await, vec!["TNG-1"]);
    let issue = qodo.api.ok(CONTEXT, json!({"id": keys[0]})).await["issue"].clone();
    // What the diff does (played): columns and date format done, streaming partly.
    let diff = ["exports visible columns", "formats dates with workspace setting", "buffers file in memory (streams under 1 MB only)"];
    let verdicts: Vec<(String, &str)> = bullets(&s_(&issue["description"]))
        .into_iter()
        .map(|r| {
            let v = if r.contains("visible columns") || r.contains("date format") {
                "fully compliant"
            } else if diff.iter().any(|d| d.contains("streams")) {
                "partially compliant"
            } else {
                "requires further verification"
            };
            (r, v)
        })
        .collect();
    assert_eq!(verdicts.iter().map(|v| v.1).collect::<Vec<_>>(), vec!["fully compliant", "fully compliant", "partially compliant"]);
    // A pull request without an issue: requirements inferred from the code.
    let other = open_pr(&h, 62, "Tidy imports", "tidy", "").await;
    assert!(issue_keys("tidy\n").is_empty() && linked_issue(&qodo.api, &other).await.is_empty());
    let tried = qodo.api.gql("mutation($id: String!) { issueUpdate(id: $id, input: { title: \"x\" }) { success } }", json!({"id": issue["id"]})).await;
    assert!(denied(&tried), "{tried}");
}

// ---- DIR-084 CodeRabbit ------------------------------------------------------------------------

/// DIR-084 CodeRabbit: the tracker toggle in CodeRabbit's Integrations, then OAuth. A pull request
/// names its issue by key in the title or branch, on a "Closes" line in the description, or by
/// the issue's URL. CodeRabbit reads the linked issues' titles and descriptions (not comments),
/// builds a table of objectives and marks each addressed, not addressed or unclear. Asked in a
/// review comment, it creates an issue with the review context and links it to the comment. It
/// also indexes the workspace's issues, page by page.
#[tokio::test]
async fn dir_084_coderabbit_checks_prs_against_linked_issues() {
    let h = hub().await;
    let s = &h.s;
    s.native(&[
        m("issues", "a", "create", json!({"team_id": s.team, "title": "Rate-limit the login endpoint", "description": "- 5 attempts per minute per IP\n- Return 429 with Retry-After\n- Log blocked attempts"})),
        m("issues", "b", "create", json!({"team_id": s.team, "title": "Lock accounts after repeated failures", "description": "- Lock after 10 failures in an hour"})),
        m("comments", "ca", "create", json!({"issue_id": "a", "body": "Also add a captcha (not in scope)."})),
    ]);
    let issue_url = format!("{}/issue/TNG-2", s.base);
    let body = format!("Closes TNG-1\n\nRelated: {issue_url}");
    let pr = open_pr(&h, 71, "Login rate limit", "sec/login-rate-limit", &body).await;
    let rabbit = oauth_user(s, &s.token, "CodeRabbit", "read,issues:create").await;

    // Linked issues: the "Closes" key and the issue URL.
    let mut keys = issue_keys(&format!("Login rate limit sec/login-rate-limit {}", body.lines().filter(|l| l.starts_with("Closes")).collect::<Vec<_>>().join(" ")));
    for word in body.split_whitespace() {
        if let Some(rest) = word.strip_prefix(&format!("{}/issue/", s.base)) {
            keys.push(rest.to_string());
        }
    }
    assert_eq!(keys, vec!["TNG-1", "TNG-2"]);
    assert_eq!(linked_issue(&rabbit.api, &pr).await, vec!["TNG-1"], "the closing keyword linked TNG-1 on Tangent");
    let mut objectives: Vec<(String, String, &str)> = vec![];
    let diff = ["5 attempts per minute per ip", "return 429 with retry-after"];
    for k in &keys {
        let i = rabbit.api.ok(CONTEXT, json!({"id": k})).await["issue"].clone();
        for o in bullets(&s_(&i["description"])) {
            let lower = o.to_lowercase();
            let mark = if diff.contains(&lower.as_str()) {
                "✅"
            } else if lower.contains("log") {
                "❓"
            } else {
                "❌"
            };
            objectives.push((s_(&i["identifier"]), o, mark));
        }
    }
    let table: Vec<String> = objectives.iter().map(|(k, o, m)| format!("| {k} | {o} | {m} |")).collect();
    assert_eq!(
        table,
        vec!["| TNG-1 | 5 attempts per minute per IP | ✅ |", "| TNG-1 | Return 429 with Retry-After | ✅ |", "| TNG-1 | Log blocked attempts | ❓ |", "| TNG-2 | Lock after 10 failures in an hour | ❌ |"]
    );
    assert!(!table.iter().any(|r| r.contains("captcha")), "comments are not read");

    // "@coderabbitai create an issue" in a review comment.
    let review = format!("{pr}#discussion_r9001");
    let d = rabbit
        .api
        .ok(
            "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success issue { id identifier } } }",
            json!({"i": {"teamId": s.team, "title": "Log blocked login attempts", "description": format!("Raised in review of [#71 Login rate limit]({pr}) at `src/auth/limit.ts:42`.\n\nThe limiter blocks but nothing is logged.")}}),
        )
        .await;
    let made = d["issueCreate"]["issue"].clone();
    rabbit
        .api
        .ok("mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success } }", json!({"i": {"issueId": made["id"], "url": review, "title": "CodeRabbit review comment", "subtitle": "PR #71"}}))
        .await;
    assert_eq!(linked_issue(&rabbit.api, &review).await, vec![s_(&made["identifier"])]);
    // Its narrow grant files; it does not edit the issue it reviewed.
    let tried = rabbit.api.gql("mutation($id: String!) { issueUpdate(id: $id, input: { title: \"x\" }) { success } }", json!({"id": "TNG-1"})).await;
    assert!(denied(&tried), "{tried}");
    // Indexing: every issue, two per page.
    let mut after: Option<String> = None;
    let mut indexed = vec![];
    loop {
        let d = rabbit.api.ok("query($a: String) { issues(first: 2, after: $a) { nodes { identifier title } pageInfo { hasNextPage endCursor } } }", json!({"a": after})).await;
        indexed.extend(d["issues"]["nodes"].as_array().unwrap().iter().map(|n| s_(&n["identifier"])));
        if d["issues"]["pageInfo"]["hasNextPage"] != true {
            break;
        }
        after = d["issues"]["pageInfo"]["endCursor"].as_str().map(str::to_string);
    }
    indexed.sort();
    assert_eq!(indexed, vec!["TNG-1", "TNG-2", "TNG-3"]);
}
