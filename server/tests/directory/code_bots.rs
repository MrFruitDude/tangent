//! Code, release and spec bots (wave 15, process-bots-sync): products that bring GitHub
//! activity, source TODOs, releases, specs and hosted files into issues through the GraphQL
//! API. GitHub, Slack and each product's own records are played in the test; only Tangent is
//! real. Where the product also listens to Tangent's webhooks, its handler runs until the
//! deliveries stop (`settle!`).

use crate::bots_kit::*;
use crate::kit::*;
use crate::mcp_kit::{CALLBACK, consent, exchange, register, tokens};
use crate::settle;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn s_(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

const BRANCH_SEARCH: &str = "query($b: String!) { issueVcsBranchSearch(branchName: $b) { id identifier title url state { name type } } }";

/// The issue a branch belongs to, through `issueVcsBranchSearch`.
async fn issue_for_branch(bot: &mut Bot, branch: &str) -> Option<Value> {
    let d = bot.ok(BRANCH_SEARCH, json!({"b": branch})).await;
    let i = d["issueVcsBranchSearch"].clone();
    (!i.is_null()).then_some(i)
}

// ---- DIR-334 Warestack -------------------------------------------------------------------------

/// DIR-334 Warestack: an admin connects it; "Post Actions" pick a repository, event types,
/// conditions and the destination team. Matching GitHub events (pull requests, workflow runs,
/// deployments, protection rule violations) become comments on the related issue, found from
/// the branch. Conditions here: pull requests need two reviewers, and only failed workflow
/// runs are posted. A redelivered GitHub event is posted once; its own comments, which come
/// back as webhooks, are not acted on.
#[tokio::test]
async fn dir_334_warestack_github_events_as_comments() {
    let s = Server::start().await;
    let mut bot = Bot::install(&s, "Warestack", "read,write").await;
    let issue = s.api_key().create_issue(json!({"teamId": s.team, "title": "Export drops the header row"})).await;
    let id = s_(&issue["id"]);
    bot.inbox.next().await;
    struct PostAction {
        repo: &'static str,
        events: &'static [&'static str],
        team: &'static str,
        min_reviewers: usize,
        failed_runs_only: bool,
    }
    let actions = [PostAction { repo: "acme/web", events: &["pull_request", "workflow_run", "deployment_status", "branch_protection_rule"], team: "TNG", min_reviewers: 2, failed_runs_only: true }];
    let deliveries: Vec<(&str, &str, Value)> = vec![
        ("d-1", "pull_request", json!({"action": "opened", "repository": {"full_name": "acme/web"}, "pull_request": {"number": 12, "title": "Keep the header row", "html_url": "https://github.com/acme/web/pull/12", "head": {"ref": "ada/tng-1-export-header"}, "requested_reviewers": [{"login": "sam"}]}})),
        ("d-2", "workflow_run", json!({"action": "completed", "repository": {"full_name": "acme/web"}, "workflow_run": {"name": "CI", "conclusion": "success", "head_branch": "ada/tng-1-export-header", "html_url": "https://github.com/acme/web/actions/runs/1"}})),
        ("d-3", "workflow_run", json!({"action": "completed", "repository": {"full_name": "acme/web"}, "workflow_run": {"name": "CI", "conclusion": "failure", "head_branch": "ada/tng-1-export-header", "html_url": "https://github.com/acme/web/actions/runs/2"}})),
        ("d-3", "workflow_run", json!({"action": "completed", "repository": {"full_name": "acme/web"}, "workflow_run": {"name": "CI", "conclusion": "failure", "head_branch": "ada/tng-1-export-header", "html_url": "https://github.com/acme/web/actions/runs/2"}})),
        ("d-4", "deployment_status", json!({"repository": {"full_name": "acme/web"}, "deployment_status": {"state": "success", "environment": "production", "target_url": "https://web.acme.test"}, "deployment": {"ref": "ada/tng-1-export-header"}})),
        ("d-5", "branch_protection_rule", json!({"action": "violation", "repository": {"full_name": "acme/web"}, "rule": {"name": "Require signed commits"}, "ref": "ada/tng-1-export-header"})),
        ("d-6", "pull_request", json!({"action": "opened", "repository": {"full_name": "acme/marketing"}, "pull_request": {"number": 3, "title": "Copy", "html_url": "https://github.com/acme/marketing/pull/3", "head": {"ref": "tng-1-copy"}, "requested_reviewers": []}})),
    ];
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (delivery, event, p) in &deliveries {
        if !seen.insert(*delivery) {
            continue; // X-GitHub-Delivery already handled
        }
        let Some(rule) = actions.iter().find(|a| p["repository"]["full_name"] == a.repo && a.events.contains(event)) else { continue };
        let (branch, text) = match *event {
            "pull_request" => {
                let pr = &p["pull_request"];
                let reviewers = pr["requested_reviewers"].as_array().map_or(0, Vec::len);
                let note = if reviewers < rule.min_reviewers { format!(" Rule: needs at least {} reviewers (has {reviewers}).", rule.min_reviewers) } else { String::new() };
                (s_(&pr["head"]["ref"]), format!("Pull request [#{} {}]({}) {}.{note}", pr["number"], pr["title"].as_str().unwrap(), pr["html_url"].as_str().unwrap(), p["action"].as_str().unwrap()))
            }
            "workflow_run" => {
                let run = &p["workflow_run"];
                if rule.failed_runs_only && run["conclusion"] != "failure" {
                    continue;
                }
                (s_(&run["head_branch"]), format!("Workflow run [{}]({}) failed.", run["name"].as_str().unwrap(), run["html_url"].as_str().unwrap()))
            }
            "deployment_status" => (s_(&p["deployment"]["ref"]), format!("Deployed to {}: {}.", p["deployment_status"]["environment"].as_str().unwrap(), p["deployment_status"]["state"].as_str().unwrap())),
            _ => (s_(&p["ref"]), format!("Protection rule violated: {}.", p["rule"]["name"].as_str().unwrap())),
        };
        let Some(target) = issue_for_branch(&mut bot, &branch).await else { continue };
        let team = target["identifier"].as_str().unwrap().split('-').next().unwrap().to_string();
        if team != rule.team {
            continue;
        }
        bot.comment(target["id"].as_str().unwrap(), &format!("**GitHub** {text}")).await;
    }
    let writes = bot.writes;
    let rounds = settle!(bot, 2, |e| {
        assert!(bot.mine(&e), "only Warestack's own comments come back: {e}");
    });
    assert!(rounds <= 1);
    assert_eq!(bot.writes, writes);
    let c = s.comments(&id);
    assert_eq!(c.len(), 4, "{c:#?}");
    assert!(c[0].contains("#12") && c[0].contains("needs at least 2 reviewers (has 1)"));
    assert!(c[1].contains("runs/2") && c[1].contains("failed"));
    assert!(c[2].contains("Deployed to production"));
    assert!(c[3].contains("Require signed commits"));
}

