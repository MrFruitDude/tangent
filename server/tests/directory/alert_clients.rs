//! Alert, incident and security-finding products that talk to the tracker themselves (client
//! mode): each scenario plays the product with the kit (an OAuth app, a personal API key, the MCP
//! endpoint or an inbound address) on fixture data, and checks what it files, how it keeps the
//! issues in step on later runs, and what it learns back through signed webhooks.

use crate::kit::*;
use serde_json::{Value, json};

const ISSUE_FIELDS: &str = "id identifier title description priority dueDate state { type } labels { nodes { name } } assignee { email }";

async fn update(api: &ApiKeyClient, id: &str, input: Value) -> Value {
    let d = api.ok(&format!("mutation($id: String!, $i: IssueUpdateInput!) {{ issueUpdate(id: $id, input: $i) {{ success issue {{ {ISSUE_FIELDS} }} }} }}"), json!({"id": id, "i": input})).await;
    assert_eq!(d["issueUpdate"]["success"], true);
    d["issueUpdate"]["issue"].clone()
}

async fn comment(api: &ApiKeyClient, issue_id: &str, body: &str) {
    let d = api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": issue_id, "body": body}})).await;
    assert_eq!(d["commentCreate"]["success"], true);
}

/// Issues whose description carries `marker` (how these tools keep their own ids).
async fn by_marker(api: &ApiKeyClient, marker: &str) -> Vec<Value> {
    let d = api.ok(&format!("query($f: IssueFilter) {{ issues(filter: $f, first: 100) {{ nodes {{ {ISSUE_FIELDS} }} }} }}"), json!({"f": {"description": {"contains": marker}}})).await;
    d["issues"]["nodes"].as_array().cloned().unwrap_or_default()
}

fn labels(issue: &Value) -> Vec<String> {
    issue["labels"]["nodes"].as_array().into_iter().flatten().filter_map(|l| l["name"].as_str().map(str::to_string)).collect()
}

fn state_of(issue: &Value) -> &str {
    issue["state"]["type"].as_str().unwrap_or("")
}

/// The last verified Issue delivery about `issue_id`.
fn last_about<'a>(deliveries: &'a [Value], issue_id: &str) -> Option<&'a Value> {
    deliveries.iter().rev().find(|p| p["type"] == "Issue" && p["data"]["id"] == issue_id)
}

/// DIR-073 APX: AI agents find Datadog and Postgres problems, log them as issues, and after
/// fixing one, record the fix and close it. The agent works through the MCP endpoint.
#[tokio::test]
async fn dir_073_apx_agents() {
    let s = Server::start().await;
    let mut mcp = s.mcp();
    mcp.initialize().await;
    // What the agents found (fixtures: a Datadog monitor and a Postgres slow-query report).
    let problems = [
        ("datadog", "dd-mon-5512", "Datadog: checkout-api p95 latency 2.3s (monitor 5512)", "Monitor `checkout-api.p95 > 1s` has alerted 6 times in 24h. Traces point at `GET /cart/:id`.", "high"),
        ("postgres", "pg-q-9f2e", "Postgres: sequential scan on orders by customer_id", "`SELECT * FROM orders WHERE customer_id = $1` averages 840 ms over 12k calls/h; no index on customer_id.", "urgent"),
    ];
    for _run in 0..2 {
        for (source, id, title, evidence, priority) in problems {
            let marker = format!("apx-finding: {source}/{id}");
            let found = mcp.tool("search_issues", json!({"text": marker})).await;
            if found["issues"].as_array().is_some_and(|l| !l.is_empty()) {
                continue;
            }
            mcp.tool("create_issue", json!({"team": "TNG", "title": title, "description": format!("{evidence}\n\n{marker}"), "priority": priority, "labels": ["Bug"]})).await;
        }
    }
    assert_eq!(s.issue_count(), 2, "a second scan logs nothing new");
    let pg = s.issue("TNG-2");
    assert_eq!((pg["title"].as_str().unwrap(), pg["priority"].as_i64()), ("Postgres: sequential scan on orders by customer_id", Some(1)));
    // The agent ships an index, notes the fix and closes the issue.
    mcp.tool("add_comment", json!({"issue": "TNG-2", "body": "Fixed: added `CREATE INDEX CONCURRENTLY orders_customer_id_idx ON orders(customer_id)`; mean time now 3 ms."})).await;
    let done = mcp.tool("update_issue", json!({"issue": "TNG-2", "state": "Done"})).await;
    assert_eq!(done["identifier"], "TNG-2");
    assert_eq!(s.issue("TNG-2")["state_id"], json!(s.state("completed")));
    assert!(s.comments(pg["id"].as_str().unwrap())[0].starts_with("Fixed: added"));
}

