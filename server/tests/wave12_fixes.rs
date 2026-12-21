//! Defects wave 12's verifiers found in releases, customers and team homes: release notes per reader (RLS-14), the sync endpoint's checks,
//! pipeline permissions (RLS-04), deleted pipelines on issues, code-host events setting commit
//! SHAs, releases in the compatible API and MCP, customer data in the server's view evaluators
//! (CUST-17), requests made with a new issue, and stale team-home pages.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Map, Value, json};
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

/// Olga the owner (in TNG and the private team SEC), Adam an admin, Mia a member of TNG, Gus a
/// guest of TNG, Pia a member of SEC. Issues: `bug` (TNG-1) and `secret` (SEC-1).
struct W {
    store: Arc<Store>,
    router: Router,
    secret_key: String,
    olga: String,
    adam: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    bug: String,
    secret: String,
    tok: HashMap<String, String>,
}

fn world() -> W {
    let store = Store::open_memory().unwrap();
    let user = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let olga = user("Olga Owner", "olga@example.com", "owner");
    let adam = user("Adam Admin", "adam@example.com", "admin");
    let mia = user("Mia Member", "mia@example.com", "member");
    let gus = user("Gus Guest", "gus@example.com", "guest");
    let pia = user("Pia Private", "pia@example.com", "member");
    let (tng, _) = seed::create_team(&store, &olga, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &olga, "SEC", "Secret", "#000").unwrap();
    store.mutate(&olga, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, u) in [(&tng, &mia), (&tng, &gus), (&sec, &pia), (&tng, &adam)] {
        store.mutate(&olga, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": u}))]).unwrap();
    }
    let (bug, secret) = (uid(), uid());
    store.mutate(&mia, None, &[m("issues", &bug, "create", json!({"team_id": tng, "title": "Exports drop custom fields"}))]).unwrap();
    store.mutate(&pia, None, &[m("issues", &secret, "create", json!({"team_id": sec, "title": "Secret thing"}))]).unwrap();
    let mut tok = HashMap::new();
    for u in [&olga, &adam, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let secret_key = format!("test-{}", uid());
    let mut config = Config::new("http://tangent.test");
    config.github_webhook_secret = Some(secret_key.clone());
    let router = router_full(store.clone(), config, AuthConfig::new(None, "http://tangent.test", mailer));
    W { store, router, secret_key, olga, adam, mia, gus, pia, tng, sec, bug, secret, tok }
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

    fn rows(&self, viewer: Option<&str>, entity: &str) -> Vec<Value> {
        let b = match viewer {
            Some(v) => self.store.bootstrap_for(v).unwrap(),
            None => self.store.bootstrap().unwrap(),
        };
        b["entities"][entity].as_array().cloned().unwrap_or_default()
    }

    fn row(&self, entity: &str, id: &str) -> Value {
        self.rows(None, entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
    }

    async fn send(&self, auth: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {auth}"))
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn http(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.send(&self.tok[user].clone(), method, path, body).await
    }

    async fn gql(&self, user: &str, query: &str) -> Value {
        let (s, b) = self.http(user, "POST", "/graphql", Some(json!({"query": query}))).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b
    }

    fn mcp(&self, user: &str, name: &str, args: Value) -> Result<Value, String> {
        let args: Map<String, Value> = args.as_object().cloned().unwrap_or_default();
        tangent_server::mcp::call_as(&self.store, user, "http://tangent.test", "mcp", name, &args)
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

    /// A production pipeline with automatic changelog, made by the owner.
    fn pipeline(&self, name: &str, kind: &str, extra: Value) -> String {
        let mut data = json!({"name": name, "type": kind, "auto_changelog": true});
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            data[k] = v;
        }
        self.create(&self.olga, "release_pipelines", data)
    }

    fn releases_in(&self, pipeline: &str) -> Vec<Value> {
        self.rows(None, "releases").into_iter().filter(|r| r["pipeline_id"] == pipeline).collect()
    }

    fn issues_in(&self, release: &str) -> Vec<String> {
        let mut v: Vec<String> =
            self.rows(None, "issue_releases").into_iter().filter(|l| l["release_id"] == release).map(|l| l["issue_id"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    }

    fn enable_customers(&self) {
        self.one(&self.adam, "customer_settings", "customers", "update", json!({"enabled": true})).unwrap();
    }
}

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/github/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

// MARK: 1. release notes per reader (RLS-14)

/// The generated changelog note lists its issues by reference; each reader gets only the issues
/// they may see, and no op, bootstrap row or tool answer carries a hidden issue's title.
#[test]
fn generated_release_notes_list_only_the_issues_each_reader_sees() {
    let w = world();
    let web = w.pipeline("Web", "continuous", json!({}));
    let ids = vec![w.bug.clone(), w.secret.clone()];
    let release = tangent_server::releases::sync_as(&w.store, &w.olga, &web, None, Some("abc1234"), &ids).unwrap().unwrap();
    let note = |viewer: &str| w.rows(Some(viewer), "release_notes").into_iter().find(|n| n["release_ids"] == json!([release])).unwrap_or(Value::Null);
    let listed = |n: &Value| sorted(n["issues"].as_array().into_iter().flatten().filter_map(|i| i["id"].as_str().map(str::to_string)).collect());

    // Mia (outside SEC): no hidden title or identifier anywhere in the note, and only TNG-1 listed.
    let mine = note(&w.mia);
    assert!(!mine.is_null(), "a generated note exists");
    assert!(!mine.to_string().contains("Secret thing") && !mine.to_string().contains("SEC-1"), "hidden issue leaked into the note: {mine}");
    assert_eq!(listed(&mine), vec![w.bug.clone()]);
    // Pia (in SEC, not in TNG's private list: TNG is public) and the owner see both.
    assert_eq!(listed(&note(&w.pia)), sorted(ids.clone()));
    assert_eq!(listed(&note(&w.olga)), sorted(ids.clone()));
    // The op log Mia syncs from never carries it either.
    let ops = w.store.ops_for(0, 10_000, &w.mia).unwrap();
    for op in ops.iter().filter(|o| o.entity == "release_notes") {
        let text = serde_json::to_string(&op.data).unwrap();
        assert!(!text.contains("Secret thing") && !text.contains(&w.secret), "op leaks the hidden issue: {text}");
    }
    // The issue moves to a team Mia sees: her note lists it from then on.
    w.one(&w.pia, "issues", &w.secret, "update", json!({"team_id": w.tng})).unwrap();
    assert_eq!(listed(&note(&w.mia)), sorted(ids));
}

// MARK: 2. POST /api/releases/sync

#[tokio::test]
async fn release_sync_needs_a_member_or_a_write_key_and_counts_only_visible_issues() {
    let w = world();
    let web = w.pipeline("Web", "continuous", json!({}));
    let body = |issues: Value| Some(json!({"pipeline": "web", "commit_sha": "feed123", "issues": issues}));
    // Guests may not sync.
    let (s, b) = w.http(&w.gus, "POST", "/api/releases/sync", body(json!(["TNG-1"]))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    // Pia adds the private issue; Mia then adds hers to the same release.
    let (s, b) = w.http(&w.pia, "POST", "/api/releases/sync", body(json!(["SEC-1"]))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = w.http(&w.mia, "POST", "/api/releases/sync", body(json!(["TNG-1", "SEC-1"]))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["issues"], 1, "Mia's answer counts only issues she can see: {b}");
    let release = b["release_id"].as_str().unwrap().to_string();
    assert_eq!(w.issues_in(&release), sorted(vec![w.bug.clone(), w.secret.clone()]));
    assert_eq!(w.releases_in(&web).len(), 1);
    // API keys: read-only keys are refused, write keys work.
    let (s, k) = w.http(&w.mia, "POST", "/api/api-keys", Some(json!({"label": "ci-read", "scopes": ["read"]}))).await;
    assert_eq!(s, StatusCode::OK, "{k}");
    let (s, b) = w.send(k["key"].as_str().unwrap(), "POST", "/api/releases/sync", body(json!(["TNG-1"]))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, k) = w.http(&w.mia, "POST", "/api/api-keys", Some(json!({"label": "ci", "scopes": ["read", "write"]}))).await;
    assert_eq!(s, StatusCode::OK, "{k}");
    let (s, b) = w.send(k["key"].as_str().unwrap(), "POST", "/api/releases/sync", Some(json!({"pipeline": "web", "commit_sha": "beef456", "issues": ["TNG-1"]}))).await;
    assert_eq!(s, StatusCode::OK, "a write key syncs: {b}");
    assert_eq!(b["issues"], 1);
    // A team-limited write key never adds issues outside its teams (Olga sees SEC; her key does not).
    let (s, k) = w.http(&w.olga, "POST", "/api/api-keys", Some(json!({"label": "ci-tng", "scopes": ["read", "write"], "teamIds": [w.tng]}))).await;
    assert_eq!(s, StatusCode::OK, "{k}");
    let (s, b) = w.send(k["key"].as_str().unwrap(), "POST", "/api/releases/sync", Some(json!({"pipeline": "web", "commit_sha": "cafe789", "issues": ["TNG-1", "SEC-1"]}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(w.issues_in(b["release_id"].as_str().unwrap()), vec![w.bug.clone()]);
}

// MARK: 3. pipeline permissions (RLS-04)

#[tokio::test]
async fn only_admins_manage_pipelines_unless_the_workspace_lets_members() {
    let w = world();
    let made = w.one(&w.mia, "release_pipelines", &uid(), "create", json!({"name": "Mine", "type": "continuous"}));
    assert!(made.as_ref().is_err_and(|e| e.contains("admin")), "members can't create pipelines by default: {made:?}");
    let web = w.create(&w.adam, "release_pipelines", json!({"name": "Web", "type": "scheduled"}));
    assert!(w.one(&w.mia, "release_pipelines", &web, "update", json!({"name": "Renamed"})).is_err_and(|e| e.contains("admin")));
    assert!(w.one(&w.mia, "release_pipelines", &web, "update", json!({"deleted_at": "now"})).is_err_and(|e| e.contains("admin")));
    assert!(w.one(&w.mia, "release_stages", &uid(), "create", json!({"pipeline_id": web, "name": "QA", "type": "started"})).is_err_and(|e| e.contains("admin")));
    // Members still make releases and notes in it.
    let r = w.create(&w.mia, "releases", json!({"pipeline_id": web, "name": "1.0"}));
    w.create(&w.mia, "release_notes", json!({"pipeline_id": web, "title": "Hello", "release_ids": [r]}));
    // The workspace setting lets members manage pipelines.
    let (s, b) = w.http(&w.olga, "PUT", "/api/workspace/permissions", Some(json!({"manage_release_pipelines": "member"}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    w.one(&w.mia, "release_pipelines", &web, "update", json!({"name": "Renamed"})).unwrap();
    w.create(&w.mia, "release_pipelines", json!({"name": "Mine", "type": "continuous"}));
    // Guests never do.
    assert!(w.one(&w.gus, "release_pipelines", &uid(), "create", json!({"name": "Nope"})).is_err());
}

// MARK: 4. releases of deleted pipelines leave issues

#[tokio::test]
async fn releases_of_deleted_pipelines_do_not_show_on_issues() {
    let w = world();
    let web = w.pipeline("Web", "continuous", json!({}));
    let release = tangent_server::releases::sync_as(&w.store, &w.olga, &web, None, Some("abc1234"), std::slice::from_ref(&w.bug)).unwrap().unwrap();
    let on_issue = |w: &W| -> Vec<String> {
        let issue = w.mcp(&w.mia, "get_issue", json!({"issue": "TNG-1"})).unwrap();
        issue["releases"].as_array().into_iter().flatten().filter_map(|r| r["id"].as_str().map(str::to_string)).collect()
    };
    // A saved view filtering on the pipeline lists the issue through the compatible API.
    let view = w.create(&w.mia, "views", json!({"name": "Shipped on web", "filters": {"conditions": [{"field": "releasePipeline", "op": "in", "values": [web]}]}}));
    let q = format!("{{ customView(id: \"{view}\") {{ issues {{ nodes {{ identifier }} }} }} }}");
    assert_eq!(on_issue(&w), vec![release.clone()], "the issue shows its release");
    let b = w.gql(&w.mia, &q).await;
    assert_eq!(b["data"]["customView"]["issues"]["nodes"], json!([{"identifier": "TNG-1"}]), "{b}");
    // In Recently deleted: gone from the issue and from views.
    w.one(&w.olga, "release_pipelines", &web, "update", json!({"deleted_at": "now"})).unwrap();
    assert!(on_issue(&w).is_empty(), "a deleted pipeline's release left the issue");
    let b = w.gql(&w.mia, &q).await;
    assert_eq!(b["data"]["customView"]["issues"]["nodes"], json!([]), "{b}");
    // Restored: back.
    w.one(&w.olga, "release_pipelines", &web, "update", json!({"deleted_at": null})).unwrap();
    assert_eq!(on_issue(&w), vec![release]);
}

// MARK: 5. code-host events set commit SHAs and add issues

#[tokio::test]
async fn code_host_events_record_shas_and_add_issues_of_merged_pull_requests() {
    let w = world();
    // GitHub fixtures name TNG-1 … TNG-4.
    for n in 2..=4 {
        w.create(&w.olga, "issues", json!({"team_id": w.tng, "title": format!("Issue {n}")}));
    }
    let id_of = |key: &str| w.rows(None, "issues").into_iter().find(|i| i["team_id"] == w.tng && i["number"] == key[4..].parse::<i64>().unwrap()).unwrap()["id"].as_str().unwrap().to_string();
    let (tng1, tng2, tng3, tng4) = (id_of("TNG-1"), id_of("TNG-2"), id_of("TNG-3"), id_of("TNG-4"));

    // A scheduled pipeline's release carries a commit SHA; the PR merged as that commit adds its issues.
    let ios = w.pipeline("iOS", "scheduled", json!({}));
    let r42 = w.create(&w.olga, "releases", json!({"pipeline_id": ios, "name": "4.2", "commit_sha": "m3rge0000000000000000000000000000000000a"}));
    let mut pr = fixture("pull_request_merged");
    pr["pull_request"]["merge_commit_sha"] = json!("m3rge0000000000000000000000000000000000a");
    w.deliver("pull_request", &pr).await;
    let in42 = w.issues_in(&r42);
    assert!(in42.contains(&tng2), "the merged PR's closing issue joins the release with its merge commit: {in42:?}");
    assert!(!in42.contains(&tng4));

    // A push to a continuous pipeline's branch: a release with the pushed SHA holding the issues
    // its commits close or contribute to.
    let web = w.pipeline("Web", "continuous", json!({"branch": "main", "repository": "tangent-dev/tangent"}));
    assert_eq!(w.row("release_pipelines", &web)["branch"], "main");
    let mut push = fixture("push");
    push["ref"] = json!("refs/heads/main");
    w.deliver("push", &push).await;
    let after = push["after"].as_str().unwrap();
    let rel = w.releases_in(&web);
    assert_eq!(rel.len(), 1, "{rel:?}");
    assert_eq!(rel[0]["commit_sha"], after);
    let ids = w.issues_in(rel[0]["id"].as_str().unwrap());
    assert!(ids.contains(&tng2) && ids.contains(&tng3), "closing and contributing commits: {ids:?}");
    assert!(!ids.contains(&tng4) && !ids.contains(&tng1), "a reference and a skipped issue stay out: {ids:?}");
    // A push to another branch, or another repository, does nothing to it.
    let mut other = fixture("push");
    other["after"] = json!("0000000000000000000000000000000000000bad");
    w.deliver("push", &other).await;
    assert_eq!(w.releases_in(&web).len(), 1);

    // A production deployment of a branch: its SHA makes a release with the PRs merged as it.
    let mut dep = fixture("deployment_status_success");
    dep["deployment"]["ref"] = json!("main");
    dep["deployment"]["environment"] = json!("production");
    dep["deployment"]["production_environment"] = json!(true);
    dep["deployment_status"]["environment"] = json!("production");
    dep["deployment"]["sha"] = json!("m3rge0000000000000000000000000000000000a");
    w.deliver("deployment_status", &dep).await;
    let deployed: Vec<Value> = w.releases_in(&web).into_iter().filter(|r| r["commit_sha"] == "m3rge0000000000000000000000000000000000a").collect();
    assert_eq!(deployed.len(), 1, "{:?}", w.releases_in(&web));
    assert!(w.issues_in(deployed[0]["id"].as_str().unwrap()).contains(&tng2));
}

// MARK: 6. releases in the compatible API and MCP

#[tokio::test]
async fn releases_read_through_the_compatible_api_and_mcp() {
    let w = world();
    let web = w.pipeline("Web", "continuous", json!({}));
    let ids = vec![w.bug.clone(), w.secret.clone()];
    let release = tangent_server::releases::sync_as(&w.store, &w.olga, &web, Some("1.0.0"), Some("abc1234"), &ids).unwrap().unwrap();

    let b = w
        .gql(
            &w.mia,
            "{ releasePipelines { nodes { id name slugId type isProduction stages { nodes { name type } } } } \
               releases { nodes { id name version commitSha stage { type } pipeline { name } issues { nodes { identifier } } } } }",
        )
        .await;
    assert!(b.get("errors").is_none(), "{b}");
    assert_eq!(b["data"]["releasePipelines"]["nodes"][0]["name"], "Web");
    assert_eq!(b["data"]["releasePipelines"]["nodes"][0]["type"], "continuous");
    let r = &b["data"]["releases"]["nodes"][0];
    assert_eq!((r["id"].as_str().unwrap(), r["version"].as_str().unwrap(), r["commitSha"].as_str().unwrap()), (release.as_str(), "1.0.0", "abc1234"));
    assert_eq!(r["pipeline"]["name"], "Web");
    assert_eq!(r["stage"]["type"], "completed");
    assert_eq!(r["issues"]["nodes"], json!([{"identifier": "TNG-1"}]), "Mia doesn't get SEC-1");
    let one = w.gql(&w.mia, &format!("{{ release(id: \"{release}\") {{ name releaseNotes {{ title }} }} }}")).await;
    assert!(one.get("errors").is_none(), "{one}");
    assert_eq!(one["data"]["release"]["name"], "1.0.0");
    // Read-only: there are no release mutations.
    let nope = w.gql(&w.mia, &format!("mutation {{ releaseUpdate(id: \"{release}\", input: {{ name: \"x\" }}) {{ success }} }}")).await;
    assert!(nope["errors"].is_array(), "{nope}");
    // Guests read nothing.
    let g = w.gql(&w.gus, "{ releases { nodes { id } } }").await;
    assert_eq!(g["data"]["releases"]["nodes"], json!([]), "{g}");

    // MCP: list_releases and get_release, as the caller sees them.
    let names: Vec<String> = tangent_server::mcp::tools().iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
    assert!(names.contains(&"list_releases".into()) && names.contains(&"get_release".into()), "{names:?}");
    let list = w.mcp(&w.mia, "list_releases", json!({"pipeline": "web"})).unwrap();
    assert_eq!(list.as_array().map(Vec::len), Some(1), "{list}");
    let got = w.mcp(&w.mia, "get_release", json!({"release": release})).unwrap();
    assert!(!got.to_string().contains("Secret thing") && !got.to_string().contains("SEC-1"), "{got}");
    assert_eq!(got["issues"].as_array().map(Vec::len), Some(1), "{got}");
    assert_eq!(w.mcp(&w.pia, "get_release", json!({"release": release})).unwrap()["issues"].as_array().map(Vec::len), Some(2));
    assert!(w.mcp(&w.gus, "list_releases", json!({})).is_err_and(|e| e.contains("guest")));
}

// MARK: 7. customer data in the server's view evaluators (CUST-17)

/// Customer filters work for followed-view alerts, triage and SLA rules, and the compatible
/// API's custom views.
#[tokio::test]
async fn customer_filters_work_in_alerts_rules_and_api_views() {
    let w = world();
    w.enable_customers();
    let acme = w.create(&w.mia, "customers", json!({"name": "Acme", "domains": ["acme.com"]}));
    w.create(&w.mia, "customer_requests", json!({"customer_id": acme, "issue_id": w.bug, "body": "Please"}));
    let by_acme = json!([{"field": "customer", "op": "in", "values": [acme]}]);

    // The compatible API's custom view.
    let view = w.create(&w.mia, "views", json!({"name": "Acme asks", "filters": {"conditions": by_acme}}));
    let b = w.gql(&w.mia, &format!("{{ customView(id: \"{view}\") {{ issues {{ nodes {{ identifier }} }} }} }}")).await;
    assert_eq!(b["data"]["customView"]["issues"]["nodes"], json!([{"identifier": "TNG-1"}]), "{b}");

    // Following a view: Mia hears when an Acme issue becomes urgent.
    let urgent = w.create(&w.mia, "views", json!({"name": "Urgent for Acme", "filters": {"conditions": [by_acme[0], {"field": "priority", "op": "in", "values": ["1"]}]}}));
    w.create(&w.mia, "view_subscriptions", json!({"view_id": urgent, "user_id": w.mia}));
    w.one(&w.olga, "issues", &w.bug, "update", json!({"priority": 1})).unwrap();
    let alerts: Vec<Value> = w.rows(Some(&w.mia), "notifications").into_iter().filter(|n| n["kind"] == "view_entered").collect();
    assert_eq!(alerts.len(), 1, "{alerts:?}");

    // An SLA rule on the customer applies on the next change.
    w.one(&w.olga, "teams", &w.tng, "update", json!({"sla_enabled": true})).unwrap();
    w.create(&w.olga, "rules", json!({"team_id": w.tng, "kind": "sla", "position": 0, "filters": {"conditions": by_acme}, "actions": {"sla": {"value": 3, "unit": "days"}}}));
    w.one(&w.olga, "issues", &w.bug, "update", json!({"priority": 4})).unwrap();
    let rule_id = w.row("issues", &w.bug)["sla_rule_id"].clone();
    let rule = w.rows(None, "rules").into_iter().find(|r| r["id"] == rule_id).unwrap_or(Value::Null);
    assert_eq!(rule["filters"]["conditions"][0]["field"], "customer", "the customer SLA rule set the SLA: {rule}");
}

#[test]
fn project_and_initiative_views_filter_and_group_by_customer() {
    let w = world();
    w.enable_customers();
    let acme = w.create(&w.mia, "customers", json!({"name": "Acme", "domains": ["acme.com"]}));
    let (a, b) = (w.create(&w.mia, "projects", json!({"name": "Exports v2", "team_ids": [w.tng]})), w.create(&w.mia, "projects", json!({"name": "Other", "team_ids": [w.tng]})));
    // A project's customers: requests on the project, or on its issues.
    w.one(&w.mia, "issues", &w.bug, "update", json!({"project_id": a})).unwrap();
    w.create(&w.mia, "customer_requests", json!({"customer_id": acme, "issue_id": w.bug, "body": "Please"}));
    let filters = json!({"conditions": [{"field": "customer", "op": "in", "values": [acme]}, {"field": "priority", "op": "in", "values": ["1"]}]});
    let view = w.create(&w.mia, "views", json!({"name": "Acme projects", "kind": "projects", "filters": filters, "display": {"grouping": "customer"}}));
    w.create(&w.mia, "views", json!({"name": "Acme initiatives", "kind": "initiatives", "filters": {"conditions": [{"field": "customer", "op": "in", "values": [acme]}]}, "display": {"grouping": "customer"}}));
    w.create(&w.mia, "view_subscriptions", json!({"view_id": view, "user_id": w.mia}));
    w.one(&w.olga, "projects", &b, "update", json!({"priority": 1})).unwrap();
    w.one(&w.olga, "projects", &a, "update", json!({"priority": 1})).unwrap();
    let entered: Vec<Value> = w.rows(Some(&w.mia), "notifications").into_iter().filter(|n| n["kind"] == "project_view_entered").collect();
    assert_eq!(entered.len(), 1, "{entered:?}");
    assert_eq!(entered[0]["project_id"], json!(a));
    assert!(w.one(&w.mia, "views", &uid(), "create", json!({"name": "Bad", "kind": "projects", "display": {"grouping": "customerz"}})).is_err());
}

// MARK: 8. a request made with a new issue keeps its requester

#[tokio::test]
async fn a_request_made_with_a_new_issue_keeps_its_requester_and_source() {
    let w = world();
    w.enable_customers();
    let acme = w.create(&w.mia, "customers", json!({"name": "Acme", "domains": ["acme.com"]}));
    let (issue, request) = (uid(), uid());
    let body = json!({"mutations": [
        {"mutation_id": "a", "entity": "issues", "id": issue, "kind": "create", "data": {"team_id": w.tng, "title": "Audit log export"}},
        {"mutation_id": "b", "entity": "customer_requests", "id": request, "kind": "create", "data": {
            "customer_id": acme, "issue_id": issue, "body": "We need audit logs", "important": true,
            "requester_name": "Dana Ruiz", "requester_email": "dana@acme.com", "source_url": "https://support.example.com/t/1"}}
    ]});
    let (s, b) = w.http(&w.mia, "POST", "/api/mutate", Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let r = w.row("customer_requests", &request);
    assert_eq!((r["requester_name"].clone(), r["requester_email"].clone(), r["source_url"].clone()), (json!("Dana Ruiz"), json!("dana@acme.com"), json!("https://support.example.com/t/1")));
    assert_eq!((r["issue_id"].clone(), r["important"].clone()), (json!(issue), json!(true)));
    // Without a customer, the requester's domain picks it.
    let (issue2, request2) = (uid(), uid());
    let body = json!({"mutations": [
        {"mutation_id": "c", "entity": "issues", "id": issue2, "kind": "create", "data": {"team_id": w.tng, "title": "SAML"}},
        {"mutation_id": "d", "entity": "customer_requests", "id": request2, "kind": "create", "data": {"issue_id": issue2, "body": "SAML please", "requester_name": "Lee", "requester_email": "lee@acme.com"}}
    ]});
    let (s, b) = w.http(&w.mia, "POST", "/api/mutate", Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(w.row("customer_requests", &request2)["customer_id"], json!(acme));
}

// MARK: 9. team homes drop pages that left the team

#[test]
fn pages_leave_a_team_home_when_their_project_issue_or_parent_leaves_the_team() {
    let w = world();
    let (ops_team, _) = seed::create_team(&w.store, &w.olga, "OPS", "Ops", "#000").unwrap();
    w.one(&w.olga, "team_members", &uid(), "create", json!({"team_id": ops_team, "user_id": w.mia})).unwrap();
    let deleted = |ops: &[Op], id: &str| ops.iter().any(|o| o.entity == "home_resources" && o.id == id && o.kind == "delete");

    // A project shared by TNG and OPS drops OPS: its page leaves the OPS home, stays on TNG's.
    let p = w.create(&w.mia, "projects", json!({"name": "Shared", "team_ids": [w.tng, ops_team]}));
    let pdoc = w.create(&w.mia, "documents", json!({"title": "Spec", "project_id": p}));
    let on_ops = w.create(&w.mia, "home_resources", json!({"team_id": ops_team, "document_id": pdoc}));
    let on_tng = w.create(&w.mia, "home_resources", json!({"team_id": w.tng, "document_id": pdoc}));
    let ops = w.one(&w.mia, "projects", &p, "update", json!({"team_ids": [w.tng]})).unwrap();
    assert!(deleted(&ops, &on_ops), "{ops:?}");
    assert!(w.row("home_resources", &on_ops).is_null());
    assert!(!w.row("home_resources", &on_tng).is_null());

    // An issue moves to OPS: its page leaves TNG's home.
    let idoc = w.create(&w.mia, "documents", json!({"title": "Notes", "issue_id": w.bug}));
    let res = w.create(&w.mia, "home_resources", json!({"team_id": w.tng, "document_id": idoc}));
    let ops = w.one(&w.mia, "issues", &w.bug, "update", json!({"team_id": ops_team})).unwrap();
    assert!(deleted(&ops, &res), "{ops:?}");

    // A sub-page whose parent moves to another team leaves the old team's home.
    let parent = w.create(&w.mia, "documents", json!({"title": "Handbook", "team_id": w.tng}));
    let child = w.create(&w.mia, "documents", json!({"title": "On-call", "parent_id": parent}));
    let res = w.create(&w.mia, "home_resources", json!({"team_id": w.tng, "document_id": child}));
    let ops = w.one(&w.mia, "documents", &parent, "update", json!({"team_id": ops_team})).unwrap();
    assert!(deleted(&ops, &res), "{ops:?}");
    let _ = (&w.sec, &w.adam);
}
