#![allow(dead_code)]
//! Agent chat tabs, history, search, skills and the project composer (AI-03, AI-04, AI-08,
//! AI-09, AI-10, AI-14, AI-59, AI-61), against a scripted mock model speaking the Anthropic
//! Messages shape. No test calls a real model.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const T0: i64 = 1_796_731_200_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// One request the mock model saw: its system prompt, messages and the tools it offered natively.
#[derive(Clone, Debug)]
struct Seen {
    system: String,
    messages: Vec<Value>,
    tools: Vec<String>,
}

impl Seen {
    /// The last user message as text. Native tool results read like the text protocol's:
    /// `<result name="…">…</result>` or `<error name="…">…</error>`.
    fn last_user(&self) -> String {
        let Some(m) = self.messages.iter().rev().find(|m| m["role"] == "user") else { return String::new() };
        if let Some(t) = m["content"].as_str() {
            return t.to_string();
        }
        let name_of = |id: &str| {
            self.messages
                .iter()
                .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
                .find(|b| b["type"] == "tool_use" && b["id"] == id)
                .and_then(|b| b["name"].as_str().map(str::to_string))
                .unwrap_or_default()
        };
        m["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| match b["type"].as_str() {
                Some("tool_result") => {
                    let tag = if b["is_error"] == true { "error" } else { "result" };
                    format!("<{tag} name=\"{}\">{}</{tag}>\n", name_of(b["tool_use_id"].as_str().unwrap_or_default()), b["content"].as_str().unwrap_or_default())
                }
                _ => b["text"].as_str().unwrap_or_default().to_string(),
            })
            .collect()
    }
}

/// A model that answers from a script, in order: (delay in ms, reply text). When the script runs
/// out it answers "Done.". It speaks the Anthropic Messages shape, or chat completions when called
/// on `/v1/chat/completions` (an OpenAI-compatible server). A Messages request that offers tools
/// natively gets a scripted reply made only of `<tool name="…">{…}</tool>` lines back as
/// `tool_use` blocks, as a model calling tools would; any other reply is plain text. A reply of
/// `!fail` answers HTTP 400.
struct Model {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    script: Arc<Mutex<VecDeque<(u64, String)>>>,
    /// Calls being answered right now, and the most at once.
    overlap: Arc<Mutex<(i32, i32)>>,
}

impl Model {
    fn push(&self, delay: u64, text: &str) {
        self.script.lock().unwrap().push_back((delay, text.to_string()));
    }
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

/// The `tool_use` blocks for a reply made only of tool lines, else `None`.
fn as_tool_use(text: &str, n: usize) -> Option<Vec<Value>> {
    let re = regex::Regex::new(r#"^<tool name="([a-z_]+)">(.*)</tool>$"#).unwrap();
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let blocks: Vec<Value> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            let c = re.captures(l)?;
            let input: Value = if c[2].trim().is_empty() { json!({}) } else { serde_json::from_str(&c[2]).unwrap_or(json!("bad")) };
            Some(json!({"type": "tool_use", "id": format!("toolu_{n}_{i}"), "name": &c[1], "input": input}))
        })
        .collect();
    (!lines.is_empty() && blocks.len() == lines.len()).then_some(blocks)
}

