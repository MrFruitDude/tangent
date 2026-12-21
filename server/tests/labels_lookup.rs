//! Labels as tools and intake addresses name them (`lookup::label`, intake presets): a label
//! converted into a group still resolves by its name, `Group/Name` paths resolve, and intake
//! presets follow a label through rename, merge, promote, delete, moves and archiving.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{}", uuid::Uuid::new_v4()), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Olga the owner and two public teams, TNG and APP.
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    tng: String,
    app: String,
    token: String,
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (app, _) = seed::create_team(&store, &owner, "APP", "Apps", "#000").unwrap();
    let token = store.create_token(&owner, "native").unwrap();
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let config = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    let router = router_full(store.clone(), Config::new("http://tangent.test"), config);
    App { router, store, owner, tng, app, token }
}

impl App {
    fn write(&self, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        self.store.mutate(&self.owner, None, &[mutation(entity, id, kind, data)]).map(|_| ()).map_err(|e| e.message)
    }

    fn label(&self, id: &str, data: Value) {
        self.write("labels", id, "create", data).unwrap();
    }

    fn label_ids(&self, issue: &str) -> Vec<String> {
        let boot = self.store.bootstrap().unwrap();
        let i = boot["entities"]["issues"].as_array().unwrap().iter().find(|r| r["id"] == issue).cloned().unwrap();
        i["label_ids"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
    }

    fn child_of(&self, group: &str) -> String {
        let boot = self.store.bootstrap().unwrap();
        boot["entities"]["labels"].as_array().unwrap().iter().find(|l| l["parent_id"] == group).unwrap()["id"].as_str().unwrap().to_string()
    }

    async fn call(&self, method: &str, path: &str, auth: bool, body: Value) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if auth {
            req = req.header("authorization", format!("Bearer {}", self.token));
        }
        let body = if body.is_null() { String::new() } else { body.to_string() };
        let res = self.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn mcp(&self, tool: &str, args: Value) -> Value {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}});
        self.call("POST", "/mcp", true, body).await.1
    }

    /// An intake address of `team` with these label presets: (secret token, address id).
    async fn address(&self, team: &str, labels: &[&str]) -> (StatusCode, Value) {
        self.call("POST", "/api/inbound-tokens", true, json!({"team": team, "label": "form", "template": {"labels": labels}})).await
    }

    async fn presets(&self, id: &str) -> Vec<String> {
        let (_, list) = self.call("GET", "/api/inbound-tokens", true, Value::Null).await;
        let t = list["tokens"].as_array().unwrap().iter().find(|t| t["id"] == id).cloned().unwrap();
        t["template"]["labels"].as_array().cloned().unwrap_or_default().iter().map(|v| v.as_str().unwrap().to_string()).collect()
    }

    async fn deliver(&self, secret: &str, body: Value) -> (StatusCode, Value) {
        self.call("POST", &format!("/api/inbound/{secret}"), false, body).await
    }
}

fn mcp_issue_id(r: &Value) -> String {
    assert_ne!(r["result"]["isError"], true, "{r}");
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    let v: Value = serde_json::from_str(text).unwrap();
    v["id"].as_str().unwrap().to_string()
}

// MARK: PROP-09 lookup after converting a label into a group

#[tokio::test]
async fn a_label_converted_into_a_group_still_resolves_by_name() {
    let a = app();
    a.label("feature", json!({"name": "Feature"}));
    a.write("issues", "i1", "create", json!({"team_id": a.tng, "title": "x", "label_ids": ["feature"]})).unwrap();
    let (s, before) = a.address("TNG", &["Feature"]).await;
    assert_eq!(s, StatusCode::CREATED, "{before}");
    // "Make into a group": a Feature group now holds a Feature label.
    a.write("labels", "feature", "update", json!({"is_group": true})).unwrap();
    let kid = a.child_of("feature");

    // MCP applies "Feature" by name: the label, not the group.
    let r = a.mcp("create_issue", json!({"team": "TNG", "title": "by name", "labels": ["Feature"]})).await;
    let id = mcp_issue_id(&r);
    assert_eq!(a.label_ids(&id), vec![kid.clone()]);
    // Group/Name names the same label.
    let r = a.mcp("update_issue", json!({"issue": id, "labels": ["feature / feature"]})).await;
    assert_ne!(r["result"]["isError"], true, "{r}");
    assert_eq!(a.label_ids(&id), vec![kid.clone()]);

    // The address made before the conversion still applies it.
    let (s, filed) = a.deliver(before["token"].as_str().unwrap(), json!({"title": "From the form"})).await;
    assert_eq!(s, StatusCode::CREATED, "{filed}");
    assert_eq!(filed["ignored"], json!({}), "{filed}");
    assert_eq!(a.label_ids(filed["id"].as_str().unwrap()), vec![kid.clone()]);
    // And an address made after it can name it.
    let (s, after) = a.address("TNG", &["Feature"]).await;
    assert_eq!(s, StatusCode::CREATED, "{after}");
}

