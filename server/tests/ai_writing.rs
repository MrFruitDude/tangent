//! The agent as a writer (wave 32 `ai-writing`): PROJ-59 (agent-drafted project updates),
//! DOC-10 (AI page edits marked in the margin), DOC-16 (page import from Notion, Confluence and
//! Google Docs exports) and RLS-13 (AI release notes). Model calls go to a stub provider that
//! answers fixed text in the Anthropic Messages shape; Slack is the kit's mock Web API.

mod slack_kit;

use axum::Router;
use axum::http::StatusCode;
use base64::Engine;
use serde_json::{Value, json};
use slack_kit::{App, WORKSPACE, m};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tangent_server::ai_writing;

/// A stub model that answers from a script, in order ("Done." when it runs out).
struct Model {
    base: String,
    seen: Arc<Mutex<Vec<(String, String)>>>,
    script: Arc<Mutex<VecDeque<String>>>,
}

impl Model {
    fn push(&self, text: &str) {
        self.script.lock().unwrap().push_back(text.to_string());
    }
    fn seen(&self) -> Vec<(String, String)> {
        self.seen.lock().unwrap().clone()
    }
    fn last(&self) -> (String, String) {
        self.seen().last().cloned().expect("a model call")
    }
}

async fn model() -> Model {
    let seen = Arc::new(Mutex::new(vec![]));
    let script: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    let (s, sc) = (seen.clone(), script.clone());
    let app = Router::new().fallback(move |body: String| {
        let (s, sc) = (s.clone(), sc.clone());
        async move {
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let system = body["system"].as_str().unwrap_or_default().to_string();
            let user = body["messages"].as_array().and_then(|m| m.last()).map(|m| match &m["content"] {
                Value::String(t) => t.clone(),
                Value::Array(b) => b.iter().filter_map(|x| x["text"].as_str()).collect::<Vec<_>>().join("\n"),
                _ => String::new(),
            });
            s.lock().unwrap().push((system, user.unwrap_or_default()));
            let text = sc.lock().unwrap().pop_front().unwrap_or_else(|| "Done.".into());
            (StatusCode::OK, axum::Json(json!({"content": [{"type": "text", "text": text}], "usage": {"input_tokens": 400, "output_tokens": 90}})))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { base: format!("http://{addr}"), seen, script }
}

/// The kit's workspace (Ada the owner, team TNG with TNG-1…3, Slack installed) plus Bo (a TNG
/// member linked to Slack U0BO), Gus (a guest), private team SEC with TNG-less issue SEC-1, and
/// the stub model as the workspace's AI connection.
struct W {
    app: App,
    model: Model,
    bo: String,
    bo_tok: String,
    gus_tok: String,
    sec_issue: String,
}

async fn world() -> W {
    let app = slack_kit::app().await;
    app.store.set_allow_private_outbound(true);
    app.store.set_files_dir(Some(std::env::temp_dir().join(format!("tangent-ai-writing-{}", uuid::Uuid::new_v4().simple()))));
    let bo = app.store.create_user("Bo Builder", Some("bo@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&app.store, &bo, "member").unwrap();
    app.store.mutate(&app.admin, None, &[m("team_members", "bo-tng", "create", json!({"team_id": app.team, "user_id": bo}))]).unwrap();
    let bo_tok = app.store.create_token(&bo, "t").unwrap();
    let gus = app.store.create_user("Gus Guest", Some("gus@example.com"), "#333").unwrap();
    tangent_server::auth::set_role(&app.store, &gus, "guest").unwrap();
    app.store.mutate(&app.admin, None, &[m("team_members", "gus-tng", "create", json!({"team_id": app.team, "user_id": gus}))]).unwrap();
    let gus_tok = app.store.create_token(&gus, "t").unwrap();
    app.store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO chat_users (provider, workspace_id, external_user_id, user_id, confirmed, dm, created_at) VALUES ('slack', ?1, 'U0BO', ?2, 1, 0, '2026-12-01T00:00:00Z')",
                rusqlite::params![WORKSPACE, bo],
            )
        })
        .unwrap();
    let (sec, _) = tangent_server::seed::create_team(&app.store, &app.admin, "SEC", "Secret", "#000").unwrap();
    app.store.mutate(&app.admin, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "s1", "create", json!({"team_id": sec, "title": "Quiet acquisition talks"}))]).unwrap();
    let model = model().await;
    let (s, out, _) = app.api("POST", "/api/ai/providers", &app.admin_token, Some(json!({"kind": "anthropic", "api_key": "sk-test", "base_url": model.base}))).await;
    assert!(s.is_success(), "{out}");
    W { app, model, bo, bo_tok, gus_tok, sec_issue: "s1".into() }
}

impl W {
    fn q(&self, sql: &str) -> Vec<Vec<Value>> {
        self.app.query(sql)
    }
    fn sessions(&self, feature: &str) -> i64 {
        self.app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ai_sessions WHERE feature = ?1", [feature], |r| r.get(0))).unwrap()
    }
    fn step(&self, ms: i64) {
        let now = self.app.store.now_ms();
        self.app.store.set_now(Some(now + ms));
    }
}

