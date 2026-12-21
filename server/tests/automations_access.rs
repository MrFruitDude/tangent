//! Automation access controls and capabilities (AUTO-34 to AUTO-42, AUTO-49): who may edit an
//! automation, which teams it reads and writes, its reasoning level, web and code access, the
//! repository list, externally synced threads, trusted trigger sources, writes confined to the
//! triggering item and workspace administration. Every restriction is proved where a run acts:
//! the out-of-scope tool call is refused and nothing changes. Scripted mock model, injected
//! clock; no real model or outside service.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, automations, router_full, seed};
use tower::ServiceExt;

/// 2026-12-08 12:00 UTC.
const T0: i64 = 1_796_731_200_000;
const URL: &str = "http://tangent.test";

static DAILY: std::sync::LazyLock<Value> =
    std::sync::LazyLock::new(|| json!({"type": "schedule", "schedule": {"frequency": "daily", "interval": 1, "start_date": "2026-12-09", "time": "09:00", "timezone": "UTC", "weekdays": []}}));

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// A model answering from a script; every request body is kept.
struct Model {
    base: String,
    seen: Arc<Mutex<Vec<Value>>>,
    script: Arc<Mutex<VecDeque<String>>>,
}

impl Model {
    fn push(&self, text: &str) {
        self.script.lock().unwrap().push_back(text.to_string());
    }
    fn bodies(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }
    fn clear(&self) {
        self.seen.lock().unwrap().clear();
    }
    /// The tool names the last request offered.
    fn offered(&self) -> Vec<String> {
        self.bodies().last().map(|b| b["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str().map(str::to_string)).collect()).unwrap_or_default()
    }
}

fn as_tool_use(text: &str, n: usize) -> Option<Vec<Value>> {
    let re = regex::Regex::new(r#"^<tool name="([a-z_]+)">(.*)</tool>$"#).unwrap();
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let blocks: Vec<Value> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            let c = re.captures(l)?;
            let input: Value = if c[2].trim().is_empty() { json!({}) } else { serde_json::from_str(&c[2]).unwrap() };
            Some(json!({"type": "tool_use", "id": format!("toolu_{n}_{i}"), "name": &c[1], "input": input}))
        })
        .collect();
    (!lines.is_empty() && blocks.len() == lines.len()).then_some(blocks)
}

async fn model() -> Model {
    let seen = Arc::new(Mutex::new(vec![]));
    let script: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    let (s, sc) = (seen.clone(), script.clone());
    let app = Router::new().fallback(move |body: String| {
        let (s, sc) = (s.clone(), sc.clone());
        async move {
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let tools = body["tools"].as_array().is_some_and(|t| !t.is_empty());
            let n = {
                let mut seen = s.lock().unwrap();
                seen.push(body);
                seen.len()
            };
            let text = sc.lock().unwrap().pop_front().unwrap_or_else(|| "Done.".into());
            let content = match as_tool_use(&text, n).filter(|_| tools) {
                Some(blocks) => json!(blocks),
                None => json!([{"type": "text", "text": text}]),
            };
            (StatusCode::OK, axum::Json(json!({"content": content, "usage": {"input_tokens": 100, "output_tokens": 20}})))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { base: format!("http://{addr}"), seen, script }
}

/// Olga the owner (TNG's and SEC's team owner), Adam an admin, Mia and Tom members of TNG, Pia
/// the only member of the private team SEC. Issues tng-1, tng-2 and sec-1.
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    adam: String,
    mia: String,
    tom: String,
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
    let tom = mk("Tom Member", "tom@example.com", "member");
    let pia = mk("Pia Private", "pia@example.com", "member");
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &tom), (&sec, &pia)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    for (id, team, title) in [("tng-1", &tng, "Login button is broken on Safari"), ("tng-2", &tng, "Dark mode flickers"), ("sec-1", &sec, "Rotate the signing keys")] {
        store.mutate(&owner, None, &[m("issues", id, "create", json!({"team_id": team, "title": title}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &adam, &mia, &tom, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let config = AuthConfig::new(Some("https://tangent.example".into()), URL, mailer);
    let router = router_full(store.clone(), Config::new(URL), config);
    let model = model().await;
    let a = App { router, store, owner, adam, mia, tom, pia, tng, sec, tok, model };
    a.ok(&a.owner, "POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "sk-test", "base_url": a.model.base})).await;
    a.ok(&a.owner, "PUT", "/api/automations/settings", json!({"enabled": true})).await;
    automations::pump(&a.store, URL).await;
    a
}

impl App {
    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder().method(method).uri(path).header("content-type", "application/json").header("authorization", format!("Bearer {}", self.tok[user]));
        let res = self.router.clone().oneshot(req.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap()).await.unwrap();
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

    /// A published, switched-on automation (daily at 09:00 UTC from tomorrow unless `data` says
    /// otherwise); returns its id.
    async fn automation(&self, user: &str, data: Value) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let mut d = json!({"name": "Automation", "instructions": "Do the thing.", "draft": false, "enabled": true, "trigger": DAILY.clone()});
        for (k, v) in data.as_object().unwrap() {
            d[k] = v.clone();
        }
        self.mutate(user, "automations", &id, "create", d).await.unwrap();
        id
    }

    fn auto(&self, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &automations::AUTOMATIONS, id)).unwrap().unwrap_or(Value::Null)
    }

    fn issue(&self, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::ISSUES, id)).unwrap().unwrap_or(Value::Null)
    }

    async fn wait(&self, run: &str) -> Value {
        for _ in 0..400 {
            let r = self.store.with_conn(|c| tangent_server::store::read_row(c, &automations::AUTOMATION_RUNS, run)).unwrap().unwrap_or(Value::Null);
            if !matches!(r["status"].as_str(), Some("queued" | "running")) {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("run {run} never finished");
    }

    /// Script the model with `calls` (one tool call per reply), run the automation now as
    /// `user` (optionally on an issue) and return the finished run.
    async fn run(&self, user: &str, auto: &str, target: Option<&str>, calls: &[&str]) -> Value {
        for c in calls {
            self.model.push(c);
        }
        self.model.push("Finished.");
        let body = match target {
            Some(t) => json!({"target": t}),
            None => json!({}),
        };
        let v = self.ok(user, "POST", &format!("/api/automations/{auto}/run"), body).await;
        self.wait(v["run_id"].as_str().or(v["run"]["id"].as_str()).or(v["id"].as_str()).unwrap_or_else(|| panic!("no run id in {v}"))).await
    }

    fn sql_count(&self, sql: &str) -> i64 {
        self.store.with_conn(|c| c.query_row(sql, [], |r| r.get(0))).unwrap()
    }
}

/// The run's tool steps as (tool, state, detail).
fn steps(run: &Value) -> Vec<(String, String, String)> {
    run["actions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| (s["tool"].as_str().unwrap_or_default().to_string(), s["state"].as_str().unwrap_or_default().to_string(), s["detail"].as_str().unwrap_or_default().to_string()))
        .collect()
}

fn step<'a>(run: &'a Value, i: usize) -> (String, String, String) {
    let s = steps(run);
    s.get(i).cloned().unwrap_or_else(|| panic!("no step {i} in {}: {} {} {}", run["actions"], run["status"], run["error"], run["outcome"]))
}

// ---- AUTO-34: who can edit -------------------------------------------------------------------------

#[tokio::test]
async fn who_can_edit_follows_the_automations_own_setting() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Triage notes", "team_id": a.tng})).await;
    assert_eq!(a.auto(&auto)["editors"], "everyone", "default: everyone who may manage automations here");
    a.mutate(&a.tom, "automations", &auto, "update", json!({"name": "Triage notes (Tom)"})).await.unwrap();
    assert_eq!(a.mutate(&a.mia, "automations", &auto, "update", json!({"editors": "nobody"})).await.unwrap_err(), "editors must be everyone, admins or owner");

    // Admins and team owners.
    a.mutate(&a.mia, "automations", &auto, "update", json!({"editors": "admins"})).await.unwrap();
    let e = a.mutate(&a.tom, "automations", &auto, "update", json!({"name": "Tom again"})).await.unwrap_err();
    assert_eq!(e, "only workspace admins and this team's owners can edit this automation");
    let e = a.mutate(&a.mia, "automations", &auto, "update", json!({"enabled": false})).await.unwrap_err();
    assert!(e.contains("only workspace admins"), "the member who set it is no admin either: {e}");
    let (s, _) = a.send(&a.tom, "POST", &format!("/api/automations/{auto}/webhook/rotate"), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "the webhook secret is editing too");
    a.mutate(&a.adam, "automations", &auto, "update", json!({"name": "Adam renamed"})).await.unwrap();
    a.mutate(&a.owner, "automations", &auto, "update", json!({"name": "Olga renamed (team owner)"})).await.unwrap();

    // Only its owner (Mia still owns it: renames keep the owner).
    assert_eq!(a.auto(&auto)["owner_id"], json!(a.mia));
    a.mutate(&a.adam, "automations", &auto, "update", json!({"editors": "owner"})).await.unwrap();
    let e = a.mutate(&a.adam, "automations", &auto, "update", json!({"instructions": "Something else."})).await.unwrap_err();
    assert_eq!(e, "only this automation's owner can edit it");
    assert_eq!(a.mutate(&a.owner, "automations", &auto, "update", json!({"deleted_at": "now"})).await.unwrap_err(), "only this automation's owner can edit it");
    a.mutate(&a.mia, "automations", &auto, "update", json!({"instructions": "Mia's new words."})).await.unwrap();
    // Once the owner is suspended, workspace admins can take it over.
    a.ok(&a.adam, "PATCH", &format!("/api/users/{}", a.mia), json!({"active": false})).await;
    a.mutate(&a.adam, "automations", &auto, "update", json!({"enabled": false})).await.unwrap();
    assert_eq!(a.mutate(&a.tom, "automations", &auto, "update", json!({"enabled": true})).await.unwrap_err(), "only this automation's owner can edit it");
}

// ---- AUTO-35: team access -----------------------------------------------------------------------------

#[tokio::test]
async fn team_access_defaults_by_place_and_bounds_what_runs_read_and_write() {
    let a = app().await;
    // Olga sees the private SEC team, but a workspace automation reaches only public teams.
    let ws = a.automation(&a.owner, json!({"name": "Workspace sweep"})).await;
    assert_eq!(a.auto(&ws)["access"], json!({"write": true, "teams": null}));
    let run = a
        .run(
            &a.owner,
            &ws,
            None,
            &[r#"<tool name="get_issue">{"issue": "SEC-1"}</tool>"#, r#"<tool name="update_issue">{"issue": "SEC-1", "priority": 1}</tool>"#, r#"<tool name="update_issue">{"issue": "TNG-1", "priority": 2}</tool>"#],
        )
        .await;
    assert_eq!(run["status"], "succeeded", "{run}");
    let (tool, state, detail) = step(&run, 0);
    assert_eq!((tool.as_str(), state.as_str()), ("get_issue", "failed"), "reads skip private teams: {detail}");
    let (_, state, detail) = step(&run, 1);
    assert_eq!(state, "failed");
    assert!(detail.contains("teams it has access to") || detail.contains("no issue"), "{detail}");
    assert_eq!(a.issue("sec-1")["priority"], json!(0), "the private issue is untouched");
    assert_eq!(step(&run, 2).1, "done");
    assert_eq!(a.issue("tng-1")["priority"], json!(2));
    // Workspace-level records (initiatives) stay writable.
    a.ok(&a.owner, "PUT", "/api/workspace/initiatives", json!({"enabled": true})).await;
    let run = a.run(&a.owner, &ws, None, &[r#"<tool name="create_initiative">{"name": "Faster sign-in"}</tool>"#]).await;
    assert_eq!(step(&run, 0).1, "done", "{}", run["actions"]);

    // A private team's automation: its own team only.
    let private = a.automation(&a.pia, json!({"name": "Secret sweep", "team_id": a.sec})).await;
    let run = a.run(&a.pia, &private, None, &[r#"<tool name="update_issue">{"issue": "TNG-2", "priority": 1}</tool>"#, r#"<tool name="update_issue">{"issue": "SEC-1", "priority": 3}</tool>"#]).await;
    assert_eq!(step(&run, 0).1, "failed");
    assert_eq!(a.issue("tng-2")["priority"], json!(0), "TNG is public, but outside a private team automation's default");
    assert_eq!(step(&run, 1).1, "done");
    assert_eq!(a.issue("sec-1")["priority"], json!(3));

    // Selected teams: only those (Olga's private SEC picked, public TNG left out).
    let picked = a.automation(&a.owner, json!({"name": "SEC only", "access": {"write": true, "teams": [a.sec]}})).await;
    let run = a.run(&a.owner, &picked, None, &[r#"<tool name="update_issue">{"issue": "TNG-2", "priority": 4}</tool>"#, r#"<tool name="update_issue">{"issue": "SEC-1", "priority": 4}</tool>"#]).await;
    assert_eq!(step(&run, 0).1, "failed");
    assert_eq!(a.issue("tng-2")["priority"], json!(0));
    assert_eq!(step(&run, 1).1, "done", "{}", run["actions"]);
    assert_eq!(a.issue("sec-1")["priority"], json!(4));
    // A team the editor can't see can't be picked.
    let e = a.mutate(&a.mia, "automations", &picked, "update", json!({"access": {"write": true, "teams": [a.sec]}})).await.unwrap_err();
    assert!(e.contains("can't see"), "{e}");
}

// ---- AUTO-36: reasoning level -----------------------------------------------------------------------

#[tokio::test]
async fn the_reasoning_level_reaches_the_provider_through_the_gateway() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Deep dive", "team_id": a.tng})).await;
    assert_eq!(a.auto(&auto)["capabilities"]["reasoning"], "auto");
    a.run(&a.mia, &auto, None, &[]).await;
    let body = a.model.bodies().pop().unwrap();
    assert!(body.get("thinking").is_none(), "Auto leaves the provider's default: {body}");
    assert_eq!(body["max_tokens"], 4096);

    for (level, budget) in [("low", 1024), ("medium", 4096), ("high", 16_000)] {
        a.mutate(&a.mia, "automations", &auto, "update", json!({"capabilities": {"reasoning": level}})).await.unwrap();
        a.model.clear();
        a.run(&a.mia, &auto, None, &[]).await;
        let body = a.model.bodies().pop().unwrap();
        assert_eq!(body["thinking"], json!({"type": "enabled", "budget_tokens": budget}), "{level}");
        assert_eq!(body["max_tokens"], json!(4096 + budget), "{level}");
    }
    let session_reasoning: String = a.store.with_conn(|c| c.query_row("SELECT reasoning FROM ai_sessions WHERE automation_id = ?1 ORDER BY rowid DESC LIMIT 1", [&auto], |r| r.get(0))).unwrap();
    assert_eq!(session_reasoning, "high");
    let e = a.mutate(&a.mia, "automations", &auto, "update", json!({"capabilities": {"reasoning": "extreme"}})).await.unwrap_err();
    assert_eq!(e, "reasoning must be one of auto, low, medium, high");
    // OpenAI-shaped and chat-completions providers get their own setting.
    let mut body = json!({"model": "x", "max_output_tokens": 4096});
    tangent_server::ai::providers::apply_reasoning("openai", &mut body, Some("medium"));
    assert_eq!(body["reasoning"], json!({"effort": "medium"}));
    let mut body = json!({"model": "x"});
    tangent_server::ai::providers::apply_reasoning("openai_compatible", &mut body, Some("low"));
    assert_eq!(body["reasoning_effort"], "low");
}

// ---- AUTO-37: web access ------------------------------------------------------------------------------

#[tokio::test]
async fn web_access_is_off_until_switched_on() {
    let a = app().await;
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let site = Router::new().fallback(move || {
        let h = h.clone();
        async move {
            h.fetch_add(1, Ordering::SeqCst);
            ([("content-type", "text/html")], "<html><body><h1>Pricing</h1><p>Pro plan: 12 dollars a month.</p></body></html>")
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let page = format!("http://{}/pricing", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, site).await.unwrap() });

    let auto = a.automation(&a.mia, json!({"name": "Competitor watch", "team_id": a.tng})).await;
    assert_eq!(a.auto(&auto)["capabilities"]["web"], false);
    let call = format!(r#"<tool name="web_fetch">{{"url": "{page}"}}</tool>"#);
    let run = a.run(&a.mia, &auto, None, &[&call]).await;
    assert!(!a.model.offered().contains(&"web_fetch".to_string()), "not offered while off");
    let (_, state, detail) = step(&run, 0);
    assert_eq!((state.as_str(), detail.as_str()), ("failed", "web access is off for this automation"));
    assert_eq!(hits.load(Ordering::SeqCst), 0, "no request left the server");

    a.mutate(&a.mia, "automations", &auto, "update", json!({"capabilities": {"web": true}})).await.unwrap();
    let run = a.run(&a.mia, &auto, None, &[&call]).await;
    assert!(a.model.offered().contains(&"web_fetch".to_string()));
    assert_eq!(step(&run, 0).1, "done", "{}", run["actions"]);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let last = a.model.bodies().pop().unwrap().to_string();
    assert!(last.contains("Pro plan: 12 dollars a month."), "the page's text went back to the model");
    // Only web pages: other schemes are refused before any request.
    let run = a.run(&a.mia, &auto, None, &[r#"<tool name="web_fetch">{"url": "file:///etc/passwd"}</tool>"#]).await;
    assert_eq!(step(&run, 0).2, "the address must start with https:// or http://");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

// ---- AUTO-38, AUTO-39: code access and the repository list ----------------------------------------------

/// An installed coding agent, "Coder", reaching TNG (made directly, as the OAuth install would).
fn install_coder(a: &App) -> String {
    let user = a.store.create_user("Coder", None, "#222").unwrap();
    a.store
        .with_conn(|c| -> rusqlite::Result<()> {
            c.execute("UPDATE users SET kind = 'system' WHERE id = ?1", [&user])?;
            c.execute("INSERT INTO oauth_apps (client_id, secret_hash, name, redirect_uris, owner_id, created_at, actor_user_id) VALUES ('coder', 'x', 'Coder', '[]', ?1, '2026-12-01', ?2)", [&a.adam, &user])?;
            c.execute(
                "INSERT INTO app_installs (client_id, actor_user_id, installer_id, scopes, team_ids, created_at, updated_at, team_reach) VALUES ('coder', ?1, ?2, 'read write app:assignable', '[]', '2026-12-01', '2026-12-01', ?3)",
                [&user, &a.adam, &json!([a.tng]).to_string()],
            )?;
            c.execute("UPDATE users SET agent = ?2 WHERE id = ?1", [&user, &json!({"teams": [a.tng], "assignable": true, "mentionable": false, "client_id": "coder"}).to_string()])?;
            Ok(())
        })
        .unwrap();
    user
}

#[tokio::test]
async fn code_access_levels_follow_the_workspace_repository_list() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Bug fixer", "team_id": a.tng})).await;
    assert_eq!(a.auto(&auto)["capabilities"]["code"], "none");
    // No repositories chosen yet: no code access at all.
    let e = a.mutate(&a.mia, "automations", &auto, "update", json!({"capabilities": {"code": "read"}})).await.unwrap_err();
    assert!(e.contains("choose the repositories automations may access"), "{e}");
    let (s, _) = a.send(&a.mia, "PUT", "/api/automations/settings", Some(json!({"code_repos": ["acme/app"]}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "admins choose them");
    let v = a.ok(&a.adam, "PUT", "/api/automations/settings", json!({"code_repos": ["acme/app"]})).await;
    assert_eq!(v["code_repos"], json!(["acme/app"]));
    let (s, _) = a.send(&a.adam, "PUT", "/api/automations/settings", Some(json!({"code_repos": ["not a repo"]}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // None: no code tools, and calls are refused before anything is read.
    let read = r#"<tool name="read_code">{"repo": "acme/app", "path": "src/main.rs"}</tool>"#;
    let run = a.run(&a.mia, &auto, None, &[read]).await;
    assert!(!a.model.offered().iter().any(|t| t == "read_code"));
    assert_eq!(step(&run, 0).2, "this automation has no code access");

    // Read: code tools, only for listed repositories; no coding sessions.
    a.mutate(&a.mia, "automations", &auto, "update", json!({"capabilities": {"code": "read"}})).await.unwrap();
    let other = r#"<tool name="read_code">{"repo": "other/repo", "path": "README.md"}</tool>"#;
    let session = r#"<tool name="start_coding_session">{"issue": "TNG-1", "agent": "Coder", "repo": "acme/app", "instructions": "Fix the Safari login button."}</tool>"#;
    let run = a.run(&a.mia, &auto, None, &[other, read, session]).await;
    let offered = a.model.offered();
    assert!(offered.contains(&"read_code".to_string()) && offered.contains(&"read_pull_request".to_string()) && !offered.contains(&"start_coding_session".to_string()), "{offered:?}");
    assert_eq!(step(&run, 0).2, "other/repo isn't a repository automations may access");
    // A listed repository passes the gate and goes to the GitHub App (none is installed here).
    assert_eq!(step(&run, 1).2, "no GitHub App installation covers acme/app");
    assert_eq!(step(&run, 2).2, "this automation can only start coding sessions with Read & write code access");
    assert!(a.issue("tng-1")["delegate_id"].is_null());

    // Read & write: start a coding session (delegate to the coding agent with the repo and
    // instructions), only for listed repositories and items in scope.
    let coder = install_coder(&a);
    a.mutate(&a.mia, "automations", &auto, "update", json!({"capabilities": {"code": "write"}})).await.unwrap();
    let bad_repo = r#"<tool name="start_coding_session">{"issue": "TNG-1", "agent": "Coder", "repo": "other/repo", "instructions": "x"}</tool>"#;
    let run = a.run(&a.mia, &auto, None, &[bad_repo, session]).await;
    assert!(a.model.offered().contains(&"start_coding_session".to_string()));
    assert_eq!(step(&run, 0).2, "other/repo isn't a repository automations may access");
    assert_eq!(step(&run, 1).1, "done", "{}", run["actions"]);
    assert_eq!(a.issue("tng-1")["delegate_id"], json!(coder));
    let prompt: String = a
        .store
        .with_conn(|c| c.query_row("SELECT body FROM agent_activities WHERE type = 'prompt' AND session_id IN (SELECT id FROM agent_sessions WHERE issue_id = 'tng-1') ORDER BY created_at DESC LIMIT 1", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(prompt, "Repository: acme/app\n\nFix the Safari login button.");
    // A read-only automation can't start one, whatever its code level.
    a.mutate(&a.mia, "automations", &auto, "update", json!({"access": {"write": false, "teams": null}})).await.unwrap();
    let run = a.run(&a.mia, &auto, None, &[session]).await;
    assert!(!a.model.offered().contains(&"start_coding_session".to_string()));
    assert_eq!(step(&run, 0).1, "failed");

    // Pull request triggers read code: Read by default, and never None.
    let trig = json!({"type": "pull_request", "events": ["opened"], "repos": ["acme/app"]});
    let pr = a.automation(&a.mia, json!({"name": "PR helper", "team_id": a.tng, "trigger": trig})).await;
    assert_eq!(a.auto(&pr)["capabilities"]["code"], "read");
    let e = a.mutate(&a.mia, "automations", &pr, "update", json!({"capabilities": {"code": "none"}})).await.unwrap_err();
    assert_eq!(e, "pull request triggers need code access (Read or Read & write)");
}

// ---- AUTO-40: externally synced threads ------------------------------------------------------------------

#[tokio::test]
async fn writing_to_externally_synced_threads_needs_the_opt_in() {
    let a = app().await;
    // TNG-1's thread is synced with a Slack thread.
    a.store
        .with_conn(|c| c.execute("INSERT INTO chat_threads (id, provider, workspace_id, issue_id, channel, thread_ts, synced, created_at) VALUES ('t1', 'slack', 'T1', 'tng-1', 'C1', '1.0', 1, '2026-12-01')", []))
        .unwrap();
    let auto = a.automation(&a.mia, json!({"name": "Replier", "team_id": a.tng})).await;
    assert_eq!(a.auto(&auto)["capabilities"]["synced_threads"], false);
    let comment = r#"<tool name="add_comment">{"issue": "TNG-1", "body": "Looking into it."}</tool>"#;
    let change = r#"<tool name="update_issue">{"issue": "TNG-1", "priority": 1}</tool>"#;
    let other = r#"<tool name="add_comment">{"issue": "TNG-2", "body": "Not synced anywhere."}</tool>"#;
    let run = a.run(&a.mia, &auto, None, &[comment, change, other]).await;
    assert!(step(&run, 0).2.contains("synced with an outside app"), "{}", run["actions"]);
    assert_eq!(step(&run, 1).1, "failed");
    assert_eq!(step(&run, 2).1, "done");
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM comments WHERE issue_id = 'tng-1'"), 0);
    assert_eq!(a.issue("tng-1")["priority"], json!(0));
    a.mutate(&a.mia, "automations", &auto, "update", json!({"capabilities": {"synced_threads": true}})).await.unwrap();
    let run = a.run(&a.mia, &auto, None, &[comment]).await;
    assert_eq!(step(&run, 0).1, "done", "{}", run["actions"]);
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM comments WHERE issue_id = 'tng-1'"), 1);
}

// ---- AUTO-41: trusted trigger sources ----------------------------------------------------------------------

#[tokio::test]
async fn issues_from_outside_sources_trigger_only_when_trusted() {
    let a = app().await;
    let trig = json!({"type": "event", "entity": "issues", "event": "updated", "conditions": []});
    let auto = a.automation(&a.mia, json!({"name": "Labeler", "team_id": a.tng, "trigger": trig})).await;
    // TNG-2 came in by email from someone outside the workspace (no member filed it).
    a.store.with_conn(|c| c.execute("UPDATE issues SET source = 'email', creator_id = NULL WHERE id = 'tng-2'", [])).unwrap();
    let fire = |p: i64| {
        let a = &a;
        async move {
            a.mutate(&a.owner, "issues", "tng-2", "update", json!({"priority": p})).await.unwrap();
            let started = automations::pump(&a.store, URL).await;
            assert_eq!(started.len(), 1, "the event fires a run");
            a.wait(&started[0]).await
        }
    };
    let run = fire(1).await;
    assert_eq!(run["status"], "failed");
    assert_eq!(run["error"], "This issue came in from Email, which isn't a trusted trigger source. A workspace owner can trust it in Settings › Automations.");
    assert!(steps(&run).is_empty(), "no tool ran");

    // Only workspace owners trust sources; an automation can only pick trusted ones.
    let (s, _) = a.send(&a.adam, "PUT", "/api/automations/settings", Some(json!({"trusted_sources": ["email"]}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let e = a.mutate(&a.mia, "automations", &auto, "update", json!({"capabilities": {"sources": ["email"]}})).await.unwrap_err();
    assert!(e.contains("isn't a trusted trigger source"), "{e}");
    let v = a.ok(&a.owner, "PUT", "/api/automations/settings", json!({"trusted_sources": ["email"]})).await;
    assert_eq!(v["trusted_sources"], json!(["email"]));
    assert_eq!(v["external_sources"].as_array().unwrap().len(), 4);
    let (s, _) = a.send(&a.owner, "PUT", "/api/automations/settings", Some(json!({"trusted_sources": ["carrier-pigeon"]}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Trusted by the workspace but not enabled on this automation: still refused.
    let run = fire(2).await;
    assert!(run["error"].as_str().unwrap().contains("which this automation doesn't accept"), "{run}");
    a.mutate(&a.mia, "automations", &auto, "update", json!({"capabilities": {"sources": ["email"]}})).await.unwrap();
    let run = fire(3).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    // Slack stays untrusted; an issue a member filed by email is theirs, not outside.
    a.store.with_conn(|c| c.execute("UPDATE issues SET source = 'slack' WHERE id = 'tng-2'", [])).unwrap();
    assert!(fire(4).await["error"].as_str().unwrap().contains("Slack"));
    a.store.with_conn(|c| c.execute("UPDATE issues SET source = 'slack', creator_id = ?1 WHERE id = 'tng-2'", [&a.tom])).unwrap();
    assert_eq!(fire(1).await["status"], "succeeded");
}

// ---- AUTO-42: writes confined to the triggering item ----------------------------------------------------------

#[tokio::test]
async fn writes_stay_on_the_triggering_item_unless_allowed() {
    let a = app().await;
    let trig = json!({"type": "event", "entity": "issues", "event": "updated", "conditions": []});
    let auto = a.automation(&a.mia, json!({"name": "Tidy", "team_id": a.tng, "trigger": trig, "capabilities": {"outside_trigger": false}})).await;
    assert_eq!(a.auto(&auto)["capabilities"]["outside_trigger"], false);
    for c in [
        r#"<tool name="update_issue">{"issue": "TNG-2", "priority": 1}</tool>"#,
        r#"<tool name="create_issue">{"team": "TNG", "title": "Follow-up"}</tool>"#,
        r#"<tool name="add_comment">{"issue": "TNG-1", "body": "Tidied."}</tool>"#,
    ] {
        a.model.push(c);
    }
    a.model.push("Finished.");
    a.mutate(&a.owner, "issues", "tng-1", "update", json!({"priority": 3})).await.unwrap();
    let started = automations::pump(&a.store, URL).await;
    let run = a.wait(&started[0]).await;
    assert_eq!(step(&run, 0).2, "this automation may only change the item that started this run");
    assert_eq!(step(&run, 1).1, "failed");
    assert_eq!(step(&run, 2).1, "done", "{}", run["actions"]);
    assert_eq!(a.issue("tng-2")["priority"], json!(0));
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM issues WHERE title = 'Follow-up'"), 0);
    // A manual run on an item is confined the same way.
    let run = a.run(&a.mia, &auto, Some("TNG-1"), &[r#"<tool name="update_issue">{"issue": "TNG-2", "priority": 2}</tool>"#]).await;
    assert_eq!(step(&run, 0).1, "failed");
    // Allowed: anything in its team scope.
    a.mutate(&a.mia, "automations", &auto, "update", json!({"capabilities": {"outside_trigger": true}})).await.unwrap();
    let run = a.run(&a.mia, &auto, Some("TNG-1"), &[r#"<tool name="update_issue">{"issue": "TNG-2", "priority": 2}</tool>"#]).await;
    assert_eq!(step(&run, 0).1, "done");
    assert_eq!(a.issue("tng-2")["priority"], json!(2));
    // Scheduled runs have no triggering item: the setting doesn't apply.
    let daily = a.automation(&a.mia, json!({"name": "Daily", "team_id": a.tng, "capabilities": {"outside_trigger": false}})).await;
    a.model.push(r#"<tool name="create_issue">{"team": "TNG", "title": "From the schedule"}</tool>"#);
    a.model.push("Finished.");
    a.store.set_now(Some(T0 + 21 * 3_600_000));
    let started = automations::pump(&a.store, URL).await;
    assert_eq!(started.len(), 1);
    let run = a.wait(&started[0]).await;
    assert_eq!(run["automation_id"], json!(daily));
    assert_eq!(step(&run, 0).1, "done", "{}", run["actions"]);
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM issues WHERE title = 'From the schedule'"), 1);
}

// ---- AUTO-49: admin-capable automations ------------------------------------------------------------------------

#[tokio::test]
async fn only_admins_give_automations_workspace_administration() {
    let a = app().await;
    let e = a.mutate(&a.mia, "automations", "x", "create", json!({"name": "Sneaky", "capabilities": {"admin": true}})).await.unwrap_err();
    assert!(e.contains("only workspace admins can give an automation workspace administration"), "{e}");
    let auto = a.automation(&a.adam, json!({"name": "Reactivator", "capabilities": {"admin": true}, "instructions": "Reactivate Tom."})).await;
    a.ok(&a.adam, "PATCH", &format!("/api/users/{}", a.tom), json!({"active": false})).await;

    let run = a.run(&a.adam, &auto, None, &[r#"<tool name="list_suspended_users">{}</tool>"#, r#"<tool name="reactivate_user">{"user": "tom@example.com"}</tool>"#]).await;
    let offered = a.model.offered();
    assert!(offered.contains(&"list_suspended_users".to_string()) && offered.contains(&"reactivate_user".to_string()), "{offered:?}");
    assert_eq!(step(&run, 0).1, "done", "{}", run["actions"]);
    assert_eq!(step(&run, 1).1, "done", "{}", run["actions"]);
    let bodies = a.model.bodies();
    assert!(bodies.iter().any(|b| b.to_string().contains("tom@example.com")), "the suspended list went to the model");
    assert_eq!(a.sql_count(&format!("SELECT active FROM users WHERE id = '{}'", a.tom)), 1, "Tom is active again");
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM audit_events WHERE type = 'member.reactivated'"), 1);

    // Members can't change what it does (they would become the owner it runs as)...
    let e = a.mutate(&a.mia, "automations", &auto, "update", json!({"instructions": "Reactivate everyone."})).await.unwrap_err();
    assert!(e.contains("only workspace admins"), "{e}");
    // ...but can still rename it.
    a.mutate(&a.mia, "automations", &auto, "update", json!({"name": "Reactivator (renamed)"})).await.unwrap();

    // Without the capability the tools aren't there and calls are refused.
    let plain = a.automation(&a.adam, json!({"name": "Plain"})).await;
    a.ok(&a.adam, "PATCH", &format!("/api/users/{}", a.tom), json!({"active": false})).await;
    let run = a.run(&a.adam, &plain, None, &[r#"<tool name="reactivate_user">{"user": "tom@example.com"}</tool>"#]).await;
    assert!(!a.model.offered().contains(&"reactivate_user".to_string()));
    assert_eq!(step(&run, 0).2, "this automation has no workspace administration access");
    assert_eq!(a.sql_count(&format!("SELECT active FROM users WHERE id = '{}'", a.tom)), 0);
    // An owner who is no longer an admin loses the tools at run time.
    a.ok(&a.owner, "PATCH", &format!("/api/users/{}", a.adam), json!({"role": "member"})).await;
    let run = a.run(&a.owner, &auto, None, &[r#"<tool name="reactivate_user">{"user": "tom@example.com"}</tool>"#]).await;
    assert_eq!(step(&run, 0).2, "workspace administration needs the automation's owner to be a workspace admin", "{}", run["actions"]);
    assert_eq!(a.sql_count(&format!("SELECT active FROM users WHERE id = '{}'", a.tom)), 0);
}

/// A throwaway RSA key for the GitHub App (made with openssl, never kept in the repository).
fn app_key() -> String {
    for args in [&["genrsa", "-traditional", "2048"][..], &["genrsa", "2048"][..]] {
        if let Ok(out) = std::process::Command::new("openssl").args(args).stderr(std::process::Stdio::null()).output()
            && out.status.success()
        {
            return String::from_utf8(out.stdout).unwrap();
        }
    }
    panic!("this test needs openssl to make a test key")
}

/// AUTO-38 read-only: a run with Read code access reads a real file and a pull request diff
/// through the GitHub App installation, only for listed repositories.
#[tokio::test]
async fn read_only_code_access_reads_files_and_diffs_through_the_github_app() {
    let a = app().await;
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
    let s = seen.clone();
    let github = Router::new().fallback(move |uri: axum::http::Uri| {
        let s = s.clone();
        async move {
            let path = uri.path().to_string();
            s.lock().unwrap().push(uri.to_string());
            if path.ends_with("/access_tokens") {
                return (StatusCode::CREATED, json!({"token": "ghs_inst_7", "expires_at": "2099-01-01T00:00:00Z"}).to_string());
            }
            if path == "/repos/acme/app/contents/src/main.rs" {
                return (StatusCode::OK, "fn main() { println!(\"hello from acme\"); }\n".to_string());
            }
            if path == "/repos/acme/app/pulls/12" {
                return (StatusCode::OK, "diff --git a/src/main.rs b/src/main.rs\n+fn resume_after_sleep() {}\n".to_string());
            }
            (StatusCode::NOT_FOUND, json!({"message": "Not Found"}).to_string())
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, github).await.unwrap() });
    a.ok(&a.owner, "PUT", "/api/github/hosts", json!({"kind": "github", "app_id": "4242", "app_slug": "tangent-app", "private_key": app_key(), "webhook_secret": "whsec-x", "api_url": api})).await;
    a.store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO github_installations (id, installation_id, account_login, account_type, repository_selection, repositories, created_at, updated_at, host) VALUES ('gi1', 7, 'acme', 'Organization', 'selected', ?1, '2026-12-01', '2026-12-01', 'github.com')",
                [json!([{"full_name": "acme/app", "private": true}, {"full_name": "acme/secret", "private": true}]).to_string()],
            )
        })
        .unwrap();
    a.ok(&a.adam, "PUT", "/api/automations/settings", json!({"code_repos": ["acme/app"]})).await;
    let auto = a.automation(&a.mia, json!({"name": "Code reader", "team_id": a.tng, "capabilities": {"code": "read"}})).await;
    let run = a
        .run(
            &a.mia,
            &auto,
            None,
            &[
                r#"<tool name="read_code">{"repo": "acme/app", "path": "src/main.rs", "ref": "main"}</tool>"#,
                r#"<tool name="read_pull_request">{"repo": "acme/app", "number": 12}</tool>"#,
                r#"<tool name="read_code">{"repo": "acme/secret", "path": "keys.txt"}</tool>"#,
            ],
        )
        .await;
    assert_eq!(step(&run, 0).1, "done", "{}", run["actions"]);
    assert_eq!(step(&run, 1).1, "done", "{}", run["actions"]);
    assert_eq!(step(&run, 2).2, "acme/secret isn't a repository automations may access", "installed, but not on the list");
    let last = a.model.bodies().pop().unwrap().to_string();
    assert!(last.contains("hello from acme") && last.contains("resume_after_sleep"), "the file and the diff went back to the model");
    let calls = seen.lock().unwrap().clone();
    assert!(calls.iter().any(|c| c == "/repos/acme/app/contents/src/main.rs?ref=main"), "{calls:?}");
    assert!(!calls.iter().any(|c| c.contains("acme/secret")), "nothing was fetched from a repository off the list");
}

// ---- wave 18 fixes -----------------------------------------------------------------------------------

/// AUTO-35: an item outside the automation's team scope never starts a run, so nothing about it
/// reaches the model. A workspace automation on "All public teams" ignores a private team's
/// issue even though its owner sees it.
#[tokio::test]
async fn items_outside_the_team_scope_never_start_a_run() {
    let a = app().await;
    let trig = json!({"type": "event", "entity": "issues", "event": "updated", "conditions": []});
    let ws = a.automation(&a.owner, json!({"name": "Workspace watcher", "trigger": trig})).await;
    a.mutate(&a.owner, "issues", "sec-1", "update", json!({"priority": 2})).await.unwrap();
    let started = automations::pump(&a.store, URL).await;
    assert!(started.is_empty(), "SEC is private: outside All public teams");
    assert_eq!(a.sql_count(&format!("SELECT COUNT(*) FROM automation_runs WHERE automation_id = '{ws}'")), 0);
    a.model.push("Finished.");
    a.mutate(&a.owner, "issues", "tng-1", "update", json!({"priority": 2})).await.unwrap();
    let started = automations::pump(&a.store, URL).await;
    assert_eq!(started.len(), 1, "TNG is public");
    assert_eq!(a.wait(&started[0]).await["status"], "succeeded");
    assert!(!a.model.bodies().iter().any(|b| b.to_string().contains("Rotate the signing keys")), "the private issue never reached the model");
    // Selected teams: [SEC] fires for SEC and not for TNG.
    a.mutate(&a.owner, "automations", &ws, "update", json!({"access": {"write": true, "teams": [a.sec]}})).await.unwrap();
    a.mutate(&a.owner, "issues", "tng-2", "update", json!({"priority": 3})).await.unwrap();
    assert!(automations::pump(&a.store, URL).await.is_empty());
    a.model.push("Finished.");
    a.mutate(&a.owner, "issues", "sec-1", "update", json!({"priority": 3})).await.unwrap();
    let started = automations::pump(&a.store, URL).await;
    assert_eq!(started.len(), 1);
    a.wait(&started[0]).await;
}

/// AUTO-07 with AUTO-34..49: a duplicate keeps its capabilities and who may edit it.
/// Only workspace administration stays with admins.
#[tokio::test]
async fn duplicates_keep_capabilities_and_editors() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Researcher", "team_id": a.tng, "editors": "owner", "capabilities": {"reasoning": "high", "web": true, "outside_trigger": false}})).await;
    let copy = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/duplicate"), json!({})).await;
    let copy = a.auto(copy["id"].as_str().unwrap());
    assert_eq!(copy["editors"], "owner", "{copy}");
    assert_eq!((copy["capabilities"]["reasoning"].clone(), copy["capabilities"]["web"].clone(), copy["capabilities"]["outside_trigger"].clone()), (json!("high"), json!(true), json!(false)), "{copy}");
    assert_eq!(copy["owner_id"], json!(a.mia));
    // An admin's copy of an admin-capable automation keeps the capability; a member's doesn't.
    let admin = a.automation(&a.adam, json!({"name": "Reactivator", "capabilities": {"admin": true}})).await;
    let c = a.ok(&a.adam, "POST", &format!("/api/automations/{admin}/duplicate"), json!({})).await;
    assert_eq!(a.auto(c["id"].as_str().unwrap())["capabilities"]["admin"], true);
    let c = a.ok(&a.mia, "POST", &format!("/api/automations/{admin}/duplicate"), json!({})).await;
    assert_eq!(a.auto(c["id"].as_str().unwrap())["capabilities"]["admin"], false, "members can't give workspace administration");
}

/// AUTO-34: only the owner, admins and (for a team automation) the team's owners change who can
/// edit an automation, so an editor of an "everyone" automation can't lock the others out.
#[tokio::test]
async fn only_owners_and_admins_change_who_can_edit() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Triage notes", "team_id": a.tng})).await;
    let e = a.mutate(&a.tom, "automations", &auto, "update", json!({"editors": "owner"})).await.unwrap_err();
    assert_eq!(e, "only the automation's owner, workspace admins and this team's owners can change who can edit it");
    assert_eq!(a.auto(&auto)["editors"], "everyone");
    a.mutate(&a.tom, "automations", &auto, "update", json!({"name": "Tom's name"})).await.unwrap();
    a.mutate(&a.owner, "automations", &auto, "update", json!({"editors": "admins"})).await.unwrap();
    a.mutate(&a.adam, "automations", &auto, "update", json!({"editors": "everyone"})).await.unwrap();
    a.mutate(&a.mia, "automations", &auto, "update", json!({"editors": "owner"})).await.unwrap();
    assert_eq!(a.auto(&auto)["editors"], "owner");
    // Sending the same value back is no change.
    a.mutate(&a.mia, "automations", &auto, "update", json!({"editors": "owner", "name": "Same"})).await.unwrap();
}

/// A run whose read access can't be worked out fails instead of reading with the owner's full
/// access. The forced error: a sub-team row whose `private` flag isn't readable, which only the
/// team-scope walk reads.
#[tokio::test]
async fn a_run_fails_closed_when_its_access_cant_be_read() {
    let a = app().await;
    let red = uuid::Uuid::new_v4().to_string();
    a.mutate(&a.owner, "teams", &red, "create", json!({"key": "RED", "name": "Red team", "parent_team_id": a.sec})).await.unwrap();
    let auto = a.automation(&a.owner, json!({"name": "Security sweep", "team_id": a.sec})).await;
    a.store.with_conn(|c| c.execute(&format!("UPDATE teams SET private = X'00' WHERE id = '{red}'"), [])).unwrap();
    // TNG-1 is outside a private team's scope: with the owner's full access the run would read it.
    let run = a.run(&a.owner, &auto, None, &[r#"<tool name="get_issue">{"issue": "TNG-1"}</tool>"#]).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert!(run["error"].as_str().unwrap_or_default().starts_with("Couldn't work out what this automation may read"), "{run}");
    assert!(run["actions"].as_array().is_none_or(|s| s.is_empty()), "no tool ran: {run}");
    assert!(!a.model.bodies().iter().any(|b| b.to_string().contains("Login button is broken on Safari")), "TNG-1 never reached the model");
}

/// AUTO-35 with sub-teams: a private team's automation reaches its own team and the sub-teams its
/// members may find (restricted), not a sub-team kept private.
#[tokio::test]
async fn a_private_teams_default_scope_takes_in_its_restricted_sub_teams() {
    let a = app().await;
    let red = uuid::Uuid::new_v4().to_string();
    let blu = uuid::Uuid::new_v4().to_string();
    a.mutate(&a.owner, "teams", &red, "create", json!({"key": "RED", "name": "Red team", "parent_team_id": a.sec})).await.unwrap();
    a.mutate(&a.owner, "teams", &blu, "create", json!({"key": "BLU", "name": "Blue team", "parent_team_id": a.sec, "subteam_access": "private"})).await.unwrap();
    for (id, team) in [("red-1", &red), ("blu-1", &blu)] {
        a.mutate(&a.owner, "issues", id, "create", json!({"team_id": team, "title": "Probe"})).await.unwrap();
    }
    let auto = a.automation(&a.owner, json!({"name": "Security sweep", "team_id": a.sec})).await;
    let run = a
        .run(
            &a.owner,
            &auto,
            None,
            &[r#"<tool name="update_issue">{"issue": "RED-1", "priority": 2}</tool>"#, r#"<tool name="update_issue">{"issue": "BLU-1", "priority": 2}</tool>"#],
        )
        .await;
    assert_eq!(step(&run, 0).1, "done", "{}", run["actions"]);
    assert_eq!(step(&run, 1).1, "failed", "{}", run["actions"]);
    assert_eq!(a.issue("red-1")["priority"], json!(2));
    assert_eq!(a.issue("blu-1")["priority"], json!(0));
}

/// Run steps read as words, not tool names.
#[tokio::test]
async fn capability_steps_have_readable_labels() {
    let a = app().await;
    let auto = a.automation(&a.adam, json!({"name": "Reactivator", "capabilities": {"admin": true}})).await;
    a.ok(&a.adam, "PATCH", &format!("/api/users/{}", a.tom), json!({"active": false})).await;
    let run = a.run(&a.adam, &auto, None, &[r#"<tool name="list_suspended_users">{}</tool>"#, r#"<tool name="reactivate_user">{"user": "tom@example.com"}</tool>"#]).await;
    let labels: Vec<String> = run["actions"].as_array().unwrap().iter().map(|s| s["label"].as_str().unwrap_or_default().to_string()).collect();
    assert_eq!(labels, vec!["Looking up suspended people".to_string(), "Reactivating tom@example.com".to_string()], "{}", run["actions"]);
    // And what changed reads as words too, not "changed record reactivate_user".
    assert_eq!(run["summary"]["changed"], json!([{"action": "reactivated", "kind": "person", "label": "Tom Member", "dry": false}]), "{}", run["summary"]);
}
