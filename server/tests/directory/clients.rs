//! Client-mode directory rows: third-party services that create issues in the tracker. Each
//! scenario plays the service's side with the kit (an OAuth app, a personal API key, the MCP
//! endpoint or an inbound address) against fixture data, and checks the issues it leaves
//! behind, including that re-running the service does not file duplicates.

use crate::kit::*;
use serde_json::{Value, json};

fn labels(issue: &Value) -> Vec<String> {
    issue["labels"]["nodes"].as_array().into_iter().flatten().filter_map(|l| l["name"].as_str().map(str::to_string)).collect()
}

/// DIR-132 Argorant: outreach campaign replies and campaign completions open issues. Runs as a
/// public OAuth app (PKCE) with only `read` and `issues:create`.
#[tokio::test]
async fn dir_132_outreach_replies() {
    let s = Server::start().await;
    let app = s.oauth_app("Outreach tool").await;
    let api = app.authorize_pkce("read,issues:create").await;

    let events = [
        json!({"kind": "reply", "id": "rep_1", "campaign": "Q1 founders", "from": "cto@prospect.test", "text": "Interested, can we talk Tuesday?"}),
        json!({"kind": "reply", "id": "rep_2", "campaign": "Q1 founders", "from": "ops@other.test", "text": "Please remove me."}),
        json!({"kind": "completed", "id": "cmp_1", "campaign": "Q1 founders", "sent": 120, "replies": 2}),
    ];
    let file = |e: &Value| {
        let (title, body) = match e["kind"].as_str().unwrap() {
            "reply" => (format!("Reply from {} ({})", e["from"].as_str().unwrap(), e["campaign"].as_str().unwrap()), e["text"].as_str().unwrap().to_string()),
            _ => (format!("Campaign finished: {}", e["campaign"].as_str().unwrap()), format!("{} sent, {} replies.", e["sent"], e["replies"])),
        };
        (title, format!("{body}\n\noutreach-event: {}", e["id"].as_str().unwrap()))
    };
    for _run in 0..2 {
        for e in &events {
            let (title, description) = file(e);
            api.upsert_by_marker(&format!("outreach-event: {}", e["id"].as_str().unwrap()), json!({"teamId": s.team, "title": title, "description": description})).await;
        }
    }
    let issues = api.issues(json!({"description": {"contains": "outreach-event:"}})).await;
    assert_eq!(issues.len(), 3, "a second run files nothing new");
    let titles: Vec<&str> = issues.iter().map(|i| i["title"].as_str().unwrap()).collect();
    assert!(titles.contains(&"Reply from cto@prospect.test (Q1 founders)"));
    assert!(titles.contains(&"Campaign finished: Q1 founders"));
    let done = issues.iter().find(|i| i["title"] == "Campaign finished: Q1 founders").unwrap();
    assert!(done["description"].as_str().unwrap().starts_with("120 sent, 2 replies."));
    // The narrow grant cannot do more than file issues.
    let denied = api.gql("mutation { commentCreate(input: { issueId: \"TNG-1\", body: \"x\" }) { success } }", json!({})).await;
    assert_eq!(denied["errors"][0]["extensions"]["type"], "forbidden");
    assert_eq!(s.issue("TNG-1")["creator_id"], json!(s.admin), "issues are filed as the person who installed the app");
}