/// DIR-111 Stepflo: user-journey friction findings become proposed flow fixes. A step that an
/// open issue already covers gets the proposal as a comment on that issue; the rest are filed.
#[tokio::test]
async fn dir_111_stepflo_flow_fixes() {
    let s = Server::start().await;
    let app = s.oauth_app("Journey analytics").await;
    let api = app.authorize_pkce("read,write").await;
    let existing = api.create_issue(json!({"teamId": s.team, "title": "Signup: email verification step is confusing", "description": "Reported by support.\n\nflow-step: signup/verify-email"})).await;
    let findings = [
        ("signup/verify-email", 0.41, "41% leave at the verify-email step.", "Let people continue and verify later; show a banner until they do."),
        ("checkout/shipping", 0.27, "27% go back from shipping to cart.", "Show the shipping cost on the cart page."),
    ];
    for _run in 0..2 {
        for (step, drop, evidence, fix) in findings {
            let marker = format!("flow-step: {step}");
            let proposal = format!("**Proposed flow fix:** {fix}\n\n**Evidence:** {evidence} (drop-off {:.0}%)", drop * 100.0);
            match by_marker(&api, &marker).await.into_iter().find(|i| state_of(i) != "completed") {
                Some(issue) => {
                    // Tie the proposal to the issue that covers this step, once.
                    if !s.comments(issue["id"].as_str().unwrap()).iter().any(|c| c.contains(fix)) {
                        comment(&api, issue["id"].as_str().unwrap(), &proposal).await;
                    }
                }
                None => {
                    api.create_issue(json!({"teamId": s.team, "title": format!("Flow fix: {step}"), "description": format!("{proposal}\n\n{marker}"), "priority": if drop > 0.3 { 2 } else { 3 }})).await;
                }
            }
        }
    }
    assert_eq!(s.issue_count(), 2, "one existing issue, one new");
    let c = s.comments(existing["id"].as_str().unwrap());
    assert_eq!(c.len(), 1);
    assert!(c[0].contains("Let people continue and verify later") && c[0].contains("drop-off 41%"), "{}", c[0]);
    let new = by_marker(&api, "flow-step: checkout/shipping").await;
    assert_eq!((new[0]["title"].as_str().unwrap(), new[0]["priority"].as_i64()), ("Flow fix: checkout/shipping", Some(3)));
}

/// DIR-118 Beamtrace: AI-search visibility fixes are filed as issues and kept in sync both ways:
/// a changed recommendation updates the issue, a fix no longer needed cancels it, and when the
/// team completes an issue Beamtrace hears it through a signed webhook.
#[tokio::test]
async fn dir_118_beamtrace_synced_fixes() {
    let s = Server::start().await;
    let hook = WebhookReceiver::start().await;
    let api = s.api_key();
    let (_, secret) = api.webhook(&hook.url, &["Issue"]).await;
    let fix = |id: &str, page: &str, text: &str| json!({"id": id, "page": page, "text": text});
    let sync = |fixes: Vec<Value>| {
        let api = &api;
        let team = s.team.clone();
        let canceled = s.state("canceled");
        async move {
            let ids: Vec<String> = fixes.iter().map(|f| f["id"].as_str().unwrap().to_string()).collect();
            for f in &fixes {
                let marker = format!("beamtrace-fix: {}", f["id"].as_str().unwrap());
                let description = format!("{}\n\nPage: {}\n\n{marker}", f["text"].as_str().unwrap(), f["page"].as_str().unwrap());
                match by_marker(api, &marker).await.into_iter().next() {
                    Some(i) if i["description"].as_str() != Some(description.as_str()) => {
                        update(api, i["id"].as_str().unwrap(), json!({"description": description})).await;
                    }
                    Some(_) => {}
                    None => {
                        api.create_issue(json!({"teamId": team, "title": format!("AI search visibility: {}", f["page"].as_str().unwrap()), "description": description})).await;
                    }
                }
            }
            // Fixes Beamtrace no longer recommends are canceled.
            for i in by_marker(api, "beamtrace-fix: ").await {
                let id = i["description"].as_str().unwrap().rsplit("beamtrace-fix: ").next().unwrap().trim().to_string();
                if !ids.contains(&id) && !matches!(state_of(&i), "completed" | "canceled") {
                    update(api, i["id"].as_str().unwrap(), json!({"stateId": canceled})).await;
                }
            }
        }
    };
    sync(vec![fix("bt-1", "/pricing", "Add an FAQ block answering 'does it work offline'."), fix("bt-2", "/docs/sync", "Name the protocol in the first paragraph.")]).await;
    assert_eq!(s.issue_count(), 2);
    sync(vec![fix("bt-1", "/pricing", "Add an FAQ block answering 'does it work offline' and 'is there SSO'.")]).await;
    let pricing = by_marker(&api, "beamtrace-fix: bt-1").await.remove(0);
    assert!(pricing["description"].as_str().unwrap().contains("is there SSO"), "the issue follows the new recommendation");
    assert_eq!(state_of(&by_marker(&api, "beamtrace-fix: bt-2").await[0]), "canceled", "a dropped fix is canceled");
    assert_eq!(s.issue_count(), 2, "no duplicates");
    // The team ships the pricing fix; Beamtrace learns it from the signed webhook.
    update(&s.api_key(), pricing["id"].as_str().unwrap(), json!({"stateId": s.state("completed")})).await;
    let deliveries = hook.verified(&secret, 5).await;
    let last = last_about(&deliveries, pricing["id"].as_str().unwrap()).unwrap();
    assert_eq!((last["action"].as_str(), last["data"]["state"]["type"].as_str()), (Some("update"), Some("completed")));
    assert!(last["data"]["description"].as_str().unwrap().contains("beamtrace-fix: bt-1"), "the delivery carries Beamtrace's own id");
}

