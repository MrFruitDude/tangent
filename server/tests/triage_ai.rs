//! Triage suggestions (AI-43 to AI-50) against a local mock model and the deterministic
//! embedder. No test calls a real model.
//!
//! The mock model reads the context the engine sends and answers like a careful model would:
//! the strongest search hint per property, and the closest similar issues as duplicates or
//! related. A test can also script the answer outright, or hold it back to look at a run that
//! is still processing.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, Uri};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed, triage_ai};
use tokio::sync::Semaphore;
use tower::ServiceExt;

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

#[derive(Clone, Default)]
struct Model {
    /// Every request body the mock saw.
    seen: Arc<Mutex<Vec<Value>>>,
    /// A fixed answer instead of the reading one.
    script: Arc<Mutex<Option<String>>>,
    /// When set, each answer waits for a permit.
    gate: Arc<Mutex<Option<Arc<Semaphore>>>>,
}

/// The context JSON block of a prompt.
fn context_of(prompt: &str) -> Value {
    let start = prompt.find("```json\n").map(|i| i + 8).unwrap_or(0);
    let end = prompt[start..].find("\n```").map(|i| start + i).unwrap_or(prompt.len());
    serde_json::from_str(&prompt[start..end]).unwrap_or(Value::Null)
}

/// What the mock model answers for a context: the strongest hint per property (all strong
/// labels), similar issues at 0.8 and above as duplicates and at 0.45 and above as related.
fn reading_answer(ctx: &Value) -> String {
    let mut suggestions = vec![];
    let mut taken: Vec<String> = vec![];
    for h in ctx["search_hints"].as_array().cloned().unwrap_or_default() {
        let prop = h["property"].as_str().unwrap_or("");
        let id = h["id"].as_str().unwrap_or("");
        if h["weight"].as_f64().unwrap_or(0.0) < 0.3 {
            continue;
        }
        let offered = ctx["options"][prop].as_array().is_some_and(|o| o.iter().any(|x| x["id"] == id));
        if !offered || (prop != "label" && taken.contains(&prop.to_string())) {
            continue;
        }
        taken.push(prop.to_string());
        suggestions.push(json!({"property": prop, "id": id, "reason": format!("{} of {} similar issues have {}.", h["count"], h["of"], h["name"].as_str().unwrap_or(""))}));
    }
    let mut relations = vec![];
    for s in ctx["similar"].as_array().cloned().unwrap_or_default() {
        let score = s["similarity"].as_f64().unwrap_or(0.0);
        let kind = if score >= 0.8 { "duplicate" } else if score >= 0.45 { "related" } else { continue };
        if relations.len() < 2 {
            relations.push(json!({"issue": s["identifier"], "type": kind, "reason": format!("Describes the same problem as {}.", s["title"].as_str().unwrap_or(""))}));
        }
    }
    json!({"reasoning": "The issue matches earlier sync reports; their owner, project and labels carry over.", "suggestions": suggestions, "relations": relations}).to_string()
}