/// DIR-153 AppReviewBot: App Store and Google Play reviews arrive as issues.
#[tokio::test]
async fn dir_153_app_reviews() {
    let s = Server::start().await;
    let api = s.api_key();
    let reviews = [
        json!({"store": "App Store", "id": "ios-8812", "stars": 1, "author": "mika", "title": "Crashes on launch", "body": "Since 3.2 the app closes at the splash screen.", "version": "3.2.0", "url": "https://apps.apple.test/review/8812"}),
        json!({"store": "Google Play", "id": "gp-77", "stars": 4, "author": "Dana", "title": "", "body": "Love it, wish widgets were bigger.", "version": "3.2.1", "url": "https://play.google.test/review/77"}),
    ];
    for _run in 0..2 {
        for r in &reviews {
            let stars = r["stars"].as_i64().unwrap();
            let summary = if r["title"].as_str().unwrap().is_empty() { r["body"].as_str().unwrap().chars().take(40).collect::<String>() } else { r["title"].as_str().unwrap().to_string() };
            let input = json!({
                "teamId": s.team,
                "title": format!("{} {}★: {summary}", r["store"].as_str().unwrap(), stars),
                "description": format!("{}\n\nBy {} on version {}. {}\n\nreview-id: {}", r["body"].as_str().unwrap(), r["author"].as_str().unwrap(), r["version"].as_str().unwrap(), r["url"].as_str().unwrap(), r["id"].as_str().unwrap()),
                "labelIds": ["review"],
                "priority": if stars <= 2 { 2 } else { 4 },
            });
            api.upsert_by_marker(&format!("review-id: {}", r["id"].as_str().unwrap()), input).await;
        }
    }
    let issues = api.issues(json!({"labels": {"name": {"eq": "Review"}}})).await;
    assert_eq!(issues.len(), 2);
    let apple = issues.iter().find(|i| i["title"].as_str().unwrap().starts_with("App Store")).expect("the Apple review");
    let google = issues.iter().find(|i| i["title"].as_str().unwrap().starts_with("Google Play")).expect("the Google review");
    assert_eq!((apple["title"].as_str().unwrap(), apple["priority"].as_i64()), ("App Store 1★: Crashes on launch", Some(2)));
    assert_eq!((google["title"].as_str().unwrap(), google["priority"].as_i64()), ("Google Play 4★: Love it, wish widgets were bigger.", Some(4)));
    assert_eq!(labels(apple), vec!["Review"]);
}

/// DIR-154 RanklyBee: promising sales leads open issues. A confidential OAuth app (server-side,
/// with its client secret) files only leads above its score threshold.
#[tokio::test]
async fn dir_154_sales_leads() {
    let s = Server::start().await;
    let app = s.oauth_app("Lead finder").await;
    let api = app.authorize_confidential("read,issues:create").await;
    let leads = [
        json!({"id": "lead-1", "company": "Acme Freight", "score": 91, "signal": "Hiring 12 engineers; asked about SSO"}),
        json!({"id": "lead-2", "company": "Tiny Blog", "score": 22, "signal": "Visited pricing once"}),
        json!({"id": "lead-3", "company": "Globex", "score": 78, "signal": "Trial team grew to 30"}),
    ];
    for l in leads.iter().filter(|l| l["score"].as_i64().unwrap() >= 70) {
        api.upsert_by_marker(
            &format!("lead-id: {}", l["id"].as_str().unwrap()),
            json!({"teamId": s.team, "title": format!("Lead: {} (score {})", l["company"].as_str().unwrap(), l["score"]), "description": format!("{}\n\nlead-id: {}", l["signal"].as_str().unwrap(), l["id"].as_str().unwrap()), "priority": 2}),
        )
        .await;
    }
    let issues = api.issues(json!({"title": {"startsWith": "Lead:"}})).await;
    let mut titles: Vec<&str> = issues.iter().map(|i| i["title"].as_str().unwrap()).collect();
    titles.sort();
    assert_eq!(titles, vec!["Lead: Acme Freight (score 91)", "Lead: Globex (score 78)"]);
}