/// DIR-138 Pendium: gaps in AI search visibility become issues, one per gap, labelled and
/// prioritised by how often competitors are cited instead.
#[tokio::test]
async fn dir_138_pendium_visibility_gaps() {
    let s = Server::start().await;
    let api = s.api_key();
    let gaps = [
        ("gap-a", "best open source issue tracker", 0.0, 0.8, &["ChatGPT", "Perplexity"][..]),
        ("gap-b", "self hosted issue tracker", 0.2, 0.5, &["Gemini"][..]),
    ];
    for _run in 0..2 {
        for (id, prompt, ours, theirs, engines) in gaps {
            api.upsert_by_marker(
                &format!("pendium-gap: {id}"),
                json!({"teamId": s.team, "title": format!("AI search gap: \"{prompt}\""), "description": format!("Cited in {:.0}% of answers (competitors {:.0}%) on {}.\n\npendium-gap: {id}", ours * 100.0, theirs * 100.0, engines.join(", ")), "labelIds": ["feedback"], "priority": if theirs - ours >= 0.5 { 2 } else { 3 }}),
            )
            .await;
        }
    }
    let issues = by_marker(&api, "pendium-gap:").await;
    assert_eq!(issues.len(), 2);
    let a = issues.iter().find(|i| i["description"].as_str().unwrap().contains("gap-a")).unwrap();
    assert_eq!((a["title"].as_str().unwrap(), a["priority"].as_i64(), labels(a)), ("AI search gap: \"best open source issue tracker\"", Some(2), vec!["Feedback".to_string()]));
    assert!(a["description"].as_str().unwrap().starts_with("Cited in 0% of answers (competitors 80%) on ChatGPT, Perplexity."));
}

/// DIR-182 Subtext: issues waiting in triage get evidence from real user sessions (how many
/// sessions hit it, replay links), and widely seen ones are raised in priority.
#[tokio::test]
async fn dir_182_subtext_triage_evidence() {
    let s = Server::start().await;
    let triage = s.state("triage");
    s.native(&[
        m("issues", "t1", "create", json!({"team_id": s.team, "title": "Export to CSV hangs", "state_id": triage, "priority": 0})),
        m("issues", "t2", "create", json!({"team_id": s.team, "title": "Avatar upload rotates photos", "state_id": triage, "priority": 0})),
        m("issues", "t3", "create", json!({"team_id": s.team, "title": "Old ticket already in progress", "state_id": s.state("started")})),
    ]);
    let app = s.oauth_app("Session evidence").await;
    let api = app.authorize_pkce("read,write").await;
    // Sessions Subtext recorded, matched to issues by its own text similarity (fixture).
    let sessions = json!({
        "Export to CSV hangs": [{"id": "s-11", "url": "https://subtext.test/s/11"}, {"id": "s-12", "url": "https://subtext.test/s/12"}, {"id": "s-19", "url": "https://subtext.test/s/19"}],
        "Avatar upload rotates photos": [{"id": "s-31", "url": "https://subtext.test/s/31"}],
        "Old ticket already in progress": [{"id": "s-40", "url": "https://subtext.test/s/40"}],
    });
    let queue = api.issues(json!({"state": {"type": {"eq": "triage"}}})).await;
    assert_eq!(queue.len(), 2, "only triage issues are worked on");
    for issue in &queue {
        let seen = sessions[issue["title"].as_str().unwrap()].as_array().unwrap();
        let links: Vec<String> = seen.iter().map(|x| format!("- [Session {}]({})", x["id"].as_str().unwrap(), x["url"].as_str().unwrap())).collect();
        comment(&api, issue["id"].as_str().unwrap(), &format!("**Seen in {} user sessions.**\n\n{}", seen.len(), links.join("\n"))).await;
        if seen.len() >= 3 {
            update(&api, issue["id"].as_str().unwrap(), json!({"priority": 2})).await;
        }
    }
    let csv = s.issue("t1");
    assert_eq!(csv["priority"], 2, "widely seen: raised to high");
    let c = s.comments("t1");
    assert!(c[0].starts_with("**Seen in 3 user sessions.**") && c[0].contains("[Session s-19](https://subtext.test/s/19)"), "{}", c[0]);
    assert_eq!(s.issue("t2")["priority"], 0);
    assert_eq!(s.comments("t2").len(), 1);
    assert!(s.comments("t3").is_empty(), "issues outside triage are left alone");
}

