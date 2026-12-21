//! Account: personal preferences (`user_settings`), profile (name, handle, avatar), email change
//! confirmed from both addresses, and connected accounts (docs/auth.md, "Your account").

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::auth::{self, AuthConfig, Email, Mailer};
use tangent_server::compat::Config;
use tangent_server::github::{GITHUB_USER_ID, sign};
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

struct App {
    router: Router,
    store: Arc<Store>,
    sent: Arc<Mutex<Vec<Email>>>,
    ada: String,
    ada_token: String,
    max: String,
    max_token: String,
    team: String,
    secret: String,
}

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn app_with(github: Option<auth::GithubOAuth>) -> App {
    let (mailer, sent) = Mailer::capture();
    let store = Store::open_memory().unwrap();
    store.set_files_dir(Some(std::env::temp_dir().join(format!("tangent-account-{}", uuid::Uuid::new_v4().simple()))));
    let ada = store.create_user("Ada Lovelace", Some("ada@example.com"), "#123").unwrap();
    auth::set_role(&store, &ada, "admin").unwrap();
    let max = store.create_user("Max Planck", Some("max@example.com"), "#456").unwrap();
    let (team, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    store.mutate(&max, None, &[mutation("team_members", "m-max", "create", json!({"team_id": team}))]).unwrap();
    let ada_token = store.create_token(&ada, "native").unwrap();
    let max_token = store.create_token(&max, "native").unwrap();
    let store = Arc::new(store);
    let secret = format!("gh-{}", uuid::Uuid::new_v4());
    let mut compat = Config::new("http://tangent.test");
    compat.github_webhook_secret = Some(secret.clone());
    let mut config = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer).with_server_name("Acme");
    config.github_oauth = github;
    App { router: router_full(store.clone(), compat, config), store, sent, ada, ada_token, max, max_token, team, secret }
}

fn app() -> App {
    app_with(None)
}

fn user(store: &Store, id: &str) -> Value {
    store.user(id).unwrap()
}

