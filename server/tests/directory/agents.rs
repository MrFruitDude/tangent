//! Delegated coding agents (DIR rows for Codex, Cursor, GitHub Copilot, Devin and the other
//! agents that work issues and open pull requests). Each scenario installs the vendor as an app
//! actor through OAuth, hands it work the way that product is used (delegation, "assign", an
//! @mention, or the agent picking work up itself), and lets the reference agent in
//! `agents_kit.rs` work the session over HTTP: signed session events (or polling, for
//! self-hosted runners), thought / action / response activities, a plan and links, and a PR
//! replayed as a signed GitHub delivery that the GitHub connector links back to the issue.

use crate::agents_kit::*;
use serde_json::json;

const BOTH: &str = "read,write,app:assignable,app:mentionable";
const ASSIGNABLE: &str = "read,write,app:assignable";
const MENTIONABLE: &str = "read,write,app:mentionable";

/// DIR-001 Codex: delegated an issue, it works the task in its cloud and reports back in the
/// issue with what it did and the PR.
#[tokio::test]
async fn dir_001_codex_works_and_reports_back() {
    let h = hub().await;
    let mut codex = h.install("Codex", BOTH, Delivery::Webhook).await;
    let issue = h.issue("Retry failed uploads", "Uploads that fail on flaky Wi-Fi are lost.");
    h.delegate(&issue, &codex);
    let job = codex.next_job().await;
    assert_eq!((job.source.as_str(), job.identifier.as_str()), ("delegation", "TNG-1"));
    assert!(job.prompt.contains("Retry failed uploads"), "the event carries the issue: {}", job.prompt);
    let pr = codex.work_to_pr(&job, ("Codex task", "https://codex.example/tasks/1"), false).await;
    codex.respond(&job, &format!("Done: uploads retry with backoff, with a test. PR: {}", pr.url)).await;
    h.assert_pr_run(&codex, &job, &pr);
    // It reported back as its own comment, and the issue stays a person's with Codex delegated.
    assert!(h.comments_by(&issue, &codex.user_id).iter().any(|c| c.contains(&pr.url)));
    assert_eq!(h.delegate_of(&issue), (None, Some(codex.user_id.clone())));
    assert_eq!(h.state_name(&issue), "In Progress", "started by the agent, kept there by the open PR");
}

/// DIR-002 Cursor: its hosted background agent takes the issue and produces a PR; the session
/// links to the agent's run.
#[tokio::test]
async fn dir_002_cursor_hosted_agent_produces_a_pr() {
    let h = hub().await;
    let mut cursor = h.install("Cursor", BOTH, Delivery::Webhook).await;
    let issue = h.issue("Dark mode for settings", "Settings ignore the system appearance.");
    h.delegate(&issue, &cursor);
    let job = cursor.next_job().await;
    let pr = cursor.work_to_pr(&job, ("Cursor agent", "https://cursor.example/agents/bc-1"), false).await;
    cursor.respond(&job, "Opened a PR with the dark settings palette.").await;
    h.assert_pr_run(&cursor, &job, &pr);
    let links: Vec<String> = h.session(&job.session)["external_links"].as_array().unwrap().iter().map(|l| l["label"].as_str().unwrap().to_string()).collect();
    assert_eq!(links, vec!["Cursor agent".to_string(), format!("Pull request #{}", pr.number)]);
    assert!(pr.branch.starts_with("cursor/tng-1-"), "{}", pr.branch);
}