// ---- DIR-263 Livecycle -------------------------------------------------------------------------

/// DIR-263 Livecycle: an admin enables it. A new PR playground is connected to an issue by
/// searching for its branch name, and Livecycle comments on the issue with the playground link.
/// A playground whose branch names no issue can be linked by hand. Review feedback a reviewer
/// "Send" becomes a new issue carrying the comment's context and attachments, linked
/// back to the playground thread.
#[tokio::test]
async fn dir_263_livecycle_review_feedback() {
    let s = Server::start().await;
    let mut bot = Bot::install(&s, "Livecycle", "read,write").await;
    let feature = s.api_key().create_issue(json!({"teamId": s.team, "title": "Dark mode for settings"})).await;
    let other = s.api_key().create_issue(json!({"teamId": s.team, "title": "Faster search"})).await;
    bot.inbox.next().await;

    // Playground for PR #31 on a branch naming TNG-1: auto-connected.
    let playground = "https://acme-web-pr-31.livecycle.example";
    let found = issue_for_branch(&mut bot, "feature/tng-1-dark-mode").await.expect("branch names TNG-1");
    assert_eq!(found["id"], feature["id"]);
    bot.comment(found["id"].as_str().unwrap(), &format!("Review playground for PR #31 is ready: {playground}")).await;
    bot.attach(found["id"].as_str().unwrap(), playground, "Livecycle playground · PR #31", json!({"pr": 31})).await;
    // A playground on "quick-fixes" matches nothing; a person links it to TNG-2 from the menu.
    assert!(issue_for_branch(&mut bot, "quick-fixes").await.is_none());
    let manual = bot.issue(other["identifier"].as_str().unwrap()).await;
    bot.comment(manual["id"].as_str().unwrap(), "Review playground for PR #32 is ready: https://acme-web-pr-32.livecycle.example").await;

    // A reviewer's comment on the playground is sent to Tangent.
    let review = json!({"author": "Mia (design)", "text": "The toggle is unreadable on the dark sidebar.", "page": "https://acme-web-pr-31.livecycle.example/settings", "screenshot": "https://cdn.livecycle.example/s/abc.png", "thread": "https://acme-web-pr-31.livecycle.example/#thread-7"});
    let made = bot
        .create(json!({
            "teamId": s.team,
            "title": format!("Review: {}", review["text"].as_str().unwrap()),
            "description": format!("{}\n\nFrom {} on {}\n\n![screenshot]({})", review["text"].as_str().unwrap(), review["author"].as_str().unwrap(), review["page"].as_str().unwrap(), review["screenshot"].as_str().unwrap()),
        }))
        .await;
    bot.attach(made["id"].as_str().unwrap(), review["thread"].as_str().unwrap(), "Livecycle comment thread", json!({"playground": playground})).await;

    let writes = bot.writes;
    let rounds = settle!(bot, 2, |e| {
        // Livecycle reacts to nothing in the tracker; its own writes come back and are dropped.
        let _ = bot.mine(&e);
    });
    assert!(rounds <= 1);
    assert_eq!(bot.writes, writes);
    assert!(bot.echoes >= 3, "{}", bot.echoes);
    assert!(s.comments(feature["id"].as_str().unwrap())[0].contains(playground));
    assert!(s.comments(other["id"].as_str().unwrap())[0].contains("pr-32"));
    let created = bot.issue(made["id"].as_str().unwrap()).await;
    assert!(created["description"].as_str().unwrap().contains("From Mia (design)"));
    assert_eq!(created["attachments"]["nodes"][0]["url"], review["thread"]);
}

