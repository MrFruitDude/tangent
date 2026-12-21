//! Files through the Linear-compatible API (API-22, API-23): `fileUpload` and the presigned PUT,
//! Markdown images rehosted from `data:` URIs and from other hosts, files that need a token
//! and a caller who can see where they are used, and signed links on request.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tangent_server::auth;
use tangent_server::compat::{self, Config};
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

const T0: i64 = 1_800_000_000_000;
/// A 1x1 PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4,
    0x89, 0, 0, 0, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0, 0x05, 0, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0, 0, 0,
    0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Olga owns the workspace, Mia is a member of TNG, Gus a guest of TNG, Pia a member of the
/// private team SEC only.
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    keys: std::collections::HashMap<String, String>,
}

fn app_with(config: Config) -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    store.set_files_dir(Some(std::env::temp_dir().join(format!("tangent-compat-files-{}", uuid::Uuid::new_v4().simple()))));
    store.set_max_upload(64 * 1024);
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#333").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let gus = store.create_user("Gus Guest", Some("gus@example.com"), "#444").unwrap();
    auth::set_role(&store, &gus, "guest").unwrap();
    let pia = store.create_user("Pia Private", Some("pia@example.com"), "#555").unwrap();
    auth::set_role(&store, &pia, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &gus), (&sec, &pia)] {
        store.mutate(&owner, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    let mut keys = std::collections::HashMap::new();
    for u in [&owner, &mia, &gus, &pia] {
        keys.insert(u.clone(), compat::create_personal_key(&store, u, "test").unwrap());
    }
    let store = Arc::new(store);
    let router = router_with(store.clone(), config);
    App { router, store, owner, mia, gus, pia, tng, sec, keys }
}

fn app() -> App {
    app_with(Config::new("http://tangent.test"))
}

fn path_of(url: &str) -> String {
    url.strip_prefix("http://tangent.test").unwrap_or(url).to_string()
}

impl App {
    async fn gql_with(&self, user: &str, query: &str, variables: Value, extra: Option<(&str, &str)>) -> Value {
        let mut req = Request::post("/graphql").header(header::CONTENT_TYPE, "application/json").header(header::AUTHORIZATION, self.keys[user].clone());
        if let Some((k, v)) = extra {
            req = req.header(k, v);
        }
        let res = self.router.clone().oneshot(req.body(Body::from(json!({ "query": query, "variables": variables }).to_string())).unwrap()).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }

    async fn gql(&self, user: &str, query: &str, variables: Value) -> Value {
        self.gql_with(user, query, variables, None).await
    }

    async fn ok(&self, user: &str, query: &str, variables: Value) -> Value {
        let v = self.gql(user, query, variables).await;
        assert!(v.get("errors").is_none(), "{query}: {v}");
        v["data"].clone()
    }

    /// GET a file path, as `user` (by API key) or with no credentials.
    async fn fetch(&self, user: Option<&str>, path: &str) -> (StatusCode, Vec<u8>) {
        let mut req = Request::get(path);
        if let Some(u) = user {
            req = req.header(header::AUTHORIZATION, self.keys[u].clone());
        }
        let res = self.router.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        (status, res.into_body().collect().await.unwrap().to_bytes().to_vec())
    }

    async fn put(&self, path: &str, content_type: &str, body: &[u8]) -> StatusCode {
        let req = Request::put(path).header(header::CONTENT_TYPE, content_type).body(Body::from(body.to_vec())).unwrap();
        self.router.clone().oneshot(req).await.unwrap().status()
    }

    async fn upload(&self, user: &str, content_type: &str, size: usize) -> Value {
        let v = self
            .ok(
                user,
                r#"mutation($c: String!, $s: Int!) { fileUpload(contentType: $c, filename: "shot.png", size: $s, metaData: {kind: "screenshot"}) {
                    success uploadFile { uploadUrl assetUrl contentType filename size metaData headers { key value } } } }"#,
                json!({"c": content_type, "s": size}),
            )
            .await;
        v["fileUpload"]["uploadFile"].clone()
    }

    async fn issue(&self, user: &str, team: &str, description: &str) -> String {
        let v = self
            .ok(user, "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { issue { id } } }", json!({"i": {"teamId": team, "title": "Pictures", "description": description}}))
            .await;
        v["issueCreate"]["issue"]["id"].as_str().unwrap().to_string()
    }

    fn description(&self, issue: &str) -> String {
        self.store.with_conn(|c| c.query_row("SELECT description FROM issues WHERE id = ?1", [issue], |r| r.get::<_, String>(0))).unwrap()
    }
}

