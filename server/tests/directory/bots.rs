//! Workflow bots (wave 15, process-bots-sync): products that watch issue changes through
//! Tangent's webhooks and correct, park, assign, gate or close issues through the GraphQL API.
//! Each scenario plays the product the way its directory listing describes it and runs its
//! webhook handler until deliveries stop (`settle!`), so a bot that answered its own writes
//! would fail the test instead of looping.

use crate::bots_kit::*;
use crate::kit::*;
use crate::settle;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn s_(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

/// Turn estimates on for TNG (Fibonacci), as an admin does in team settings.
fn estimates_on(s: &Server) {
    s.native(&[m("teams", &s.team, "update", json!({"estimates_enabled": true, "estimate_scale": "fibonacci"}))]);
}

// ---- DIR-125 LineGuard ------------------------------------------------------------------------

/// DIR-125 LineGuard: an admin installs it (OAuth, one workspace webhook, no API keys). Rules
/// have a trigger, conditions and actions: "entering Done needs an estimate and an assignee"
/// and "leaving Triage needs a priority". When a change breaks a rule, LineGuard moves the issue
/// back to the state it came from and comments with the missing fields, mentioning who made the
/// change. It corrects rather than prevents, keeps an audit log, and its own corrections (which
/// fire webhooks too) are not evaluated again.
#[tokio::test]
async fn dir_125_lineguard_reverts_and_explains() {
    let s = Server::start().await;
    estimates_on(&s);
    let (sam, _, sam_key) = teammate(&s, "Sam Rivera", "sam.rivera@example.com");
    let mut bot = Bot::install(&s, "LineGuard", "read,write").await;
    let people = person(&s, &sam_key);
    let (done, started, triage) = (s.state("completed"), s.state("started"), s.state("triage"));

    // Rule set for TNG, evaluated in order.
    struct Rule {
        name: &'static str,
        entering: Option<&'static str>,
        leaving: Option<&'static str>,
        needs: &'static [&'static str],
    }
    let rules = [
        Rule { name: "Done needs estimate and assignee", entering: Some("completed"), leaving: None, needs: &["estimate", "assignee"] },
        Rule { name: "Triage needs a priority", entering: None, leaving: Some("triage"), needs: &["priority"] },
    ];
    let mut audit: Vec<String> = vec![];

    let issue = people.create_issue(json!({"teamId": s.team, "title": "Export to CSV drops the header row", "stateId": started})).await;
    let id = s_(&issue["id"]);
    bot.inbox.next().await; // the create is not a state change

    // Sam moves it to Done with no estimate and nobody assigned.
    set_state(&people, &id, &done).await;
    let rounds = settle!(bot, 3, |e| {
        if bot.mine(&e) || e["type"] != "Issue" || e["action"] != "update" {
            continue;
        }
        let Some(from) = e["updatedFrom"]["stateId"].as_str().map(str::to_string) else { continue };
        let d = &e["data"];
        let from_type: String = s.store.with_conn(|c| c.query_row("SELECT type FROM workflow_states WHERE id = ?1", [&from], |r| r.get(0))).unwrap();
        for rule in &rules {
            let fires = rule.entering.is_some_and(|t| d["state"]["type"] == t) || rule.leaving.is_some_and(|t| from_type == t && d["state"]["type"] != t);
            if !fires {
                continue;
            }
            let missing: Vec<&str> = rule
                .needs
                .iter()
                .copied()
                .filter(|f| match *f {
                    "estimate" => d["estimate"].is_null(),
                    "assignee" => d["assigneeId"].is_null(),
                    "priority" => d["priority"].as_i64().unwrap_or(0) == 0,
                    _ => false,
                })
                .collect();
            audit.push(format!("{} on {}: {}", rule.name, d["identifier"].as_str().unwrap(), if missing.is_empty() { "ok".to_string() } else { format!("missing {}", missing.join(", ")) }));
            if missing.is_empty() {
                continue;
            }
            let who = e["actor"]["name"].as_str().unwrap_or("someone").to_string();
            let issue_id = s_(&d["id"]);
            bot.update(&issue_id, json!({"stateId": from})).await;
            bot.comment(&issue_id, &format!("@{who} this issue was moved back: {} ({}).", missing.join(" and "), rule.name)).await;
            break;
        }
    });
    assert!(rounds <= 2, "one round to correct, one for the echoes: {rounds}");
    assert_eq!(bot.writes, 2, "one revert and one comment");
    assert!(bot.echoes >= 2, "the revert and the comment came back and were skipped: {}", bot.echoes);
    let now = bot.issue(&id).await;
    assert_eq!(now["state"]["id"], json!(started), "back where it came from");
    let comments = s.comments(&id);
    assert_eq!(comments.len(), 1);
    assert!(comments[0].contains("@Sam Rivera") && comments[0].contains("estimate and assignee"), "{comments:?}");
    assert_eq!(now["comments"]["nodes"][0]["user"]["id"], json!(bot.me), "the comment is LineGuard's own");

    // Filled in, the move sticks and LineGuard writes nothing.
    let writes = bot.writes;
    people.ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }", json!({"id": id, "i": {"estimate": 3, "assigneeId": sam}})).await;
    set_state(&people, &id, &done).await;
    settle!(bot, 2, |e| {
        if bot.mine(&e) {
            continue;
        }
        if e["data"]["state"]["type"] == "completed" && e["updatedFrom"]["stateId"].is_string() {
            assert!(!e["data"]["estimate"].is_null() && !e["data"]["assigneeId"].is_null());
            audit.push("Done needs estimate and assignee: ok".into());
        }
    });
    assert_eq!(bot.writes, writes);
    assert_eq!(s.issue(&id)["state_id"], json!(done));

    // Leaving Triage without a priority goes back to Triage.
    let t = people.create_issue(json!({"teamId": s.team, "title": "Crash on launch", "stateId": triage})).await;
    let tid = s_(&t["id"]);
    set_state(&people, &tid, &s.state("backlog")).await;
    settle!(bot, 3, |e| {
        if bot.mine(&e) || e["type"] != "Issue" {
            continue;
        }
        if e["updatedFrom"]["stateId"] == json!(triage) && e["data"]["priority"].as_i64().unwrap_or(0) == 0 {
            audit.push(format!("Triage needs a priority on {}: missing priority", e["data"]["identifier"].as_str().unwrap()));
            bot.update(&tid, json!({"stateId": triage})).await;
            bot.comment(&tid, &format!("@{} set a priority before this leaves Triage.", e["actor"]["name"].as_str().unwrap())).await;
        }
    });
    assert_eq!(s.issue(&tid)["state_id"], json!(triage));
    assert_eq!(audit.iter().filter(|a| a.contains("missing")).count(), 2, "{audit:?}");
}