async fn mock_model() -> (String, Model) {
    let model = Model::default();
    let m2 = model.clone();
    let app = Router::new().fallback(move |_uri: Uri, body: String| {
        let model = m2.clone();
        async move {
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            model.seen.lock().unwrap().push(body.clone());
            let gate = model.gate.lock().unwrap().clone();
            if let Some(g) = gate {
                g.acquire().await.unwrap().forget();
            }
            let prompt = body["messages"][0]["content"].as_str().unwrap_or("").to_string();
            let scripted = model.script.lock().unwrap().clone();
            let text = scripted.unwrap_or_else(|| reading_answer(&context_of(&prompt)));
            axum::Json(json!({"content": [{"type": "text", "text": text}], "usage": {"input_tokens": 800, "output_tokens": 120}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), model)
}

struct W {
    router: Router,
    store: Arc<Store>,
    model: Model,
    ada: String,
    bo: String,
    cy: String,
    olly: String,
    gus: String,
    eng: String,
    mob: String,
    states: HashMap<(String, String), String>,
    labels: HashMap<String, String>,
    project: String,
    tok: HashMap<String, String>,
}

async fn world() -> W {
    let store = Store::open_memory().unwrap();
    let user = |name: &str, role: &str| {
        let id = store.create_user(name, Some(&format!("{}@example.com", name.to_lowercase())), "#123").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let ada = user("Ada", "admin");
    let bo = user("Bo", "member");
    let cy = user("Cy", "member");
    let olly = user("Olly", "member");
    let gus = user("Gus", "guest");
    let mut states = HashMap::new();
    let (eng, s) = seed::create_team(&store, &ada, "ENG", "Engineering", "#000").unwrap();
    for (n, id) in s {
        states.insert(("ENG".to_string(), n), id);
    }
    let (mob, s) = seed::create_team(&store, &ada, "MOB", "Mobile", "#111").unwrap();
    for (n, id) in s {
        states.insert(("MOB".to_string(), n), id);
    }
    let join = |team: &str, u: &str| store.mutate(&ada, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": u}))]).unwrap();
    join(&eng, &bo);
    join(&eng, &cy);
    join(&mob, &cy);
    let mut labels = HashMap::new();
    for (name, team) in [("Sync", Some(&eng)), ("Bug", None), ("Design", Some(&eng)), ("Crash", None)] {
        let id = uid();
        let mut d = json!({"name": name, "color": "#f00"});
        if let Some(t) = team {
            d["team_id"] = json!(t);
        }
        store.mutate(&ada, None, &[m("labels", &id, "create", d)]).unwrap();
        labels.insert(name.to_string(), id);
    }
    let project = uid();
    store.mutate(&ada, None, &[m("projects", &project, "create", json!({"name": "Offline mode", "team_ids": [eng]}))]).unwrap();
    let mut tok = HashMap::new();
    for u in [&ada, &bo, &cy, &olly, &gus] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let auth = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    let router = router_full(store.clone(), Config::new("http://tangent.test"), auth);
    let (base, model) = mock_model().await;
    let w = W { router, store, model, ada, bo, cy, olly, gus, eng, mob, states, labels, project, tok };
    let (s, v) = w.send(&w.ada.clone(), "POST", "/api/ai/providers", Some(json!({"kind": "anthropic", "name": "Mock", "api_key": "sk-mock", "base_url": base}))).await;
    assert!(s.is_success(), "{s} {v}");
    // History: how earlier issues were handled.
    let done = w.state("ENG", "Done");
    let todo = w.state("ENG", "Todo");
    let (sync, bug, design) = (w.label("Sync"), w.label("Bug"), w.label("Design"));
    for (title, assignee, project, labels, state) in [
        ("Sync drops offline edits after reconnect", &w.bo, Some(&w.project), vec![&sync, &bug], &done),
        ("Offline edits lost when sync reconnects slowly", &w.bo, Some(&w.project), vec![&sync], &done),
        ("Sync conflict loses offline edits", &w.bo, None, vec![&sync, &bug], &todo),
        ("Dark mode for the settings page", &w.cy, None, vec![&design], &done),
        ("Settings page colours wrong in dark mode", &w.cy, None, vec![&design], &todo),
    ] {
        let mut d = json!({"team_id": w.eng, "title": title, "assignee_id": assignee, "label_ids": labels, "state_id": state});
        if let Some(p) = project {
            d["project_id"] = json!(p);
        }
        w.store.mutate(&w.ada, None, &[m("issues", &uid(), "create", d)]).unwrap();
    }
    let crash = w.label("Crash");
    for title in ["iOS app crashes on launch", "App crashes at launch after the iOS update", "Launch crash on older iPhones"] {
        w.store.mutate(&w.ada, None, &[m("issues", &uid(), "create", json!({"team_id": w.mob, "title": title, "assignee_id": w.cy, "label_ids": [crash], "state_id": w.state("MOB", "Done")}))]).unwrap();
    }
    w
}

impl W {
    fn state(&self, team: &str, name: &str) -> String {
        self.states[&(team.to_string(), name.to_string())].clone()
    }
    fn label(&self, name: &str) -> String {
        self.labels[name].clone()
    }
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
    async fn ok(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.send(user, method, path, body).await;
        assert!(s.is_success(), "{method} {path} -> {s} {v}");
        v
    }
    async fn enable(&self) {
        self.ok(&self.ada, "PUT", "/api/triage-ai/settings", Some(json!({"enabled": true}))).await;
    }
    /// A new issue from someone outside the team, so it lands in triage.
    fn file(&self, team: &str, title: &str, description: Option<&str>) -> String {
        let id = uid();
        let mut d = json!({"team_id": team, "title": title});
        if let Some(desc) = description {
            d["description"] = json!(desc);
        }
        self.store.mutate(&self.olly, None, &[m("issues", &id, "create", d)]).unwrap();
        id
    }
    fn issue(&self, id: &str) -> Value {
        self.store.bootstrap().unwrap()["entities"]["issues"].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap()
    }
    fn state_type(&self, issue: &str) -> String {
        let st = self.issue(issue)["state_id"].as_str().unwrap().to_string();
        self.store.with_conn(|c| c.query_row("SELECT type FROM workflow_states WHERE id = ?1", [&st], |r| r.get::<_, String>(0))).unwrap()
    }
    async fn suggestions(&self, user: &str, issue: &str) -> Value {
        self.ok(user, "GET", &format!("/api/issues/{issue}/suggestions"), None).await
    }
    /// Poll until the issue's latest run has finished.
    async fn settled(&self, user: &str, issue: &str) -> Value {
        for _ in 0..400 {
            let v = self.suggestions(user, issue).await;
            if matches!(v["run"]["status"].as_str(), Some("done" | "failed")) {
                return v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the run never finished");
    }
    fn pick<'a>(&self, v: &'a Value, kind: &str) -> Vec<&'a Value> {
        v["suggestions"].as_array().unwrap().iter().filter(|s| s["kind"] == kind).collect()
    }
    fn prompts(&self) -> Vec<String> {
        self.model.seen.lock().unwrap().iter().map(|b| format!("{}\n{}", b["system"].as_str().unwrap_or(""), b["messages"][0]["content"].as_str().unwrap_or(""))).collect()
    }
}

// ---- AI-43 ---------------------------------------------------------------------------------------

#[tokio::test]
async fn triage_arrivals_get_team_project_assignee_and_label_suggestions_to_accept_or_decline() {
    let w = world().await;
    // Before suggestions are on, arrivals get no run.
    let early = w.file(&w.eng, "Offline edits vanish after sync reconnect", None);
    triage_ai::tick(&w.store).await;
    assert!(w.suggestions(&w.bo, &early).await["run"].is_null());
    // Timestamps are milliseconds: switch on strictly after it was filed.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    w.enable().await;
    let issue = w.file(&w.eng, "Offline edits vanish after the sync reconnects", Some("Typed notes offline, reconnected, edits gone."));
    assert_eq!(w.state_type(&issue), "triage");
    triage_ai::tick(&w.store).await;
    assert!(w.suggestions(&w.bo, &early).await["run"].is_null(), "issues that arrived before switching on are left alone");
    let v = w.settled(&w.bo, &issue).await;
    assert_eq!(v["run"]["status"], "done", "{v}");
    assert_eq!(v["run"]["trigger"], "triage");
    let assignee = w.pick(&v, "assignee");
    assert_eq!(assignee.len(), 1);
    assert_eq!(assignee[0]["value_id"], json!(w.bo));
    assert_eq!(assignee[0]["value"]["name"], "Bo");
    assert_eq!(assignee[0]["state"], "pending");
    assert!(assignee[0]["reason"].as_str().unwrap().contains("similar issues"));
    assert_eq!(w.pick(&v, "project")[0]["value"]["name"], "Offline mode");
    let labels: Vec<&str> = w.pick(&v, "label").iter().map(|l| l["value"]["name"].as_str().unwrap()).collect();
    assert!(labels.contains(&"Sync"), "{labels:?}");
    // The model saw the options and the history it reasons from, through the gateway.
    let prompt = w.prompts().last().unwrap().clone();
    assert!(prompt.contains("Sync drops offline edits after reconnect"));
    let usage: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ai_usage WHERE feature = 'triage_suggestions'", [], |r| r.get(0))).unwrap();
    assert_eq!(usage, 1, "the call is metered like any other model call");
    let who: String = w.store.with_conn(|c| c.query_row("SELECT u.name FROM ai_usage a JOIN users u ON u.id = a.user_id WHERE a.feature = 'triage_suggestions'", [], |r| r.get(0))).unwrap();
    assert_eq!(who, "Triage AI", "arrivals run as the Triage AI system user");

    // Accept the assignee: applied as the person who accepted.
    let ops_before: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ops", [], |r| r.get(0))).unwrap();
    let after = w.ok(&w.bo, "POST", &format!("/api/suggestions/{}/accept", assignee[0]["id"].as_str().unwrap()), None).await;
    assert_eq!(w.issue(&issue)["assignee_id"], json!(w.bo));
    let actor: String = w.store.with_conn(|c| c.query_row("SELECT actor_id FROM ops WHERE seq > ?1 AND entity = 'issues' ORDER BY seq DESC LIMIT 1", [ops_before], |r| r.get(0))).unwrap();
    assert_eq!(actor, w.bo);
    assert_eq!(w.pick(&after, "assignee")[0]["state"], "accepted");
    // Twice is refused.
    let (s, _) = w.send(&w.bo, "POST", &format!("/api/suggestions/{}/accept", assignee[0]["id"].as_str().unwrap()), None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    // Decline the project: nothing changes, and a later run doesn't offer it again.
    let project = w.pick(&v, "project")[0]["id"].as_str().unwrap().to_string();
    w.ok(&w.bo, "POST", &format!("/api/suggestions/{project}/decline"), None).await;
    assert!(w.issue(&issue)["project_id"].is_null());
    w.ok(&w.bo, "POST", &format!("/api/issues/{issue}/suggestions/run"), None).await;
    let again = w.settled(&w.bo, &issue).await;
    assert!(w.pick(&again, "project").is_empty(), "declined before: {again}");
    assert!(w.pick(&again, "assignee").is_empty(), "already has that assignee");
    assert!(w.prompts().last().unwrap().contains("declined_before"));

    // An issue for another team gets a team suggestion.
    let crash = w.file(&w.eng, "App crashes on launch since the iOS update", None);
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.ada, &crash).await;
    let team = w.pick(&v, "team");
    assert_eq!(team.len(), 1, "{v}");
    assert_eq!(team[0]["value"]["name"], "Mobile");
    w.ok(&w.ada, "POST", &format!("/api/suggestions/{}/accept", team[0]["id"].as_str().unwrap()), None).await;
    assert_eq!(w.issue(&crash)["team_id"], json!(w.mob));

    // Ids the model made up are dropped; so is a reply that isn't JSON.
    *w.model.script.lock().unwrap() = Some(json!({"reasoning": "x", "suggestions": [{"property": "assignee", "id": "someone-else"}, {"property": "label", "id": w.label("Bug")}], "relations": [{"issue": "ENG-999", "type": "duplicate"}]}).to_string());
    let made_up = w.file(&w.eng, "Offline sync loses edits", None);
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.bo, &made_up).await;
    let kinds: Vec<&str> = v["suggestions"].as_array().unwrap().iter().map(|s| s["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, vec!["label"], "{v}");
    *w.model.script.lock().unwrap() = Some("I am not sure.".into());
    w.ok(&w.bo, "POST", &format!("/api/issues/{made_up}/suggestions/run"), None).await;
    let v = w.settled(&w.bo, &made_up).await;
    assert_eq!(v["run"]["status"], "failed");
    assert_eq!(v["run"]["error"], "The model's answer could not be read.");
    // Guests get nothing.
    let (s, _) = w.send(&w.gus, "GET", &format!("/api/issues/{issue}/suggestions"), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

// ---- AI-44 ---------------------------------------------------------------------------------------

#[tokio::test]
async fn reasoning_is_readable_while_the_run_is_processing() {
    let w = world().await;
    w.enable().await;
    let gate = Arc::new(Semaphore::new(0));
    *w.model.gate.lock().unwrap() = Some(gate.clone());
    let issue = w.file(&w.eng, "Offline edits vanish after the sync reconnects", None);
    let started = w.ok(&w.bo, "POST", &format!("/api/issues/{issue}/suggestions/run"), None).await;
    assert!(matches!(started["run"]["status"].as_str(), Some("queued" | "processing")), "{started}");
    // While the model is still thinking, the steps so far are readable.
    let mut during = Value::Null;
    for _ in 0..400 {
        during = w.suggestions(&w.bo, &issue).await;
        if during["run"]["log"].as_array().is_some_and(|l| l.iter().any(|x| x.as_str().unwrap_or("").starts_with("Asking"))) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(during["run"]["status"], "processing", "{during}");
    let log: Vec<String> = during["run"]["log"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    assert!(log[0].starts_with("Compared ENG-"), "{log:?}");
    assert!(log.iter().any(|l| l.starts_with("Closest: ENG-") && l.contains("Sync drops offline edits after reconnect")), "{log:?}");
    assert!(log.iter().any(|l| l.contains("Similar issues point to") && l.contains("assignee Bo")), "{log:?}");
    assert!(during["suggestions"].as_array().unwrap().is_empty());
    gate.add_permits(1);
    let done = w.settled(&w.bo, &issue).await;
    assert_eq!(done["run"]["reasoning"], "The issue matches earlier sync reports; their owner, project and labels carry over.");
    let log = done["run"]["log"].as_array().unwrap();
    assert!(log.iter().any(|l| l.as_str().unwrap().ends_with("suggestions ready.")), "{log:?}");
    // Each suggestion carries its own reason.
    for s in done["suggestions"].as_array().unwrap() {
        assert!(!s["reason"].as_str().unwrap().is_empty(), "{s}");
    }
}

// ---- AI-45 ---------------------------------------------------------------------------------------

#[tokio::test]
async fn behaviour_per_property_hides_auto_applies_and_narrows_and_sub_teams_inherit() {
    let w = world().await;
    w.enable().await;
    // ENG: assignee auto-applies; labels hidden except Sync, which is shown.
    let v = w
        .ok(&w.ada, "PUT", &format!("/api/teams/{}/triage-ai", w.eng), Some(json!({"behaviours": {"assignee": {"mode": "auto_apply"}, "label": {"mode": "hide", "values": {w.label("Sync"): "show"}}}})))
        .await;
    assert_eq!(v["effective"]["behaviours"]["assignee"]["mode"], "auto_apply");
    assert_eq!(v["effective"]["behaviours"]["project"]["mode"], "show");
    // Bad input is refused.
    let (s, _) = w.send(&w.ada, "PUT", &format!("/api/teams/{}/triage-ai", w.eng), Some(json!({"behaviours": {"priority": {"mode": "show"}}}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = w.send(&w.ada, "PUT", &format!("/api/teams/{}/triage-ai", w.eng), Some(json!({"behaviours": {"label": {"mode": "always"}}}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Members of a team that keeps settings to owners can't change it.
    w.store.mutate(&w.ada, None, &[m("teams", &w.eng, "update", json!({"owner_only_config": true}))]).unwrap();
    let (s, _) = w.send(&w.bo, "PUT", &format!("/api/teams/{}/triage-ai", w.eng), Some(json!({"behaviours": {"assignee": {"mode": "show"}}}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    let issue = w.file(&w.eng, "Offline edits vanish after the sync reconnects", None);
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.bo, &issue).await;
    assert_eq!(w.issue(&issue)["assignee_id"], json!(w.bo), "auto-applied");
    let a = w.pick(&v, "assignee");
    assert_eq!(a[0]["state"], "auto_applied");
    assert_eq!(a[0]["decided_by"], "system-triage-ai");
    let actor: String = w.store.with_conn(|c| c.query_row("SELECT actor_id FROM ops WHERE entity = 'issues' AND entity_id = ?1 ORDER BY seq DESC LIMIT 1", [&issue], |r| r.get(0))).unwrap();
    assert_eq!(actor, "system-triage-ai");
    let labels: Vec<&str> = w.pick(&v, "label").iter().map(|l| l["value"]["name"].as_str().unwrap()).collect();
    assert_eq!(labels, vec!["Sync"], "Bug is hidden, Sync is narrowed to show");
    assert!(!w.prompts().last().unwrap().contains(&w.label("Bug")), "hidden values aren't offered to the model");

    // A sub-team inherits ENG's behaviour, property by property.
    let sub = uid();
    w.store.mutate(&w.ada, None, &[m("teams", &sub, "create", json!({"key": "SYN", "name": "Sync squad", "parent_team_id": w.eng}))]).unwrap();
    w.store.mutate(&w.ada, None, &[m("team_members", &uid(), "create", json!({"team_id": sub, "user_id": w.bo}))]).unwrap();
    let v = w.ok(&w.ada, "GET", &format!("/api/teams/{sub}/triage-ai"), None).await;
    assert_eq!(v["effective"]["behaviours"]["assignee"]["mode"], "auto_apply");
    assert_eq!(v["effective"]["behaviours"]["assignee"]["from_name"], "Engineering");
    assert_eq!(v["parent_team_id"], json!(w.eng));
    let child_issue = w.file(&sub, "Offline edits vanish when sync reconnects", None);
    assert_eq!(w.state_type(&child_issue), "triage");
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.bo, &child_issue).await;
    assert_eq!(w.pick(&v, "assignee")[0]["state"], "auto_applied", "{v}");
    // ...until it overrides one; the rest still comes from ENG.
    let v = w.ok(&w.ada, "PUT", &format!("/api/teams/{sub}/triage-ai"), Some(json!({"behaviours": {"assignee": {"mode": "show"}}}))).await;
    assert_eq!(v["effective"]["behaviours"]["assignee"]["from"], json!(sub));
    assert_eq!(v["effective"]["behaviours"]["label"]["from"], json!(w.eng));
    let second = w.file(&sub, "Sync reconnect drops offline edits", None);
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.bo, &second).await;
    assert_eq!(w.pick(&v, "assignee")[0]["state"], "pending");
    assert!(w.issue(&second)["assignee_id"].is_null());
    // Clearing the override goes back to the parent's.
    let v = w.ok(&w.ada, "PUT", &format!("/api/teams/{sub}/triage-ai"), Some(json!({"behaviours": {"assignee": null}}))).await;
    assert_eq!(v["effective"]["behaviours"]["assignee"]["mode"], "auto_apply");
    let audited: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type = 'team.triage_ai_settings_changed'", [], |r| r.get(0))).unwrap();
    assert_eq!(audited, 3);
}

// ---- AI-46 ---------------------------------------------------------------------------------------

#[tokio::test]
async fn admins_switch_it_on_teams_opt_out_or_keep_to_their_subtree() {
    let w = world().await;
    // Off by default: nothing runs, and "Find suggestions" says why.
    let off = w.file(&w.eng, "Offline edits vanish after the sync reconnects", None);
    triage_ai::tick(&w.store).await;
    assert!(w.suggestions(&w.bo, &off).await["run"].is_null());
    let (s, v) = w.send(&w.bo, "POST", &format!("/api/issues/{off}/suggestions/run"), None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"]["message"].as_str().unwrap().contains("An admin can turn them on"), "{v}");
    // Only admins switch it on.
    let (s, _) = w.send(&w.bo, "PUT", "/api/triage-ai/settings", Some(json!({"enabled": true}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    w.enable().await;
    assert_eq!(w.ok(&w.bo, "GET", "/api/triage-ai/settings", None).await["enabled"], true);
    let audited: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type = 'workspace.triage_ai_settings_changed'", [], |r| r.get(0))).unwrap();
    assert_eq!(audited, 1);

    // A team opts out; its sub-teams follow.
    w.ok(&w.ada, "PUT", &format!("/api/teams/{}/triage-ai", w.mob), Some(json!({"enabled": false}))).await;
    let sub = uid();
    w.store.mutate(&w.ada, None, &[m("teams", &sub, "create", json!({"key": "IOS", "name": "iOS", "parent_team_id": w.mob}))]).unwrap();
    let v = w.ok(&w.ada, "GET", &format!("/api/teams/{sub}/triage-ai"), None).await;
    assert_eq!(v["effective"]["enabled"], false);
    assert_eq!(v["effective"]["enabled_from_name"], "Mobile");
    let mob_issue = w.file(&w.mob, "Launch crash on the newest iPhones", None);
    let sub_issue = w.file(&sub, "Launch crash on iPads", None);
    triage_ai::tick(&w.store).await;
    assert!(w.suggestions(&w.cy, &mob_issue).await["run"].is_null());
    assert!(w.suggestions(&w.ada, &sub_issue).await["run"].is_null());
    let (s, v) = w.send(&w.cy, "POST", &format!("/api/issues/{mob_issue}/suggestions/run"), None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");

    // "Include suggestions from" the team and its sub-teams only: other teams' issues are never
    // compared, so nothing from Mobile is offered or shown to the model.
    let crash = w.file(&w.eng, "App crashes on launch since the iOS update", None);
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.ada, &crash).await;
    assert_eq!(w.pick(&v, "team").len(), 1, "with the whole workspace in scope Mobile is suggested: {v}");
    w.ok(&w.ada, "PUT", &format!("/api/teams/{}/triage-ai", w.eng), Some(json!({"scope": "team"}))).await;
    w.ok(&w.ada, "POST", &format!("/api/issues/{crash}/suggestions/run"), None).await;
    let v = w.settled(&w.ada, &crash).await;
    assert!(w.pick(&v, "team").is_empty(), "{v}");
    assert!(w.pick(&v, "related").is_empty() && w.pick(&v, "duplicate").is_empty(), "{v}");
    let prompt = w.prompts().last().unwrap().clone();
    assert!(!prompt.contains("iOS app crashes on launch"), "a Mobile issue reached the model");
    assert!(v["run"]["log"][0].as_str().unwrap().contains("Engineering and its sub-teams"), "{v}");
    // Switching off stops new runs everywhere.
    w.ok(&w.ada, "PUT", "/api/triage-ai/settings", Some(json!({"enabled": false}))).await;
    let later = w.file(&w.eng, "Sync loses edits again", None);
    triage_ai::tick(&w.store).await;
    assert!(w.suggestions(&w.bo, &later).await["run"].is_null());
}

// ---- AI-47 ---------------------------------------------------------------------------------------

#[tokio::test]
async fn similar_issues_are_flagged_as_duplicates_or_related_to_accept_or_dismiss() {
    let w = world().await;
    w.enable().await;
    // A private team's issue that reads the same is never offered to people outside it.
    let (hidden, hs) = seed::create_team(&w.store, &w.ada, "SEC", "Security", "#222").unwrap();
    w.store.mutate(&w.ada, None, &[m("teams", &hidden, "update", json!({"private": true}))]).unwrap();
    let todo = hs.iter().find(|(n, _)| n == "Todo").unwrap().1.clone();
    w.store.mutate(&w.ada, None, &[m("issues", &uid(), "create", json!({"team_id": hidden, "title": "Sync drops offline edits after reconnect", "state_id": todo}))]).unwrap();

    let dup = w.file(&w.eng, "Sync drops offline edits after reconnect", None);
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.bo, &dup).await;
    let d = w.pick(&v, "duplicate");
    assert_eq!(d.len(), 1, "{v}");
    assert_eq!(d[0]["value"]["name"], "Sync drops offline edits after reconnect");
    assert!(d[0]["value"]["identifier"].as_str().unwrap().starts_with("ENG-"), "never the Security issue: {v}");
    assert!(d[0]["score"].as_f64().unwrap() > 0.9);
    assert!(d[0]["reason"].as_str().unwrap().starts_with("Describes the same problem"));
    let related = w.pick(&v, "related");
    assert!(!related.is_empty(), "{v}");
    assert!(!w.prompts().last().unwrap().contains("SEC-"), "the private issue never reaches the model");

    // Dismiss one relation, accept another, then accept the duplicate.
    let r0 = related[0]["id"].as_str().unwrap().to_string();
    w.ok(&w.bo, "POST", &format!("/api/suggestions/{r0}/decline"), None).await;
    if let Some(r1) = related.get(1) {
        let target = r1["value_id"].as_str().unwrap().to_string();
        w.ok(&w.bo, "POST", &format!("/api/suggestions/{}/accept", r1["id"].as_str().unwrap()), None).await;
        let n: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issue_relations WHERE issue_id = ?1 AND related_issue_id = ?2 AND type = 'related'", [&dup, &target], |r| r.get(0))).unwrap();
        assert_eq!(n, 1);
    }
    let canonical = d[0]["value_id"].as_str().unwrap().to_string();
    w.ok(&w.bo, "POST", &format!("/api/suggestions/{}/accept", d[0]["id"].as_str().unwrap()), None).await;
    let n: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issue_relations WHERE issue_id = ?1 AND related_issue_id = ?2 AND type = 'duplicate'", [&dup, &canonical], |r| r.get(0))).unwrap();
    assert_eq!(n, 1, "marked a duplicate");
    assert_eq!(w.state_type(&dup), "canceled", "moved to Duplicate");
    let after = w.suggestions(&w.bo, &dup).await;
    let states: HashMap<String, String> = after["suggestions"].as_array().unwrap().iter().map(|s| (s["id"].as_str().unwrap().to_string(), s["state"].as_str().unwrap().to_string())).collect();
    assert_eq!(states[&r0], "declined");
    // Someone who can't see a suggested issue doesn't get that suggestion.
    w.store.mutate(&w.ada, None, &[m("teams", &w.eng, "update", json!({"private": true}))]).unwrap();
    let (s, _) = w.send(&w.olly, "GET", &format!("/api/issues/{dup}/suggestions"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// ---- AI-48 ---------------------------------------------------------------------------------------

#[tokio::test]
async fn guidance_from_every_level_reaches_the_model_nearest_first() {
    let w = world().await;
    w.enable().await;
    w.ok(&w.ada, "PUT", "/api/triage-ai/settings", Some(json!({"guidance": "Prefer labels over projects."}))).await;
    w.ok(&w.ada, "PUT", &format!("/api/teams/{}/triage-ai", w.eng), Some(json!({"guidance": "Bo owns sync; Cy owns design."}))).await;
    let sub = uid();
    w.store.mutate(&w.ada, None, &[m("teams", &sub, "create", json!({"key": "SYN", "name": "Sync squad", "parent_team_id": w.eng}))]).unwrap();
    w.ok(&w.ada, "PUT", &format!("/api/teams/{sub}/triage-ai"), Some(json!({"guidance": "Never suggest the Offline mode project here."}))).await;
    let v = w.ok(&w.ada, "GET", &format!("/api/teams/{sub}/triage-ai"), None).await;
    let levels: Vec<&str> = v["effective"]["guidance"].as_array().unwrap().iter().map(|g| g["level"].as_str().unwrap()).collect();
    assert_eq!(levels, vec!["team", "parent team", "workspace"]);
    let issue = w.file(&sub, "Offline edits vanish when sync reconnects", None);
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.ada, &issue).await;
    let prompt = w.prompts().last().unwrap().clone();
    let (a, b, c) = (prompt.find("Never suggest the Offline").unwrap(), prompt.find("Bo owns sync").unwrap(), prompt.find("Prefer labels").unwrap());
    assert!(a < b && b < c, "nearest level first");
    assert!(prompt.contains("most local first (it weighs most)"));
    assert!(prompt.contains("when levels disagree, the first (most local) level wins"));
    assert!(v["run"]["log"].as_array().unwrap().iter().any(|l| l.as_str().unwrap() == "Following guidance from team (Sync squad), then parent team (Engineering), then workspace."), "{v}");
    let (s, _) = w.send(&w.ada, "PUT", "/api/triage-ai/settings", Some(json!({"guidance": "x".repeat(2001)}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

// ---- AI-49 ---------------------------------------------------------------------------------------

#[tokio::test]
async fn find_suggestions_runs_on_any_issue_not_just_triage() {
    let w = world().await;
    w.enable().await;
    let backlog = uid();
    w.store.mutate(&w.bo, None, &[m("issues", &backlog, "create", json!({"team_id": w.eng, "title": "Offline edits vanish after sync reconnect", "state_id": w.state("ENG", "Backlog")}))]).unwrap();
    triage_ai::tick(&w.store).await;
    assert!(w.suggestions(&w.bo, &backlog).await["run"].is_null(), "only triage arrivals run by themselves");
    let (s, v) = w.send(&w.bo, "POST", &format!("/api/issues/{backlog}/suggestions/run"), None).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let v = w.settled(&w.bo, &backlog).await;
    assert_eq!(v["run"]["trigger"], "manual");
    assert!(!w.pick(&v, "related").is_empty() || !w.pick(&v, "duplicate").is_empty(), "{v}");
    assert!(!w.pick(&v, "assignee").is_empty());
    // The run is billed to who asked.
    let who: String = w.store.with_conn(|c| c.query_row("SELECT user_id FROM ai_usage WHERE feature = 'triage_suggestions' ORDER BY rowid DESC LIMIT 1", [], |r| r.get(0))).unwrap();
    assert_eq!(who, w.bo);
    let (s, _) = w.send(&w.gus, "POST", &format!("/api/issues/{backlog}/suggestions/run"), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    w.store.mutate(&w.ada, None, &[m("teams", &w.eng, "update", json!({"private": true}))]).unwrap();
    let (s, _) = w.send(&w.olly, "POST", &format!("/api/issues/{backlog}/suggestions/run"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// ---- AI-50 ---------------------------------------------------------------------------------------

#[tokio::test]
async fn quick_hints_need_no_model_and_work_with_suggestions_off() {
    let w = world().await;
    // Suggestions are off and the model is never called.
    let q = |text: &str| format!("/api/triage-ai/hints?team_id={}&text={}", w.eng, text.replace(' ', "%20"));
    let v = w.ok(&w.bo, "GET", &q("offline edits vanish after sync reconnect"), None).await;
    let hints = v["hints"].as_array().unwrap();
    let top = |prop: &str| hints.iter().find(|h| h["property"] == prop).map(|h| h["value"]["name"].as_str().unwrap().to_string());
    assert_eq!(top("assignee").as_deref(), Some("Bo"), "{v}");
    assert_eq!(top("project").as_deref(), Some("Offline mode"));
    assert_eq!(top("label").as_deref(), Some("Sync"));
    assert_eq!(v["similar"][0]["title"], "Sync drops offline edits after reconnect");
    // A label named in the text is hinted even without history.
    let v = w.ok(&w.bo, "GET", &q("design review of the bug tracker"), None).await;
    let names: Vec<&str> = v["hints"].as_array().unwrap().iter().filter(|h| h["property"] == "label").map(|h| h["value"]["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"Design") && names.contains(&"Bug"), "{v}");
    // Mobile's assignee and labels from Mobile's history are only hinted when they fit the team.
    let v = w.ok(&w.bo, "GET", &format!("/api/triage-ai/hints?team_id={}&text=crash%20on%20launch", w.mob), None).await;
    assert!(v["hints"].as_array().unwrap().iter().any(|h| h["property"] == "assignee" && h["value"]["name"] == "Cy"), "{v}");
    assert!(w.model.seen.lock().unwrap().is_empty(), "no model call");
    // An empty text gives nothing; another team's private history isn't used.
    assert!(w.ok(&w.bo, "GET", &q("the a"), None).await["hints"].as_array().unwrap().is_empty());
    let (s, _) = w.send(&w.gus, "GET", &q("sync"), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = w.send(&w.bo, "GET", "/api/triage-ai/hints?team_id=nope&text=sync", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

// ---- wave 24 fixes -----------------------------------------------------------------------------

/// A run's log and reasoning name the similar issues it compared. Someone who reaches the issue
/// only through a share sees the suggestions they can act on, without the log, the reasoning or
/// the reasons; everyone else gets the lines that name no issue hidden from them.
#[tokio::test]
async fn run_logs_and_reasoning_are_filtered_for_each_viewer() {
    let w = world().await;
    w.enable().await;
    let (sec, ss) = seed::create_team(&w.store, &w.ada, "SEC", "Security", "#222").unwrap();
    w.store.mutate(&w.ada, None, &[m("teams", &sec, "update", json!({"private": true, "issue_sharing": "owners"}))]).unwrap();
    let todo = ss.iter().find(|(n, _)| n == "Todo").unwrap().1.clone();
    w.store.mutate(&w.ada, None, &[m("issues", &uid(), "create", json!({"team_id": sec, "title": "Signing key rotation leaks the old key", "state_id": todo}))]).unwrap();
    let issue = uid();
    w.store.mutate(&w.ada, None, &[m("issues", &issue, "create", json!({"team_id": sec, "title": "Signing key rotation leaks the previous key", "state_id": todo}))]).unwrap();
    let (s, v) = w.send(&w.ada, "POST", &format!("/api/issues/{issue}/suggestions/run"), None).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let mine = w.settled(&w.ada, &issue).await;
    let log = mine["run"]["log"].to_string();
    assert!(log.contains("Closest: SEC-1 Signing key rotation leaks the old key"), "{log}");

    // Shared with Olly, who is not in SEC.
    w.store.mutate(&w.ada, None, &[m("issue_shares", &uid(), "create", json!({"issue_id": issue, "user_id": w.olly}))]).unwrap();
    let theirs = w.suggestions(&w.olly, &issue).await;
    assert_eq!(theirs["run"]["log"], json!([]), "{theirs}");
    assert!(theirs["run"]["reasoning"].is_null(), "{theirs}");
    assert_eq!(theirs["run"]["details_hidden"], true);
    assert!(!theirs.to_string().contains("leaks the old key"), "{theirs}");
    assert!(theirs["suggestions"].as_array().unwrap().iter().all(|s| s["reason"] == "" && s["kind"] != "team" && s["kind"] != "project"), "{theirs}");

    // Bo sees ENG but not SEC: a reasoning that names SEC-1 is left out for him, kept for Ada.
    *w.model.script.lock().unwrap() = Some(json!({"reasoning": "Same root cause as SEC-1, in the sync engine.", "suggestions": [], "relations": []}).to_string());
    let eng = w.file(&w.eng, "Offline edits vanish when sync reconnects", None);
    triage_ai::tick(&w.store).await;
    let bo = w.settled(&w.bo, &eng).await;
    assert!(bo["run"]["reasoning"].is_null(), "{bo}");
    assert!(bo["run"]["log"].as_array().unwrap().len() >= 2, "the other lines stay: {bo}");
    assert_eq!(w.suggestions(&w.ada, &eng).await["run"]["reasoning"], "Same root cause as SEC-1, in the sync engine.");
}

/// Two accepts at once apply a suggestion once: the decision is claimed in one conditional
/// update before anything is applied.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_accepts_apply_a_suggestion_once() {
    let w = world().await;
    w.enable().await;
    let issue = w.file(&w.eng, "Offline edits disappear after sync reconnect", None);
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.bo, &issue).await;
    let related = w.pick(&v, "related");
    let r = related.first().or(w.pick(&v, "duplicate").first()).copied().expect("a similar issue");
    let (sid, kind) = (r["id"].as_str().unwrap().to_string(), r["kind"].as_str().unwrap().to_string());
    let mut tasks = vec![];
    for _ in 0..16 {
        let router = w.router.clone();
        let token = w.tok[&w.bo].clone();
        let path = format!("/api/suggestions/{sid}/accept");
        tasks.push(tokio::spawn(async move {
            let req = Request::builder().method("POST").uri(path).header("authorization", format!("Bearer {token}")).body(Body::empty()).unwrap();
            router.oneshot(req).await.unwrap().status()
        }));
    }
    let mut ok = 0;
    for t in tasks {
        let s = t.await.unwrap();
        assert!(s == StatusCode::OK || s == StatusCode::CONFLICT, "{s}");
        ok += usize::from(s == StatusCode::OK);
    }
    assert_eq!(ok, 1, "one accept wins");
    let n: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issue_relations WHERE issue_id = ?1 AND type = ?2", [&issue, &kind], |r| r.get(0))).unwrap();
    assert_eq!(n, 1, "one {kind} relation");
}

/// Once a duplicate suggestion is accepted, the issue's other pending suggestions no longer
/// apply: they leave the pane, and accepting one is refused.
#[tokio::test]
async fn accepting_a_duplicate_retires_the_other_pending_suggestions() {
    let w = world().await;
    w.enable().await;
    let dup = w.file(&w.eng, "Sync drops offline edits after reconnect", None);
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.bo, &dup).await;
    let d = w.pick(&v, "duplicate")[0]["id"].as_str().unwrap().to_string();
    let others: Vec<String> = v["suggestions"].as_array().unwrap().iter().filter(|s| s["state"] == "pending" && s["id"] != d.as_str()).map(|s| s["id"].as_str().unwrap().to_string()).collect();
    assert!(!others.is_empty(), "{v}");
    let after = w.ok(&w.bo, "POST", &format!("/api/suggestions/{d}/accept"), None).await;
    let pending: Vec<&Value> = after["suggestions"].as_array().unwrap().iter().filter(|s| s["state"] == "pending").collect();
    assert!(pending.is_empty(), "nothing left to decide on a duplicate: {after}");
    let (s, v) = w.send(&w.bo, "POST", &format!("/api/suggestions/{}/accept", others[0]), None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"]["message"], "this suggestion no longer applies");
}

/// A triage issue from before suggestions were switched on never gets a run by itself: the
/// answer says no run is expected (the pane offers "Find suggestions" instead of waiting). One
/// that arrives afterwards expects its run until it has one.
#[tokio::test]
async fn only_issues_that_arrive_after_the_switch_expect_a_run() {
    let w = world().await;
    let before = w.file(&w.eng, "Offline edits vanish after sync reconnect", None);
    // Timestamps are milliseconds: switch on strictly after it was filed.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    w.enable().await;
    let v = w.suggestions(&w.bo, &before).await;
    assert_eq!((v["enabled"].as_bool(), v["run"].is_null(), v["run_expected"].as_bool()), (Some(true), true, Some(false)), "{v}");
    triage_ai::tick(&w.store).await;
    assert!(w.suggestions(&w.bo, &before).await["run"].is_null(), "still no run by itself");

    // Created after the switch (a later timestamp than when it was switched on).
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let after = w.file(&w.eng, "Sync loses edits made offline", None);
    let v = w.suggestions(&w.bo, &after).await;
    assert_eq!(v["run_expected"], true, "{v}");
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.bo, &after).await;
    assert_eq!(v["run_expected"], false, "it has its run: {v}");
}

// ---- AI-47: semantic similarity through an embeddings model --------------------------------------

/// A mock embeddings endpoint (the OpenAI `/embeddings` shape): each text becomes a vector over
/// a few meanings, so texts that say the same thing in different words land close together.
async fn mock_embeddings() -> (String, Arc<Mutex<Vec<Value>>>) {
    let seen = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let app = Router::new().fallback(move |uri: Uri, headers: axum::http::HeaderMap, body: String| {
        let seen = s2.clone();
        async move {
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            seen.lock().unwrap().push(json!({"path": uri.path(), "auth": headers.get("authorization").and_then(|v| v.to_str().ok()), "body": body.clone()}));
            const MEANINGS: &[&[&str]] = &[
                &["login", "log in", "sign in", "authenticate", "password", "credential", "account"],
                &["sync", "offline", "reconnect"],
                &["dark mode", "colour", "color", "theme"],
                &["crash", "launch"],
            ];
            let data: Vec<Value> = body["input"].as_array().cloned().unwrap_or_default().iter().enumerate().map(|(i, t)| {
                let t = t.as_str().unwrap_or("").to_lowercase();
                let mut v: Vec<f64> = MEANINGS.iter().map(|words| words.iter().filter(|w| t.contains(*w)).count() as f64).collect();
                v.push(0.05);
                json!({"object": "embedding", "index": i, "embedding": v})
            }).collect();
            axum::Json(json!({"object": "list", "data": data, "model": body["model"]}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/v1"), seen)
}

#[tokio::test]
async fn an_embeddings_model_finds_duplicates_worded_differently() {
    let w = world().await;
    w.enable().await;
    let todo = w.state("ENG", "Todo");
    let login = uid();
    w.store.mutate(&w.ada, None, &[m("issues", &login, "create", json!({"team_id": w.eng, "title": "Login fails after resetting credentials", "state_id": todo}))]).unwrap();

    // Wording alone: nothing in common, so no duplicate.
    let first = w.file(&w.eng, "Can't authenticate since I changed my password", None);
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.bo, &first).await;
    assert!(w.pick(&v, "duplicate").is_empty(), "the built-in embedder compares words: {v}");

    // An admin points similarity at an embeddings model.
    let (base, seen) = mock_embeddings().await;
    let conn = w.ok(&w.ada, "POST", "/api/ai/providers", Some(json!({"kind": "openai_compatible", "name": "Embeddings", "api_key": "sk-embed", "base_url": base, "enabled": false}))).await;
    let pid = conn["id"].as_str().or(conn["provider"]["id"].as_str()).unwrap_or_else(|| panic!("{conn}")).to_string();
    let (s, _) = w.send(&w.bo, "PUT", "/api/triage-ai/similarity", Some(json!({"provider_id": pid, "model": "embed-small"}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "admins only");
    let (s, bad) = w.send(&w.ada, "PUT", "/api/triage-ai/similarity", Some(json!({"provider_id": "nope", "model": "embed-small"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    let set = w.ok(&w.ada, "PUT", "/api/triage-ai/similarity", Some(json!({"provider_id": pid, "model": "embed-small"}))).await;
    assert_eq!(set["mode"], "semantic");
    assert_eq!(set["model"], "embed-small");
    let got = w.ok(&w.bo, "GET", "/api/triage-ai/similarity", None).await;
    assert_eq!(got["mode"], "semantic", "members can read which comparison runs");
    assert!(got.get("api_key").is_none());

    let second = w.file(&w.eng, "Can't authenticate since I changed my password", Some("It just says no."));
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.bo, &second).await;
    let d = w.pick(&v, "duplicate");
    assert!(d.iter().any(|s| s["value_id"] == json!(login)), "the same problem in other words is a likely duplicate: {v}");
    let log = v["run"]["log"].to_string();
    assert!(log.contains("embed-small"), "the log says meaning was compared with the model: {log}");
    let calls = seen.lock().unwrap().clone();
    assert!(!calls.is_empty());
    assert_eq!(calls[0]["path"], "/v1/embeddings");
    assert_eq!(calls[0]["auth"], "Bearer sk-embed");
    assert_eq!(calls[0]["body"]["model"], "embed-small");
    let embedded_before: usize = calls.iter().map(|c| c["body"]["input"].as_array().map(Vec::len).unwrap_or(0)).sum();
    // Vectors are kept: the next run embeds only what's new.
    let third = w.file(&w.eng, "Sync loses my offline changes", None);
    triage_ai::tick(&w.store).await;
    let v = w.settled(&w.bo, &third).await;
    let calls = seen.lock().unwrap().clone();
    let embedded_after: usize = calls.iter().map(|c| c["body"]["input"].as_array().map(Vec::len).unwrap_or(0)).sum();
    assert!(embedded_after - embedded_before <= 2, "only the new issue (and nothing already embedded): {embedded_before} -> {embedded_after}");
    assert!(!w.pick(&v, "duplicate").is_empty() || !w.pick(&v, "related").is_empty(), "{v}");
    // Switching it off goes back to comparing words.
    w.ok(&w.ada, "PUT", "/api/triage-ai/similarity", Some(json!({"provider_id": null}))).await;
    let off = w.ok(&w.ada, "GET", "/api/triage-ai/similarity", None).await;
    assert_eq!(off["mode"], "wording");
}