/// DIR-189 InfraNest: infrastructure warnings and incidents become issues through an inbound
/// address: warnings at low priority, incidents urgent, and a recovered check closes its issue.
#[tokio::test]
async fn dir_189_infranest_infrastructure() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "InfraNest", "alert_lifecycle": true, "template": {"title_prefix": "[infra] "}})).await;
    let events = [
        json!({"id": "w-disk-db1", "kind": "warning", "status": "firing", "resource": "db-1", "check": "Disk usage", "message": "Disk 82% full"}),
        json!({"id": "i-lb-eu", "kind": "incident", "status": "firing", "resource": "lb-eu-west", "check": "Health checks", "message": "Load balancer health checks failing"}),
        json!({"id": "w-disk-db1", "kind": "warning", "status": "firing", "resource": "db-1", "check": "Disk usage", "message": "Disk 83% full"}),
        json!({"id": "i-lb-eu", "kind": "incident", "status": "resolved", "resource": "lb-eu-west", "check": "Health checks", "message": "Health checks passing again"}),
    ];
    for e in &events {
        let r = inbound
            .post(json!({
                "external_id": e["id"], "status": e["status"],
                "title": format!("{}: {}", e["resource"].as_str().unwrap(), e["check"].as_str().unwrap()),
                "description": e["message"],
                "priority": if e["kind"] == "incident" { "urgent" } else { "low" },
                "comment": format!("InfraNest: {}", e["message"].as_str().unwrap()),
            }))
            .await;
        assert!(r.status == 201 || r.status == 200, "{}", r.body);
    }
    assert_eq!(s.issue_count(), 2, "a repeated warning is not filed twice");
    let warning = s.issue("TNG-1");
    assert_eq!((warning["title"].as_str().unwrap(), warning["priority"].as_i64()), ("[infra] db-1: Disk usage", Some(4)));
    let incident = s.issue("TNG-2");
    assert_eq!((incident["title"].as_str().unwrap(), incident["priority"].as_i64()), ("[infra] lb-eu-west: Health checks", Some(1)), "updates keep the address's title prefix");
    assert_eq!(incident["state_id"], json!(s.state("completed")), "the recovered incident is closed");
    assert_eq!(s.comments(incident["id"].as_str().unwrap()), vec!["InfraNest: Health checks passing again".to_string()]);
}

/// DIR-200 GenGuardX: problems found in AI agents are filed, then tracked: GenGuardX reads each
/// problem's state back (and hears changes by webhook) to report which are still open.
#[tokio::test]
async fn dir_200_genguardx_tracks_agent_problems() {
    let s = Server::start().await;
    let hook = WebhookReceiver::start().await;
    let api = s.api_key();
    let (_, secret) = api.webhook(&hook.url, &["Issue"]).await;
    let problems = [
        ("ggx-1", "support-bot", "Prompt injection via pasted ticket text leaks the system prompt", 1),
        ("ggx-2", "sales-agent", "Hallucinated discount (40%) offered in 3 of 50 test chats", 2),
        ("ggx-3", "support-bot", "Answers in English to German questions", 4),
    ];
    for (id, agent, title, priority) in problems {
        api.upsert_by_marker(&format!("genguardx: {id}"), json!({"teamId": s.team, "title": format!("[{agent}] {title}"), "description": format!("Found by an automated red-team run.\n\ngenguardx: {id}"), "priority": priority, "labelIds": ["bug"]})).await;
    }
    // The team fixes one and drops another.
    let issues = by_marker(&api, "genguardx:").await;
    let pick = |id: &str| issues.iter().find(|i| i["description"].as_str().unwrap().ends_with(&format!("genguardx: {id}"))).unwrap()["id"].as_str().unwrap().to_string();
    update(&api, &pick("ggx-1"), json!({"stateId": s.state("completed")})).await;
    update(&api, &pick("ggx-3"), json!({"stateId": s.state("canceled")})).await;
    // Tracking: state read back per problem.
    let report: Vec<(String, String)> = {
        let mut r: Vec<(String, String)> = by_marker(&api, "genguardx:")
            .await
            .iter()
            .map(|i| (i["description"].as_str().unwrap().rsplit("genguardx: ").next().unwrap().to_string(), state_of(i).to_string()))
            .collect();
        r.sort();
        r
    };
    assert_eq!(report, vec![("ggx-1".into(), "completed".into()), ("ggx-2".into(), "unstarted".into()), ("ggx-3".into(), "canceled".into())]);
    let deliveries = hook.verified(&secret, 5).await;
    assert_eq!(last_about(&deliveries, &pick("ggx-1")).unwrap()["data"]["state"]["type"], "completed", "and by webhook");
}