async fn model() -> Model {
    let seen = Arc::new(Mutex::new(vec![]));
    let script: Arc<Mutex<VecDeque<(u64, String)>>> = Arc::new(Mutex::new(VecDeque::new()));
    let overlap = Arc::new(Mutex::new((0, 0)));
    let (s, sc, ov) = (seen.clone(), script.clone(), overlap.clone());
    let app = Router::new().fallback(move |uri: axum::http::Uri, body: String| {
        let (s, sc, ov) = (s.clone(), sc.clone(), ov.clone());
        async move {
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let completions = uri.path().ends_with("/chat/completions");
            let mut messages = body["messages"].as_array().cloned().unwrap_or_default();
            let system = if completions {
                let sys = messages.iter().find(|m| m["role"] == "system").and_then(|m| m["content"].as_str()).unwrap_or_default().to_string();
                messages.retain(|m| m["role"] != "system");
                sys
            } else {
                body["system"].as_str().unwrap_or_default().to_string()
            };
            let tools: Vec<String> = body["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
            let n = {
                let mut seen = s.lock().unwrap();
                seen.push(Seen { system, messages, tools: tools.clone() });
                seen.len()
            };
            {
                let mut o = ov.lock().unwrap();
                o.0 += 1;
                o.1 = o.1.max(o.0);
            }
            let (delay, text) = sc.lock().unwrap().pop_front().unwrap_or((0, "Done.".into()));
            tokio::time::sleep(Duration::from_millis(delay)).await;
            ov.lock().unwrap().0 -= 1;
            if text == "!fail" {
                return (StatusCode::BAD_REQUEST, axum::Json(json!({"error": {"message": "scripted failure"}})));
            }
            if completions {
                return (StatusCode::OK, axum::Json(json!({"choices": [{"message": {"role": "assistant", "content": text}}], "usage": {"prompt_tokens": 1000, "completion_tokens": 200}})));
            }
            let content = match as_tool_use(&text, n).filter(|_| !tools.is_empty()) {
                Some(blocks) => json!(blocks),
                None => json!([{"type": "text", "text": text}]),
            };
            (StatusCode::OK, axum::Json(json!({"content": content, "usage": {"input_tokens": 1000, "output_tokens": 200}})))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { base: format!("http://{addr}"), seen, script, overlap }
}

/// Olga the owner, Adam an admin, Mia a member of TNG, Gus a guest of TNG and Pia, the only
/// member of the private team SEC. The workspace runs on the mock model.
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    adam: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
    model: Model,
}

async fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let mk = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let owner = mk("Olga Owner", "olga@example.com", "owner");
    let adam = mk("Adam Admin", "adam@example.com", "admin");
    let mia = mk("Mia Member", "mia@example.com", "member");
    let gus = mk("Gus Guest", "gus@example.com", "guest");
    let pia = mk("Pia Private", "pia@example.com", "member");
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &gus), (&sec, &pia), (&tng, &adam)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    store.mutate(&owner, None, &[m("issues", "tng-1", "create", json!({"team_id": tng, "title": "Login button is broken on Safari", "description": "Clicking login does nothing."}))]).unwrap();
    store.mutate(&pia, None, &[m("issues", "sec-1", "create", json!({"team_id": sec, "title": "Login secret rotation", "description": "Rotate the login secret."}))]).unwrap();
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &adam, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let config = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    let router = router_full(store.clone(), Config::new("http://tangent.test"), config);
    let model = model().await;
    let a = App { router, store, owner, adam, mia, gus, pia, tng, sec, tok, model };
    a.ok(&a.owner, "POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "sk-test", "base_url": a.model.base})).await;
    a
}

impl App {
    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.tok[user]))
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn ok(&self, user: &str, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(user, method, path, Some(body)).await;
        assert!(s.is_success(), "{method} {path} -> {s}: {v}");
        v
    }

    /// Start a chat and wait for it to go idle; returns the chat.
    async fn chat(&self, user: &str, body: Value) -> Value {
        let chat = self.ok(user, "POST", "/api/agent/chats", body).await;
        self.idle(user, chat["id"].as_str().unwrap()).await
    }

    async fn idle(&self, user: &str, id: &str) -> Value {
        for _ in 0..300 {
            let (_, v) = self.send(user, "GET", &format!("/api/agent/chats/{id}"), None).await;
            let settled = v["messages"].as_array().is_some_and(|l| l.iter().all(|m| m["queued"] == false));
            if v["status"] == "idle" && settled {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("chat {id} never went idle");
    }

    fn issue(&self, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::ISSUES, id)).unwrap().unwrap_or(Value::Null)
    }
}