// ---- DIR-163 Axolo -----------------------------------------------------------------------------

/// DIR-163 Axolo: one Slack channel per pull request. Axolo reads the issue ID from the branch
/// name, finds the issue and adds its link to the channel's bookmarks; it writes to Slack, not
/// to the tracker. It follows the issue (a REST hook) to keep the bookmark title current, and
/// archives the channel when the PR is merged.
#[tokio::test]
async fn dir_163_axolo_pr_channels() {
    let s = Server::start().await;
    let mut bot = Bot::connect(&s, &s.token, "Axolo", "read", &["Issue"]).await;
    let issue = s.api_key().create_issue(json!({"teamId": s.team, "title": "Rate-limit the login endpoint"})).await;
    bot.inbox.next().await;

    #[derive(Debug)]
    struct Channel {
        #[allow(dead_code)]
        name: String,
        bookmarks: Vec<(String, String)>,
        archived: bool,
        issue: Option<String>,
    }
    let mut slack: Vec<Channel> = vec![];
    for (pr, branch) in [(77, "sam/tng-1-login-rate-limit"), (78, "chore/bump-deps")] {
        let mut ch = Channel { name: format!("pr-{pr}-acme-api"), bookmarks: vec![], archived: false, issue: None };
        if let Some(i) = issue_for_branch(&mut bot, branch).await {
            ch.bookmarks.push((format!("{} {}", i["identifier"].as_str().unwrap(), i["title"].as_str().unwrap()), s_(&i["url"])));
            ch.issue = Some(s_(&i["id"]));
        }
        slack.push(ch);
    }
    assert_eq!(slack[0].bookmarks, vec![("TNG-1 Rate-limit the login endpoint".to_string(), format!("{}/issue/TNG-1", s.base))]);
    assert!(slack[1].bookmarks.is_empty(), "no issue ID in the branch");

    // Someone renames the issue in Tangent: the bookmark follows.
    s.api_key().ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": issue["id"], "i": {"title": "Rate-limit login and signup"}})).await;
    let rounds = settle!(bot, 2, |e| {
        if e["type"] == "Issue" && e["updatedFrom"]["title"].is_string() {
            let id = s_(&e["data"]["id"]);
            for ch in slack.iter_mut().filter(|c| c.issue.as_deref() == Some(id.as_str())) {
                ch.bookmarks[0].0 = format!("{} {}", e["data"]["identifier"].as_str().unwrap(), e["data"]["title"].as_str().unwrap());
            }
        }
    });
    assert!(rounds <= 1);
    assert_eq!(slack[0].bookmarks[0].0, "TNG-1 Rate-limit login and signup");
    // PR merged: the channel is archived. Axolo never wrote to the tracker.
    slack[0].archived = true;
    assert_eq!(bot.writes, 0);
    assert!(s.comments(issue["id"].as_str().unwrap()).is_empty() && s.attachments(issue["id"].as_str().unwrap()).is_empty());
    assert!(slack[0].archived && !slack[1].archived, "{slack:?}");
}

