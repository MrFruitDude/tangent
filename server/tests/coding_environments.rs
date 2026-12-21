//! Exercise the same environment routes as the desktop app without requiring Docker.
//! Only the test child inherits the synthetic operator configuration.
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::{process::Command, sync::Arc};
use tangent_server::{Store, ai, auth};
use tower::ServiceExt;

struct Client {
    app: Router,
    store: Arc<Store>,
    owner: String,
    member: String,
}
impl Client {
    fn new() -> Self {
        let store = Arc::new(Store::open_memory().unwrap());
        let token = |role: &str| {
            let u = store
                .create_user(role, Some(&format!("{role}@example.com")), "#111")
                .unwrap();
            auth::set_role(&store, &u, role).unwrap();
            store.create_token(&u, "native").unwrap()
        };
        Self {
            app: ai::router(store.clone()),
            owner: token("owner"),
            member: token("member"),
            store,
        }
    }
    async fn call(&self, token: &str, path: &str, body: Option<Value>, status: u16) -> Value {
        let req = Request::builder()
            .method(if body.is_some() { "POST" } else { "GET" })
            .uri(format!("/api/ai/environments{path}"))
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        let result = self.app.clone().oneshot(req).await.unwrap();
        let code = result.status();
        let bytes = result.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(!text.contains("private-canary"));
        assert_eq!(code, status, "{text}");
        serde_json::from_str(&text).unwrap()
    }
    async fn save(&self, d: Value, status: u16) -> Value {
        self.call(&self.owner, "", Some(d), status).await["environments"][0].clone()
    }
}
#[test]
fn auto_routing_respects_provider_scope_and_model_controls() {
    use ai::catalog::{get, quick_coding_model, set_setting};
    let store = Store::open_memory().unwrap();
    store.with_conn(|c| {
        let quick = |id: &str, prompt: &str| {
            let default = get(c, id).unwrap().unwrap();
            quick_coding_model(c, &default, prompt)
                .unwrap()
                .map(|m| m.id)
        };
        let small = "Correct the typo in the upload button label.";
        assert_eq!(
            quick("claude-sonnet-5-5", small).as_deref(),
            Some("claude-haiku-5-5")
        );
        assert_eq!(
            quick("gpt-5-codex", "Change tooltip wording.").as_deref(),
            Some("gpt-5-mini")
        );
        for prompt in [
            "Fix the crash.",
            "Debug downtime and change the error message.",
            "Refactor authentication and fix a typo.",
            &"typo ".repeat(65),
        ] {
            assert!(quick("claude-sonnet-5-5", prompt).is_none());
        }
        assert!(quick("gpt-5-mini", small).is_none());
        c.execute("UPDATE ai_models SET enabled=0 WHERE id='gpt-5-mini'", [])
            .unwrap();
        assert!(quick("gpt-5", small).is_none());
        set_setting(c, "coding_model", "claude-sonnet-5-5").unwrap();
        assert!(quick("claude-sonnet-5-5", small).is_none());
    });
}

fn draft() -> Value {
    json!({"id":"","repo":"studio/web","revision":0,"config":{
        "runtime":"node:22-alpine","size":"small","agent":"auto","model":"","services":["redis:7-alpine"],
        "prepare":"echo setup","guidance":"Run tests",
        "files":[{"path":".config/settings","contents":"abc"}],
        "variables":[{"name":"TOKEN","secret":true,"value":"private-canary"},{"name":"MODE","secret":false,"value":"tests"}]}})
}
#[tokio::test]
async fn admin_and_operator_boundary() {
    let c = Client::new();
    for (user, code) in [("invalid", 401), (&c.member[..], 403)] {
        c.call(user, "", None, code).await;
        c.call(user, "", Some(draft()), code).await;
        c.call(user, "/detect", Some(json!({"repo":"studio/web"})), code)
            .await;
        c.call(user, "/x/archive", Some(json!({"revision":1})), code)
            .await;
        c.call(user, "/x/refresh", Some(json!({"revision":1})), code)
            .await;
    }
    let mut invalid = draft();
    invalid["repo"] = json!("../../etc");
    c.save(invalid, 400).await;
}

#[test]
fn operator_configuration() {
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "configured_child", "--ignored", "--nocapture"])
        .env(
            "TANGENT_CODING_REPOSITORIES",
            r#"{"studio/web":"/tmp/checkout","bad":"relative"}"#,
        )
        .env("TANGENT_CODING_RUNNER", "/usr/bin/false")
        .status()
        .unwrap();
    assert!(result.success());
}

