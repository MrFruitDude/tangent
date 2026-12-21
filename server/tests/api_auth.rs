//! API keys, OAuth apps and app actors (wave 4, api-auth-apps): personal and scoped keys
//! (API-03/04/05), authorized apps (SEC-10), OAuth consent, rotation and grants (API-06..11),
//! app install approvals (SEC-17) and the app directory (API-35).

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::auth::{self, AuthConfig, Email, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const T0: i64 = 1_800_000_000_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Olga the owner, Adam an admin, Mia a member of TNG, Gus a guest of TNG, Pia a member of the
/// private team SEC. TNG and OTH are public.
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    adam: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    oth: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
    mail: Arc<Mutex<Vec<Email>>>,
}

fn app() -> App {
    app_with(Store::open_memory().unwrap())
}

fn app_with(store: Store) -> App {
    store.set_now(Some(T0));
    // App webhook receivers run on loopback: an operator who allows that.
    store.set_allow_private_outbound(true);
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let adam = store.create_user("Adam Admin", Some("adam@example.com"), "#222").unwrap();
    auth::set_role(&store, &adam, "admin").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#333").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let gus = store.create_user("Gus Guest", Some("gus@example.com"), "#444").unwrap();
    auth::set_role(&store, &gus, "guest").unwrap();
    let pia = store.create_user("Pia Private", Some("pia@example.com"), "#555").unwrap();
    auth::set_role(&store, &pia, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (oth, _) = seed::create_team(&store, &owner, "OTH", "Other", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &gus), (&sec, &pia), (&tng, &adam), (&oth, &mia)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &adam, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, mail) = Mailer::capture();
    let config = AuthConfig::new(Some("http://tangent.test".into()), "http://tangent.test", mailer);
    let router = router_full(store.clone(), Config::new("http://tangent.test"), config);
    App { router, store, owner, adam, mia, gus, pia, tng, oth, sec, tok, mail }
}

impl App {
    fn t(&self, user: &str) -> String {
        self.tok[user].clone()
    }

    async fn raw(&self, method: &str, path: &str, auth: Option<&str>, content_type: &str, body: String, extra: &[(&str, &str)]) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", content_type);
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// JSON request with an `Authorization` value as given.
    async fn call(&self, auth: Option<&str>, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, _, text) = self.raw(method, path, auth, "application/json", body.map(|b| b.to_string()).unwrap_or_default(), &[]).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// JSON request as `user` with their native token.
    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.call(Some(&format!("Bearer {}", self.t(user))), method, path, body).await
    }

    async fn gql(&self, auth: &str, query: &str, variables: Value) -> Value {
        self.call(Some(auth), "POST", "/graphql", Some(json!({"query": query, "variables": variables}))).await.1
    }

    /// Mint a key as `user`; returns `(key, id)`.
    async fn key(&self, user: &str, body: Value) -> (String, String) {
        let (s, b) = self.send(user, "POST", "/api/api-keys", Some(body)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        (b["key"].as_str().unwrap().to_string(), b["id"].as_str().unwrap().to_string())
    }

    fn issue_in(&self, team: &str, title: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.store.mutate(&self.owner, None, &[m("issues", &id, "create", json!({"team_id": team, "title": title}))]).unwrap();
        id
    }
}

fn errors(body: &Value) -> String {
    body["errors"].to_string()
}

// ---- API-03, API-04, API-05: personal, scoped and administered keys ------------------------