// ---- DIR-342 Todo comments --------------------------------------------------------------------

/// DIR-342 Todo comments: an editor extension with the user's API key. On a
/// `// TODO:` comment the quick fix creates an issue (with the code around it attached for
/// context), prepends the issue ID to the comment and backlinks the issue to the code line.
/// Hovering an ID shows the issue's status and assignee. Running it again over the same code
/// creates nothing new.
#[tokio::test]
async fn dir_342_todo_comments_become_issues() {
    let s = Server::start().await;
    let api = s.api_key();
    let mut files: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    files.insert("src/export.rs", vec!["fn export(rows: &[Row]) -> String {".into(), "    // TODO: escape commas in names".into(), "    rows.iter().map(line).collect()".into(), "}".into()]);
    files.insert("src/import.ts", vec!["export function parse(text: string) {".into(), "  // TODO: support semicolon separators".into(), "  return text.split(',')".into(), "}".into()]);

    let run = async |files: &mut BTreeMap<&str, Vec<String>>| -> usize {
        let mut made = 0;
        for (path, lines) in files.iter_mut() {
            for n in 0..lines.len() {
                let line = lines[n].clone();
                let Some((indent, text)) = line.split_once("// TODO: ") else { continue };
                if text.split_whitespace().next().is_some_and(|w| w.starts_with("TNG-")) {
                    continue; // already linked
                }
                let context = lines[n.saturating_sub(1)..(n + 2).min(lines.len())].join("\n");
                let issue = api.create_issue(json!({"teamId": s.team, "title": text, "description": format!("From `{path}:{}`\n\n```\n{context}\n```", n + 1)})).await;
                let ident = s_(&issue["identifier"]);
                let link = format!("https://github.com/acme/app/blob/main/{path}#L{}", n + 1);
                api.ok("mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success } }", json!({"i": {"issueId": issue["id"], "url": link, "title": format!("{path}:{}", n + 1), "subtitle": "TODO in code"}})).await;
                lines[n] = format!("{indent}// TODO: {ident} {text}");
                made += 1;
            }
        }
        made
    };
    assert_eq!(run(&mut files).await, 2);
    assert_eq!(files["src/export.rs"][1], "    // TODO: TNG-1 escape commas in names");
    assert_eq!(files["src/import.ts"][1], "  // TODO: TNG-2 support semicolon separators");
    let one = s.issue("TNG-1");
    assert!(one["description"].as_str().unwrap().contains("rows.iter().map(line)"));
    let a = s.attachments(one["id"].as_str().unwrap());
    assert_eq!(a[0]["url"], "https://github.com/acme/app/blob/main/src/export.rs#L2");

    // Hover: status and assignee of the ID under the cursor.
    s.native(&[m("issues", one["id"].as_str().unwrap(), "update", json!({"assignee_id": s.sam, "state_id": s.state("started")}))]);
    let hover = api.ok("query($id: String!) { issue(id: $id) { identifier state { name } assignee { name } url } }", json!({"id": "TNG-1"})).await;
    assert_eq!(hover["issue"]["assignee"]["name"], "Sam Lee");
    assert_eq!(hover["issue"]["state"]["name"], "In Progress");

    // Running it again changes nothing.
    assert_eq!(run(&mut files).await, 0);
    assert_eq!(s.issue_count(), 2);
}

// ---- DIR-345 Runway ----------------------------------------------------------------------------

