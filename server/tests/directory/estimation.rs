//! Estimation tools (wave 15, process-bots-sync): planning-poker products that import issues,
//! run a vote and write the agreed estimate back with `issueUpdate(estimate)`. The team's scale
//! (`Team.issueEstimationType`) decides which values Tangent accepts, so each tool maps its
//! cards onto it. Tools that follow the board through a REST hook settle without answering
//! their own writes.

use crate::bots_kit::*;
use crate::kit::*;
use crate::settle;
use serde_json::{Value, json};

fn s_(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn scale(s: &Server, name: &str) {
    s.native(&[m("teams", &s.team, "update", json!({"estimates_enabled": true, "estimate_scale": name}))]);
}

/// The values an estimation type allows (not extended, no zero).
fn allowed(kind: &str) -> Vec<i64> {
    match kind {
        "exponential" => vec![1, 2, 4, 8, 16],
        "linear" => vec![1, 2, 3, 4, 5],
        _ => vec![1, 2, 3, 5, 8],
    }
}

fn median(v: &mut [i64]) -> i64 {
    v.sort();
    v[v.len() / 2]
}

/// The smallest allowed value at or above `n` (or the largest).
fn snap(n: i64, values: &[i64]) -> i64 {
    values.iter().copied().find(|v| *v >= n).unwrap_or(*values.last().unwrap())
}

/// DIR-238 Kollabe: from inside a planning-poker session the host authorizes through OAuth,
/// picks a team, browses its projects and imports the selected issues. Votes stay hidden until
/// revealed; when the session ends the story points are written to the issues. A vote that is
/// not on the team's scale is snapped to the next value (Tangent refuses off-scale estimates).
#[tokio::test]
async fn dir_238_kollabe_planning_poker() {
    let s = Server::start().await;
    scale(&s, "fibonacci");
    let (_, sam_token, _) = teammate(&s, "Sam Rivera", "sam.rivera@example.com");
    let api = s.api_key();
    let project = api.ok("mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { project { id } } }", json!({"i": {"name": "Checkout v2", "teamIds": [s.team]}})).await;
    let project = s_(&project["projectCreate"]["project"]["id"]);
    for t in ["Card form validation", "Apple Pay button", "Receipt email", "Unrelated chore"] {
        let mut input = json!({"teamId": s.team, "title": t});
        if t != "Unrelated chore" {
            input["projectId"] = json!(project);
        }
        api.create_issue(input).await;
    }
    let mut bot = Bot::connect(&s, &sam_token, "Kollabe", "read,write", &["Issue"]).await;

    // Pick the team, see its scale, browse projects, import the project's issues.
    let teams = bot.ok("{ teams { nodes { id key issueEstimationType } } }", json!({})).await;
    let kind = s_(&teams["teams"]["nodes"][0]["issueEstimationType"]);
    assert_eq!(kind, "fibonacci");
    let projects = bot.ok("{ projects { nodes { id name } } }", json!({})).await;
    assert_eq!(projects["projects"]["nodes"][0]["name"], "Checkout v2");
    let imported = bot.ok("query($f: IssueFilter) { issues(filter: $f) { nodes { id identifier title estimate } } }", json!({"f": {"project": {"id": {"eq": project}}}})).await;
    let mut tickets: Vec<Value> = imported["issues"]["nodes"].as_array().unwrap().clone();
    tickets.sort_by_key(|t| s_(&t["identifier"]));
    assert_eq!(tickets.len(), 3);

    // Votes, revealed together; the median is the result.
    let votes: [&[i64]; 3] = [&[3, 5, 5, 8], &[2, 3, 3], &[4, 4, 6]];
    let values = allowed(&kind);
    let off = bot.api.gql("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": tickets[2]["id"], "i": {"estimate": 4}})).await;
    assert!(off["errors"][0]["message"].as_str().unwrap().contains("estimate must be one of"), "{off}");
    let mut written = vec![];
    for (t, v) in tickets.iter().zip(votes) {
        let points = snap(median(&mut v.to_vec()), &values);
        let u = bot.update(t["id"].as_str().unwrap(), json!({"estimate": points})).await;
        written.push(u["estimate"].as_i64().unwrap());
    }
    assert_eq!(written, vec![5, 3, 5]);
    // The board follows the tracker; Kollabe writes nothing in reply.
    let writes = bot.writes;
    let mut board_updates = 0;
    let rounds = settle!(bot, 2, |e| {
        if e["updatedFrom"].get("estimate").is_some() {
            board_updates += 1;
        }
    });
    assert!(rounds <= 1);
    assert_eq!(board_updates, 3);
    assert_eq!(bot.writes, writes);
    let left = api.issues(json!({"estimate": {"null": true}})).await;
    assert_eq!(left.len(), 1, "only the issue outside the project is unestimated");
}