/// DIR-212 GSC Wizard: Search Console alerts (coverage drops, manual actions, Core Web Vitals)
/// become issues, prioritised by alert type, without duplicates across daily runs.
#[tokio::test]
async fn dir_212_gsc_wizard_alerts() {
    let s = Server::start().await;
    let app = s.oauth_app("Search Console alerts").await;
    let api = app.authorize_confidential("read,issues:create").await;
    let alerts = [
        ("manual_action", "example.test", "Manual action: unnatural links to your site", "2026-12-08"),
        ("coverage_drop", "example.test/blog", "Indexed pages fell from 1,240 to 860", "2026-12-08"),
        ("cwv", "example.test/pricing", "INP 380 ms on mobile (poor)", "2026-12-07"),
    ];
    for _day in 0..2 {
        for (kind, property, text, date) in alerts {
            let priority = match kind {
                "manual_action" => 1,
                "coverage_drop" => 2,
                _ => 3,
            };
            api.upsert_by_marker(&format!("gsc-alert: {kind}/{property}/{date}"), json!({"teamId": s.team, "title": format!("Search Console: {text}"), "description": format!("Property: {property}\n\ngsc-alert: {kind}/{property}/{date}"), "priority": priority})).await;
        }
    }
    let issues = api.issues(json!({"title": {"startsWith": "Search Console:"}})).await;
    assert_eq!(issues.len(), 3);
    let manual = issues.iter().find(|i| i["title"].as_str().unwrap().contains("Manual action")).unwrap();
    assert_eq!(manual["priority"], 1);
}

/// DIR-326 Deviera: engineering signals (a red main branch, a stale PR, a vulnerable
/// dependency) become issues automatically, and a signal that clears closes its issue.
#[tokio::test]
async fn dir_326_deviera_signals() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Deviera", "alert_lifecycle": true})).await;
    let signals = [
        json!({"id": "ci-main", "status": "firing", "title": "main is red: 4 failing tests in sync/", "priority": "urgent", "links": ["https://ci.example.test/runs/991"]}),
        json!({"id": "pr-stale-412", "status": "firing", "title": "PR #412 waiting for review for 6 days", "priority": "medium"}),
        json!({"id": "dep-openssl", "status": "firing", "title": "openssl 3.0.13 has a high-severity advisory", "priority": "high"}),
        json!({"id": "ci-main", "status": "resolved", "title": "main is red: 4 failing tests in sync/", "comment": "main is green again (run 995)."}),
    ];
    for sig in &signals {
        let mut body = sig.clone();
        body["external_id"] = body["id"].take();
        inbound.post(body).await;
    }
    assert_eq!(s.issue_count(), 3);
    let ci = s.issue("TNG-1");
    assert_eq!(ci["state_id"], json!(s.state("completed")));
    assert_eq!(ci["priority"], 1);
    assert_eq!(s.attachments(ci["id"].as_str().unwrap())[0]["url"], "https://ci.example.test/runs/991");
    assert_eq!(s.comments(ci["id"].as_str().unwrap()), vec!["main is green again (run 995).".to_string()]);
    assert_eq!(s.issue("TNG-3")["priority"], 2);
}

/// DIR-338 Runframe: after a postmortem, each action item becomes an issue (team, priority, due
/// date); status changes made in the tracker sync back to Runframe by webhook.
#[tokio::test]
async fn dir_338_runframe_follow_ups() {
    let s = Server::start().await;
    let hook = WebhookReceiver::start().await;
    let app = s.oauth_app("Runframe").await;
    let api = app.authorize_pkce("read,write").await;
    let (_, secret) = s.api_key().webhook(&hook.url, &["Issue"]).await;
    let postmortem = json!({"incident": "INC-88", "title": "Search outage", "url": "https://runframe.test/incidents/INC-88", "actions": [
        {"id": "act-1", "title": "Add a read replica for search", "priority": "high", "due": "2026-12-20"},
        {"id": "act-2", "title": "Alert on index lag above 60s", "priority": "medium", "due": "2026-12-14"},
    ]});
    let mut created = Vec::new();
    for a in postmortem["actions"].as_array().unwrap() {
        let (issue, _) = api
            .upsert_by_marker(
                &format!("runframe-action: {}", a["id"].as_str().unwrap()),
                json!({"teamId": s.team, "title": a["title"], "dueDate": a["due"], "priority": if a["priority"] == "high" { 2 } else { 3 },
                       "description": format!("Follow-up from [{} {}]({}).\n\nrunframe-action: {}", postmortem["incident"].as_str().unwrap(), postmortem["title"].as_str().unwrap(), postmortem["url"].as_str().unwrap(), a["id"].as_str().unwrap())}),
            )
            .await;
        created.push(issue);
    }
    assert_eq!(created[0]["dueDate"], "2026-12-20");
    assert_eq!(created[1]["priority"], 3);
    // An engineer starts one and finishes the other in Tangent; Runframe's view follows.
    update(&s.api_key(), created[0]["id"].as_str().unwrap(), json!({"stateId": s.state("started")})).await;
    update(&s.api_key(), created[1]["id"].as_str().unwrap(), json!({"stateId": s.state("completed")})).await;
    let deliveries = hook.verified(&secret, 4).await;
    let status = |i: usize| last_about(&deliveries, created[i]["id"].as_str().unwrap()).unwrap()["data"]["state"]["type"].as_str().unwrap().to_string();
    assert_eq!((status(0), status(1)), ("started".to_string(), "completed".to_string()));
}