// ---- DIR-145 Required --------------------------------------------------------------------------

/// DIR-145 Required: an admin connects the workspace and picks, per workflow state, the fields
/// an issue needs to be there. A move into a state with a field missing is reverted to the
/// previous state with a comment naming what is missing. The issue may already have been in a
/// state whose requirements it does not meet (requirements added later): the revert must not
/// start a ping-pong, which only works because Required skips its own changes.
#[tokio::test]
async fn dir_145_required_blocks_state_changes() {
    let s = Server::start().await;
    let (_, _, sam_key) = teammate(&s, "Sam Rivera", "sam.rivera@example.com");
    let mut bot = Bot::install(&s, "Required", "read,write").await;
    let people = person(&s, &sam_key);
    let (started, done) = (s.state("started"), s.state("completed"));
    let mut required: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    required.insert(started.clone(), vec!["assignee"]);
    required.insert(done.clone(), vec!["assignee", "labels", "description"]);
    let missing = |d: &Value, fields: &[&str]| -> Vec<String> {
        fields
            .iter()
            .filter(|f| match **f {
                "assignee" => d["assigneeId"].is_null(),
                "labels" => d["labelIds"].as_array().is_none_or(|l| l.is_empty()),
                "description" => d["description"].as_str().is_none_or(|t| t.trim().is_empty()),
                _ => false,
            })
            .map(|f| f.to_string())
            .collect()
    };

    // Filed straight into In Progress with nobody assigned (before the rule existed), then
    // moved to Done with no labels and no description.
    let issue = people.create_issue(json!({"teamId": s.team, "title": "Billing page shows old plan", "stateId": started})).await;
    let id = s_(&issue["id"]);
    bot.inbox.next().await;
    set_state(&people, &id, &done).await;
    let rounds = settle!(bot, 3, |e| {
        if bot.mine(&e) || e["type"] != "Issue" {
            continue;
        }
        let (Some(from), Some(to)) = (e["updatedFrom"]["stateId"].as_str(), e["data"]["stateId"].as_str()) else { continue };
        let Some(fields) = required.get(to) else { continue };
        let gap = missing(&e["data"], fields);
        if gap.is_empty() {
            continue;
        }
        let issue_id = s_(&e["data"]["id"]);
        bot.update(&issue_id, json!({"stateId": from})).await;
        bot.comment(&issue_id, &format!("Moved back to its previous status: {} must be filled in for {}.", gap.join(", "), e["data"]["state"]["name"].as_str().unwrap())).await;
    });
    assert!(rounds <= 2, "{rounds}");
    assert_eq!(bot.writes, 2, "reverted once although In Progress is not satisfied either");
    assert_eq!(s.issue(&id)["state_id"], json!(started));
    let c = s.comments(&id);
    assert_eq!(c.len(), 1);
    assert!(c[0].contains("assignee, labels, description") && c[0].contains("Done"), "{c:?}");

    // Everything filled in: the move stays.
    let writes = bot.writes;
    people
        .ok(
            "mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }",
            json!({"id": id, "i": {"assigneeId": s.admin, "labelIds": [label_id(&s, "Bug")], "description": "Plan cache is not cleared after an upgrade."}}),
        )
        .await;
    set_state(&people, &id, &done).await;
    settle!(bot, 2, |e| {
        if !bot.mine(&e) && e["data"]["stateId"] == json!(done) {
            assert!(missing(&e["data"], &required[&done]).is_empty());
        }
    });
    assert_eq!(bot.writes, writes);
    assert_eq!(s.issue(&id)["state_id"], json!(done));
}

// ---- DIR-164 SnoozeThis ------------------------------------------------------------------------

