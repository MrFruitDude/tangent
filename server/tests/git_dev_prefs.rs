//! Developer preferences (wave 19, `git-dev-prefs`): the workspace branch format (GIT-08) and the
//! personal Code & reviews preferences on `user_settings`: git attachment format (GIT-21), moving
//! an issue to started on branch copy (GIT-30) and on open-in-tool / copy as prompt (REV-30),
//! where pull requests open (REV-31) and custom URL tool links (REV-28).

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

struct App {
    router: Router,
    store: Arc<Store>,
    ada: String,
    ada_token: String,
    max: String,
    max_token: String,
    team: String,
}

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn app() -> App {
    let (mailer, _sent) = Mailer::capture();
    let store = Store::open_memory().unwrap();
    let ada = store.create_user("Ada Lovelace", Some("ada@example.com"), "#123").unwrap();
    auth::set_role(&store, &ada, "admin").unwrap();
    let max = store.create_user("Max Planck", Some("max@example.com"), "#456").unwrap();
    let (team, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    store.mutate(&max, None, &[mutation("team_members", "m-max", "create", json!({"team_id": team}))]).unwrap();
    let ada_token = store.create_token(&ada, "native").unwrap();
    let max_token = store.create_token(&max, "native").unwrap();
    let store = Arc::new(store);
    let config = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    App { router: router_full(store.clone(), Config::new("http://tangent.test"), config), store, ada, ada_token, max, max_token, team }
}

impl App {
    async fn send(&self, method: &str, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned())))
    }

    fn workspace_row(&self, user: &str) -> Value {
        let boot = self.store.bootstrap_for(user).unwrap();
        boot["entities"]["workspace"].as_array().unwrap()[0].clone()
    }
}