/// DIR-246 PlanningPoker.live: the topic editor is connected through OAuth; issues from the
/// person's history show up in its autocomplete, and topics are prepared and ordered before the
/// session. The room votes with a custom deck (T-shirt sizes); the result is written to the
/// issue's estimate and the session summary is posted on it.
#[tokio::test]
async fn dir_246_planningpoker_live_sessions() {
    let s = Server::start().await;
    scale(&s, "tshirt");
    let api = s.api_key();
    for t in ["Sync engine: retry with backoff", "Sync engine: conflict banner", "Docs: API keys page"] {
        api.create_issue(json!({"teamId": s.team, "title": t})).await;
    }
    let mut bot = Bot::authorize(&s, &s.token, "PlanningPoker.live", "read,write").await;

    // Autocomplete while typing "sync".
    let hits = bot.ok("query($t: String!) { searchIssues(term: $t, first: 10) { nodes { id identifier title } } }", json!({"t": "sync engine"})).await;
    let mut topics: Vec<Value> = hits["searchIssues"]["nodes"].as_array().unwrap().clone();
    assert_eq!(topics.len(), 2, "{hits}");
    // Voting order: conflict banner first.
    topics.sort_by_key(|t| !s_(&t["title"]).contains("conflict"));
    let deck = [("XS", 1), ("S", 2), ("M", 3), ("L", 5), ("XL", 8)];
    let team = bot.ok("query($id: String!) { team(id: $id) { issueEstimationType } }", json!({"id": s.team})).await;
    assert_eq!(team["team"]["issueEstimationType"], "tshirt");
    let rounds: [&[&str]; 2] = [&["M", "L", "M"], &["S", "S", "XS"]];
    for (t, cards) in topics.iter().zip(rounds) {
        let mut counts: Vec<(&str, usize)> = deck.iter().map(|(c, _)| (*c, cards.iter().filter(|x| **x == *c).count())).collect();
        counts.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        let winner = counts[0].0;
        let points = deck.iter().find(|(c, _)| *c == winner).unwrap().1;
        bot.update(t["id"].as_str().unwrap(), json!({"estimate": points})).await;
        bot.comment(t["id"].as_str().unwrap(), &format!("Planning poker result: **{winner}** (votes: {}).", cards.join(", "))).await;
    }
    let banner = bot.issue("TNG-2").await;
    assert_eq!(banner["estimate"], 3);
    assert!(banner["comments"]["nodes"][0]["body"].as_str().unwrap().contains("**M**"));
    assert_eq!(bot.issue("TNG-1").await["estimate"], 2);
    assert!(bot.issue("TNG-3").await["estimate"].is_null());
}

/// DIR-348 Spades: the host logs in with the tracker account and fetches the unestimated issues
/// with their descriptions and comments. Everyone votes at once; Spades shows the median,
/// average, highest and lowest vote, and the host saves the final estimate with one click.
/// Saved issues drop out of the next fetch. Its REST hook keeps the session view current
/// without writing anything back.
#[tokio::test]
async fn dir_348_spades_team_estimation() {
    let s = Server::start().await;
    scale(&s, "linear");
    let api = s.api_key();
    let a = api.create_issue(json!({"teamId": s.team, "title": "Bulk edit labels", "description": "Select many issues and change labels at once."})).await;
    api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": a["id"], "body": "Should include label groups."}})).await;
    api.create_issue(json!({"teamId": s.team, "title": "Keyboard shortcut cheatsheet"})).await;
    let done = api.create_issue(json!({"teamId": s.team, "title": "Already sized"})).await;
    api.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": done["id"], "i": {"estimate": 2}})).await;
    let mut bot = Bot::connect(&s, &s.token, "Spades", "read,write", &["Issue"]).await;

    let fetch = "query($t: ID) { issues(filter: { team: { id: { eq: $t } }, estimate: { null: true } }) { nodes { id identifier title description comments { nodes { body } } } } }";
    let first = bot.ok(fetch, json!({"t": s.team})).await;
    let mut queue: Vec<Value> = first["issues"]["nodes"].as_array().unwrap().clone();
    queue.sort_by_key(|i| s_(&i["identifier"]));
    assert_eq!(queue.len(), 2);
    assert_eq!(queue[0]["comments"]["nodes"][0]["body"], "Should include label groups.");
    assert!(queue[0]["description"].as_str().unwrap().contains("change labels"));

    let votes = [3, 5, 3, 4];
    let mut sorted = votes.to_vec();
    sorted.sort();
    let stats = json!({"median": sorted[sorted.len() / 2], "average": votes.iter().sum::<i64>() as f64 / votes.len() as f64, "highest": sorted[sorted.len() - 1], "lowest": sorted[0]});
    assert_eq!(stats, json!({"median": 4, "average": 3.75, "highest": 5, "lowest": 3}));
    // The host picks the median.
    bot.update(queue[0]["id"].as_str().unwrap(), json!({"estimate": stats["median"]})).await;
    let rounds = settle!(bot, 2, |e| {
        let _ = e;
    });
    assert!(rounds <= 1);
    assert_eq!(bot.writes, 1);
    let next = bot.ok(fetch, json!({"t": s.team})).await;
    let remaining: Vec<String> = next["issues"]["nodes"].as_array().unwrap().iter().map(|i| s_(&i["title"])).collect();
    assert_eq!(remaining, vec!["Keyboard shortcut cheatsheet"]);
    assert_eq!(s.issue(a["id"].as_str().unwrap())["estimate"], 4);
}