/// DIR-164 SnoozeThis: installed once by an admin, it works for every member. Someone writes
/// "@SnoozeThis …" in a comment naming the blocker; SnoozeThis unassigns the issue, moves it to
/// a "Snoozed" status, starts watching the blocker and comments a summary. When the blocker is
/// resolved it comments again, reassigns the issue and restores its status. The blocker here
/// is another issue, and in a second case a GitHub issue that gets closed.
#[tokio::test]
async fn dir_164_snoozethis_parks_and_resurfaces() {
    let s = Server::start().await;
    let (sam, _, sam_key) = teammate(&s, "Sam Rivera", "sam.rivera@example.com");
    // The admin adds a "Snoozed" status (backlog type) in team settings.
    s.native(&[m("workflow_states", "st-snoozed", "create", json!({"team_id": s.team, "name": "Snoozed", "type": "backlog", "color": "#8a8f98", "position": 0.5}))]);
    let mut bot = Bot::install(&s, "SnoozeThis", "read,write").await;
    let people = person(&s, &sam_key);
    let started = s.state("started");
    let blocker = s.api_key().create_issue(json!({"teamId": s.team, "title": "Upgrade the payments SDK"})).await;
    let work = people.create_issue(json!({"teamId": s.team, "title": "Offer Apple Pay at checkout", "stateId": started, "assigneeId": sam})).await;
    let work_id = s_(&work["id"]);
    let gh_work = people.create_issue(json!({"teamId": s.team, "title": "Drop the iOS 16 workaround", "stateId": started, "assigneeId": sam})).await;
    bot.inbox.next().await;

    // What SnoozeThis remembers per snoozed issue: blocker, assignee and status to restore.
    struct Snooze {
        issue: String,
        blocker: String,
        assignee: Option<String>,
        state: String,
    }
    let mut snoozed: Vec<Snooze> = vec![];
    let mut gh_watch: Vec<(String, String)> = vec![]; // (GitHub issue URL, Tangent issue id)

    people.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": work_id, "body": format!("@SnoozeThis until {} is done", blocker["identifier"].as_str().unwrap())}})).await;
    people.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": gh_work["id"], "body": "@SnoozeThis https://github.com/acme/ios-sdk/issues/42"}})).await;

    let rounds = settle!(bot, 3, |e| {
        if bot.mine(&e) {
            continue;
        }
        match (e["type"].as_str(), e["action"].as_str()) {
            (Some("Comment"), Some("create")) => {
                let body = s_(&e["data"]["body"]);
                let Some(rest) = body.split("@SnoozeThis").nth(1).map(str::trim) else { continue };
                let issue_id = s_(&e["data"]["issueId"]);
                let cur = bot.issue(&issue_id).await;
                let reason;
                if let Some(url) = rest.split_whitespace().find(|w| w.starts_with("https://github.com/")) {
                    gh_watch.push((url.to_string(), issue_id.clone()));
                    reason = format!("until {url} is closed");
                    snoozed.push(Snooze { issue: issue_id.clone(), blocker: url.to_string(), assignee: cur["assignee"]["id"].as_str().map(str::to_string), state: s_(&cur["state"]["id"]) });
                } else {
                    let ident = rest.split_whitespace().find(|w| looks_like(w)).unwrap().to_string();
                    let b = bot.issue(&ident).await;
                    reason = format!("until {ident} is done");
                    snoozed.push(Snooze { issue: issue_id.clone(), blocker: s_(&b["id"]), assignee: cur["assignee"]["id"].as_str().map(str::to_string), state: s_(&cur["state"]["id"]) });
                }
                bot.update(&issue_id, json!({"assigneeId": null, "stateId": "st-snoozed"})).await;
                bot.comment(&issue_id, &format!("Snoozed {reason}. I will bring it back then.")).await;
            }
            (Some("Issue"), Some("update")) if e["data"]["state"]["type"] == "completed" => {
                let done_id = s_(&e["data"]["id"]);
                let due: Vec<usize> = snoozed.iter().enumerate().filter(|(_, z)| z.blocker == done_id).map(|(i, _)| i).collect();
                for i in due.into_iter().rev() {
                    let z = snoozed.remove(i);
                    bot.comment(&z.issue, &format!("{} is done, so this is back.", e["data"]["identifier"].as_str().unwrap())).await;
                    bot.update(&z.issue, json!({"assigneeId": z.assignee, "stateId": z.state})).await;
                }
            }
            _ => {}
        }
    });
    assert!(rounds <= 2, "{rounds}");
    let parked = bot.issue(&work_id).await;
    assert_eq!(parked["state"]["name"], "Snoozed");
    assert!(parked["assignee"].is_null());
    assert!(s.comments(&work_id).iter().any(|c| c.starts_with("Snoozed until TNG-1 is done")));
    assert_eq!(s.issue(gh_work["id"].as_str().unwrap())["state_id"], json!("st-snoozed"));
    assert_eq!(snoozed.len(), 2);

    // The blocker is finished: the issue comes back as it was.
    set_state(&s.api_key(), blocker["id"].as_str().unwrap(), &s.state("completed")).await;
    let writes = bot.writes;
    settle!(bot, 3, |e| {
        if bot.mine(&e) {
            continue;
        }
        if e["type"] == "Issue" && e["data"]["state"]["type"] == "completed" && e["updatedFrom"]["stateId"].is_string() {
            let done_id = s_(&e["data"]["id"]);
            let due: Vec<usize> = snoozed.iter().enumerate().filter(|(_, z)| z.blocker == done_id).map(|(i, _)| i).collect();
            for i in due.into_iter().rev() {
                let z = snoozed.remove(i);
                bot.comment(&z.issue, &format!("{} is done, so this is back.", e["data"]["identifier"].as_str().unwrap())).await;
                bot.update(&z.issue, json!({"assigneeId": z.assignee, "stateId": z.state})).await;
            }
        }
    });
    assert_eq!(bot.writes, writes + 2);
    let back = s.issue(&work_id);
    assert_eq!((back["state_id"].as_str(), back["assignee_id"].as_str()), (Some(started.as_str()), Some(sam.as_str())));
    assert!(s.comments(&work_id).last().unwrap().contains("TNG-1 is done"));

    // GitHub closes the other blocker (its webhook, played here): same resurfacing.
    let gh_event = json!({"action": "closed", "issue": {"html_url": "https://github.com/acme/ios-sdk/issues/42", "state": "closed"}});
    let url = s_(&gh_event["issue"]["html_url"]);
    let (_, target) = gh_watch.iter().find(|(u, _)| *u == url).cloned().unwrap();
    let z = snoozed.iter().position(|z| z.issue == target).map(|i| snoozed.remove(i)).unwrap();
    bot.comment(&z.issue, &format!("{url} was closed, so this is back.")).await;
    bot.update(&z.issue, json!({"assigneeId": z.assignee, "stateId": z.state})).await;
    settle!(bot, 2, |e| {
        assert!(bot.mine(&e), "only SnoozeThis's own echoes arrive: {e}");
    });
    assert_eq!(s.issue(&target)["assignee_id"], json!(sam));
    assert!(snoozed.is_empty());
}