/// DIR-346 Pensar: security findings are synced as issues: severity changes update the issue,
/// a fixed finding closes it, and a reopen in the tracker reaches Pensar by webhook.
#[tokio::test]
async fn dir_346_pensar_synced_findings() {
    let s = Server::start().await;
    let hook = WebhookReceiver::start().await;
    let app = s.oauth_app("Pensar").await;
    let api = app.authorize_confidential("read,write").await;
    let (_, secret) = s.api_key().webhook(&hook.url, &["Issue"]).await;
    let finding = |sev: i64, status: &str| json!({"id": "pf-77", "title": "SQL injection in /api/search?q=", "file": "server/search.rs:41", "severity": sev, "status": status});
    let sync = |f: Value| {
        let api = &api;
        let team = s.team.clone();
        let done = s.state("completed");
        async move {
            let marker = format!("pensar-finding: {}", f["id"].as_str().unwrap());
            let found = by_marker(api, &marker).await.into_iter().next();
            match (found, f["status"].as_str().unwrap()) {
                (None, "open") => {
                    api.create_issue(json!({"teamId": team, "title": f["title"], "priority": f["severity"], "labelIds": ["bug"], "description": format!("In `{}`.\n\n{marker}", f["file"].as_str().unwrap())})).await;
                }
                (Some(i), "open") if i["priority"] != f["severity"] => {
                    update(api, i["id"].as_str().unwrap(), json!({"priority": f["severity"]})).await;
                }
                (Some(i), "fixed") if state_of(&i) != "completed" => {
                    update(api, i["id"].as_str().unwrap(), json!({"stateId": done})).await;
                }
                _ => {}
            }
        }
    };
    sync(finding(2, "open")).await;
    sync(finding(2, "open")).await;
    assert_eq!(s.issue_count(), 1);
    sync(finding(1, "open")).await;
    assert_eq!(s.issue("TNG-1")["priority"], 1, "severity raised in Pensar");
    sync(finding(1, "fixed")).await;
    assert_eq!(s.issue("TNG-1")["state_id"], json!(s.state("completed")));
    // Someone reopens it in Tangent: Pensar hears it.
    update(&s.api_key(), s.issue("TNG-1")["id"].as_str().unwrap(), json!({"stateId": s.state("unstarted")})).await;
    let deliveries = hook.verified(&secret, 4).await;
    let last = last_about(&deliveries, s.issue("TNG-1")["id"].as_str().unwrap()).unwrap();
    assert_eq!(last["data"]["state"]["type"], "unstarted");
    assert!(last["data"]["description"].as_str().unwrap().contains("pensar-finding: pf-77"));
}

/// DIR-359 Fencer: a security platform files findings as issues, or attaches a finding to an
/// issue that already tracks the same problem, through an inbound address.
#[tokio::test]
async fn dir_359_fencer_file_or_attach() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Fencer", "alert_lifecycle": true, "template": {"labels": ["Bug"]}})).await;
    let r = inbound.post(json!({"external_id": "fx-1", "title": "Public S3 bucket: assets-prod", "description": "Fencer cloud scan.", "priority": "high", "links": [{"title": "Fencer finding", "url": "https://app.fencer.test/findings/fx-1"}]})).await;
    assert_eq!(r.status, 201);
    // The same misconfiguration found by the code scanner: attached, not filed again.
    let r = inbound.post(json!({"external_id": "fx-2", "attach_to": "TNG-1", "title": "Terraform makes assets-prod public", "description": "`infra/s3.tf` line 12 sets `acl = \"public-read\"`.", "links": [{"title": "Fencer finding", "url": "https://app.fencer.test/findings/fx-2"}]})).await;
    assert_eq!((r.status, r.body["attached"].clone()), (200, json!(true)), "{}", r.body);
    assert_eq!(s.issue_count(), 1);
    let id = s.issue("TNG-1")["id"].as_str().unwrap().to_string();
    let urls: Vec<String> = s.attachments(&id).iter().map(|a| a["url"].as_str().unwrap().to_string()).collect();
    assert_eq!(urls, vec!["https://app.fencer.test/findings/fx-1", "https://app.fencer.test/findings/fx-2"]);
    assert!(s.comments(&id)[0].contains("acl = \"public-read\""));
    // The issue stands for both findings: fixing fx-2 alone leaves it open while fx-1 is open.
    let r = inbound.post(json!({"external_id": "fx-2", "status": "resolved", "title": "Terraform makes assets-prod public", "comment": "Fixed in Fencer."})).await;
    assert_eq!((r.body["transition"].clone(), r.body["still_open"].clone()), (Value::Null, json!(1)), "{}", r.body);
    assert_eq!(s.issue("TNG-1")["state_id"], json!(s.state("triage")));
    // Once fx-1 is fixed too, the issue is done.
    let r = inbound.post(json!({"external_id": "fx-1", "status": "resolved", "title": "Public S3 bucket: assets-prod", "comment": "Fixed in Fencer."})).await;
    assert_eq!(r.body["transition"], "resolved", "{}", r.body);
    assert_eq!(s.issue("TNG-1")["state_id"], json!(s.state("completed")));
    // fx-2 coming back reopens it; fixing fx-2 again closes it (fx-1 is still fixed).
    let r = inbound.post(json!({"external_id": "fx-2", "status": "firing", "title": "Terraform makes assets-prod public"})).await;
    assert_eq!(r.body["transition"], "reopened", "{}", r.body);
    let r = inbound.post(json!({"external_id": "fx-2", "status": "resolved", "title": "Terraform makes assets-prod public"})).await;
    assert_eq!(r.body["transition"], "resolved", "{}", r.body);
}

