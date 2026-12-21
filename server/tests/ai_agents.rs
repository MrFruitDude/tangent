//! AI touchpoints in issues and views (wave 31 `ai-agents`): ISS-39 (coding tool settings),
//! VIEW-38 (AI filter), ISS-30 (resolved thread summaries) and EDIT-26 (video captions in
//! search). Model calls go to a scripted mock speaking the Anthropic Messages shape; no test
//! calls a real model.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed, thread_summaries};
use tower::ServiceExt;

/// 2026-12-11 12:00 UTC, a Friday.
const T0: i64 = 1_796_990_400_000;
const URL: &str = "http://tangent.test";

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// A model that answers from a script, in order; "FAIL" makes the provider refuse.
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
            if text == "FAIL" {
                return (StatusCode::BAD_REQUEST, axum::Json(json!({"type": "error", "error": {"type": "invalid_request_error", "message": "The prompt is too long."}})));
            }
            (StatusCode::OK, axum::Json(json!({"content": [{"type": "text", "text": text}], "usage": {"input_tokens": 500, "output_tokens": 80}})))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { base: format!("http://{addr}"), seen, script }
}

/// Olga the owner, Mia a member of TNG, Gus a guest of TNG, Pia the only member of the private
/// team SEC. Labels Bug (TNG) and Secret (SEC); the workspace runs on the mock model.
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    bug: String,
    secret_label: String,
    tok: HashMap<String, String>,
    model: Model,
}

async fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    store.set_files_dir(Some(std::env::temp_dir().join(format!("tangent-ai-agents-{}", uuid::Uuid::new_v4().simple()))));
    let mk = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let owner = mk("Olga Owner", "olga@example.com", "owner");
    let mia = mk("Mia Member", "mia@example.com", "member");
    let gus = mk("Gus Guest", "gus@example.com", "guest");
    let pia = mk("Pia Private", "pia@example.com", "member");
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &gus), (&sec, &pia)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    let bug = uuid::Uuid::new_v4().to_string();
    let secret_label = uuid::Uuid::new_v4().to_string();
    store.mutate(&owner, None, &[m("labels", &bug, "create", json!({"name": "Bug", "color": "#f00", "team_id": tng}))]).unwrap();
    store.mutate(&pia, None, &[m("labels", &secret_label, "create", json!({"name": "Secret", "color": "#000", "team_id": sec}))]).unwrap();
    let mut tok = HashMap::new();
    for u in [&owner, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new(URL), AuthConfig::new(Some("https://tangent.example".into()), URL, mailer));
    let model = model().await;
    let a = App { router, store, owner, mia, gus, pia, tng, sec, bug, secret_label, tok, model };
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

    async fn mutate(&self, user: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        let body = json!({"client_id": "test", "mutations": [{"mutation_id": "m1", "entity": entity, "id": id, "kind": kind, "data": data}]});
        let (s, v) = self.send(user, "POST", "/api/mutate", Some(body)).await;
        if s.is_success() { Ok(()) } else { Err(v["error"]["message"].as_str().unwrap_or_default().to_string()) }
    }

    fn issue(&self, team: &str, title: &str, description: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.store.mutate(&self.owner, None, &[m("issues", &id, "create", json!({"team_id": team, "title": title, "description": description}))]).unwrap();
        id
    }

    fn comment(&self, user: &str, issue: &str, parent: Option<&str>, body: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let mut data = json!({"issue_id": issue, "body": body});
        if let Some(p) = parent {
            data["parent_id"] = json!(p);
        }
        self.store.mutate(user, None, &[m("comments", &id, "create", data)]).unwrap();
        id
    }

    fn comment_row(&self, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::COMMENTS, id)).unwrap().unwrap()
    }

    fn usage(&self, feature: &str) -> i64 {
        self.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ai_sessions WHERE feature = ?1", [feature], |r| r.get(0))).unwrap()
    }

    fn found(&self, user: &str, text: &str) -> Vec<String> {
        self.store.with_conn(|c| {
            let access = tangent_server::access::Access::for_user(c, user).unwrap();
            tangent_server::search::find(c, &access, text, "", &[], tangent_server::search::Options { comments: true })
                .unwrap()
                .into_iter()
                .map(|(row, _)| row["id"].as_str().unwrap().to_string())
                .collect()
        })
    }
}