fn looks_like(w: &str) -> bool {
    let w = w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
    w.split_once('-').is_some_and(|(k, n)| !k.is_empty() && k.chars().all(|c| c.is_ascii_uppercase()) && n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty())
}

// ---- DIR-253 SuperDuty and DIR-344 Pagerly ------------------------------------------------------

const TR_FIELDS: &str = "id action manualSelection { userIds } currentUser { id name } team { key }";

async fn triage_issue(api: &ApiKeyClient, s: &Server, title: &str) -> Value {
    api.create_issue(json!({"teamId": s.team, "title": title, "stateId": s.state("triage")})).await
}

/// `triageResponsibilityUpdate` naming only people who can't take triage (here: someone on duty
/// who has since been suspended) is refused before anything is written: the duty list stays.
#[tokio::test]
async fn triage_update_with_only_ineligible_people_changes_nothing() {
    let s = Server::start().await;
    let (lee, _, _) = teammate(&s, "Lee Park", "lee@example.com");
    let (kim, _, _) = teammate(&s, "Kim Novak", "kim@example.com");
    let mut bot = Bot::install(&s, "SuperDuty", "read,write").await;
    let created = bot
        .ok(&format!("mutation($i: TriageResponsibilityCreateInput!) {{ triageResponsibilityCreate(input: $i) {{ success triageResponsibility {{ {TR_FIELDS} }} }} }}"), json!({"i": {"teamId": s.team, "action": "assign", "manualSelection": {"userIds": [lee, kim]}}}))
        .await;
    let tr_id = s_(&created["triageResponsibilityCreate"]["triageResponsibility"]["id"]);
    s.store.with_conn(|c| c.execute("UPDATE users SET active = 0 WHERE id = ?1", [&kim])).unwrap();
    let r = bot.api.gql("mutation($id: String!, $i: TriageResponsibilityUpdateInput!) { triageResponsibilityUpdate(id: $id, input: $i) { success } }", json!({"id": tr_id, "i": {"manualSelection": {"userIds": [kim]}}})).await;
    assert!(r["errors"][0]["message"].as_str().unwrap_or_default().contains("none of the selected users"), "{r}");
    let saved: String = s.store.with_conn(|c| c.query_row("SELECT triage_owner_ids FROM teams WHERE id = ?1", [&s.team], |r| r.get(0))).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&saved).unwrap(), json!([lee, kim]), "the refused update wrote nothing");
    let d = bot.ok("query($id: String!) { team(id: $id) { triageResponsibility { id } } }", json!({"id": s.team})).await;
    assert_eq!(d["team"]["triageResponsibility"]["id"], json!(tr_id), "the responsibility still exists");
}