/// DIR-345 Runway: connected with its OAuth app; teams and release labels are chosen in setup.
/// Runway shows every issue (any status) labelled for a release, labels the issues whose code
/// ships in it, treats an urgent bug labelled for the release as pending work that blocks
/// submission until it is resolved, and advances the release's issues to Done when it ships.
/// It follows issue changes through its app webhook; its own writes are skipped.
#[tokio::test]
async fn dir_345_runway_release_management() {
    let s = Server::start().await;
    s.native(&[m("labels", "rel-420", "create", json!({"team_id": s.team, "name": "Release 4.2.0"}))]);
    let mut bot = Bot::install(&s, "Runway", "read,write").await;
    let api = s.api_key();
    let a = api.create_issue(json!({"teamId": s.team, "title": "Widget shows stale weather", "stateId": s.state("started")})).await;
    let b = api.create_issue(json!({"teamId": s.team, "title": "Add Spanish strings", "stateId": s.state("started")})).await;
    let c = api.create_issue(json!({"teamId": s.team, "title": "Settings crash on iPad", "labelIds": ["rel-420"]})).await;
    bot.inbox.next().await;

    // Commits in the 4.2.0 release branch name TNG-1 and TNG-2: Runway labels them.
    let commits = ["tng-1: refresh weather on wake", "TNG-2 add es.lproj", "chore: bump build number"];
    for msg in commits {
        // The issue IDs a commit message names (`TNG-12`, `tng-12:`), looked up by identifier.
        let idents: Vec<String> = msg
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .filter_map(|w| w.split_once('-').filter(|(k, n)| k.eq_ignore_ascii_case("tng") && !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).map(|(_, n)| format!("TNG-{n}")))
            .collect();
        for ident in idents {
            let cur = bot.issue(&ident).await;
            let i = cur.clone();
            let mut labels: Vec<String> = cur["labels"]["nodes"].as_array().unwrap().iter().map(|l| s_(&l["id"])).collect();
            if !labels.contains(&"rel-420".to_string()) {
                labels.push("rel-420".into());
                bot.update(i["id"].as_str().unwrap(), json!({"labelIds": labels})).await;
            }
        }
    }
    let in_release = |bot: &mut Bot| {
        let api = ApiKeyClient { http: bot.api.http.clone(), url: bot.api.url.clone(), auth: bot.api.auth.clone() };
        async move { api.issues(json!({"labels": {"name": {"eq": "Release 4.2.0"}}})).await }
    };
    assert_eq!(in_release(&mut bot).await.len(), 3, "every status is shown");

    // An urgent bug labelled for the release: pending work, submission blocked.
    let mut pending: BTreeSet<String> = BTreeSet::new();
    let bug = api.create_issue(json!({"teamId": s.team, "title": "Crash when location is off", "labelIds": ["rel-420", label_id(&s, "Bug")], "priority": 1})).await;
    let handle = async |bot: &mut Bot, pending: &mut BTreeSet<String>| {
        settle!(bot, 3, |e| {
            if bot.mine(&e) || e["type"] != "Issue" {
                continue;
            }
            let d = &e["data"];
            let labelled = d["labelIds"].as_array().is_some_and(|l| l.iter().any(|x| x == "rel-420"));
            let id = s_(&d["id"]);
            let open = !matches!(d["state"]["type"].as_str(), Some("completed" | "canceled"));
            if labelled && d["priority"] == 1 && open {
                pending.insert(id);
            } else {
                pending.remove(&id);
            }
        })
    };
    let rounds = handle(&mut bot, &mut pending).await;
    assert!(rounds <= 2, "{rounds}");
    assert_eq!(pending.iter().collect::<Vec<_>>(), vec![bug["id"].as_str().unwrap()], "submission is blocked");
    set_state(&api, bug["id"].as_str().unwrap(), &s.state("completed")).await;
    handle(&mut bot, &mut pending).await;
    assert!(pending.is_empty(), "resolved: submission can go ahead");

    // 4.2.0 is released: its open issues move to Done.
    for i in in_release(&mut bot).await {
        if !matches!(i["state"]["type"].as_str(), Some("completed" | "canceled")) {
            bot.update(i["id"].as_str().unwrap(), json!({"stateId": s.state("completed")})).await;
        }
    }
    let writes = bot.writes;
    handle(&mut bot, &mut pending).await;
    assert_eq!(bot.writes, writes, "its own moves are not answered");
    for i in [&a, &b, &c] {
        assert_eq!(s.issue(i["id"].as_str().unwrap())["state_id"], json!(s.state("completed")));
    }
    assert_eq!(s.issue(a["id"].as_str().unwrap())["label_ids"], json!(["rel-420"]));
}