fn settings_row(a: &App, user: &str) -> Value {
    let id: String = a.store.with_conn(|c| c.query_row("SELECT id FROM user_settings WHERE user_id = ?1", [user], |r| r.get(0))).unwrap();
    a.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::account::USER_SETTINGS, &id)).unwrap().unwrap()
}

// ---- ISS-39: built-in coding tools, the standing prompt and the terminal ---------------------

#[tokio::test]
async fn iss39_built_in_tools_standing_prompt_and_terminal_are_my_own_settings() {
    let a = app().await;
    let id = uuid::Uuid::new_v4().to_string();
    a.mutate(&a.mia, "user_settings", &id, "create", json!({})).await.unwrap();
    let row = settings_row(&a, &a.mia);
    assert_eq!(row["coding_builtin"], json!([]), "no tool is on until I switch one on");
    assert_eq!(row["coding_prompt"], Value::Null, "the default template");
    assert_eq!(row["coding_terminal"], "default");

    a.mutate(&a.mia, "user_settings", &id, "update", json!({
        "coding_builtin": ["claude_code", "cursor"],
        "coding_prompt": "{{issue.context}}\n\nAlways write a short plan before changing code.",
        "coding_terminal": "ghostty",
    }))
    .await
    .unwrap();
    let row = settings_row(&a, &a.mia);
    assert_eq!(row["coding_builtin"], json!(["claude_code", "cursor"]));
    assert_eq!(row["coding_terminal"], "ghostty");
    assert!(row["coding_prompt"].as_str().unwrap().contains("short plan"));

    for (data, why) in [
        (json!({"coding_builtin": ["vim"]}), "unknown tool"),
        (json!({"coding_builtin": ["codex", "codex"]}), "twice"),
        (json!({"coding_builtin": "codex"}), "wrong type"),
        (json!({"coding_prompt": "Fix {{issue.secret}}"}), "unknown variable {{issue.secret}}"),
        (json!({"coding_prompt": "Fix {{issue.title"}), "no closing"),
        (json!({"coding_prompt": "x".repeat(4001)}), "4000 characters"),
        (json!({"coding_terminal": "xterm"}), "coding_terminal must be one of"),
        (json!({"coding_terminal": null}), "cannot be empty"),
    ] {
        let err = a.mutate(&a.mia, "user_settings", &id, "update", data.clone()).await.unwrap_err();
        assert!(err.contains(why), "{data}: {err}");
    }
    // Clearing the template goes back to the default.
    a.mutate(&a.mia, "user_settings", &id, "update", json!({"coding_prompt": null})).await.unwrap();
    assert_eq!(settings_row(&a, &a.mia)["coding_prompt"], Value::Null);
}

// ---- VIEW-38: AI filter -------------------------------------------------------------------

