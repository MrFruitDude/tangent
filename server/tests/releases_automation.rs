//! Release permissions and automations (`releases.rs`, `release_ci.rs`): pipeline teams and who
//! edits a pipeline (RLS-04), carrying open issues to the next release (RLS-05), status
//! automations on completion honoring pull-request state (RLS-10), pull-request-linked release
//! membership (RLS-11), per-pipeline access keys (RLS-15), path filters (RLS-16) and the CI
//! endpoints the `tangent-release` CLI calls (RLS-17; the CLI itself: `tests/release_cli.rs`).

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::github::sign;
use tangent_server::store::{Mutation, Op};
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}-{}", uuid::Uuid::new_v4()), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Ada an admin; Olive owns ENG and WEB; Erin owns ENG only; Mo a member of both; Gus a guest.
struct W {
    store: Arc<Store>,
    router: Router,
    secret_key: String,
    ada: String,
    olive: String,
    erin: String,
    mo: String,
    gus: String,
    eng: String,
    web: String,
    tok: HashMap<String, String>,
}

fn world() -> W {
    let store = Store::open_memory().unwrap();
    let user = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let ada = user("Ada Admin", "ada@example.com", "admin");
    let olive = user("Olive Owner", "olive@example.com", "member");
    let erin = user("Erin Eng", "erin@example.com", "member");
    let mo = user("Mo Member", "mo@example.com", "member");
    let gus = user("Gus Guest", "gus@example.com", "guest");
    let (eng, _) = seed::create_team(&store, &ada, "ENG", "Engineering", "#000").unwrap();
    let (web, _) = seed::create_team(&store, &ada, "WEB", "Web", "#000").unwrap();
    for (team, u, role) in [(&eng, &olive, "owner"), (&web, &olive, "owner"), (&eng, &erin, "owner"), (&eng, &mo, "member"), (&web, &mo, "member"), (&eng, &gus, "member")] {
        store.mutate(&ada, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": u, "role": role}))]).unwrap();
    }
    let mut tok = HashMap::new();
    for u in [&ada, &olive, &erin, &mo, &gus] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let secret_key = format!("test-{}", uid());
    let mut config = Config::new("http://tangent.test");
    config.github_webhook_secret = Some(secret_key.clone());
    let router = router_full(store.clone(), config, AuthConfig::new(None, "http://tangent.test", mailer));
    W { store, router, secret_key, ada, olive, erin, mo, gus, eng, web, tok }
}

impl W {
    fn one(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map_err(|e| e.message)
    }

    fn create(&self, actor: &str, entity: &str, data: Value) -> String {
        let id = uid();
        self.one(actor, entity, &id, "create", data).unwrap_or_else(|e| panic!("create {entity}: {e}"));
        id
    }

    fn rows(&self, entity: &str) -> Vec<Value> {
        self.store.bootstrap().unwrap()["entities"][entity].as_array().cloned().unwrap_or_default()
    }

    fn row(&self, entity: &str, id: &str) -> Value {
        self.rows(entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
    }

    fn state(&self, team: &str, kind: &str) -> String {
        self.rows("workflow_states").into_iter().find(|s| s["team_id"] == team && s["type"] == kind).unwrap()["id"].as_str().unwrap().to_string()
    }

    fn issue(&self, team: &str, title: &str, kind: &str) -> String {
        let state = self.state(team, kind);
        self.create(&self.ada, "issues", json!({"team_id": team, "title": title, "state_id": state}))
    }

    fn state_type(&self, issue: &str) -> String {
        let st = self.row("issues", issue)["state_id"].as_str().unwrap().to_string();
        self.row("workflow_states", &st)["type"].as_str().unwrap().to_string()
    }

    fn stage(&self, pipeline: &str, kind: &str) -> String {
        self.rows("release_stages").into_iter().find(|s| s["pipeline_id"] == pipeline && s["type"] == kind).unwrap()["id"].as_str().unwrap().to_string()
    }

    fn releases_in(&self, pipeline: &str) -> Vec<Value> {
        self.rows("releases").into_iter().filter(|r| r["pipeline_id"] == pipeline).collect()
    }

    fn issues_in(&self, release: &str) -> Vec<String> {
        let mut v: Vec<String> = self.rows("issue_releases").into_iter().filter(|l| l["release_id"] == release).map(|l| l["issue_id"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    }

    fn add(&self, release: &str, issues: &[&String]) {
        for i in issues {
            self.create(&self.ada, "issue_releases", json!({"issue_id": i, "release_id": release}));
        }
    }

    fn complete(&self, release: &str) {
        let pipeline = self.row("releases", release)["pipeline_id"].as_str().unwrap().to_string();
        let done = self.stage(&pipeline, "completed");
        self.one(&self.ada, "releases", release, "update", json!({"stage_id": done})).unwrap();
    }

    fn pr(&self, issue: &str, url: &str, link: &str, state: &str, merge_sha: Option<&str>) -> String {
        let mut meta = json!({"link": link, "state": state, "repo": "tangent-dev/tangent", "number": 1});
        if let Some(s) = merge_sha {
            meta["merge_sha"] = json!(s);
        }
        let id = uid();
        // As the GitHub connector writes it: release rules trust only code-host attachments.
        self.store
            .mutate_connector(&self.ada, "github", &[m("attachments", &id, "create", json!({"issue_id": issue, "kind": "pull_request", "url": url, "title": "PR", "metadata": meta}))])
            .unwrap_or_else(|e| panic!("pr: {}", e.message));
        id
    }

    /// The same attachment written by a person (`/api/mutate`, the compatible API or MCP).
    fn pr_by(&self, actor: &str, issue: &str, url: &str, link: &str, state: &str, merge_sha: Option<&str>) -> Result<String, String> {
        let mut meta = json!({"link": link, "state": state, "repo": "tangent-dev/tangent", "number": 1});
        if let Some(s) = merge_sha {
            meta["merge_sha"] = json!(s);
        }
        let id = uid();
        self.one(actor, "attachments", &id, "create", json!({"issue_id": issue, "kind": "pull_request", "url": url, "title": "PR", "metadata": meta}))?;
        Ok(id)
    }

    async fn send(&self, auth: Option<&str>, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(a) = auth {
            req = req.header("authorization", format!("Bearer {a}"));
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn http(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let t = self.tok[user].clone();
        self.send(Some(&t), method, path, body).await
    }

    async fn deliver(&self, event: &str, payload: &Value) -> Value {
        let body = serde_json::to_vec(payload).unwrap();
        let req = Request::post("/api/github/webhook")
            .header("content-type", "application/json")
            .header("x-github-event", event)
            .header("x-hub-signature-256", sign(&self.secret_key, &body))
            .body(Body::from(body))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        assert_eq!(status, StatusCode::OK, "{v}");
        v
    }

    async fn key(&self, user: &str, pipeline: &str) -> String {
        let (s, b) = self.http(user, "POST", &format!("/api/releases/pipelines/{pipeline}/keys"), Some(json!({"name": "GitHub Actions"}))).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        b["key"].as_str().unwrap().to_string()
    }
}

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/github/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

// MARK: RLS-04

/// A pipeline linked to teams is edited by admins and by people who own every linked team; one
/// with no teams stays with admins (or whoever the workspace permission lets).
#[tokio::test]
async fn only_admins_or_owners_of_every_linked_team_edit_a_pipeline() {
    let w = world();
    let p = w.create(&w.ada, "release_pipelines", json!({"name": "Mobile", "type": "scheduled", "team_ids": [w.eng, w.web]}));
    // Erin owns ENG but not WEB: refused. Mo owns neither: refused. Olive owns both: allowed.
    let e = w.one(&w.erin, "release_pipelines", &p, "update", json!({"name": "Erin's"})).unwrap_err();
    assert!(e.contains("every team linked"), "{e}");
    assert!(w.one(&w.mo, "release_pipelines", &p, "update", json!({"name": "Mo's"})).is_err());
    w.one(&w.olive, "release_pipelines", &p, "update", json!({"name": "Mobile apps"})).unwrap();
    // The same for stages and deleting.
    assert!(w.one(&w.erin, "release_stages", &uid(), "create", json!({"pipeline_id": p, "name": "QA", "type": "started"})).is_err());
    w.create(&w.olive, "release_stages", json!({"pipeline_id": p, "name": "QA", "type": "started"}));
    assert!(w.one(&w.erin, "release_pipelines", &p, "update", json!({"deleted_at": "now"})).is_err());
    // Olive narrows it to ENG: now Erin owns every linked team and may edit it.
    w.one(&w.olive, "release_pipelines", &p, "update", json!({"team_ids": [w.eng]})).unwrap();
    w.one(&w.erin, "release_pipelines", &p, "update", json!({"name": "Mobile (ENG)"})).unwrap();
    // Erin can't link a team she doesn't own, nor take the last team away (teamless: admins).
    assert!(w.one(&w.erin, "release_pipelines", &p, "update", json!({"team_ids": [w.eng, w.web]})).is_err());
    assert!(w.one(&w.erin, "release_pipelines", &p, "update", json!({"team_ids": []})).is_err());
    // Admins always may; a teamless pipeline is theirs alone; guests never.
    w.one(&w.ada, "release_pipelines", &p, "update", json!({"team_ids": []})).unwrap();
    assert!(w.one(&w.olive, "release_pipelines", &p, "update", json!({"name": "x"})).is_err());
    assert!(w.one(&w.gus, "release_pipelines", &p, "update", json!({"name": "x"})).is_err());
    // An owner may create a pipeline for the teams they own.
    w.create(&w.erin, "release_pipelines", json!({"name": "API", "type": "continuous", "team_ids": [w.eng]}));
    assert!(w.one(&w.erin, "release_pipelines", &uid(), "create", json!({"name": "Both", "team_ids": [w.eng, w.web]})).is_err());
    // Releases stay open to members.
    w.create(&w.mo, "releases", json!({"pipeline_id": p, "name": "1.0"}));
}

// MARK: RLS-05

#[test]
fn completing_a_scheduled_release_carries_open_issues_to_the_next_one() {
    let w = world();
    let p = w.create(&w.ada, "release_pipelines", json!({"name": "iOS", "type": "scheduled"}));
    assert_eq!(w.row("release_pipelines", &p)["carry_over"], json!(true), "on by default for scheduled pipelines");
    let r42 = w.create(&w.ada, "releases", json!({"pipeline_id": p, "name": "4.2", "target_date": "2027-01-10"}));
    let r43 = w.create(&w.ada, "releases", json!({"pipeline_id": p, "name": "4.3", "target_date": "2027-02-10"}));
    let (open, doing, done, canceled) = (w.issue(&w.eng, "Open", "unstarted"), w.issue(&w.eng, "Doing", "started"), w.issue(&w.eng, "Done", "completed"), w.issue(&w.eng, "Dropped", "canceled"));
    w.add(&r42, &[&open, &doing, &done, &canceled]);
    w.complete(&r42);
    let mut moved = vec![open.clone(), doing.clone()];
    moved.sort();
    let mut stayed = vec![done.clone(), canceled.clone()];
    stayed.sort();
    assert_eq!(w.issues_in(&r43), moved, "unfinished issues went to the next release");
    assert_eq!(w.issues_in(&r42), stayed, "finished and canceled issues stay on the shipped release");
    // No next release: one is made, named after the shipped one.
    w.complete(&r43);
    let made: Vec<Value> = w.releases_in(&p).into_iter().filter(|r| r["id"] != r42 && r["id"] != r43).collect();
    assert_eq!(made.len(), 1, "{made:?}");
    assert_eq!(made[0]["name"], "4.4");
    assert_eq!(made[0]["status"], "started");
    assert_eq!(w.issues_in(made[0]["id"].as_str().unwrap()), moved);
    // Off: open issues stay on the completed release.
    w.one(&w.ada, "release_pipelines", &p, "update", json!({"carry_over": false})).unwrap();
    let r44 = made[0]["id"].as_str().unwrap().to_string();
    w.complete(&r44);
    assert_eq!(w.issues_in(&r44), moved);
    assert_eq!(w.releases_in(&p).len(), 3);
    // Continuous pipelines have no such setting.
    let c = w.create(&w.ada, "release_pipelines", json!({"name": "Web", "type": "continuous"}));
    assert_eq!(w.row("release_pipelines", &c)["carry_over"], json!(false));
    assert!(w.one(&w.ada, "release_pipelines", &c, "update", json!({"carry_over": true})).is_err());
}

// MARK: RLS-10

#[test]
fn status_automations_move_issues_when_a_release_completes_honoring_pull_requests() {
    let w = world();
    let ios = w.create(&w.ada, "release_pipelines", json!({"name": "iOS", "type": "scheduled", "carry_over": false}));
    let webp = w.create(&w.ada, "release_pipelines", json!({"name": "Web", "type": "scheduled", "carry_over": false}));
    let done = w.state(&w.eng, "completed");
    // ENG: issues shipped in iOS releases become Done. Members set it; guests can't.
    assert!(w.one(&w.gus, "release_status_rules", &uid(), "create", json!({"team_id": w.eng, "state_id": done})).is_err());
    let rule = w.create(&w.mo, "release_status_rules", json!({"team_id": w.eng, "state_id": done, "pipeline_ids": [ios]}));
    assert!(w.one(&w.mo, "release_status_rules", &uid(), "create", json!({"team_id": w.eng, "state_id": w.state(&w.web, "completed")})).is_err(), "another team's status");

    let no_pr = w.issue(&w.eng, "No PR", "started");
    let merged_closing = w.issue(&w.eng, "Merged closing PR", "started");
    let still_open = w.issue(&w.eng, "Closing merged but a contributing PR open", "started");
    let contributing = w.issue(&w.eng, "Only a contributing PR", "started");
    let web_issue = w.issue(&w.web, "Web team issue", "started");
    w.pr(&merged_closing, "https://github.com/t/t/pull/1", "closes", "merged", None);
    w.pr(&still_open, "https://github.com/t/t/pull/2", "closes", "merged", None);
    w.pr(&still_open, "https://github.com/t/t/pull/3", "contributes", "open", None);
    w.pr(&contributing, "https://github.com/t/t/pull/4", "contributes", "merged", None);

    // A Web pipeline release completes: the rule is for iOS only.
    let rw = w.create(&w.ada, "releases", json!({"pipeline_id": webp, "name": "w1"}));
    w.add(&rw, &[&no_pr]);
    w.complete(&rw);
    assert_eq!(w.state_type(&no_pr), "started", "the rule is limited to iOS");

    let r = w.create(&w.ada, "releases", json!({"pipeline_id": ios, "name": "4.2"}));
    w.add(&r, &[&no_pr, &merged_closing, &still_open, &contributing, &web_issue]);
    w.complete(&r);
    assert_eq!(w.state_type(&no_pr), "completed", "no linked PR: moved");
    assert_eq!(w.state_type(&merged_closing), "completed", "merged closing PR: moved");
    assert_eq!(w.state_type(&still_open), "started", "a linked PR is still open: stays");
    assert_eq!(w.state_type(&contributing), "started", "contributing PRs only: stays");
    assert_eq!(w.state_type(&web_issue), "started", "WEB has no rule");
    // The move is the server's, recorded in history as Tangent's.
    let hist = w.rows("issue_history");
    assert!(
        hist.iter().any(|h| h["issue_id"] == no_pr && h["actor_id"] == "system-tangent") || w.row("issues", &no_pr)["completed_at"].is_string(),
        "moved by the system user"
    );
    // Disabled rules do nothing; a rule for every pipeline applies to Web too.
    w.one(&w.mo, "release_status_rules", &rule, "update", json!({"pipeline_ids": []})).unwrap();
    let late = w.issue(&w.eng, "Late", "started");
    let rw2 = w.create(&w.ada, "releases", json!({"pipeline_id": webp, "name": "w2"}));
    w.add(&rw2, &[&late]);
    w.complete(&rw2);
    assert_eq!(w.state_type(&late), "completed");
    w.one(&w.mo, "release_status_rules", &rule, "update", json!({"enabled": false})).unwrap();
    let later = w.issue(&w.eng, "Later", "started");
    let rw3 = w.create(&w.ada, "releases", json!({"pipeline_id": webp, "name": "w3"}));
    w.add(&rw3, &[&later]);
    w.complete(&rw3);
    assert_eq!(w.state_type(&later), "started");
}

/// Wave 26 fix: release automations go with their status and their team, freeze while the team
/// is retired or in Recently deleted, and don't move a deleted team's issues.
#[test]
fn release_automations_follow_their_team_and_status() {
    let w = world();
    let ios = w.create(&w.ada, "release_pipelines", json!({"name": "iOS", "type": "scheduled", "carry_over": false}));
    // Deleting the status a rule moves to deletes the rule (and the delete syncs).
    let shipped = w.create(&w.ada, "workflow_states", json!({"team_id": w.eng, "name": "Shipped", "type": "completed", "color": "#0a0", "position": 99}));
    let r1 = w.create(&w.mo, "release_status_rules", json!({"team_id": w.eng, "state_id": shipped}));
    let ops = w.one(&w.ada, "workflow_states", &shipped, "delete", json!({})).unwrap();
    assert!(w.row("release_status_rules", &r1).is_null(), "the rule went with its status");
    assert!(ops.iter().any(|o| o.entity == "release_status_rules" && o.kind == "delete" && o.id == r1), "replicas drop it");

    // A team removed for good takes its rules, and leaves the pipelines that named it.
    let (tmp, _) = seed::create_team(&w.store, &w.ada, "TMP", "Temp", "#000").unwrap();
    let r2 = w.create(&w.ada, "release_status_rules", json!({"team_id": tmp, "state_id": w.state(&tmp, "completed")}));
    let p2 = w.create(&w.ada, "release_pipelines", json!({"name": "Temp", "type": "continuous", "team_ids": [tmp, w.eng]}));
    w.one(&w.ada, "teams", &tmp, "delete", json!({})).unwrap();
    assert!(w.row("release_status_rules", &r2).is_null(), "the rule went with its team");
    assert_eq!(w.row("release_pipelines", &p2)["team_ids"], json!([w.eng]));

    // A team in Recently deleted: its rules freeze and don't move its issues.
    let (old, _) = seed::create_team(&w.store, &w.ada, "OLD", "Old", "#000").unwrap();
    let rule = w.create(&w.ada, "release_status_rules", json!({"team_id": old, "state_id": w.state(&old, "completed")}));
    let stuck = w.issue(&old, "Still open", "started");
    let r = w.create(&w.ada, "releases", json!({"pipeline_id": ios, "name": "1.0"}));
    w.add(&r, &[&stuck]);
    w.one(&w.ada, "teams", &old, "update", json!({"deleted_at": "now"})).unwrap();
    let e = w.one(&w.ada, "release_status_rules", &rule, "update", json!({"enabled": false})).unwrap_err();
    assert!(e.contains("deleted"), "{e}");
    w.complete(&r);
    assert_eq!(w.state_type(&stuck), "started", "a deleted team's issues stay put");

    // A retired team's rules are read-only too.
    let (ret, _) = seed::create_team(&w.store, &w.ada, "RET", "Retired", "#000").unwrap();
    let rr = w.create(&w.ada, "release_status_rules", json!({"team_id": ret, "state_id": w.state(&ret, "completed")}));
    w.one(&w.ada, "teams", &ret, "update", json!({"retired_at": "now"})).unwrap();
    let e = w.one(&w.ada, "release_status_rules", &rr, "update", json!({"enabled": false})).unwrap_err();
    assert!(e.contains("retired"), "{e}");
    assert!(w.one(&w.ada, "release_status_rules", &uid(), "create", json!({"team_id": ret, "state_id": w.state(&ret, "completed")})).is_err());
}

/// Wave 26 fix: release automations follow the team-settings rule the apps show (MEM-11): anyone
/// but guests who sees the team (members or not), only owners and admins when the team keeps its
/// settings with owners, and nobody outside a private team.
#[test]
fn release_automations_are_team_settings_for_whoever_sees_the_team() {
    let w = world();
    // Erin isn't in WEB (a public team): she may set its automation, as with its statuses.
    let r = w.create(&w.erin, "release_status_rules", json!({"team_id": w.web, "state_id": w.state(&w.web, "completed")}));
    w.one(&w.erin, "release_status_rules", &r, "update", json!({"enabled": false})).unwrap();
    // WEB keeps settings with owners: Mo (member) and Erin (outsider) are refused; Olive owns it.
    w.one(&w.ada, "teams", &w.web, "update", json!({"owner_only_config": true})).unwrap();
    assert!(w.one(&w.mo, "release_status_rules", &r, "update", json!({"enabled": true})).is_err());
    assert!(w.one(&w.erin, "release_status_rules", &r, "update", json!({"enabled": true})).is_err());
    w.one(&w.olive, "release_status_rules", &r, "update", json!({"enabled": true})).unwrap();
    // A private team's automations are out of reach for people outside it.
    let (sec, _) = seed::create_team(&w.store, &w.ada, "SEC", "Security", "#000").unwrap();
    w.one(&w.ada, "teams", &sec, "update", json!({"private": true})).unwrap();
    assert!(w.one(&w.erin, "release_status_rules", &uid(), "create", json!({"team_id": sec, "state_id": w.state(&sec, "completed")})).is_err());
    // Guests never.
    assert!(w.one(&w.gus, "release_status_rules", &uid(), "create", json!({"team_id": w.eng, "state_id": w.state(&w.eng, "completed")})).is_err());
}

// MARK: RLS-11

#[tokio::test]
async fn linking_a_pull_request_already_in_a_release_pulls_the_issue_in() {
    let w = world();
    let done = w.state(&w.eng, "completed");
    let p = w.create(&w.ada, "release_pipelines", json!({"name": "Web", "type": "continuous"}));
    w.create(&w.ada, "release_status_rules", json!({"team_id": w.eng, "state_id": done}));
    // A shipped (continuous) release built from the PR's merge commit holds issue A.
    let a = w.issue(&w.eng, "A", "started");
    let url = "https://github.com/tangent-dev/tangent/pull/9";
    w.pr(&a, url, "closes", "merged", Some("abc123merge"));
    let r = tangent_server::releases::sync_as(&w.store, &w.ada, &p, None, Some("abc123merge"), std::slice::from_ref(&a)).unwrap().unwrap();
    assert_eq!(w.issues_in(&r), vec![a.clone()]);
    // The PR now closes B too: B joins the release, and the shipped release's automation moves it.
    let b = w.issue(&w.eng, "B", "started");
    w.pr(&b, url, "closes", "merged", Some("abc123merge"));
    assert!(w.issues_in(&r).contains(&b), "B joined");
    assert_eq!(w.state_type(&b), "completed");
    // Contributing: joins, no status change.
    let c = w.issue(&w.eng, "C", "started");
    w.pr(&c, url, "contributes", "merged", Some("abc123merge"));
    assert!(w.issues_in(&r).contains(&c));
    assert_eq!(w.state_type(&c), "started");
    // A reference link does not join.
    let d = w.issue(&w.eng, "D", "started");
    w.pr(&d, url, "references", "merged", Some("abc123merge"));
    assert!(!w.issues_in(&r).contains(&d));
    // A canceled release takes nobody new.
    let sch = w.create(&w.ada, "release_pipelines", json!({"name": "iOS", "type": "scheduled"}));
    let rc = w.create(&w.ada, "releases", json!({"pipeline_id": sch, "name": "x", "commit_sha": "dead999"}));
    let cancel = w.stage(&sch, "canceled");
    w.one(&w.ada, "releases", &rc, "update", json!({"stage_id": cancel})).unwrap();
    let e = w.issue(&w.eng, "E", "started");
    w.pr(&e, "https://github.com/tangent-dev/tangent/pull/10", "closes", "merged", Some("dead999"));
    assert!(w.issues_in(&rc).is_empty());

    // Through GitHub: the merged PR's release, then an edit making it close one more issue.
    let n2 = w.issue(&w.eng, "Two", "started");
    let n3 = w.issue(&w.eng, "Three", "started");
    let n4 = w.issue(&w.eng, "Four", "started");
    let key = |i: &String| format!("ENG-{}", w.row("issues", i)["number"]);
    let gh = w.create(&w.ada, "releases", json!({"pipeline_id": sch, "name": "5.0", "commit_sha": "feedfacemerge"}));
    let mut pr = fixture("pull_request_merged");
    pr["pull_request"]["merge_commit_sha"] = json!("feedfacemerge");
    pr["pull_request"]["body"] = json!(format!("Fixes {}.", key(&n2)));
    pr["pull_request"]["head"]["ref"] = json!("maya/sync");
    pr["pull_request"]["title"] = json!("Sync work");
    w.deliver("pull_request", &pr).await;
    assert_eq!(w.issues_in(&gh), vec![n2.clone()]);
    pr["action"] = json!("edited");
    pr["pull_request"]["body"] = json!(format!("Fixes {}. Fixes {}.", key(&n2), key(&n3)));
    w.deliver("pull_request", &pr).await;
    let mut want = vec![n2.clone(), n3.clone()];
    want.sort();
    assert_eq!(w.issues_in(&gh), want, "the newly linked issue joined the PR's release");
    assert!(!w.issues_in(&gh).contains(&n4));
}

/// Wave 26 fix: pull request metadata a person writes (state, merge commit) is not evidence.
/// Only attachments a code-host connector wrote pull issues into releases, ship them on a merge
/// event, or let a status automation move them; a person rewriting one makes it untrusted.
#[test]
fn release_rules_trust_only_pull_requests_a_code_host_reported() {
    let w = world();
    let done = w.state(&w.eng, "completed");
    w.create(&w.ada, "release_status_rules", json!({"team_id": w.eng, "state_id": done}));
    let p = w.create(&w.ada, "release_pipelines", json!({"name": "Web", "type": "continuous"}));
    let url = "https://github.com/tangent-dev/tangent/pull/77";
    let a = w.issue(&w.eng, "A", "started");
    w.pr(&a, url, "closes", "merged", Some("c0ffee"));
    let r = tangent_server::releases::sync_as(&w.store, &w.ada, &p, None, Some("c0ffee"), std::slice::from_ref(&a)).unwrap().unwrap();

    // Mo (a member who may edit issues) fakes a merged closing PR at the release's commit, with
    // the same URL as the real one and with a new one: neither joins, nothing moves.
    let b = w.issue(&w.eng, "B", "started");
    let fake = w.pr_by(&w.mo, &b, url, "closes", "merged", Some("c0ffee")).unwrap();
    let c = w.issue(&w.eng, "C", "started");
    w.pr_by(&w.mo, &c, "https://github.com/tangent-dev/tangent/pull/78", "closes", "merged", Some("c0ffee")).unwrap();
    assert_eq!(w.issues_in(&r), vec![a.clone()], "a person's PR metadata pulls nobody in");
    assert_eq!(w.state_type(&b), "started");
    assert_eq!(w.state_type(&c), "started");
    assert!(!w.store.with_conn(|c| tangent_server::releases::trusted_code_attachment(c, &fake)).unwrap());

    // A merge event for a release's commit ships only what the code host reported.
    let sch = w.create(&w.ada, "release_pipelines", json!({"name": "iOS", "type": "scheduled", "carry_over": false}));
    let r2 = w.create(&w.ada, "releases", json!({"pipeline_id": sch, "name": "2.0", "commit_sha": "beef42"}));
    let d = w.issue(&w.eng, "D", "started");
    w.pr_by(&w.mo, &d, "https://github.com/tangent-dev/tangent/pull/79", "closes", "merged", Some("beef42")).unwrap();
    let e = w.issue(&w.eng, "E", "started");
    w.pr(&e, "https://github.com/tangent-dev/tangent/pull/80", "closes", "merged", Some("beef42"));
    tangent_server::releases::on_pull_request_merged(&w.store, "", "tangent-dev/tangent", "beef42").unwrap();
    assert!(w.issues_in(&r2).contains(&e), "the reported PR shipped");
    assert!(!w.issues_in(&r2).contains(&d), "the faked PR shipped nothing");

    // A real open closing PR holds F back; a person flipping it to merged makes it untrusted, so
    // it no longer counts as a merged closing PR either way (and is never trusted again until the
    // code host writes it).
    let f = w.issue(&w.eng, "F", "started");
    let real = w.pr(&f, "https://github.com/tangent-dev/tangent/pull/81", "closes", "open", None);
    assert!(w.store.with_conn(|c| tangent_server::releases::trusted_code_attachment(c, &real)).unwrap());
    let meta = json!({"link": "closes", "state": "merged", "merge_sha": "c0ffee", "repo": "tangent-dev/tangent", "number": 81});
    w.one(&w.mo, "attachments", &real, "update", json!({"metadata": meta})).unwrap();
    assert!(!w.store.with_conn(|c| tangent_server::releases::trusted_code_attachment(c, &real)).unwrap(), "rewritten by a person");
    // Renaming the attachment (no code-host field) keeps the code host's own link trusted.
    let g = w.issue(&w.eng, "G", "started");
    let kept = w.pr(&g, "https://github.com/tangent-dev/tangent/pull/82", "closes", "open", None);
    w.one(&w.mo, "attachments", &kept, "update", json!({"title": "Renamed"})).unwrap();
    assert!(w.store.with_conn(|c| tangent_server::releases::trusted_code_attachment(c, &kept)).unwrap());
    // The connector writing it again trusts it again.
    w.store.mutate_connector(&w.ada, "github", &[m("attachments", &real, "update", json!({"metadata": {"link": "closes", "state": "open", "repo": "tangent-dev/tangent", "number": 81}}))]).unwrap();
    assert!(w.store.with_conn(|c| tangent_server::releases::trusted_code_attachment(c, &real)).unwrap());
}

/// Wave 26 fix: a pipeline key resolves identifiers only in the pipeline's linked teams (or the
/// public teams when it links none), and answers others exactly like identifiers that don't exist.
#[tokio::test]
async fn ci_sync_names_only_issues_of_the_keys_teams() {
    let w = world();
    let (sec, _) = seed::create_team(&w.store, &w.ada, "SEC", "Security", "#000").unwrap();
    w.one(&w.ada, "teams", &sec, "update", json!({"private": true})).unwrap();
    let secret = w.issue(&sec, "Embargoed fix", "started");
    let public_web = w.issue(&w.web, "Web fix", "started");
    let eng1 = w.issue(&w.eng, "Eng fix", "started");
    let key_of = |i: &String| {
        let row = w.row("issues", i);
        let team = w.row("teams", row["team_id"].as_str().unwrap());
        format!("{}-{}", team["key"].as_str().unwrap(), row["number"])
    };
    let (sk, wk, ek) = (key_of(&secret), key_of(&public_web), key_of(&eng1));
    let sync = |message: String, sha: &str| json!({"commit_sha": sha, "commits": [{"sha": sha, "message": message}]});

    // Teamless pipeline: public teams only. SEC-1 and a made-up SEC-99 get the same answer.
    let open = w.create(&w.ada, "release_pipelines", json!({"name": "Everything", "type": "continuous"}));
    let k = w.key(&w.ada, &open).await;
    let (s, b) = w.send(Some(&k), "POST", "/api/releases/ci/sync", Some(sync(format!("{sk} {wk}"), "a1"))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["issues"], json!([wk.clone()]), "the private issue is not named: {b}");
    let (s2, b2) = w.send(Some(&k), "POST", "/api/releases/ci/sync", Some(sync("SEC-99".into(), "a2"))).await;
    let (s3, b3) = w.send(Some(&k), "POST", "/api/releases/ci/sync", Some(sync(sk.clone(), "a3"))).await;
    assert_eq!((s2, b2["issues"].clone()), (s3, b3["issues"].clone()), "unknown and invisible look alike");
    assert!(!w.issues_in(b3["release"]["id"].as_str().unwrap()).contains(&secret));

    // Linked to ENG: only ENG's issues, even public WEB ones stay out.
    let eng_p = w.create(&w.ada, "release_pipelines", json!({"name": "API", "type": "continuous", "team_ids": [w.eng]}));
    let k2 = w.key(&w.ada, &eng_p).await;
    let (_, b) = w.send(Some(&k2), "POST", "/api/releases/ci/sync", Some(sync(format!("{ek} {wk} {sk}"), "b1"))).await;
    assert_eq!(b["issues"], json!([ek.clone()]), "{b}");

    // Linked to the private team: its issues resolve.
    let sec_p = w.create(&w.ada, "release_pipelines", json!({"name": "Security", "type": "continuous", "team_ids": [sec]}));
    let k3 = w.key(&w.ada, &sec_p).await;
    let (_, b) = w.send(Some(&k3), "POST", "/api/releases/ci/sync", Some(sync(sk.clone(), "c1"))).await;
    assert_eq!(b["issues"], json!([sk.clone()]), "{b}");
}

// MARK: RLS-15, RLS-17

#[tokio::test]
async fn pipeline_access_keys_report_releases_and_personal_tokens_are_refused() {
    let w = world();
    let p = w.create(&w.ada, "release_pipelines", json!({"name": "Web", "type": "continuous", "team_ids": [w.eng]}));
    let eng1 = w.issue(&w.eng, "Ship it", "started");
    let n = w.row("issues", &eng1)["number"].clone();
    // Only people who may edit the pipeline manage its keys.
    let (s, _) = w.http(&w.mo, "POST", &format!("/api/releases/pipelines/{p}/keys"), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let key = w.key(&w.erin, &p).await;
    assert!(key.starts_with("tangent_rel_"), "{key}");
    // Stored hashed like a token, never in the clear; listings show a prefix only.
    let (hash, plain): (String, i64) = w
        .store
        .with_conn(|c| c.query_row("SELECT token_hash, (SELECT COUNT(*) FROM release_pipeline_keys WHERE token_hash = ?1) FROM release_pipeline_keys", [&key], |r| Ok((r.get(0)?, r.get(1)?))))
        .unwrap();
    assert_eq!(hash, tangent_server::store::hash_token(&key));
    assert_eq!(plain, 0);
    let (s, list) = w.http(&w.erin, "GET", &format!("/api/releases/pipelines/{p}/keys"), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(!list.to_string().contains(&key) && list["keys"][0]["prefix"].as_str().unwrap().starts_with("tangent_rel_"), "{list}");

    // CI reports a release with the key.
    let (s, info) = w.send(Some(&key), "GET", "/api/releases/ci/pipeline", None).await;
    assert_eq!(s, StatusCode::OK, "{info}");
    assert_eq!(info["pipeline"]["name"], "Web");
    let body = json!({"commit_sha": "1234567abcdef", "commits": [{"sha": "1234567abcdef", "message": format!("Fix ENG-{n} crash"), "files": ["src/a.rs"]}]});
    let (s, b) = w.send(Some(&key), "POST", "/api/releases/ci/sync", Some(body.clone())).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["release"]["name"], "1234567");
    assert_eq!(b["release"]["status"], "completed");
    assert_eq!(b["issues"], json!([format!("ENG-{n}")]));
    assert_eq!(w.issues_in(b["release"]["id"].as_str().unwrap()), vec![eng1.clone()]);

    // Personal credentials are refused: a native token, an admin's token, an API key.
    for t in [w.tok[&w.ada].clone(), w.tok[&w.erin].clone()] {
        let (s, b) = w.send(Some(&t), "POST", "/api/releases/ci/sync", Some(body.clone())).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        assert!(b["error"]["message"].as_str().unwrap().contains("access key"), "{b}");
    }
    let (s, k) = w.http(&w.ada, "POST", "/api/api-keys", Some(json!({"label": "ci", "scopes": ["read", "write"]}))).await;
    assert_eq!(s, StatusCode::OK, "{k}");
    let (s, _) = w.send(k["key"].as_str(), "POST", "/api/releases/ci/sync", Some(body.clone())).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = w.send(Some("tangent_rel_nope"), "POST", "/api/releases/ci/sync", Some(body.clone())).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = w.send(None, "GET", "/api/releases/ci/pipeline", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // A pipeline key doesn't sign in anywhere else.
    let (s, _) = w.send(Some(&key), "GET", "/api/releases/settings", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // A deleted pipeline's key stops working until it is restored; a revoked key for good.
    w.one(&w.ada, "release_pipelines", &p, "update", json!({"deleted_at": "now"})).unwrap();
    let (s, _) = w.send(Some(&key), "GET", "/api/releases/ci/pipeline", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    w.one(&w.ada, "release_pipelines", &p, "update", json!({"deleted_at": null})).unwrap();
    let id = list["keys"][0]["id"].as_str().unwrap().to_string();
    let (s, _) = w.http(&w.erin, "DELETE", &format!("/api/releases/pipelines/{p}/keys/{id}"), None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = w.send(Some(&key), "GET", "/api/releases/ci/pipeline", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // Both are audited.
    let kinds: Vec<String> = w.store.with_conn(|c| -> rusqlite::Result<Vec<String>> { c.prepare("SELECT type FROM audit_events")?.query_map([], |r| r.get(0))?.collect() }).unwrap();
    assert!(kinds.contains(&"release_pipeline.key_created".into()) && kinds.contains(&"release_pipeline.key_revoked".into()), "{kinds:?}");
}

/// Scheduled pipelines through CI: sync adds to the current release, complete ships it (which
/// runs automations and carries open issues forward), update moves it to a named stage.
#[tokio::test]
async fn ci_completes_and_moves_scheduled_releases() {
    let w = world();
    let p = w.create(&w.ada, "release_pipelines", json!({"name": "iOS", "type": "scheduled"}));
    w.create(&w.ada, "release_stages", json!({"pipeline_id": p, "name": "Beta", "type": "started"}));
    w.create(&w.ada, "release_status_rules", json!({"team_id": w.eng, "state_id": w.state(&w.eng, "completed")}));
    let (a, b) = (w.issue(&w.eng, "A", "started"), w.issue(&w.eng, "B", "started"));
    let key = w.key(&w.ada, &p).await;
    let msg = format!("ENG-{} and ENG-{}", w.row("issues", &a)["number"], w.row("issues", &b)["number"]);
    let (s, out) = w.send(Some(&key), "POST", "/api/releases/ci/sync", Some(json!({"version": "2.0", "commits": [{"sha": "aaa1111", "message": msg}]}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["release"]["name"], "2.0");
    let rel = out["release"]["id"].as_str().unwrap().to_string();
    let (s, out) = w.send(Some(&key), "POST", "/api/releases/ci/update", Some(json!({"stage": "beta"}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["release"]["stage"], "Beta");
    // B gets an open contributing PR: it stays started and carries over; A becomes done.
    w.pr(&b, "https://github.com/t/t/pull/5", "closes", "open", None);
    let (s, out) = w.send(Some(&key), "POST", "/api/releases/ci/complete", None).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(out["release"]["status"], "completed");
    assert_eq!(w.state_type(&a), "completed");
    assert_eq!(w.state_type(&b), "started");
    assert_eq!(w.issues_in(&rel), vec![a.clone()]);
    let next: Vec<Value> = w.releases_in(&p).into_iter().filter(|r| r["id"] != rel).collect();
    assert_eq!(next.len(), 1);
    assert_eq!(w.issues_in(next[0]["id"].as_str().unwrap()), vec![b.clone()]);
    let (s, _) = w.send(Some(&key), "POST", "/api/releases/ci/complete", Some(json!({"version": "9.9"}))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
}

// MARK: RLS-16

#[tokio::test]
async fn path_filters_limit_which_commits_count() {
    let w = world();
    let p = w.create(&w.ada, "release_pipelines", json!({"name": "iOS app", "type": "continuous", "path_filters": ["apps/ios/**", "!apps/ios/docs/**", " "], "branch": "main"}));
    assert_eq!(w.row("release_pipelines", &p)["path_filters"], json!(["apps/ios/**", "!apps/ios/docs/**"]));
    assert!(w.one(&w.ada, "release_pipelines", &p, "update", json!({"path_filters": "apps/**"})).is_err());
    let (i1, i2, i3) = (w.issue(&w.eng, "iOS", "started"), w.issue(&w.eng, "Web", "started"), w.issue(&w.eng, "Docs", "started"));
    let k = |i: &String| format!("ENG-{}", w.row("issues", i)["number"]);
    let key = w.key(&w.ada, &p).await;
    let commits = json!([
        {"sha": "c1", "message": format!("{} tap fix", k(&i1)), "files": ["apps/ios/App.swift", "apps/web/x.ts"]},
        {"sha": "c2", "message": format!("{} web only", k(&i2)), "files": ["apps/web/index.ts"]},
        {"sha": "c3", "message": format!("{} docs", k(&i3)), "files": ["apps/ios/docs/README.md"]},
        {"sha": "c4", "message": format!("{} no file list", k(&i2))}
    ]);
    let (s, b) = w.send(Some(&key), "POST", "/api/releases/ci/sync", Some(json!({"commit_sha": "c1", "commits": commits}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["commits"], json!({"received": 4, "counted": 1}));
    assert_eq!(w.issues_in(b["release"]["id"].as_str().unwrap()), vec![i1.clone()]);
    // Nothing touching the pipeline's paths: no release.
    let (s, b) = w.send(Some(&key), "POST", "/api/releases/ci/sync", Some(json!({"commit_sha": "c2", "commits": [{"sha": "c2", "message": k(&i2), "files": ["apps/web/a.ts"]}]}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(b["release"].is_null(), "{b}");
    assert_eq!(w.releases_in(&p).len(), 1);

    // GitHub pushes to the pipeline's branch use the files each commit touched.
    let mut push = fixture("push");
    push["ref"] = json!("refs/heads/main");
    push["after"] = json!("c3d4e5f60000000000000000000000000000000002");
    for c in push["commits"].as_array_mut().unwrap() {
        c["added"] = json!([]);
        c["removed"] = json!([]);
        c["modified"] = json!(["apps/web/only.ts"]);
    }
    w.deliver("push", &push).await;
    assert_eq!(w.releases_in(&p).len(), 1, "a push touching no iOS paths makes no iOS release");
    push["commits"][0]["modified"] = json!(["apps/ios/Sync.swift"]);
    push["after"] = json!("c3d4e5f60000000000000000000000000000000003");
    w.deliver("push", &push).await;
    assert_eq!(w.releases_in(&p).len(), 2);
}