// ---- DIR-325 Delvyn Studio ---------------------------------------------------------------------

/// DIR-325 Delvyn Studio: authorized with read and write access. A spec written in Delvyn
/// (vision, goal, key result, bets) becomes a parent issue whose sub-issues are its bets,
/// each written so a person or an AI agent can pick it up (context, acceptance criteria, out of
/// scope). Discovery learnings are posted as comments so context stays with the work, and
/// status flows back to Delvyn from issue updates (a REST hook) without any write in return.
#[tokio::test]
async fn dir_325_delvyn_specs_for_agents() {
    let s = Server::start().await;
    let mut bot = Bot::connect(&s, &s.token, "Delvyn Studio", "read,write", &["Issue"]).await;
    let spec = json!({
        "name": "Self-serve onboarding",
        "vision": "A new team is productive in ten minutes without a sales call.",
        "goal": "Activation", "kr": "70% of new workspaces create 5 issues in week one",
        "bets": [
            {"title": "Guided first-issue tour", "criteria": ["Tour starts on first login", "Skippable", "Completes in under 2 minutes"]},
            {"title": "Import from CSV on day one", "criteria": ["Maps title, status, assignee", "Shows a preview"]},
            {"title": "Invite teammates from the empty state", "criteria": ["Invite by email", "Shows pending invites"]},
        ],
    });
    let teams = bot.ok("{ teams { nodes { id key } } }", json!({})).await;
    let team = s_(&teams["teams"]["nodes"][0]["id"]);
    let parent = bot
        .create(json!({"teamId": team, "title": format!("Spec: {}", spec["name"].as_str().unwrap()), "description": format!("## Vision\n{}\n\n## Goal\n{} — KR: {}\n\n_Synced from Delvyn Studio._", spec["vision"].as_str().unwrap(), spec["goal"].as_str().unwrap(), spec["kr"].as_str().unwrap())}))
        .await;
    let mut bets: BTreeMap<String, String> = BTreeMap::new(); // issue id → bet status in Delvyn
    let mut order: Vec<String> = vec![];
    for bet in spec["bets"].as_array().unwrap() {
        let criteria: Vec<String> = bet["criteria"].as_array().unwrap().iter().map(|c| format!("- [ ] {}", c.as_str().unwrap())).collect();
        let child = bot
            .create(json!({
                "teamId": team, "parentId": parent["id"], "title": bet["title"],
                "description": format!("## Context\nPart of the \"{}\" spec. {}\n\n## Acceptance criteria\n{}\n\n## Out of scope\nAnything outside this bet.", spec["name"].as_str().unwrap(), spec["vision"].as_str().unwrap(), criteria.join("\n")),
            }))
            .await;
        assert_eq!(child["parent"]["id"], parent["id"]);
        bets.insert(s_(&child["id"]), "planned".into());
        order.push(s_(&child["id"]));
    }
    bot.comment(parent["id"].as_str().unwrap(), "Discovery learning: 4 of 6 interviewed admins import from a spreadsheet first.").await;
    let p = bot.issue(parent["id"].as_str().unwrap()).await;
    assert_eq!(p["children"]["nodes"].as_array().unwrap().len(), 3);
    assert!(p["comments"]["nodes"][0]["body"].as_str().unwrap().starts_with("Discovery learning"));

    // Engineers (or an agent) move the bets; Delvyn's bet status follows.
    let first = order[0].clone();
    let last = order[2].clone();
    set_state(&s.api_key(), &first, &s.state("started")).await;
    set_state(&s.api_key(), &last, &s.state("completed")).await;
    let writes = bot.writes;
    let rounds = settle!(bot, 2, |e| {
        if e["type"] != "Issue" || !e["updatedFrom"]["stateId"].is_string() {
            continue;
        }
        if let Some(status) = bets.get_mut(e["data"]["id"].as_str().unwrap()) {
            *status = match e["data"]["state"]["type"].as_str() {
                Some("completed") => "shipped",
                Some("started") => "in progress",
                _ => "planned",
            }
            .into();
        }
    });
    assert!(rounds <= 1);
    assert_eq!(bot.writes, writes, "status flows back without a write");
    assert_eq!(bets[&first], "in progress");
    assert_eq!(bets[&last], "shipped");
    let child = bot.issue(&first).await;
    assert!(child["description"].as_str().unwrap().contains("- [ ] Tour starts on first login"));
}