/// DIR-253 SuperDuty: a rotation tool. The team's schedule (a weekly rotation with absences)
/// decides who is on duty, and SuperDuty writes that person into the team's triage
/// responsibility (`triageResponsibilityCreate` / `Update`, action `assign`). New triage issues
/// are then assigned to them by Tangent. At each shift change, or when someone is absent,
/// SuperDuty updates the responsibility. Its app webhook only feeds its Slack notification of
/// new triage issues; it writes nothing back for them.
#[tokio::test]
async fn dir_253_superduty_assigns_the_on_duty_member() {
    let s = Server::start().await;
    let (lee, _, _) = teammate(&s, "Lee Park", "lee@example.com");
    let (kim, _, _) = teammate(&s, "Kim Novak", "kim@example.com");
    let (outsider, _) = (s.store.create_user("Out Sider", Some("out@example.com"), "#999").unwrap(), ());
    let mut bot = Bot::install(&s, "SuperDuty", "read,write").await;
    let tng = s.team.clone();

    // Before SuperDuty: no responsibility.
    let d = bot.ok("query($id: String!) { team(id: $id) { triageResponsibility { id } } }", json!({"id": tng})).await;
    assert!(d["team"]["triageResponsibility"].is_null());

    // Week 1: Lee is on duty.
    let rotation = [lee.clone(), kim.clone()];
    let created = bot
        .ok(&format!("mutation($i: TriageResponsibilityCreateInput!) {{ triageResponsibilityCreate(input: $i) {{ success triageResponsibility {{ {TR_FIELDS} }} }} }}"), json!({"i": {"teamId": tng, "action": "assign", "manualSelection": {"userIds": [rotation[0]]}}}))
        .await;
    let tr = created["triageResponsibilityCreate"]["triageResponsibility"].clone();
    assert_eq!(tr["action"], "assign");
    assert_eq!(tr["manualSelection"]["userIds"], json!([lee]));
    assert_eq!(tr["currentUser"]["name"], "Lee Park");
    let tr_id = s_(&tr["id"]);
    // A second rule for the same team is refused; someone outside the team cannot be chosen.
    let again = bot.api.gql("mutation($i: TriageResponsibilityCreateInput!) { triageResponsibilityCreate(input: $i) { success } }", json!({"i": {"teamId": tng, "action": "assign", "manualSelection": {"userIds": [kim]}}})).await;
    assert!(again["errors"][0]["message"].as_str().unwrap().contains("already"), "{again}");
    let outside = bot.api.gql("mutation($id: String!, $i: TriageResponsibilityUpdateInput!) { triageResponsibilityUpdate(id: $id, input: $i) { success } }", json!({"id": tr_id, "i": {"manualSelection": {"userIds": [outsider]}}})).await;
    assert!(outside["errors"].is_array(), "{outside}");

    let reporter = s.api_key();
    let first = triage_issue(&reporter, &s, "Login loops on Safari").await;
    let mut slack: Vec<String> = vec![];
    let writes = bot.writes;
    let rounds = settle!(bot, 2, |e| {
        if bot.mine(&e) {
            continue;
        }
        if e["type"] == "Issue" && e["action"] == "create" && e["data"]["state"]["type"] == "triage" {
            slack.push(format!("New in triage: {} {}", e["data"]["identifier"].as_str().unwrap(), e["data"]["title"].as_str().unwrap()));
        }
    });
    assert!(rounds <= 2);
    assert_eq!(bot.writes, writes, "SuperDuty writes nothing for issue events");
    assert_eq!(slack, vec!["New in triage: TNG-1 Login loops on Safari"]);
    assert_eq!(s.issue(first["id"].as_str().unwrap())["assignee_id"], json!(lee), "Tangent assigns the on-duty member");

    // Shift change to week 2: Kim.
    bot.ok("mutation($id: String!, $i: TriageResponsibilityUpdateInput!) { triageResponsibilityUpdate(id: $id, input: $i) { success } }", json!({"id": tr_id, "i": {"manualSelection": {"userIds": [rotation[1]]}}})).await;
    let second = triage_issue(&reporter, &s, "Push notifications arrive twice").await;
    assert_eq!(s.issue(second["id"].as_str().unwrap())["assignee_id"], json!(kim));

    // Kim is absent: SuperDuty assigns the next person in the rotation instead.
    let absent = [kim.clone()];
    let on_duty = rotation.iter().find(|p| !absent.contains(p)).unwrap().clone();
    bot.ok("mutation($id: String!, $i: TriageResponsibilityUpdateInput!) { triageResponsibilityUpdate(id: $id, input: $i) { success } }", json!({"id": tr_id, "i": {"manualSelection": {"userIds": [on_duty]}}})).await;
    let third = triage_issue(&reporter, &s, "Search ignores accents").await;
    assert_eq!(s.issue(third["id"].as_str().unwrap())["assignee_id"], json!(lee));
    let listed = bot.ok(&format!("{{ triageResponsibilities {{ nodes {{ {TR_FIELDS} }} }} }}"), json!({})).await;
    assert_eq!(listed["triageResponsibilities"]["nodes"][0]["currentUser"]["name"], "Lee Park");
    assert_eq!(listed["triageResponsibilities"]["nodes"][0]["team"]["key"], "TNG");
    settle!(bot, 2, |e| {
        if !bot.mine(&e) && e["action"] == "create" {
            slack.push(s_(&e["data"]["identifier"]));
        }
    });
    assert_eq!(slack.len(), 3, "{slack:?}");
}

/// DIR-344 Pagerly: rotations are created and run from Slack (`/pagerly` commands; an import
/// from an on-call tool would feed the same list). A team is connected inside Slack
/// (OAuth by an admin) and the rotation is synced into the team's triage responsibility. At
/// each handoff the round robin moves to the next person and Pagerly updates the
/// responsibility; `/pagerly who` reads who is on triage now. Tangent assigns new triage
/// issues to that person.
#[tokio::test]
async fn dir_344_pagerly_round_robin_from_slack() {
    let s = Server::start().await;
    let (lee, _, _) = teammate(&s, "Lee Park", "lee@example.com");
    let (kim, _, _) = teammate(&s, "Kim Novak", "kim@example.com");
    let ada = Bot::connect(&s, &s.token, "Pagerly", "read,write", &["Issue"]).await;
    let mut bot = ada;

    // Slack: create a rotation and connect it to TNG.
    let mut rotation: Vec<String> = vec![];
    let mut position = 0usize;
    let mut tr_id: Option<String> = None;
    let users = bot.ok("{ users { nodes { id email } } }", json!({})).await;
    let by_email = |e: &str| users["users"]["nodes"].as_array().unwrap().iter().find(|u| u["email"] == e).map(|u| s_(&u["id"])).unwrap();
    for cmd in ["/pagerly rotation create triage @lee@example.com @kim@example.com @ada@example.com", "/pagerly linear connect TNG", "/pagerly handoff", "/pagerly handoff", "/pagerly handoff"] {
        let words: Vec<&str> = cmd.split_whitespace().collect();
        match (words[1], words.get(2).copied().unwrap_or("")) {
            ("rotation", "create") => rotation = words[4..].iter().map(|w| by_email(w.trim_start_matches('@'))).collect(),
            ("linear", "connect") => {
                let team = bot.ok("query($id: String!) { team(id: $id) { id triageResponsibility { id } } }", json!({"id": words[3]})).await;
                assert!(team["team"]["triageResponsibility"].is_null());
                let d = bot
                    .ok(
                        "mutation($i: TriageResponsibilityCreateInput!) { triageResponsibilityCreate(input: $i) { triageResponsibility { id currentUser { id } } } }",
                        json!({"i": {"teamId": team["team"]["id"], "action": "assign", "manualSelection": {"userIds": [rotation[position]]}}}),
                    )
                    .await;
                tr_id = d["triageResponsibilityCreate"]["triageResponsibility"]["id"].as_str().map(str::to_string);
                assert_eq!(d["triageResponsibilityCreate"]["triageResponsibility"]["currentUser"]["id"], json!(lee));
                // A triage issue during Lee's shift.
                let i = triage_issue(&s.api_key(), &s, "Shift 1 bug").await;
                assert_eq!(s.issue(i["id"].as_str().unwrap())["assignee_id"], json!(lee));
            }
            ("handoff", _) => {
                position = (position + 1) % rotation.len();
                bot.ok("mutation($id: String!, $i: TriageResponsibilityUpdateInput!) { triageResponsibilityUpdate(id: $id, input: $i) { success } }", json!({"id": tr_id, "i": {"manualSelection": {"userIds": [rotation[position]]}}})).await;
                let who = bot.ok("query($id: String!) { triageResponsibility(id: $id) { currentUser { id name } manualSelection { userIds } } }", json!({"id": tr_id})).await;
                assert_eq!(who["triageResponsibility"]["currentUser"]["id"], json!(rotation[position]), "/pagerly who");
                let i = triage_issue(&s.api_key(), &s, &format!("Shift {} bug", position + 1)).await;
                assert_eq!(s.issue(i["id"].as_str().unwrap())["assignee_id"], json!(rotation[position]));
            }
            _ => unreachable!(),
        }
    }
    assert_eq!(position, 0, "three handoffs went round the three people and back to Lee");
    assert_eq!(rotation, vec![lee.clone(), kim.clone(), s.admin.clone()]);
    // Pagerly's REST hook heard every new triage issue and the assignments; it answers none.
    let writes = bot.writes;
    let rounds = settle!(bot, 2, |e| {
        let _ = bot.mine(&e);
    });
    assert!(rounds <= 1);
    assert_eq!(bot.writes, writes);
    // Disconnecting removes the responsibility; triage issues stay unassigned after that.
    bot.ok("mutation($id: String!) { triageResponsibilityDelete(id: $id) { success } }", json!({"id": tr_id})).await;
    let after = triage_issue(&s.api_key(), &s, "After disconnect").await;
    assert!(s.issue(after["id"].as_str().unwrap())["assignee_id"].is_null());
    let gone = bot.ok("query($id: String!) { team(id: $id) { triageResponsibility { id } } }", json!({"id": s.team})).await;
    assert!(gone["team"]["triageResponsibility"].is_null());
}

