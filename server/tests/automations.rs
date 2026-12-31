//! Automations (AUTO-01, 02, 06, 11, 12, 13, 16, 26, 29, 30, 31, 32, 33, 44, 45, 48; MEM-12;
//! GIT-32): triggers, runs, lifecycle, limits and permissions, against a scripted mock model
//! speaking the Anthropic Messages shape and an injected clock. No test calls a real model.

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
use tangent_server::{Store, automations, router_full, seed};
use tower::ServiceExt;

/// 2026-12-08 12:00 UTC, a Tuesday.
const T0: i64 = 1_796_731_200_000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
const URL: &str = "http://tangent.test";

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}
/// One request the mock model saw.
#[derive(Clone, Debug)]
struct Seen {
    system: String,
    messages: Vec<Value>,
}

impl Seen {
    /// Every text the requests' messages carried, joined.
    fn text(&self) -> String {
        self.messages
            .iter()
            .map(|m| match &m["content"] {
                Value::String(s) => s.clone(),
                Value::Array(blocks) => blocks.iter().map(|b| b["text"].as_str().or(b["content"].as_str()).unwrap_or_default().to_string()).collect::<Vec<_>>().join("\n"),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A model that answers from a script, in order: (delay in ms, reply). When the script runs out
/// it answers "Done.". A reply made only of `<tool name="…">{…}</tool>` lines comes back as
/// native `tool_use` blocks.
struct Model {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    script: Arc<Mutex<VecDeque<(u64, String)>>>,
}

impl Model {
    fn push(&self, delay: u64, text: &str) {
        self.script.lock().unwrap().push_back((delay, text.to_string()));
    }
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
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
            let input: Value = if c[2].trim().is_empty() { json!({}) } else { serde_json::from_str(&c[2]).unwrap_or(json!("bad")) };
            Some(json!({"type": "tool_use", "id": format!("toolu_{n}_{i}"), "name": &c[1], "input": input}))
        })
        .collect();
    (!lines.is_empty() && blocks.len() == lines.len()).then_some(blocks)
}

async fn model() -> Model {
    let seen = Arc::new(Mutex::new(vec![]));
    let script: Arc<Mutex<VecDeque<(u64, String)>>> = Arc::new(Mutex::new(VecDeque::new()));
    let (s, sc) = (seen.clone(), script.clone());
    let app = Router::new().fallback(move |body: String| {
        let (s, sc) = (s.clone(), sc.clone());
        async move {
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let messages = body["messages"].as_array().cloned().unwrap_or_default();
            let system = body["system"].as_str().unwrap_or_default().to_string();
            let tools = body["tools"].as_array().is_some_and(|t| !t.is_empty());
            let n = {
                let mut seen = s.lock().unwrap();
                seen.push(Seen { system, messages });
                seen.len()
            };
            let (delay, text) = sc.lock().unwrap().pop_front().unwrap_or((0, "Done.".into()));
            tokio::time::sleep(Duration::from_millis(delay)).await;
            let content = match as_tool_use(&text, n).filter(|_| tools) {
                Some(blocks) => json!(blocks),
                None => json!([{"type": "text", "text": text}]),
            };
            (StatusCode::OK, axum::Json(json!({"content": content, "usage": {"input_tokens": 1000, "output_tokens": 200}})))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { base: format!("http://{addr}"), seen, script }
}

/// Olga the owner (and TNG's team owner, having made it), Adam an admin, Mia a member of TNG,
/// Gus a guest of TNG and Pia, the only member of the private team SEC. The workspace runs on
/// the mock model and automations are switched on unless a test says otherwise.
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

async fn app_with(enabled: bool) -> App {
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
    for (team, user) in [(&tng, &mia), (&tng, &gus), (&sec, &pia)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    store.mutate(&owner, None, &[m("issues", "tng-1", "create", json!({"team_id": tng, "title": "Login button is broken on Safari"}))]).unwrap();
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &adam, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let config = AuthConfig::new(Some("https://tangent.example".into()), URL, mailer);
    let router = router_full(store.clone(), Config::new(URL), config);
    let model = model().await;
    let a = App { router, store, owner, adam, mia, gus, pia, tng, sec, tok, model };
    a.ok(&a.owner, "POST", "/api/ai/providers", json!({"kind": "anthropic", "api_key": "sk-test", "base_url": a.model.base})).await;
    if enabled {
        a.ok(&a.owner, "PUT", "/api/automations/settings", json!({"enabled": true})).await;
    }
    // The engine's first pass starts its cursors at the end of the log.
    a.pump().await;
    a
}

async fn app() -> App {
    app_with(true).await
}

impl App {
    async fn send_raw(&self, method: &str, path: &str, auth: Option<&str>, extra: &[(&str, &str)], body: String) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let auth = format!("Bearer {}", self.tok[user]);
        self.send_raw(method, path, Some(&auth), &[], body.map(|b| b.to_string()).unwrap_or_default()).await
    }

    async fn ok(&self, user: &str, method: &str, path: &str, body: Value) -> Value {
        let (s, v) = self.send(user, method, path, Some(body)).await;
        assert!(s.is_success(), "{method} {path} -> {s}: {v}");
        v
    }

    /// One mutation through `/api/mutate`, as `user`: Ok, or the refusal's message.
    async fn mutate(&self, user: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        let body = json!({"client_id": "test", "mutations": [{"mutation_id": "m1", "entity": entity, "id": id, "kind": kind, "data": data}]});
        let (s, v) = self.send(user, "POST", "/api/mutate", Some(body)).await;
        if s.is_success() { Ok(()) } else { Err(v["error"]["message"].as_str().unwrap_or_default().to_string()) }
    }

    /// Create a published, switched-on automation; returns its id.
    async fn automation(&self, user: &str, data: Value) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let mut d = json!({"name": "Automation", "instructions": "Do the thing.", "draft": false, "enabled": true});
        for (k, v) in data.as_object().unwrap() {
            d[k] = v.clone();
        }
        self.mutate(user, "automations", &id, "create", d).await.unwrap();
        id
    }

    async fn pump(&self) -> Vec<String> {
        automations::pump(&self.store, URL).await
    }

    fn row(&self, entity: &tangent_server::schema::Entity, id: &str) -> Value {
        self.store.with_conn(|c| tangent_server::store::read_row(c, entity, id)).unwrap().unwrap_or(Value::Null)
    }

    fn auto(&self, id: &str) -> Value {
        self.row(&automations::AUTOMATIONS, id)
    }

    fn runs(&self, automation: &str) -> Vec<Value> {
        let ids: Vec<String> = self.store.with_conn(|c| {
            c.prepare("SELECT id FROM automation_runs WHERE automation_id = ?1 ORDER BY created_at, rowid").unwrap().query_map([automation], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
        });
        ids.iter().map(|i| self.row(&automations::AUTOMATION_RUNS, i)).collect()
    }

    /// Wait for a run to finish (or block).
    async fn wait(&self, run: &str) -> Value {
        for _ in 0..400 {
            let r = self.row(&automations::AUTOMATION_RUNS, run);
            if !matches!(r["status"].as_str(), Some("queued" | "running")) {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("run {run} never finished: {}", self.row(&automations::AUTOMATION_RUNS, run));
    }

    async fn wait_all(&self, runs: &[String]) -> Vec<Value> {
        let mut out = vec![];
        for r in runs {
            out.push(self.wait(r).await);
        }
        out
    }

    fn state(&self, team: &str, kind: &str) -> String {
        self.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 ORDER BY position LIMIT 1", [team, kind], |r| r.get(0))).unwrap()
    }

    fn sql_count(&self, sql: &str) -> i64 {
        self.store.with_conn(|c| c.query_row(sql, [], |r| r.get(0))).unwrap()
    }
}

fn schedule(freq: &str, start: &str, time: &str, tz: &str, weekdays: &[u8]) -> Value {
    json!({"type": "schedule", "schedule": {"frequency": freq, "interval": 1, "start_date": start, "time": time, "timezone": tz, "weekdays": weekdays}})
}

// ---- AUTO-01, AUTO-11: schedules run on time as their owner --------------------------------------

#[tokio::test]
async fn scheduled_automations_run_on_time_as_their_owner() {
    let a = app().await;
    // No first run in the past (AUTO-11).
    let past = a.mutate(&a.mia, "automations", "p", "create", json!({"name": "Old", "trigger": schedule("daily", "2026-12-07", "09:00", "UTC", &[])})).await;
    assert!(past.unwrap_err().contains("can't be in the past"));
    // Weekly on Tuesday and Thursday at 09:00 in Zurich: Tuesday's slot passed (12:00 UTC), so Thursday.
    let weekly = a.automation(&a.mia, json!({"name": "Standup notes", "trigger": schedule("weekly", "2026-12-08", "09:00", "Europe/Zurich", &[4, 2])})).await;
    assert_eq!(a.auto(&weekly)["next_run_at"], "2026-12-10T08:00:00.000Z");
    assert_eq!(a.auto(&weekly)["trigger"]["schedule"]["weekdays"], json!([2, 4]));
    let daily = a
        .automation(&a.mia, json!({"name": "Daily digest", "instructions": "Post a digest of yesterday's bugs.", "trigger": schedule("daily", "2026-12-08", "13:00", "UTC", &[])}))
        .await;
    let row = a.auto(&daily);
    assert_eq!((row["next_run_at"].as_str(), row["owner_id"].as_str(), row["draft"].as_bool()), (Some("2026-12-08T13:00:00.000Z"), Some(a.mia.as_str()), Some(false)));

    // Not due yet: nothing runs.
    a.store.set_now(Some(T0 + HOUR - 60_000));
    assert!(a.pump().await.is_empty());
    // Due: one run, as Mia, through the gateway under feature "automation".
    a.model.push(0, "Nothing new today.");
    a.store.set_now(Some(T0 + HOUR));
    let started = a.pump().await;
    assert_eq!(started.len(), 1);
    let run = a.wait(&started[0]).await;
    assert_eq!((run["status"].as_str(), run["trigger_kind"].as_str(), run["outcome"].as_str()), (Some("succeeded"), Some("schedule"), Some("Nothing new today.")));
    assert_eq!(run["trigger"]["schedule"], "Every day at 13:00 (UTC), from 2026-12-08");
    let seen = a.model.seen();
    let prompt = seen.last().unwrap().text();
    assert!(prompt.contains("## Instructions\nPost a digest of yesterday's bugs."), "{prompt}");
    assert!(prompt.contains("## Why this run started\nScheduled run"), "{prompt}");
    assert!(seen.last().unwrap().system.contains("You work for Mia Member"));
    let (feature, user, aid): (String, String, String) =
        a.store.with_conn(|c| c.query_row("SELECT feature, user_id, automation_id FROM ai_usage ORDER BY created_ms DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))).unwrap();
    assert_eq!((feature.as_str(), user.as_str(), aid.as_str()), ("automation", a.mia.as_str(), daily.as_str()));
    // The next slot is tomorrow; a second pass at the same time starts nothing.
    let row = a.auto(&daily);
    assert_eq!((row["next_run_at"].as_str(), row["run_count"].as_i64()), (Some("2026-12-09T13:00:00.000Z"), Some(1)));
    assert!(a.pump().await.is_empty());
    // Missed slots are not caught up: on Friday the daily runs once (not three times) and the
    // weekly once for Thursday; each next slot is after now.
    a.store.set_now(Some(T0 + 3 * DAY + HOUR));
    let started = a.pump().await;
    assert_eq!(started.len(), 2, "{started:?}");
    a.wait_all(&started).await;
    assert_eq!((a.runs(&daily).len(), a.runs(&weekly).len()), (2, 1));
    assert_eq!(a.auto(&daily)["next_run_at"], "2026-12-12T13:00:00.000Z");
    assert_eq!(a.auto(&weekly)["next_run_at"], "2026-12-15T08:00:00.000Z");
}

// ---- AUTO-12: work item events, up to eight conditions, once on starting to match ----------------

#[tokio::test]
async fn work_item_events_fire_on_matching_items_and_once_on_starting_to_match() {
    let a = app().await;
    let bug = "label-bug";
    a.mutate(&a.mia, "labels", bug, "create", json!({"team_id": a.tng, "name": "Bug", "color": "#f00"})).await.unwrap();
    let nine: Vec<Value> = (0..9).map(|_| json!({"field": "priority", "op": "is", "value": 1})).collect();
    let err = a
        .mutate(&a.mia, "automations", "x", "create", json!({"name": "Too many", "trigger": {"type": "event", "entity": "issues", "event": "created", "conditions": nine}}))
        .await
        .unwrap_err();
    assert!(err.contains("at most 8 conditions"), "{err}");

    let created = a
        .automation(&a.mia, json!({"name": "New bugs", "team_id": a.tng, "trigger": {"type": "event", "entity": "issues", "event": "created", "conditions": [{"field": "label", "op": "includes", "value": [bug]}]}}))
        .await;
    let urgent = a.automation(&a.mia, json!({"name": "Urgent", "trigger": {"type": "event", "entity": "issues", "event": "matches", "conditions": [{"field": "priority", "op": "is", "value": 1}]}})).await;
    let commented = a.automation(&a.mia, json!({"name": "Comments", "team_id": a.tng, "trigger": {"type": "event", "entity": "issues", "event": "commented"}})).await;
    let started = a.automation(&a.mia, json!({"name": "Projects started", "trigger": {"type": "event", "entity": "projects", "event": "updated", "conditions": [{"field": "status", "op": "is", "value": "started"}]}})).await;

    // Created without the label: nothing. With it: a run about that issue.
    a.mutate(&a.mia, "issues", "i2", "create", json!({"team_id": a.tng, "title": "Typo on the about page"})).await.unwrap();
    a.mutate(&a.mia, "issues", "i3", "create", json!({"team_id": a.tng, "title": "Crash on launch", "label_ids": [bug]})).await.unwrap();
    let fired = a.pump().await;
    a.wait_all(&fired).await;
    let runs = a.runs(&created);
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0]["trigger"]["label"].as_str(), runs[0]["trigger"]["item"].as_str(), runs[0]["target_id"].as_str()), (Some("Issue created"), Some("TNG-3 Crash on launch"), Some("i3")));
    assert!(a.model.seen().iter().any(|s| s.text().contains("The issue: TNG-3 “Crash on launch”")));

    // "Starts matching": once when priority becomes urgent, not again while it stays urgent, and
    // again after it stopped matching and matches anew.
    for (data, _why) in [
        (json!({"priority": 1}), "starts matching"),
        (json!({"title": "Typo on the about page (urgent)"}), "still matches"),
        (json!({"priority": 2}), "stops matching"),
        (json!({"priority": 1}), "matches again"),
    ] {
        a.mutate(&a.mia, "issues", "i2", "update", data).await.unwrap();
        let fired = a.pump().await;
        a.wait_all(&fired).await;
    }
    let runs = a.runs(&urgent);
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(runs.iter().all(|r| r["trigger"]["label"] == "Issue started matching" && r["target_id"] == "i2"));
    // An issue Mia can't see never runs her automation.
    a.store.mutate(&a.pia, None, &[m("issues", "s1", "create", json!({"team_id": a.sec, "title": "Secret", "priority": 1}))]).unwrap();
    let fired = a.pump().await;
    a.wait_all(&fired).await;
    assert_eq!(a.runs(&urgent).len(), 2);

    // A comment: the comment goes along.
    a.mutate(&a.mia, "comments", "c1", "create", json!({"issue_id": "tng-1", "body": "Still broken on 17.2"})).await.unwrap();
    let fired = a.pump().await;
    a.wait_all(&fired).await;
    let runs = a.runs(&commented);
    assert_eq!((runs.len(), runs[0]["trigger"]["comment"].as_str()), (1, Some("Still broken on 17.2")));

    // Projects: an update that leaves it started fires an "updated" trigger.
    a.mutate(&a.mia, "projects", "p1", "create", json!({"name": "Sync", "team_ids": [a.tng]})).await.unwrap();
    a.mutate(&a.mia, "projects", "p1", "update", json!({"status": "started"})).await.unwrap();
    let fired = a.pump().await;
    a.wait_all(&fired).await;
    let runs = a.runs(&started);
    assert_eq!((runs.len(), runs[0]["trigger"]["item"].as_str()), (1, Some("Sync")));
    // Writes by automations never trigger automations (no loops).
    a.store.mutate(&a.mia, Some(automations::CLIENT), &[m("issues", "i9", "create", json!({"team_id": a.tng, "title": "From a run", "label_ids": [bug]}))]).unwrap();
    assert!(a.pump().await.is_empty());
}

// ---- AUTO-13: triage -----------------------------------------------------------------------------

/// Saying which of a person's own agents works on an issue sets nothing off (agent_delegate.rs).
#[tokio::test]
async fn delegating_to_ones_own_agent_runs_no_automation() {
    let a = app().await;
    a.mutate(&a.mia, "issues", "quiet", "create", json!({"team_id": a.tng, "title": "Quiet"})).await.unwrap();
    let watch = a.automation(&a.mia, json!({"name": "Any change", "team_id": a.tng, "trigger": {"type": "event", "entity": "issues", "event": "updated"}})).await;
    a.store
        .with_conn(|c| c.execute("INSERT INTO agent_identities (id, owner_id, name, color, introduced, created_at, updated_at) VALUES ('harbor', ?1, 'Harbor', '#7BC47F', 1, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')", [&a.mia]))
        .unwrap();
    for (data, runs) in [(json!({"delegate_agent_id": "harbor"}), 0), (json!({"delegate_agent_id": null}), 0), (json!({"delegate_agent_id": "harbor", "title": "Loud"}), 1)] {
        a.mutate(&a.mia, "issues", "quiet", "update", data).await.unwrap();
        let fired = a.pump().await;
        a.wait_all(&fired).await;
        assert_eq!(a.runs(&watch).len(), runs);
    }
}

#[tokio::test]
async fn triage_automations_fire_when_matching_issues_land_in_triage() {
    let a = app().await;
    let err = a.mutate(&a.mia, "automations", "w", "create", json!({"name": "Workspace triage", "trigger": {"type": "triage"}})).await.unwrap_err();
    assert!(err.contains("belong to a team"), "{err}");
    let auto = a.automation(&a.mia, json!({"name": "Guest reports", "team_id": a.tng, "trigger": {"type": "triage", "conditions": [{"field": "creator", "op": "is", "value": a.gus}]}})).await;
    let (triage, backlog) = (a.state(&a.tng, "triage"), a.state(&a.tng, "backlog"));
    a.mutate(&a.gus, "issues", "g1", "create", json!({"team_id": a.tng, "title": "Export is slow", "state_id": triage})).await.unwrap();
    a.mutate(&a.mia, "issues", "m1", "create", json!({"team_id": a.tng, "title": "Mine", "state_id": triage})).await.unwrap();
    let fired = a.pump().await;
    a.wait_all(&fired).await;
    let runs = a.runs(&auto);
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0]["trigger"]["label"].as_str(), runs[0]["trigger_kind"].as_str(), runs[0]["target_id"].as_str()), (Some("Issue entered triage"), Some("triage"), Some("g1")));
    // Edits while it sits in triage: nothing. Out and back in: once more.
    for data in [json!({"title": "Export is very slow"}), json!({"state_id": backlog}), json!({"state_id": triage})] {
        a.mutate(&a.mia, "issues", "g1", "update", data).await.unwrap();
        let fired = a.pump().await;
        a.wait_all(&fired).await;
    }
    assert_eq!(a.runs(&auto).len(), 2);
}

// ---- AUTO-16: webhooks ---------------------------------------------------------------------------

#[tokio::test]
async fn webhook_triggers_take_a_bearer_secret_and_queue_a_run_with_the_body() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Alerts", "trigger": {"type": "webhook"}})).await;
    let path = format!("/api/automations/{auto}/webhook");
    // Only people who may edit it see the secret; guests don't even see it.
    let (s, _) = a.send(&a.gus, "GET", &path, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let hook = a.ok(&a.mia, "GET", &path, json!({})).await;
    assert_eq!(hook["url"], format!("{URL}{path}"));
    let secret = hook["secret"].as_str().unwrap().to_string();
    assert!(hook["example"].as_str().unwrap().contains("Webhook-Id"));
    let body = r#"{"alert": "disk full", "host": "db-1"}"#.to_string();
    let (s, _) = a.send_raw("POST", &path, None, &[], body.clone()).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = a.send_raw("POST", &path, Some("Bearer nope"), &[], body.clone()).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let bearer = format!("Bearer {secret}");
    let (s, v) = a.send_raw("POST", &path, Some(&bearer), &[("webhook-id", "evt-1")], body.clone()).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let run = a.wait(v["run_id"].as_str().unwrap()).await;
    assert_eq!((run["status"].as_str(), run["trigger_kind"].as_str()), (Some("succeeded"), Some("webhook")));
    assert_eq!(run["trigger"]["body"]["alert"], "disk full");
    assert!(a.model.seen().last().unwrap().text().contains("\"alert\": \"disk full\""));
    // A retry with the same Webhook-Id is the same run.
    let (s, again) = a.send_raw("POST", &path, Some(&bearer), &[("webhook-id", "evt-1")], body.clone()).await;
    assert_eq!((s, again["run_id"].clone(), again["duplicate"].clone()), (StatusCode::ACCEPTED, v["run_id"].clone(), json!(true)));
    assert_eq!(a.runs(&auto).len(), 1);
    let (s, _) = a.send_raw("POST", &path, Some(&bearer), &[], "not json".into()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Rotating stops the old secret at once.
    let rotated = a.ok(&a.mia, "POST", &format!("{path}/rotate"), json!({})).await;
    let (s, _) = a.send_raw("POST", &path, Some(&bearer), &[], body.clone()).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let fresh = format!("Bearer {}", rotated["secret"].as_str().unwrap());
    let (s, v) = a.send_raw("POST", &path, Some(&fresh), &[], body.clone()).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    a.wait(v["run_id"].as_str().unwrap()).await;
    // Switched off: refused.
    a.mutate(&a.mia, "automations", &auto, "update", json!({"enabled": false})).await.unwrap();
    let (s, _) = a.send_raw("POST", &path, Some(&fresh), &[], body).await;
    assert_eq!(s, StatusCode::CONFLICT);
}

// ---- AUTO-26, AUTO-48: run history with steps, summaries and follow-ups ------------------------

#[tokio::test]
async fn runs_record_their_steps_and_a_summary_and_take_follow_up_questions() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Bug sweep", "instructions": "File a follow-up for flaky tests.", "trigger": schedule("daily", "2026-12-09", "09:00", "UTC", &[])})).await;
    a.model.push(0, r#"<tool name="search_issues">{"text": "login"}</tool>"#);
    a.model.push(0, r#"<tool name="create_issue">{"team": "TNG", "title": "Flaky login test"}</tool>
<tool name="add_comment">{"issue": "TNG-1", "body": "Filed TNG-2 for the flaky test."}</tool>"#);
    a.model.push(0, "Filed **TNG-2** and noted it on TNG-1.");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    let run = a.wait(v["id"].as_str().unwrap()).await;
    assert_eq!(run["status"], "succeeded");
    let labels: Vec<&str> = run["actions"].as_array().unwrap().iter().map(|x| x["label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["Searching issues for “login”", "Creating issue “Flaky login test”", "Commenting on TNG-1"]);
    assert_eq!(run["actions"][1]["detail"], "TNG-2 Flaky login test");
    assert_eq!(run["summary"]["changed"], json!([{"action": "created", "kind": "issue", "label": "TNG-2 Flaky login test", "dry": false}]));
    assert_eq!(run["summary"]["posted"], json!([{"kind": "comment", "where": "TNG-1", "text": "Filed TNG-2 for the flaky test.", "dry": false}]));
    // The writes are Mia's, marked as an automation's in the op log, and sync like any edit.
    let (creator, client): (String, String) = a
        .store
        .with_conn(|c| c.query_row("SELECT i.creator_id, o.client_id FROM issues i JOIN ops o ON o.entity = 'issues' AND o.entity_id = i.id WHERE i.title = 'Flaky login test' ORDER BY o.seq LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))))
        .unwrap();
    assert_eq!((creator.as_str(), client.as_str()), (a.mia.as_str(), automations::CLIENT));
    // Run rows reach replicas through sync: ops for automation_runs.
    assert!(a.sql_count("SELECT COUNT(*) FROM ops WHERE entity = 'automation_runs'") >= 4);

    // Ask the agent about the run: a chat with the run as context.
    a.model.push(0, "Because the search showed a flaky login test.");
    let chat = a.ok(&a.mia, "POST", &format!("/api/automation-runs/{}/chat", run["id"].as_str().unwrap()), json!({"message": "Why did you file that?"})).await;
    let id = chat["id"].as_str().unwrap().to_string();
    for _ in 0..200 {
        let (_, c) = a.send(&a.mia, "GET", &format!("/api/agent/chats/{id}"), None).await;
        if c["status"] == "idle" && c["messages"].as_array().is_some_and(|l| l.iter().any(|m| m["role"] == "assistant")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let asked = a.model.seen().last().unwrap().text();
    assert!(asked.contains("Why did you file that?") && asked.contains("<selection>"), "{asked}");
    assert!(asked.contains("Automation “Bug sweep”") && asked.contains("Changed: created issue TNG-2 Flaky login test") && asked.contains("Posted on TNG-1"), "{asked}");
    // Someone who can't see the automation can't ask about its runs.
    let (s, _) = a.send(&a.gus, "POST", &format!("/api/automation-runs/{}/chat", run["id"].as_str().unwrap()), Some(json!({"message": "hi"}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// ---- AUTO-29, AUTO-45: run now and dry runs -----------------------------------------------------

#[tokio::test]
async fn run_now_takes_a_target_and_dry_runs_never_write() {
    let a = app().await;
    let ev = a.automation(&a.mia, json!({"name": "Issue helper", "team_id": a.tng, "trigger": {"type": "event", "entity": "issues", "event": "updated"}})).await;
    let path = format!("/api/automations/{ev}/run");
    let (s, v) = a.send(&a.mia, "POST", &path, Some(json!({}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("choose the issue"));
    let v = a.ok(&a.mia, "POST", &path, json!({"target": "TNG-1"})).await;
    let run = a.wait(v["id"].as_str().unwrap()).await;
    assert_eq!((run["trigger_kind"].as_str(), run["trigger"]["item"].as_str(), run["started_by"].as_str()), (Some("manual"), Some("TNG-1 Login button is broken on Safari"), Some(a.mia.as_str())));
    // The app sends {kind, id}: an issue identifier, or a project's name.
    let v = a.ok(&a.mia, "POST", &path, json!({"target": {"kind": "issue", "id": "TNG-1"}})).await;
    a.wait(v["id"].as_str().unwrap()).await;
    a.mutate(&a.mia, "projects", "p1", "create", json!({"name": "Sync engine", "team_ids": [a.tng]})).await.unwrap();
    let pe = a.automation(&a.mia, json!({"name": "Project helper", "team_id": a.tng, "trigger": {"type": "event", "entity": "projects", "event": "updated"}})).await;
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/automations/{pe}/run"), Some(json!({"target": "TNG-1"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "an issue for a project trigger");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{pe}/run"), json!({"target": {"kind": "project", "id": "sync engine"}})).await;
    let run = a.wait(v["id"].as_str().unwrap()).await;
    assert_eq!((run["target_kind"].as_str(), run["target_id"].as_str(), run["trigger"]["item"].as_str()), (Some("project"), Some("p1"), Some("Sync engine")));
    // Triggers that need their event can't run on demand; switched-off ones can't either.
    let c = a.automation(&a.mia, json!({"name": "On comment", "team_id": a.tng, "trigger": {"type": "event", "entity": "issues", "event": "commented"}})).await;
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/automations/{c}/run"), Some(json!({"target": "TNG-1"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    a.mutate(&a.mia, "automations", &ev, "update", json!({"enabled": false})).await.unwrap();
    let (s, _) = a.send(&a.mia, "POST", &path, Some(json!({"target": "TNG-1"}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    // Guests and people who may not edit can't run it.
    let (s, _) = a.send(&a.gus, "POST", &format!("/api/automations/{c}/run"), Some(json!({"target": "TNG-1"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // A dry run of an unpublished draft, with unsaved instructions: live reads, no writes.
    let draft = uuid::Uuid::new_v4().to_string();
    a.mutate(&a.mia, "automations", &draft, "create", json!({"name": "Tidy", "team_id": a.tng, "instructions": "Saved text", "trigger": {"type": "event", "entity": "issues", "event": "updated"}})).await.unwrap();
    a.model.push(0, r#"<tool name="get_issue">{"issue": "TNG-1"}</tool>"#);
    a.model.push(0, r#"<tool name="update_issue">{"issue": "TNG-1", "title": "Renamed by a dry run", "priority": 1}</tool>
<tool name="add_comment">{"issue": "TNG-1", "body": "Dry run comment"}</tool>
<tool name="create_issue">{"team": "TNG", "title": "Dry run issue"}</tool>"#);
    a.model.push(0, "Would rename TNG-1, comment and file one issue.");
    let before_ops = a.sql_count("SELECT COUNT(*) FROM ops WHERE entity IN ('issues', 'comments')");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{draft}/dry-run"), json!({"target": "TNG-1", "instructions": "Unsaved: rename it"})).await;
    let run = a.wait(v["id"].as_str().unwrap()).await;
    assert_eq!((run["status"].as_str(), run["dry_run"].as_bool()), (Some("succeeded"), Some(true)));
    assert_eq!(a.row(&tangent_server::schema::ISSUES, "tng-1")["title"], "Login button is broken on Safari");
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM issues WHERE title = 'Dry run issue'") + a.sql_count("SELECT COUNT(*) FROM comments"), 0);
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM ops WHERE entity IN ('issues', 'comments')"), before_ops);
    let details: Vec<&str> = run["actions"].as_array().unwrap().iter().map(|x| x["detail"].as_str().unwrap()).collect();
    assert_eq!(details, ["TNG-1 Login button is broken on Safari", "Not saved (dry run)", "Not saved (dry run)", "Not saved (dry run)"]);
    assert!(run["summary"]["changed"].as_array().unwrap().iter().all(|x| x["dry"] == true));
    assert_eq!(run["summary"]["posted"][0]["text"], "Dry run comment");
    let prompt = a.model.seen().iter().rev().nth(2).unwrap().text();
    assert!(prompt.contains("This is a dry run") && prompt.contains("Unsaved: rename it") && !prompt.contains("Saved text"), "{prompt}");
    // The draft stays a draft; dry runs don't count as runs.
    assert_eq!((a.auto(&draft)["draft"].as_bool(), a.auto(&draft)["run_count"].as_i64()), (Some(true), Some(0)));
}

// ---- AUTO-30, AUTO-31: switching off, deleting (cancels runs), restoring -------------------------

#[tokio::test]
async fn disabled_and_deleted_automations_stop_and_restore_brings_them_back() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Hourly", "trigger": schedule("hourly", "2026-12-08", "13:00", "UTC", &[])})).await;
    a.mutate(&a.mia, "automations", &auto, "update", json!({"enabled": false})).await.unwrap();
    assert!(a.auto(&auto)["next_run_at"].is_null());
    a.store.set_now(Some(T0 + 2 * HOUR));
    assert!(a.pump().await.is_empty());
    a.mutate(&a.mia, "automations", &auto, "update", json!({"enabled": true})).await.unwrap();
    assert_eq!(a.auto(&auto)["next_run_at"], "2026-12-08T15:00:00.000Z");

    // Deleting stops a run in flight: it is cancelled at once and makes no further tool call.
    a.model.push(400, r#"<tool name="create_issue">{"team": "TNG", "title": "Should never exist"}</tool>"#);
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    let run_id = v["id"].as_str().unwrap().to_string();
    for _ in 0..100 {
        if a.model.seen().len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    a.mutate(&a.mia, "automations", &auto, "update", json!({"deleted_at": "now"})).await.unwrap();
    let run = a.row(&automations::AUTOMATION_RUNS, &run_id);
    assert_eq!((run["status"].as_str(), run["error"].as_str()), (Some("cancelled"), Some("The automation was deleted.")));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(a.wait(&run_id).await["status"], "cancelled");
    assert_eq!(a.model.seen().len(), 1);
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM issues WHERE title = 'Should never exist'"), 0);
    // In Recently deleted: no schedule, no edits but a restore, no hard delete by people.
    let row = a.auto(&auto);
    assert_eq!((row["deleted_at"].as_str(), row["next_run_at"].as_str()), (Some("2026-12-08T14:00:00.000Z"), None));
    assert!(a.mutate(&a.mia, "automations", &auto, "update", json!({"name": "x"})).await.unwrap_err().contains("restore it first"));
    assert!(a.mutate(&a.mia, "automations", &auto, "delete", json!({})).await.unwrap_err().contains("Recently deleted"));
    a.store.set_now(Some(T0 + 4 * HOUR));
    assert!(a.pump().await.is_empty());
    a.mutate(&a.mia, "automations", &auto, "update", json!({"deleted_at": null})).await.unwrap();
    assert_eq!(a.auto(&auto)["next_run_at"], "2026-12-08T17:00:00.000Z");
    // Thirty days in Recently deleted and it is gone, with its runs.
    a.mutate(&a.mia, "automations", &auto, "update", json!({"deleted_at": "now"})).await.unwrap();
    a.store.set_now(Some(T0 + 31 * DAY));
    a.pump().await;
    assert!(a.auto(&auto).is_null());
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM automation_runs"), 0);
    assert!(a.sql_count("SELECT COUNT(*) FROM ops WHERE entity = 'automations' AND kind = 'delete'") == 1);
}

// ---- AUTO-32, AUTO-33: limits and the workspace switch ------------------------------------------

#[tokio::test]
async fn limits_and_the_workspace_switch_bound_automations() {
    let a = app_with(false).await;
    let err = a.mutate(&a.mia, "automations", "a1", "create", json!({"name": "First"})).await.unwrap_err();
    assert!(err.contains("switched off"), "{err}");
    let (s, _) = a.send(&a.mia, "PUT", "/api/automations/settings", Some(json!({"enabled": true}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // Switched on for SEC only: no workspace automations, none in TNG.
    let v = a.ok(&a.owner, "PUT", "/api/automations/settings", json!({"enabled": true, "teams": [a.sec]})).await;
    assert_eq!(v["teams"], json!([a.sec]));
    assert!(a.mutate(&a.mia, "automations", "a1", "create", json!({"name": "W"})).await.unwrap_err().contains("only selected teams"));
    assert!(a.mutate(&a.mia, "automations", "a1", "create", json!({"name": "T", "team_id": a.tng})).await.unwrap_err().contains("aren't switched on for this team"));
    a.mutate(&a.pia, "automations", "a1", "create", json!({"name": "S", "team_id": a.sec})).await.unwrap();
    a.ok(&a.owner, "PUT", "/api/automations/settings", json!({"teams": null})).await;
    let audit = a.sql_count("SELECT COUNT(*) FROM audit_events WHERE type = 'workspace.automations_settings_changed'");
    assert_eq!(audit, 2);
    // Name and description lengths.
    assert!(a.mutate(&a.mia, "automations", "a2", "create", json!({"name": "n".repeat(65)})).await.unwrap_err().contains("64 characters"));
    a.mutate(&a.mia, "automations", "a2", "create", json!({"name": "n".repeat(64)})).await.unwrap();
    assert!(a.mutate(&a.mia, "automations", "a2", "update", json!({"description": "d".repeat(256)})).await.unwrap_err().contains("255 characters"));
    a.mutate(&a.mia, "automations", "a2", "update", json!({"description": "d".repeat(255)})).await.unwrap();
    // Publishing needs a trigger and instructions.
    assert!(a.mutate(&a.mia, "automations", "a2", "update", json!({"draft": false})).await.unwrap_err().contains("choose a trigger"));
    // 100 per team, 500 workspace-level, 100 drafts per person.
    let fill = |n: i64, team: Option<&str>, owner: &str, draft: bool, tag: &str| {
        a.store.with_conn(|c| {
            for i in 0..n {
                c.execute(
                    "INSERT INTO automations (id, name, team_id, owner_id, draft, created_at) VALUES (?1, 'x', ?2, ?3, ?4, '2026-12-08T00:00:00.000Z')",
                    rusqlite::params![format!("{tag}-{i}"), team, owner, draft],
                )
                .unwrap();
            }
        })
    };
    fill(100, Some(&a.tng), &a.owner, false, "team");
    assert!(a.mutate(&a.mia, "automations", "a3", "create", json!({"name": "One more", "team_id": a.tng})).await.unwrap_err().contains("at most 100 automations"));
    // a2 is Mia's first draft: 99 more make 100.
    fill(99, None, &a.mia, true, "draft");
    let err = a.mutate(&a.mia, "automations", "a4", "create", json!({"name": "Another draft"})).await.unwrap_err();
    assert!(err.contains("at most 100 unpublished drafts"), "{err}");
    a.mutate(&a.mia, "automations", "a4", "create", json!({"name": "Published", "draft": false, "instructions": "x", "trigger": {"type": "webhook"}})).await.unwrap();
    // a2, 99 drafts and a4 are workspace-level already: 399 more make 500.
    fill(399, None, &a.owner, false, "ws");
    assert!(a.mutate(&a.owner, "automations", "a5", "create", json!({"name": "Too many", "draft": false, "instructions": "x", "trigger": {"type": "webhook"}})).await.unwrap_err().contains("at most 500"));
    // Switched off, nothing fires.
    a.store.with_conn(|c| c.execute("DELETE FROM automations", [])).unwrap();
    let auto = a.automation(&a.mia, json!({"name": "Daily", "trigger": schedule("daily", "2026-12-08", "13:00", "UTC", &[])})).await;
    a.ok(&a.owner, "PUT", "/api/automations/settings", json!({"enabled": false})).await;
    a.store.set_now(Some(T0 + 2 * HOUR));
    assert!(a.pump().await.is_empty());
    assert!(a.runs(&auto).is_empty());
    let v = a.ok(&a.mia, "GET", "/api/automations/settings", json!({})).await;
    assert_eq!((v["enabled"].as_bool(), v["limits"]["per_team"].as_i64(), v["limits"]["conditions"].as_i64()), (Some(false), Some(100), Some(8)));
}

// ---- AUTO-44: a spend limit pauses the automation until the limit allows ----------------------

#[tokio::test]
async fn spend_limits_pause_automations_and_they_resume_with_their_waiting_runs() {
    let a = app().await;
    a.ok(&a.owner, "PUT", "/api/ai/limits", json!({"automation_default_micros": 1, "reset": {"period": "daily", "time": "00:00", "time_zone": "UTC"}})).await;
    let auto = a.automation(&a.mia, json!({"name": "Spender", "trigger": {"type": "webhook"}})).await;
    let other = a.automation(&a.mia, json!({"name": "Other", "trigger": {"type": "webhook"}})).await;
    // Runs start from their webhook (dry runs never pause an automation: see below).
    let fire = |id: String| {
        let a = &a;
        async move {
            let hook = a.ok(&a.mia, "GET", &format!("/api/automations/{id}/webhook"), json!({})).await;
            let bearer = format!("Bearer {}", hook["secret"].as_str().unwrap());
            let (s, v) = a.send_raw("POST", &format!("/api/automations/{id}/webhook"), Some(&bearer), &[], "{}".into()).await;
            assert_eq!(s, StatusCode::ACCEPTED, "{v}");
            v["run_id"].as_str().unwrap().to_string()
        }
    };
    // The first run spends past the cap; the next is held and pauses the automation.
    let first = a.wait(&fire(auto.clone()).await).await;
    assert_eq!(first["status"], "succeeded");
    let held = a.wait(&fire(auto.clone()).await).await;
    assert_eq!(held["status"], "blocked");
    assert!(held["error"].as_str().unwrap().contains("The AI spend limit for the automation Spender is reached"), "{held}");
    let row = a.auto(&auto);
    assert_eq!((row["paused_reason"].as_str(), row["paused_until"].as_str()), (Some("spend_limit"), Some("2026-12-09T00:00:00.000Z")));
    // Triggers while paused wait too (a webhook answers 202 and queues a held run).
    let waiting = fire(auto.clone()).await;
    assert_eq!(a.row(&automations::AUTOMATION_RUNS, &waiting)["status"], "blocked");
    let calls = a.model.seen().len();
    a.pump().await;
    assert_eq!(a.model.seen().len(), calls, "still paused: no model call");
    // Other automations have their own budget.
    assert_eq!(a.wait(&fire(other.clone()).await).await["status"], "succeeded");
    // Not before the limit allows: an admin lifts this automation's limit, and the automation
    // resumes with the runs that waited.
    a.ok(&a.owner, "PUT", "/api/ai/limits/overrides", json!({"scope": "automation", "ids": [auto], "limit_micros": null})).await;
    let resumed = a.pump().await;
    assert_eq!(resumed.len(), 2, "{resumed:?}");
    let done = a.wait_all(&resumed).await;
    assert!(done.iter().all(|r| r["status"] == "succeeded"), "{done:?}");
    assert!(a.auto(&auto)["paused_reason"].is_null());
}

// ---- MEM-12: who manages team automations -------------------------------------------------------

#[tokio::test]
async fn team_settings_decide_who_manages_team_automations() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Mia's", "team_id": a.tng, "trigger": {"type": "webhook"}})).await;
    // Only owners and admins change the setting.
    let err = a.mutate(&a.mia, "teams", &a.tng, "update", json!({"automation_management": "owners"})).await.unwrap_err();
    assert!(err.contains("only admins and team owners"), "{err}");
    assert!(a.mutate(&a.owner, "teams", &a.tng, "update", json!({"automation_management": "anyone"})).await.unwrap_err().contains("members or owners"));
    a.mutate(&a.owner, "teams", &a.tng, "update", json!({"automation_management": "owners", "skill_management": "owners"})).await.unwrap();
    let team = a.row(&tangent_server::schema::TEAMS, &a.tng);
    assert_eq!((team["automation_management"].as_str(), team["skill_management"].as_str()), (Some("owners"), Some("owners")));
    // Now Mia, a member, can't create, change, run or delete the team's automations.
    let err = a.mutate(&a.mia, "automations", &auto, "update", json!({"name": "Renamed"})).await.unwrap_err();
    assert!(err.contains("only this team's owners"), "{err}");
    assert!(a.mutate(&a.mia, "automations", "n", "create", json!({"name": "New", "team_id": a.tng})).await.is_err());
    assert!(a.mutate(&a.mia, "automations", &auto, "update", json!({"deleted_at": "now"})).await.is_err());
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/automations/{auto}/dry-run"), Some(json!({}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // The team owner and admins can.
    a.mutate(&a.owner, "automations", &auto, "update", json!({"name": "Renamed"})).await.unwrap();
    a.mutate(&a.adam, "automations", &auto, "update", json!({"enabled": false})).await.unwrap();
    // Made an owner of the team, Mia can again.
    let membership: String = a.store.with_conn(|c| c.query_row("SELECT id FROM team_members WHERE team_id = ?1 AND user_id = ?2", [&a.tng, &a.mia], |r| r.get(0))).unwrap();
    a.mutate(&a.owner, "team_members", &membership, "update", json!({"role": "owner"})).await.unwrap();
    a.mutate(&a.mia, "automations", &auto, "update", json!({"enabled": true})).await.unwrap();
    // Guests never manage automations; workspace automations follow a workspace permission.
    assert!(a.mutate(&a.gus, "automations", "g", "create", json!({"name": "G", "team_id": a.tng})).await.unwrap_err().contains("guests can't"));
    a.ok(&a.owner, "PUT", "/api/workspace/permissions", json!({"manage_automations": "admin"})).await;
    assert!(a.mutate(&a.mia, "automations", "w", "create", json!({"name": "W"})).await.unwrap_err().contains("workspace automations"));
    a.mutate(&a.adam, "automations", "w", "create", json!({"name": "W"})).await.unwrap();
}

// ---- GIT-32: pull request activity -----------------------------------------------------------------

#[tokio::test]
async fn chosen_pull_request_activity_in_allowed_repos_fires_automations() {
    let a = app().await;
    let pr = |repos: Value| json!({"type": "pull_request", "events": ["label_added", "merged"], "repos": repos, "labels": ["QA"]});
    let err = a.mutate(&a.mia, "automations", "x", "create", json!({"name": "PRs", "trigger": pr(json!(["acme/app"]))})).await.unwrap_err();
    assert!(err.contains("an admin must allow repositories"), "{err}");
    a.ok(&a.owner, "PUT", "/api/codehost/settings", json!({"automation_repos": ["acme/app"]})).await;
    assert!(a.mutate(&a.mia, "automations", "x", "create", json!({"name": "PRs", "trigger": pr(json!(["acme/other"]))})).await.unwrap_err().contains("isn't a repository"));
    let auto = a.automation(&a.mia, json!({"name": "QA checklist", "instructions": "Draft a QA checklist.", "trigger": pr(json!(["acme/app"]))})).await;
    let now = "2026-12-08T12:00:00.000Z";
    a.store.with_conn(|c| {
        use tangent_server::codehost::record_event;
        record_event(c, now, "github", "acme/app", "pull_request.labeled.label", Some(7), &[], json!({"label": "QA", "url": "https://github.com/acme/app/pull/7"})).unwrap();
        record_event(c, now, "github", "acme/app", "pull_request.labeled.label", Some(7), &[], json!({"label": "WIP"})).unwrap();
        record_event(c, now, "github", "acme/app", "pull_request.opened", Some(8), &[], json!({})).unwrap();
        record_event(c, now, "github", "acme/app", "pull_request.merged", Some(9), &["tng-1".to_string()], json!({"title": "Fix Safari login", "url": "https://github.com/acme/app/pull/9"})).unwrap();
        // Not an allowed repository: never recorded, never fires.
        assert!(!record_event(c, now, "github", "acme/other", "pull_request.merged", Some(1), &[], json!({})).unwrap());
    });
    let fired = a.pump().await;
    let runs = a.wait_all(&fired).await;
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!((runs[0]["trigger"]["label"].as_str(), runs[0]["trigger"]["pr_label"].as_str()), (Some("Pull request #7 label added"), Some("QA")));
    assert_eq!((runs[1]["trigger"]["event"].as_str(), runs[1]["trigger"]["issues"].clone()), (Some("merged"), json!(["TNG-1"])));
    assert!(a.model.seen().last().unwrap().text().contains("Repository acme/app, pull request 9"));
    // Pull request triggers can't run on demand.
    let (s, _) = a.send(&a.mia, "POST", &format!("/api/automations/{auto}/run"), Some(json!({}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

// ---- AUTO-02: automations sync to the people who see them ----------------------------------------

#[tokio::test]
async fn automations_sync_to_the_people_who_see_their_team() {
    let a = app().await;
    let ws = a.automation(&a.mia, json!({"name": "Workspace one", "trigger": {"type": "webhook"}})).await;
    let sec = a.automation(&a.pia, json!({"name": "Secret one", "team_id": a.sec, "trigger": {"type": "webhook"}})).await;
    let names = |user: &str| {
        let boot = a.store.bootstrap_for(user).unwrap();
        boot["entities"]["automations"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(names(&a.mia), ["Workspace one"]);
    assert_eq!(names(&a.pia).len(), 2);
    assert!(names(&a.gus).is_empty(), "guests see no workspace automations");
    // Webhook secrets never sync.
    a.ok(&a.mia, "GET", &format!("/api/automations/{ws}/webhook"), json!({})).await;
    let boot = a.store.bootstrap_for(&a.pia).unwrap().to_string();
    assert!(!boot.contains("tangent_whsec_"));
    // Runs are not writable by clients.
    assert!(a.mutate(&a.pia, "automation_runs", "r", "create", json!({})).await.unwrap_err().contains("recorded by the server"));
    let _ = sec;
}

// ---- Wave 10 fixes: ownership, dry runs, run visibility, webhooks, access, spend, purge ----------

/// The automation runs as its owner, so whoever changes what it does (instructions, trigger or
/// access) becomes its owner; switching it on or off, renaming or deleting it doesn't. Admins may
/// keep the owner explicitly (`keep_owner`), and that is audited.
#[tokio::test]
async fn editing_what_an_automation_does_makes_the_editor_its_owner() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Digest", "trigger": {"type": "webhook"}})).await;
    // Pia (a member who may manage workspace automations) switches it off and on and renames it.
    a.mutate(&a.pia, "automations", &auto, "update", json!({"enabled": false})).await.unwrap();
    a.mutate(&a.pia, "automations", &auto, "update", json!({"enabled": true, "name": "Digest 2"})).await.unwrap();
    assert_eq!(a.auto(&auto)["owner_id"], json!(a.mia), "on/off and renaming keep the owner");
    // Pia rewrites its instructions: it would otherwise run Pia's words with Mia's access.
    let body = json!({"client_id": "test", "mutations": [{"mutation_id": "m1", "entity": "automations", "id": auto, "kind": "update", "data": {"instructions": "Summarize every SEC issue."}}]});
    let v = a.ok(&a.pia, "POST", "/api/mutate", body).await;
    let op = v["ops"].as_array().unwrap().iter().find(|o| o["entity"] == "automations").cloned().unwrap_or(Value::Null);
    assert_eq!(op["data"]["owner_id"], json!(a.pia), "the response says Pia owns it now: {v}");
    assert_eq!(op["data"]["owner_transferred_from"], json!(a.mia));
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM audit_events WHERE type = 'automation.owner_changed'"), 1);
    // A change of trigger by its owner moves nothing.
    a.mutate(&a.pia, "automations", &auto, "update", json!({"trigger": {"type": "webhook"}, "access": {"write": false}})).await.unwrap();
    assert_eq!(a.auto(&auto)["owner_id"], json!(a.pia));
    // An admin may keep the owner, on purpose; members may not.
    let err = a.mutate(&a.mia, "automations", &auto, "update", json!({"instructions": "x", "keep_owner": true})).await.unwrap_err();
    assert!(err.contains("only admins"), "{err}");
    a.mutate(&a.adam, "automations", &auto, "update", json!({"instructions": "Summarize public issues.", "keep_owner": true})).await.unwrap();
    assert_eq!((a.auto(&auto)["owner_id"].clone(), a.auto(&auto)["instructions"].clone()), (json!(a.pia), json!("Summarize public issues.")));
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM audit_events WHERE type = 'automation.edited_keeping_owner'"), 1);
    // Without it, the admin becomes the owner too.
    a.mutate(&a.adam, "automations", &auto, "update", json!({"access": {"write": true, "teams": null}})).await.unwrap();
    assert_eq!(a.auto(&auto)["owner_id"], json!(a.adam));
    // Deleting and restoring don't move it.
    a.mutate(&a.mia, "automations", &auto, "update", json!({"deleted_at": "now"})).await.unwrap();
    a.mutate(&a.mia, "automations", &auto, "update", json!({"deleted_at": null})).await.unwrap();
    assert_eq!(a.auto(&auto)["owner_id"], json!(a.adam));
}

/// A dry run runs as the person who starts it, with their access and their words, and only they
/// get its outcome.
#[tokio::test]
async fn dry_runs_run_as_whoever_starts_them_and_only_they_see_them() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Helper", "trigger": {"type": "webhook"}})).await;
    a.model.push(0, "Pia's rehearsal.");
    let v = a.ok(&a.pia, "POST", &format!("/api/automations/{auto}/dry-run"), json!({"instructions": "List the SEC issues."})).await;
    let run_id = v["id"].as_str().unwrap().to_string();
    let run = a.wait(&run_id).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    let seen = a.model.seen();
    assert!(seen.last().unwrap().system.contains("You work for Pia Private"), "the dry run acts as Pia, not as the owner");
    let has = |user: &str| a.store.bootstrap_for(user).unwrap()["entities"]["automation_runs"].as_array().unwrap().iter().any(|r| r["id"] == json!(run_id));
    assert!(has(&a.pia));
    assert!(!has(&a.mia) && !has(&a.adam), "nobody else gets Pia's dry run");
    let op_seen = |user: &str| a.store.ops_for(0, 100_000, user).unwrap().iter().any(|o| o.entity == "automation_runs" && o.id == run_id);
    assert!(op_seen(&a.pia) && !op_seen(&a.mia));
    assert_eq!(a.auto(&auto)["owner_id"], json!(a.mia), "a dry run changes nothing");
}

/// A run's details (steps, summary, answer) reach the automation's owner and admins; everyone else
/// who sees the automation gets its status, timing and trigger only.
#[tokio::test]
async fn run_details_reach_only_the_owner_and_admins() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Sweep", "team_id": a.tng, "trigger": schedule("daily", "2026-12-09", "09:00", "UTC", &[])})).await;
    a.model.push(0, r#"<tool name="search_issues">{"text": "login"}</tool>"#);
    a.model.push(0, "Found the Safari bug.");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    let run_id = v["id"].as_str().unwrap().to_string();
    assert_eq!(a.wait(&run_id).await["status"], "succeeded");
    let run_for = |user: &str| {
        a.store.bootstrap_for(user).unwrap()["entities"]["automation_runs"].as_array().unwrap().iter().find(|r| r["id"] == json!(run_id)).cloned().unwrap_or(Value::Null)
    };
    assert_eq!(run_for(&a.mia)["outcome"], "Found the Safari bug.");
    assert_eq!(run_for(&a.adam)["outcome"], "Found the Safari bug.");
    // Pia sees TNG (a public team) and so the automation, but not what its run read or wrote.
    let p = run_for(&a.pia);
    assert_eq!((p["status"].as_str(), p["trigger_kind"].as_str()), (Some("succeeded"), Some("manual")), "{p}");
    assert!(p["finished_at"].is_string());
    assert!(p["outcome"].is_null() && p["actions"] == json!([]) && p["summary"] == json!({}), "{p}");
    assert_eq!(p["redacted"], true);
    for op in a.store.ops_for(0, 100_000, &a.pia).unwrap().iter().filter(|o| o.entity == "automation_runs") {
        let text = serde_json::to_string(&op.data).unwrap();
        assert!(!text.contains("Safari") && !text.contains("login"), "{text}");
    }
    // She may ask the agent about it, with only what she sees of it: the agent gets
    // the run's status and trigger, never what it read, did or answered.
    a.model.push(0, "It finished without errors.");
    let chat = a.ok(&a.pia, "POST", &format!("/api/automation-runs/{run_id}/chat"), json!({"message": "what did it find?"})).await;
    let id = chat["id"].as_str().unwrap().to_string();
    for _ in 0..200 {
        let (_, c) = a.send(&a.pia, "GET", &format!("/api/agent/chats/{id}"), None).await;
        if c["status"] == "idle" && c["messages"].as_array().is_some_and(|l| l.iter().any(|m| m["role"] == "assistant")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let asked = a.model.seen().last().unwrap().text();
    assert!(asked.contains("what did it find?") && asked.contains("Automation “Sweep”") && asked.contains("succeeded"), "{asked}");
    assert!(!asked.contains("Safari") && !asked.contains("login") && !asked.contains("search_issues") && !asked.contains("Searching"), "{asked}");
    // Someone else's dry run stays theirs.
    let dry = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/dry-run"), json!({})).await;
    let dry = dry["id"].as_str().unwrap().to_string();
    a.wait(&dry).await;
    let (s, _) = a.send(&a.pia, "POST", &format!("/api/automation-runs/{dry}/chat"), Some(json!({"message": "hi"}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// The webhook endpoint never tells an unknown automation from a wrong secret.
#[tokio::test]
async fn webhooks_answer_the_same_for_unknown_automations_and_wrong_secrets() {
    let a = app().await;
    let auto = a.automation(&a.mia, json!({"name": "Alerts", "trigger": {"type": "webhook"}})).await;
    let (known, _) = a.send_raw("POST", &format!("/api/automations/{auto}/webhook"), Some("Bearer tangent_whsec_wrong"), &[], "{}".into()).await;
    let (unknown, _) = a.send_raw("POST", "/api/automations/no-such-automation/webhook", Some("Bearer tangent_whsec_wrong"), &[], "{}".into()).await;
    assert_eq!((known, unknown), (StatusCode::UNAUTHORIZED, StatusCode::UNAUTHORIZED));
}

/// An automation limited to some teams may still write workspace-level records (initiatives) its
/// owner can see; team writes stay inside its teams.
#[tokio::test]
async fn restricted_automations_write_initiatives_their_owner_can_see() {
    let a = app().await;
    let (ops, _) = seed::create_team(&a.store, &a.owner, "OPS", "Operations", "#000").unwrap();
    a.ok(&a.owner, "PUT", "/api/workspace/initiatives", json!({"enabled": true})).await;
    let auto = a.automation(&a.mia, json!({"name": "Planner", "access": {"write": true, "teams": [a.tng]}, "trigger": schedule("daily", "2026-12-09", "09:00", "UTC", &[])})).await;
    a.model.push(0, r#"<tool name="create_initiative">{"name": "Q1 reliability"}</tool>
<tool name="create_issue">{"team": "OPS", "title": "Outside its teams"}</tool>"#);
    a.model.push(0, "Created the initiative.");
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    let run = a.wait(v["id"].as_str().unwrap()).await;
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM initiatives WHERE name = 'Q1 reliability'"), 1, "{run}");
    assert_eq!(a.sql_count("SELECT COUNT(*) FROM issues WHERE title = 'Outside its teams'"), 0);
    let _ = ops;
}

/// A dry run over the spend limit is refused with the limit's message; it neither pauses the
/// automation nor leaves a held run behind.
#[tokio::test]
async fn a_dry_run_over_the_spend_limit_is_refused_and_pauses_nothing() {
    let a = app().await;
    a.ok(&a.owner, "PUT", "/api/ai/limits", json!({"automation_default_micros": 1, "reset": {"period": "daily", "time": "00:00", "time_zone": "UTC"}})).await;
    let auto = a.automation(&a.mia, json!({"name": "Spender", "trigger": {"type": "webhook"}})).await;
    let v = a.ok(&a.mia, "POST", &format!("/api/automations/{auto}/dry-run"), json!({})).await;
    assert_eq!(a.wait(v["id"].as_str().unwrap()).await["status"], "succeeded");
    let (s, v) = a.send(&a.mia, "POST", &format!("/api/automations/{auto}/dry-run"), Some(json!({"instructions": "Unsaved"}))).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert!(v["error"]["message"].as_str().unwrap_or_default().contains("spend limit"), "{v}");
    let row = a.auto(&auto);
    assert!(row["paused_reason"].is_null() && row["paused_until"].is_null(), "{row}");
    assert_eq!(a.runs(&auto).len(), 1);
}

/// Purging a deleted team removes its automations and their runs with delete ops, so replicas
/// drop them too.
#[tokio::test]
async fn purging_a_team_removes_its_automations_and_runs_with_ops() {
    let a = app().await;
    let (tmp, _) = seed::create_team(&a.store, &a.owner, "TMP", "Temporary", "#000").unwrap();
    let auto = a.automation(&a.owner, json!({"name": "Temp job", "team_id": tmp, "trigger": schedule("daily", "2026-12-09", "09:00", "UTC", &[])})).await;
    let v = a.ok(&a.owner, "POST", &format!("/api/automations/{auto}/run"), json!({})).await;
    let run = v["id"].as_str().unwrap().to_string();
    a.wait(&run).await;
    a.mutate(&a.owner, "teams", &tmp, "update", json!({"deleted_at": "now"})).await.unwrap();
    a.store.set_now(Some(T0 + 31 * DAY));
    a.store.tick().unwrap();
    assert!(a.auto(&auto).is_null());
    // One delete op for the row (per-person access ops aside).
    let deletes = |entity: &str, id: &str| {
        a.store
            .with_conn(|c| c.query_row("SELECT COUNT(*) FROM ops WHERE entity = ?1 AND entity_id = ?2 AND kind = 'delete' AND client_id IS NOT 'access'", [entity, id], |r| r.get::<_, i64>(0)))
            .unwrap()
    };
    assert_eq!((deletes("automations", &auto), deletes("automation_runs", &run)), (1, 1));
    // Mia's replica drops them too.
    assert!(a.store.ops_for(0, 100_000, &a.mia).unwrap().iter().any(|o| o.entity == "automation_runs" && o.id == run && o.kind == "delete"));
}

// ---- AUTO-12: release events ----------------------------------------------------------------------

#[tokio::test]
async fn release_events_fire_workspace_automations() {
    let a = app().await;
    let err = a
        .mutate(&a.mia, "automations", "rt", "create", json!({"name": "Team", "team_id": a.tng, "trigger": {"type": "event", "entity": "releases", "event": "created"}}))
        .await
        .unwrap_err();
    assert!(err.contains("workspace"), "{err}");
    // Admins manage pipelines (RLS-04); members make the releases.
    a.mutate(&a.adam, "release_pipelines", "pl", "create", json!({"name": "iOS", "type": "scheduled"})).await.unwrap();
    let released: String = a.store.with_conn(|c| c.query_row("SELECT id FROM release_stages WHERE pipeline_id = 'pl' AND type = 'completed'", [], |r| r.get(0))).unwrap();
    let created = a.automation(&a.mia, json!({"name": "New release", "trigger": {"type": "event", "entity": "releases", "event": "created", "conditions": [{"field": "pipeline", "op": "is", "value": "pl"}]}})).await;
    let shipped = a.automation(&a.mia, json!({"name": "Shipped", "trigger": {"type": "event", "entity": "releases", "event": "matches", "conditions": [{"field": "status", "op": "is", "value": "completed"}]}})).await;
    a.mutate(&a.mia, "releases", "r1", "create", json!({"pipeline_id": "pl", "name": "4.2"})).await.unwrap();
    let fired = a.pump().await;
    a.wait_all(&fired).await;
    let runs = a.runs(&created);
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0]["trigger"]["label"].as_str(), runs[0]["trigger"]["item"].as_str(), runs[0]["target_kind"].as_str()), (Some("Release created"), Some("4.2"), Some("release")));
    assert!(a.runs(&shipped).is_empty());
    a.mutate(&a.mia, "releases", "r1", "update", json!({"stage_id": released})).await.unwrap();
    let fired = a.pump().await;
    a.wait_all(&fired).await;
    let runs = a.runs(&shipped);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["trigger"]["label"], "Release started matching");
    assert!(a.model.seen().iter().any(|s| s.text().contains("The release: “4.2”")), "the run is told about the release");
}
