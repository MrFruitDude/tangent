//! Meeting, call, research and retro tools (wave 21, `meetings-calls`). Each test plays one
//! directory listing the way its listing and public docs describe it using the
//! API. The shared client path is `meetings_kit::NoteApp::file_items` (structured `issueCreate`
//! plus an evidence attachment); Fireflies, Read AI and Circleback also post their own webhooks
//! to an inbound address (`server/src/meeting_hooks.rs`), and Otter hands notes to the built-in
//! agent (`POST /api/agent/notes`). No vendor is contacted: payloads are fixtures in
//! `fixtures/meetings/` and vendor APIs are local mocks.

use crate::kit::*;
use crate::meetings_kit::*;
use axum::Router;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

async fn server() -> Server {
    let s = Server::start().await;
    crate::mcp_kit::make_owner(&s);
    tangent_server::auth::set_role(&s.store, &s.sam, "member").unwrap();
    s
}

fn titles(v: &[(Value, bool)]) -> Vec<String> {
    v.iter().map(|(i, _)| i["title"].as_str().unwrap_or_default().to_string()).collect()
}

fn created(v: &[(Value, bool)]) -> usize {
    v.iter().filter(|(_, c)| *c).count()
}

fn signed(secret: &str, body: &[u8]) -> String {
    hmac(secret, body).0
}

// ---- Otter.ai ----------------------------------------------------------------------------------