// ---- DIR-347 SpecBot ---------------------------------------------------------------------------

/// Score a spec 0–100 over SpecBot's dimensions; returns the score and what is missing.
fn spec_score(title: &str, body: &str) -> (u32, Vec<&'static str>) {
    let lower = body.to_lowercase();
    let checks: [(&str, bool); 8] = [
        ("problem statement", lower.contains("problem")),
        ("acceptance criteria", lower.contains("acceptance criteria")),
        ("scope", lower.contains("scope")),
        ("user impact", lower.contains("user") || lower.contains("customer")),
        ("reproduction or example", lower.contains("steps") || lower.contains("example")),
        ("out of scope", lower.contains("out of scope")),
        ("specific title", title.split_whitespace().count() >= 4),
        ("enough detail", body.split_whitespace().count() >= 25),
    ];
    let missing: Vec<&str> = checks.iter().filter(|(_, ok)| !ok).map(|(n, _)| *n).collect();
    (((8 - missing.len()) * 100 / 8) as u32, missing)
}

/// DIR-347 SpecBot: a workspace admin authorizes it (OAuth); it creates a webhook on the first
/// team and reviews every new issue, whether a person or an AI agent wrote it. Each new issue
/// gets a structured review comment (score out of 100, missing context, next action, a
/// cycle-readiness verdict). In "flag below threshold" mode an issue under the threshold also
/// gets a "Needs spec" label. It reviews new issues only, so its own label change, which fires
/// an update, is not reviewed again.
#[tokio::test]
async fn dir_347_specbot_gates_specs() {
    let s = Server::start().await;
    let mut bot = Bot::authorize(&s, &s.token, "SpecBot", "read,write,admin").await;
    // "Creates a webhook on your first team": through the API, for TNG's issues.
    let teams = bot.ok("{ teams(first: 1) { nodes { id key } } }", json!({})).await;
    let first = s_(&teams["teams"]["nodes"][0]["id"]);
    let hook = bot
        .ok("mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { success webhook { id secret } } }", json!({"i": {"url": bot.inbox.url, "teamId": first, "resourceTypes": ["Issue"], "label": "SpecBot"}}))
        .await;
    bot.inbox.secret = s_(&hook["webhookCreate"]["webhook"]["secret"]);
    let needs_spec = bot.ok("mutation($i: IssueLabelCreateInput!) { issueLabelCreate(input: $i) { issueLabel { id } } }", json!({"i": {"teamId": first, "name": "Needs spec", "color": "#f2994a"}})).await;
    let needs_spec = s_(&needs_spec["issueLabelCreate"]["issueLabel"]["id"]);
    let threshold = 70;

    let good = s
        .api_key()
        .create_issue(json!({"teamId": first, "title": "Let admins export audit logs as CSV", "description": "Problem: admins cannot hand audit logs to their auditors; customers ask weekly.\nScope: the audit log page only, last 90 days.\nOut of scope: scheduled exports.\nExample: an admin filters by user and clicks Export.\nAcceptance criteria: the CSV has one row per event with actor, action, target and time; filters apply."}))
        .await;
    // An AI agent files a thin one through MCP.
    let mut agent = s.mcp();
    agent.initialize().await;
    agent.tool("create_issue", json!({"team": "TNG", "title": "Fix export", "description": "Export is broken."})).await;

    let mut reviewed: Vec<(String, u32)> = vec![];
    let rounds = settle!(bot, 3, |e| {
        if e["type"] != "Issue" || e["action"] != "create" {
            continue;
        }
        let d = &e["data"];
        let (score, missing) = spec_score(d["title"].as_str().unwrap_or(""), d["description"].as_str().unwrap_or(""));
        let ready = score >= threshold;
        let id = s_(&d["id"]);
        let body = format!(
            "**Spec review: {score}/100**\n\nMissing: {}\n\nNext action: {}\n\nCycle-ready: {}",
            if missing.is_empty() { "nothing".to_string() } else { missing.join(", ") },
            if ready { "pull it into a cycle" } else { "add the missing context before planning" },
            if ready { "yes" } else { "no" }
        );
        bot.comment(&id, &body).await;
        if !ready {
            let labels: Vec<Value> = d["labelIds"].as_array().cloned().unwrap_or_default().into_iter().chain([json!(needs_spec)]).collect();
            bot.update(&id, json!({"labelIds": labels})).await;
        }
        reviewed.push((s_(&d["identifier"]), score));
    });
    assert!(rounds <= 2, "the label change (an update) is not reviewed: {rounds}");
    assert_eq!(reviewed.len(), 2);
    assert_eq!(bot.writes, 2 + 3, "webhook and label setup, then two comments and one label change");
    let g = bot.issue(good["id"].as_str().unwrap()).await;
    assert!(g["labels"]["nodes"].as_array().unwrap().is_empty());
    assert!(g["comments"]["nodes"][0]["body"].as_str().unwrap().contains("Cycle-ready: yes"));
    let thin = bot.issue("TNG-2").await;
    assert_eq!(thin["labels"]["nodes"][0]["name"], "Needs spec");
    let review = thin["comments"]["nodes"][0]["body"].as_str().unwrap();
    assert!(review.contains("Cycle-ready: no") && review.contains("acceptance criteria"), "{review}");
    let _ = hook;
}