#[tokio::test]
async fn presigned_upload_then_fetch_needs_a_token_and_access() {
    let a = app();
    let file = a.upload(&a.mia, "image/png", PNG.len()).await;
    assert_eq!(file["contentType"], "image/png");
    assert_eq!(file["size"], PNG.len());
    assert_eq!(file["metaData"]["kind"], "screenshot");
    assert_eq!(file["headers"][0], json!({"key": "Content-Type", "value": "image/png"}));
    let upload = path_of(file["uploadUrl"].as_str().unwrap());
    let asset = path_of(file["assetUrl"].as_str().unwrap());
    assert!(upload.starts_with(&asset) && upload.contains("signature="), "{upload}");

    // The PUT must match what fileUpload was asked for, and the signature must be intact.
    assert_eq!(a.put(&upload, "image/jpeg", PNG).await, StatusCode::BAD_REQUEST);
    assert_eq!(a.put(&upload, "image/png", &PNG[..10]).await, StatusCode::BAD_REQUEST);
    let tampered = format!("{}0", upload.trim_end_matches(|c: char| c.is_ascii_hexdigit()));
    assert_eq!(a.put(&tampered, "image/png", PNG).await, StatusCode::FORBIDDEN);
    assert_eq!(a.put(&upload, "image/png", PNG).await, StatusCode::OK);
    assert_eq!(a.put(&upload, "image/png", PNG).await, StatusCode::CONFLICT, "an upload URL works once");

    // No token: refused. The uploader gets it; nobody else does while nothing uses it.
    assert_eq!(a.fetch(None, &asset).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(a.fetch(Some(&a.mia), &asset).await, (StatusCode::OK, PNG.to_vec()));
    assert_eq!(a.fetch(Some(&a.gus), &asset).await.0, StatusCode::NOT_FOUND);

    // Used in an issue of the public team TNG: TNG's guest, the owner and any member (public
    // teams are open to every member) can fetch it.
    let issue = a.issue(&a.mia, &a.tng, &format!("See ![shot]({})", file["assetUrl"].as_str().unwrap())).await;
    assert!(a.description(&issue).contains(&asset));
    assert_eq!(a.fetch(Some(&a.gus), &asset).await.0, StatusCode::OK);
    assert_eq!(a.fetch(Some(&a.owner), &asset).await.0, StatusCode::OK);
    assert_eq!(a.fetch(Some(&a.pia), &asset).await.0, StatusCode::OK);

    // A file used only in the private team stays inside it.
    let secret = a.upload(&a.pia, "image/png", PNG.len()).await;
    assert_eq!(a.put(&path_of(secret["uploadUrl"].as_str().unwrap()), "image/png", PNG).await, StatusCode::OK);
    let secret_asset = path_of(secret["assetUrl"].as_str().unwrap());
    a.issue(&a.pia, &a.sec, &format!("![s]({secret_asset})")).await;
    assert_eq!(a.fetch(Some(&a.pia), &secret_asset).await.0, StatusCode::OK);
    assert_eq!(a.fetch(Some(&a.mia), &secret_asset).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.fetch(Some(&a.gus), &secret_asset).await.0, StatusCode::NOT_FOUND);

    // Upload URLs expire.
    let late = a.upload(&a.mia, "image/png", PNG.len()).await;
    a.store.set_now(Some(T0 + 11 * 60 * 1000));
    assert_eq!(a.put(&path_of(late["uploadUrl"].as_str().unwrap()), "image/png", PNG).await, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn upload_requests_are_validated() {
    let a = app();
    let q = r#"mutation($c: String!, $s: Int!, $p: Boolean) { fileUpload(contentType: $c, filename: "f", size: $s, makePublic: $p) { success } }"#;
    for (vars, wants) in [
        (json!({"c": "image/png", "s": 1_000_000}), "size"),
        (json!({"c": "image/png", "s": 0}), "size"),
        (json!({"c": "nonsense", "s": 10}), "contentType"),
        (json!({"c": "image/png", "s": 10, "p": true}), "public"),
    ] {
        let v = a.gql(&a.mia, q, vars.clone()).await;
        let msg = v["errors"][0]["message"].as_str().unwrap_or_default().to_string();
        assert!(msg.contains(wants), "{vars}: {v}");
    }
    // A server without file storage says so.
    a.store.set_files_dir(None);
    let v = a.gql(&a.mia, q, json!({"c": "image/png", "s": 10})).await;
    assert!(v["errors"][0]["message"].as_str().unwrap().contains("not configured"), "{v}");
}

#[tokio::test]
async fn signed_links_are_returned_on_request_and_expire() {
    let a = app();
    let file = a.upload(&a.mia, "image/png", PNG.len()).await;
    assert_eq!(a.put(&path_of(file["uploadUrl"].as_str().unwrap()), "image/png", PNG).await, StatusCode::OK);
    let asset = file["assetUrl"].as_str().unwrap().to_string();
    let issue = a.issue(&a.mia, &a.tng, &format!("Before ![a]({asset}) after")).await;
    a.ok(&a.mia, r#"mutation($i: String!, $u: String!) { attachmentCreate(input: {issueId: $i, url: $u, title: "Shot"}) { success } }"#, json!({"i": issue, "u": asset}))
        .await;
    let q = "query($id: String!) { issue(id: $id) { description attachments { nodes { url } } } }";

    // Without the header: plain links that need a token.
    let plain = a.ok(&a.mia, q, json!({"id": issue})).await;
    assert_eq!(plain["issue"]["description"], format!("Before ![a]({asset}) after"));

    // With it: signed links that work without a token until they expire.
    let v = a.gql_with(&a.mia, q, json!({"id": issue}), Some(("public-file-urls-expire-in", "60"))).await;
    let description = v["data"]["issue"]["description"].as_str().unwrap().to_string();
    assert!(description.starts_with(&format!("Before ![a]({asset}?expires=")) && description.ends_with(") after"), "{description}");
    let signed = description.split("](").nth(1).unwrap().split(')').next().unwrap().to_string();
    let attachment = v["data"]["issue"]["attachments"]["nodes"][0]["url"].as_str().unwrap();
    assert!(attachment.contains("signature="), "{attachment}");
    assert_eq!(a.fetch(None, &path_of(&signed)).await, (StatusCode::OK, PNG.to_vec()));
    let forged = format!("{}{}", &signed[..signed.len() - 1], if signed.ends_with('0') { '1' } else { '0' });
    assert_eq!(a.fetch(None, &path_of(&forged)).await.0, StatusCode::FORBIDDEN);
    // A signature is for one file only.
    let other = a.upload(&a.mia, "image/png", PNG.len()).await;
    let other_id = other["assetUrl"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    let swapped = signed.replace(asset.rsplit('/').next().unwrap(), &other_id);
    assert_eq!(a.fetch(None, &path_of(&swapped)).await.0, StatusCode::FORBIDDEN);
    a.store.set_now(Some(T0 + 61_000));
    assert_eq!(a.fetch(None, &path_of(&signed)).await.0, StatusCode::FORBIDDEN, "signed links expire");
}

#[tokio::test]
async fn base64_images_in_markdown_are_rehosted() {
    let a = app();
    let data = base64::engine::general_purpose::STANDARD.encode(PNG);
    let issue = a.issue(&a.mia, &a.tng, &format!("Inline ![dot](data:image/png;base64,{data}) and [a link](https://example.com)")).await;
    let description = a.description(&issue);
    assert!(!description.contains("base64"), "{description}");
    let path = description.split("](").nth(1).unwrap().split(')').next().unwrap().to_string();
    assert!(path.starts_with("/api/files/"), "{description}");
    assert!(description.ends_with("[a link](https://example.com)"));
    assert_eq!(a.fetch(Some(&a.gus), &path).await, (StatusCode::OK, PNG.to_vec()));

    let v = a
        .ok(&a.mia, r#"mutation($i: String!, $b: String!) { commentCreate(input: {issueId: $i, body: $b}) { comment { id body } } }"#, json!({"i": issue, "b": format!("![x](data:image/png;base64,{data})")}))
        .await;
    let body = v["commentCreate"]["comment"]["body"].as_str().unwrap();
    assert!(body.starts_with("![x](/api/files/") && !body.contains("base64"), "{body}");

    // Project and milestone descriptions too.
    let v = a
        .ok(&a.mia, r#"mutation($t: String!, $d: String!) { projectCreate(input: {name: "Pics", teamIds: [$t], description: $d}) { project { id description } } }"#, json!({"t": a.tng, "d": format!("![p](data:image/png;base64,{data})")}))
        .await;
    let project = v["projectCreate"]["project"]["id"].as_str().unwrap().to_string();
    let d = v["projectCreate"]["project"]["description"].as_str().unwrap();
    assert!(d.starts_with("![p](/api/files/") && !d.contains("base64"), "{d}");
    let v = a
        .ok(&a.mia, r#"mutation($p: String!, $d: String!) { projectMilestoneCreate(input: {name: "M1", projectId: $p}) { projectMilestone { id } } projectUpdate(id: $p, input: {description: $d}) { project { description } } }"#, json!({"p": project, "d": format!("again ![q](data:image/png;base64,{data})")}))
        .await;
    let d = v["projectUpdate"]["project"]["description"].as_str().unwrap();
    assert!(d.starts_with("again ![q](/api/files/") && !d.contains("base64"), "{d}");
    let milestone = v["projectMilestoneCreate"]["projectMilestone"]["id"].as_str().unwrap().to_string();
    let v = a
        .ok(&a.mia, r#"mutation($m: String!, $d: String!) { projectMilestoneUpdate(id: $m, input: {description: $d}) { projectMilestone { description } } }"#, json!({"m": milestone, "d": format!("![m](data:image/png;base64,{data})")}))
        .await;
    let d = v["projectMilestoneUpdate"]["projectMilestone"]["description"].as_str().unwrap();
    assert!(d.starts_with("![m](/api/files/") && !d.contains("base64"), "{d}");

    let bad = a.gql(&a.mia, r#"mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success } }"#, json!({"i": {"teamId": a.tng, "title": "x", "description": "![x](data:image/png;base64,@@@)"}})).await;
    assert!(bad["errors"][0]["message"].as_str().unwrap().contains("base64"), "{bad}");
}

/// A local image host standing in for another site. Counts requests.
async fn image_host() -> (String, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let (h1, h2) = (hits.clone(), hits.clone());
    let app = Router::new()
        .route(
            "/pic.png",
            axum::routing::get(move || {
                h1.fetch_add(1, Ordering::SeqCst);
                async { ([(header::CONTENT_TYPE, "image/png")], PNG) }
            }),
        )
        .route(
            "/page.html",
            axum::routing::get(move || {
                h2.fetch_add(1, Ordering::SeqCst);
                async { ([(header::CONTENT_TYPE, "text/html")], "<html></html>") }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), hits)
}

#[tokio::test]
async fn linked_images_are_fetched_and_rehosted_after_the_write() {
    let (host, hits) = image_host().await;
    let mut config = Config::new("http://tangent.test");
    config.rehost_private_hosts = true; // the stand-in host is on loopback
    let a = app_with(config);
    let issue = a.issue(&a.mia, &a.tng, &format!("![pic]({host}/pic.png) ![page]({host}/page.html)")).await;
    let mut description = a.description(&issue);
    for _ in 0..100 {
        if !description.contains("/pic.png") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        description = a.description(&issue);
    }
    assert!(description.starts_with("![pic](/api/files/"), "{description}");
    assert!(description.ends_with(&format!("![page]({host}/page.html)")), "only images are rehosted: {description}");
    let path = description.split("](").nth(1).unwrap().split(')').next().unwrap().to_string();
    assert_eq!(a.fetch(Some(&a.gus), &path).await, (StatusCode::OK, PNG.to_vec()));
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn private_addresses_are_never_fetched_by_default() {
    let (host, hits) = image_host().await;
    let a = app();
    let issue = a.issue(&a.mia, &a.tng, &format!("![pic]({host}/pic.png)")).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(hits.load(Ordering::SeqCst), 0, "the server must not reach loopback hosts");
    assert_eq!(a.description(&issue), format!("![pic]({host}/pic.png)"));
}

/// The apps upload images with their session token (`POST /api/files`) and load them with it,
/// as `Authorization: Bearer` or `?token=`. A teammate who sees the issue, comment or project
/// that embeds an image loads it; someone outside a private team, or a guest of another team,
/// gets 404; the uploader and admins always can.
#[tokio::test]
async fn app_sessions_load_images_where_they_can_see_them() {
    let a = app();
    let tokens: std::collections::HashMap<String, String> =
        [&a.owner, &a.mia, &a.gus, &a.pia].into_iter().map(|u| (u.clone(), a.store.create_token(u, "native").unwrap())).collect();
    let upload = |user: &str| {
        let req = Request::post("/api/files")
            .header(header::AUTHORIZATION, format!("Bearer {}", tokens[user]))
            .header(header::CONTENT_TYPE, "image/png")
            .header("x-filename", "paste.png")
            .body(Body::from(PNG.to_vec()))
            .unwrap();
        let router = a.router.clone();
        async move {
            let res = router.oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::CREATED);
            let v: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
            v["url"].as_str().unwrap().to_string()
        }
    };
    let get = |user: &str, url: &str, by_query: bool| {
        let mut req = if by_query { Request::get(format!("{url}?token={}", tokens[user])) } else { Request::get(url).header(header::AUTHORIZATION, format!("Bearer {}", tokens[user])) };
        req = req.header("x-test", "1");
        let router = a.router.clone();
        async move { router.oneshot(req.body(Body::empty()).unwrap()).await.unwrap().status() }
    };

    // An image in a public team's issue description: every teammate, guests of that team too.
    let public = upload(&a.mia).await;
    a.store.mutate(&a.mia, None, &[m("issues", &uid(), "create", json!({"team_id": a.tng, "title": "Shot", "description": format!("![shot]({public})")}))]).unwrap();
    for user in [&a.owner, &a.mia, &a.gus, &a.pia] {
        assert_eq!(get(user, &public, false).await, StatusCode::OK);
        assert_eq!(get(user, &public, true).await, StatusCode::OK, "?token= works too");
    }
    // Images in a private team's comment and in a project of that team.
    let secret = upload(&a.pia).await;
    let issue = uid();
    a.store.mutate(&a.pia, None, &[m("issues", &issue, "create", json!({"team_id": a.sec, "title": "Hush"}))]).unwrap();
    a.store.mutate(&a.pia, None, &[m("comments", &uid(), "create", json!({"issue_id": issue, "body": format!("see ![x]({secret})")}))]).unwrap();
    let plan = upload(&a.pia).await;
    a.store.mutate(&a.pia, None, &[m("projects", &uid(), "create", json!({"name": "Plan", "team_ids": [a.sec], "description": format!("![p]({plan})")}))]).unwrap();
    for url in [&secret, &plan] {
        assert_eq!(get(&a.pia, url, false).await, StatusCode::OK);
        assert_eq!(get(&a.owner, url, true).await, StatusCode::OK, "admins see every team");
        assert_eq!(get(&a.mia, url, false).await, StatusCode::NOT_FOUND, "outsiders of a private team");
        assert_eq!(get(&a.gus, url, true).await, StatusCode::NOT_FOUND, "guests of another team");
    }
    // An image pasted but not yet saved anywhere is its uploader's alone (and admins').
    let draft = upload(&a.mia).await;
    assert_eq!(get(&a.mia, &draft, false).await, StatusCode::OK);
    assert_eq!(get(&a.owner, &draft, false).await, StatusCode::OK);
    assert_eq!(get(&a.pia, &draft, false).await, StatusCode::NOT_FOUND);
    let req = Request::get(&draft).body(Body::empty()).unwrap();
    assert_eq!(a.router.clone().oneshot(req).await.unwrap().status(), StatusCode::UNAUTHORIZED, "no token, no file");
}

/// An edit made while a linked image is still downloading is kept: rehosting swaps only the
/// image URL in the text as it is when the download finishes (read and write in one
/// transaction). The tiny window this closes cannot be hit on demand, so this guards the
/// behaviour around it rather than reproducing the race.
#[tokio::test]
async fn edits_made_while_an_image_downloads_are_kept() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let g = gate.clone();
    let app = Router::new().route(
        "/slow.png",
        axum::routing::get(move || {
            let g = g.clone();
            async move {
                g.notified().await;
                ([(header::CONTENT_TYPE, "image/png")], PNG)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut config = Config::new("http://tangent.test");
    config.rehost_private_hosts = true;
    let a = app_with(config);
    let issue = a.issue(&a.mia, &a.tng, &format!("![pic]({host}/slow.png)")).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    // Someone edits the description while the download hangs.
    a.store.mutate(&a.gus, None, &[m("issues", &issue, "update", json!({"description": format!("Edited while loading\n\n![pic]({host}/slow.png)")}))]).unwrap();
    gate.notify_one();
    let mut description = a.description(&issue);
    for _ in 0..100 {
        if !description.contains("/slow.png") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        description = a.description(&issue);
    }
    assert!(description.starts_with("Edited while loading\n\n![pic](/api/files/"), "the edit and the stored image are both there: {description}");
}