#[tokio::test]
#[ignore = "invoked in operator_configuration with test-only environment"]
async fn configured_child() {
    let c = Client::new();
    let list = c.call(&c.owner, "", None, 200).await;
    assert_eq!(list["repositories"], json!(["studio/web"]));
    for input in [
        json!({"repo":"unknown"}),
        json!({"repo":"studio/web","checkout":"/tmp"}),
        json!({"repo":"studio/web"}),
    ] {
        c.call(&c.owner, "/detect", Some(input), 400).await;
    }
    for (pointer, v) in [
        ("/files/0/path", json!("../x")),
        ("/files/0/path", json!("/etc/a")),
        ("/files/0/path", json!("repo/key")),
        (
            "/files",
            json!([{"path":"a","contents":"x"},{"path":"a/b","contents":"y"}]),
        ),
        ("/variables/0/name", json!("PATH")),
        ("/variables/0/name", json!("MODE")),
        ("/variables/0/name", json!("X;ls")),
        ("/variables/0/value", Value::Null),
        ("/agent", json!("fake")),
        ("/runtime", json!("--privileged")),
        ("/extra_runtimes", json!(["node:24-alpine"])),
        (
            "/extra_runtimes",
            json!(["ruby:3.4-alpine", "ruby:3.4-alpine"]),
        ),
        ("/extra_runtimes", json!(["unknown:latest"])),
        ("/model", json!("invalid")),
        ("/services", json!(["mysql"])),
        ("/size", json!("custom")),
    ] {
        let mut d = draft();
        d["config"]["extra_runtimes"] = json!([]);
        *d["config"].pointer_mut(pointer).unwrap() = v;
        c.save(d, 400).await;
    }
    let mut mixed = draft();
    mixed["config"]["extra_runtimes"] = json!(["python:3.12-alpine", "golang:1.24-alpine"]);
    let row = c.save(mixed, 200).await;
    assert_eq!(
        row["config"]["extra_runtimes"],
        json!(["python:3.12-alpine", "golang:1.24-alpine"])
    );
    let creator = c.store.authenticate(&c.owner).unwrap();
    let member = c.store.authenticate(&c.member).unwrap();
    let owners = format!("/{}/owners", row["id"].as_str().unwrap());
    assert_eq!(row["owners"], json!([creator]));
    let update = |ids: Value| json!({"revision":1,"expected":[creator],"owners":ids});
    let secret = || {
        c.store.with_conn(|db| {
            db.query_row("SELECT sealed FROM coding_environments", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap()
        })
    };
    let before = secret();
    for ids in [json!([]), json!(["absent"])] {
        c.call(&c.owner, &owners, Some(update(ids)), 400).await;
    }
    let handoff = update(json!([member]));
    c.call(&c.member, &owners, Some(handoff.clone()), 403).await;
    let result = c.call(&c.owner, &owners, Some(handoff.clone()), 200).await;
    assert_eq!(result["environments"][0]["owners"], json!([member]));
    assert_eq!(result["environments"][0]["revision"], 1);
    assert_eq!(secret(), before);
    c.call(&c.owner, &owners, Some(handoff), 409).await;
    // A named owner without a GitHub grant cannot open an operator-only checkout.
    c.call(&c.member, "", None, 403).await;
    assert_eq!(row["state"], "Needs refresh");
    assert_eq!(row["config"]["variables"][1]["value"], "tests");
    assert_eq!(row["config"]["variables"][0]["value"], Value::Null);
    c.save(draft(), 409).await;
    let mut leak = row.clone();
    leak["config"]["variables"][0]["secret"] = json!(false);
    c.save(leak, 400).await;
    assert_eq!(row["config"]["auto_install"], false);
    assert_eq!(row["config"]["repository_skills"], false);
    let mut automatic = row.clone();
    automatic["config"]
        .as_object_mut()
        .unwrap()
        .remove("extra_runtimes");
    automatic["config"]["repository_skills"] = json!(true);
    automatic["config"]["auto_install"] = json!(true);
    let revised = c.save(automatic, 200).await;
    assert_eq!(revised["config"]["auto_install"], true);
    assert_eq!(revised["config"]["repository_skills"], true);
    assert_eq!(revised["revision"], 2);
    assert_eq!(
        revised["config"]["extra_runtimes"],
        row["config"]["extra_runtimes"]
    );
    // A config edit from an older client must never change ownership.
    assert_eq!(revised["owners"], json!([member]));
    c.save(row.clone(), 409).await;
    let sealed: String = c
        .store
        .with_conn(|db| db.query_row("SELECT sealed FROM coding_environments", [], |r| r.get(0)))
        .unwrap();
    assert!(!sealed.contains("private-canary") && !sealed.contains("Run tests"));
    let id = row["id"].as_str().unwrap();
    let refresh = format!("/{id}/refresh");
    let archive = format!("/{id}/archive");
    c.call(&c.owner, &archive, Some(json!({"revision":1})), 409)
        .await;
    let r = json!({"revision":2});
    c.call(&c.owner, &refresh, Some(r.clone()), 200).await;
    for _ in 0..50 {
        if c.call(&c.owner, "", None, 200).await["environments"][0]["state"] == "Failed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        c.call(&c.owner, "", None, 200).await["environments"][0]["state"],
        "Failed"
    );
    let archived = c.call(&c.owner, &archive, Some(r.clone()), 200).await;
    assert_eq!(archived["environments"][0]["state"], "Archived");
    c.call(&c.owner, &refresh, Some(r), 409).await;
    c.call(
        &c.owner,
        &owners,
        Some(json!({"revision":2,"expected":[member],"owners":[creator]})),
        409,
    )
    .await;
    c.save(revised, 409).await;
    assert_ne!(c.save(draft(), 200).await["id"], row["id"]);
}
