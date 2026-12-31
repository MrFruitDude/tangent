//! The desktop shell's server side: page addresses hand off to
//! the Mac app when this browser's "Open in desktop app" preference is on (PREF-10), project and
//! page addresses exist for `tangent://` to sit in front of (MOB-03), and the server can host the
//! app's update feed (MOB-06).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use std::sync::Arc;
use tangent_server::auth::{AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::{Store, router_full};
use tower::ServiceExt;

#[path = "shared/alone.rs"]
mod alone;

struct Page {
    status: StatusCode,
    location: Option<String>,
    cookie: Option<String>,
    body: String,
}

async fn get(router: &axum::Router, path: &str, cookie: Option<&str>) -> Page {
    let mut req = Request::builder().uri(path);
    if let Some(c) = cookie {
        req = req.header("cookie", c);
    }
    let res = router.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let (status, h) = (res.status(), res.headers().clone());
    let body = String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned();
    let header = |n: &str| h.get(n).map(|v| v.to_str().unwrap().to_string());
    Page { status, location: header("location"), cookie: header("set-cookie"), body }
}

fn router() -> axum::Router {
    let store = Arc::new(Store::open_memory().unwrap());
    let (mailer, _) = Mailer::capture();
    router_full(store, Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer))
}

/// PREF-10: with the preference on (or never set), an issue or project address goes straight to
/// the app; with it off, the browser shows a page that offers the hand-off instead.
#[tokio::test]
async fn page_addresses_hand_off_to_the_app_when_the_browser_preference_is_on() {
    let r = router();
    // Never set: Tangent has no web client, so the app is where pages open.
    let p = get(&r, "/issue/TNG-1", None).await;
    assert_eq!((p.status, p.location.as_deref()), (StatusCode::FOUND, Some("tangent://issue/TNG-1")));
    let p = get(&r, "/project/0f6c-9a", Some("tangent_open_in_app=1")).await;
    assert_eq!((p.status, p.location.as_deref()), (StatusCode::FOUND, Some("tangent://project/0f6c-9a")));
    let p = get(&r, "/document/d-1", Some("other=x; tangent_open_in_app=1")).await;
    assert_eq!(p.location.as_deref(), Some("tangent://document/d-1"));

    // Off: a page with the hand-off as a button, and a way to turn the preference on.
    let p = get(&r, "/issue/TNG-1", Some("tangent_open_in_app=0")).await;
    assert_eq!((p.status, p.location), (StatusCode::OK, None));
    assert!(p.body.contains("href=\"tangent://issue/TNG-1\""), "{}", p.body);
    assert!(p.body.contains("Open in Tangent"));
    assert!(p.body.contains("/open-in-app?on=1&amp;next=%2Fissue%2FTNG-1"), "{}", p.body);
    // Every other page address follows the same preference.
    let p = get(&r, "/view/v-1?ref=chat", Some("tangent_open_in_app=0")).await;
    assert_eq!(p.status, StatusCode::OK);
    assert!(p.body.contains("href=\"tangent://view/v-1?ref=chat\""), "{}", p.body);
    let p = get(&r, "/team/TNG/active", Some("tangent_open_in_app=0")).await;
    assert!(p.body.contains("tangent://team/TNG/active"));
}

/// PREF-10: the browser keeps the choice in a cookie; `next` only ever returns to this server.
#[tokio::test]
async fn the_open_in_app_page_sets_the_browser_preference() {
    let r = router();
    let p = get(&r, "/open-in-app", None).await;
    assert_eq!(p.status, StatusCode::OK);
    assert!(p.body.contains("Links open in the Tangent app"), "{}", p.body);
    let p = get(&r, "/open-in-app", Some("tangent_open_in_app=0")).await;
    assert!(p.body.contains("Links show this page first"), "{}", p.body);

    let p = get(&r, "/open-in-app?on=0", None).await;
    assert_eq!((p.status, p.location.as_deref()), (StatusCode::SEE_OTHER, Some("/open-in-app")));
    let c = p.cookie.unwrap();
    assert!(c.starts_with("tangent_open_in_app=0;") && c.contains("Path=/") && c.contains("Max-Age=31536000") && c.contains("SameSite=Lax"), "{c}");

    let p = get(&r, "/open-in-app?on=1&next=%2Fissue%2FTNG-4", Some("tangent_open_in_app=0")).await;
    assert_eq!(p.location.as_deref(), Some("/issue/TNG-4"));
    assert!(p.cookie.unwrap().starts_with("tangent_open_in_app=1;"));
    // Another site, a scheme-relative address or a header break never become the redirect.
    for next in ["https%3A%2F%2Fevil.example%2F", "%2F%2Fevil.example", "%2Fissue%0D%0ASet-Cookie%3Ax", "javascript%3Aalert(1)"] {
        let p = get(&r, &format!("/open-in-app?on=1&next={next}"), None).await;
        assert_eq!(p.location.as_deref(), Some("/open-in-app"), "{next}");
    }
}