#[tokio::test]
async fn view38_plain_language_becomes_a_checked_view_filter() {
    let a = app().await;
    let todo: String = a.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND name = 'Todo'", [&a.tng], |r| r.get(0))).unwrap();
    let reply = json!({"match": "all", "conditions": [
        {"field": "assignee", "op": "in", "values": [a.mia]},
        {"field": "priority", "op": "in", "values": ["1", "2"]},
        {"field": "label", "op": "in", "values": [a.bug]},
        {"field": "dueDate", "op": "before", "values": ["P7D"]},
        {"field": "status", "op": "in", "values": [todo]},
        // Things the person couldn't have picked: dropped, never applied.
        {"field": "label", "op": "in", "values": [a.secret_label]},
        {"field": "project", "op": "in", "values": ["made-up-project"]},
        {"field": "dueDate", "op": "before", "values": ["next week"]},
        {"field": "title", "op": "in", "values": ["x"]}
    ]});
    a.model.push(&format!("Here you go:\n{reply}"));
    let out = a.ok(&a.mia, "POST", "/api/views/ai-filter", json!({"text": "my urgent or high bugs due this week that are still todo", "team_id": a.tng, "time_zone": "Europe/Zurich"})).await;
    let f = &out["filter"];
    assert_eq!(f["match"], "all");
    assert_eq!(f["timeZone"], "Europe/Zurich");
    let fields: Vec<&str> = f["conditions"].as_array().unwrap().iter().map(|c| c["field"].as_str().unwrap()).collect();
    assert_eq!(fields, ["assignee", "priority", "label", "dueDate", "status"], "{out}");
    let dropped = out["dropped"].as_array().unwrap();
    assert_eq!(dropped.len(), 4, "{out}");
    assert!(dropped.iter().any(|d| d["reason"] == "a label that doesn't exist or you can't see"), "{out}");
    assert!(dropped.iter().any(|d| d["reason"] == "a project that doesn't exist or you can't see"), "{out}");
    assert!(dropped.iter().any(|d| d["reason"] == "a due date Tangent can't read"), "{out}");
    assert!(dropped.iter().any(|d| d["reason"] == "title can't be filtered that way"), "{out}");
    // The answer is a filter the view format accepts.
    tangent_server::viewfilter::ViewFilter::parse(f).unwrap();

    // The model saw the options with ids, me, today and the request; never the private team's.
    let (system, prompt) = a.model.seen().last().cloned().unwrap();
    assert!(system.contains(&a.mia) && system.contains("Mia Member") && system.contains("Bug") && system.contains("Today is 2026-12-11"), "{system}");
    assert!(!system.contains("Secret") && !system.contains(&a.secret_label), "private team values stay out: {system}");
    assert!(prompt.contains("my urgent or high bugs"), "{prompt}");
    assert_eq!(a.usage("ai_filter"), 1, "metered like any model call");

    // Nested groups are kept; unknown keys or fields are refused outright.
    a.model.push(&json!({"match": "any", "groups": [{"match": "all", "conditions": [{"field": "statusType", "op": "in", "values": ["started"]}, {"field": "assignee", "op": "empty"}]}], "conditions": [{"field": "title", "op": "contains", "values": ["crash"]}]}).to_string());
    let out = a.ok(&a.mia, "POST", "/api/views/ai-filter", json!({"text": "crashes, or started work nobody owns"})).await;
    assert_eq!(out["filter"]["groups"][0]["conditions"].as_array().unwrap().len(), 2, "{out}");
    a.model.push(r#"{"match": "all", "conditions": [{"field": "mood", "op": "in", "values": ["happy"]}]}"#);
    let (s, v) = a.send(&a.mia, "POST", "/api/views/ai-filter", Some(json!({"text": "happy issues"}))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert!(v["error"]["message"].as_str().unwrap_or(&v.to_string()).contains("Couldn't turn that into a filter"), "{v}");
    a.model.push("I'm not sure what you mean.");
    let (s, _) = a.send(&a.mia, "POST", "/api/views/ai-filter", Some(json!({"text": "hmm"}))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    // Everything dropped is no filter at all.
    a.model.push(&json!({"conditions": [{"field": "label", "op": "in", "values": [a.secret_label]}]}).to_string());
    let (s, _) = a.send(&a.mia, "POST", "/api/views/ai-filter", Some(json!({"text": "secret things"}))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);

    // Requests are checked before any model call.
    let calls = a.model.seen().len();
    assert_eq!(a.send(&a.mia, "POST", "/api/views/ai-filter", Some(json!({"text": "  "}))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(a.send(&a.mia, "POST", "/api/views/ai-filter", Some(json!({"text": "x".repeat(501)}))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(a.send(&a.mia, "POST", "/api/views/ai-filter", Some(json!({"text": "bugs", "team_id": a.sec}))).await.0, StatusCode::NOT_FOUND, "a private team Mia isn't in");
    assert_eq!(a.model.seen().len(), calls);

    // The provider failing is a 502 with its message.
    a.model.push("FAIL");
    let (s, v) = a.send(&a.mia, "POST", "/api/views/ai-filter", Some(json!({"text": "bugs"}))).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY, "{v}");
}

// ---- ISS-30: resolved thread summaries -----------------------------------------------------

#[tokio::test]
async fn iss30_resolving_a_thread_writes_a_recap_when_the_team_asks_for_one() {
    let a = app().await;
    let issue = a.issue(&a.tng, "Sync banner flickers", "");
    let root = a.comment(&a.mia, &issue, None, "Should the banner wait a second before showing?");
    let answer = a.comment(&a.owner, &issue, Some(&root), "Yes: wait 1s, and Mia will add a test.");

    // Off by default: resolving writes nothing and calls no model.
    a.mutate(&a.mia, "comments", &root, "update", json!({"resolved_at": "now", "resolving_comment_id": answer})).await.unwrap();
    thread_summaries::tick(&a.store).await;
    assert_eq!(a.comment_row(&root)["thread_summary"], Value::Null);
    assert_eq!(a.usage("thread_summary"), 0);
    a.mutate(&a.mia, "comments", &root, "update", json!({"resolved_at": null})).await.unwrap();

    // The team turns it on (a synced team setting); a guest can't.
    assert!(a.mutate(&a.gus, "teams", &a.tng, "update", json!({"resolved_thread_summaries": true})).await.is_err());
    a.mutate(&a.owner, "teams", &a.tng, "update", json!({"resolved_thread_summaries": true})).await.unwrap();
    // The summary is read-only to clients.
    let err = a.mutate(&a.mia, "comments", &root, "update", json!({"thread_summary": {"status": "ready", "text": "forged"}})).await.unwrap_err();
    assert!(err.contains("read-only"), "{err}");

    a.mutate(&a.mia, "comments", &root, "update", json!({"resolved_at": "now", "resolving_comment_id": answer})).await.unwrap();
    assert_eq!(a.comment_row(&root)["thread_summary"], json!({"status": "pending"}), "pending in the same write");
    a.model.push("The banner waits one second before showing; Mia adds a test.");
    thread_summaries::tick(&a.store).await;
    let s = a.comment_row(&root)["thread_summary"].clone();
    assert_eq!(s["status"], "ready", "{s}");
    assert_eq!(s["text"], "The banner waits one second before showing; Mia adds a test.");
    assert!(s["model"].is_string() && s["at"].is_string(), "{s}");
    let (system, prompt) = a.model.seen().last().cloned().unwrap();
    assert!(system.contains("resolved comment thread"), "{system}");
    assert!(prompt.contains("Mia Member:\nShould the banner wait") && prompt.contains("Olga Owner (marked as the answer):\nYes: wait 1s"), "{prompt}");
    // Billed to who resolved it, on the issue.
    let (user, on_issue): (String, String) =
        a.store.with_conn(|c| c.query_row("SELECT user_id, issue_id FROM ai_sessions WHERE feature = 'thread_summary'", [], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!((user, on_issue), (a.mia.clone(), issue.clone()));
    // The summary reached the op log, so every app gets it.
    let last: String = a.store.with_conn(|c| c.query_row("SELECT data FROM ops WHERE entity = 'comments' AND entity_id = ?1 ORDER BY seq DESC LIMIT 1", [&root], |r| r.get(0))).unwrap();
    assert!(last.contains("Mia adds a test"), "{last}");
    // A second tick does nothing.
    thread_summaries::tick(&a.store).await;
    assert_eq!(a.usage("thread_summary"), 1);

    // A reply reopens the thread and clears the recap; reopening by hand does too.
    a.comment(&a.owner, &issue, Some(&root), "Actually, one more thing.");
    let row = a.comment_row(&root);
    assert!(row["resolved_at"].is_null() && row["thread_summary"].is_null(), "{row}");
    a.mutate(&a.mia, "comments", &root, "update", json!({"resolved_at": "now"})).await.unwrap();
    a.mutate(&a.mia, "comments", &root, "update", json!({"resolved_at": null})).await.unwrap();
    thread_summaries::tick(&a.store).await;
    assert!(a.comment_row(&root)["thread_summary"].is_null(), "reopened before the worker ran: nothing written");
    assert_eq!(a.usage("thread_summary"), 1);

    // A refused model call leaves a failed recap with the reason.
    a.mutate(&a.mia, "comments", &root, "update", json!({"resolved_at": "now"})).await.unwrap();
    a.model.push("FAIL");
    thread_summaries::tick(&a.store).await;
    let s = a.comment_row(&root)["thread_summary"].clone();
    assert_eq!(s["status"], "failed", "{s}");
    assert!(s["error"].as_str().unwrap().contains("provider call failed"), "{s}");

    // Another team without the setting: no recap.
    let other = a.issue(&a.sec, "Secret thread", "");
    let r2 = a.comment(&a.pia, &other, None, "Done?");
    a.mutate(&a.pia, "comments", &r2, "update", json!({"resolved_at": "now"})).await.unwrap();
    assert!(a.comment_row(&r2)["thread_summary"].is_null());
}

// ---- EDIT-26: video captions as a sidecar, in search ---------------------------------------

#[tokio::test]
async fn edit26_video_captions_are_a_sidecar_and_search_finds_what_is_said() {
    let a = app().await;
    let video = tangent_server::files::save(&a.store, b"\x00\x00\x00\x18ftypmp42fake-video", "video/mp4", "repro.mp4", Some(&a.mia)).unwrap();
    let vid = video["id"].as_str().unwrap().to_string();
    let image = tangent_server::files::save(&a.store, b"\x89PNG\r\n\x1a\nfake", "image/png", "shot.png", Some(&a.mia)).unwrap();
    let img = image["id"].as_str().unwrap().to_string();
    let issue = a.issue(&a.tng, "Banner problem", &format!("Watch this:\n\n![repro.mp4](/api/files/{vid})\n\n![shot.png](/api/files/{img})"));
    let elsewhere = a.issue(&a.tng, "Unrelated", "nothing here");
    let vtt = "WEBVTT\n\n00:00.000 --> 00:02.400\nThe sync banner flickers\n\n00:02.400 --> 00:05.000\nright after the laptop wakes from sleep\n";

    assert!(a.found(&a.mia, "laptop wakes").is_empty(), "nothing to find before captions");
    let row = a.ok(&a.mia, "PUT", &format!("/api/files/{vid}/captions"), json!({"issue_id": issue, "language": "en-US", "vtt": vtt})).await;
    assert_eq!(row["file_id"], vid);
    assert_eq!(row["issue_id"], issue);
    assert_eq!(row["language"], "en-US");
    assert_eq!(row["text"], "The sync banner flickers\nright after the laptop wakes from sleep");
    assert_eq!(row["cues"][1]["start"], 2.4);
    // The sidecar is a WebVTT file of its own.
    let sidecar = row["vtt_file_id"].as_str().unwrap().to_string();
    let (ct, name): (String, String) = a.store.with_conn(|c| c.query_row("SELECT content_type, filename FROM files WHERE id = ?1", [&sidecar], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!((ct.as_str(), name.as_str()), ("text/vtt", "repro.vtt"));
    assert_eq!(tangent_server::files::read_blob(&a.store, &a.store.with_conn(|c| c.query_row("SELECT sha256 FROM files WHERE id = ?1", [&sidecar], |r| r.get::<_, String>(0))).unwrap()).unwrap(), vtt.as_bytes());
    // Synced to the issue's people (op log, bootstrap), not to outsiders.
    let boot = a.store.bootstrap_for(&a.mia).unwrap();
    assert_eq!(boot["entities"]["media_captions"].as_array().unwrap().len(), 1);

    // Search finds the issue by what is said in its video.
    assert_eq!(a.found(&a.mia, "laptop wakes"), vec![issue.clone()]);
    assert_eq!(a.found(&a.mia, "\"sync banner flickers\""), vec![issue.clone()]);

    // Sending again replaces the track.
    a.ok(&a.mia, "PUT", &format!("/api/files/{vid}/captions"), json!({"issue_id": issue, "language": "en-US", "vtt": "WEBVTT\n\n00:00.000 --> 00:01.000\nNow it says keyboard\n"})).await;
    assert!(a.found(&a.mia, "laptop wakes").is_empty());
    assert_eq!(a.found(&a.mia, "keyboard"), vec![issue.clone()]);
    let n: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM media_captions", [], |r| r.get(0))).unwrap();
    assert_eq!(n, 1);

    // Refusals.
    let put = |file: &str, body: Value| (format!("/api/files/{file}/captions"), body);
    for (user, (path, body), status) in [
        (&a.mia, put(&img, json!({"issue_id": issue, "vtt": vtt})), StatusCode::BAD_REQUEST),
        (&a.mia, put(&vid, json!({"issue_id": elsewhere, "vtt": vtt})), StatusCode::BAD_REQUEST),
        (&a.mia, put(&vid, json!({"issue_id": issue, "vtt": "not a caption file"})), StatusCode::BAD_REQUEST),
        (&a.mia, put(&vid, json!({"issue_id": issue, "vtt": vtt, "language": "en US!"})), StatusCode::BAD_REQUEST),
        (&a.gus, put(&vid, json!({"issue_id": issue, "vtt": vtt})), StatusCode::NOT_FOUND),
        (&a.mia, put("nope", json!({"issue_id": issue, "vtt": vtt})), StatusCode::NOT_FOUND),
    ] {
        let (s, v) = a.send(user, "PUT", &path, Some(body.clone())).await;
        assert_eq!(s, status, "{path} {body}: {v}");
    }
    // Not through sync.
    let err = a.mutate(&a.mia, "media_captions", &vid, "update", json!({"text": "forged"})).await.unwrap_err();
    assert!(err.contains("captions change through"), "{err}");

    // A video in a comment counts too; removing the captions takes them out of search.
    let video2 = tangent_server::files::save(&a.store, b"\x00\x00\x00\x18ftypqt  clip", "video/quicktime", "clip.mov", Some(&a.mia)).unwrap();
    let vid2 = video2["id"].as_str().unwrap().to_string();
    a.comment(&a.mia, &elsewhere, None, &format!("Second recording ![clip.mov](/api/files/{vid2})"));
    a.ok(&a.mia, "PUT", &format!("/api/files/{vid2}/captions"), json!({"issue_id": elsewhere, "language": "en", "vtt": "WEBVTT\n\n00:00.000 --> 00:01.000\nthe trackpad freezes\n"})).await;
    assert_eq!(a.found(&a.mia, "trackpad"), vec![elsewhere.clone()]);
    a.ok(&a.mia, "DELETE", &format!("/api/files/{vid2}/captions"), json!({})).await;
    assert!(a.found(&a.mia, "trackpad").is_empty());

    // A private team's captions stay with its people: Pia's video in SEC isn't synced or
    // found for Mia.
    let video3 = tangent_server::files::save(&a.store, b"\x00\x00\x00\x18ftypmp42secret", "video/mp4", "secret.mp4", Some(&a.pia)).unwrap();
    let vid3 = video3["id"].as_str().unwrap().to_string();
    let hidden = a.issue(&a.sec, "Private repro", &format!("![secret.mp4](/api/files/{vid3})"));
    a.ok(&a.pia, "PUT", &format!("/api/files/{vid3}/captions"), json!({"issue_id": hidden, "language": "en", "vtt": "WEBVTT\n\n00:00.000 --> 00:01.000\nthe vault password dialog\n"})).await;
    assert_eq!(a.found(&a.pia, "vault"), vec![hidden.clone()]);
    assert!(a.found(&a.mia, "vault").is_empty());
    let mine = a.store.bootstrap_for(&a.mia).unwrap();
    assert!(!mine["entities"]["media_captions"].as_array().unwrap().iter().any(|r| r["file_id"] == json!(vid3)));
    assert_eq!(a.send(&a.mia, "PUT", &format!("/api/files/{vid3}/captions"), Some(json!({"issue_id": hidden, "vtt": vtt}))).await.0, StatusCode::NOT_FOUND);
}

// ---- wave 31 fixes: captions belong to (video, issue) -----------------------------------------

fn max_seq(a: &App) -> i64 {
    a.store.with_conn(|c| c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0))).unwrap()
}

fn file_exists(a: &App, id: &str) -> bool {
    a.store.with_conn(|c| c.query_row("SELECT COUNT(*) > 0 FROM files WHERE id = ?1", [id], |r| r.get(0))).unwrap()
}

#[tokio::test]
async fn edit26_a_video_in_two_issues_keeps_each_issues_captions_and_old_sidecars_go() {
    let a = app().await;
    let video = tangent_server::files::save(&a.store, b"\x00\x00\x00\x18ftypmp42shared", "video/mp4", "repro.mp4", Some(&a.mia)).unwrap();
    let vid = video["id"].as_str().unwrap().to_string();
    let open = a.issue(&a.tng, "Banner problem", &format!("![repro.mp4](/api/files/{vid})"));
    let private = a.issue(&a.sec, "Private copy", &format!("Same recording ![repro.mp4](/api/files/{vid})"));
    let first = a.ok(&a.mia, "PUT", &format!("/api/files/{vid}/captions"), json!({"issue_id": open, "language": "en", "vtt": "WEBVTT\n\n00:00.000 --> 00:01.000\nthe laptop wakes\n"})).await;
    assert_eq!((first["file_id"].clone(), first["issue_id"].clone()), (json!(vid), json!(open)));
    let old_sidecar = first["vtt_file_id"].as_str().unwrap().to_string();
    assert_eq!(a.found(&a.mia, "laptop wakes"), vec![open.clone()]);

    // Pia captions the same video in her private issue: Mia's issue keeps its own captions, and
    // Mia's replica gets nothing about the private row.
    let seq = max_seq(&a);
    a.ok(&a.pia, "PUT", &format!("/api/files/{vid}/captions"), json!({"issue_id": private, "language": "en", "vtt": "WEBVTT\n\n00:00.000 --> 00:01.000\nthe vault dialog\n"})).await;
    assert_eq!(a.found(&a.mia, "laptop wakes"), vec![open.clone()], "the open issue's captions were taken over");
    assert_eq!(a.found(&a.pia, "vault dialog"), vec![private.clone()]);
    let rows: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM media_captions WHERE file_id = ?1", [&vid], |r| r.get(0))).unwrap();
    assert_eq!(rows, 2, "one row per issue");
    let mine: Vec<_> = a.store.ops_for(seq, 100, &a.mia).unwrap().into_iter().filter(|o| o.entity == "media_captions").collect();
    assert!(mine.is_empty(), "Mia gets nothing about the private captions: {mine:?}");
    let boot = a.store.bootstrap_for(&a.mia).unwrap();
    let rows = boot["entities"]["media_captions"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0]["issue_id"].clone(), rows[0]["text"].clone()), (json!(open), json!("the laptop wakes")));

    // Replacing a track removes the old sidecar file.
    let next = a.ok(&a.mia, "PUT", &format!("/api/files/{vid}/captions"), json!({"issue_id": open, "language": "en", "vtt": "WEBVTT\n\n00:00.000 --> 00:01.000\nthe keyboard freezes\n"})).await;
    assert_eq!(next["id"], first["id"], "the same row");
    let new_sidecar = next["vtt_file_id"].as_str().unwrap().to_string();
    assert!(new_sidecar != old_sidecar && file_exists(&a, &new_sidecar));
    assert!(!file_exists(&a, &old_sidecar), "the replaced sidecar is gone");

    // Removing the open issue's captions reaches Mia as a delete and leaves Pia's alone.
    let seq = max_seq(&a);
    a.ok(&a.mia, "DELETE", &format!("/api/files/{vid}/captions?issue_id={open}"), json!({})).await;
    let ops: Vec<_> = a.store.ops_for(seq, 100, &a.mia).unwrap().into_iter().filter(|o| o.entity == "media_captions").collect();
    assert_eq!(ops.len(), 1, "{ops:?}");
    assert_eq!((ops[0].id.clone(), ops[0].data.is_none()), (first["id"].as_str().unwrap().to_string(), true));
    assert!(!file_exists(&a, &new_sidecar), "the sidecar goes with its captions");
    assert!(a.found(&a.mia, "keyboard").is_empty());
    assert_eq!(a.found(&a.pia, "vault dialog"), vec![private.clone()]);
    // Mia can't remove Pia's (she can't see that issue).
    assert_eq!(a.send(&a.mia, "DELETE", &format!("/api/files/{vid}/captions?issue_id={private}"), Some(json!({}))).await.0, StatusCode::NOT_FOUND);
}

// ---- wave 31 fixes: the AI filter names agents as delegates, and says why in plain words ------

impl App {
    async fn form(&self, method: &str, path: &str, cookie: Option<&str>, body: String) -> (StatusCode, axum::http::HeaderMap, String) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/x-www-form-urlencoded");
        if let Some(c) = cookie {
            req = req.header("cookie", c);
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let (s, h) = (res.status(), res.headers().clone());
        (s, h, String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned())
    }
}

/// Install an agent app as the owner (the consent page, actor=app) reaching TNG. Returns its user.
async fn install_agent(a: &App, name: &str) -> String {
    const CB: &str = "https://vendor.example/cb";
    let reg = a.ok(&a.owner, "POST", "/api/oauth/apps", json!({"name": name, "redirectUris": [CB], "description": "Writes code", "developer": "Fixture Labs"})).await;
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let flow: Vec<(&str, String)> = vec![("client_id", cid.clone()), ("redirect_uri", CB.into()), ("response_type", "code".into()), ("scope", "read,write,app:assignable".into()), ("state", "s".into()), ("actor", "app".into())];
    let cookie = format!("tangent_oauth={}", a.tok[&a.owner]);
    let (_, _, html) = a.form("GET", &format!("/oauth/authorize?{}", serde_urlencoded::to_string(&flow).unwrap()), Some(&cookie), String::new()).await;
    let at = html.find("name=\"csrf\" value=\"").unwrap() + 19;
    let csrf = html[at..at + html[at..].find('"').unwrap()].to_string();
    let mut pairs = flow.clone();
    pairs.extend([("csrf", csrf), ("decision", "approve".into()), ("reach_mode", "some".into()), ("reach", a.tng.clone())]);
    let (s, _, body) = a.form("POST", "/oauth/authorize", Some(&cookie), serde_urlencoded::to_string(&pairs).unwrap()).await;
    assert!(s.is_redirection(), "{s} {body}");
    a.store.with_conn(|c| c.query_row("SELECT actor_user_id FROM oauth_apps WHERE client_id = ?1", [&cid], |r| r.get(0))).unwrap()
}

#[tokio::test]
async fn view38_delegated_to_an_agent_and_dropped_reasons_in_plain_words() {
    let a = app().await;
    let coder = install_agent(&a, "Coder").await;
    let issue = a.issue(&a.tng, "Resume after sleep", "");
    a.store.mutate(&a.mia, None, &[m("issues", &issue, "update", json!({"delegate_id": coder}))]).unwrap();
    let made_up = "0b6f7c1e-1111-4222-8333-444455556666";
    a.model.push(
        &json!({"match": "all", "conditions": [
            {"field": "delegate", "op": "in", "values": [coder]},
            {"field": "project", "op": "in", "values": [made_up]},
            {"field": "label", "op": "in", "values": [a.secret_label]},
            {"field": "assignee", "op": "in", "values": ["somebody-raw-value"]}
        ]})
        .to_string(),
    );
    let out = a.ok(&a.mia, "POST", "/api/views/ai-filter", json!({"text": "issues delegated to Coder"})).await;
    // The delegate is an agent: kept.
    assert_eq!(out["filter"]["conditions"].as_array().unwrap().len(), 1, "{out}");
    assert_eq!(out["filter"]["conditions"][0], json!({"field": "delegate", "op": "in", "values": [coder]}), "{out}");
    // The model was told the delegate is an agent, and given the agents.
    let (system, _) = a.model.seen().last().cloned().unwrap();
    assert!(system.contains("Agents (id, name)") && system.contains(&format!("{coder} | Coder")), "{system}");
    assert!(system.contains("delegate (agent ids below"), "{system}");
    // An agent is not a person: assignee doesn't take it.
    assert!(!system.contains(&format!("People (id, name):\n  {coder}")), "{system}");
    // Reasons are plain and never repeat raw values or ids.
    let dropped = out["dropped"].as_array().unwrap();
    assert_eq!(dropped.len(), 3, "{out}");
    let text = out["dropped"].to_string();
    for raw in [made_up, a.secret_label.as_str(), "somebody-raw-value"] {
        assert!(!text.contains(raw), "{raw} shows in {text}");
    }
    let reasons: Vec<&str> = dropped.iter().map(|d| d["reason"].as_str().unwrap()).collect();
    assert!(reasons.contains(&"a project that doesn't exist or you can't see"), "{reasons:?}");
    assert!(reasons.contains(&"a label that doesn't exist or you can't see"), "{reasons:?}");
    assert!(reasons.contains(&"a person who doesn't exist or you can't see"), "{reasons:?}");
}