fn roles(chat: &Value) -> Vec<String> {
    chat["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap().to_string()).collect()
}

fn last_answer(chat: &Value) -> String {
    chat["messages"].as_array().unwrap().iter().rev().find(|m| m["role"] == "assistant").map(|m| m["content"].as_str().unwrap().to_string()).unwrap_or_default()
}

/// A person who owns team `team`.
fn make_team_owner(a: &App, name: &str, email: &str, team: &str) -> String {
    let id = a.store.create_user(name, Some(email), "#111").unwrap();
    auth::set_role(&a.store, &id, "member").unwrap();
    a.store.mutate(&a.owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": id, "role": "owner"}))]).unwrap();
    id
}

fn token(a: &App, user: &str) -> String {
    a.store.create_token(user, "native").unwrap()
}

impl App {
    async fn as_token(&self, tok: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {tok}"))
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn skills(&self, user: &str) -> Vec<Value> {
        let (s, v) = self.send(user, "GET", "/api/agent/skills", None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["skills"].as_array().unwrap().clone()
    }

    async fn chats(&self, user: &str, query: &str) -> Vec<Value> {
        let (s, v) = self.send(user, "GET", &format!("/api/agent/chats{query}"), None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["chats"].as_array().unwrap().clone()
    }
}

fn names(list: &[Value]) -> Vec<String> {
    list.iter().map(|s| s["name"].as_str().unwrap().to_string()).collect()
}

// ---- AI-08, AI-10: personal skills ---------------------------------------------------------------

#[tokio::test]
async fn personal_skills_are_private_and_run_by_slash_command() {
    let a = app().await;
    let skill = a
        .ok(&a.mia, "POST", "/api/agent/skills", json!({"name": "Weekly bug summary", "description": "Sum up the week's bugs", "instructions": "1. Search issues about bugs.\n2. List them by priority."}))
        .await;
    assert_eq!((skill["command"].as_str(), skill["scope"].as_str(), skill["can_edit"].as_bool()), (Some("weekly-bug-summary"), Some("personal"), Some(true)));
    let id = skill["id"].as_str().unwrap().to_string();

    // Only Mia sees, changes or deletes it.
    assert_eq!(names(&a.skills(&a.mia).await), ["Weekly bug summary"]);
    assert!(a.skills(&a.pia).await.is_empty());
    assert!(a.skills(&a.adam).await.is_empty(), "admins don't see other people's personal skills");
    let (s, _) = a.send(&a.pia, "PUT", &format!("/api/agent/skills/{id}"), Some(json!({"name": "Mine now"}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = a.send(&a.adam, "DELETE", &format!("/api/agent/skills/{id}"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Names make unique commands per person; bad input is refused.
    let (s, _) = a.send(&a.mia, "POST", "/api/agent/skills", Some(json!({"name": "weekly bug summary!", "instructions": "x"}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = a.send(&a.mia, "POST", "/api/agent/skills", Some(json!({"name": "No steps"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Pia may have her own skill with the same command.
    a.ok(&a.pia, "POST", "/api/agent/skills", json!({"name": "Weekly bug summary", "instructions": "Pia's steps."})).await;

    // `/weekly-bug-summary` runs Mia's skill: its steps go to the model in its place.
    a.model.push(0, "Here are the bugs.");
    let chat = a.chat(&a.mia, json!({"message": "/weekly-bug-summary only for Safari"})).await;
    let seen = a.model.seen();
    let prompt = seen.last().unwrap().last_user();
    assert!(prompt.contains("Run my saved skill “Weekly bug summary” (/weekly-bug-summary)"), "{prompt}");
    assert!(prompt.contains("2. List them by priority.") && prompt.contains("Also: only for Safari"), "{prompt}");
    assert!(!prompt.contains("Pia's steps"));
    assert_eq!(roles(&chat), ["user", "progress", "assistant"]);
    let step = &chat["messages"][1];
    assert_eq!((step["content"].as_str(), step["meta"]["detail"].as_str()), (Some("Using skill “Weekly bug summary”"), Some("/weekly-bug-summary")));
    // The transcript keeps what Mia typed.
    assert_eq!(chat["messages"][0]["content"], "/weekly-bug-summary only for Safari");

    // A slash word that is no skill goes as typed.
    a.model.push(0, "ok");
    a.chat(&a.mia, json!({"message": "/nothing-like-this hello"})).await;
    assert_eq!(a.model.seen().last().unwrap().last_user(), "/nothing-like-this hello");

    // Mia renames and deletes her own.
    let renamed = a.ok(&a.mia, "PUT", &format!("/api/agent/skills/{id}"), json!({"name": "Bug digest"})).await;
    assert_eq!(renamed["command"], "bug-digest");
    let (s, _) = a.send(&a.mia, "DELETE", &format!("/api/agent/skills/{id}"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(a.skills(&a.mia).await.is_empty());
}

// ---- AI-09: team-shared skills -------------------------------------------------------------------

#[tokio::test]
async fn team_skills_reach_every_member_and_follow_agent_skills_management() {
    let mut a = app().await;
    let tng = a.tng.clone();
    let tia = make_team_owner(&a, "Tia Teamowner", "tia@example.com", &tng);
    let tia_tok = token(&a, &tia);
    a.tok.insert(tia.clone(), tia_tok);
    // Mia, an ordinary TNG member, shares a skill with TNG (any member may, by default).
    let skill = a.ok(&a.mia, "POST", "/api/agent/skills", json!({"name": "Release notes", "instructions": "Draft release notes from done issues.", "team_id": a.tng})).await;
    assert_eq!((skill["scope"].as_str(), skill["team"]["key"].as_str()), (Some("team"), Some("TNG")));
    let id = skill["id"].as_str().unwrap().to_string();
    // Every TNG member sees and can run it; Pia (SEC only) does not.
    for u in [&a.adam, &a.gus, &a.mia] {
        assert_eq!(names(&a.skills(u).await), ["Release notes"], "{u}");
    }
    assert!(a.skills(&a.pia).await.is_empty());
    let (_, v) = a.send(&tia, "GET", "/api/agent/skills", None).await;
    assert_eq!(v["skills"][0]["name"], "Release notes");
    // Pia can't share into a team she isn't in, and can't touch TNG's skill.
    let (s, _) = a.send(&a.pia, "POST", "/api/agent/skills", Some(json!({"name": "Sneaky", "instructions": "x", "team_id": a.tng}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = a.send(&a.pia, "PUT", &format!("/api/agent/skills/{id}"), Some(json!({"instructions": "y"}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Guests run team skills but never manage them.
    let gus_view = a.skills(&a.gus).await;
    assert_eq!(gus_view[0]["can_edit"], false);
    let (s, _) = a.send(&a.gus, "PUT", &format!("/api/agent/skills/{id}"), Some(json!({"instructions": "y"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // Another member edits it (members manage by default).
    a.ok(&a.adam, "PUT", &format!("/api/agent/skills/{id}"), json!({"description": "For the release train"})).await;

    // "Agent skills management": only team owners and admins can change it, and it keeps skills
    // to team owners.
    let e = a.store.mutate(&a.mia, None, &[m("teams", &a.tng, "update", json!({"skill_management": "owners"}))]).unwrap_err();
    assert!(e.message.contains("only admins and team owners"), "{}", e.message);
    a.store.mutate(&tia, None, &[m("teams", &a.tng, "update", json!({"skill_management": "owners"}))]).unwrap();
    let mia_view = a.skills(&a.mia).await;
    assert_eq!(mia_view[0]["can_edit"], false);
    let (s, _) = a.send(&a.mia, "PUT", &format!("/api/agent/skills/{id}"), Some(json!({"instructions": "y"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = a.send(&a.mia, "POST", "/api/agent/skills", Some(json!({"name": "Another", "instructions": "x", "team_id": a.tng}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (_, v) = a.send(&tia, "PUT", &format!("/api/agent/skills/{id}"), Some(json!({"instructions": "Draft release notes, grouped by project."}))).await;
    assert_eq!(v["instructions"], "Draft release notes, grouped by project.");
    a.ok(&a.adam, "PUT", &format!("/api/agent/skills/{id}"), json!({"name": "Release notes v2"})).await; // admins always may

    // Sharing a personal skill, then taking it back.
    let own = a.ok(&tia, "POST", "/api/agent/skills", json!({"name": "Standup", "instructions": "Summarize yesterday."})).await;
    let own_id = own["id"].as_str().unwrap();
    let (_, v) = a.send(&tia, "PUT", &format!("/api/agent/skills/{own_id}"), Some(json!({"team_id": a.tng}))).await;
    assert_eq!(v["scope"], "team");
    assert!(names(&a.skills(&a.mia).await).contains(&"Standup".to_string()));
    let (_, v) = a.send(&tia, "PUT", &format!("/api/agent/skills/{own_id}"), Some(json!({"team_id": null}))).await;
    assert_eq!(v["scope"], "personal");
    assert!(!names(&a.skills(&a.mia).await).contains(&"Standup".to_string()));

    // Team skill changes are audited.
    let kinds: Vec<String> = a
        .store
        .with_conn(|c| c.prepare("SELECT type FROM audit_events WHERE type LIKE 'team.agent_skill%' ORDER BY id")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>())
        .unwrap();
    assert_eq!(kinds, ["team.agent_skill_created", "team.agent_skill_changed", "team.agent_skill_changed", "team.agent_skill_changed", "team.agent_skill_shared", "team.agent_skill_unshared"]);
    // Deleting needs the same right.
    let (s, _) = a.send(&a.mia, "DELETE", &format!("/api/agent/skills/{id}"), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = a.send(&tia, "DELETE", &format!("/api/agent/skills/{id}"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
}

// ---- AI-08, AI-10: the agent saves and picks skills --------------------------------------------

#[tokio::test]
async fn the_agent_saves_a_chat_as_a_skill_and_picks_one_itself() {
    let a = app().await;
    a.model.push(0, r#"<tool name="search_issues">{"text": "login"}</tool>"#);
    a.model.push(0, "One login bug: TNG-1.");
    let chat = a.chat(&a.mia, json!({"message": "Find login bugs and list them by priority"})).await;
    let chat_id = chat["id"].as_str().unwrap().to_string();
    // "Save this as a new skill": the agent writes the steps and saves it, shared with TNG.
    a.model.push(0, r#"<tool name="save_skill">{"name": "Login bug sweep", "description": "Find login bugs", "instructions": "1. Search issues for login.\n2. List them by priority.", "team": "TNG"}</tool>"#);
    a.model.push(0, "Saved as /login-bug-sweep for TNG.");
    a.ok(&a.mia, "POST", &format!("/api/agent/chats/{chat_id}/messages"), json!({"message": "Save this as a new skill for the team"})).await;
    let chat = a.idle(&a.mia, &chat_id).await;
    let step = chat["messages"].as_array().unwrap().iter().find(|m| m["meta"]["tool"] == "save_skill").unwrap().clone();
    assert_eq!((step["content"].as_str(), step["meta"]["state"].as_str(), step["meta"]["detail"].as_str()), (Some("Saving skill “Login bug sweep”"), Some("done"), Some("/login-bug-sweep · shared with TNG")));
    let (source, team): (Option<String>, Option<String>) = a.store.with_conn(|c| c.query_row("SELECT source_chat_id, team_id FROM agent_skills WHERE command = 'login-bug-sweep'", [], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!((source.as_deref(), team.as_deref()), (Some(chat_id.as_str()), Some(a.tng.as_str())));
    // The agent can't save into a team the person isn't in.
    a.model.push(0, r#"<tool name="save_skill">{"name": "Leak", "instructions": "x", "team": "SEC"}</tool>"#);
    a.model.push(0, "Couldn't.");
    let c2 = a.chat(&a.mia, json!({"message": "save a skill for SEC"})).await;
    assert!(c2["messages"].as_array().unwrap().iter().any(|m| m["meta"]["tool"] == "save_skill" && m["meta"]["state"] == "failed"));

    // Adam (also in TNG) asks for a sweep: his prompt lists the skill, and the agent fetches it.
    a.model.push(0, r#"<tool name="use_skill">{"skill": "login-bug-sweep"}</tool>"#);
    a.model.push(0, "Following the sweep: TNG-1.");
    let chat = a.chat(&a.adam, json!({"message": "Do the login bug sweep"})).await;
    let seen = a.model.seen();
    let n = seen.len();
    assert!(seen[n - 2].system.contains("## Skills") && seen[n - 2].system.contains("- /login-bug-sweep (Login bug sweep): Find login bugs"), "{}", seen[n - 2].system);
    assert!(seen[n - 2].tools.contains(&"use_skill".to_string()) && seen[n - 2].tools.contains(&"save_skill".to_string()));
    let result = seen[n - 1].last_user();
    assert!(result.contains("<result name=\"use_skill\">") && result.contains("2. List them by priority."), "{result}");
    let step = &chat["messages"][1];
    assert_eq!((step["content"].as_str(), step["meta"]["detail"].as_str()), (Some("Using skill “Login bug sweep”"), Some("/login-bug-sweep")));
    // Pia's prompt knows nothing of TNG's skills, and she can't fetch it.
    a.model.push(0, r#"<tool name="use_skill">{"skill": "login-bug-sweep"}</tool>"#);
    a.model.push(0, "No.");
    a.chat(&a.pia, json!({"message": "sweep"})).await;
    let seen = a.model.seen();
    let n = seen.len();
    assert!(!seen[n - 2].system.contains("login-bug-sweep"));
    assert!(seen[n - 1].last_user().contains("<error name=\"use_skill\">no skill matches login-bug-sweep</error>"));
    // Inline answers (read-only) get no skill tools.
    a.model.push(0, "Fine.");
    a.ok(&a.mia, "POST", "/api/agent/inline", json!({"text": "@Tangent hi"})).await;
    let last = a.model.seen().last().unwrap().clone();
    assert!(!last.tools.contains(&"save_skill".to_string()) && !last.system.contains("## Skills"));
}

// ---- AI-03, AI-04, AI-61: unread, related pages and search ---------------------------------------

#[tokio::test]
async fn chats_report_unread_answers_their_pages_and_are_found_by_keyword() {
    let a = app().await;
    a.model.push(0, "Safari breaks the login button.");
    let one = a.chat(&a.mia, json!({"message": "Why is login broken?", "context": {"kind": "issue", "id": "tng-1"}})).await;
    a.model.push(0, "Roadmap looks fine.");
    let two = a.chat(&a.mia, json!({"message": "How does the roadmap look?"})).await;
    let (one, two) = (one["id"].as_str().unwrap().to_string(), two["id"].as_str().unwrap().to_string());

    // Both answers are unread until Mia reads them; the first chat was about TNG-1.
    let list = a.chats(&a.mia, "").await;
    assert_eq!(list.iter().map(|c| (c["id"].as_str().unwrap(), c["unread"].as_bool().unwrap())).collect::<Vec<_>>(), [(two.as_str(), true), (one.as_str(), true)]);
    assert_eq!(list[1]["contexts"], json!(["issue:tng-1"]));
    assert_eq!(list[0]["contexts"], json!([]));
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/agent/chats/{one}/read"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let list = a.chats(&a.mia, "").await;
    assert_eq!((list[0]["unread"].as_bool(), list[1]["unread"].as_bool()), (Some(true), Some(false)));
    // A new answer makes it unread again; someone else can't mark it.
    a.model.push(0, "Also Firefox.");
    a.ok(&a.mia, "POST", &format!("/api/agent/chats/{one}/messages"), json!({"message": "Other browsers?"})).await;
    a.idle(&a.mia, &one).await;
    assert_eq!(a.chats(&a.mia, "").await[0]["unread"], true);
    let (s, _) = a.send(&a.pia, "POST", &format!("/api/agent/chats/{one}/read"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Search: every word, in titles or messages (questions and answers), case-insensitive.
    let hits = a.chats(&a.mia, "?q=SAFARI").await;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["id"], one);
    assert_eq!(hits[0]["snippet"], "Safari breaks the login button.");
    assert_eq!(a.chats(&a.mia, "?q=roadmap%20fine").await.len(), 1);
    assert!(a.chats(&a.mia, "?q=roadmap%20safari").await.is_empty());
    assert_eq!(a.chats(&a.mia, "?q=login").await.len(), 1);
    // LIKE wildcards are literal; other people's chats never show.
    assert!(a.chats(&a.mia, "?q=%25").await.is_empty());
    assert!(a.chats(&a.pia, "?q=safari").await.is_empty());
}

// ---- AI-59: the project composer -----------------------------------------------------------------

#[tokio::test]
async fn project_drafts_autosave_take_the_agents_brief_and_plan_and_publish() {
    let a = app().await;
    let draft = a.ok(&a.mia, "POST", "/api/agent/project-drafts", json!({"name": "Safari", "team_ids": [a.tng]})).await;
    let id = draft["id"].as_str().unwrap().to_string();
    // Autosave: each edit is kept; teams must be visible.
    let saved = a.ok(&a.mia, "PUT", &format!("/api/agent/project-drafts/{id}"), json!({"brief": "Fix Safari login."})).await;
    assert_eq!((saved["name"].as_str(), saved["brief"].as_str()), (Some("Safari"), Some("Fix Safari login.")));
    let (s, _) = a.send(&a.mia, "PUT", &format!("/api/agent/project-drafts/{id}"), Some(json!({"team_ids": [a.sec]}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Private to Mia.
    for (method, path) in [("GET", format!("/api/agent/project-drafts/{id}")), ("PUT", format!("/api/agent/project-drafts/{id}")), ("POST", format!("/api/agent/project-drafts/{id}/publish"))] {
        let (s, _) = a.send(&a.pia, method, &path, Some(json!({"name": "x"}))).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{method} {path}");
    }
    let (_, v) = a.send(&a.pia, "GET", "/api/agent/project-drafts", None).await;
    assert_eq!(v["drafts"], json!([]));

    // The composer's chat: the agent reads the workspace, then writes the brief and plan.
    a.model.push(0, r#"<tool name="search_issues">{"text": "login"}</tool>"#);
    a.model.push(
        0,
        r#"<tool name="update_project_draft">{"name": "Safari login fixes", "brief": "Login fails on Safari (TNG-1).", "plan": "1. Reproduce\n2. Fix\n3. Verify", "target_date": "2027-02-28", "milestones": [{"name": "Fix shipped", "target_date": "2027-02-01"}, {"name": "Verified"}]}</tool>"#,
    );
    a.model.push(0, "I drafted the brief and plan.");
    let chat = a.chat(&a.mia, json!({"message": "Help me plan a project for the Safari login bug", "context": {"kind": "project_draft", "id": id}})).await;
    let seen = a.model.seen();
    assert!(seen[0].system.contains("a new project they are shaping with you") && seen[0].system.contains("Fix Safari login."), "{}", seen[0].system);
    assert!(seen[0].tools.contains(&"update_project_draft".to_string()));
    assert!(seen[1].last_user().contains("TNG-1"));
    let d = a.ok(&a.mia, "GET", &format!("/api/agent/project-drafts/{id}"), json!({})).await;
    assert_eq!(d["chat_id"], chat["id"]);
    assert_eq!((d["name"].as_str(), d["brief"].as_str(), d["target_date"].as_str()), (Some("Safari login fixes"), Some("Login fails on Safari (TNG-1)."), Some("2027-02-28")));
    assert_eq!(d["milestones"], json!([{"name": "Fix shipped", "target_date": "2027-02-01"}, {"name": "Verified", "target_date": null}]));
    let step = chat["messages"].as_array().unwrap().iter().find(|m| m["meta"]["tool"] == "update_project_draft").unwrap().clone();
    assert_eq!((step["content"].as_str(), step["meta"]["state"].as_str()), (Some("Updating the project draft"), Some("done")));
    // The chat lists its draft; other chats don't get the draft tool.
    assert_eq!(a.chats(&a.mia, "").await[0]["project_draft_id"], json!(id));
    a.model.push(0, "ok");
    a.chat(&a.mia, json!({"message": "hello"})).await;
    assert!(!a.model.seen().last().unwrap().tools.contains(&"update_project_draft".to_string()));
    // Nothing exists in the workspace before publishing.
    let n: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM projects WHERE name = 'Safari login fixes'", [], |r| r.get(0))).unwrap();
    assert_eq!(n, 0);

    // Publish: the project and its milestones, created as Mia, and the draft is retired.
    let r = a.ok(&a.mia, "POST", &format!("/api/agent/project-drafts/{id}/publish"), json!({})).await;
    let project = r["project_id"].as_str().unwrap().to_string();
    let (name, desc, lead, creator, teams, target): (String, String, String, String, String, String) = a
        .store
        .with_conn(|c| c.query_row("SELECT name, description, lead_id, creator_id, team_ids, target_date FROM projects WHERE id = ?1", [&project], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))))
        .unwrap();
    assert_eq!((name.as_str(), lead.as_str(), creator.as_str(), target.as_str()), ("Safari login fixes", a.mia.as_str(), a.mia.as_str(), "2027-02-28"));
    assert_eq!(desc, "Login fails on Safari (TNG-1).\n\n## Plan\n\n1. Reproduce\n2. Fix\n3. Verify");
    assert!(teams.contains(&a.tng));
    let ms: Vec<(String, Option<String>)> = a
        .store
        .with_conn(|c| c.prepare("SELECT name, target_date FROM milestones WHERE project_id = ?1 ORDER BY sort_order")?.query_map([&project], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>())
        .unwrap();
    assert_eq!(ms, [("Fix shipped".to_string(), Some("2027-02-01".to_string())), ("Verified".to_string(), None)]);
    let actor: String = a.store.with_conn(|c| c.query_row("SELECT actor_id FROM ops WHERE entity = 'projects' AND entity_id = ?1 ORDER BY seq LIMIT 1", [&project], |r| r.get(0))).unwrap();
    assert_eq!(actor, a.mia);
    let (_, v) = a.send(&a.mia, "GET", "/api/agent/project-drafts", None).await;
    assert_eq!(v["drafts"], json!([]));
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/agent/project-drafts/{id}/publish"), None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    // A published draft takes no more agent edits.
    let (s, _) = a.send(&a.mia, "PUT", &format!("/api/agent/project-drafts/{id}"), Some(json!({"name": "again"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // A nameless draft can't be published.
    let empty = a.ok(&a.mia, "POST", "/api/agent/project-drafts", json!({})).await;
    let (s, v) = a.send(&a.mia, "POST", &format!("/api/agent/project-drafts/{}/publish", empty["id"].as_str().unwrap()), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
}

// ---- AI-14: the agent as default home ------------------------------------------------------------

#[tokio::test]
async fn the_agent_can_be_the_default_home() {
    let a = app().await;
    a.store.mutate(&a.mia, None, &[m("user_settings", "set-mia", "create", json!({"default_home": "agent"}))]).unwrap();
    let home: String = a.store.with_conn(|c| c.query_row("SELECT default_home FROM user_settings WHERE user_id = ?1", [&a.mia], |r| r.get(0))).unwrap();
    assert_eq!(home, "agent");
    let e = a.store.mutate(&a.mia, None, &[m("user_settings", "set-mia", "update", json!({"default_home": "agents"}))]).unwrap_err();
    assert!(e.message.contains("default_home"), "{}", e.message);
}

// ---- Wave 10 fixes: one skills permission, admins outside a team, orphaned composer drafts --------

/// `teams.skill_management` (members | owners) is the one setting for team skills, as for team
/// automations (MEM-12); the old `agent_skills_owner_only` takes no more writes.
#[tokio::test]
async fn skill_management_is_the_one_setting_for_team_skills() {
    let a = app().await;
    let skill = a.ok(&a.mia, "POST", "/api/agent/skills", json!({"name": "Release notes", "instructions": "Draft them.", "team_id": a.tng})).await;
    let id = skill["id"].as_str().unwrap().to_string();
    a.store.mutate(&a.owner, None, &[m("teams", &a.tng, "update", json!({"skill_management": "owners"}))]).unwrap();
    let (s, _) = a.send(&a.mia, "PUT", &format!("/api/agent/skills/{id}"), Some(json!({"instructions": "y"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "owners only now");
    assert_eq!(a.skills(&a.mia).await[0]["can_edit"], false);
    let e = a.store.mutate(&a.owner, None, &[m("teams", &a.tng, "update", json!({"agent_skills_owner_only": false}))]).unwrap_err();
    assert!(e.message.contains("read-only"), "{}", e.message);
    a.store.mutate(&a.owner, None, &[m("teams", &a.tng, "update", json!({"skill_management": "members"}))]).unwrap();
    a.ok(&a.mia, "PUT", &format!("/api/agent/skills/{id}"), json!({"instructions": "Draft them, grouped."})).await;
}

/// Teams that kept skills to owners with the old setting keep it after the upgrade, once.
#[test]
fn the_old_owner_only_setting_moves_to_skill_management_once() {
    let dir = std::env::temp_dir().join(format!("tangent-skills-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    let path = path.to_str().unwrap();
    let team = {
        let s = Store::open(path).unwrap();
        let owner = s.create_user("Olga", Some("olga@example.com"), "#111").unwrap();
        let (team, _) = seed::create_team(&s, &owner, "TNG", "Tangent", "#000").unwrap();
        // As a database from before the upgrade: the old setting on, the move not yet applied.
        s.with_conn(|c| c.execute("UPDATE teams SET agent_skills_owner_only = 1, skill_management = 'members' WHERE id = ?1", [&team])).unwrap();
        s.with_conn(|c| c.execute("DELETE FROM applied_upgrades WHERE name = 'skill_management_from_owner_only'", [])).unwrap();
        team
    };
    let rule = |s: &Store| s.with_conn(|c| c.query_row("SELECT skill_management FROM teams WHERE id = ?1", [&team], |r| r.get::<_, String>(0))).unwrap();
    {
        let s = Store::open(path).unwrap();
        assert_eq!(rule(&s), "owners");
        s.with_conn(|c| c.execute("UPDATE teams SET skill_management = 'members' WHERE id = ?1", [&team])).unwrap();
    }
    let s = Store::open(path).unwrap();
    assert_eq!(rule(&s), "members", "the move happens once; later choices stick");
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Admins manage every team's settings: they see, run, change and delete a team's
/// shared skills even when they aren't in the team.
#[tokio::test]
async fn admins_manage_team_skills_of_teams_they_are_not_in() {
    let a = app().await;
    let skill = a.ok(&a.pia, "POST", "/api/agent/skills", json!({"name": "Rotation checklist", "instructions": "Rotate the keys.", "team_id": a.sec})).await;
    let id = skill["id"].as_str().unwrap().to_string();
    // Adam is an admin outside SEC.
    let listed = a.skills(&a.adam).await;
    let mine = listed.iter().find(|s| s["id"] == json!(id)).cloned().unwrap_or(Value::Null);
    assert_eq!(mine["can_edit"], true, "{listed:?}");
    let (_, v) = a.send(&a.adam, "GET", "/api/agent/skills", None).await;
    assert!(v["teams"].as_array().unwrap().iter().any(|t| t["id"] == json!(a.sec) && t["can_manage"] == true), "{v}");
    a.ok(&a.adam, "PUT", &format!("/api/agent/skills/{id}"), json!({"description": "Quarterly"})).await;
    let (s, _) = a.send(&a.adam, "DELETE", &format!("/api/agent/skills/{id}"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    // Members outside SEC still don't see it.
    assert!(a.skills(&a.mia).await.is_empty());
}

/// A composer draft that never got a chat message can be found again and reopened.
#[tokio::test]
async fn composer_drafts_without_a_chat_are_listed() {
    let a = app().await;
    let d = a.ok(&a.mia, "POST", "/api/agent/project-drafts", json!({"name": "Orphan"})).await;
    let (s, v) = a.send(&a.mia, "GET", "/api/agent/project-drafts", None).await;
    assert_eq!(s, StatusCode::OK);
    let listed = v["drafts"].as_array().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0]["id"].clone(), listed[0]["chat_id"].clone()), (d["id"].clone(), Value::Null));
    let (_, other) = a.send(&a.pia, "GET", "/api/agent/project-drafts", None).await;
    assert_eq!(other["drafts"], json!([]));
}