#[tokio::test]
async fn git08_admins_set_the_branch_format_and_it_syncs() {
    let a = app();
    // No format yet: the synced row says null (the apps use the default).
    assert!(a.workspace_row(&a.max)["git_branch_format"].is_null());

    // Members can't change it.
    let (status, _) = a.send("PATCH", "/api/workspace", &a.max_token, Some(json!({"git_branch_format": "{{identifier}}"}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Unknown variables and unbalanced braces are refused with the reason.
    let (status, body) = a.send("PATCH", "/api/workspace", &a.ada_token, Some(json!({"git_branch_format": "{{branch}}-{{identifier}}"}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.to_string().contains("unknown variable {{branch}}"), "{body}");
    let (status, _) = a.send("PATCH", "/api/workspace", &a.ada_token, Some(json!({"git_branch_format": "{{identifier"}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // An admin saves one; every member receives it over sync.
    let (status, body) = a.send("PATCH", "/api/workspace", &a.ada_token, Some(json!({"git_branch_format": " {{identifier}}-{{title}}/{{username}} "}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["workspace"]["git_branch_format"], "{{identifier}}-{{title}}/{{username}}");
    assert_eq!(a.workspace_row(&a.max)["git_branch_format"], "{{identifier}}-{{title}}/{{username}}");
    let op = a.store.ops_for(0, 100_000, &a.max).unwrap().into_iter().rev().find(|o| o.entity == "workspace").unwrap();
    assert_eq!(op.data.unwrap()["git_branch_format"], "{{identifier}}-{{title}}/{{username}}");
    // The change is audited with its before and after.
    let audited: String = a
        .store
        .with_conn(|c| c.query_row("SELECT data FROM audit_events WHERE type = 'workspace.updated' ORDER BY id DESC LIMIT 1", [], |r| r.get(0)))
        .unwrap();
    assert!(audited.contains("git_branch_format"), "{audited}");

    // null goes back to the default.
    let (status, body) = a.send("PATCH", "/api/workspace", &a.ada_token, Some(json!({"git_branch_format": null}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(a.workspace_row(&a.max)["git_branch_format"].is_null());
}

#[tokio::test]
async fn git08_the_api_answers_the_format_and_branch_names_follow_it() {
    let a = app();
    a.store.mutate(&a.ada, None, &[mutation("issues", "i1", "create", json!({"team_id": a.team, "title": "Implement staging environment"}))]).unwrap();
    let q = json!({"query": "{ organization { gitBranchFormat } issue(id: \"TNG-1\") { branchName } }"});
    // Without a format, the API keeps its branch name and says null.
    let (_, before) = a.send("POST", "/graphql", &a.max_token, Some(q.clone())).await;
    assert!(before["data"]["organization"]["gitBranchFormat"].is_null(), "{before}");
    assert_eq!(before["data"]["issue"]["branchName"], "tng-1-implement-staging-environment");

    a.send("PATCH", "/api/workspace", &a.ada_token, Some(json!({"git_branch_format": "{{identifier}}-{{title}}/{{username}}"}))).await;
    let (_, after) = a.send("POST", "/graphql", &a.max_token, Some(q)).await;
    assert_eq!(after["data"]["organization"]["gitBranchFormat"], "{{identifier}}-{{title}}/{{username}}", "{after}");
    // {{username}} is the caller's handle.
    let handle: String = a.store.with_conn(|c| c.query_row("SELECT handle FROM users WHERE id = ?1", [&a.max], |r| r.get(0))).unwrap();
    assert_eq!(after["data"]["issue"]["branchName"], format!("tng-1-implement-staging-environment/{handle}"));
}

/// The username falls back as in the apps (`Workspace.branchUsername`): no handle, the email's
/// local part; no email either, the first name.
#[tokio::test]
async fn git08_branch_usernames_fall_back_to_the_email_then_the_first_name() {
    let a = app();
    a.store.mutate(&a.ada, None, &[mutation("issues", "i1", "create", json!({"team_id": a.team, "title": "Implement staging environment"}))]).unwrap();
    a.send("PATCH", "/api/workspace", &a.ada_token, Some(json!({"git_branch_format": "{{username}}/{{identifier}}"}))).await;
    let q = json!({"query": "{ issue(id: \"TNG-1\") { branchName } }"});
    a.store.with_conn(|c| c.execute("UPDATE users SET handle = NULL, email = 'm.planck@example.com' WHERE id = ?1", [&a.max])).unwrap();
    let (_, v) = a.send("POST", "/graphql", &a.max_token, Some(q.clone())).await;
    assert_eq!(v["data"]["issue"]["branchName"], "m-planck/tng-1", "the email's local part, made git-safe as the apps do: {v}");
    a.store.with_conn(|c| c.execute("UPDATE users SET email = NULL WHERE id = ?1", [&a.max])).unwrap();
    let (_, v) = a.send("POST", "/graphql", &a.max_token, Some(q)).await;
    assert_eq!(v["data"]["issue"]["branchName"], "max/tng-1", "{v}");
}

#[test]
fn code_and_reviews_preferences_have_defaults_and_are_validated() {
    let a = app();
    let s = |id: &str, kind: &str, data: Value| mutation("user_settings", id, kind, data);
    let ops = a.store.mutate(&a.max, None, &[s("set-max", "create", json!({}))]).unwrap();
    let row = ops.iter().find(|o| o.entity == "user_settings").unwrap().data.clone().unwrap();
    // GIT-21: title and repository, as before; GIT-30 and REV-30: on; REV-31: Tangent's own view.
    assert_eq!(row["git_attachment_format"], "title_repo");
    assert_eq!(row["start_on_branch_copy"], true);
    assert_eq!(row["start_on_open_in_tool"], true);
    assert_eq!(row["pr_open_in"], "tangent");
    assert_eq!(row["coding_tools"], json!([]));

    let ops = a
        .store
        .mutate(
            &a.max,
            None,
            &[s(
                "set-max",
                "update",
                json!({
                    "git_attachment_format": "title",
                    "start_on_branch_copy": false,
                    "start_on_open_in_tool": false,
                    "pr_open_in": "graphite",
                    "coding_tools": [{"id": "zed", "name": "Zed", "url": "zed://open?issue={{issue.identifier}}&prompt={{prompt}}"}],
                }),
            )],
        )
        .unwrap();
    let row = ops.iter().find(|o| o.entity == "user_settings").unwrap().data.clone().unwrap();
    assert_eq!(row["git_attachment_format"], "title");
    assert_eq!(row["start_on_branch_copy"], false);
    assert_eq!(row["start_on_open_in_tool"], false);
    assert_eq!(row["pr_open_in"], "graphite");
    assert_eq!(row["coding_tools"][0]["name"], "Zed");

    let bad = |data: Value| a.store.mutate(&a.max, None, &[s("set-max", "update", data)]).unwrap_err().message;
    assert!(bad(json!({"git_attachment_format": "repo"})).contains("git_attachment_format must be"));
    assert!(bad(json!({"pr_open_in": "gitlab"})).contains("pr_open_in must be"));
    assert!(bad(json!({"start_on_branch_copy": null})).contains("cannot be empty"));
    // REV-28: a custom link needs a name and an http(s) or app URL; no script schemes.
    assert!(bad(json!({"coding_tools": [{"id": "x", "name": "", "url": "https://x.test/{{issue.identifier}}"}]})).contains("name"));
    assert!(bad(json!({"coding_tools": [{"id": "x", "name": "X", "url": "javascript:alert(1)"}]})).contains("url"));
    assert!(bad(json!({"coding_tools": [{"id": "x", "name": "X", "url": "file:///bin/sh"}]})).contains("url"));
    assert!(bad(json!({"coding_tools": [{"id": "x", "name": "X", "url": "https://x.test/{{nope}}"}]})).contains("{{nope}}"));
    assert!(bad(json!({"coding_tools": {"id": "x"}})).contains("coding_tools"));

    // Still private: Ada never receives Max's preferences.
    assert!(a.store.bootstrap_for(&a.ada).unwrap()["entities"]["user_settings"].as_array().unwrap().is_empty());
    let _ = a.max;
}