#[tokio::test]
async fn personal_keys_are_minted_listed_and_revoked_by_their_owner() {
    let a = app();
    // Mint with the old body (label only): still a full key that works bare on /graphql.
    let (key, id) = a.key(&a.mia, json!({"label": "scripts"})).await;
    assert!(key.starts_with("tangent_api_"));
    let d = a.gql(&key, "{ viewer { name } }", json!({})).await;
    assert_eq!(d["data"]["viewer"]["name"], "Mia Member", "{d}");
    // A full key also works on the native API, as before.
    assert_eq!(a.call(Some(&format!("Bearer {key}")), "GET", "/api/bootstrap", None).await.0, StatusCode::OK);

    // Listed without the secret.
    let (s, list) = a.send(&a.mia, "GET", "/api/api-keys", None).await;
    assert_eq!(s, StatusCode::OK);
    let keys = list["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0]["id"], id);
    assert_eq!(keys[0]["label"], "scripts");
    assert!(keys[0]["scopes"].is_null() && keys[0]["teamIds"].is_null());
    assert!(!list.to_string().contains(&key), "the secret is never listed");
    // Someone else's list does not show it, and they cannot revoke it.
    let (_, other) = a.send(&a.pia, "GET", "/api/api-keys", None).await;
    assert_eq!(other["keys"], json!([]));
    assert_eq!(a.send(&a.pia, "DELETE", &format!("/api/api-keys/{id}"), None).await.0, StatusCode::NOT_FOUND);

    // The owner revokes it; it stops working everywhere.
    assert_eq!(a.send(&a.mia, "DELETE", &format!("/api/api-keys/{id}"), None).await.0, StatusCode::OK);
    let d = a.gql(&key, "{ viewer { name } }", json!({})).await;
    assert!(d["errors"].is_array(), "{d}");
    assert_eq!(a.send(&a.mia, "GET", "/api/api-keys", None).await.1["keys"], json!([]));
}

/// `issues:create` covers "new issues and their attachments": a bug-capture tool with
/// that scope uploads its screenshots (`fileUpload`, or a multipart post to `/api/files`) and
/// links its report back, but posting a comment with the attachment still needs
/// `comments:create`, and a read-only key uploads nothing.
#[tokio::test]
async fn issue_scoped_keys_upload_files_and_attach_them() {
    let store = Store::open_memory().unwrap();
    store.set_files_dir(Some(std::env::temp_dir().join(format!("tangent-api-auth-{}", uuid::Uuid::new_v4().simple()))));
    let a = app_with(store);
    let (read, _) = a.key(&a.mia, json!({"label": "read", "scopes": ["read"]})).await;
    let (issues, _) = a.key(&a.mia, json!({"label": "capture", "scopes": ["read", "issues:create"]})).await;
    let upload = r#"mutation { fileUpload(contentType: "image/png", filename: "shot.png", size: 4) { success uploadFile { assetUrl } } }"#;
    assert!(errors(&a.gql(&read, upload, json!({})).await).contains("scope"));
    let d = a.gql(&issues, upload, json!({})).await;
    assert_eq!(d["data"]["fileUpload"]["success"], true, "{d}");
    let form = "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"log.txt\"\r\nContent-Type: text/plain\r\n\r\nboot ok\r\n--b--\r\n".to_string();
    let (s, _, body) = a.raw("POST", "/api/files", Some(&issues), "multipart/form-data; boundary=b", form.clone(), &[]).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let saved: Value = serde_json::from_str(&body).unwrap();
    assert_eq!((saved["filename"].as_str(), saved["content_type"].as_str(), saved["size"].as_i64()), (Some("log.txt"), Some("text/plain"), Some(7)));
    assert_eq!(a.raw("POST", "/api/files", Some(&read), "multipart/form-data; boundary=b", form, &[]).await.0, StatusCode::FORBIDDEN);
    let empty = "--b\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nhi\r\n--b--\r\n".to_string();
    assert_eq!(a.raw("POST", "/api/files", Some(&issues), "multipart/form-data; boundary=b", empty, &[]).await.0, StatusCode::BAD_REQUEST);
    // The narrow key files the issue, then attaches its report to it.
    let created = a.gql(&issues, "mutation { issueCreate(input: { teamId: \"TNG\", title: \"Crash on save\" }) { success issue { id } } }", json!({})).await;
    let issue = created["data"]["issueCreate"]["issue"]["id"].as_str().unwrap_or_else(|| panic!("{created}")).to_string();
    let attach = "mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success } }";
    let d = a.gql(&issues, attach, json!({"i": {"issueId": issue, "url": "https://capture.example/r/1", "title": "Report"}})).await;
    assert_eq!(d["data"]["attachmentCreate"]["success"], true, "{d}");
    let d = a.gql(&issues, attach, json!({"i": {"issueId": issue, "url": "https://capture.example/r/2", "title": "Report", "commentBody": "see report"}})).await;
    assert!(errors(&d).contains("comments:create"), "{d}");
    assert!(errors(&a.gql(&read, attach, json!({"i": {"issueId": issue, "url": "https://capture.example/r/3", "title": "R"}})).await).contains("scope"));

    // `issues:create` is "new issues and their attachments": it never edits an existing
    // attachment (the same-URL upsert), and never attaches to an issue someone else created.
    let full = format!("Bearer {}", a.t(&a.owner));
    let theirs = a.issue_in(&a.tng, "Someone else's issue");
    let d = a.gql(&full, attach, json!({"i": {"issueId": theirs, "url": "https://ci.example/run/9", "title": "CI run", "subtitle": "passed"}})).await;
    assert_eq!(d["data"]["attachmentCreate"]["success"], true, "{d}");
    let d = a.gql(&issues, attach, json!({"i": {"issueId": theirs, "url": "https://ci.example/run/9", "title": "Hijacked", "subtitle": "failed", "metadata": {"x": 1}}})).await;
    assert!(errors(&d).contains("write"), "overwriting someone else's attachment must be refused: {d}");
    let d = a.gql(&issues, attach, json!({"i": {"issueId": theirs, "url": "https://capture.example/r/4", "title": "Spam"}})).await;
    assert!(errors(&d).contains("write"), "attaching to an issue the key did not create must be refused: {d}");
    let d = a.gql(&issues, attach, json!({"i": {"issueId": issue, "url": "https://capture.example/r/1", "title": "Changed"}})).await;
    assert!(errors(&d).contains("write"), "even its own attachment is not edited with `issues:create`: {d}");
    // Repeating its own attachment unchanged is a retry: it answers with the attachment.
    let d = a.gql(&issues, attach, json!({"i": {"issueId": issue, "url": "https://capture.example/r/1", "title": "Report"}})).await;
    assert_eq!(d["data"]["attachmentCreate"]["success"], true, "{d}");
    let titles: Vec<String> = a
        .store
        .with_conn(|c| {
            let mut st = c.prepare("SELECT title || '|' || COALESCE(subtitle, '') FROM attachments WHERE url IN ('https://ci.example/run/9', 'https://capture.example/r/1') ORDER BY url")?;
            st.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<String>>>()
        })
        .unwrap();
    assert_eq!(titles, ["Report|", "CI run|passed"]);
}

#[tokio::test]
async fn scoped_keys_are_limited_to_their_levels() {
    let a = app();
    let (read, _) = a.key(&a.mia, json!({"label": "read", "scopes": ["read"]})).await;
    let (issues, _) = a.key(&a.mia, json!({"label": "issues", "scopes": ["issues:create"]})).await;
    let (comments, _) = a.key(&a.mia, json!({"label": "comments", "scopes": ["comments:create"]})).await;
    let create = "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success issue { id } } }";
    let comment = "mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }";
    let update = "mutation($id: String!) { issueUpdate(id: $id, input: { title: \"Renamed\" }) { success } }";
    let issue = a.issue_in(&a.tng, "Existing");

    // Read-only: reads work, every write is refused.
    let d = a.gql(&read, "{ issues { nodes { id } } }", json!({})).await;
    assert!(d["errors"].is_null(), "{d}");
    assert!(errors(&a.gql(&read, create, json!({"i": {"teamId": a.tng, "title": "x"}})).await).contains("scope"));
    // Issue-only: creates issues, cannot comment or edit.
    let d = a.gql(&issues, create, json!({"i": {"teamId": a.tng, "title": "From a script"}})).await;
    assert_eq!(d["data"]["issueCreate"]["success"], true, "{d}");
    assert!(errors(&a.gql(&issues, comment, json!({"i": {"issueId": issue, "body": "hi"}})).await).contains("scope"));
    assert!(errors(&a.gql(&issues, update, json!({"id": issue})).await).contains("scope"));
    // Comment-only: comments, cannot create issues.
    let d = a.gql(&comments, comment, json!({"i": {"issueId": issue, "body": "hi"}})).await;
    assert_eq!(d["data"]["commentCreate"]["success"], true, "{d}");
    assert!(errors(&a.gql(&comments, create, json!({"i": {"teamId": a.tng, "title": "x"}})).await).contains("scope"));
    // Not admin: webhooks are refused.
    let d = a.gql(&read, "mutation { webhookCreate(input: { url: \"https://example.com/h\", resourceTypes: [\"Issue\"] }) { success } }", json!({})).await;
    assert!(errors(&d).contains("admin"), "{d}");

    // The native API and sync refuse scoped keys. MCP takes them within their levels and teams
    // (wave 11, API-33): a read key lists tools but cannot write.
    let mcp_write = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "update_issue", "arguments": {"issue": issue, "title": "x"}}});
    let (s, b) = a.call(Some(&format!("Bearer {read}")), "POST", "/mcp", Some(mcp_write)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b["result"]["isError"], true, "{b}");
    for k in [&read, &issues] {
        assert_eq!(a.call(Some(&format!("Bearer {k}")), "GET", "/api/bootstrap", None).await.0, StatusCode::UNAUTHORIZED);
        let mcp = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        assert_eq!(a.call(Some(&format!("Bearer {k}")), "POST", "/mcp", Some(mcp)).await.0, StatusCode::OK);
        // and cannot mint further keys or register apps.
        assert_eq!(a.call(Some(k), "POST", "/api/api-keys", Some(json!({}))).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(a.call(Some(k), "GET", "/api/api-keys", None).await.0, StatusCode::UNAUTHORIZED);
    }
    // Unknown levels are refused at minting.
    let (s, b) = a.send(&a.mia, "POST", "/api/api-keys", Some(json!({"scopes": ["everything"]}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
}

#[tokio::test]
async fn team_limited_keys_read_and_write_only_inside_their_teams() {
    let a = app();
    let (key, _) = a.key(&a.mia, json!({"label": "tng only", "scopes": ["read", "write"], "teamIds": ["TNG"]})).await;
    let tng_issue = a.issue_in(&a.tng, "In TNG");
    let oth_issue = a.issue_in(&a.oth, "In OTH");

    // Reads: only TNG's issues and team.
    let d = a.gql(&key, "{ issues { nodes { id } } teams { nodes { key } } }", json!({})).await;
    let ids: Vec<&str> = d["data"]["issues"]["nodes"].as_array().unwrap().iter().filter_map(|n| n["id"].as_str()).collect();
    assert!(ids.contains(&tng_issue.as_str()) && !ids.contains(&oth_issue.as_str()), "{d}");
    assert_eq!(d["data"]["teams"]["nodes"], json!([{"key": "TNG"}]));
    assert!(a.gql(&key, "query($id: String!) { issue(id: $id) { id } }", json!({"id": oth_issue})).await["errors"].is_array());

    // Writes: inside TNG yes; into OTH, onto OTH's issue or moving an issue to OTH, no.
    let d = a.gql(&key, "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success } }", json!({"i": {"teamId": a.tng, "title": "ok"}})).await;
    assert_eq!(d["data"]["issueCreate"]["success"], true, "{d}");
    let d = a.gql(&key, "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success } }", json!({"i": {"teamId": a.oth, "title": "no"}})).await;
    assert!(d["errors"].is_array(), "{d}");
    let d = a.gql(&key, "mutation($id: String!) { issueUpdate(id: $id, input: { title: \"x\" }) { success } }", json!({"id": oth_issue})).await;
    assert!(d["errors"].is_array(), "{d}");
    let d = a.gql(&key, "mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": oth_issue, "body": "x"}})).await;
    assert!(d["errors"].is_array(), "{d}");
    let d = a.gql(&key, "mutation($id: String!, $t: String!) { issueUpdate(id: $id, input: { teamId: $t }) { success } }", json!({"id": tng_issue, "t": a.oth})).await;
    assert!(d["errors"].is_array(), "{d}");
    assert_eq!(a.store.with_conn(|c| c.query_row("SELECT team_id FROM issues WHERE id = ?1", [&tng_issue], |r| r.get::<_, String>(0))).unwrap(), a.tng);

    // Teams must be ones the person sees; team limits exclude `admin`.
    assert_eq!(a.send(&a.mia, "POST", "/api/api-keys", Some(json!({"teamIds": ["SEC"]}))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(a.send(&a.adam, "POST", "/api/api-keys", Some(json!({"scopes": ["admin"], "teamIds": ["TNG"]}))).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn admins_control_who_mints_keys_and_can_list_and_revoke_all() {
    let a = app();
    let (mia_key, mia_id) = a.key(&a.mia, json!({"label": "mia"})).await;
    let (pia_key, _) = a.key(&a.pia, json!({"label": "pia", "scopes": ["read"]})).await;
    let (adam_key, _) = a.key(&a.adam, json!({"label": "adam"})).await;
    // Guests never mint keys.
    assert_eq!(a.send(&a.gus, "POST", "/api/api-keys", Some(json!({}))).await.0, StatusCode::FORBIDDEN);

    // An admin (not only the owner) turns minting off for members.
    let (s, p) = a.send(&a.adam, "PUT", "/api/workspace/permissions", Some(json!({"create_api_keys": "admin"}))).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(a.send(&a.mia, "POST", "/api/api-keys", Some(json!({}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.adam, "POST", "/api/api-keys", Some(json!({}))).await.0, StatusCode::OK);
    // Members cannot change it back.
    assert_eq!(a.send(&a.mia, "PUT", "/api/workspace/permissions", Some(json!({"create_api_keys": "member"}))).await.0, StatusCode::FORBIDDEN);

    // Only admins see every key, with its owner.
    assert_eq!(a.send(&a.mia, "GET", "/api/admin/api-keys", None).await.0, StatusCode::FORBIDDEN);
    let (s, all) = a.send(&a.adam, "GET", "/api/admin/api-keys", None).await;
    assert_eq!(s, StatusCode::OK);
    let owners: Vec<&str> = all["keys"].as_array().unwrap().iter().filter_map(|k| k["userName"].as_str()).collect();
    assert!(owners.contains(&"Mia Member") && owners.contains(&"Pia Private") && owners.contains(&"Adam Admin"), "{all}");
    assert!(!all.to_string().contains(&mia_key));

    // Revoke one person's key, then everything.
    assert_eq!(a.send(&a.mia, "DELETE", &format!("/api/admin/api-keys/{mia_id}"), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.adam, "DELETE", &format!("/api/admin/api-keys/{mia_id}"), None).await.0, StatusCode::OK);
    assert!(a.gql(&mia_key, "{ viewer { id } }", json!({})).await["errors"].is_array());
    let (s, r) = a.send(&a.adam, "POST", "/api/admin/api-keys/revoke-all", None).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert!(r["revoked"].as_u64().unwrap() >= 3, "{r}");
    for k in [&pia_key, &adam_key] {
        assert!(a.gql(k, "{ viewer { id } }", json!({})).await["errors"].is_array());
    }
    assert_eq!(a.send(&a.adam, "GET", "/api/admin/api-keys", None).await.1["keys"], json!([]));
    // Each is in the audit log.
    let (_, log) = a.send(&a.owner, "GET", "/api/audit", None).await;
    assert!(log.to_string().contains("api_key.revoked_all"), "{log}");
}

#[test]
fn keys_from_older_databases_get_ids_and_stay_full_access() {
    let path = std::env::temp_dir().join(format!("tangent-keys-{}.db", uuid::Uuid::new_v4().simple())).to_string_lossy().into_owned();
    let store = Store::open(&path).unwrap();
    let u = store.create_user("Old Timer", Some("old@example.com"), "#000").unwrap();
    // A key minted the old way: a bare `tokens` row.
    store.add_token(&u, "tangent_api_legacy", "api-key: legacy").unwrap();
    store.with_conn(|c| c.execute("DELETE FROM api_keys", [])).unwrap();
    drop(store);
    for _ in 0..2 {
        let store = Store::open(&path).unwrap();
        let n: i64 = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM api_keys WHERE label = 'legacy' AND scopes IS NULL", [], |r| r.get(0))).unwrap();
        assert_eq!(n, 1, "backfilled once, idempotent on reopen");
        assert_eq!(store.authenticate("tangent_api_legacy").as_deref(), Some(u.as_str()));
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn apps_from_older_databases_keep_working_after_the_upgrade() {
    let path = std::env::temp_dir().join(format!("tangent-apps-{}.db", uuid::Uuid::new_v4().simple())).to_string_lossy().into_owned();
    let store = Store::open(&path).unwrap();
    let u = store.create_user("Old Admin", Some("old@example.com"), "#000").unwrap();
    // Roll the database back to before this change: an app row with only the old columns,
    // tokens without `via`, no `created_as` on issues and comments.
    store
        .with_conn(|c| {
            c.execute_batch(
                "DROP TABLE app_requests; DROP TABLE app_installs; DROP TABLE oauth_grants;
                 ALTER TABLE oauth_apps DROP COLUMN description; ALTER TABLE oauth_apps DROP COLUMN developer; ALTER TABLE oauth_apps DROP COLUMN developer_url;
                 ALTER TABLE oauth_apps DROP COLUMN icon_url; ALTER TABLE oauth_apps DROP COLUMN webhook_url; ALTER TABLE oauth_apps DROP COLUMN webhook_secret;
                 ALTER TABLE oauth_apps DROP COLUMN scopes; ALTER TABLE oauth_apps DROP COLUMN public; ALTER TABLE oauth_apps DROP COLUMN client_credentials;
                 ALTER TABLE oauth_apps DROP COLUMN listing; ALTER TABLE oauth_apps DROP COLUMN showcase; ALTER TABLE oauth_apps DROP COLUMN actor_user_id;
                 ALTER TABLE oauth_apps DROP COLUMN updated_at; ALTER TABLE oauth_tokens DROP COLUMN via; ALTER TABLE webhooks DROP COLUMN app_client_id;
                 ALTER TABLE issues DROP COLUMN created_as; ALTER TABLE comments DROP COLUMN created_as;",
            )?;
            c.execute("INSERT INTO oauth_apps (client_id, name, secret_hash, redirect_uris, owner_id, created_at) VALUES ('old-app', 'Old app', 'x', '[\"https://old.example/cb\"]', ?1, '2024-01-01T00:00:00Z')", [&u])
        })
        .unwrap();
    drop(store);
    for _ in 0..2 {
        let store = Store::open(&path).unwrap();
        let (public, scopes, listing): (bool, String, String) = store.with_conn(|c| c.query_row("SELECT public, scopes, listing FROM oauth_apps WHERE client_id = 'old-app'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))).unwrap();
        assert!(public, "apps from before stay open to every member");
        assert_eq!((scopes.as_str(), listing.as_str()), ("read", "none"));
        let n: i64 = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM pragma_table_info('issues') WHERE name = 'created_as'", [], |r| r.get(0))).unwrap();
        assert_eq!(n, 1);
        let n: i64 = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM oauth_grants, app_installs, app_requests", [], |r| r.get(0))).unwrap();
        assert_eq!(n, 0, "the new tables exist");
    }
    // A new app made after the upgrade is private by default; the old one stays public.
    let store = Store::open(&path).unwrap();
    store.with_conn(|c| c.execute("INSERT INTO oauth_apps (client_id, name, secret_hash, redirect_uris, owner_id, created_at) VALUES ('new-app', 'New', 'x', '[]', NULL, '2026-01-01T00:00:00Z')", [])).unwrap();
    let publics: i64 = store.with_conn(|c| c.query_row("SELECT SUM(public) FROM oauth_apps", [], |r| r.get(0))).unwrap();
    assert_eq!(publics, 1);
    let _ = std::fs::remove_file(&path);
}

// ---- OAuth apps: helpers ----------------------------------------------------------------------

const CALLBACK: &str = "https://vendor.example/oauth/callback";

fn qp(location: &str, key: &str) -> Option<String> {
    let q = location.split_once('?')?.1;
    serde_urlencoded::from_str::<Vec<(String, String)>>(q).ok()?.into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// The value of `<input ... name="NAME" value="...">` in a page.
fn input_value(html: &str, name: &str) -> Option<String> {
    let at = html.find(&format!("name=\"{name}\" value=\""))?;
    let rest = &html[at + name.len() + 15..];
    Some(rest[..rest.find('"')?].to_string())
}

fn pkce() -> (String, String) {
    use base64::Engine;
    use sha2::Digest;
    let verifier = format!("v-{}-{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

impl App {
    /// Register an app as `user`; returns the JSON with `clientId` and `clientSecret`.
    async fn register(&self, user: &str, body: Value) -> Value {
        let (s, b) = self.send(user, "POST", "/api/oauth/apps", Some(body)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b
    }

    /// Sign in on the consent pages by email code, as a browser would; returns the cookie header.
    async fn browser(&self, email: &str) -> String {
        let (s, b) = self.call(None, "POST", "/api/auth/email/start", Some(json!({"email": email}))).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        // The email goes out in the background.
        let mut body = None;
        for _ in 0..200 {
            body = self.mail.lock().unwrap().iter().rev().find(|m| m.to == email).map(|m| m.body.clone());
            if body.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        self.mail.lock().unwrap().clear();
        let body = body.expect("a sign-in email");
        let code: String = body.split("code is ").nth(1).unwrap().chars().take(6).collect();
        let (s, v) = self.call(None, "POST", "/api/auth/email/verify", Some(json!({"email": email, "code": code}))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let (s, headers, _) = self.raw("POST", "/oauth/session", None, "application/json", json!({"token": v["token"]}).to_string(), &[]).await;
        assert_eq!(s, StatusCode::OK);
        let cookie = headers["set-cookie"].to_str().unwrap().to_string();
        assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax") && cookie.contains("Path=/oauth"), "{cookie}");
        cookie.split(';').next().unwrap().to_string()
    }

    async fn page(&self, cookie: Option<&str>, path: &str) -> (StatusCode, String) {
        let extra: Vec<(&str, &str)> = cookie.map(|c| vec![("cookie", c)]).unwrap_or_default();
        let (s, _, html) = self.raw("GET", path, None, "text/html", String::new(), &extra).await;
        (s, html)
    }

    async fn form(&self, cookie: Option<&str>, path: &str, pairs: &[(&str, String)]) -> (StatusCode, HeaderMap, String) {
        let extra: Vec<(&str, &str)> = cookie.map(|c| vec![("cookie", c)]).unwrap_or_default();
        self.raw("POST", path, None, "application/x-www-form-urlencoded", serde_urlencoded::to_string(pairs).unwrap(), &extra).await
    }

    /// Open the consent page signed in, approve it, and return the redirect location.
    async fn approve(&self, cookie: &str, flow: &[(&str, String)], extra: &[(&str, String)]) -> String {
        let path = format!("/oauth/authorize?{}", serde_urlencoded::to_string(flow).unwrap());
        let (s, html) = self.page(Some(cookie), &path).await;
        assert_eq!(s, StatusCode::OK, "{html}");
        let csrf = input_value(&html, "csrf").unwrap_or_else(|| panic!("no csrf on {html}"));
        let mut pairs = flow.to_vec();
        pairs.push(("csrf", csrf));
        pairs.push(("decision", "approve".into()));
        pairs.extend_from_slice(extra);
        let (s, h, body) = self.form(Some(cookie), "/oauth/authorize", &pairs).await;
        assert!(s.is_redirection(), "{s} {body}");
        h["location"].to_str().unwrap().to_string()
    }

    async fn token(&self, pairs: &[(&str, &str)]) -> (StatusCode, Value) {
        let (s, _, body) = self.raw("POST", "/oauth/token", None, "application/x-www-form-urlencoded", serde_urlencoded::to_string(pairs).unwrap(), &[]).await;
        (s, serde_json::from_str(&body).unwrap_or(Value::Null))
    }
}

fn flow(client_id: &str, scope: &str, challenge: &str, actor: Option<&str>) -> Vec<(&'static str, String)> {
    let mut f = vec![
        ("client_id", client_id.to_string()),
        ("redirect_uri", CALLBACK.to_string()),
        ("response_type", "code".to_string()),
        ("scope", scope.to_string()),
        ("state", "s7ate".to_string()),
        ("code_challenge", challenge.to_string()),
        ("code_challenge_method", "S256".to_string()),
    ];
    if let Some(a) = actor {
        f.push(("actor", a.to_string()));
    }
    f
}

// ---- API-06: browser consent, callback URLs, state and PKCE ----------------------------------

/// The `form-action` source list of a page's CSP header.
fn form_action(headers: &HeaderMap) -> Vec<String> {
    let csp = headers["content-security-policy"].to_str().unwrap();
    let dir = csp.split(';').map(str::trim).find(|d| d.starts_with("form-action")).unwrap_or_else(|| panic!("no form-action in {csp}"));
    dir.split_whitespace().skip(1).map(String::from).collect()
}

#[tokio::test]
async fn consent_pages_let_the_form_redirect_back_to_the_apps_callback() {
    // Browsers apply `form-action` to the redirect that follows a form post, so the consent
    // page must allow the app's registered callback, or Approve and Deny never reach the app.
    let a = app();
    let native = "http://127.0.0.1:53682/cb";
    let reg = a.register(&a.mia, json!({"name": "Clipper", "redirectUris": [CALLBACK, native]})).await;
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let (_, challenge) = pkce();
    let f = flow(&cid, "read", &challenge, None);
    let path = format!("/oauth/authorize?{}", serde_urlencoded::to_string(&f).unwrap());

    // Signed out (the pasted-token form posts and redirects too).
    let (s, h, _) = a.raw("GET", &path, None, "text/html", String::new(), &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(form_action(&h), ["'self'", "https://vendor.example"]);

    // Signed in.
    let cookie = a.browser("mia@example.com").await;
    let (_, h, _) = a.raw("GET", &path, None, "text/html", String::new(), &[("cookie", &cookie)]).await;
    assert_eq!(form_action(&h), ["'self'", "https://vendor.example"]);

    // A desktop app's loopback callback is allowed by its own origin, port included.
    let mut nf = f.clone();
    nf[1].1 = native.to_string();
    let npath = format!("/oauth/authorize?{}", serde_urlencoded::to_string(&nf).unwrap());
    let (_, h, _) = a.raw("GET", &npath, None, "text/html", String::new(), &[("cookie", &cookie)]).await;
    assert_eq!(form_action(&h), ["'self'", "http://127.0.0.1:53682"]);

    // Pages that never redirect to the app keep `'self'` only.
    let (_, h, _) = a.raw("GET", "/oauth/authorize?client_id=nope", None, "text/html", String::new(), &[]).await;
    assert_eq!(form_action(&h), ["'self'"]);
}

#[tokio::test]
async fn browser_consent_signs_in_by_email_and_needs_its_csrf_token() {
    let a = app();
    let reg = a.register(&a.mia, json!({"name": "Clipper", "redirectUris": [CALLBACK], "developer": "Clip Co"})).await;
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let (verifier, challenge) = pkce();
    let f = flow(&cid, "read,write", &challenge, None);
    let path = format!("/oauth/authorize?{}", serde_urlencoded::to_string(&f).unwrap());

    // Not signed in: the page offers email sign-in (and the token fallback), and no approve form with a CSRF token.
    let (s, html) = a.page(None, &path).await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("Email me a code") && html.contains("Clipper") && html.contains("Clip Co"), "{html}");
    assert!(input_value(&html, "csrf").is_none());

    // Signed in by email code: who you are and what the app asks for.
    let cookie = a.browser("mia@example.com").await;
    let (_, html) = a.page(Some(&cookie), &path).await;
    assert!(html.contains("Signed in as <strong>Mia Member</strong>"), "{html}");
    assert!(html.contains("Create and change anything you can"), "{html}");

    // A forged submit (no or wrong CSRF token) is refused, and nothing redirects back.
    let mut forged = f.clone();
    forged.push(("decision", "approve".into()));
    let (s, _, _) = a.form(Some(&cookie), "/oauth/authorize", &forged).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    forged.push(("csrf", "nope".into()));
    assert_eq!(a.form(Some(&cookie), "/oauth/authorize", &forged).await.0, StatusCode::BAD_REQUEST);

    // Approve: back to the registered callback with the code and state; PKCE exchange works.
    let location = a.approve(&cookie, &f, &[]).await;
    assert!(location.starts_with(CALLBACK));
    assert_eq!(qp(&location, "state").as_deref(), Some("s7ate"));
    let code = qp(&location, "code").unwrap();
    let (s, t) = a.token(&[("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("redirect_uri", CALLBACK), ("code_verifier", "wrong")]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{t}");
    // The code was used up by the failed attempt, as before; authorize again.
    let code = qp(&a.approve(&cookie, &f, &[]).await, "code").unwrap();
    let (s, t) = a.token(&[("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("redirect_uri", CALLBACK), ("code_verifier", &verifier)]).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    let d = a.gql(&format!("Bearer {}", t["access_token"].as_str().unwrap()), "{ viewer { name } }", json!({})).await;
    assert_eq!(d["data"]["viewer"]["name"], "Mia Member");

    // Deny goes back with access_denied and the state.
    let mut deny = f.clone();
    deny.push(("decision", "deny".into()));
    let (s, h, _) = a.form(Some(&cookie), "/oauth/authorize", &deny).await;
    assert!(s.is_redirection());
    assert_eq!(qp(h["location"].to_str().unwrap(), "error").as_deref(), Some("access_denied"));

    // Callback URLs are managed on the app: an unregistered one is refused until it is added.
    let other = "https://vendor.example/other";
    let mut f2 = f.clone();
    f2[1].1 = other.into();
    let (s, html) = a.page(Some(&cookie), &format!("/oauth/authorize?{}", serde_urlencoded::to_string(&f2).unwrap())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{html}");
    let (s, b) = a.send(&a.mia, "PATCH", &format!("/api/oauth/apps/{cid}"), Some(json!({"redirectUris": [CALLBACK, other]}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["redirectUris"], json!([CALLBACK, other]));
    assert_eq!(a.page(Some(&cookie), &format!("/oauth/authorize?{}", serde_urlencoded::to_string(&f2).unwrap())).await.0, StatusCode::OK);
    // Only the owner or an admin manages it.
    assert_eq!(a.send(&a.pia, "PATCH", &format!("/api/oauth/apps/{cid}"), Some(json!({"name": "x"}))).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn suspending_someone_ends_their_consent_session_and_grants() {
    let a = app();
    let reg = a.register(&a.adam, json!({"name": "Clipper", "redirectUris": [CALLBACK], "public": true})).await;
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let cookie = a.browser("mia@example.com").await;
    let (_, challenge) = pkce();
    a.approve(&cookie, &flow(&cid, "read", &challenge, None), &[]).await;
    assert_eq!(a.send(&a.mia, "GET", "/api/oauth/authorizations", None).await.1["authorizations"].as_array().unwrap().len(), 1);
    let (s, b) = a.send(&a.adam, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"active": false}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let path = format!("/oauth/authorize?{}", serde_urlencoded::to_string(&flow(&cid, "read", &challenge, None)).unwrap());
    let (_, html) = a.page(Some(&cookie), &path).await;
    assert!(html.contains("Email me a code") && !html.contains("Signed in as"), "the session ended: {html}");
    let n: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM oauth_grants WHERE user_id = ?1", [&a.mia], |r| r.get(0))).unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn suspending_someone_drops_their_keys_from_the_admin_list() {
    let a = app();
    a.key(&a.mia, json!({"label": "script"})).await;
    a.key(&a.mia, json!({"label": "ci", "scopes": ["read"]})).await;
    let (_, all) = a.send(&a.adam, "GET", "/api/admin/api-keys", None).await;
    assert_eq!(all["keys"].as_array().unwrap().iter().filter(|k| k["userId"] == json!(a.mia)).count(), 2);
    let (s, b) = a.send(&a.adam, "PATCH", &format!("/api/users/{}", a.mia), Some(json!({"active": false}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, all) = a.send(&a.adam, "GET", "/api/admin/api-keys", None).await;
    assert_eq!(all["keys"].as_array().unwrap().iter().filter(|k| k["userId"] == json!(a.mia)).count(), 0, "{all}");
}

#[tokio::test]
async fn the_consent_session_cookie_is_set_only_from_a_json_request() {
    let a = app();
    let token = a.t(&a.mia);
    // A cross-site form (text/plain or urlencoded) cannot plant a session (login CSRF).
    for ct in ["text/plain", "application/x-www-form-urlencoded"] {
        let (s, h, _) = a.raw("POST", "/oauth/session", None, ct, json!({"token": token}).to_string(), &[]).await;
        assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{ct}");
        assert!(h.get("set-cookie").is_none());
    }
    let (s, h, _) = a.raw("POST", "/oauth/session", None, "application/json", json!({"token": token}).to_string(), &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(h.get("set-cookie").is_some());
}

// ---- API-09 widening + SEC-10: grants, listed and revoked -----------------------------------

#[tokio::test]
async fn scopes_widen_on_reconsent_and_people_list_and_revoke_their_apps() {
    let a = app();
    let reg = a.register(&a.adam, json!({"name": "Clipper", "redirectUris": [CALLBACK], "public": true})).await;
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let cookie = a.browser("mia@example.com").await;
    let (verifier, challenge) = pkce();
    let code = qp(&a.approve(&cookie, &flow(&cid, "read", &challenge, None), &[]).await, "code").unwrap();
    let (_, t) = a.token(&[("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("redirect_uri", CALLBACK), ("code_verifier", &verifier)]).await;
    let narrow = format!("Bearer {}", t["access_token"].as_str().unwrap());
    // Read-only token: cannot create issues.
    let create = "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success } }";
    assert!(errors(&a.gql(&narrow, create, json!({"i": {"teamId": a.tng, "title": "x"}})).await).contains("scope"));

    // Ask again with more: the page marks the new permission, and the new token carries both.
    let wider = flow(&cid, "read,issues:create", &challenge, None);
    let (_, html) = a.page(Some(&cookie), &format!("/oauth/authorize?{}", serde_urlencoded::to_string(&wider).unwrap())).await;
    assert!(html.contains("Create issues</span><em class=\"new\">New</em>"), "{html}");
    assert!(html.contains("Read your workspace&#39;s issues, projects and people</span></li>"), "read is not new: {html}");
    let code = qp(&a.approve(&cookie, &wider, &[]).await, "code").unwrap();
    let (_, t) = a.token(&[("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("redirect_uri", CALLBACK), ("code_verifier", &verifier)]).await;
    assert_eq!(t["scope"], "read issues:create");
    let wide = format!("Bearer {}", t["access_token"].as_str().unwrap());
    assert_eq!(a.gql(&wide, create, json!({"i": {"teamId": a.tng, "title": "x"}})).await["data"]["issueCreate"]["success"], true);
    // Asking later for less keeps what was granted (a widening never narrows).
    let code = qp(&a.approve(&cookie, &flow(&cid, "read", &challenge, None), &[]).await, "code").unwrap();
    let (_, t) = a.token(&[("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("redirect_uri", CALLBACK), ("code_verifier", &verifier)]).await;
    assert_eq!(t["scope"], "read issues:create");

    // SEC-10: Mia sees the app she granted, with its scopes; Pia sees nothing.
    let (s, list) = a.send(&a.mia, "GET", "/api/oauth/authorizations", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list["authorizations"][0]["name"], "Clipper");
    assert_eq!(list["authorizations"][0]["scopes"], json!(["read", "issues:create"]));
    assert_eq!(a.send(&a.pia, "GET", "/api/oauth/authorizations", None).await.1["authorizations"], json!([]));
    assert_eq!(a.send(&a.pia, "DELETE", &format!("/api/oauth/authorizations/{cid}"), None).await.0, StatusCode::NOT_FOUND);
    // Revoking cuts every token the app holds for her.
    assert_eq!(a.send(&a.mia, "DELETE", &format!("/api/oauth/authorizations/{cid}"), None).await.0, StatusCode::OK);
    assert!(a.gql(&wide, "{ viewer { id } }", json!({})).await["errors"].is_array());
    assert_eq!(a.send(&a.mia, "GET", "/api/oauth/authorizations", None).await.1["authorizations"], json!([]));
}

#[tokio::test]
async fn actor_scopes_are_checked() {
    let a = app();
    let reg = a.register(&a.adam, json!({"name": "Bot", "redirectUris": [CALLBACK]})).await;
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let (_, challenge) = pkce();
    // App-only scopes need actor=app; admin is not allowed with actor=app.
    for (scope, actor) in [("read,customer:read", None), ("read,admin", Some("app"))] {
        let path = format!("/oauth/authorize?{}", serde_urlencoded::to_string(&flow(&cid, scope, &challenge, actor)).unwrap());
        let (s, h, _) = a.raw("GET", &path, None, "text/html", String::new(), &[]).await;
        assert!(s.is_redirection(), "{scope}");
        assert_eq!(qp(h["location"].to_str().unwrap(), "error").as_deref(), Some("invalid_scope"));
    }
}

// ---- API-07: refresh, revoke, rotating the client and signing secrets -------------------------

#[tokio::test]
async fn codes_and_refresh_tokens_expire_by_the_store_clock_and_secrets_rotate() {
    let a = app();
    let reg = a.register(&a.adam, json!({"name": "Clipper", "redirectUris": [CALLBACK]})).await;
    let (cid, secret) = (reg["clientId"].as_str().unwrap().to_string(), reg["clientSecret"].as_str().unwrap().to_string());
    let cookie = a.browser("adam@example.com").await;
    let (_, challenge) = pkce();
    let mut f = flow(&cid, "read", &challenge, None);
    f.truncate(5); // confidential client: no PKCE
    // A code older than ten minutes no longer works.
    let code = qp(&a.approve(&cookie, &f, &[]).await, "code").unwrap();
    a.store.set_now(Some(T0 + 11 * 60 * 1000));
    let (s, t) = a.token(&[("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("client_secret", &secret), ("redirect_uri", CALLBACK)]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(t["error_description"], "code expired");

    let code = qp(&a.approve(&cookie, &f, &[]).await, "code").unwrap();
    let (s, t) = a.token(&[("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("client_secret", &secret), ("redirect_uri", CALLBACK)]).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    let access = t["access_token"].as_str().unwrap().to_string();
    let refresh = t["refresh_token"].as_str().unwrap().to_string();
    // Access tokens last a day by the store clock.
    a.store.set_now(Some(T0 + 11 * 60 * 1000 + 25 * 3600 * 1000));
    assert!(a.gql(&format!("Bearer {access}"), "{ viewer { id } }", json!({})).await["errors"].is_array());

    // Rotate the client secret: the old one is refused at once, the new one refreshes.
    let (s, r) = a.send(&a.adam, "POST", &format!("/api/oauth/apps/{cid}/rotate-secret"), None).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let new_secret = r["clientSecret"].as_str().unwrap().to_string();
    assert_ne!(new_secret, secret);
    let (s, t) = a.token(&[("grant_type", "refresh_token"), ("refresh_token", &refresh), ("client_id", &cid), ("client_secret", &secret)]).await;
    assert_eq!((s, t["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_client")));
    let (s, t) = a.token(&[("grant_type", "refresh_token"), ("refresh_token", &refresh), ("client_id", &cid), ("client_secret", &new_secret)]).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    let refresh2 = t["refresh_token"].as_str().unwrap().to_string();
    // The refreshed pair works; the old refresh token was rotated out.
    assert!(a.gql(&format!("Bearer {}", t["access_token"].as_str().unwrap()), "{ viewer { id } }", json!({})).await["errors"].is_null());
    assert_eq!(a.token(&[("grant_type", "refresh_token"), ("refresh_token", &refresh), ("client_id", &cid), ("client_secret", &new_secret)]).await.0, StatusCode::BAD_REQUEST);
    // A confidential client's grant can't be refreshed without its secret, and the refused try
    // doesn't use the refresh token up.
    let (s, t) = a.token(&[("grant_type", "refresh_token"), ("refresh_token", &refresh2), ("client_id", &cid)]).await;
    assert_eq!((s, t["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_client")), "{t}");
    let (s, t) = a.token(&[("grant_type", "refresh_token"), ("refresh_token", &refresh2), ("client_id", &cid), ("client_secret", &new_secret)]).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    let access3 = t["access_token"].as_str().unwrap().to_string();
    let refresh3 = t["refresh_token"].as_str().unwrap().to_string();
    // Revoking the access token ends the whole grant: the token and its refresh token stop working.
    let (s, _, _) = a.raw("POST", "/oauth/revoke", None, "application/x-www-form-urlencoded", format!("token={access3}"), &[]).await;
    assert!(s.is_success(), "{s}");
    assert!(a.gql(&format!("Bearer {access3}"), "{ viewer { id } }", json!({})).await["errors"].is_array());
    assert_eq!(a.token(&[("grant_type", "refresh_token"), ("refresh_token", &refresh3), ("client_id", &cid), ("client_secret", &new_secret)]).await.0, StatusCode::BAD_REQUEST);
    let code = qp(&a.approve(&cookie, &f, &[]).await, "code").unwrap();
    let (s, t) = a.token(&[("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("client_secret", &new_secret), ("redirect_uri", CALLBACK)]).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    let refresh2 = t["refresh_token"].as_str().unwrap().to_string();
    // Refresh tokens expire 30 days after they were issued.
    a.store.set_now(Some(T0 + 32 * 24 * 3600 * 1000));
    let (s, t) = a.token(&[("grant_type", "refresh_token"), ("refresh_token", &refresh2), ("client_id", &cid), ("client_secret", &new_secret)]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{t}");
    // Rotating is for the owner and admins only.
    assert_eq!(a.send(&a.mia, "POST", &format!("/api/oauth/apps/{cid}/rotate-secret"), None).await.0, StatusCode::FORBIDDEN);
}

/// A local endpoint that keeps every delivery.
async fn receiver() -> (String, Arc<Mutex<Vec<(HeaderMap, Vec<u8>)>>>) {
    let got: Arc<Mutex<Vec<(HeaderMap, Vec<u8>)>>> = Arc::default();
    let g = got.clone();
    let app = Router::new().route(
        "/hook",
        axum::routing::post(move |headers: HeaderMap, body: axum::body::Bytes| {
            let g = g.clone();
            async move {
                g.lock().unwrap().push((headers, body.to_vec()));
                StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, got)
}

async fn wait_for(got: &Arc<Mutex<Vec<(HeaderMap, Vec<u8>)>>>, n: usize) -> Vec<(HeaderMap, Vec<u8>)> {
    for _ in 0..200 {
        if got.lock().unwrap().len() >= n {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    got.lock().unwrap().clone()
}

#[tokio::test]
async fn app_webhooks_are_signed_with_the_signing_secret_and_rotation_takes_effect() {
    let a = app();
    let mut config = Config::new("http://tangent.test");
    config.webhook_retries = vec![];
    tangent_server::compat::webhooks::spawn(a.store.clone(), Arc::new(config));
    let (url, got) = receiver().await;
    let reg = a.register(&a.adam, json!({"name": "Hooky", "redirectUris": [CALLBACK], "webhookUrl": url, "clientCredentials": true})).await;
    let (cid, secret) = (reg["clientId"].as_str().unwrap().to_string(), reg["clientSecret"].as_str().unwrap().to_string());
    let signing = reg["webhookSecret"].as_str().unwrap().to_string();
    // Installing (here by client credentials) subscribes the app's webhook URL.
    let (s, t) = a.token(&[("grant_type", "client_credentials"), ("client_id", &cid), ("client_secret", &secret), ("scope", "read,write")]).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    a.issue_in(&a.tng, "First");
    let first = wait_for(&got, 1).await;
    assert!(!first.is_empty(), "a delivery arrived");
    let sig = |h: &HeaderMap| h["linear-signature"].to_str().unwrap().to_string();
    assert_eq!(sig(&first[0].0), tangent_server::compat::webhooks::sign(&signing, &first[0].1));

    let (s, r) = a.send(&a.adam, "POST", &format!("/api/oauth/apps/{cid}/rotate-webhook-secret"), None).await;
    assert_eq!(s, StatusCode::OK);
    let rotated = r["webhookSecret"].as_str().unwrap().to_string();
    let before = got.lock().unwrap().len();
    a.issue_in(&a.tng, "Second");
    let all = wait_for(&got, before + 1).await;
    let last = all.last().unwrap();
    assert_eq!(sig(&last.0), tangent_server::compat::webhooks::sign(&rotated, &last.1));
    assert_ne!(sig(&last.0), tangent_server::compat::webhooks::sign(&signing, &last.1), "the old signing secret no longer verifies");
}

// ---- API-08: client credentials -----------------------------------------------------------------

#[tokio::test]
async fn client_credentials_give_an_app_token_without_a_user() {
    let a = app();
    let reg = a.register(&a.adam, json!({"name": "Nightly CI", "redirectUris": [CALLBACK]})).await;
    let (cid, secret) = (reg["clientId"].as_str().unwrap().to_string(), reg["clientSecret"].as_str().unwrap().to_string());
    // Off until an admin enables it on the app; members cannot.
    let (s, t) = a.token(&[("grant_type", "client_credentials"), ("client_id", &cid), ("client_secret", &secret), ("scope", "read")]).await;
    assert_eq!((s, t["error"].as_str()), (StatusCode::BAD_REQUEST, Some("unauthorized_client")));
    let mine = a.register(&a.mia, json!({"name": "Mine", "redirectUris": [CALLBACK]})).await;
    assert_eq!(a.send(&a.mia, "PATCH", &format!("/api/oauth/apps/{}", mine["clientId"].as_str().unwrap()), Some(json!({"clientCredentials": true}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.adam, "PATCH", &format!("/api/oauth/apps/{cid}"), Some(json!({"clientCredentials": true}))).await.0, StatusCode::OK);

    // Needs the secret and a scope.
    assert_eq!(a.token(&[("grant_type", "client_credentials"), ("client_id", &cid), ("scope", "read")]).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(a.token(&[("grant_type", "client_credentials"), ("client_id", &cid), ("client_secret", &secret)]).await.1["error"], "invalid_scope");
    // HTTP Basic works too. Long-lived (30 days), no refresh token.
    use base64::Engine;
    let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{cid}:{secret}")));
    let (s, _, body) = a.raw("POST", "/oauth/token", Some(&basic), "application/x-www-form-urlencoded", "grant_type=client_credentials&scope=read,write".into(), &[]).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let t: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(t["expires_in"], 30 * 24 * 3600 - 1);
    assert!(t["refresh_token"].is_null());
    let bearer = format!("Bearer {}", t["access_token"].as_str().unwrap());
    // It acts as the app's own user, on public teams.
    let d = a.gql(&bearer, "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success issue { creator { name } } } }", json!({"i": {"teamId": a.tng, "title": "Nightly build failed"}})).await;
    assert_eq!(d["data"]["issueCreate"]["issue"]["creator"]["name"], "Nightly CI", "{d}");
    // Still valid after 29 days; gone after 31.
    a.store.set_now(Some(T0 + 29 * 24 * 3600 * 1000));
    assert!(a.gql(&bearer, "{ issues { nodes { id } } }", json!({})).await["errors"].is_null());
    a.store.set_now(Some(T0 + 31 * 24 * 3600 * 1000));
    assert!(a.gql(&bearer, "{ issues { nodes { id } } }", json!({})).await["errors"].is_array());
    a.store.set_now(Some(T0));
    // Rotating the client secret revokes client-credentials tokens.
    let (_, t) = a.token(&[("grant_type", "client_credentials"), ("client_id", &cid), ("client_secret", &secret), ("scope", "read")]).await;
    let bearer = format!("Bearer {}", t["access_token"].as_str().unwrap());
    let (_, r) = a.send(&a.adam, "POST", &format!("/api/oauth/apps/{cid}/rotate-secret"), None).await;
    // Both client-credentials tokens it was given (the clock went back, so the first is live again).
    assert_eq!(r["revokedClientCredentialsTokens"], 2);
    assert!(a.gql(&bearer, "{ viewer { id } }", json!({})).await["errors"].is_array());
}

/// API-09: an app acting as itself reads customers only with `customer:read` (or
/// `customer:write`) and initiatives only with `initiative:read` (or `initiative:write`); it
/// writes them only with the `:write` scope, not with plain `write`. A person's grant is not
/// narrowed this way (those scopes are app-only).
#[tokio::test]
async fn app_scopes_guard_customers_and_initiatives() {
    let a = app();
    a.store.mutate(&a.owner, None, &[m("customer_settings", "customers", "update", json!({"enabled": true}))]).unwrap();
    a.store.mutate(&a.owner, None, &[m("customers", "c1", "create", json!({"name": "Globex"}))]).unwrap();
    let (s, r) = a.send(&a.owner, "PUT", "/api/workspace/initiatives", Some(json!({"enabled": true}))).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    a.store.mutate(&a.owner, None, &[m("initiatives", "n1", "create", json!({"name": "Mobile push"}))]).unwrap();
    let reg = a.register(&a.adam, json!({"name": "Nightly CI", "redirectUris": [CALLBACK]})).await;
    let (cid, secret) = (reg["clientId"].as_str().unwrap().to_string(), reg["clientSecret"].as_str().unwrap().to_string());
    a.send(&a.adam, "PATCH", &format!("/api/oauth/apps/{cid}"), Some(json!({"clientCredentials": true}))).await;
    let token = |scope: &'static str| {
        let (cid, secret) = (cid.clone(), secret.clone());
        let a = &a;
        async move {
            let (s, t) = a.token(&[("grant_type", "client_credentials"), ("client_id", &cid), ("client_secret", &secret), ("scope", scope)]).await;
            assert_eq!(s, StatusCode::OK, "{t}");
            format!("Bearer {}", t["access_token"].as_str().unwrap())
        }
    };
    let read_q = "{ customers { nodes { name } } initiatives { nodes { name } } }";
    let names = |d: &Value, k: &str| d["data"][k]["nodes"].as_array().map(|n| n.iter().map(|x| x["name"].as_str().unwrap_or_default().to_string()).collect::<Vec<_>>()).unwrap_or_default();

    // read,write: neither customers nor initiatives, and no customer or initiative writes.
    let plain = token("read,write").await;
    let d = a.gql(&plain, read_q, json!({})).await;
    assert!(names(&d, "customers").is_empty() && names(&d, "initiatives").is_empty(), "{d}");
    let d = a.gql(&plain, "mutation { customerCreate(input: {name: \"Initech\"}) { success } }", json!({})).await;
    assert!(d["errors"][0]["message"].as_str().unwrap_or_default().contains("customer:write"), "{d}");
    let d = a.gql(&plain, "mutation { initiativeCreate(input: {name: \"Q3\"}) { success } }", json!({})).await;
    assert!(d["errors"][0]["message"].as_str().unwrap_or_default().contains("initiative:write"), "{d}");

    // customer:read and initiative:read: both are read, still not written.
    let readers = token("read,customer:read,initiative:read").await;
    let d = a.gql(&readers, read_q, json!({})).await;
    assert_eq!((names(&d, "customers"), names(&d, "initiatives")), (vec!["Globex".to_string()], vec!["Mobile push".to_string()]), "{d}");
    let d = a.gql(&readers, "mutation { customerCreate(input: {name: \"Initech\"}) { success } }", json!({})).await;
    assert!(d["errors"].is_array(), "{d}");

    // The :write scopes write (and read).
    let writers = token("read,customer:write,initiative:write").await;
    let d = a.gql(&writers, "mutation { customerCreate(input: {name: \"Initech\"}) { success customer { name } } }", json!({})).await;
    assert_eq!(d["data"]["customerCreate"]["customer"]["name"], "Initech", "{d}");
    let d = a.gql(&writers, "mutation { initiativeCreate(input: {name: \"Q3 launch\", description: \"Ship it\"}) { success initiative { id name } } }", json!({})).await;
    assert_eq!(d["data"]["initiativeCreate"]["initiative"]["name"], "Q3 launch", "{d}");
    let id = d["data"]["initiativeCreate"]["initiative"]["id"].as_str().unwrap().to_string();
    let d = a.gql(&writers, "mutation($id: String!) { initiativeUpdate(id: $id, input: {name: \"Q3 launch (moved)\"}) { success initiative { name } } }", json!({"id": id})).await;
    assert_eq!(d["data"]["initiativeUpdate"]["initiative"]["name"], "Q3 launch (moved)", "{d}");
    let d = a.gql(&writers, read_q, json!({})).await;
    assert_eq!(names(&d, "initiatives").len(), 2, "{d}");
    let archive = "mutation($id: String!) { initiativeArchive(id: $id) { success entity { id archivedAt trashed } } }";
    let restore = "mutation($id: String!) { initiativeUnarchive(id: $id) { success entity { name archivedAt trashed } } }";
    let args = json!({"id": id});
    assert!(a.gql(&readers, archive, args.clone()).await["errors"].is_array());
    let d = a.gql(&writers, archive, args.clone()).await;
    assert!(d["data"]["initiativeArchive"]["entity"]["archivedAt"].is_string(), "{d}");
    assert_eq!(names(&a.gql(&writers, read_q, json!({})).await, "initiatives").len(), 1);
    let d = a.gql(&writers, restore, args.clone()).await;
    assert_eq!(d["data"]["initiativeUnarchive"]["success"], true, "{d}");
    let d = a.gql(&writers, "mutation($id: String!) { initiativeDelete(id: $id) { success } }", json!({"id": id})).await;
    assert_eq!(d["data"]["initiativeDelete"]["success"], true, "{d}");
    let d = a.gql(&writers, "{ initiatives(includeArchived: true) { nodes { id trashed archivedAt } } }", json!({})).await;
    assert!(d["data"]["initiatives"]["nodes"].as_array().is_some_and(|nodes| nodes.iter().any(|r| r["id"] == id && r["trashed"] == true)), "{d}");
    assert!(a.gql(&readers, restore, args.clone()).await["errors"].is_array());
    let d = a.gql(&writers, restore, args).await;
    assert_eq!(d["data"]["initiativeUnarchive"]["entity"], json!({"name":"Q3 launch (moved)", "archivedAt":null, "trashed":null}), "{d}");
}

// ---- API-10: workspace installs acting as the app ---------------------------------------------

#[tokio::test]
async fn installed_apps_act_as_themselves_and_credit_outside_people() {
    let a = app();
    let reg = a.register(&a.adam, json!({"name": "Helpdesk", "redirectUris": [CALLBACK], "iconUrl": "https://vendor.example/icon.png"})).await;
    let cid = reg["clientId"].as_str().unwrap().to_string();
    let (verifier, challenge) = pkce();
    let install = flow(&cid, "read,write,customer:read", &challenge, Some("app"));
    // Members cannot install for the workspace.
    let mia = a.browser("mia@example.com").await;
    let (s, html) = a.page(Some(&mia), &format!("/oauth/authorize?{}", serde_urlencoded::to_string(&install).unwrap())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{html}");
    // An admin installs it. Adam is not in the private team SEC, so he cannot hand it over.
    let adam = a.browser("adam@example.com").await;
    let page = format!("/oauth/authorize?{}", serde_urlencoded::to_string(&install).unwrap());
    let (_, html) = a.page(Some(&adam), &page).await;
    assert!(html.contains("act as itself") && !html.contains("Secret"), "{html}");
    let mut forged = install.clone();
    forged.extend([("csrf", input_value(&html, "csrf").unwrap()), ("decision", "approve".into()), ("team", a.sec.clone())]);
    assert_eq!(a.form(Some(&adam), "/oauth/authorize", &forged).await.0, StatusCode::BAD_REQUEST);
    // Once he is in SEC he can give the app that private team.
    a.store.mutate(&a.owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": a.sec, "user_id": a.adam}))]).unwrap();
    let (_, html) = a.page(Some(&adam), &page).await;
    assert!(html.contains(&format!("name=\"team\" value=\"{}\"", a.sec)) && html.contains("Secret"), "{html}");
    let code = qp(&a.approve(&adam, &install, &[("team", a.sec.clone())]).await, "code").unwrap();
    let (s, t) = a.token(&[("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("redirect_uri", CALLBACK), ("code_verifier", &verifier)]).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    let bot = format!("Bearer {}", t["access_token"].as_str().unwrap());

    // It is its own user, not Adam.
    let d = a.gql(&bot, "{ viewer { name } }", json!({})).await;
    assert_eq!(d["data"]["viewer"]["name"], "Helpdesk", "{d}");
    // It sees public teams and SEC, which it was given.
    let sec_issue = a.issue_in(&a.sec, "Secret thing");
    let d = a.gql(&bot, "query($id: String!) { issue(id: $id) { title } }", json!({"id": sec_issue})).await;
    assert_eq!(d["data"]["issue"]["title"], "Secret thing", "{d}");

    // createAsUser / displayIconUrl label what it creates.
    let d = a
        .gql(&bot, "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { issue { id creator { name } botActor { name avatarUrl type } } } }", json!({"i": {"teamId": a.tng, "title": "Printer on fire", "createAsUser": "Dana Customer", "displayIconUrl": "https://vendor.example/dana.png"}}))
        .await;
    let issue = &d["data"]["issueCreate"]["issue"];
    assert_eq!(issue["creator"]["name"], "Helpdesk", "{d}");
    assert_eq!(issue["botActor"], json!({"name": "Dana Customer", "avatarUrl": "https://vendor.example/dana.png", "type": "oauthClient"}));
    let id = issue["id"].as_str().unwrap().to_string();
    let d = a.gql(&bot, "mutation($i: CommentCreateInput!) { commentCreate(input: $i) { comment { user { name } botActor { name } } } }", json!({"i": {"issueId": id, "body": "Any update?", "createAsUser": "Dana Customer"}})).await;
    assert_eq!(d["data"]["commentCreate"]["comment"]["botActor"]["name"], "Dana Customer", "{d}");
    // The native apps see it too: synced column.
    let row = a.store.with_conn(|c| c.query_row("SELECT created_as FROM issues WHERE id = ?1", [&id], |r| r.get::<_, String>(0))).unwrap();
    assert!(row.contains("Dana Customer"));
    // People cannot use createAsUser.
    let (key, _) = a.key(&a.mia, json!({})).await;
    let d = a.gql(&key, "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success } }", json!({"i": {"teamId": a.tng, "title": "x", "createAsUser": "Someone"}})).await;
    assert!(errors(&d).contains("actor=app"), "{d}");

    // Uninstalling cuts it off.
    assert_eq!(a.send(&a.mia, "DELETE", &format!("/api/oauth/apps/{cid}/install"), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.adam, "DELETE", &format!("/api/oauth/apps/{cid}/install"), None).await.0, StatusCode::OK);
    assert!(a.gql(&bot, "{ viewer { id } }", json!({})).await["errors"].is_array());
}

#[tokio::test]
async fn an_installed_app_does_not_see_private_teams_it_was_not_given() {
    let a = app();
    let reg = a.register(&a.adam, json!({"name": "Helpdesk", "redirectUris": [CALLBACK], "clientCredentials": true})).await;
    let (cid, secret) = (reg["clientId"].as_str().unwrap().to_string(), reg["clientSecret"].as_str().unwrap().to_string());
    let (_, t) = a.token(&[("grant_type", "client_credentials"), ("client_id", &cid), ("client_secret", &secret), ("scope", "read,write")]).await;
    let bot = format!("Bearer {}", t["access_token"].as_str().unwrap());
    let sec_issue = a.issue_in(&a.sec, "Secret thing");
    let d = a.gql(&bot, "{ issues { nodes { id } } teams { nodes { key } } }", json!({})).await;
    assert!(!d.to_string().contains(&sec_issue) && !d.to_string().contains("SEC"), "{d}");
    let d = a.gql(&bot, "mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": sec_issue, "body": "peek"}})).await;
    assert!(d["errors"].is_array(), "{d}");
    let d = a.gql(&bot, "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success } }", json!({"i": {"teamId": a.sec, "title": "x"}})).await;
    assert!(d["errors"].is_array(), "{d}");
}

// ---- API-11: manifests, the prefilled form, private vs public ------------------------------------

#[tokio::test]
async fn the_new_app_form_is_prefilled_from_the_url_or_a_manifest() {
    let a = app();
    let cookie = a.browser("mia@example.com").await;
    let (s, html) = a.page(Some(&cookie), "/oauth/apps/new?name=Clipper&description=Clips%20pages&redirectUris=https://vendor.example/oauth/callback&scopes=read,issues:create&public=true").await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("name=\"name\" value=\"Clipper\"") && html.contains("Clips pages") && html.contains(">https://vendor.example/oauth/callback</textarea>"), "{html}");
    assert!(html.contains("value=\"issues:create\" checked") && !html.contains("value=\"write\" checked"), "{html}");
    assert!(html.contains("value=\"true\" checked"), "public preselected: {html}");
    assert!(html.contains(r#"name="event" value="AppUserNotification" checked"#) && !html.contains(r#"value="IssueSLA" checked"#));
    let manifest = json!({"name": "From manifest", "redirectUris": [CALLBACK], "developer": "Manifest Inc",
        "scopes": ["read", "comments:create"], "webhookEvents": ["IssueSLA"]});
    let (_, html) = a.page(Some(&cookie), &format!("/oauth/apps/new?{}", serde_urlencoded::to_string([("manifest", manifest.to_string())]).unwrap())).await;
    assert!(html.contains("value=\"From manifest\"") && html.contains("Manifest Inc") && html.contains("value=\"comments:create\" checked"), "{html}");

    assert!(html.contains(r#"name="event" value="IssueSLA" checked"#) && !html.contains(r#"value="PermissionChange" checked"#));
    // Submit the form: creates the app, shows the secret once.
    let csrf = input_value(&html, "csrf").unwrap();
    let pairs = vec![("csrf", csrf), ("name", "From manifest".to_string()), ("redirectUris", CALLBACK.to_string()), ("scope", "read".into()),
        ("scope", "comments:create".into()), ("public", "false".into()), ("selectEvents", "true".into()), ("event", "IssueSLA".into())];
    let (s, _, done) = a.form(Some(&cookie), "/oauth/apps/new", &pairs).await;
    assert_eq!(s, StatusCode::OK, "{done}");
    assert!(done.contains("Client secret") && done.contains("tangent_secret_"), "{done}");
    // Without the CSRF token, nothing is created.
    let (s, _, _) = a.form(Some(&cookie), "/oauth/apps/new", &pairs[1..]).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (_, apps) = a.send(&a.mia, "GET", "/api/oauth/apps", None).await;
    assert!(apps["apps"].as_array().unwrap().iter().any(|app| app["name"] == "From manifest" && app["webhookEvents"] == json!(["IssueSLA"])));
    // The JSON API takes the manifest too.
    let reg = a.register(&a.mia, json!({"manifest": manifest})).await;
    assert_eq!(reg["developer"], "Manifest Inc");
    assert_eq!(reg["webhookEvents"], json!(["IssueSLA"]));
    assert_eq!(reg["scopes"], json!(["read", "comments:create"]));
    assert_eq!(reg["public"], false);
}

#[tokio::test]
async fn private_apps_are_for_their_developer_and_admins_public_apps_for_everyone() {
    let a = app();
    let private = a.register(&a.pia, json!({"name": "Pia's tool", "redirectUris": [CALLBACK]})).await;
    let public = a.register(&a.pia, json!({"name": "Shared tool", "redirectUris": [CALLBACK], "public": true})).await;
    let (_, challenge) = pkce();
    let mia = a.browser("mia@example.com").await;
    let path = |cid: &Value| format!("/oauth/authorize?{}", serde_urlencoded::to_string(&flow(cid.as_str().unwrap(), "read", &challenge, None)).unwrap());
    let (s, html) = a.page(Some(&mia), &path(&private["clientId"])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(html.contains("private"), "{html}");
    assert_eq!(a.page(Some(&mia), &path(&public["clientId"])).await.0, StatusCode::OK);
    // Its developer and admins may authorize the private one.
    let pia = a.browser("pia@example.com").await;
    a.approve(&pia, &flow(private["clientId"].as_str().unwrap(), "read", &challenge, None), &[]).await;
    let adam = a.browser("adam@example.com").await;
    a.approve(&adam, &flow(private["clientId"].as_str().unwrap(), "read", &challenge, None), &[]).await;
}

// ---- SEC-17: approval requests ---------------------------------------------------------------------

#[tokio::test]
async fn members_ask_owners_to_approve_apps_and_admins_cannot_decide() {
    let a = app();
    let reg = a.register(&a.pia, json!({"name": "Shared tool", "redirectUris": [CALLBACK], "public": true})).await;
    let cid = reg["clientId"].as_str().unwrap().to_string();
    // Admins require approval for outside apps.
    assert_eq!(a.send(&a.adam, "PUT", "/api/workspace/permissions", Some(json!({"install_apps": "admin"}))).await.0, StatusCode::OK);
    let (_, challenge) = pkce();
    let f = flow(&cid, "read,write", &challenge, None);
    let path = format!("/oauth/authorize?{}", serde_urlencoded::to_string(&f).unwrap());
    let mia = a.browser("mia@example.com").await;
    let (s, html) = a.page(Some(&mia), &path).await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("Ask to use Shared tool") && html.contains("name=\"reason\""), "{html}");
    // Approving directly is refused.
    let csrf = input_value(&html, "csrf").unwrap();
    let mut direct = f.clone();
    direct.extend([("csrf", csrf.clone()), ("decision", "approve".to_string())]);
    assert_eq!(a.form(Some(&mia), "/oauth/authorize", &direct).await.0, StatusCode::BAD_REQUEST);
    // A request needs a reason.
    let mut req = f.clone();
    req.push(("csrf", csrf.clone()));
    assert_eq!(a.form(Some(&mia), "/oauth/request", &req).await.0, StatusCode::BAD_REQUEST);
    req.push(("reason", "I clip support threads into issues".to_string()));
    let (s, _, body) = a.form(Some(&mia), "/oauth/request", &req).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    // The page now says it is waiting; asking twice is refused.
    assert!(a.page(Some(&mia), &path).await.1.contains("Waiting for approval"));
    assert_eq!(a.send(&a.mia, "POST", "/api/oauth/requests", Some(json!({"clientId": cid, "reason": "again"}))).await.0, StatusCode::CONFLICT);

    // The owner got an inbox notification with the reason; the admin and the requester did not
    // (MEM-07: app approval is an owner power above admins).
    let notes = |user: &str| -> Vec<(String, String)> {
        a.store.with_conn(|c| {
            let mut s = c.prepare("SELECT kind, data FROM notifications WHERE user_id = ?1 ORDER BY created_at").unwrap();
            s.query_map([user], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
        })
    };
    let n = notes(&a.owner);
    assert_eq!(n.len(), 1, "{n:?}");
    assert_eq!(n[0].0, "app_request");
    assert!(n[0].1.contains("I clip support threads") && n[0].1.contains("Shared tool"));
    assert!(notes(&a.adam).is_empty(), "{:?}", notes(&a.adam));
    assert!(notes(&a.mia).is_empty());
    // It syncs to the owner's app (bootstrap) and not to Mia's.
    let (_, boot) = a.send(&a.owner, "GET", "/api/bootstrap", None).await;
    assert!(boot.to_string().contains("app_request"));
    let (_, boot) = a.send(&a.mia, "GET", "/api/bootstrap", None).await;
    assert!(!boot.to_string().contains("app_request"));

    // Listing: admins see it with the reason but cannot decide; members cannot either.
    let (_, list) = a.send(&a.adam, "GET", "/api/oauth/requests", None).await;
    let id = list["requests"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(list["requests"][0]["reason"], "I clip support threads into issues");
    assert_eq!(list["canDecide"], false);
    assert_eq!(a.send(&a.owner, "GET", "/api/oauth/requests", None).await.1["canDecide"], true);
    assert_eq!(a.send(&a.mia, "POST", &format!("/api/oauth/requests/{id}/approve"), None).await.0, StatusCode::FORBIDDEN);
    for decision in ["approve", "decline"] {
        let (s, r) = a.send(&a.adam, "POST", &format!("/api/oauth/requests/{id}/{decision}"), None).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{r}");
        assert!(r.to_string().contains("only the workspace owner"), "{r}");
    }
    let (s, r) = a.send(&a.owner, "POST", &format!("/api/oauth/requests/{id}/approve"), None).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["status"], "approved");
    let n = notes(&a.mia);
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].0, "app_request_approved");
    // Now Mia can authorize it.
    a.approve(&mia, &f, &[]).await;

    // A declined request: the requester hears that too, and still cannot authorize.
    let other = a.register(&a.pia, json!({"name": "Other tool", "redirectUris": [CALLBACK], "public": true})).await;
    let (s, r) = a.send(&a.mia, "POST", "/api/oauth/requests", Some(json!({"clientId": other["clientId"], "reason": "trying it"}))).await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let (_, r) = a.send(&a.owner, "POST", &format!("/api/oauth/requests/{}/decline", r["id"].as_str().unwrap()), None).await;
    assert_eq!(r["status"], "declined");
    assert_eq!(notes(&a.mia).last().unwrap().0, "app_request_declined");
}

// ---- API-35: the directory ---------------------------------------------------------------------

#[tokio::test]
async fn public_apps_are_submitted_reviewed_and_installed_from_the_directory() {
    let a = app();
    let reg = a.register(&a.mia, json!({"name": "Clipper", "redirectUris": [CALLBACK], "description": "Clip support threads into issues.", "iconUrl": "https://vendor.example/icon.png", "developer": "Clip Co", "scopes": ["read", "issues:create"]})).await;
    let cid = reg["clientId"].as_str().unwrap().to_string();
    // Private apps cannot be listed.
    assert_eq!(a.send(&a.mia, "POST", &format!("/api/oauth/apps/{cid}/listing"), Some(json!({}))).await.0, StatusCode::BAD_REQUEST);
    a.send(&a.mia, "PATCH", &format!("/api/oauth/apps/{cid}"), Some(json!({"public": true}))).await;
    let shots = json!(["https://vendor.example/shot1.png", "https://vendor.example/shot2.png"]);
    let (s, b) = a.send(&a.mia, "POST", &format!("/api/oauth/apps/{cid}/listing"), Some(json!({"showcase": shots}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["listing"], "submitted");
    // Not shown until an admin approves.
    assert!(!a.page(None, "/apps").await.1.contains("Clipper"));
    assert_eq!(a.send(&a.mia, "POST", &format!("/api/oauth/apps/{cid}/listing/review"), Some(json!({"approve": true}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.adam, "POST", &format!("/api/oauth/apps/{cid}/listing/review"), Some(json!({"approve": true}))).await.1["listing"], "listed");

    let (s, html) = a.page(None, "/apps").await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("Clipper") && html.contains("Clip support threads into issues.") && html.contains("src=\"https://vendor.example/icon.png\""), "{html}");
    assert!(html.contains("src=\"https://vendor.example/shot1.png\"") && html.contains("src=\"https://vendor.example/shot2.png\""), "{html}");
    let (_, dir) = a.call(None, "GET", "/api/oauth/directory", None).await;
    let link = dir["apps"][0]["installUrl"].as_str().unwrap().to_string();
    assert!(html.contains(&link.replace('&', "&amp;")));
    // The Install link opens the consent screen for that app, and installing works.
    let pia = a.browser("pia@example.com").await;
    let (s, consent) = a.page(Some(&pia), &link).await;
    assert_eq!(s, StatusCode::OK, "{consent}");
    assert!(consent.contains("Authorize Clipper") && consent.contains("Create issues"), "{consent}");
    let flow_pairs: Vec<(String, String)> = serde_urlencoded::from_str(link.split_once('?').unwrap().1).unwrap();
    let flow_ref: Vec<(&str, String)> = flow_pairs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    let location = a.approve(&pia, &flow_ref, &[]).await;
    assert!(qp(&location, "code").is_some());
    // Making it private again takes it out of the directory.
    a.send(&a.mia, "PATCH", &format!("/api/oauth/apps/{cid}"), Some(json!({"public": false}))).await;
    assert!(!a.page(None, "/apps").await.1.contains("Clipper"));
}

/// An app's webhook URL can't point inside the server's network unless the operator allows it,
/// when the app is registered or changed.
#[tokio::test]
async fn app_webhook_urls_inside_the_network_are_refused() {
    let a = app();
    a.store.set_allow_private_outbound(false);
    for url in ["http://127.0.0.1:8080/hook", "http://localhost/hook", "http://192.168.1.4/hook", "http://[fe80::1]/hook"] {
        let (s, b) = a.send(&a.adam, "POST", "/api/oauth/apps", Some(json!({"name": "Hooky", "redirectUris": [CALLBACK], "webhookUrl": url}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{url}: {b}");
        assert!(b.to_string().contains("TANGENT_ALLOW_PRIVATE_OUTBOUND"), "{b}");
    }
    let reg = a.register(&a.adam, json!({"name": "Hooky", "redirectUris": [CALLBACK], "webhookUrl": "https://93.184.215.14/hook"})).await;
    let cid = reg["clientId"].as_str().unwrap();
    let (s, b) = a.send(&a.adam, "PATCH", &format!("/api/oauth/apps/{cid}"), Some(json!({"webhookUrl": "http://10.1.1.1/hook"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert!(b.to_string().contains("TANGENT_ALLOW_PRIVATE_OUTBOUND"), "{b}");
}

#[tokio::test]
async fn reviewed_catalog_clients_are_discoverable_installable_and_revalidated_on_click() {
    let a = app();
    let reg = a.register(&a.mia, json!({"name":"Triage Relay","developer":"Relay Team","public":true,
        "description":"Connect the workspace","iconUrl":"https://example.com/logo.png","redirectUris":[CALLBACK],
        "scopes":["read","app:assignable"]})).await;
    let id = reg["clientId"].as_str().unwrap();
    let submit = format!("/api/oauth/apps/{id}/listing");
    let review = format!("{submit}/review");
    let details = format!("/apps/{id}");
    let install = format!("{details}/install");
    for invalid in ["github", "zapier", "missing-client", "testmo"] {
        assert_eq!(a.send(&a.mia, "POST", &submit, Some(json!({"catalogId":invalid}))).await.0, StatusCode::BAD_REQUEST);
    }
    let (status, submitted) = a.send(&a.mia, "POST", &submit, Some(json!({"catalogId":"n8n","showcase":["https://example.com/screen.png"]}))).await;
    assert_eq!(status, StatusCode::OK, "{submitted}");
    assert_eq!(submitted["catalogId"], "n8n");
    assert_eq!(a.page(None, &install).await.0, StatusCode::NOT_FOUND);
    let (_, before) = a.send(&a.adam, "GET", "/api/integrations/directory", None).await;
    assert_eq!(before["published"], json!([]));
    assert_eq!(a.send(&a.adam, "POST", &review, Some(json!({"approve":true}))).await.0, StatusCode::OK);
    let (_, after) = a.send(&a.pia, "GET", "/api/integrations/directory", None).await;
    let item = &after["published"][0];
    assert_eq!(item["catalogId"], "n8n");
    assert_eq!(item["workspace"], true);
    assert_eq!(item["detailsUrl"], details);
    assert!(item.get("clientSecret").is_none());
    let (s, headers, _) = a.raw("GET", &install, None, "application/json", String::new(), &[]).await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    assert_eq!(headers["location"].to_str().unwrap(), item["installUrl"].as_str().unwrap());
    assert!(item["installUrl"].as_str().unwrap().contains("actor=app"));
    let (_, html) = a.page(None, &details).await;
    assert!(html.contains("https://example.com/screen.png") && html.contains("Workspace"));
    let (_, setup) = a.page(None, "/integrations/n8n").await;
    assert!(setup.contains(&details) && setup.contains("Review Triage Relay"));
    for key in ["chatgpt", "testmo", "loom", "webhooks", "figma", "github", "figma-plugin", "paper"] {
        assert_eq!(a.page(None, &format!("/integrations/{key}")).await.0, StatusCode::OK);
    }
    assert_eq!(a.page(None, "/integrations/unknown").await.0, StatusCode::NOT_FOUND);
    let (_, changed) = a.send(&a.mia, "PATCH", &format!("/api/oauth/apps/{id}"), Some(json!({"redirectUris":["https://example.com/changed"]}))).await;
    assert_eq!(changed["listing"], "submitted");
    assert_eq!(a.page(None, &details).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.page(None, &install).await.0, StatusCode::NOT_FOUND);
    assert!(!a.page(None, "/integrations/n8n").await.1.contains(&details));
    a.send(&a.mia, "PATCH", &format!("/api/oauth/apps/{id}"), Some(json!({"description":""}))).await;
    assert_eq!(a.send(&a.adam, "POST", &review, Some(json!({"approve":true}))).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn shared_marketplace_requires_separate_opt_in_review_and_a_publisher_handoff() {
    let a = app();
    let reg = a.register(&a.mia, json!({"name":"Case Sync", "public":true, "redirectUris":[CALLBACK],
        "description":"Sync support cases", "iconUrl":"https://vendor.example/icon.png"})).await;
    let id = reg["clientId"].as_str().unwrap();
    let app = format!("/api/oauth/apps/{id}");
    let submit = format!("{app}/listing");
    let review = format!("{submit}/review");
    let detail = format!("/marketplace/{id}");
    let approve = Some(json!({"approve":true}));
    assert!(a.page(None, "/marketplace").await.1.contains("No apps have been published"));
    a.send(&a.mia, "POST", &submit, Some(json!({}))).await;
    assert_eq!(a.send(&a.adam, "POST", &review, approve.clone()).await.0, StatusCode::OK);
    assert!(a.page(None, "/apps").await.1.contains("Case Sync"));
    assert_eq!(a.page(None, &detail).await.0, StatusCode::NOT_FOUND);
    for bad in ["http://vendor.example/install", "https://other.example/install", "https://vendor.example:8000/install",
                "https://name@vendor.example/install", "https://vendor.example/install?token=a", "https://vendor.example/install#x", "javascript:alert(1)"] {
        assert_eq!(a.send(&a.mia, "POST", &submit, Some(json!({"marketplaceInstallUrl":bad}))).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    let url = "https://vendor.example/install";
    let submission = Some(json!({"marketplaceInstallUrl":url,"showcase":["https://vendor.example/demo.png"]}));
    let (_, draft) = a.send(&a.mia, "POST", &submit, submission.clone()).await;
    assert_eq!(draft["marketplaceInstallUrl"], url);
    assert_eq!(draft["listing"], "submitted");
    assert!(!a.page(None, "/marketplace").await.1.contains("Case Sync"));
    let (_, edited) = a.send(&a.mia, "PATCH", &app, Some(json!({"description":"Sync cases to issues"}))).await;
    let decision = |d: &Value| Some(json!({"approve":true,"ifRevision":d["listingRevision"]}));
    assert_eq!(a.send(&a.adam, "POST", &review, decision(&draft)).await.0, StatusCode::CONFLICT);
    assert_eq!(a.page(None, &detail).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.send(&a.adam, "POST", &review, decision(&edited)).await.0, StatusCode::OK);
    for page in ["/marketplace", &detail] {
        let (status, body) = a.page(None, page).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("Case Sync") && body.contains("demo.png") && body.contains("icon.png"));
        assert!(body.contains("rel=\"noreferrer\" href=\"https://vendor.example/install\""));
        assert!(!body.contains("/oauth/authorize") && !body.contains(id) && !body.contains(reg["clientSecret"].as_str().unwrap()));
    }
    assert!(!a.page(None, "/apps").await.1.contains(url));
    a.send(&a.mia, "PATCH", &app, Some(json!({"redirectUris":["https://elsewhere.example/return"]}))).await;
    assert_eq!(a.page(None, &detail).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.send(&a.adam, "POST", &review, approve.clone()).await.0, StatusCode::BAD_REQUEST);
    a.send(&a.mia, "PATCH", &app, Some(json!({"redirectUris":[CALLBACK]}))).await;
    assert_eq!(a.send(&a.adam, "POST", &review, approve).await.0, StatusCode::OK);
    a.send(&a.mia, "POST", &submit, Some(json!({"withdraw":true}))).await;
    assert_eq!(a.page(None, &detail).await.0, StatusCode::NOT_FOUND);
    assert!(!a.page(None, "/marketplace").await.1.contains("Case Sync"));
}