#[tokio::test]
async fn proj59_agent_drafts_an_update_from_recent_changes_and_channel_chatter() {
    let w = world().await;
    let app = &w.app;
    w.app.store.set_now(Some(w.app.store.now_ms()));
    // Project with a first update; then work moves and the channel talks.
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "create", json!({"name": "Faster search", "team_ids": [app.team], "lead_id": w.bo, "status": "started"}))]).unwrap();
    for i in ["i1", "i2", "s1"] {
        app.store.mutate(&app.admin, None, &[m("issues", i, "update", json!({"project_id": "p1"}))]).unwrap();
    }
    w.step(60_000);
    app.store.mutate(&w.bo, None, &[m("project_updates", "pu1", "create", json!({"project_id": "p1", "body": "Index design agreed.", "health": "on_track"}))]).unwrap();
    let since = w.q("SELECT created_at FROM project_updates WHERE id = 'pu1'")[0][0].as_str().unwrap().to_string();
    w.step(60_000);
    app.store.mutate(&app.admin, None, &[m("issues", "i1", "update", json!({"state_id": app.state("Done")}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "i2", "update", json!({"state_id": app.state("In Progress"), "assignee_id": w.bo}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "i9", "create", json!({"team_id": app.team, "title": "Ranking regression on long queries", "project_id": "p1"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "s1", "update", json!({"state_id": w.q("SELECT id FROM workflow_states WHERE team_id = (SELECT team_id FROM issues WHERE id = 's1') AND name = 'Done'")[0][0]}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "update", json!({"target_date": "2027-01-15"}))]).unwrap();
    // The project's linked channel.
    app.store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO chat_subscriptions (id, provider, workspace_id, target_kind, target_id, channel_id, channel_name, events, created_by, created_at) VALUES ('sub1', 'slack', ?1, 'project', 'p1', 'C0LAUNCH', 'launch', '[]', ?2, '2026-12-01T00:00:00Z')",
                rusqlite::params![WORKSPACE, app.admin],
            )
        })
        .unwrap();
    let since_s = tangent_server::time::parse_ts(&since).unwrap() / 1000;
    app.mock.state.history.lock().unwrap().insert(
        "C0LAUNCH".into(),
        vec![
            json!({"ts": format!("{}.000300", since_s + 90), "user": "U0BO", "text": "Ranking regresses on long queries; might slip a week."}),
            json!({"ts": format!("{}.000200", since_s + 30), "user": "U0ZED", "text": "Beta signups crossed 200 today"}),
            json!({"ts": format!("{}.000150", since_s + 20), "bot_id": "B0TANGENT", "text": "Project update for Faster search"}),
            json!({"ts": format!("{}.000100", since_s - 500), "user": "U0BO", "text": "Old chatter before the last update"}),
        ],
    );
    app.mock.clear();
    w.model.push("Health: at_risk\n\nTNG-1 shipped and beta signups passed 200. TNG-2 is under way, but a ranking regression (TNG-4) may push the target by a week.");
    let (s, out, _) = app.api("POST", "/api/projects/p1/update-draft", &w.bo_tok, Some(json!({}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["health"], "at_risk");
    assert!(out["body"].as_str().unwrap().starts_with("TNG-1 shipped"), "{out}");
    assert_eq!(out["since"], since.as_str());
    assert_eq!(out["sources"]["messages"], 2, "{out}");
    assert_eq!(out["sources"]["channels"], json!(["#launch"]));
    assert_eq!(out["sources"]["issues"], 3, "TNG-1 completed, TNG-2 started, TNG-4 added; the private team's issue isn't counted: {out}");
    // What the agent read.
    let (system, prompt) = w.model.last();
    assert!(system.contains("project update") && system.contains("Health: on_track"), "{system}");
    for want in [
        "Project: Faster search",
        "Previous update (",
        "Index design agreed.",
        "Progress since then",
        "TNG-1 Issue 1 (completed",
        "TNG-2 Issue 2 (started",
        "Ranking regression on long queries (added",
        "target_date",
        "Messages in #launch since then:",
        "Someone in Slack: Beta signups crossed 200 today\nBo Builder: Ranking regresses",
        "Draft the update.",
    ] {
        assert!(prompt.contains(want), "missing {want:?} in:\n{prompt}");
    }
    for never in ["Quiet acquisition talks", "Old chatter", "Project update for Faster search"] {
        assert!(!prompt.contains(never), "{never:?} leaked into:\n{prompt}");
    }
    let hist = app.mock.calls("conversations.history");
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].body["oldest"].as_str().unwrap(), format!("{since_s}.000000"));
    // A follow-up revises the draft; nothing is posted until the lead posts it.
    w.model.push("Health: at_risk\n\nShipped TNG-1; TNG-2 in progress; target may slip a week.");
    let (s, out, _) = app.api("POST", "/api/projects/p1/update-draft", &w.bo_tok, Some(json!({"draft": "TNG-1 shipped and beta signups passed 200.", "instruction": "make it one line"}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    let (_, prompt) = w.model.last();
    assert!(prompt.contains("The current draft:\nTNG-1 shipped and beta signups passed 200.") && prompt.ends_with("Revise the draft as the lead asks: make it one line"), "{prompt}");
    assert_eq!(w.q("SELECT COUNT(*) FROM project_updates WHERE project_id = 'p1'")[0][0], 1);
    assert_eq!(w.sessions("update_draft"), 2);
    // Posting the refined draft is an ordinary update.
    app.store.mutate(&w.bo, None, &[m("project_updates", "pu2", "create", json!({"project_id": "p1", "body": out["body"], "health": out["health"]}))]).unwrap();
    assert_eq!(w.q("SELECT health FROM projects WHERE id = 'p1'")[0][0], "at_risk");
    // Refusals: a project nobody shows them, too long an instruction, guests, the agent off.
    let (s, _, _) = app.api("POST", "/api/projects/nope/update-draft", &w.bo_tok, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = app.api("POST", "/api/projects/p1/update-draft", &w.bo_tok, Some(json!({"instruction": "x".repeat(2_001)}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _, _) = app.api("POST", "/api/projects/p1/update-draft", &w.gus_tok, None).await;
    assert!(s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND, "{s}");
    let (s, out, _) = app.api("PUT", "/api/agent/settings", &app.admin_token, Some(json!({"enabled": false}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    let (s, out, _) = app.api("POST", "/api/projects/p1/update-draft", &w.bo_tok, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{out}");
    assert_eq!(w.sessions("update_draft"), 2, "no call when refused");
}

fn body_of(w: &W, doc: &str) -> String {
    w.q(&format!("SELECT body FROM documents WHERE id = '{doc}'"))[0][0].as_str().unwrap().to_string()
}

fn utf16_slice(s: &str, start: usize, len: usize) -> String {
    let u: Vec<u16> = s.encode_utf16().collect();
    String::from_utf16(&u[start..start + len]).unwrap()
}

#[tokio::test]
async fn doc10_agent_revises_a_page_or_a_passage_marked_in_the_margin_until_kept_or_undone() {
    let w = world().await;
    let app = &w.app;
    let page = "# Launch plan\n\nwe ship friday i think.\n\nRisks are low.\n";
    app.store.mutate(&w.bo, None, &[m("documents", "d1", "create", json!({"title": "Launch plan", "body": page, "team_id": app.team}))]).unwrap();
    // The whole page.
    let revised = "# Launch plan\n\nWe ship on Friday.\n\nRisks are low.\n";
    w.model.push(&format!("```markdown\n{revised}```"));
    let (s, out, _) = app.api("POST", "/api/documents/d1/agent-edit", &w.bo_tok, Some(json!({"instruction": "Fix the grammar"}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    let e1 = out["edit"].clone();
    assert_eq!((e1["status"].as_str(), e1["revision"].as_i64(), e1["requested_by"].as_str()), (Some("pending"), Some(1), Some(w.bo.as_str())));
    assert_eq!(body_of(&w, "d1"), revised);
    let (system, prompt) = w.model.last();
    assert!(system.contains("whole revised page") && prompt.contains("we ship friday i think.") && prompt.ends_with("Instruction: Fix the grammar"), "{prompt}");
    // The revision is the agent's: history and authorship name it.
    assert_eq!(w.q("SELECT actor_id, actor_kind FROM document_revisions WHERE document_id = 'd1' AND revision = 1")[0], vec![json!("tangent-agent"), json!("agent")]);
    let (_, auth, _) = app.api("GET", "/api/documents/d1/authorship", &w.bo_tok, None).await;
    assert!(auth["spans"].as_array().unwrap().iter().any(|s| s["actor_kind"] == "agent" && s["actor_id"] == "tangent-agent"), "{auth}");
    let (_, hist, _) = app.api("GET", "/api/documents/d1/revisions", &w.bo_tok, None).await;
    assert_eq!(hist["revisions"][0]["actor_kind"], "agent", "{hist}");
    // Its marks: the text it wrote.
    let marked: Vec<String> = e1["ranges"].as_array().unwrap().iter().map(|r| utf16_slice(revised, r["start"].as_u64().unwrap() as usize, r["length"].as_u64().unwrap() as usize)).collect();
    assert!(!marked.is_empty() && marked.iter().all(|t| "We ship on Friday.".contains(t.as_str())), "{marked:?}");
    assert!(e1["added"].as_i64().unwrap() > 0 && e1["removed"].as_i64().unwrap() > 0);
    // A passage: only it changes.
    w.model.push("Risks are moderate: the payment vendor may slip.");
    let (s, out, _) = app.api("POST", "/api/documents/d1/agent-edit", &w.bo_tok, Some(json!({"instruction": "Be honest about the vendor", "selection": {"text": "Risks are low."}}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    let e2 = out["edit"].clone();
    let after2 = "# Launch plan\n\nWe ship on Friday.\n\nRisks are moderate: the payment vendor may slip.\n";
    assert_eq!(body_of(&w, "d1"), after2);
    let (system, prompt) = w.model.last();
    assert!(system.contains("only the revised passage") && prompt.contains("The selected passage:\n<<<\nRisks are low.\n>>>"), "{prompt}");
    assert_eq!(e2["selection"], json!({"start": 35, "length": 14}));
    // Someone types meanwhile; both edits are listed with their own marks.
    let rev = w.q("SELECT revision FROM documents WHERE id = 'd1'")[0][0].as_i64().unwrap();
    let typed = format!("{after2}\nOwner: Ada.\n");
    app.store.mutate(&app.admin, Some("ada-mac"), &[m("documents", "d1", "update", json!({"body": typed, "base_revision": rev}))]).unwrap();
    let (_, list, _) = app.api("GET", "/api/documents/d1/agent-edits", &w.bo_tok, None).await;
    let edits = list["edits"].as_array().unwrap();
    assert_eq!(edits.len(), 2);
    let r2: Vec<String> = edits[1]["ranges"].as_array().unwrap().iter().map(|r| utf16_slice(&typed, r["start"].as_u64().unwrap() as usize, r["length"].as_u64().unwrap() as usize)).collect();
    // Character-level: what the agent wrote, inside the passage's line (the margin marks lines).
    let line = "Risks are moderate: the payment vendor may slip.";
    let (line_start, line_len) = (typed.encode_utf16().count() - "\nOwner: Ada.\n".len() - 1 - line.len(), line.len());
    assert!(r2.concat().ends_with("derate: the payment vendor may slip"), "{r2:?}");
    for r in edits[1]["ranges"].as_array().unwrap() {
        let (a, l) = (r["start"].as_u64().unwrap() as usize, r["length"].as_u64().unwrap() as usize);
        assert!(a >= line_start && a + l <= line_start + line_len, "{r} outside the passage");
    }
    // Reject the passage edit: it comes out, Ada's line stays.
    let (s, out, _) = app.api("POST", &format!("/api/documents/d1/agent-edits/{}/reject", e2["id"].as_str().unwrap()), &app.admin_token, None).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["edit"]["status"], "rejected");
    assert_eq!(body_of(&w, "d1"), "# Launch plan\n\nWe ship on Friday.\n\nRisks are low.\n\nOwner: Ada.\n");
    // Accept the first: the text stays, the marks go.
    let (s, out, _) = app.api("POST", &format!("/api/documents/d1/agent-edits/{}/accept", e1["id"].as_str().unwrap()), &w.bo_tok, None).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!((out["edit"]["status"].as_str(), out["edit"]["decided_by"].as_str()), (Some("accepted"), Some(w.bo.as_str())));
    let (_, list, _) = app.api("GET", "/api/documents/d1/agent-edits", &w.bo_tok, None).await;
    assert_eq!(list["edits"], json!([]));
    assert!(body_of(&w, "d1").contains("We ship on Friday."));
    let (s, _, _) = app.api("POST", &format!("/api/documents/d1/agent-edits/{}/reject", e1["id"].as_str().unwrap()), &w.bo_tok, None).await;
    assert_eq!(s, StatusCode::CONFLICT, "decided once");
    // Refusals: no instruction, an unknown or private page, a selection not on the page, no change.
    let (s, _, _) = app.api("POST", "/api/documents/d1/agent-edit", &w.bo_tok, Some(json!({"instruction": " "}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    app.store.mutate(&app.admin, None, &[m("documents", "mine", "create", json!({"title": "Ada's notes", "body": "Private"}))]).unwrap();
    let (s, _, _) = app.api("POST", "/api/documents/mine/agent-edit", &w.bo_tok, Some(json!({"instruction": "Shorten"}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = app.api("POST", "/api/documents/d1/agent-edit", &w.bo_tok, Some(json!({"instruction": "Shorten", "selection": {"text": "not on the page"}}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let calls = w.model.seen().len();
    w.model.push(&body_of(&w, "d1"));
    let (s, _, _) = app.api("POST", "/api/documents/d1/agent-edit", &w.bo_tok, Some(json!({"instruction": "Leave it"}))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(w.model.seen().len(), calls + 1);
    assert_eq!(w.sessions("doc_edit"), 3);
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/ai_writing/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn import_body(name: &str, source: &str, dest: Value) -> Value {
    json!({"source": source, "filename": name, "data": base64::engine::general_purpose::STANDARD.encode(fixture(name)), "destination": dest})
}

fn page(w: &W, title: &str) -> Value {
    let rows = w.q(&format!("SELECT id, parent_id, location, body FROM documents WHERE title = '{}'", title.replace('\'', "''")));
    assert_eq!(rows.len(), 1, "one page {title:?}");
    json!({"id": rows[0][0], "parent_id": rows[0][1], "location": rows[0][2], "body": rows[0][3]})
}

fn items(v: &Value, key: &str) -> Vec<String> {
    v[key].as_array().unwrap().iter().map(|i| format!("{}: {}", i["page"].as_str().unwrap_or("-"), i["what"].as_str().unwrap())).collect()
}

#[tokio::test]
async fn doc16_pages_import_from_notion_confluence_and_google_docs_with_a_report_of_what_did_not_transfer() {
    let w = world().await;
    let app = &w.app;
    // Notion, into My documents (the default).
    let (s, r, _) = app.api("POST", "/api/documents/import", &w.bo_tok, Some(import_body("notion-export.zip", "notion", Value::Null))).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["source"], "notion");
    assert_eq!(r["pages"].as_array().unwrap().len(), 6);
    assert_eq!(r["files"], 1);
    let nt = items(&r, "not_transferred");
    assert!(nt.iter().any(|i| i == "-: Database “Tasks” (databases don't transfer; its rows aren't pages here)"), "{nt:?}");
    assert!(nt.iter().any(|i| i == "Product Wiki: file “Product Wiki 11111111111111111111111111111111/spec.pdf” wasn't in the export"), "{nt:?}");
    assert!(nt.iter().any(|i| i.contains("Comments and page covers")), "{nt:?}");
    assert_eq!(items(&r, "moved_up"), ["Footnotes: moved up from level 6 to level 5"]);
    let wiki = page(&w, "Product Wiki");
    assert_eq!((wiki["location"].as_str(), wiki["parent_id"].as_str()), (Some("personal"), None));
    let wb = wiki["body"].as_str().unwrap();
    assert!(wb.starts_with("> 💡 Start here. Every team keeps its own pages below.\n\nThe wiki covers"), "{wb}");
    let plan = page(&w, "Launch Plan");
    assert_eq!(plan["parent_id"], wiki["id"]);
    assert!(wb.contains(&format!("- [Launch Plan](tangent://document/{})", plan["id"].as_str().unwrap())), "{wb}");
    assert!(wb.contains("- Tasks\n"), "the database link is plain text: {wb}");
    assert!(wb.contains("![Planning diagram](/api/files/"), "{wb}");
    assert!(wb.contains("Spec draft: spec.pdf"), "{wb}");
    let checklist = page(&w, "Checklist");
    assert!(plan["body"].as_str().unwrap().contains(&format!("[Checklist](tangent://document/{})", checklist["id"].as_str().unwrap())));
    assert!(checklist["body"].as_str().unwrap().contains("- [x] Pricing page"));
    let details = page(&w, "Details");
    assert_eq!(page(&w, "Appendix")["parent_id"], details["id"]);
    assert_eq!(page(&w, "Footnotes")["parent_id"], details["id"], "level six moved up to level five");
    let img = w.q("SELECT uploader_id, content_type FROM files ORDER BY created_at DESC LIMIT 1");
    assert_eq!(img[0], vec![json!(w.bo), json!("image/png")]);
    // The pages are Bo's alone until he moves them.
    let ada_sees: i64 = app.store.with_conn(|c| {
        let row = tangent_server::store::read_row(c, &tangent_server::documents::DOCUMENTS, wiki["id"].as_str().unwrap()).unwrap().unwrap();
        tangent_server::documents::rights(c, &app.admin, &row).unwrap().0 as i64
    });
    assert_eq!(ada_sees, 0);

    // Confluence, into team TNG.
    let (s, r, _) = app.api("POST", "/api/documents/import", &w.bo_tok, Some(import_body("confluence-export.zip", "auto", json!({"kind": "team", "id": app.team})))).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["source"], "confluence", "detected");
    let home = page(&w, "Engineering Home");
    let process = page(&w, "Release Process");
    assert_eq!((home["location"].as_str(), process["parent_id"].as_str()), (Some("team"), home["id"].as_str()));
    let hb = home["body"].as_str().unwrap();
    assert!(hb.starts_with("Welcome to the **engineering** space.\n\n## On call\n\nRotation starts Monday.\n\n## Reviews"), "{hb}");
    assert!(hb.contains(&format!("[Release Process](tangent://document/{})", process["id"].as_str().unwrap())), "{hb}");
    let pb = process["body"].as_str().unwrap();
    assert!(pb.contains("1. Cut the branch\n2. Run the checks\n3. Tag the build") && pb.contains("| Day | Owner |\n| --- | --- |\n| Tuesday | Rae |") && pb.contains("![Flow](/api/files/"), "{pb}");
    let nt = items(&r, "not_transferred");
    for want in [
        "Engineering Home: labels (handbook)",
        "Engineering Home: text and status colours",
        "Engineering Home: side-by-side sections (now one below the other)",
        "Release Process: 2 comments",
        "Release Process: text and status colours",
        "Release Process: embedded content (https://videos.example.com/embed/42)",
    ] {
        assert!(nt.iter().any(|i| i == want), "missing {want:?} in {nt:?}");
    }

    // Google Docs (a Drive folder download), under an existing page.
    let (s, r, _) = app.api("POST", "/api/documents/import", &w.bo_tok, Some(import_body("google-docs-export.zip", "google_docs", json!({"kind": "page", "id": home["id"]})))).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let folder = page(&w, "Team Docs");
    assert_eq!(folder["parent_id"], home["id"], "the Drive folder is a parent page under the chosen page");
    let onboarding = page(&w, "Onboarding");
    assert_eq!(onboarding["parent_id"], folder["id"]);
    assert_eq!(page(&w, "Handbook")["parent_id"], folder["id"]);
    assert_eq!(page(&w, "Values")["parent_id"], page(&w, "Handbook")["id"]);
    let ob = onboarding["body"].as_str().unwrap();
    assert!(ob.starts_with("# First week\n\nMeet your **buddy** on day one.\n\n- Laptop setup\n- Accounts"), "{ob}");
    assert!(ob.contains("![](/api/files/") && ob.contains("Docs: [handbook](https://handbook.example.com)") && !ob.contains("[a]") && !ob.contains("buddy list"), "{ob}");
    let sk = items(&r, "skipped");
    assert_eq!(sk, ["-: Team Docs/Budget.xlsx (spreadsheets are skipped)", "-: Team Docs/Deck.pptx (presentations are skipped)", "-: Team Docs/Contract.pdf (PDFs are skipped)"]);
    assert!(items(&r, "not_transferred").iter().any(|i| i == "Onboarding: 1 comment"));
    // Refusals and limits.
    let (s, _, _) = app.api("POST", "/api/documents/import", &w.bo_tok, Some(import_body("notion-export.zip", "notion", json!({"kind": "team", "id": "nope"})))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = app.api("POST", "/api/documents/import", &w.gus_tok, Some(import_body("notion-export.zip", "notion", json!("workspace")))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "guests are kept away from the agent");
    let (s, out, _) = app.api("POST", "/api/documents/import", &w.bo_tok, Some(json!({"filename": "x.docx", "data": "aGVsbG8="}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{out}");
    assert!(w.model.seen().is_empty(), "import reads the export; no model call");
}

fn release_rows(w: &W, pipeline: &str) -> Vec<Vec<Value>> {
    w.q(&format!("SELECT id, title, content, release_ids, generated, ai FROM release_notes WHERE pipeline_id = '{pipeline}' ORDER BY created_at, rowid"))
}

#[tokio::test]
async fn rls13_agent_writes_release_notes_from_issues_or_a_range_by_the_pipeline_template_optionally_on_completion() {
    let w = world().await;
    let app = &w.app;
    let template = "## What's new\nOne line per change, user-facing, with the issue ID.\n\n## Fixed\n- one line per fix";
    app.store.mutate(&app.admin, None, &[m("release_pipelines", "ios", "create", json!({"name": "iOS", "type": "scheduled", "notes_template": template}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("releases", "r1", "create", json!({"pipeline_id": "ios", "name": "4.2", "version": "4.2", "description": "Holiday release"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "i1", "update", json!({"description": "Search results now load as you type."}))]).unwrap();
    for (id, issue) in [("ir1", "i1"), ("ir2", "i2"), ("ir3", w.sec_issue.as_str())] {
        app.store.mutate(&app.admin, None, &[m("issue_releases", id, "create", json!({"issue_id": issue, "release_id": "r1"}))]).unwrap();
    }
    // On request, from one release's issues.
    w.model.push("## What's new\n- Search loads as you type (TNG-1)\n\n## Fixed\n- Issue 2 no longer crashes (TNG-2)");
    let (s, out, _) = app.api("POST", "/api/releases/notes/generate", &w.bo_tok, Some(json!({"release_id": "r1"}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    let note = out["note"].clone();
    assert_eq!((note["title"].as_str(), note["release_ids"].clone()), (Some("4.2"), json!(["r1"])));
    assert!(note["content"].as_str().unwrap().starts_with("## What's new\n- Search loads as you type (TNG-1)"));
    assert_eq!((note["ai"]["by"].as_str(), note["ai"]["template"].as_bool(), note["generated"].as_bool()), (Some(w.bo.as_str()), Some(true), Some(false)));
    assert!(note["ai"]["model"].is_string());
    let (system, prompt) = w.model.last();
    assert!(system.contains("release notes") && system.contains("following the pipeline's template"), "{system}");
    for want in ["Pipeline: iOS (scheduled)", template, "Release 4.2 v4.2", "Release description: Holiday release", "- TNG-1 Issue 1 [status", "Search results now load as you type.", "- TNG-2 Issue 2", "(1 more issue from private teams are in these releases; don't mention them.)"] {
        assert!(prompt.contains(want), "missing {want:?} in:\n{prompt}");
    }
    assert!(!prompt.contains("Quiet acquisition talks"), "{prompt}");
    // The private issue is kept by reference: its own team sees it, Bo's sync doesn't.
    assert_eq!(note["issues"].as_array().unwrap().len(), 3, "{note}");
    // Again: the agent's note is rewritten, not duplicated.
    w.model.push("## What's new\n- Faster search (TNG-1)");
    let (s, _, _) = app.api("POST", "/api/releases/notes/generate", &w.bo_tok, Some(json!({"release_id": "r1"}))).await;
    assert_eq!(s, StatusCode::OK);
    let rows = release_rows(&w, "ios");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][2], "## What's new\n- Faster search (TNG-1)");
    // A person's edit makes it theirs: the agent adds a new note beside it.
    app.store.mutate(&w.bo, None, &[m("release_notes", rows[0][0].as_str().unwrap(), "update", json!({"content": "Hand-polished notes"}))]).unwrap();
    assert_eq!(release_rows(&w, "ios")[0][5], Value::Null, "the ai mark goes with a person's edit");
    w.model.push("## What's new\n- Again");
    let (s, _, _) = app.api("POST", "/api/releases/notes/generate", &w.bo_tok, Some(json!({"release_id": "r1"}))).await;
    assert_eq!(s, StatusCode::OK);
    let rows = release_rows(&w, "ios");
    assert_eq!((rows.len(), rows[0][2].as_str()), (2, Some("Hand-polished notes")));

    // A continuous pipeline's range.
    app.store.mutate(&app.admin, None, &[m("release_pipelines", "web", "create", json!({"name": "Web", "type": "continuous"}))]).unwrap();
    for (i, (id, issue)) in [("w1", "i1"), ("w2", "i2"), ("w3", "i3")].into_iter().enumerate() {
        w.step(1_000);
        app.store.mutate(&app.admin, None, &[m("releases", id, "create", json!({"pipeline_id": "web", "name": format!("web-{}", i + 1)}))]).unwrap();
        app.store.mutate(&app.admin, None, &[m("issue_releases", &format!("wr{i}"), "create", json!({"issue_id": issue, "release_id": id}))]).unwrap();
    }
    w.model.push("## What's new\n- Two deploys of fixes");
    let (s, out, _) = app.api("POST", "/api/releases/notes/generate", &w.bo_tok, Some(json!({"pipeline_id": "web", "from_release_id": "w2", "to_release_id": "w1"}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!((out["note"]["title"].as_str(), out["note"]["release_ids"].clone()), (Some("web-1 – web-2"), json!(["w1", "w2"])));
    let (_, prompt) = w.model.last();
    assert!(prompt.contains("Release web-1") && prompt.contains("Release web-2") && !prompt.contains("Release web-3") && prompt.contains("- TNG-2 Issue 2") && !prompt.contains("- TNG-3"), "{prompt}");
    assert!(prompt.contains("## Highlights"), "no template: the default one");

    // On completion: the pipeline writes notes when a release completes, over the changelog's.
    app.store.mutate(&app.admin, None, &[m("release_pipelines", "ios", "update", json!({"ai_notes": true, "auto_changelog": true, "carry_over": false}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("releases", "r2", "create", json!({"pipeline_id": "ios", "name": "4.3", "description": "Small fixes"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issue_releases", "ir9", "create", json!({"issue_id": "i3", "release_id": "r2"}))]).unwrap();
    let released = w.q("SELECT id FROM release_stages WHERE pipeline_id = 'ios' AND type = 'completed'")[0][0].as_str().unwrap().to_string();
    app.store.mutate(&w.bo, None, &[m("releases", "r2", "update", json!({"stage_id": released}))]).unwrap();
    assert_eq!(w.q("SELECT status, requested_by FROM release_note_jobs WHERE release_id = 'r2'")[0], vec![json!("pending"), json!(w.bo)]);
    let auto = w.q("SELECT generated, content FROM release_notes WHERE release_ids = '[\"r2\"]'");
    assert_eq!(auto[0], vec![json!(1), json!("Small fixes")], "the changelog's note first");
    w.model.push("## What's new\n- Issue 3 is fixed (TNG-3)");
    ai_writing::release_notes::tick(&app.store).await;
    let note = w.q("SELECT generated, content, json_extract(ai, '$.by') FROM release_notes WHERE release_ids = '[\"r2\"]'");
    assert_eq!(note.len(), 1);
    assert_eq!(note[0], vec![json!(0), json!("## What's new\n- Issue 3 is fixed (TNG-3)"), json!(w.bo)]);
    assert_eq!(w.q("SELECT status FROM release_note_jobs WHERE release_id = 'r2'")[0][0], "done");
    let (_, prompt) = w.model.last();
    assert!(prompt.contains("Release 4.3") && prompt.contains("TNG-3 Issue 3") && prompt.contains("What's new"), "{prompt}");
    // More issues joining later don't overwrite the agent's note with the plain changelog.
    app.store.mutate(&app.admin, None, &[m("issue_releases", "ir10", "create", json!({"issue_id": "i2", "release_id": "r2"}))]).unwrap();
    assert_eq!(w.q("SELECT content FROM release_notes WHERE release_ids = '[\"r2\"]'")[0][0], "## What's new\n- Issue 3 is fixed (TNG-3)");
    // Pipelines without ai_notes queue nothing.
    let web_done = w.q("SELECT id FROM release_stages WHERE pipeline_id = 'web' AND type = 'completed'")[0][0].as_str().unwrap().to_string();
    app.store.mutate(&app.admin, None, &[m("releases", "w9", "create", json!({"pipeline_id": "web", "name": "web-9", "stage_id": web_done}))]).unwrap();
    assert!(w.q("SELECT * FROM release_note_jobs WHERE release_id = 'w9'").is_empty());
    assert_eq!(w.sessions("release_notes"), 5);
    // Refusals: guests, a release of another pipeline in one note, an over-long template.
    let (s, _, _) = app.api("POST", "/api/releases/notes/generate", &w.gus_tok, Some(json!({"release_id": "r1"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, _) = app.api("POST", "/api/releases/notes/generate", &w.bo_tok, Some(json!({"release_ids": ["r1", "w1"]}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let err = app.store.mutate(&app.admin, None, &[m("release_pipelines", "ios", "update", json!({"notes_template": "x".repeat(4_001)}))]).unwrap_err();
    assert!(err.message.contains("notes_template"), "{}", err.message);
}

// ---- wave 32 fix pass -----------------------------------------------------------------------------

/// PROJ-59 privacy: the draft never reads a private Slack channel, a channel shared with another
/// organization, or one Slack can't describe; only the project's public channels are read.
#[tokio::test]
async fn proj59_private_and_external_slack_channels_are_never_read() {
    let w = world().await;
    let app = &w.app;
    w.app.store.set_now(Some(w.app.store.now_ms()));
    app.store.mutate(&app.admin, None, &[m("projects", "p2", "create", json!({"name": "Pricing", "team_ids": [app.team], "lead_id": w.bo, "status": "started"}))]).unwrap();
    w.step(60_000);
    let since_s = app.store.now_ms() / 1000;
    for (i, (ch, name)) in [("C0LAUNCH", "launch"), ("C0LEAD", "leadership"), ("C0PARTNER", "partner-acme"), ("C0GONE", "gone")].iter().enumerate() {
        app.store
            .with_conn(|c| {
                c.execute(
                    "INSERT INTO chat_subscriptions (id, provider, workspace_id, target_kind, target_id, channel_id, channel_name, events, created_by, created_at) VALUES (?1, 'slack', ?2, 'project', 'p2', ?3, ?4, '[]', ?5, '2026-12-01T00:00:00Z')",
                    rusqlite::params![format!("sub-p2-{i}"), WORKSPACE, ch, name, app.admin],
                )
            })
            .unwrap();
        app.mock.state.history.lock().unwrap().insert(ch.to_string(), vec![json!({"ts": format!("{}.000100", since_s + 30), "user": "U0ZED", "text": format!("Message in {name}: {}", if *ch == "C0LAUNCH" { "public news" } else { "SECRET-TALK" })})]);
    }
    // Bo, who asks, isn't in the private channel; the partner channel is a Slack Connect channel.
    app.mock.state.channels.lock().unwrap().insert("C0LEAD".into(), json!({"id": "C0LEAD", "name": "leadership", "is_private": true}));
    app.mock.state.channels.lock().unwrap().insert("C0PARTNER".into(), json!({"id": "C0PARTNER", "name": "partner-acme", "is_ext_shared": true}));
    w.step(60_000);
    app.mock.clear();
    w.model.push("Health: on_track\n\nPublic news.");
    let (s, out, _) = app.api("POST", "/api/projects/p2/update-draft", &w.bo_tok, Some(json!({}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    let (_, prompt) = w.model.last();
    assert!(prompt.contains("Message in launch: public news"), "{prompt}");
    assert!(!prompt.contains("SECRET-TALK"), "a private, shared or unknown channel leaked into:\n{prompt}");
    let read: Vec<String> = app.mock.calls("conversations.history").iter().map(|c| c.body["channel"].as_str().unwrap_or_default().to_string()).collect();
    assert_eq!(read, ["C0LAUNCH"], "only the public channel's history is fetched");
    assert_eq!(out["sources"]["messages"], 1, "{out}");
    let problems = out["sources"]["problems"].to_string();
    for name in ["leadership", "partner-acme", "gone"] {
        assert!(problems.contains(name), "the draft says #{name} wasn't read: {problems}");
    }
}

/// DOC-10: the agent's revision is the one its own write made, even when a co-editor's revision
/// lands right after it, and it is the agent's in the same write (before anyone is told).
#[tokio::test]
async fn doc10_agent_revision_is_its_own_and_attributed_in_the_write() {
    let w = world().await;
    let app = &w.app;
    app.store.mutate(&w.bo, None, &[m("documents", "d2", "create", json!({"title": "Notes", "body": "first draft\n", "team_id": app.team}))]).unwrap();
    // A co-editor's revision lands at once after the agent's write (before the route reads the
    // page back). The trigger also notes who the agent's revision named at that moment.
    app.store
        .with_conn(|c| {
            c.execute_batch(&format!(
                "CREATE TABLE seen_kinds (revision INTEGER, actor_id TEXT, actor_kind TEXT);
                 CREATE TRIGGER coeditor AFTER UPDATE OF revision ON documents
                 WHEN NEW.id = 'd2' AND NEW.revision > OLD.revision
                   AND EXISTS (SELECT 1 FROM document_revisions WHERE document_id = NEW.id AND revision = NEW.revision AND client_id LIKE 'agent-edit-%')
                 BEGIN
                   INSERT INTO seen_kinds SELECT revision, actor_id, actor_kind FROM document_revisions WHERE document_id = NEW.id AND revision = NEW.revision;
                   INSERT INTO document_revisions (document_id, revision, body, actor_id, actor_kind, client_id, created_at)
                     VALUES (NEW.id, NEW.revision + 1, NEW.body || 'Ada typed this.' || char(10), '{admin}', 'person', 'ada-mac', '2026-12-11T00:00:00.000Z');
                   UPDATE documents SET revision = NEW.revision + 1, body = NEW.body || 'Ada typed this.' || char(10) WHERE id = NEW.id;
                 END;",
                admin = app.admin
            ))
        })
        .unwrap();
    w.model.push("First draft, tidied.\n");
    let (s, out, _) = app.api("POST", "/api/documents/d2/agent-edit", &w.bo_tok, Some(json!({"instruction": "Tidy"}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    let seen = w.q("SELECT revision, actor_id, actor_kind FROM seen_kinds");
    assert_eq!(seen, vec![vec![json!(1), json!("tangent-agent"), json!("agent")]], "the agent's revision is attributed in the write itself");
    assert_eq!(out["edit"]["revision"], 1, "the agent's own revision, not the co-editor's: {out}");
    let revs = w.q("SELECT revision, actor_id, actor_kind FROM document_revisions WHERE document_id = 'd2' ORDER BY revision");
    assert_eq!(revs[1], vec![json!(1), json!("tangent-agent"), json!("agent")]);
    assert_eq!(revs[2], vec![json!(2), json!(app.admin), json!("person")], "Ada's revision stays hers");
    let after: String = w.q("SELECT after_body FROM document_agent_edits WHERE document_id = 'd2'")[0][0].as_str().unwrap().to_string();
    assert_eq!(after, "First draft, tidied.\n", "the edit's text is the agent's, without Ada's typing");
    // Rejecting it takes out only the agent's change; Ada's line stays.
    app.store.with_conn(|c| c.execute_batch("DROP TRIGGER coeditor")).unwrap();
    let (s, out, _) = app.api("POST", &format!("/api/documents/d2/agent-edits/{}/reject", out["edit"]["id"].as_str().unwrap()), &w.bo_tok, None).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(body_of(&w, "d2"), "first draft\nAda typed this.\n");
}

fn files_on_disk(w: &W) -> usize {
    fn walk(p: &std::path::Path) -> usize {
        std::fs::read_dir(p).map(|d| d.flatten().map(|e| if e.path().is_dir() { walk(&e.path()) } else { 1 }).sum()).unwrap_or(0)
    }
    w.app.store.files_dir().map(|d| walk(&d)).unwrap_or(0)
}

/// DOC-16: an import the write refuses leaves no files behind.
#[tokio::test]
async fn doc16_a_refused_import_leaves_no_files_behind() {
    let w = world().await;
    let app = &w.app;
    app.store.mutate(&app.admin, None, &[m("projects", "p-gone", "create", json!({"name": "Gone project", "team_ids": [app.team]}))]).unwrap();
    // The project went away (trashed) after the person picked it.
    app.store.with_conn(|c| c.execute("UPDATE projects SET deleted_at = '2026-12-11T00:00:00.000Z' WHERE id = 'p-gone'", [])).unwrap();
    let (rows, disk) = (w.q("SELECT COUNT(*) FROM files")[0][0].as_i64().unwrap(), files_on_disk(&w));
    let (s, out, _) = app.api("POST", "/api/documents/import", &w.bo_tok, Some(import_body("notion-export.zip", "notion", json!({"kind": "project", "id": "p-gone"})))).await;
    assert!(!s.is_success(), "{out}");
    assert_eq!(w.q("SELECT COUNT(*) FROM documents WHERE title = 'Product Wiki'")[0][0], 0);
    assert_eq!(w.q("SELECT COUNT(*) FROM files")[0][0].as_i64().unwrap(), rows, "no file rows left from the refused import");
    assert_eq!(files_on_disk(&w), disk, "no blobs left on disk");
}