/// DIR-360 SecureSlate: compliance security tickets are linked to the issues that do the work:
/// an existing issue gets the ticket link, and a ticket with no issue yet gets a new linked one.
#[tokio::test]
async fn dir_360_secureslate_linked_tickets() {
    let s = Server::start().await;
    let api = s.api_key();
    let work = api.create_issue(json!({"teamId": s.team, "title": "Turn on MFA for the admin console"})).await;
    let inbound = s.inbound(json!({"label": "SecureSlate", "alert_lifecycle": true})).await;
    let tickets = [
        json!({"id": "SS-101", "control": "SOC 2 CC6.1", "title": "Enforce MFA for privileged access", "issue": work["identifier"]}),
        json!({"id": "SS-102", "control": "SOC 2 CC7.2", "title": "Review audit log retention", "issue": null}),
    ];
    for _run in 0..2 {
        for t in &tickets {
            let link = json!({"title": format!("SecureSlate {} ({})", t["id"].as_str().unwrap(), t["control"].as_str().unwrap()), "url": format!("https://app.secureslate.test/tickets/{}", t["id"].as_str().unwrap())});
            let mut body = json!({"external_id": t["id"], "title": t["title"], "description": format!("Control {}.", t["control"].as_str().unwrap()), "links": [link]});
            if let Some(i) = t["issue"].as_str() {
                body["attach_to"] = json!(i);
            }
            let r = inbound.post(body).await;
            assert!(r.status == 200 || r.status == 201, "{}", r.body);
        }
    }
    assert_eq!(s.issue_count(), 2, "the second run links nothing twice");
    let att = s.attachments(work["id"].as_str().unwrap());
    assert_eq!(att.len(), 1);
    assert_eq!((att[0]["title"].as_str(), att[0]["url"].as_str()), (Some("SecureSlate SS-101 (SOC 2 CC6.1)"), Some("https://app.secureslate.test/tickets/SS-101")));
    let new = s.issue("TNG-2");
    assert_eq!(new["title"], "Review audit log retention");
    assert_eq!(s.attachments(new["id"].as_str().unwrap())[0]["url"], "https://app.secureslate.test/tickets/SS-102");
}

/// DIR-361 Nullify: findings above the configured threshold are tracked as issues; a fixed
/// finding completes its issue, and a reopen in the tracker is seen by Nullify's webhook.
#[tokio::test]
async fn dir_361_nullify_tracked_findings() {
    let s = Server::start().await;
    let hook = WebhookReceiver::start().await;
    let app = s.oauth_app("Nullify").await;
    let api = app.authorize_pkce("read,write").await;
    let (_, secret) = s.api_key().webhook(&hook.url, &["Issue"]).await;
    let threshold = 7.0; // CVSS
    let findings = [("nf-1", "Hard-coded AWS key in deploy.sh", 9.1), ("nf-2", "Missing rate limit on /login", 7.5), ("nf-3", "Verbose error page", 3.1)];
    for (id, title, cvss) in findings.iter().filter(|f| f.2 >= threshold) {
        api.upsert_by_marker(&format!("nullify-finding: {id}"), json!({"teamId": s.team, "title": title, "priority": if *cvss >= 9.0 { 1 } else { 2 }, "description": format!("CVSS {cvss}.\n\nnullify-finding: {id}")})).await;
    }
    assert_eq!(s.issue_count(), 2, "below-threshold findings are not filed");
    let key = by_marker(&api, "nullify-finding: nf-1").await.remove(0);
    assert_eq!(key["priority"], 1);
    // Nullify sees the fix land and completes the issue; a person reopens it.
    update(&api, key["id"].as_str().unwrap(), json!({"stateId": s.state("completed")})).await;
    update(&s.api_key(), key["id"].as_str().unwrap(), json!({"stateId": s.state("started")})).await;
    let deliveries = hook.verified(&secret, 4).await;
    let last = last_about(&deliveries, key["id"].as_str().unwrap()).unwrap();
    assert_eq!(last["data"]["state"]["type"], "started", "the reopen reaches Nullify");
    assert_eq!(last["actor"]["email"], "ada@example.com");
}