/// A stub OpenAI-compatible model for the built-in agent: the first call answers with
/// `create_issue` tool lines for every action item it finds in the notes, the next with a summary.
async fn agent_model(s: &Server) -> Arc<Mutex<Vec<String>>> {
    let seen = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let app = Router::new().fallback(move |body: String| {
        let s2 = s2.clone();
        async move {
            let first = {
                let mut seen = s2.lock().unwrap();
                seen.push(body.clone());
                seen.len() == 1
            };
            let text = if !first {
                "Filed TNG follow-ups for both action items.".to_string()
            } else {
                [
                    r#"<tool name="create_issue">{"team": "TNG", "title": "Send Acme the revised rollout plan", "description": "Follow-up from the Acme rollout sync (Otter notes)."}</tool>"#,
                    r#"<tool name="create_issue">{"team": "TNG", "title": "Fix the SSO redirect loop on Safari", "description": "Follow-up from the Acme rollout sync (Otter notes)."}</tool>"#,
                ]
                .join("\n")
            };
            axum::Json(json!({"choices": [{"message": {"role": "assistant", "content": text}}], "usage": {"prompt_tokens": 500, "completion_tokens": 80}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let res = s
        .http
        .post(format!("{}/api/ai/providers", s.base))
        .bearer_auth(&s.token)
        .header("content-type", "application/json")
        .body(json!({"kind": "openai_compatible", "api_key": "sk-test", "base_url": format!("http://{addr}/v1")}).to_string())
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.text().await.unwrap());
    let res = s.http.post(format!("{}/api/ai/models", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(json!({"id": "glm-4.6", "enabled": true}).to_string()).send().await.unwrap();
    assert!(res.status().is_success());
    seen
}

/// DIR-051 Otter.ai: meeting notes go to the built-in agent, which files the follow-up work as
/// the person who connected Otter, in a chat of theirs. A read-only grant cannot.
#[tokio::test]
async fn dir_051_otter_notes_to_the_agent() {
    let s = server().await;
    let seen = agent_model(&s).await;
    let otter = NoteApp::oauth(&s, "Otter.ai", "read,write").await;
    let notes = fixture_json("meetings/otter.json");
    let res = s.http.post(format!("{}/api/agent/notes", s.base)).header("authorization", &otter.api.auth).header("content-type", "application/json").body(notes.to_string()).send().await.unwrap();
    assert_eq!(res.status(), 201);
    let chat = body_json(res).await;
    let chat_id = chat["id"].as_str().unwrap().to_string();
    // The agent works in the background; wait for its chat to settle.
    let mut status = String::new();
    for _ in 0..200 {
        let res = s.http.get(format!("{}/api/agent/chats/{chat_id}", s.base)).bearer_auth(&s.token).send().await.unwrap();
        let c = body_json(res).await;
        status = c["status"].as_str().or(c["chat"]["status"].as_str()).unwrap_or_default().to_string();
        if status == "idle" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(status, "idle");
    let detail = body_json(s.http.get(format!("{}/api/agent/chats/{chat_id}", s.base)).bearer_auth(&s.token).send().await.unwrap()).await;
    let filed = s.api_key().issues(json!({"description": {"contains": "Otter notes"}})).await;
    let mut t: Vec<String> = filed.iter().map(|i| i["title"].as_str().unwrap().to_string()).collect();
    t.sort();
    assert_eq!(t, ["Fix the SSO redirect loop on Safari", "Send Acme the revised rollout plan"], "{detail}");
    // Filed as the person (the agent acts for them), in their chat.
    let creators: Vec<String> = s.store.with_conn(|c| {
        let mut st = c.prepare("SELECT creator_id FROM issues WHERE description LIKE '%Otter notes%'").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    });
    assert!(creators.iter().all(|c| *c == s.admin));
    let prompt = seen.lock().unwrap()[0].clone();
    assert!(prompt.contains("sent by Otter.ai") && prompt.contains("Acme rollout sync") && prompt.contains("Priya to send the revised rollout plan"), "{prompt}");
    let owner: String = s.store.with_conn(|c| c.query_row("SELECT user_id FROM agent_chats WHERE id = ?1", [&chat_id], |r| r.get(0))).unwrap();
    assert_eq!(owner, s.admin);
    // A read-only grant may not hand notes to the agent.
    let ro = NoteApp::oauth(&s, "Otter.ai (read only)", "read").await;
    let res = s.http.post(format!("{}/api/agent/notes", s.base)).header("authorization", &ro.api.auth).header("content-type", "application/json").body(notes.to_string()).send().await.unwrap();
    assert_eq!(res.status(), 403);
    let res = s.http.post(format!("{}/api/agent/notes", s.base)).header("content-type", "application/json").body(notes.to_string()).send().await.unwrap();
    assert_eq!(res.status(), 401);
}

/// Wave 21 fix (DIR-051): the agent works within the credential that handed it the notes. A key
/// limited to TNG can't have the agent file in OPS (or read OPS's issues), even though the person
/// behind the key may; its TNG follow-up is filed.
#[tokio::test]
async fn dir_051_team_limited_credentials_keep_the_agent_in_their_teams() {
    let s = server().await;
    let (ops, _) = tangent_server::seed::create_team(&s.store, &s.admin, "OPS", "Operations", "#111").unwrap();
    let seen = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let app = Router::new().fallback(move |body: String| {
        let s2 = s2.clone();
        async move {
            let first = {
                let mut seen = s2.lock().unwrap();
                seen.push(body.clone());
                seen.len() == 1
            };
            let text = if first {
                [
                    r#"<tool name="create_issue">{"team": "OPS", "title": "Rotate the on-call pager", "description": "From the ops sync (limited notes)."}</tool>"#,
                    r#"<tool name="create_issue">{"team": "TNG", "title": "Write the incident summary", "description": "From the ops sync (limited notes)."}</tool>"#,
                ]
                .join("\n")
            } else {
                "Filed what I could.".to_string()
            };
            axum::Json(json!({"choices": [{"message": {"role": "assistant", "content": text}}], "usage": {"prompt_tokens": 50, "completion_tokens": 8}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (path, body) in [("/api/ai/providers", json!({"kind": "openai_compatible", "api_key": "sk-test", "base_url": format!("http://{addr}/v1")})), ("/api/ai/models", json!({"id": "glm-4.6", "enabled": true}))] {
        let res = s.http.post(format!("{}{path}", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
        assert!(res.status().is_success());
    }
    let res = s.http.post(format!("{}/api/api-keys", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(json!({"label": "notes, TNG only", "scopes": ["read", "write"], "teamIds": ["TNG"]}).to_string()).send().await.unwrap();
    let key = body_json(res).await["key"].as_str().unwrap().to_string();
    let notes = json!({"title": "Ops sync", "notes": "Rotate the pager (OPS). Write the incident summary (TNG)."});
    let res = s.http.post(format!("{}/api/agent/notes", s.base)).header("authorization", &key).header("content-type", "application/json").body(notes.to_string()).send().await.unwrap();
    assert_eq!(res.status(), 201);
    let chat_id = body_json(res).await["id"].as_str().unwrap().to_string();
    let mut status = String::new();
    for _ in 0..200 {
        let c = body_json(s.http.get(format!("{}/api/agent/chats/{chat_id}", s.base)).bearer_auth(&s.token).send().await.unwrap()).await;
        status = c["status"].as_str().or(c["chat"]["status"].as_str()).unwrap_or_default().to_string();
        if status == "idle" && seen.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(status, "idle");
    let filed: Vec<(String, String)> = s.store.with_conn(|c| {
        let mut st = c.prepare("SELECT title, team_id FROM issues WHERE description LIKE '%limited notes%' ORDER BY title").unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
    });
    assert_eq!(filed, [("Write the incident summary".to_string(), s.team.clone())], "nothing outside the key's teams (OPS is {ops})");
    let answer = seen.lock().unwrap()[1].clone();
    assert!(answer.contains("OPS") && (answer.contains("limited") || answer.contains("no team")), "the refusal goes back to the model: {answer}");
}

// ---- action items from meetings ----------------------------------------------------------------

/// DIR-056 Spellar AI: action items captured in a meeting are pushed in, owners assigned by
/// email, each once.
#[tokio::test]
async fn dir_056_spellar_pushes_action_items() {
    let s = server().await;
    let app = NoteApp::oauth(&s, "Spellar AI", "read,write").await;
    let mut n = note("Design review", "https://app.spellar.ai/meetings/m-81", vec![item("Update the empty-state copy"), item("Book a usability session")]);
    n.items[0].owner = Some("sam@example.com".into());
    let out = app.file_items("TNG", &n, json!({})).await;
    assert_eq!(created(&out), 2);
    assert_eq!(out[0].0["assignee"]["email"], "sam@example.com");
    assert!(out[1].0["assignee"].is_null());
    assert_eq!(evidence(&out[0].0)[0].0, "https://app.spellar.ai/meetings/m-81#item-1");
    // Pushing the same meeting again files nothing.
    let again = app.file_items("TNG", &n, json!({})).await;
    assert_eq!(created(&again), 0);
    assert_eq!(s.issue_count(), 2);
}

/// DIR-059 Fellow: the agenda shows the attendees' open issues; a note's action item becomes an
/// issue linked to the meeting note, and its status shows on the note once it changes.
#[tokio::test]
async fn dir_059_fellow_agenda_and_notes() {
    let s = server().await;
    s.native(&[m("issues", "open1", "create", json!({"team_id": s.team, "title": "Pricing page polish", "assignee_id": s.sam}))]);
    let app = NoteApp::oauth(&s, "Fellow", "read,write").await;
    // The agenda: open issues assigned to attendees.
    let d = app.ok("query($f: IssueFilter) { issues(filter: $f) { nodes { identifier title assignee { email } } } }", json!({"f": {"assignee": {"email": {"in": ["sam@example.com", "ada@example.com"]}}, "state": {"type": {"nin": ["completed", "canceled"]}}}})).await;
    let agenda: Vec<&str> = d["issues"]["nodes"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap()).collect();
    assert_eq!(agenda, ["Pricing page polish"]);
    let mut n = note("Weekly 1:1 Sam / Ada", "https://acme.fellow.app/meetings/note-12", vec![item("Write the onboarding checklist")]);
    n.items[0].owner = Some("sam@example.com".into());
    let out = app.file_items("TNG", &n, json!({})).await;
    let issue = out[0].0["id"].as_str().unwrap().to_string();
    // The note tracks the issue: done in Tangent shows done on the note.
    s.native(&[m("issues", &issue, "update", json!({"state_id": s.state("completed")}))]);
    let tracked = app.issues_for_url("https://acme.fellow.app/meetings/note-12#item-1").await;
    assert_eq!(tracked[0]["state"]["type"], "completed");
}

/// DIR-066 Kraftful: calls, surveys, reviews and tickets become issues; feedback about the same
/// thing joins one issue as more evidence, labelled Feedback.
#[tokio::test]
async fn dir_066_kraftful_feedback_into_issues() {
    let s = server().await;
    let app = NoteApp::oauth(&s, "Kraftful", "read,write").await;
    let feedback = fixture_json("meetings/kraftful.json");
    let label = app.ok("{ issueLabels { nodes { id name } } }", json!({})).await["issueLabels"]["nodes"].as_array().unwrap().iter().find(|l| l["name"] == "Feedback").unwrap()["id"].as_str().unwrap().to_string();
    let team = app.team("TNG").await;
    for f in feedback["items"].as_array().unwrap() {
        let theme = f["theme"].as_str().unwrap();
        let issue = match app.search(theme).await.into_iter().find(|i| i["title"] == theme) {
            Some(i) => i["id"].as_str().unwrap().to_string(),
            None => app.create(json!({"teamId": team, "title": theme, "description": f["insight"], "labelIds": [label]})).await["id"].as_str().unwrap().to_string(),
        };
        app.evidence(&issue, f["url"].as_str().unwrap(), &format!("Kraftful: {}", f["source"].as_str().unwrap()), f["quote"].as_str().unwrap(), json!({"source": f["source"]})).await;
    }
    let issues = s.api_key().issues(json!({"labels": {"name": {"eq": "Feedback"}}})).await;
    assert_eq!(issues.len(), 2, "four pieces of feedback, two themes");
    let bulk = app.search("Bulk edit").await;
    let i = app.issue(bulk[0]["id"].as_str().unwrap()).await;
    let mut sources: Vec<String> = evidence(&i).into_iter().map(|e| e.1).collect();
    sources.sort();
    assert_eq!(sources, ["Kraftful: app review", "Kraftful: call", "Kraftful: support ticket"]);
}

/// DIR-087 Reforge Insights: themes mined from feedback become issues with their volume; a
/// later run updates the volume on the same evidence row instead of filing again.
#[tokio::test]
async fn dir_087_reforge_insights_themes() {
    let s = server().await;
    let app = NoteApp::confidential(&s, "Reforge Insights", "read,write").await;
    let team = app.team("TNG").await;
    let run = |mentions: i64| json!({"theme": "Exports time out on large workspaces", "mentions": mentions, "url": "https://insights.reforge.com/t/exports-timeout"});
    for mentions in [14, 22] {
        let t = run(mentions);
        let url = t["url"].as_str().unwrap();
        let issue = match app.issues_for_url(url).await.into_iter().next() {
            Some(i) => i["id"].as_str().unwrap().to_string(),
            None => app.create(json!({"teamId": team, "title": t["theme"], "description": "Theme found across support tickets, calls and NPS comments.", "priority": 2})).await["id"].as_str().unwrap().to_string(),
        };
        app.evidence(&issue, url, "Reforge Insights theme", &format!("{mentions} mentions"), json!({"mentions": mentions})).await;
    }
    let found = app.issues_for_url("https://insights.reforge.com/t/exports-timeout").await;
    assert_eq!(found.len(), 1);
    let i = app.issue(found[0]["id"].as_str().unwrap()).await;
    assert_eq!(evidence(&i), [("https://insights.reforge.com/t/exports-timeout".to_string(), "Reforge Insights theme".to_string(), "22 mentions".to_string())]);
    assert_eq!(i["priority"], 2);
    assert_eq!(s.issue_count(), 1);
}

/// DIR-096 NEXT: an issue filed from customer interviews carries each highlight as evidence: the
/// clip at its timestamp with the quote.
#[tokio::test]
async fn dir_096_next_interview_highlights() {
    let s = server().await;
    let app = NoteApp::oauth(&s, "NEXT", "read,write").await;
    let mut n = note("Interviews: onboarding", "https://app.next.ai/stories/onboarding", vec![]);
    let mut it = item("New admins cannot find the invite button");
    it.at = Some(312);
    it.quote = Some(("Maya (Initech)".into(), "I looked for invite for five minutes, then gave up.".into()));
    n.items.push(it);
    let out = app.file_items("TNG", &n, json!({})).await;
    let issue = out[0].0["id"].as_str().unwrap().to_string();
    // A second highlight from another interview joins the issue.
    app.evidence(&issue, "https://app.next.ai/stories/onboarding?t=1290", "NEXT highlight", "Leo (Globex) · 21:30 · \u{201C}Where do I add my team?\u{201D}", json!({"clip": "21:30"})).await;
    let i = app.issue(&issue).await;
    let ev = evidence(&i);
    assert_eq!(ev.len(), 2);
    let clip = ev.iter().find(|e| e.0 == "https://app.next.ai/stories/onboarding?t=312").expect("the first highlight");
    assert_eq!(clip.2, "Interviews: onboarding · 5:12");
    assert!(ev.iter().any(|e| e.2.starts_with("Leo (Globex) · 21:30")));
    assert!(i["description"].as_str().unwrap().contains("> I looked for invite for five minutes, then gave up.\n>\n> — Maya (Initech) at 5:12"));
}

/// DIR-130 Supernormal: right after the meeting, its action items become issues in the team the
/// person picked, linked to the Supernormal note.
#[tokio::test]
async fn dir_130_supernormal_meeting_to_issues() {
    let s = server().await;
    let app = NoteApp::oauth(&s, "Supernormal", "read,write").await;
    let n = note("Sprint planning", "https://app.supernormal.com/notes/abc", vec![item("Spike: offline mode storage"), item("Draft the Q3 roadmap post"), item("Clean up flaky sync tests")]);
    let out = app.file_items("TNG", &n, json!({})).await;
    assert_eq!(titles(&out), ["Spike: offline mode storage", "Draft the Q3 roadmap post", "Clean up flaky sync tests"]);
    assert!(out.iter().all(|(i, _)| i["team"]["key"] == "TNG" && i["description"].as_str().unwrap().contains("From [Sprint planning](https://app.supernormal.com/notes/abc)")));
    assert!(out.iter().all(|(i, _)| evidence(i)[0].1 == "Supernormal: Sprint planning"));
}

/// DIR-133 Tactiq: a detailed issue from the transcript: the context, the speaker's words with
/// the timestamp, and the transcript linked at that moment.
#[tokio::test]
async fn dir_133_tactiq_detailed_issue_from_transcript() {
    let s = server().await;
    let app = NoteApp::keyed(&s, "Tactiq");
    let mut n = note("Customer call: Globex", "https://app.tactiq.io/t/9f2", vec![]);
    let mut it = item("Webhook retries stop after one failure");
    it.detail = "Globex's ingest endpoint was down for two minutes and the webhook never retried. They expect at least three retries with backoff.".into();
    it.at = Some(1505);
    it.quote = Some(("Lee Park".into(), "We lost a whole afternoon of events because nothing retried.".into()));
    n.items.push(it);
    let out = app.file_items("TNG", &n, json!({"priority": 2})).await;
    let d = out[0].0["description"].as_str().unwrap();
    assert!(d.starts_with("Globex's ingest endpoint was down"), "{d}");
    assert!(d.contains("— Lee Park at 25:05"));
    assert_eq!(evidence(&out[0].0)[0].0, "https://app.tactiq.io/t/9f2?t=1505");
    assert_eq!(out[0].0["priority"], 2);
}

/// DIR-140 Align: blockers from a standup become urgent issues for their owner; work agreed in a
/// planning call goes into the team's active cycle.
#[tokio::test]
async fn dir_140_align_standups_and_planning() {
    let s = server().await;
    s.native(&[m("teams", &s.team, "update", json!({"cycles_enabled": true, "cycle_duration_weeks": 1, "upcoming_cycle_count": 1}))]);
    let app = NoteApp::oauth(&s, "Align", "read,write").await;
    let mut standup = note("Daily standup", "https://app.align.ai/standups/0115", vec![item("Blocked: staging certificate expired")]);
    standup.items[0].owner = Some("sam@example.com".into());
    let blockers = app.file_items("TNG", &standup, json!({"priority": 1})).await;
    assert_eq!(blockers[0].0["priority"], 1);
    assert_eq!(blockers[0].0["assignee"]["email"], "sam@example.com");
    let d = app.ok("{ teams { nodes { key activeCycle { id number } } } }", json!({})).await;
    let cycle = d["teams"]["nodes"].as_array().unwrap().iter().find(|t| t["key"] == "TNG").unwrap()["activeCycle"].clone();
    let planning = note("Cycle planning", "https://app.align.ai/planning/c7", vec![item("Ship the activity filters"), item("Migrate attachments to the new store")]);
    let planned = app.file_items("TNG", &planning, json!({"cycleId": cycle["id"]})).await;
    assert!(planned.iter().all(|(i, _)| i["cycle"]["number"] == cycle["number"]));
}

/// DIR-160 Circleback: action items become issues automatically, through its app
/// (OAuth) or its own webhook into an inbound address (signed, done items skipped, retries once).
#[tokio::test]
async fn dir_160_circleback_action_items() {
    let s = server().await;
    let payload = fixture_json("meetings/circleback.json");
    // The app path.
    let app = NoteApp::oauth(&s, "Circleback", "read,write").await;
    let items: Vec<Item> = payload["actionItems"].as_array().unwrap().iter().filter(|a| a["status"] == "PENDING").map(|a| Item { text: a["title"].as_str().unwrap().into(), detail: a["description"].as_str().unwrap().into(), owner: a["assignee"]["email"].as_str().map(str::to_string), ..Default::default() }).collect();
    let n = Note { title: payload["name"].as_str().unwrap().into(), link: format!("https://circleback.ai/meetings/{}", payload["id"]), date: "2030-01-15".into(), summary: String::new(), items };
    let out = app.file_items("TNG", &n, json!({})).await;
    assert_eq!(created(&out), 2);
    // The webhook path: a second team address with a signing secret.
    let inbound = s.inbound(json!({"label": "Circleback", "signing_secret": "cb-secret"})).await;
    let body = payload.to_string().into_bytes();
    let bad = inbound.adapter("circleback", "application/json", body.clone(), &[("x-signature", "00".repeat(32))]).await;
    assert_eq!(bad.status, 401);
    let r = inbound.adapter("circleback", "application/json", body.clone(), &[("x-signature", signed("cb-secret", &body))]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["filed"].as_array().unwrap().len(), 2, "{}", r.body);
    assert_eq!(r.body["skipped"], 1, "the DONE item");
    let first = s.issue(r.body["filed"][0]["id"].as_str().unwrap());
    assert_eq!(first["title"], "Send Initech the SSO setup guide");
    assert_eq!(first["assignee_id"].as_str(), Some(s.sam.as_str()), "the owner is a member");
    assert_eq!(first["creator_id"], "system-inbound");
    let d = first["description"].as_str().unwrap();
    assert!(d.contains("Include the SCIM section.") && d.contains("Action item from the meeting [Initech onboarding](https://circleback.ai/meetings/4821) on 2030-01-15, sent by Circleback."), "{d}");
    let att = s.attachments(first["id"].as_str().unwrap());
    assert_eq!(att[0]["url"], "https://circleback.ai/meetings/4821");
    assert_eq!(att[0]["title"], "Circleback transcript: Initech onboarding");
    // Circleback retries: nothing twice.
    let again = inbound.adapter("circleback", "application/json", body.clone(), &[("x-signature", signed("cb-secret", &body))]).await;
    assert_eq!((again.status, again.body["duplicates"].clone()), (200, json!(2)));
}

/// DIR-168 Granola: a note's action items become issues with a link back to the note; filing
/// from the same note again changes nothing.
#[tokio::test]
async fn dir_168_granola_action_items() {
    let s = server().await;
    let app = NoteApp::oauth(&s, "Granola", "read,write").await;
    let mut n = note("Roadmap sync", "https://notes.granola.ai/d/7a1c", vec![item("Write the Q1 planning doc"), item("Ask design for the timeline mockups")]);
    n.items[1].owner = Some("sam@example.com".into());
    let out = app.file_items("TNG", &n, json!({})).await;
    assert_eq!(created(&out), 2);
    assert_eq!(evidence(&out[1].0), [("https://notes.granola.ai/d/7a1c#item-2".to_string(), "Granola: Roadmap sync".to_string(), "Roadmap sync".to_string())]);
    assert_eq!(out[1].0["assignee"]["email"], "sam@example.com");
    assert_eq!(created(&app.file_items("TNG", &n, json!({})).await), 0);
}

/// DIR-228 Tana: tasks in a meeting node become issues, and the node's checkboxes follow the
/// issues' states.
#[tokio::test]
async fn dir_228_tana_meeting_nodes() {
    let s = server().await;
    let app = NoteApp::keyed(&s, "Tana");
    let n = note("Architecture review", "https://app.tana.inc/?nodeid=Xy81", vec![item("Benchmark SQLite WAL on iOS"), item("Write ADR for sync cursors")]);
    let out = app.file_items("TNG", &n, json!({})).await;
    let ids: Vec<String> = out.iter().map(|(i, _)| i["id"].as_str().unwrap().to_string()).collect();
    s.native(&[m("issues", &ids[0], "update", json!({"state_id": s.state("completed")}))]);
    let d = app.ok("query($f: IssueFilter) { issues(filter: $f) { nodes { id state { type } } } }", json!({"f": {"id": {"in": ids}}})).await;
    let checked: Vec<bool> = ids.iter().map(|id| d["issues"]["nodes"].as_array().unwrap().iter().find(|i| i["id"] == json!(id)).unwrap()["state"]["type"] == "completed").collect();
    assert_eq!(checked, [true, false]);
}

/// DIR-240 Read AI: issues from meetings, through an authorized app or Read AI's own webhook
/// (signed; `meeting_start` files nothing; a resend is a duplicate).
#[tokio::test]
async fn dir_240_read_ai_meetings() {
    let s = server().await;
    let payload = fixture_json("meetings/readai.json");
    let app = NoteApp::oauth(&s, "Read AI", "read,write").await;
    let items: Vec<Item> = payload["action_items"].as_array().unwrap().iter().map(|a| item(a["text"].as_str().unwrap())).collect();
    let n = Note { title: payload["title"].as_str().unwrap().into(), link: payload["report_url"].as_str().unwrap().into(), date: "2030-01-15".into(), summary: String::new(), items };
    assert_eq!(created(&app.file_items("TNG", &n, json!({})).await), 2);
    let inbound = s.inbound(json!({"label": "Read AI", "signing_secret": "read-secret"})).await;
    let start = json!({"session_id": payload["session_id"], "trigger": "meeting_start", "title": payload["title"]}).to_string().into_bytes();
    let r = inbound.adapter("readai", "application/json", start.clone(), &[("x-read-signature", signed("read-secret", &start))]).await;
    assert_eq!((r.status, r.body["skipped"].is_string()), (200, true));
    let body = payload.to_string().into_bytes();
    assert_eq!(inbound.adapter("readai", "application/json", body.clone(), &[]).await.status, 401, "unsigned");
    let r = inbound.adapter("readai", "application/json", body.clone(), &[("x-read-signature", signed("read-secret", &body))]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let first = s.issue(r.body["filed"][0]["id"].as_str().unwrap());
    assert_eq!(first["title"], "Share the pricing experiment results");
    let d = first["description"].as_str().unwrap();
    assert!(d.contains("[Pricing review](https://app.read.ai/analytics/meetings/01JREAD)") && d.contains("**Meeting summary**") && d.contains("Attendees: Ada Admin, Sam Lee"), "{d}");
    let again = inbound.adapter("readai", "application/json", body.clone(), &[("x-read-signature", signed("read-secret", &body))]).await;
    assert_eq!(again.body["duplicates"], 2);
}

/// DIR-249 Fireflies.ai: action items become issues, through an authorized app or Fireflies'
/// webhook: the delivery names the meeting, Tangent reads its action items from Fireflies' API
/// (a local mock here) with the workspace's API key, and assigns each owner who is a member.
#[tokio::test]
async fn dir_249_fireflies_action_items() {
    let s = server().await;
    let transcript = fixture_json("meetings/fireflies_transcript.json");
    // The app path, reading Fireflies' own items.
    let app = NoteApp::oauth(&s, "Fireflies.ai", "read,write").await;
    let parsed = tangent_server::meeting_hooks::fireflies(&transcript["data"]["transcript"], "ff-01");
    let items: Vec<Item> = parsed.items.iter().map(|i| Item { text: i.text.clone(), owner: i.owner_email.clone(), at: i.at, ..Default::default() }).collect();
    let n = Note { title: parsed.title.clone(), link: parsed.link.clone().unwrap(), date: "2030-01-15".into(), summary: String::new(), items };
    let out = app.file_items("TNG", &n, json!({})).await;
    assert_eq!(created(&out), 3);
    assert_eq!(out[0].0["assignee"]["email"], "sam@example.com");
    // The webhook path: a mock Fireflies GraphQL API and the workspace's key.
    let seen = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let t2 = transcript.clone();
    let mock = Router::new().route(
        "/graphql",
        axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
            let s2 = s2.clone();
            let t2 = t2.clone();
            async move {
                s2.lock().unwrap().push((headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string(), body));
                axum::Json(t2)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let body = json!({"event": "meeting.summarized", "timestamp": 1894000000000i64, "meeting_id": "ff-01"}).to_string().into_bytes();
    // An address without a signing secret takes no Fireflies delivery: it would let anyone with
    // the address have the workspace's key read any transcript.
    let unsigned = s.inbound(json!({"label": "Fireflies (no secret)", "team": "TNG"})).await;
    let r = unsigned.adapter("fireflies", "application/json", body.clone(), &[]).await;
    assert_eq!(r.status, 401, "{}", r.body);
    assert!(r.body.to_string().contains("signing secret"), "{}", r.body);
    let inbound = s.inbound(json!({"label": "Fireflies", "signing_secret": "ff-secret", "team": "TNG"})).await;
    let sig = format!("sha256={}", signed("ff-secret", &body));
    // No API key yet: Tangent says what is missing.
    let r = inbound.adapter("fireflies", "application/json", body.clone(), &[("x-hub-signature", sig.clone())]).await;
    assert_eq!(r.status, 424, "{}", r.body);
    let res = s.http.post(format!("{}/api/integrations/connections", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(json!({"provider": "fireflies", "account": "Fireflies", "credentials": {"api_key": "ff-key", "base_url": format!("http://{addr}")}}).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 201);
    assert_eq!(unsigned.adapter("fireflies", "application/json", body.clone(), &[]).await.status, 401, "still refused once a key is saved");
    assert_eq!(inbound.adapter("fireflies", "application/json", body.clone(), &[("x-hub-signature", "sha256=00".into())]).await.status, 401);
    let bot = json!({"event": "meeting.bot_joined", "meeting_id": "ff-01"}).to_string().into_bytes();
    let r = inbound.adapter("fireflies", "application/json", bot.clone(), &[("x-hub-signature", format!("sha256={}", signed("ff-secret", &bot)))]).await;
    assert!(r.body["skipped"].is_string());
    let r = inbound.adapter("fireflies", "application/json", body.clone(), &[("x-hub-signature", sig.clone())]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["filed"].as_array().unwrap().len(), 3);
    let calls = seen.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "only the summarized delivery reads the transcript");
    assert_eq!(calls[0].0, "Bearer ff-key");
    assert!(calls[0].1.contains("ff-01") && calls[0].1.contains("action_items"));
    let first = s.issue(r.body["filed"][0]["id"].as_str().unwrap());
    assert_eq!(first["title"], "Ship the CSV encoding fix to Acme");
    assert_eq!(first["assignee_id"].as_str(), Some(s.sam.as_str()));
    assert!(first["description"].as_str().unwrap().contains("**Owner:** Sam Lee") && first["description"].as_str().unwrap().contains(", at 3:10, sent by Fireflies."));
    // Fireflies resends after reprocessing: nothing twice.
    let r = inbound.adapter("fireflies", "application/json", body.clone(), &[("x-hub-signature", sig)]).await;
    assert_eq!(r.body["duplicates"], 3);
}

/// DIR-250 Verdo: decisions the team settled become issues labelled Decision (the label made
/// once, through the API); open proposals file nothing.
#[tokio::test]
async fn dir_250_verdo_settled_decisions() {
    let s = server().await;
    let app = NoteApp::oauth(&s, "Verdo", "read,write").await;
    let team = app.team("TNG").await;
    let d = app.ok("mutation($i: IssueLabelCreateInput!) { issueLabelCreate(input: $i) { success issueLabel { id } } }", json!({"i": {"name": "Decision", "teamId": team}})).await;
    let label = d["issueLabelCreate"]["issueLabel"]["id"].as_str().unwrap().to_string();
    let decisions = [("Adopt CRDTs for document sync", "settled"), ("Drop Windows 10 support", "open"), ("Rename Projects to Workstreams", "settled")];
    let settled: Vec<Item> = decisions.iter().filter(|d| d.1 == "settled").map(|d| item(d.0)).collect();
    let n = note("Decision log", "https://app.verdo.ai/decisions", settled);
    let out = app.file_items("TNG", &n, json!({"labelIds": [label]})).await;
    assert_eq!(titles(&out), ["Adopt CRDTs for document sync", "Rename Projects to Workstreams"]);
    assert!(out.iter().all(|(i, _)| labels(i) == ["Decision"]));
}

/// DIR-264 Spreo: the whiteboard shows the cycles and their issues; a sticky note becomes an issue
/// in the next cycle, a card dragged between cycles moves its issue, and retro actions become issues.
#[tokio::test]
async fn dir_264_spreo_planning_and_retros() {
    let s = server().await;
    s.native(&[m("teams", &s.team, "update", json!({"cycles_enabled": true, "cycle_duration_weeks": 2, "upcoming_cycle_count": 2}))]);
    s.native(&[m("issues", "w1", "create", json!({"team_id": s.team, "title": "Keyboard shortcuts sheet"}))]);
    let app = NoteApp::oauth(&s, "Spreo", "read,write").await;
    let d = app.ok("{ cycles(filter: { team: { key: { eq: \"TNG\" } } }) { nodes { id number startsAt issues { nodes { title } } } } }", json!({})).await;
    let mut cycles = d["cycles"]["nodes"].as_array().unwrap().clone();
    cycles.sort_by_key(|c| c["number"].as_i64());
    assert!(cycles.len() >= 2, "{d}");
    let next = cycles[1]["id"].as_str().unwrap().to_string();
    let sticky = note("Planning board", "https://app.spreo.io/boards/b1", vec![item("Offline banner")]);
    let out = app.file_items("TNG", &sticky, json!({"cycleId": next})).await;
    assert_eq!(out[0].0["cycle"]["number"], cycles[1]["number"]);
    // Dragging the existing card into the next cycle.
    let moved = app.update("w1", json!({"cycleId": next})).await;
    assert_eq!(moved["cycle"]["number"], cycles[1]["number"]);
    let retro = note("Retro: cycle 1", "https://app.spreo.io/boards/retro-1", vec![item("Add a release checklist")]);
    let actions = app.file_items("TNG", &retro, json!({})).await;
    assert!(evidence(&actions[0].0)[0].0.starts_with("https://app.spreo.io/boards/retro-1"));
}

/// DIR-267 Cedric: a decision made in chat or on a call becomes an issue; the same decision seen
/// again (from the other source) joins it as a comment.
#[tokio::test]
async fn dir_267_cedric_decisions() {
    let s = server().await;
    let (app, _t) = NoteApp::installed(&s, "Cedric", "read,write", None).await;
    let team = app.team("TNG").await;
    let decide = |source: &str, link: &str| json!({"title": "Move the beta to invite-only", "source": source, "link": link});
    for d in [decide("Slack #product", "https://cedric.ai/d/slack-1"), decide("Call: weekly product", "https://cedric.ai/d/call-7")] {
        match app.search("Move the beta to invite-only").await.into_iter().next() {
            Some(found) => {
                let id = found["id"].as_str().unwrap();
                app.comment(id, &format!("Confirmed again in {}.", d["source"].as_str().unwrap())).await;
                app.evidence(id, d["link"].as_str().unwrap(), "Cedric decision", d["source"].as_str().unwrap(), json!({})).await;
            }
            None => {
                let i = app.create(json!({"teamId": team, "title": d["title"], "description": format!("Decided in {}.", d["source"].as_str().unwrap())})).await;
                app.evidence(i["id"].as_str().unwrap(), d["link"].as_str().unwrap(), "Cedric decision", d["source"].as_str().unwrap(), json!({})).await;
            }
        }
    }
    let found = app.search("Move the beta to invite-only").await;
    assert_eq!(found.len(), 1);
    let i = app.issue(found[0]["id"].as_str().unwrap()).await;
    assert_eq!(evidence(&i).len(), 2);
    assert_eq!(i["comments"]["nodes"][0]["body"], "Confirmed again in Call: weekly product.");
    // An installed app writes as itself.
    let creator: String = s.store.with_conn(|c| c.query_row("SELECT u.name FROM issues i JOIN users u ON u.id = i.creator_id WHERE i.title = 'Move the beta to invite-only'", [], |r| r.get(0))).unwrap();
    assert_eq!(creator, "Cedric");
}

/// DIR-269 himala: before a meeting it lists the attendees' issues; afterwards it posts what the
/// notes say on each discussed issue, moves the ones that started, and files new work.
#[tokio::test]
async fn dir_269_himala_meetings_and_issues() {
    let s = server().await;
    s.native(&[
        m("issues", "h1", "create", json!({"team_id": s.team, "title": "Billing export", "assignee_id": s.sam})),
        m("issues", "h2", "create", json!({"team_id": s.team, "title": "Audit log retention", "assignee_id": s.sam})),
    ]);
    let app = NoteApp::oauth(&s, "himala", "read,write").await;
    let d = app.ok("query($f: IssueFilter) { issues(filter: $f) { nodes { id identifier title } } }", json!({"f": {"assignee": {"email": {"eq": "sam@example.com"}}}})).await;
    let agenda = d["issues"]["nodes"].as_array().unwrap().clone();
    assert_eq!(agenda.len(), 2);
    let started = app.state("TNG", "started").await;
    let billing = agenda.iter().find(|i| i["title"] == "Billing export").unwrap()["id"].as_str().unwrap().to_string();
    app.comment(&billing, "From the weekly sync (himala): Sam starts this today; Finance wants CSV first.").await;
    let u = app.update(&billing, json!({"stateId": started})).await;
    assert_eq!(u["state"]["type"], "started");
    let n = note("Weekly sync", "https://app.himala.ai/m/88", vec![item("Write the retention policy doc")]);
    assert_eq!(created(&app.file_items("TNG", &n, json!({})).await), 1);
    let i = app.issue(&billing).await;
    assert!(i["comments"]["nodes"][0]["body"].as_str().unwrap().starts_with("From the weekly sync (himala)"));
}

/// DIR-271 Team O'clock: planning poker reads the backlog and writes the agreed estimate; retro
/// actions become issues for their owner.
#[tokio::test]
async fn dir_271_team_oclock_poker_and_retro_actions() {
    let s = server().await;
    s.native(&[m("teams", &s.team, "update", json!({"estimates_enabled": true, "estimate_scale": "fibonacci"}))]);
    s.native(&[m("issues", "p1", "create", json!({"team_id": s.team, "title": "Inline image resize", "state_id": s.state("backlog")}))]);
    let app = NoteApp::oauth(&s, "Team O'clock", "read,write").await;
    let d = app.ok("query($f: IssueFilter) { issues(filter: $f) { nodes { id title estimate } } }", json!({"f": {"state": {"type": {"in": ["backlog", "unstarted"]}}, "estimate": {"null": true}}})).await;
    let backlog = d["issues"]["nodes"].as_array().unwrap().clone();
    assert_eq!(backlog.len(), 1);
    let voted = app.update(backlog[0]["id"].as_str().unwrap(), json!({"estimate": 5})).await;
    assert_eq!(voted["estimate"], 5);
    let mut retro = note("Retro: sprint 14", "https://app.teamoclock.com/retro/s14", vec![item("Pair on the flaky e2e suite")]);
    retro.items[0].owner = Some("sam@example.com".into());
    let out = app.file_items("TNG", &retro, json!({})).await;
    assert_eq!(out[0].0["assignee"]["email"], "sam@example.com");
}

/// DIR-272 Parabol: a retro discussion becomes an issue in a project, sprint poker writes the
/// estimate back to an imported issue, and a standup response that names an issue reads it.
#[tokio::test]
async fn dir_272_parabol_retros_poker_standups() {
    let s = server().await;
    s.native(&[
        m("teams", &s.team, "update", json!({"estimates_enabled": true, "estimate_scale": "fibonacci"})),
        m("projects", "pr1", "create", json!({"name": "Reliability", "team_ids": [s.team]})),
        m("issues", "q1", "create", json!({"team_id": s.team, "title": "Retry queue dashboard"})),
    ]);
    let app = NoteApp::oauth(&s, "Parabol", "read,write").await;
    let d = app.ok("{ projects { nodes { id name } } }", json!({})).await;
    let project = d["projects"]["nodes"].as_array().unwrap().iter().find(|p| p["name"] == "Reliability").unwrap()["id"].clone();
    let retro = note("Retro: Q1 reliability", "https://action.parabol.co/meet/R1", vec![item("Page on-call for queue backlogs")]);
    let out = app.file_items("TNG", &retro, json!({"projectId": project})).await;
    assert_eq!(out[0].0["project"]["name"], "Reliability");
    let imported = app.search("Retry queue dashboard").await;
    let e = app.update(imported[0]["id"].as_str().unwrap(), json!({"estimate": 3})).await;
    assert_eq!(e["estimate"], 3);
    let ident = out[0].0["identifier"].as_str().unwrap().to_string();
    let read = app.issue(&ident).await;
    assert_eq!(read["title"], "Page on-call for queue backlogs");
}

/// DIR-277 TeamRetro: retro action items are published as issues (owner, due date, link back);
/// when one is done, the signed Issue webhook tells TeamRetro to tick the action.
#[tokio::test]
async fn dir_277_teamretro_publish_actions() {
    let s = server().await;
    let rx = WebhookReceiver::start().await;
    let (app, t) = NoteApp::installed(&s, "TeamRetro", "read,write", Some(&rx.url)).await;
    let mut retro = note("Retro: release 3.2", "https://app.teamretro.com/retro/r32", vec![item("Write the rollback runbook")]);
    retro.items[0].owner = Some("sam@example.com".into());
    let out = app.file_items("TNG", &retro, json!({"dueDate": "2030-02-01"})).await;
    let issue = out[0].0.clone();
    assert_eq!((issue["dueDate"].as_str(), issue["assignee"]["email"].as_str()), (Some("2030-02-01"), Some("sam@example.com")));
    let before = rx.settle().await;
    s.native(&[m("issues", issue["id"].as_str().unwrap(), "update", json!({"state_id": s.state("completed")}))]);
    let got = rx.verified(t.webhook_secret.as_deref().unwrap(), before + 1).await;
    let done = got.iter().rev().find(|p| p["type"] == "Issue" && p["data"]["id"] == issue["id"]).cloned().unwrap();
    assert_eq!(done["data"]["state"]["type"], "completed", "{done}");
    // TeamRetro finds its action by the link it published.
    let back = app.issues_for_url("https://app.teamretro.com/retro/r32#item-1").await;
    assert_eq!(back[0]["id"], issue["id"]);
}

/// DIR-303 Reos: a research finding becomes an issue carrying its evidence: every interview
/// clip and survey result linked, the strongest quote in the description.
#[tokio::test]
async fn dir_303_reos_findings_with_evidence() {
    let s = server().await;
    let app = NoteApp::oauth(&s, "Reos", "read,write").await;
    let mut n = note("Study: admin onboarding", "https://app.reos.ai/studies/s4", vec![]);
    let mut it = item("Admins do not trust the default permissions");
    it.detail = "5 of 7 admins changed every default before inviting anyone.".into();
    it.quote = Some(("Admin, 200-person company".into(), "I don't know what members can see, so I lock everything first.".into()));
    it.at = Some(744);
    n.items.push(it);
    let out = app.file_items("TNG", &n, json!({"priority": 2})).await;
    let issue = out[0].0["id"].as_str().unwrap().to_string();
    app.evidence(&issue, "https://app.reos.ai/studies/s4/survey", "Reos survey", "62% rated defaults unclear", json!({"respondents": 48})).await;
    let i = app.issue(&issue).await;
    assert_eq!(evidence(&i).len(), 2);
    assert!(i["description"].as_str().unwrap().contains("> I don't know what members can see"));
}

/// DIR-317 Dovetail: an insight files a new issue, or attaches to an existing one found by
/// search; the insight shows the issue's live status.
#[tokio::test]
async fn dir_317_dovetail_insights() {
    let s = server().await;
    s.native(&[m("issues", "dv1", "create", json!({"team_id": s.team, "title": "Search ignores accents"}))]);
    let app = NoteApp::oauth(&s, "Dovetail", "read,write").await;
    let new = note("Insight: export formats", "https://acme.dovetail.com/insights/i-9", vec![item("Customers want XLSX exports")]);
    assert_eq!(created(&app.file_items("TNG", &new, json!({})).await), 1);
    let existing = app.search("Search ignores accents").await;
    let id = existing[0]["id"].as_str().unwrap();
    app.evidence(id, "https://acme.dovetail.com/insights/i-10", "Dovetail insight", "Search and accents · 4 highlights", json!({"highlights": 4})).await;
    s.native(&[m("issues", id, "update", json!({"state_id": s.state("started")}))]);
    let shown = app.issues_for_url("https://acme.dovetail.com/insights/i-10").await;
    assert_eq!((shown[0]["title"].as_str(), shown[0]["state"]["type"].as_str()), (Some("Search ignores accents"), Some("started")));
    assert_eq!(s.issue_count(), 2);
}