// ---- DIR-162 SaaSCity --------------------------------------------------------------------------

/// DIR-162 SaaSCity: connecting approves its app for the workspace. A listing gets a project in
/// the chosen team scheduled for launch week, with Review, Payment and Launch milestones. Each
/// failed homepage check becomes a prioritized issue due the day before launch week. Checks run
/// daily: a passing check closes its issue with a comment. An issue someone marks Done while
/// the check still fails is reopened once. Canceled issues are never reopened or recreated.
#[tokio::test]
async fn dir_162_saascity_launch_checklist() {
    let s = Server::start().await;
    let mut bot = Bot::install(&s, "SaaSCity", "read,write").await;
    let launch_week = "2027-01-11";
    let due = "2027-01-10";
    let project = bot
        .ok(
            "mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { project { id name } } }",
            json!({"i": {"name": "Launch: Acme Notes on SaaSCity", "teamIds": [s.team], "startDate": "2026-12-09", "targetDate": launch_week, "description": "Listing launch on SaaSCity."}}),
        )
        .await;
    let project = s_(&project["projectCreate"]["project"]["id"]);
    for (name, date) in [("Review", "2026-12-20"), ("Payment", "2026-12-28"), ("Launch", launch_week)] {
        bot.ok("mutation($i: ProjectMilestoneCreateInput!) { projectMilestoneCreate(input: $i) { success } }", json!({"i": {"projectId": project, "name": name, "targetDate": date}})).await;
    }
    // The checks and the homepage's state (true = passes).
    let mut site: BTreeMap<&str, bool> = BTreeMap::from([("Accessibility", false), ("Metadata", false), ("Social preview", true), ("Indexing", false), ("Response time", true)]);
    let priority = |c: &str| if c == "Indexing" { 1 } else { 3 };
    let mut issue_of: BTreeMap<&str, String> = BTreeMap::new();
    let mut reopened: Vec<String> = vec![];

    // Day 1.
    for (check, ok) in site.clone() {
        if !ok {
            let i = bot.create(json!({"teamId": s.team, "projectId": project, "title": format!("Homepage check failed: {check}"), "description": format!("The {check} check failed. How to fix it: …"), "priority": priority(check), "dueDate": due})).await;
            issue_of.insert(check, s_(&i["id"]));
        }
    }
    assert_eq!(issue_of.len(), 3);
    settle!(bot, 2, |e| {
        assert!(bot.mine(&e), "only SaaSCity's own creates: {e}");
    });

    // Someone fixes Metadata; someone marks Accessibility Done although it still fails;
    // someone cancels Indexing.
    site.insert("Metadata", true);
    let person_api = s.api_key();
    set_state(&person_api, &issue_of["Accessibility"], &s.state("completed")).await;
    set_state(&person_api, &issue_of["Indexing"], &s.state("canceled")).await;
    let rounds = settle!(bot, 3, |e| {
        if bot.mine(&e) || e["type"] != "Issue" || e["data"]["state"]["type"] != "completed" || !e["updatedFrom"]["stateId"].is_string() {
            continue;
        }
        // Marked Done: check the live page now.
        let id = s_(&e["data"]["id"]);
        let check = issue_of.iter().find(|(_, v)| **v == id).map(|(k, _)| *k).unwrap();
        if !site[check] && !reopened.contains(&id) {
            reopened.push(id.clone());
            bot.update(&id, json!({"stateId": s.state("unstarted")})).await;
            bot.comment(&id, &format!("The {check} check still fails on the live page, so this is open again.")).await;
        }
    });
    assert!(rounds <= 2, "{rounds}");
    assert_eq!(s.issue(&issue_of["Accessibility"])["state_id"], json!(s.state("unstarted")));

    // Daily run: close what passes, never touch canceled ones, recreate nothing.
    let daily = async |bot: &mut Bot, site: &BTreeMap<&str, bool>, issue_of: &BTreeMap<&str, String>| {
        for (check, ok) in site {
            let Some(id) = issue_of.get(check) else { continue };
            let cur = bot.issue(id).await;
            let st = cur["state"]["type"].as_str().unwrap().to_string();
            if st == "canceled" {
                continue;
            }
            if *ok && st != "completed" {
                bot.update(id, json!({"stateId": s.state("completed")})).await;
                bot.comment(id, &format!("The {check} check passes now. Closing.")).await;
            }
        }
    };
    daily(&mut bot, &site, &issue_of).await;
    settle!(bot, 2, |e| {
        let _ = bot.mine(&e);
    });
    assert_eq!(s.issue(&issue_of["Metadata"])["state_id"], json!(s.state("completed")));
    assert!(s.comments(&issue_of["Metadata"]).last().unwrap().contains("passes now"));
    assert_eq!(s.issue(&issue_of["Indexing"])["state_id"], json!(s.state("canceled")));

    // Marked Done again while still failing: reopened only once, so it stays Done.
    set_state(&person_api, &issue_of["Accessibility"], &s.state("completed")).await;
    let writes = bot.writes;
    settle!(bot, 2, |e| {
        if bot.mine(&e) || e["data"]["state"]["type"] != "completed" {
            continue;
        }
        let id = s_(&e["data"]["id"]);
        assert!(reopened.contains(&id), "already reopened once");
    });
    daily(&mut bot, &site, &issue_of).await;
    assert_eq!(bot.writes, writes, "nothing to do: Done stays Done, canceled stays canceled");
    let ms = bot.ok("query($id: String!) { project(id: $id) { projectMilestones { nodes { name } } issues { nodes { id } } } }", json!({"id": project})).await;
    assert_eq!(ms["project"]["projectMilestones"]["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(ms["project"]["issues"]["nodes"].as_array().unwrap().len(), 3, "no issue was recreated");
}

// ---- DIR-232 Approveit -------------------------------------------------------------------------

/// DIR-232 Approveit: connects through Tangent's hosted MCP server with OAuth (no API keys).
/// When a request is approved, its action creates an issue with the request's fields
/// mapped (title, description, team, labels) and a link back to the request. Inbound, a
/// scheduled poll of a query turns matching issues into approval requests, never twice; the
/// decision is written back to the issue as a comment and the label swapped.
#[tokio::test]
async fn dir_232_approveit_approvals_and_signoff() {
    let s = Server::start().await;
    s.native(&[
        m("labels", "lbl-needs", "create", json!({"team_id": s.team, "name": "Needs approval"})),
        m("labels", "lbl-approved", "create", json!({"team_id": s.team, "name": "Approved"})),
    ]);
    let oauth = s.oauth_app("Approveit").await.authorize_pkce("read,write").await;
    let mut mcp = s.mcp();
    mcp.token = oauth.auth.trim_start_matches("Bearer ").to_string();
    mcp.initialize().await;

    // Outbound: a Slack request is approved, so the action runs once.
    let request = json!({"id": "REQ-1042", "title": "New laptop for Lee", "requester": "lee@example.com", "amount": "2,400 EUR", "url": "https://app.approveit.example/requests/REQ-1042"});
    let mut actions_run: Vec<String> = vec![];
    for decision in ["approved", "approved"] {
        if decision == "approved" && !actions_run.contains(&s_(&request["id"])) {
            let made = mcp
                .tool(
                    "create_issue",
                    json!({"team": "TNG", "title": request["title"], "description": format!("Approved request {} ({}) from {}.\n\nSource: {}", request["id"].as_str().unwrap(), request["amount"].as_str().unwrap(), request["requester"].as_str().unwrap(), request["url"].as_str().unwrap()), "labels": ["Approved"]}),
                )
                .await;
            assert!(made.to_string().contains("New laptop for Lee"), "{made}");
            actions_run.push(s_(&request["id"]));
        }
    }
    let found = mcp.tool("search_issues", json!({"text": "REQ-1042"})).await;
    assert_eq!(found.to_string().matches("New laptop for Lee").count(), 1, "one issue per decision: {found}");

    // Inbound: a query for "Needs approval" issues, polled.
    let api = s.api_key();
    let a = api.create_issue(json!({"teamId": s.team, "title": "Buy a staging database", "labelIds": ["lbl-needs"]})).await;
    let b = api.create_issue(json!({"teamId": s.team, "title": "Contract with the font foundry", "labelIds": ["lbl-needs"]})).await;
    let mut requests: BTreeMap<String, String> = BTreeMap::new(); // issue identifier → request status
    let mut polls = 0;
    loop {
        polls += 1;
        assert!(polls <= 3, "the poll reaches a fixed point");
        // The source query: TNG issues labelled "Needs approval".
        let page = mcp.tool("search_issues", json!({"team": "TNG", "limit": 100})).await;
        let matching: Vec<String> = page["issues"]
            .as_array()
            .unwrap_or_else(|| panic!("{page}"))
            .iter()
            .filter(|i| i["labels"].as_array().into_iter().flatten().any(|l| l == "Needs approval" || l["name"] == "Needs approval"))
            .map(|i| s_(&i["identifier"]))
            .collect();
        let new: Vec<String> = matching.into_iter().filter(|i| !requests.contains_key(i)).collect();
        if new.is_empty() {
            break;
        }
        for ident in new {
            requests.insert(ident, "pending".into());
        }
        // The approver decides in Slack; Approveit writes the sign-off back.
        for (ident, status) in requests.iter_mut() {
            if status == "pending" {
                *status = "approved".into();
                mcp.tool("add_comment", json!({"issue": ident, "body": "Approved in Approveit by Ada Admin."})).await;
                mcp.tool("update_issue", json!({"issue": ident, "labels": ["Approved"]})).await;
            }
        }
    }
    assert_eq!(polls, 2, "the second poll finds nothing new");
    assert_eq!(requests.len(), 2);
    for i in [&a, &b] {
        let row = s.issue(i["identifier"].as_str().unwrap());
        assert_eq!(row["label_ids"], json!(["lbl-approved"]));
        assert_eq!(s.comments(row["id"].as_str().unwrap()), vec!["Approved in Approveit by Ada Admin."]);
    }
}