impl App {
    async fn send(&self, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let res = self.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned())))
    }

    async fn upload(&self, token: &str, bytes: &[u8], content_type: &str) -> Value {
        let req = Request::post("/api/files")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", content_type)
            .header("x-filename", "me.png")
            .body(Body::from(bytes.to_vec()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }

    async fn mail(&self, count: usize) -> Vec<Email> {
        for _ in 0..400 {
            let sent = self.sent.lock().unwrap().clone();
            if sent.len() >= count {
                return sent;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("expected {count} emails, got {:?}", self.sent.lock().unwrap());
    }
}

fn code_of(mail: &Email) -> String {
    let at = mail.body.find("code is ").expect("code in the email") + "code is ".len();
    mail.body[at..at + 6].to_string()
}

// ---- preferences -------------------------------------------------------------------------

#[test]
fn user_settings_are_private_validated_and_one_per_person() {
    let a = app();
    let s = |id: &str, kind: &str, data: Value| mutation("user_settings", id, kind, data);
    // A person creates their own row; user_id defaults to the caller and the server fills defaults.
    let ops = a
        .store
        .mutate(&a.max, None, &[s("set-max", "create", json!({"theme": "midnight", "week_start": 1, "assign_on_create": true, "default_home": "inbox"}))])
        .unwrap();
    let row = ops.iter().find(|o| o.entity == "user_settings").unwrap().data.clone().unwrap();
    assert_eq!(row["user_id"], a.max);
    assert_eq!(row["theme"], "midnight");
    assert_eq!(row["week_start"], 1);
    assert_eq!(row["assign_on_create"], true);
    assert_eq!(row["assign_on_start"], false);
    assert_eq!(row["name_display"], "full_name");
    assert_eq!(row["submit_key"], "cmd_enter");
    assert_eq!(row["font_size"], "default");
    assert_eq!(row["spell_check"], true);
    assert_eq!(row["emoji_convert"], true);
    assert!(row["created_at"].is_string() && row["updated_at"].is_string());

    // Only its owner receives it, over bootstrap and the op log.
    let mine = a.store.bootstrap_for(&a.max).unwrap();
    assert_eq!(mine["entities"]["user_settings"].as_array().unwrap().len(), 1);
    let theirs = a.store.bootstrap_for(&a.ada).unwrap();
    assert!(theirs["entities"]["user_settings"].as_array().unwrap().is_empty());
    assert!(a.store.ops_for(0, 10_000, &a.ada).unwrap().iter().all(|o| o.entity != "user_settings"));
    assert!(a.store.ops_for(0, 10_000, &a.max).unwrap().iter().any(|o| o.entity == "user_settings"));

    // One row per person; nobody writes or deletes someone else's.
    let e = a.store.mutate(&a.max, None, &[s("set-max-2", "create", json!({}))]).unwrap_err();
    assert!(e.message.contains("already"), "{}", e.message);
    let e = a.store.mutate(&a.ada, None, &[s("set-ada", "create", json!({"user_id": a.max}))]).unwrap_err();
    assert!(e.message.contains("your own"), "{}", e.message);
    let e = a.store.mutate(&a.ada, None, &[s("set-max", "update", json!({"theme": "light"}))]).unwrap_err();
    assert!(e.message.contains("does not exist"), "{}", e.message);
    let e = a.store.mutate(&a.ada, None, &[s("set-max", "delete", json!({}))]).unwrap_err();
    assert!(e.message.contains("does not exist"), "{}", e.message);

    // Values are checked.
    for (bad, why) in [
        (json!({"week_start": 7}), "week_start"),
        (json!({"name_display": "nickname"}), "name_display"),
        (json!({"submit_key": "shift_enter"}), "submit_key"),
        (json!({"font_size": "huge"}), "font_size"),
        (json!({"theme": "neon"}), "theme"),
        (json!({"light_theme": "midnight"}), "light_theme"),
        (json!({"dark_theme": "light"}), "dark_theme"),
        (json!({"custom_theme": "not a theme"}), "custom_theme"),
        (json!({"default_home": "somewhere"}), "default_home"),
        (json!({"default_home": "team:nope"}), "default_home"),
        (json!({"user_id": a.ada}), "owner"),
    ] {
        let e = a.store.mutate(&a.max, None, &[s("set-max", "update", bad.clone())]).unwrap_err();
        assert!(e.message.contains(why), "{bad}: {}", e.message);
    }
    // A theme string from the builder is accepted, and custom needs one.
    let theme = "tangent-theme:1:dark:101014:7c86e3:30";
    a.store.mutate(&a.max, None, &[s("set-max", "update", json!({"custom_theme": theme, "theme": "custom"}))]).unwrap();
    let e = a.store.mutate(&a.max, None, &[s("set-max", "update", json!({"custom_theme": null}))]).unwrap_err();
    assert!(e.message.contains("custom"), "{}", e.message);
    // Places I can open are fine as my home: a team I see, and my own personal view.
    a.store.mutate(&a.max, None, &[mutation("views", "v-mine", "create", json!({"name": "Mine", "filters": {"match": "all", "conditions": []}}))]).unwrap();
    for home in [format!("team:{}", a.team), "view:v-mine".into(), "mine".into(), "projects".into()] {
        a.store.mutate(&a.max, None, &[s("set-max", "update", json!({"default_home": home}))]).unwrap();
    }
    // …but not someone else's personal view.
    a.store.mutate(&a.ada, None, &[mutation("views", "v-ada", "create", json!({"name": "Ada's", "filters": {"match": "all", "conditions": []}}))]).unwrap();
    let e = a.store.mutate(&a.max, None, &[s("set-max", "update", json!({"default_home": "view:v-ada"}))]).unwrap_err();
    assert!(e.message.contains("default_home"), "{}", e.message);
    a.store.mutate(&a.max, None, &[s("set-max", "delete", json!({}))]).unwrap();
}

// ---- profile -----------------------------------------------------------------------------

#[test]
fn people_get_a_unique_handle_they_can_change() {
    let a = app();
    assert_eq!(user(&a.store, &a.ada)["handle"], "ada");
    assert_eq!(user(&a.store, &a.max)["handle"], "max");
    // A second "max@…" gets a distinct handle.
    let other = a.store.create_user("Max Other", Some("max@other.example"), "#1").unwrap();
    let h = user(&a.store, &other)["handle"].as_str().unwrap().to_string();
    assert!(h.starts_with("max") && h != "max", "{h}");
    // System users have none.
    a.store.ensure_system_user("system-robot", "Robot", "#999").unwrap();
    assert!(user(&a.store, "system-robot")["handle"].is_null());

    let upd = |who: &str, data: Value| a.store.mutate(who, None, &[mutation("users", who, "update", data)]);
    upd(&a.max, json!({"handle": "Max.P", "name": "Max K. Planck"})).unwrap();
    assert_eq!(user(&a.store, &a.max)["handle"], "max.p", "handles are stored lower-case");
    assert_eq!(user(&a.store, &a.max)["name"], "Max K. Planck");
    for bad in ["", "-max", "max planck", "m@x", &"x".repeat(33)] {
        let e = upd(&a.max, json!({"handle": bad})).unwrap_err();
        assert!(e.message.contains("handle"), "{bad}: {}", e.message);
    }
    let e = upd(&a.max, json!({"handle": "ADA"})).unwrap_err();
    assert!(e.message.contains("taken"), "{}", e.message);
    let e = upd(&a.max, json!({"name": "  "})).unwrap_err();
    assert!(e.message.contains("name"), "{}", e.message);
    // Still only your own profile.
    let e = a.store.mutate(&a.max, None, &[mutation("users", &a.ada, "update", json!({"handle": "queen"}))]).unwrap_err();
    assert!(e.message.contains("your own profile"), "{}", e.message);
}

#[test]
fn email_is_read_only_over_sync() {
    let a = app();
    let e = a.store.mutate(&a.max, None, &[mutation("users", &a.max, "update", json!({"email": "max@new.example"}))]).unwrap_err();
    assert!(e.message.contains("read-only"), "{}", e.message);
    assert_eq!(user(&a.store, &a.max)["email"], "max@example.com");
}

#[tokio::test]
async fn avatars_are_your_own_uploaded_images() {
    let a = app();
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRfake";
    let file = a.upload(&a.max_token, png, "image/png").await;
    let url = file["url"].as_str().unwrap().to_string();
    let upd = |who: &str, data: Value| a.store.mutate(who, None, &[mutation("users", who, "update", data)]);
    upd(&a.max, json!({"avatar_url": url})).unwrap();
    assert_eq!(user(&a.store, &a.max)["avatar_url"], url.as_str());
    // Everyone may fetch it once it is someone's picture.
    let (status, _) = a.send("GET", &url, Some(&a.ada_token), None).await;
    assert_eq!(status, StatusCode::OK);

    let text = a.upload(&a.max_token, b"hello", "text/plain").await;
    let e = upd(&a.max, json!({"avatar_url": text["url"]})).unwrap_err();
    assert!(e.message.contains("image"), "{}", e.message);
    let ada_png = a.upload(&a.ada_token, png, "image/png").await;
    let e = upd(&a.max, json!({"avatar_url": ada_png["url"]})).unwrap_err();
    assert!(e.message.contains("upload"), "{}", e.message);
    let e = upd(&a.max, json!({"avatar_url": "https://evil.example/x.png"})).unwrap_err();
    assert!(e.message.contains("avatar_url"), "{}", e.message);
    // Removing it brings the initials back.
    upd(&a.max, json!({"avatar_url": null})).unwrap();
    assert!(user(&a.store, &a.max)["avatar_url"].is_null());
}

// ---- email change ------------------------------------------------------------------------

#[tokio::test]
async fn changing_email_needs_codes_from_the_old_and_the_new_address() {
    let a = app();
    let (status, body) = a.send("GET", "/api/account/email", Some(&a.max_token), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["email"], "max@example.com");
    assert!(body["pending"].is_null());

    // Taken and unchanged addresses are refused.
    let (status, body) = a.send("POST", "/api/account/email", Some(&a.max_token), Some(json!({"email": "ADA@example.com"}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, _) = a.send("POST", "/api/account/email", Some(&a.max_token), Some(json!({"email": "max@example.com"}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = a.send("POST", "/api/account/email", None, Some(json!({"email": "x@example.com"}))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body) = a.send("POST", "/api/account/email", Some(&a.max_token), Some(json!({"email": "Max@New.Example"}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pending"]["new_email"], "max@new.example");
    assert_eq!(body["pending"]["old_confirmed"], false);
    assert_eq!(body["pending"]["new_confirmed"], false);
    let mail = a.mail(2).await;
    let old = mail.iter().find(|m| m.to == "max@example.com").expect("a mail to the old address");
    let new = mail.iter().find(|m| m.to == "max@new.example").expect("a mail to the new address");
    assert!(old.body.contains("max@new.example"), "{}", old.body);
    let (old_code, new_code) = (code_of(old), code_of(new));
    assert_ne!(old_code, new_code);

    // A wrong code changes nothing.
    let (status, _) = a.send("POST", "/api/account/email/confirm", Some(&a.max_token), Some(json!({"code": "000000"}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Someone else's session cannot use Max's codes.
    let (status, _) = a.send("POST", "/api/account/email/confirm", Some(&a.ada_token), Some(json!({"code": old_code}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The old address alone is not enough.
    let (status, body) = a.send("POST", "/api/account/email/confirm", Some(&a.max_token), Some(json!({"code": old_code}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pending"]["old_confirmed"], true);
    assert_eq!(body["changed"], false);
    assert_eq!(user(&a.store, &a.max)["email"], "max@example.com");

    let before = a.store.ops_since(0, 100_000).unwrap().last().unwrap().seq;
    let (status, body) = a.send("POST", "/api/account/email/confirm", Some(&a.max_token), Some(json!({"code": new_code}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["changed"], true);
    assert_eq!(body["email"], "max@new.example");
    assert!(body["pending"].is_null());
    assert_eq!(user(&a.store, &a.max)["email"], "max@new.example");
    // Replicas hear about it.
    let ops = a.store.ops_since(before, 100).unwrap();
    assert!(ops.iter().any(|o| o.entity == "users" && o.id == a.max && o.data.as_ref().unwrap()["email"] == "max@new.example"));

    // Sign-in now goes to the new address only.
    let (status, _) = a.send("POST", "/api/auth/email/start", None, Some(json!({"email": "max@new.example"}))).await;
    assert_eq!(status, StatusCode::OK);
    let mail = a.mail(3).await;
    assert_eq!(mail[2].to, "max@new.example");

    // Cancelling drops a pending change.
    let (status, _) = a.send("POST", "/api/account/email", Some(&a.max_token), Some(json!({"email": "max@third.example"}))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = a.send("DELETE", "/api/account/email", Some(&a.max_token), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["pending"].is_null());
    let (_, body) = a.send("GET", "/api/account/email", Some(&a.max_token), None).await;
    assert!(body["pending"].is_null());
}

#[tokio::test]
async fn email_change_codes_stop_working_after_too_many_wrong_tries() {
    let a = app();
    a.send("POST", "/api/account/email", Some(&a.max_token), Some(json!({"email": "max@new.example"}))).await;
    let mail = a.mail(2).await;
    let codes: Vec<String> = mail.iter().map(code_of).collect();
    for _ in 0..5 {
        a.send("POST", "/api/account/email/confirm", Some(&a.max_token), Some(json!({"code": "999999"}))).await;
    }
    for code in codes {
        let (status, _) = a.send("POST", "/api/account/email/confirm", Some(&a.max_token), Some(json!({"code": code}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(user(&a.store, &a.max)["email"], "max@example.com");
}

// ---- connected accounts ------------------------------------------------------------------

/// A stand-in for GitHub's OAuth and user endpoints on a local port.
async fn fake_github() -> String {
    use axum::routing::{get, post};
    let app = Router::new()
        .route(
            "/login/oauth/access_token",
            post(|body: String| async move {
                if body.contains("code=good") && body.contains("code_verifier=ghb_") { axum::Json(json!({"access_token": "gho_test", "token_type": "bearer"})) } else { axum::Json(json!({"error": "bad_verification_code"})) }
            }),
        )
        .route(
            "/user",
            get(|headers: axum::http::HeaderMap| async move {
                let ok = headers.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer gho_test");
                if ok { (StatusCode::OK, axum::Json(json!({"login": "maya", "id": 5001, "name": "Maya"}))) } else { (StatusCode::UNAUTHORIZED, axum::Json(json!({}))) }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

fn state_of(authorize: &str) -> String {
    authorize.split("state=").nth(1).unwrap().split('&').next().unwrap().to_string()
}

impl App {
    /// A GET as a browser would send it, with an optional `Cookie` header: (status, body, headers).
    async fn page(&self, path: &str, cookie: Option<&str>) -> (StatusCode, String, axum::http::HeaderMap) {
        let mut req = Request::builder().method("GET").uri(path);
        if let Some(c) = cookie {
            req = req.header("cookie", c);
        }
        let res = self.router.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned(), headers)
    }

    /// Start connecting GitHub as the app does, then open the start page as the person's
    /// browser: (GitHub's authorize URL from the page, the browser's cookie).
    async fn start_github(&self, token: &str) -> (String, String) {
        let (status, body) = self.send("POST", "/api/account/identities/github", Some(token), Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let url = body["url"].as_str().unwrap().to_string();
        assert!(url.starts_with("https://tangent.example/account/identities/github/start?ticket="), "{url}");
        let path = url.trim_start_matches("https://tangent.example");
        let (status, page, headers) = self.page(path, None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let set = headers.get("set-cookie").unwrap().to_str().unwrap().to_string();
        assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax") && set.contains("Secure"), "{set}");
        let cookie = set.split(';').next().unwrap().to_string();
        // The ticket works once.
        assert_eq!(self.page(path, None).await.0, StatusCode::BAD_REQUEST);
        let href = page.split("href=\"").find(|s| s.contains("/login/oauth/authorize?")).unwrap().split('"').next().unwrap().replace("&amp;", "&");
        use base64::Engine;
        use sha2::{Digest, Sha256};
        let verifier = cookie.split_once('=').unwrap().1;
        assert!((43..=128).contains(&verifier.len()));
        let expected = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        assert!(href.contains(&format!("code_challenge={expected}&code_challenge_method=S256")));
        assert!(!href.contains(verifier));
        (href, cookie)
    }
}

/// PREF-17: the OAuth state belongs to the browser that opened the start page. A consent link
/// someone forwards (to trick another person into allowing it) cannot attach that person's
/// GitHub account to the sender's Tangent user.
#[tokio::test]
async fn a_forwarded_github_consent_link_cannot_attach_someone_elses_account() {
    let gh = fake_github().await;
    let a = app_with(Some(auth::GithubOAuth { client_id: "cid".into(), client_secret: "csecret".into(), web_url: gh.clone(), api_url: gh.clone() }));
    // Max starts connecting and sends GitHub's consent link to Ada. She allows it; GitHub sends
    // her browser, which never opened Max's start page, to the callback.
    let (authorize, max_cookie) = a.start_github(&a.max_token).await;
    let callback = format!("/account/identities/github/callback?code=good&state={}", state_of(&authorize));
    let (status, page, _) = a.page(&callback, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{page}");
    // Ada's browser has its own link cookie (she started connecting her own account): still no.
    let (_, ada_cookie) = a.start_github(&a.ada_token).await;
    let (status, _, _) = a.page(&callback, Some(&ada_cookie)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, body) = a.send("GET", "/api/account/identities", Some(&a.max_token), None).await;
    assert_eq!(body["identities"], json!([]), "nothing was attached to Max");
    // Max's own browser finishes it.
    let (status, page, _) = a.page(&callback, Some(&max_cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let (_, body) = a.send("GET", "/api/account/identities", Some(&a.max_token), None).await;
    assert_eq!(body["identities"][0]["login"], "maya");
    // The start page names the Tangent account being connected.
    let (_, body) = a.send("POST", "/api/account/identities/github", Some(&a.max_token), Some(json!({}))).await;
    let path = body["url"].as_str().unwrap().trim_start_matches("https://tangent.example").to_string();
    let (_, page, _) = a.page(&path, None).await;
    assert!(page.contains("Max Planck") && page.contains("max@example.com"), "{page}");
}

#[tokio::test]
async fn connected_accounts_link_list_unlink_and_attribute_github_actions() {
    let gh = fake_github().await;
    let a = app_with(Some(auth::GithubOAuth { client_id: "cid".into(), client_secret: "csecret".into(), web_url: gh.clone(), api_url: gh.clone() }));

    let (status, body) = a.send("GET", "/api/account/identities", Some(&a.max_token), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["identities"], json!([]));
    assert_eq!(body["providers"][0]["provider"], "github");
    assert_eq!(body["providers"][0]["available"], true);

    let (authorize, cookie) = a.start_github(&a.max_token).await;
    assert!(authorize.starts_with(&format!("{gh}/login/oauth/authorize?")), "{authorize}");
    assert!(authorize.contains("client_id=cid"), "{authorize}");
    let state = state_of(&authorize);

    // A wrong state or code links nothing.
    let (status, _, _) = a.page("/account/identities/github/callback?code=good&state=forged", Some(&cookie)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = a.page(&format!("/account/identities/github/callback?code=bad&state={state}"), Some(&cookie)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    // The state was used up by the failed attempt: start again.
    let (authorize, cookie) = a.start_github(&a.max_token).await;
    let (status, page, headers) = a.page(&format!("/account/identities/github/callback?code=good&state={}", state_of(&authorize)), Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("maya"), "{page}");
    assert!(headers.get_all("set-cookie").iter().any(|c| c.to_str().unwrap().contains("Max-Age=0")), "the browser's link cookie is cleared");

    let (_, body) = a.send("GET", "/api/account/identities", Some(&a.max_token), None).await;
    let list = body["identities"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{body}");
    assert_eq!(list[0]["provider"], "github");
    assert_eq!(list[0]["login"], "maya");
    let identity = list[0]["id"].as_str().unwrap().to_string();
    // Only Max sees and removes his.
    let (_, body) = a.send("GET", "/api/account/identities", Some(&a.ada_token), None).await;
    assert_eq!(body["identities"], json!([]));
    let (status, _) = a.send("DELETE", &format!("/api/account/identities/{identity}"), Some(&a.ada_token), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A pull request Maya opens is now Max's doing, through GitHub.
    let rules = json!({"open": null});
    a.store.mutate(&a.ada, None, &[mutation("teams", &a.team, "update", json!({"github_pr_states": rules}))]).unwrap();
    a.store.mutate(&a.ada, None, &[mutation("issues", "i1", "create", json!({"team_id": a.team, "title": "Sync bootstrap"}))]).unwrap();
    let path = format!("{}/tests/fixtures/github/pull_request_opened.json", env!("CARGO_MANIFEST_DIR"));
    let payload = std::fs::read(path).unwrap();
    let before = a.store.ops_since(0, 100_000).unwrap().last().unwrap().seq;
    let req = Request::post("/api/github/webhook")
        .header("content-type", "application/json")
        .header("x-github-event", "pull_request")
        .header("x-hub-signature-256", sign(&a.secret, &payload))
        .body(Body::from(payload.clone()))
        .unwrap();
    let res = a.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let ops = a.store.ops_since(before, 100).unwrap();
    let att = ops.iter().find(|o| o.entity == "attachments").expect("the PR attachment");
    assert_eq!(att.actor_id.as_deref(), Some(a.max.as_str()));
    assert_eq!(att.client_id.as_deref(), Some("github"));
    assert_eq!(att.data.as_ref().unwrap()["metadata"]["author_id"], a.max.as_str());

    // Unlinked, the next pull request is GitHub's again.
    let (status, _) = a.send("DELETE", &format!("/api/account/identities/{identity}"), Some(&a.max_token), None).await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = a.send("GET", "/api/account/identities", Some(&a.max_token), None).await;
    assert_eq!(body["identities"], json!([]));
    let path = format!("{}/tests/fixtures/github/pull_request_merged.json", env!("CARGO_MANIFEST_DIR"));
    let payload = std::fs::read(path).unwrap();
    let before = a.store.ops_since(0, 100_000).unwrap().last().unwrap().seq;
    let req = Request::post("/api/github/webhook")
        .header("x-github-event", "pull_request")
        .header("x-hub-signature-256", sign(&a.secret, &payload))
        .body(Body::from(payload.clone()))
        .unwrap();
    assert_eq!(a.router.clone().oneshot(req).await.unwrap().status(), StatusCode::OK);
    let ops = a.store.ops_since(before, 100).unwrap();
    assert!(!ops.is_empty());
    assert!(ops.iter().all(|o| o.actor_id.as_deref() == Some(GITHUB_USER_ID)), "{ops:?}");
}

#[tokio::test]
async fn connecting_github_needs_it_configured() {
    let a = app();
    let (_, body) = a.send("GET", "/api/account/identities", Some(&a.max_token), None).await;
    assert_eq!(body["providers"][0]["available"], false);
    let (status, _) = a.send("POST", "/api/account/identities/github", Some(&a.max_token), Some(json!({}))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn github_registration_is_admin_only_browser_bound_and_single_use() {
    let a = app();
    let api = "/api/account/identities/github/setup";
    assert_eq!(a.send("POST", api, Some(&a.max_token), Some(json!({}))).await.0, StatusCode::FORBIDDEN);
    let (status, body) = a.send("POST", api, Some(&a.ada_token), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    let path = body["url"].as_str().unwrap().strip_prefix("https://tangent.example").unwrap();
    let (status, html, headers) = a.page(path, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(a.page(path, None).await.0, StatusCode::BAD_REQUEST);
    assert!(headers["content-security-policy"].to_str().unwrap().contains("form-action https://github.com;"));
    assert!(html.contains("https://tangent.example/account/identities/github/registered"));
    assert!(html.contains("https://tangent.example/account/identities/github/callback"));
    assert!(!html.contains("client_secret"));
    let state = html.split("https://github.com/settings/apps/new?state=").nth(1).unwrap().split('"').next().unwrap();
    let cookie = headers["set-cookie"].to_str().unwrap().split(';').next().unwrap();
    let callback = format!("/account/identities/github/registered?error=denied&state={state}");
    assert!(a.page(&callback, None).await.1.contains("another browser"));
    assert!(a.page(&callback, Some(cookie)).await.1.contains("Setup cancelled"));
    assert!(a.page(&callback, Some(cookie)).await.1.contains("already used"));
    assert!(a.send("GET", "/api/account/identities", Some(&a.ada_token), None).await.1["identities"].as_array().unwrap().is_empty());
}