#[tokio::test]
async fn a_name_that_only_a_group_has_is_refused_with_the_reason() {
    let a = app();
    a.label("area", json!({"name": "Area", "is_group": true}));
    a.label("ios", json!({"name": "iOS", "parent_id": "area"}));
    let r = a.mcp("create_issue", json!({"team": "TNG", "title": "x", "labels": ["Area"]})).await;
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert!(r.to_string().contains("label group"), "{r}");
    // Group/Name picks the label inside; a wrong group finds nothing.
    let id = mcp_issue_id(&a.mcp("create_issue", json!({"team": "TNG", "title": "y", "labels": ["Area/iOS"]})).await);
    assert_eq!(a.label_ids(&id), vec!["ios"]);
    let r = a.mcp("create_issue", json!({"team": "TNG", "title": "z", "labels": ["Platform/iOS"]})).await;
    assert_eq!(r["result"]["isError"], true, "{r}");
    // An intake address cannot preset a group.
    let (s, body) = a.address("TNG", &["Area"]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.to_string().contains("label group"), "{body}");
}

// MARK: PROP-12 intake presets follow merge, rename and delete

#[tokio::test]
async fn intake_presets_follow_rename_merge_and_delete() {
    let a = app();
    a.label("bug", json!({"name": "Bug"}));
    a.label("defect", json!({"name": "Defect"}));
    a.label("ux", json!({"name": "UX"}));
    a.label("old", json!({"name": "Old"}));
    let (s, addr) = a.address("TNG", &["Defect", "UX", "Old"]).await;
    assert_eq!(s, StatusCode::CREATED, "{addr}");
    let id = addr["id"].as_str().unwrap().to_string();

    a.write("labels", "ux", "update", json!({"name": "Design"})).unwrap();
    assert_eq!(a.presets(&id).await, vec!["Defect", "Design", "Old"], "rename follows");
    a.write("labels", "defect", "update", json!({"merge_into": "bug"})).unwrap();
    assert_eq!(a.presets(&id).await, vec!["Bug", "Design", "Old"], "merge follows");
    a.write("labels", "old", "delete", json!({})).unwrap();
    assert_eq!(a.presets(&id).await, vec!["Bug", "Design"], "delete removes it");

    let (s, filed) = a.deliver(addr["token"].as_str().unwrap(), json!({"title": "From the form"})).await;
    assert_eq!(s, StatusCode::CREATED, "{filed}");
    assert_eq!(filed["ignored"], json!({}), "{filed}");
    assert_eq!(a.label_ids(filed["id"].as_str().unwrap()), vec!["bug", "ux"]);

    // Merging into a label that already is a preset keeps one.
    a.label("design2", json!({"name": "Design two"}));
    let (_, addr2) = a.address("TNG", &["Design", "Design two"]).await;
    let id2 = addr2["id"].as_str().unwrap().to_string();
    a.write("labels", "design2", "update", json!({"merge_into": "ux"})).unwrap();
    assert_eq!(a.presets(&id2).await, vec!["Design"]);
}