// ---- DIR-336 Screenwise ------------------------------------------------------------------------

/// DIR-336 Screenwise: any member connects with `read` and `issues:create`, so it can only add
/// issues. Setup answers become one parent issue with a sub-issue per step, in the order the
/// work happens, each naming the endpoint, the request and the rule that matters. A daily check
/// files a sub-issue only when there is something to do (an API change, a key at 80% of its
/// quota, a revoked key), each once.
#[tokio::test]
async fn dir_336_screenwise_plans_api_work() {
    let s = Server::start().await;
    let (_, sam_token, _) = teammate(&s, "Sam Rivera", "sam.rivera@example.com");
    let mut bot = Bot::authorize(&s, &sam_token, "Screenwise", "read,issues:create").await;
    let steps = [
        ("Get a Screenwise API key", "POST /v1/keys", "Request the key with the same email as your tracker account."),
        ("Match titles by exact ID", "GET /v1/titles/{id}", "Match on the ID, never on the title text."),
        ("Fetch and cache scores", "GET /v1/scores?ids=…", "Cache for 24 hours; scores change daily."),
        ("Show badges and parent guidance", "GET /v1/guidance/{id}", "Show the age badge next to the title."),
        ("Connect the MCP server for assistants", "MCP /v1/mcp", "Pass the key as a bearer token."),
        ("Report missing titles", "POST /v1/missing", "Send the ID and the source, once per title."),
        ("QA the integration", "—", "Check ten known titles end to end."),
    ];
    let teams = bot.ok("{ teams { nodes { id key } } }", json!({})).await;
    let team = s_(&teams["teams"]["nodes"][0]["id"]);
    let parent = bot.create(json!({"teamId": team, "title": "Integrate Screenwise ratings", "description": "Building: a streaming catalog. Title types: movies, series. Scores shown as badges."})).await;
    for (title, endpoint, rule) in steps {
        bot.create(json!({"teamId": team, "parentId": parent["id"], "title": title, "description": format!("**Endpoint:** `{endpoint}`\n\n**Rule:** {rule}")})).await;
    }
    let p = bot.issue(parent["id"].as_str().unwrap()).await;
    let titles: Vec<String> = p["children"]["nodes"].as_array().unwrap().iter().map(|c| s_(&c["title"])).collect();
    let mut expected: Vec<String> = steps.iter().map(|(t, _, _)| t.to_string()).collect();
    let mut got = titles.clone();
    got.sort();
    expected.sort();
    assert_eq!(got, expected);
    let numbers: Vec<i64> = (2..=8).collect();
    let created: Vec<i64> = steps.iter().map(|(t, _, _)| s.store.with_conn(|c| c.query_row("SELECT number FROM issues WHERE title = ?1", [t], |r| r.get(0))).unwrap()).collect();
    assert_eq!(created, numbers, "filed in the order the work happens");

    // The grant can only create: no edits.
    let denied = bot.api.gql("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": parent["id"], "i": {"title": "x"}})).await;
    assert!(denied["errors"].is_array(), "{denied}");

    // Daily follow-ups.
    let days: [(&str, Option<&str>); 4] = [("day 1", None), ("day 2", Some("Your key is at 85% of its daily quota")), ("day 3", Some("Your key is at 85% of its daily quota")), ("day 4", Some("Your key was revoked"))];
    let mut filed: BTreeSet<String> = BTreeSet::new();
    for (_, finding) in days {
        let Some(f) = finding else { continue };
        if filed.insert(f.to_string()) {
            bot.create(json!({"teamId": team, "parentId": parent["id"], "title": f, "description": "Found by the daily check."})).await;
        }
    }
    let p = bot.issue(parent["id"].as_str().unwrap()).await;
    assert_eq!(p["children"]["nodes"].as_array().unwrap().len(), 9, "two follow-ups, each once");
}

// ---- DIR-239 NudgeHost -------------------------------------------------------------------------