/// DIR-367 aisy: alerts about new vulnerabilities, filtered by a configuration (minimum severity
/// and watched packages); only matching ones become issues, once each.
#[tokio::test]
async fn dir_367_aisy_configurable_alerts() {
    let s = Server::start().await;
    let api = s.api_key();
    let config = json!({"min_severity": "high", "packages": ["openssl", "next"]});
    let rank = |sev: &str| ["low", "medium", "high", "critical"].iter().position(|x| *x == sev).unwrap();
    let feed = [
        json!({"id": "CVE-2026-1001", "package": "openssl", "severity": "critical", "summary": "Heap overflow in TLS 1.3 handshake"}),
        json!({"id": "CVE-2026-1002", "package": "next", "severity": "medium", "summary": "Open redirect in image loader"}),
        json!({"id": "CVE-2026-1003", "package": "lodash", "severity": "critical", "summary": "Prototype pollution"}),
        json!({"id": "CVE-2026-1004", "package": "next", "severity": "high", "summary": "Cache poisoning in middleware"}),
    ];
    for _poll in 0..2 {
        for v in &feed {
            let watched = config["packages"].as_array().unwrap().iter().any(|p| p == &v["package"]);
            if !watched || rank(v["severity"].as_str().unwrap()) < rank(config["min_severity"].as_str().unwrap()) {
                continue;
            }
            api.upsert_by_marker(
                &format!("aisy-vuln: {}", v["id"].as_str().unwrap()),
                json!({"teamId": s.team, "title": format!("{} in {}: {}", v["id"].as_str().unwrap(), v["package"].as_str().unwrap(), v["summary"].as_str().unwrap()), "priority": if v["severity"] == "critical" { 1 } else { 2 }, "labelIds": ["bug"], "description": format!("Severity {}.\n\naisy-vuln: {}", v["severity"].as_str().unwrap(), v["id"].as_str().unwrap())}),
            )
            .await;
        }
    }
    let mut titles: Vec<String> = by_marker(&api, "aisy-vuln:").await.iter().map(|i| i["title"].as_str().unwrap().to_string()).collect();
    titles.sort();
    assert_eq!(titles, vec!["CVE-2026-1001 in openssl: Heap overflow in TLS 1.3 handshake", "CVE-2026-1004 in next: Cache poisoning in middleware"]);
}

/// DIR-369 Maze: code and cloud risks become issues, labelled by kind (Maze creates the labels
/// it needs), prioritised by exploitability, and not repeated.
#[tokio::test]
async fn dir_369_maze_code_and_cloud_risks() {
    let s = Server::start().await;
    let api = s.api_key();
    let mut label_ids = std::collections::HashMap::new();
    for name in ["Code risk", "Cloud risk"] {
        let d = api.ok("mutation($i: IssueLabelCreateInput!) { issueLabelCreate(input: $i) { success issueLabel { id name } } }", json!({"i": {"name": name, "teamId": s.team}})).await;
        label_ids.insert(name, d["issueLabelCreate"]["issueLabel"]["id"].as_str().unwrap().to_string());
    }
    let risks = [
        ("mz-1", "code", "Deserialization of untrusted input in importer", true),
        ("mz-2", "cloud", "IAM role ci-deployer can assume admin", true),
        ("mz-3", "cloud", "Unused security group allows 0.0.0.0/0 on 22", false),
    ];
    for _run in 0..2 {
        for (id, kind, title, exploitable) in risks {
            let label = if kind == "code" { "Code risk" } else { "Cloud risk" };
            api.upsert_by_marker(&format!("maze-risk: {id}"), json!({"teamId": s.team, "title": title, "labelIds": [label_ids[label]], "priority": if exploitable { 2 } else { 4 }, "description": format!("Maze {kind} risk.\n\nmaze-risk: {id}")})).await;
        }
    }
    let issues = by_marker(&api, "maze-risk:").await;
    assert_eq!(issues.len(), 3);
    let cloud = api.issues(json!({"labels": {"name": {"eq": "Cloud risk"}}})).await;
    assert_eq!(cloud.len(), 2);
    let iam = issues.iter().find(|i| i["title"] == "IAM role ci-deployer can assume admin").unwrap();
    assert_eq!((iam["priority"].as_i64(), labels(iam)), (Some(2), vec!["Cloud risk".to_string()]));
}