/// DIR-003 GitHub Copilot: a person "assigns" the issue to Copilot; Tangent delegates it and
/// keeps the person as assignee. Copilot opens a draft PR, then marks it ready.
#[tokio::test]
async fn dir_003_copilot_assigned_opens_a_pr() {
    let h = hub().await;
    let mut copilot = h.install("GitHub Copilot", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue("Add CSV export", "Export the issue list as CSV.");
    h.assign(&issue, &copilot);
    assert_eq!(h.delegate_of(&issue), (Some(h.s.admin.clone()), Some(copilot.user_id.clone())), "a person stays assignee");
    let job = copilot.next_job().await;
    assert_eq!(job.source, "delegation");
    let pr = copilot.work_to_pr(&job, ("Copilot session", "https://github.com/acme/app/copilot/1"), true).await;
    assert_eq!(h.pr_meta(&issue, &pr.url)["state"], "draft");
    let mut ready = pr.payload.clone();
    ready["action"] = json!("ready_for_review");
    ready["pull_request"]["draft"] = json!(false);
    ready["pull_request"]["updated_at"] = json!("2026-12-08T10:30:00Z");
    h.github("pull_request", &ready).await;
    copilot.respond(&job, "The PR is ready for review.").await;
    h.assert_pr_run(&copilot, &job, &pr);
    assert_ne!(h.pr_meta(&issue, &pr.url)["state"], "draft");
}

/// DIR-004 Factory: a batch of backlog items is delegated at once; its Droids implement each,
/// moving it out of Backlog, one PR per issue.
#[tokio::test]
async fn dir_004_factory_droids_work_backlog_items() {
    let h = hub().await;
    let mut factory = h.install("Factory", ASSIGNABLE, Delivery::Webhook).await;
    let items: Vec<String> = ["Paginate the audit log", "Cache avatars", "Trim trailing spaces in titles"].iter().map(|t| h.issue_in_state(t, "From the backlog.", Some("backlog"))).collect();
    let muts: Vec<_> = items.iter().map(|i| crate::kit::m("issues", i, "update", json!({"delegate_id": factory.user_id}))).collect();
    h.s.native(&muts);
    let mut done = vec![];
    for _ in 0..3 {
        let job = factory.next_job().await;
        assert_eq!(h.state_name(&job.issue_id), "Backlog");
        let pr = factory.work_to_pr(&job, ("Droid run", &format!("https://factory.example/droids/{}", job.identifier)), false).await;
        factory.respond(&job, "Implemented and opened a PR.").await;
        h.assert_pr_run(&factory, &job, &pr);
        done.push(job.issue_id.clone());
    }
    done.sort();
    let mut want = items.clone();
    want.sort();
    assert_eq!(done, want, "every delegated item got its own session");
    for i in &items {
        assert_eq!(h.state_name(i), "In Progress");
        assert_eq!(h.prs(i).len(), 1);
    }
}

/// DIR-006 Devin: carries the issue to a tested PR: CI passes on the PR before Devin reports.
#[tokio::test]
async fn dir_006_devin_carries_to_a_tested_pr() {
    let h = hub().await;
    let mut devin = h.install("Devin", BOTH, Delivery::Webhook).await;
    let issue = h.issue("Fix timezone in due dates", "Due dates shift by a day for UTC-8.");
    h.delegate(&issue, &devin);
    let job = devin.next_job().await;
    let pr = devin.work_to_pr(&job, ("Devin session", "https://devin.example/sessions/1"), false).await;
    h.checks(&pr, "success").await;
    assert_eq!(h.pr_meta(&issue, &pr.url)["checks"], "success", "CI on the PR shows on the issue");
    devin.action(&job, "Waited for CI", &pr.url, "all checks passed").await;
    devin.respond(&job, "The PR is green: the fix and a regression test pass in CI.").await;
    h.assert_pr_run(&devin, &job, &pr);
}

/// DIR-008 Cyrus: self-hosted, runs Claude Code on the team's machine. It has no public webhook
/// URL: the runner polls for the sessions of issues assigned to it.
#[tokio::test]
async fn dir_008_cyrus_self_hosted_runner_polls() {
    let h = hub().await;
    let mut cyrus = h.install("Cyrus", ASSIGNABLE, Delivery::Poll).await;
    assert!(cyrus.hook_secret.is_none(), "no webhook, so no webhook secret");
    let issue = h.issue("Speed up search indexing", "Indexing 10k issues takes a minute.");
    h.assign(&issue, &cyrus);
    let job = cyrus.next_job().await;
    assert_eq!((job.via, job.source.as_str()), (Delivery::Poll, "delegation"));
    assert!(job.prompt.contains("Speed up search indexing"));
    let pr = cyrus.work_to_pr(&job, ("Claude Code on build-box-1", "http://build-box-1.local:3456/sessions/1"), false).await;
    cyrus.respond(&job, "Claude Code finished; PR opened.").await;
    h.assert_pr_run(&cyrus, &job, &pr);
    assert!(cyrus.poll().await.is_none(), "nothing else is pending");
}

/// DIR-009 cto.new: an engineering-lead agent picks work up itself: it finds unowned Todo issues,
/// makes itself the delegate, opens its own session (no `created` event for that) and works it.
#[tokio::test]
async fn dir_009_cto_new_picks_up_issues_itself() {
    let h = hub().await;
    let mut cto = h.install("cto.new", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue_in_state("Remove dead feature flags", "Three flags have been on for a year.", Some("unstarted"));
    let found = cto.api.issues(json!({"state": {"type": {"eq": "unstarted"}}, "delegate": {"null": true}})).await;
    assert_eq!(found.len(), 1, "{found:?}");
    let d = cto.api.ok("mutation($id: String!, $u: String!) { issueUpdate(id: $id, input: { delegateId: $u }) { success issue { delegate { name } } } }", json!({"id": issue, "u": cto.user_id})).await;
    assert_eq!(d["issueUpdate"]["issue"]["delegate"]["name"], "cto.new");
    let d = cto.api.ok("mutation($i: AgentSessionCreateOnIssue!) { agentSessionCreateOnIssue(input: $i) { agentSession { id status } } }", json!({"i": {"issueId": "TNG-1"}})).await;
    let sid = d["agentSessionCreateOnIssue"]["agentSession"]["id"].as_str().unwrap().to_string();
    cto.quiet().await;
    let job = Job { session: sid, issue_id: issue.clone(), identifier: "TNG-1".into(), source: "api".into(), prompt: String::new(), guidance: vec![], via: Delivery::Webhook };
    assert_eq!(h.sessions_on(&issue).len(), 1, "making itself the delegate started no second session");
    let pr = cto.work_to_pr(&job, ("cto.new task", "https://cto.example/tasks/1"), false).await;
    cto.respond(&job, "Removed the three flags; PR is up.").await;
    h.assert_pr_run(&cto, &job, &pr);
    assert_eq!(h.session(&job.session)["source"], "api");
}

/// DIR-010 Ponte Digital: the agent works with a human developer: it asks which approach to
/// take, the developer picks one in Tangent, and the agent completes the issue that way.
#[tokio::test]
async fn dir_010_ponte_digital_pairs_with_a_developer() {
    let h = hub().await;
    let mut ponte = h.install("Ponte Digital", BOTH, Delivery::Webhook).await;
    let issue = h.issue("Rate-limit the public API", "Abuse from one key slows everyone.");
    h.delegate(&issue, &ponte);
    let job = ponte.next_job().await;
    ponte.thought(&job, "Two ways to do this").await;
    ponte.ask(&job, "Token bucket per key, or a fixed window per IP?", &["token-bucket", "fixed-window"]).await;
    assert_eq!(h.session(&job.session)["status"], "awaitingInput");
    h.session_action(&job.session, "select", json!({"value": "token-bucket"})).await;
    let ev = ponte.next_prompt().await;
    assert_eq!(ev["agentActivity"]["content"]["body"], "token-bucket");
    assert_eq!(ev["agentActivity"]["user"]["name"], "Ada Admin", "the developer's choice reaches the agent");
    let pr = ponte.work_to_pr(&job, ("Pairing session", "https://ponte.example/pair/1"), false).await;
    ponte.respond(&job, "Token bucket per key, as agreed. PR opened.").await;
    h.assert_pr_run(&ponte, &job, &pr);
    let kinds = h.kinds(&job.session);
    assert!(kinds.contains(&"elicitation".to_string()) && kinds.contains(&"prompt".to_string()), "{kinds:?}");
}

/// DIR-011 Inference Bureau: code review on request (mentioned on an issue with a PR, it
/// answers with a review comment) plus autonomous work (delegated, it opens a PR).
#[tokio::test]
async fn dir_011_inference_bureau_reviews_and_works() {
    let h = hub().await;
    let mut bureau = h.install("Inference Bureau", BOTH, Delivery::Webhook).await;
    // Autonomous work.
    let work = h.issue("Add a health endpoint", "Ops needs /healthz.");
    h.delegate(&work, &bureau);
    let job = bureau.next_job().await;
    let pr = bureau.work_to_pr(&job, ("Bureau run", "https://bureau.example/runs/1"), false).await;
    bureau.respond(&job, "Added /healthz with a test.").await;
    h.assert_pr_run(&bureau, &job, &pr);
    // Review on request: a mention starts a session in that comment's thread.
    let root = h.mention(&work, &bureau, "please review the PR");
    let review = bureau.next_job().await;
    assert_eq!(review.source, "mention");
    assert!(review.prompt.contains("please review the PR"));
    bureau.action(&review, "Reviewed", &pr.url, "2 suggestions").await;
    bureau.respond(&review, "Review: looks good. Consider a timeout on the DB ping, and return 503 when it fails.").await;
    let row = h.session(&review.session);
    assert_eq!((row["status"].as_str(), row["comment_id"].as_str()), (Some("complete"), Some(root.as_str())));
    let replies: i64 = h.s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM comments WHERE parent_id = ?1 AND user_id = ?2 AND body LIKE 'Review:%'", [&root, &bureau.user_id], |r| r.get(0))).unwrap();
    assert_eq!(replies, 1, "the review is a reply in the thread");
}

/// DIR-012 Inspect: converts the assigned issue into a PR that closes it: merging completes it.
#[tokio::test]
async fn dir_012_inspect_converts_an_issue_into_a_pr() {
    let h = hub().await;
    let mut inspect = h.install("Inspect", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue("Typo on the sign-in page", "\"Pasword\" on the sign-in page.");
    h.assign(&issue, &inspect);
    let job = inspect.next_job().await;
    let pr = inspect.work_to_pr(&job, ("Inspect run", "https://inspect.example/r/1"), false).await;
    inspect.respond(&job, "PR fixes the typo.").await;
    h.assert_pr_run(&inspect, &job, &pr);
    assert_eq!(h.pr_meta(&issue, &pr.url)["link"], "closes");
    h.merge(&pr).await;
    assert_eq!(h.state_name(&issue), "Done", "merging the agent's PR completes the issue");
}

/// DIR-014 Boxes.dev: assigning the issue starts Claude Code or Codex on a hosted dev machine;
/// the session links to the machine.
#[tokio::test]
async fn dir_014_boxes_runs_on_a_hosted_dev_machine() {
    let h = hub().await;
    let mut boxes = h.install("Boxes", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue("Upgrade the date library", "Security advisory on 2.x.");
    h.assign(&issue, &boxes);
    let job = boxes.next_job().await;
    boxes.thought(&job, "Booting a dev machine").await;
    boxes.action(&job, "Started dev machine", "box-41 (Codex)", "ready in 12s").await;
    let pr = boxes.work_to_pr(&job, ("Dev machine box-41", "https://boxes.example/box-41"), false).await;
    boxes.respond(&job, "Codex upgraded the library on box-41; PR opened.").await;
    h.assert_pr_run(&boxes, &job, &pr);
    let acts = h.activities(&job.session);
    assert!(acts.iter().any(|(k, b, _)| k == "action" && b == "Started dev machine"), "{acts:?}");
}

/// DIR-015 Comma: runs either on the team's own Codex / Claude Code subscription (a local worker
/// that polls with the app's token) or on Comma's hosted worker (webhooks). Whichever claims a
/// session first works it; the other leaves it alone.
#[tokio::test]
async fn dir_015_comma_local_subscription_or_hosted_worker() {
    let h = hub().await;
    let mut hosted = h.install("Comma", ASSIGNABLE, Delivery::Webhook).await;
    // The local worker shares the install's token but has no address of its own.
    let mut local = hosted.poller();

    let first = h.issue("Local run", "Run this on my subscription.");
    h.delegate(&first, &hosted);
    let claimed = local.next_job().await;
    local.thought(&claimed, "Claimed by the local Claude Code worker").await;
    let ev = hosted.next_job().await;
    assert_eq!(ev.session, claimed.session);
    let status = hosted.api.ok("query($id: String!) { agentSession(id: $id) { status } }", json!({"id": ev.session})).await;
    assert_eq!(status["agentSession"]["status"], "active", "already claimed: the hosted worker skips it");
    let pr = local.work_to_pr(&claimed, ("Local worker (Claude Code)", "http://localhost:7777/runs/1"), false).await;
    local.respond(&claimed, "Done on your subscription.").await;
    h.assert_pr_run(&hosted, &claimed, &pr);

    let second = h.issue("Hosted run", "Nobody is at their machine.");
    h.delegate(&second, &hosted);
    let job = hosted.next_job().await;
    local.seen_session(&job.session);
    let pr2 = hosted.work_to_pr(&job, ("Hosted worker", "https://comma.example/runs/2"), false).await;
    hosted.respond(&job, "Done on the hosted worker.").await;
    h.assert_pr_run(&hosted, &job, &pr2);
}

/// DIR-019 ThriveOnDev: turns issues into reviewed PRs: a person approves the agent's PR on
/// GitHub before it reports the work done.
#[tokio::test]
async fn dir_019_thriveondev_reviewed_prs() {
    let h = hub().await;
    let mut thrive = h.install("ThriveOnDev", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue("Validate email on sign-up", "Accepts \"a@b\".");
    h.delegate(&issue, &thrive);
    let job = thrive.next_job().await;
    let pr = thrive.work_to_pr(&job, ("Thrive run", "https://thrive.example/r/1"), false).await;
    h.review(&pr, "sam", "approved").await;
    assert_eq!(h.pr_meta(&issue, &pr.url)["state"], "approved", "the review shows on the issue");
    thrive.respond(&job, "PR reviewed and approved by sam.").await;
    h.assert_pr_run(&thrive, &job, &pr);
}

/// DIR-021 Sinatra: an assignable agent that drafts PRs: the PR stays a draft for people.
#[tokio::test]
async fn dir_021_sinatra_drafts_prs() {
    let h = hub().await;
    let mut sinatra = h.install("Sinatra", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue("Archive old projects", "Projects without updates for a year.");
    h.assign(&issue, &sinatra);
    let job = sinatra.next_job().await;
    let pr = sinatra.work_to_pr(&job, ("Sinatra draft", "https://sinatra.example/d/1"), true).await;
    sinatra.respond(&job, "Drafted a PR for you to finish.").await;
    h.assert_pr_run(&sinatra, &job, &pr);
    assert_eq!(h.pr_meta(&issue, &pr.url)["state"], "draft");
}

/// DIR-022 Merlin: Claude Code / Codex on the team's own computers, reached at a private
/// address. Such a webhook URL is refused unless the operator allows private outbound; then the
/// delegated session reaches the machine.
#[tokio::test]
async fn dir_022_merlin_on_the_teams_own_computers() {
    let h = hub().await;
    h.s.store.set_allow_private_outbound(false);
    let res = h
        .s
        .http
        .post(format!("{}/api/oauth/apps", h.s.base))
        .bearer_auth(&h.s.token)
        .header("content-type", "application/json").body((json!({"name": "Merlin", "redirectUris": [CALLBACK], "webhookUrl": "http://127.0.0.1:9/agent"})).to_string())
        .send()
        .await
        .unwrap();
    let refused = crate::kit::body_json(res).await;
    assert!(refused.to_string().contains("webhookUrl can't be used"), "{refused}");
    h.s.store.set_allow_private_outbound(true);
    let mut merlin = h.install("Merlin", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue("Flaky login test", "Fails one run in ten.");
    h.delegate(&issue, &merlin);
    let job = merlin.next_job().await;
    let pr = merlin.work_to_pr(&job, ("Codex on build-mini", "http://build-mini.local:8080/jobs/1"), false).await;
    merlin.respond(&job, "Codex on build-mini fixed the race; PR opened.").await;
    h.assert_pr_run(&merlin, &job, &pr);
}

/// DIR-030 Tembo: one hub routes each issue to the coding agent the team prefers: the team's
/// agent guidance, which arrives with every session, names the agent per label.
#[tokio::test]
async fn dir_030_tembo_routes_to_the_preferred_agent() {
    let h = hub().await;
    let res = h
        .s
        .http
        .put(format!("{}/api/agent-guidance/teams/{}", h.s.base, h.s.team))
        .bearer_auth(&h.s.token)
        .header("content-type", "application/json").body((json!({"body": "Route: Bug -> codex; otherwise -> claude-code"})).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let mut tembo = h.install("Tembo", ASSIGNABLE, Delivery::Webhook).await;
    let bug = h.issue("Crash on empty title", "Saving an empty title crashes.");
    h.s.native(&[crate::kit::m("issues", &bug, "update", json!({"label_ids": ["bug"]}))]);
    let feature = h.issue("Keyboard shortcut for archive", "Press E to archive.");
    for i in [&bug, &feature] {
        h.delegate(i, &tembo);
    }
    for _ in 0..2 {
        let job = tembo.next_job().await;
        let rule = job.guidance.iter().find(|g| g.starts_with("Route:")).expect("the team's routing rule arrives with the session").clone();
        let labels = tembo.api.ok("query($id: String!) { issue(id: $id) { labels { nodes { name } } } }", json!({"id": job.issue_id})).await;
        let is_bug = labels["issue"]["labels"]["nodes"].as_array().unwrap().iter().any(|l| l["name"] == "Bug");
        let target = if is_bug && rule.contains("Bug -> codex") { "codex" } else { "claude-code" };
        tembo.action(&job, "Routed", target, "agent started").await;
        let saved = std::mem::replace(&mut tembo.branch_prefix, format!("{target}/"));
        let pr = tembo.work_to_pr(&job, ("Tembo task", "https://tembo.example/t/1"), false).await;
        tembo.branch_prefix = saved;
        tembo.respond(&job, &format!("{target} opened a PR.")).await;
        h.assert_pr_run(&tembo, &job, &pr);
        assert!(pr.branch.starts_with(&format!("{target}/")), "{}", pr.branch);
        assert_eq!(job.issue_id == bug, target == "codex");
    }
}

/// DIR-033 Warp: send an issue to Warp's agents by mentioning them; the agent works it and
/// answers in the same thread with the PR.
#[tokio::test]
async fn dir_033_warp_agents_from_a_mention() {
    let h = hub().await;
    let mut warp = h.install("Warp", MENTIONABLE, Delivery::Webhook).await;
    let issue = h.issue("Shell completion for the CLI", "zsh and fish.");
    let root = h.mention(&issue, &warp, "can you take this?");
    let job = warp.next_job().await;
    assert_eq!(job.source, "mention");
    assert!(job.prompt.contains("can you take this?"));
    let pr = warp.work_to_pr(&job, ("Warp agent", "https://warp.example/agents/1"), false).await;
    warp.respond(&job, &format!("Done, see {}", pr.url)).await;
    h.assert_pr_run(&warp, &job, &pr);
    assert_eq!(h.session(&job.session)["comment_id"], json!(root), "the answer is in the mention's thread");
}

/// DIR-035 Superconductor: routes the issue to a coding agent, then people review a running
/// preview of the result: the PR's preview deployment shows on the issue and on the session.
#[tokio::test]
async fn dir_035_superconductor_preview_to_review() {
    let h = hub().await;
    let mut sc = h.install("Superconductor", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue("New empty state for inbox", "Show a friendly empty state.");
    h.delegate(&issue, &sc);
    let job = sc.next_job().await;
    let pr = sc.work_to_pr(&job, ("Superconductor run", "https://superconductor.example/r/1"), false).await;
    let preview = format!("https://app-git-{}.vercel.app", pr.branch.replace('/', "-"));
    h.preview(&pr, &preview).await;
    let meta = h.pr_meta(&issue, &pr.url);
    assert_eq!(meta["previews"][0]["url"], json!(preview), "{meta}");
    sc.link(&job, "Preview", &preview).await;
    sc.respond(&job, "Preview is live for review.").await;
    h.assert_pr_run(&sc, &job, &pr);
    assert!(h.session(&job.session)["external_links"].as_array().unwrap().iter().any(|l| l["url"] == json!(preview)));
}

/// DIR-038 Kadmo: agents powered by Claude Code and Codex: the person picks the engine for the
/// issue and that engine does the work.
#[tokio::test]
async fn dir_038_kadmo_claude_code_or_codex() {
    let h = hub().await;
    let mut kadmo = h.install("Kadmo", BOTH, Delivery::Webhook).await;
    let issue = h.issue("Migrate settings to the new store", "Move from plist to SQLite.");
    h.delegate(&issue, &kadmo);
    let job = kadmo.next_job().await;
    kadmo.ask(&job, "Which engine should work on this?", &["Claude Code", "Codex"]).await;
    h.session_action(&job.session, "select", json!({"value": "Codex"})).await;
    let ev = kadmo.next_prompt().await;
    let engine = ev["agentActivity"]["content"]["body"].as_str().unwrap().to_string();
    assert_eq!(engine, "Codex");
    kadmo.action(&job, "Started engine", &engine, "running").await;
    let pr = kadmo.work_to_pr(&job, ("Kadmo (Codex)", "https://kadmo.example/runs/1"), false).await;
    kadmo.respond(&job, "Codex finished the migration; PR opened.").await;
    h.assert_pr_run(&kadmo, &job, &pr);
}

/// DIR-040 Replicas: resolves the assigned issue end to end: its PR merges and the issue is Done.
#[tokio::test]
async fn dir_040_replicas_resolve_assigned_issues() {
    let h = hub().await;
    let mut replicas = h.install("Replicas", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue_in_state("Broken link in the footer", "Points to the old docs.", Some("unstarted"));
    h.assign(&issue, &replicas);
    let job = replicas.next_job().await;
    let pr = replicas.work_to_pr(&job, ("Replica", "https://replicas.example/r/1"), false).await;
    assert_eq!(h.state_name(&issue), "In Progress");
    replicas.respond(&job, "Fixed the link.").await;
    h.assert_pr_run(&replicas, &job, &pr);
    h.merge(&pr).await;
    assert_eq!(h.state_name(&issue), "Done");
    assert_eq!(h.pr_meta(&issue, &pr.url)["state"], "merged");
}

/// DIR-041 Blocks: automates delivery from the issue: plan, PR, CI, preview and merge, all
/// visible on the issue, every plan step completed.
#[tokio::test]
async fn dir_041_blocks_automates_delivery() {
    let h = hub().await;
    let mut blocks = h.install("Blocks", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue("Add a changelog page", "List releases with notes.");
    h.delegate(&issue, &blocks);
    let job = blocks.next_job().await;
    let pr = blocks.work_to_pr(&job, ("Blocks pipeline", "https://blocks.example/p/1"), false).await;
    h.checks(&pr, "success").await;
    h.preview(&pr, "https://blocks-preview-1.netlify.app").await;
    h.merge(&pr).await;
    blocks.plan(&job, &[("Implement", "completed"), ("CI", "completed"), ("Preview", "completed"), ("Merge", "completed")], Some("Changelog page shipped"), None).await;
    blocks.respond(&job, "Shipped: merged after green CI and a preview.").await;
    h.assert_pr_run(&blocks, &job, &pr);
    let row = h.session(&job.session);
    assert!(row["plan"]["entries"].as_array().unwrap().iter().all(|e| e["status"] == "completed"));
    assert_eq!(h.state_name(&issue), "Done");
    let meta = h.pr_meta(&issue, &pr.url);
    assert_eq!((meta["state"].as_str(), meta["checks"].as_str()), (Some("merged"), Some("success")), "{meta}");
}

/// DIR-058 Producta: attempts to resolve issues automatically: a failed attempt is reported as an
/// error; a person's reply in the thread sends it back to work, and the retry opens a PR.
#[tokio::test]
async fn dir_058_producta_attempts_and_retries() {
    let h = hub().await;
    let mut producta = h.install("Producta", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue("Invoices show the wrong currency", "EUR customers see USD.");
    h.delegate(&issue, &producta);
    let job = producta.next_job().await;
    producta.thought(&job, "Attempting an automatic fix").await;
    producta.error(&job, "Couldn't reproduce: no EUR fixture in the test data.").await;
    let row = h.session(&job.session);
    assert_eq!(row["status"], "error");
    let thread = row["comment_id"].as_str().expect("the failure is posted in a thread").to_string();
    h.reply(&issue, &thread, "Use the customer acme-eu, it bills in EUR.");
    let ev = producta.next_prompt().await;
    assert!(ev["agentActivity"]["content"]["body"].as_str().unwrap().contains("acme-eu"));
    assert_eq!(h.session(&job.session)["status"], "pending", "the reply re-opens the session");
    let pr = producta.work_to_pr(&job, ("Producta attempt 2", "https://producta.example/a/2"), false).await;
    producta.respond(&job, "Reproduced with acme-eu and fixed the currency.").await;
    h.assert_pr_run(&producta, &job, &pr);
    let kinds = h.kinds(&job.session);
    assert!(kinds.contains(&"error".to_string()) && kinds.contains(&"prompt".to_string()), "{kinds:?}");
}

/// DIR-341 Aldena: a team of AI agents (planner, coder, reviewer) converts the issue into a PR;
/// each member's step is in the plan and in the timeline.
#[tokio::test]
async fn dir_341_aldena_agent_team() {
    let h = hub().await;
    let mut aldena = h.install("Aldena", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue("Bulk edit labels", "Select many issues and change labels.");
    h.delegate(&issue, &aldena);
    let job = aldena.next_job().await;
    aldena.thought(&job, "Planner: splitting the work").await;
    aldena.plan(&job, &[("Planner: spec", "completed"), ("Coder: implement", "inProgress"), ("Reviewer: review", "pending")], Some("Bulk label editing"), None).await;
    let pr = aldena.open_pr(&job, false).await;
    aldena.action(&job, "Reviewer approved", &pr.url, "no findings").await;
    aldena.plan(&job, &[("Planner: spec", "completed"), ("Coder: implement", "completed"), ("Reviewer: review", "completed")], None, None).await;
    aldena.respond(&job, "The team opened and reviewed the PR.").await;
    h.assert_pr_run(&aldena, &job, &pr);
    let entries = h.session(&job.session)["plan"]["entries"].clone();
    assert_eq!(entries.as_array().unwrap().len(), 3);
    assert_eq!(entries[2]["content"], "Reviewer: review");
}

/// DIR-351 Seflo: works assigned issues with Codex / ChatGPT and answers with a reviewed comment
/// rather than a PR.
#[tokio::test]
async fn dir_351_seflo_posts_a_reviewed_comment() {
    let h = hub().await;
    let mut seflo = h.install("Seflo", ASSIGNABLE, Delivery::Webhook).await;
    let issue = h.issue("Why is the nightly export slow?", "It takes two hours since Monday.");
    h.assign(&issue, &seflo);
    let job = seflo.next_job().await;
    seflo.thought(&job, "Asking Codex to investigate").await;
    seflo.action(&job, "Investigated", "export job logs", "N+1 query on attachments").await;
    seflo.action(&job, "Reviewed answer", "second pass", "confirmed").await;
    let answer = "Reviewed answer: the export runs one attachment query per issue since Monday's change. Batch the query.";
    seflo.respond(&job, answer).await;
    let row = h.session(&job.session);
    assert_eq!(row["status"], "complete");
    assert!(h.comments_by(&issue, &seflo.user_id).iter().any(|c| c == answer), "the answer is Seflo's comment");
    assert!(h.prs(&issue).is_empty(), "no PR for this flow");
    assert_eq!(seflo.bad_signatures.load(std::sync::atomic::Ordering::SeqCst), 0);
}