/// DIR-239 NudgeHost: a person connects once (read, create and update issues). "Send to
/// Linear" either files a new issue (file name as title, link at the top of the description,
/// the note under it) or adds the link to an existing issue found by ID without touching its
/// description. Either way the link is an attachment showing name, type and size, which
/// changes when the file is replaced, expires or is deleted. NudgeHost's webhook only listens
/// for authorization events: revoking it in Tangent tells NudgeHost.
#[tokio::test]
async fn dir_239_nudgehost_file_links() {
    let s = Server::start().await;
    let (sam, sam_token, _) = teammate(&s, "Sam Rivera", "sam.rivera@example.com");
    let mut inbox = Inbox::start().await;
    // The app is registered with its webhook URL; Sam authorizes it for himself.
    let reg = register(&s, "NudgeHost", Some(&inbox.url)).await;
    inbox.secret = s_(&reg["webhookSecret"]);
    let cid = s_(&reg["clientId"]);
    let flow = vec![("client_id", cid.clone()), ("redirect_uri", CALLBACK.to_string()), ("response_type", "code".into()), ("scope", "read,write".into()), ("state", "nh".into())];
    let code = consent(&s, &sam_token, flow, &[]).await;
    let t = exchange(&s, &[("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("client_secret", reg["clientSecret"].as_str().unwrap()), ("redirect_uri", CALLBACK)]).await;
    let tk = tokens(&s, &reg, &t);
    let api = tk.api;

    // New issue from a file.
    let file = json!({"name": "Q3-board-deck.pdf", "type": "PDF", "size": "2.4 MB", "url": "https://nudge.example/f/8Kq2", "note": "Numbers for the board review."});
    let d = api
        .ok(
            "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { issue { id identifier creator { id } } } }",
            json!({"i": {"teamId": s.team, "title": file["name"], "description": format!("[{}]({})\n\n{}", file["name"].as_str().unwrap(), file["url"].as_str().unwrap(), file["note"].as_str().unwrap())}}),
        )
        .await;
    let new_issue = d["issueCreate"]["issue"].clone();
    assert_eq!(new_issue["creator"]["id"], json!(sam), "filed as the person who sent it");
    let attach = async |issue: &str, subtitle: &str| {
        api.ok(
            "mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id subtitle } } }",
            json!({"i": {"issueId": issue, "url": file["url"], "title": file["name"], "subtitle": subtitle, "metadata": {"type": file["type"], "size": file["size"]}}}),
        )
        .await
    };
    attach(new_issue["id"].as_str().unwrap(), "PDF · 2.4 MB").await;
    // Existing issue, found by ID: the description stays as it was.
    let existing = s.api_key().create_issue(json!({"teamId": s.team, "title": "Board review prep", "description": "Agenda in the doc."})).await;
    let found = api.ok("query($id: String!) { issue(id: $id) { id description } }", json!({"id": existing["identifier"]})).await;
    attach(found["issue"]["id"].as_str().unwrap(), "PDF · 2.4 MB").await;
    assert_eq!(s.issue(existing["id"].as_str().unwrap())["description"], "Agenda in the doc.");

    // Replaced, then expired: the same attachment changes (one per URL).
    attach(found["issue"]["id"].as_str().unwrap(), "PDF · 2.6 MB · replaced just now").await;
    attach(found["issue"]["id"].as_str().unwrap(), "Expired").await;
    let rows = s.attachments(existing["id"].as_str().unwrap());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["subtitle"], "Expired");
    let md = new_issue["id"].as_str().unwrap();
    assert!(s.issue(md)["description"].as_str().unwrap().starts_with("[Q3-board-deck.pdf](https://nudge.example/f/8Kq2)"));

    // Sam revokes it in Settings › Authorized applications: NudgeHost hears it, signed.
    let res = s.http.delete(format!("{}/api/oauth/authorizations/{cid}", s.base)).bearer_auth(&sam_token).send().await.unwrap();
    assert_eq!(res.status(), 200);
    let mut got = vec![];
    for _ in 0..3 {
        got.extend(inbox.next().await);
        if !got.is_empty() {
            break;
        }
    }
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!((got[0]["type"].as_str(), got[0]["action"].as_str()), (Some("OAuthApp"), Some("revoked")));
    assert_eq!(got[0]["oauthClientId"], json!(cid));
    assert_eq!(got[0]["userId"], json!(sam));
    let after = api.gql("{ viewer { id } }", json!({})).await;
    assert!(after["errors"].is_array() || after.is_null() || after["data"].is_null(), "{after}");
    // Links already on issues stay.
    assert_eq!(s.attachments(existing["id"].as_str().unwrap()).len(), 1);
}