/// DIR-155 API Indonesia: issues for upcoming Indonesian public holidays, due on the day, made
/// by a scheduled job with an API key; a rerun does not repeat them.
#[tokio::test]
async fn dir_155_holiday_issues() {
    let s = Server::start().await;
    let api = s.api_key();
    // A holiday feed as the service publishes it (fixture, not fetched).
    let holidays = [("2027-01-01", "Tahun Baru Masehi"), ("2027-03-29", "Hari Suci Nyepi"), ("2027-08-17", "Hari Kemerdekaan Republik Indonesia")];
    let today = "2027-01-15";
    for _run in 0..2 {
        for (date, name) in holidays.iter().filter(|(d, _)| *d >= today) {
            api.upsert_by_marker(
                &format!("holiday: {date}"),
                json!({"teamId": s.team, "title": format!("Holiday: {name}"), "description": format!("Public holiday in Indonesia. Plan coverage.\n\nholiday: {date}"), "dueDate": date}),
            )
            .await;
        }
    }
    let issues = api.issues(json!({"title": {"startsWith": "Holiday:"}})).await;
    let mut got: Vec<(String, String)> = issues.iter().map(|i| (i["dueDate"].as_str().unwrap().to_string(), i["title"].as_str().unwrap().to_string())).collect();
    got.sort();
    assert_eq!(got, vec![("2027-03-29".into(), "Holiday: Hari Suci Nyepi".into()), ("2027-08-17".into(), "Holiday: Hari Kemerdekaan Republik Indonesia".into())], "past holidays are skipped, none repeated");
    let upcoming = api.issues(json!({"dueDate": {"lt": "2027-04-01"}})).await;
    assert_eq!(upcoming.len(), 1, "due dates are real dates the filter understands");
}

/// DIR-292 Citypicked: private customer feedback and Google reviews become issues, through an
/// inbound address (no API client), with the review linked.
#[tokio::test]
async fn dir_292_feedback_and_reviews() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Citypicked", "template": {"labels": ["Feedback"]}})).await;
    let private = json!({"external_id": "fb-301", "title": "Private feedback: cold coffee at Main St", "description": "Rating 2/5. Visited Saturday.", "priority": "high"});
    let google = json!({"external_id": "g-555", "title": "Google review ★1: rude staff", "description": "Posted publicly on Google.", "links": [{"title": "Google review", "url": "https://maps.google.test/review/555"}], "labels": ["Review"]});
    for _ in 0..2 {
        inbound.post(private.clone()).await;
        inbound.post(google.clone()).await;
    }
    assert_eq!(s.issue_count(), 2, "redeliveries with the same external_id are not filed twice");
    let fb = s.issue("TNG-1");
    assert_eq!((fb["title"].as_str().unwrap(), fb["priority"].as_i64()), ("Private feedback: cold coffee at Main St", Some(2)));
    let g = s.issue("TNG-2");
    let mut ids: Vec<String> = g["label_ids"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).collect();
    ids.sort();
    assert_eq!(ids, vec!["feedback", "review"]);
    let att = s.attachments(g["id"].as_str().unwrap());
    assert_eq!(att[0]["url"], "https://maps.google.test/review/555");
}

/// DIR-304 Asyntai: website AI chatbot conversations become issues. The bot files through the
/// MCP endpoint, as an AI agent would.
#[tokio::test]
async fn dir_304_chatbot_conversations() {
    let s = Server::start().await;
    let mut mcp = s.mcp();
    let init = mcp.initialize().await;
    assert_eq!(init["result"]["serverInfo"]["name"], "tangent");
    let transcript = [("visitor", "Hi, the signup form says my email is invalid."), ("bot", "Which address did you use?"), ("visitor", "anna+test@firm.test")];
    let body = transcript.iter().map(|(who, text)| format!("**{who}:** {text}")).collect::<Vec<_>>().join("\n\n");
    let created = mcp
        .tool("create_issue", json!({"team": "TNG", "title": "Chat: signup rejects plus-addressed emails", "description": format!("{body}\n\nchat-id: conv-42"), "labels": ["Bug"], "priority": "high"}))
        .await;
    assert_eq!(created["identifier"], "TNG-1");
    let issue = s.issue("TNG-1");
    assert_eq!(issue["label_ids"], json!(["bug"]));
    assert!(issue["description"].as_str().unwrap().contains("**visitor:** anna+test@firm.test"));
    // Before filing the next conversation the bot looks for an open duplicate.
    let found = mcp.tool("search_issues", json!({"text": "plus-addressed"})).await;
    let n = found.get("issues").or(found.get("items")).and_then(Value::as_array).map(Vec::len).unwrap_or(0);
    assert_eq!(n, 1);
    mcp.tool("add_comment", json!({"issue": "TNG-1", "body": "Another visitor hit this (conv-43)."})).await;
    assert_eq!(s.comments(issue["id"].as_str().unwrap()).len(), 1);
}