/// PROP-11: presets written as `Group/Name` follow a group rename, a label rename inside the group
/// and a label moving out of its group, in the same write, so intake keeps applying the label.
#[tokio::test]
async fn group_name_presets_follow_group_renames_and_moves() {
    let a = app();
    a.label("area", json!({"name": "Area", "is_group": true}));
    a.label("ios", json!({"name": "iOS", "parent_id": "area"}));
    a.label("mac", json!({"name": "macOS", "parent_id": "area"}));
    a.label("plain", json!({"name": "Plain"}));
    let (s, addr) = a.address("TNG", &["Area/iOS", "macOS", "Area / macOS", "Plain"]).await;
    assert_eq!(s, StatusCode::CREATED, "{addr}");
    let id = addr["id"].as_str().unwrap().to_string();

    // Renaming the group rewrites every qualified preset of its labels; plain names stay.
    a.write("labels", "area", "update", json!({"name": "Platform"})).unwrap();
    assert_eq!(a.presets(&id).await, vec!["Platform/iOS", "macOS", "Platform/macOS", "Plain"], "group rename follows");
    // A label renamed inside the group keeps its group prefix.
    a.write("labels", "ios", "update", json!({"name": "iPhone"})).unwrap();
    assert_eq!(a.presets(&id).await, vec!["Platform/iPhone", "macOS", "Platform/macOS", "Plain"]);
    let (s, filed) = a.deliver(addr["token"].as_str().unwrap(), json!({"title": "From the form"})).await;
    assert_eq!(s, StatusCode::CREATED, "{filed}");
    assert_eq!(filed["ignored"], json!({}), "{filed}");
    assert_eq!(a.label_ids(filed["id"].as_str().unwrap()), vec!["ios", "mac", "plain"]);

    // Taking it out of its group drops the prefix; putting one into a group adds it.
    a.write("labels", "ios", "update", json!({"parent_id": null})).unwrap();
    assert_eq!(a.presets(&id).await, vec!["iPhone", "macOS", "Platform/macOS", "Plain"]);
    a.write("labels", "ios", "update", json!({"parent_id": "area"})).unwrap();
    // Unqualified names that still resolve stay as people typed them.
    assert_eq!(a.presets(&id).await, vec!["iPhone", "macOS", "Platform/macOS", "Plain"]);
    // Merging into a label in a group names it with its group.
    a.write("labels", "plain", "update", json!({"merge_into": "mac"})).unwrap();
    assert_eq!(a.presets(&id).await, vec!["iPhone", "macOS", "Platform/macOS"]);
    let (_, addr2) = a.address("TNG", &["Platform/iPhone"]).await;
    a.label("phone", json!({"name": "Phone"}));
    let (_, addr3) = a.address("TNG", &["Phone"]).await;
    a.write("labels", "phone", "update", json!({"merge_into": "ios"})).unwrap();
    assert_eq!(a.presets(addr3["id"].as_str().unwrap()).await, vec!["Platform/iPhone"]);
    a.write("labels", "area", "update", json!({"name": "Devices"})).unwrap();
    assert_eq!(a.presets(addr2["id"].as_str().unwrap()).await, vec!["Devices/iPhone"]);
    assert_eq!(a.presets(addr3["id"].as_str().unwrap()).await, vec!["Devices/iPhone"]);
}

#[tokio::test]
async fn promoting_same_named_team_labels_keeps_every_teams_presets() {
    let a = app();
    a.label("bug-tng", json!({"name": "Bug", "team_id": a.tng}));
    a.label("bug-app", json!({"name": "Bug", "team_id": a.app}));
    let (_, tng_addr) = a.address("TNG", &["Bug"]).await;
    let (_, app_addr) = a.address("APP", &["Bug"]).await;
    // Promote: TNG's Bug moves to the workspace and APP's merges into it.
    a.store
        .mutate(&a.owner, None, &[
            mutation("labels", "bug-tng", "update", json!({"team_id": null})),
            mutation("labels", "bug-app", "update", json!({"merge_into": "bug-tng"})),
        ])
        .unwrap();
    for addr in [&tng_addr, &app_addr] {
        assert_eq!(a.presets(addr["id"].as_str().unwrap()).await, vec!["Bug"]);
        let (s, filed) = a.deliver(addr["token"].as_str().unwrap(), json!({"title": "x"})).await;
        assert_eq!(s, StatusCode::CREATED, "{filed}");
        assert_eq!(a.label_ids(filed["id"].as_str().unwrap()), vec!["bug-tng"], "{filed}");
    }
}