/// MOB-06: `TANGENT_UPDATES_DIR` lets the server host the Mac app's update feed and archives.
#[tokio::test]
async fn the_server_hosts_the_update_feed_from_its_updates_folder() {
    if alone::again(module_path!(), "the_server_hosts_the_update_feed_from_its_updates_folder") {
        return;
    }
    let dir = std::env::temp_dir().join(format!("tangent-updates-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("appcast.xml"), "<rss><channel/></rss>").unwrap();
    std::fs::write(dir.join("Tangent-0.1.1.zip"), b"PK\x03\x04zip").unwrap();
    std::fs::write(dir.join("secret.db"), b"no").unwrap();
    let r = router();
    // Not configured: nothing is served.
    assert_eq!(get(&r, "/updates/appcast.xml", None).await.status, StatusCode::NOT_FOUND);
    // SAFETY: this test has a process of its own.
    unsafe { std::env::set_var("TANGENT_UPDATES_DIR", &dir) };
    let p = get(&r, "/updates/appcast.xml", None).await;
    assert_eq!((p.status, p.body.as_str()), (StatusCode::OK, "<rss><channel/></rss>"));
    let p = get(&r, "/updates/Tangent-0.1.1.zip", None).await;
    assert_eq!(p.status, StatusCode::OK);
    // Only the feed and archives, never other files or paths outside the folder.
    for path in ["/updates/secret.db", "/updates/..%2Fetc%2Fpasswd", "/updates/.hidden.zip", "/updates/missing.zip"] {
        assert_eq!(get(&r, path, None).await.status, StatusCode::NOT_FOUND, "{path}");
    }
    unsafe { std::env::remove_var("TANGENT_UPDATES_DIR") };
    std::fs::remove_dir_all(&dir).ok();
}

/// Clean room: no server-rendered page uses the vendor's brand colour (#5E6AD2, any case). The
/// hand-off page, the open-in-app page, the OAuth consent, app directory and app registration
/// pages, and the sign-in link, invite and join pages all keep to Tangent's own palette.
#[tokio::test]
async fn server_pages_carry_no_vendor_brand_colour() {
    let store = Arc::new(Store::open_memory().unwrap());
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    let key = tangent_server::compat::create_personal_key(&store, &admin, "test").unwrap();
    let (mailer, _) = Mailer::capture();
    let r = router_full(store, Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    // A registered app, for its consent page.
    let req = Request::post("/oauth/apps")
        .header("authorization", &key)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::json!({ "name": "Zap-like", "redirectUris": ["https://app.example/cb"] }).to_string()))
        .unwrap();
    let res = r.clone().oneshot(req).await.unwrap();
    let reg: serde_json::Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let client = reg["clientId"].as_str().unwrap().to_string();
    let consent = format!("/oauth/authorize?client_id={client}&redirect_uri=https%3A%2F%2Fapp.example%2Fcb&response_type=code&scope=read&state=x");

    let off = Some("tangent_open_in_app=0");
    let pages: Vec<(String, Option<&str>)> = vec![
        ("/issue/TNG-1".into(), off),
        ("/issue/TNG-1".into(), None),
        ("/new".into(), off),
        ("/project/p-1".into(), off),
        ("/open-in-app".into(), None),
        ("/open-in-app".into(), off),
        (consent, None),
        ("/oauth/authorize?client_id=nope".into(), None),
        ("/oauth/apps/new".into(), None),
        ("/apps".into(), None),
        ("/invite/nope".into(), None),
        ("/auth/email/nope".into(), None),
        ("/join/nope".into(), None),
    ];
    let mut html = 0;
    for (path, cookie) in pages {
        let p = get(&r, &path, cookie).await;
        html += usize::from(p.body.contains("<html") || p.body.contains("<!doctype"));
        assert!(!p.body.to_ascii_lowercase().contains("5e6ad2"), "{path} ({cookie:?}) uses the vendor's brand colour");
    }
    assert!(html >= 10, "the pages rendered ({html})");
}

/// An update's "Copy link" works from a browser too: project and initiative update addresses
/// hand off to the app like every other page address (docs/links.md).
#[tokio::test]
async fn update_addresses_hand_off_to_the_app() {
    let r = router();
    let p = get(&r, "/project-update/up-1", None).await;
    assert_eq!((p.status, p.location.as_deref()), (StatusCode::FOUND, Some("tangent://project-update/up-1")));
    let p = get(&r, "/initiative-update/iu-1", None).await;
    assert_eq!((p.status, p.location.as_deref()), (StatusCode::FOUND, Some("tangent://initiative-update/iu-1")));
}