/// DIR-313 RedReplier: social keyword mentions become issues, one per mention, linked to the post.
#[tokio::test]
async fn dir_313_social_mentions() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Social listening", "template": {"title_prefix": "Mention: "}})).await;
    let mentions = [
        json!({"id": "r-1", "network": "Reddit", "keyword": "tangent", "url": "https://reddit.test/r/macapps/1", "text": "Anyone tried Tangent for issue tracking?"}),
        json!({"id": "x-9", "network": "X", "keyword": "tangent app", "url": "https://x.test/status/9", "text": "tangent app sync is so fast"}),
    ];
    for _ in 0..2 {
        for mtn in &mentions {
            let r = inbound
                .post(json!({
                    "external_id": format!("{}", mtn["id"].as_str().unwrap()),
                    "title": format!("{} on {}", mtn["keyword"].as_str().unwrap(), mtn["network"].as_str().unwrap()),
                    "description": mtn["text"],
                    "links": [{"title": format!("{} post", mtn["network"].as_str().unwrap()), "url": mtn["url"]}],
                }))
                .await;
            assert!(r.status == 201 || r.body["duplicate"] == true, "{}", r.body);
        }
    }
    assert_eq!(s.issue_count(), 2);
    assert_eq!(s.issue("TNG-1")["title"], "Mention: tangent on Reddit");
    assert_eq!(s.attachments(s.issue("TNG-2")["id"].as_str().unwrap())[0]["url"], "https://x.test/status/9");
}

/// DIR-321 UseReviews: reviews become issues (OAuth app, PKCE), labelled and prioritised by
/// rating.
#[tokio::test]
async fn dir_321_reviews() {
    let s = Server::start().await;
    let app = s.oauth_app("Review inbox").await;
    let api = app.authorize_pkce("read,write").await;
    let reviews = [("rv-1", 5, "Trustpilot", "Setup took two minutes."), ("rv-2", 2, "G2", "Search misses archived issues.")];
    for (id, stars, site, text) in reviews {
        api.upsert_by_marker(
            &format!("review-id: {id}"),
            json!({"teamId": s.team, "title": format!("{site} review {stars}/5"), "description": format!("{text}\n\nreview-id: {id}"), "labelIds": ["review"], "priority": if stars <= 2 { 2 } else { 0 }}),
        )
        .await;
    }
    let issues = api.issues(json!({"labels": {"name": {"eq": "Review"}}})).await;
    assert_eq!(issues.len(), 2);
    let bad = issues.iter().find(|i| i["title"] == "G2 review 2/5").unwrap();
    assert_eq!(bad["priority"], 2);
}

/// DIR-374 Expiration Reminder: issues for expiring certificates and contracts, due before
/// they expire; a rerun does not duplicate them.
#[tokio::test]
async fn dir_374_expiration_reminders() {
    let s = Server::start().await;
    let api = s.api_key();
    let items = [
        ("cert", "TLS certificate for api.example.com", "2027-02-01", "2027-01-18"),
        ("contract", "Hosting contract with Northwind", "2027-06-30", "2027-05-31"),
    ];
    for _ in 0..2 {
        for (kind, name, expires, remind) in items {
            api.upsert_by_marker(
                &format!("expires: {kind}:{name}"),
                json!({"teamId": s.team, "title": format!("Renew {name}"), "description": format!("Expires {expires}.\n\nexpires: {kind}:{name}"), "dueDate": remind, "assigneeId": s.sam}),
            )
            .await;
        }
    }
    let issues = api.issues(json!({"title": {"startsWith": "Renew"}})).await;
    assert_eq!(issues.len(), 2);
    let cert = issues.iter().find(|i| i["title"] == "Renew TLS certificate for api.example.com").unwrap();
    assert_eq!(cert["dueDate"], "2027-01-18");
    assert_eq!(s.issue(cert["identifier"].as_str().unwrap())["assignee_id"], json!(s.sam));
    let contract = issues.iter().find(|i| i["title"] == "Renew Hosting contract with Northwind").unwrap();
    assert!(contract["description"].as_str().unwrap().starts_with("Expires 2027-06-30."));
}