#[tokio::test]
async fn a_label_another_teams_address_presets_cannot_move_into_one_team() {
    let a = app();
    a.label("infra", json!({"name": "Infra"}));
    a.label("eng", json!({"name": "Eng only", "team_id": a.tng}));
    let (_, addr) = a.address("APP", &["Infra"]).await;
    let err = a.write("labels", "infra", "update", json!({"team_id": a.tng})).unwrap_err();
    assert!(err.contains("intake address"), "{err}");
    // Nor merge into another team's label.
    let err = a.write("labels", "infra", "update", json!({"merge_into": "eng"})).unwrap_err();
    assert!(err.contains("intake address"), "{err}");
    assert_eq!(a.presets(addr["id"].as_str().unwrap()).await, vec!["Infra"]);
    // Into APP, the address's own team, is fine.
    a.write("labels", "infra", "update", json!({"team_id": a.app})).unwrap();
    let (s, filed) = a.deliver(addr["token"].as_str().unwrap(), json!({"title": "x"})).await;
    assert_eq!(s, StatusCode::CREATED, "{filed}");
    assert_eq!(a.label_ids(filed["id"].as_str().unwrap()), vec!["infra"]);
}

#[tokio::test]
async fn converting_a_preset_label_no_issue_carries_keeps_the_preset_working() {
    let a = app();
    a.label("platform", json!({"name": "Platform"}));
    let (_, addr) = a.address("TNG", &["Platform"]).await;
    a.write("labels", "platform", "update", json!({"is_group": true})).unwrap();
    let kid = a.child_of("platform");
    let (s, filed) = a.deliver(addr["token"].as_str().unwrap(), json!({"title": "x"})).await;
    assert_eq!(s, StatusCode::CREATED, "{filed}");
    assert_eq!(a.label_ids(filed["id"].as_str().unwrap()), vec![kid]);
}

// MARK: PROP-14 archived presets do not stop intake

#[tokio::test]
async fn an_archived_preset_is_reported_as_ignored_and_the_issue_is_still_filed() {
    let a = app();
    a.label("bug", json!({"name": "Bug"}));
    a.label("legacy", json!({"name": "Legacy"}));
    let (_, addr) = a.address("TNG", &["Bug", "Legacy"]).await;
    a.write("labels", "legacy", "update", json!({"archived_at": "2026-12-01"})).unwrap();
    let (s, filed) = a.deliver(addr["token"].as_str().unwrap(), json!({"title": "Still filed"})).await;
    assert_eq!(s, StatusCode::CREATED, "{filed}");
    assert_eq!(filed["ignored"]["labels"], json!(["Legacy"]), "{filed}");
    assert_eq!(a.label_ids(filed["id"].as_str().unwrap()), vec!["bug"]);
    // A new address cannot preset an archived label.
    let (s, body) = a.address("TNG", &["Legacy"]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.to_string().contains("archived"), "{body}");
}

// MARK: API-14 (listed with this package's fixes): webhooks are always signed with a real key

#[tokio::test]
async fn a_webhook_secret_cannot_be_blank() {
    let a = app();
    let gql = |q: &str, vars: Value| json!({"query": q, "variables": vars});
    let create = "mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { success webhook { id secret } } }";
    let (_, r) = a.call("POST", "/graphql", true, gql(create, json!({"i": {"url": "https://hooks.example/x", "resourceTypes": ["Issue"], "secret": "  "}}))).await;
    assert!(r["errors"].to_string().contains("secret"), "{r}");
    let (_, r) = a.call("POST", "/graphql", true, gql(create, json!({"i": {"url": "https://hooks.example/x", "resourceTypes": ["Issue"]}}))).await;
    let id = r["data"]["webhookCreate"]["webhook"]["id"].as_str().unwrap().to_string();
    assert!(r["data"]["webhookCreate"]["webhook"]["secret"].as_str().unwrap().len() > 20, "{r}");
    let update = "mutation($id: String!, $i: WebhookUpdateInput!) { webhookUpdate(id: $id, input: $i) { success } }";
    for bad in [json!(""), Value::Null] {
        let (_, r) = a.call("POST", "/graphql", true, gql(update, json!({"id": id, "i": {"secret": bad}}))).await;
        assert!(r["errors"].to_string().contains("secret"), "{r}");
    }
    let (_, r) = a.call("POST", "/graphql", true, gql(update, json!({"id": id, "i": {"secret": "a-real-signing-key"}}))).await;
    assert_eq!(r["data"]["webhookUpdate"]["success"], true, "{r}");
}
