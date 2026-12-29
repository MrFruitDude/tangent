//! The first minutes with a new server: the page at its address, signing in without email, and
//! commands that work on the database that is there and never on one they made up.
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use std::process::{Command, Output};
use std::sync::Arc;
use tangent_server::api::router_full;
use tangent_server::auth::{AuthConfig, Mailer};
use tangent_server::{Store, compat::Config};
use tower::ServiceExt;

async fn get(mailer: Mailer, public: Option<&str>, host: &str, path: &str) -> String {
    let base = public.unwrap_or("http://127.0.0.1:7878");
    let router = router_full(Arc::new(Store::open_memory().unwrap()), Config::new(base), AuthConfig::new(public.map(Into::into), base, mailer));
    let res = router.oneshot(Request::get(path).header("host", host).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{path}");
    String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

#[tokio::test]
async fn the_address_itself_says_how_to_connect() {
    let page = get(Mailer::None, None, "tangent.lan:7878", "/").await;
    // Without a public address the sign-in works only at the one the server knows for itself.
    assert!(page.contains("claude mcp add --transport http tangent http://127.0.0.1:7878/mcp"), "{page}");
    assert!(page.contains("codex mcp add tangent --url http://127.0.0.1:7878/mcp"));
    assert!(page.contains("<code>http://tangent.lan:7878</code>") && page.contains("TANGENT_PUBLIC_URL"));
    let page = get(Mailer::None, None, "localhost:7878", "/").await;
    assert!(!page.contains("TANGENT_PUBLIC_URL"), "{page}");
    let page = get(Mailer::None, Some("https://t.example.com"), "elsewhere", "/").await;
    assert!(page.contains("--url https://t.example.com/mcp") && !page.contains("elsewhere") && !page.contains("TANGENT_PUBLIC_URL"));
    let page = get(Mailer::None, None, "x\"><script>;rm", "/").await;
    assert!(page.contains("--url http://127.0.0.1:7878/mcp") && !page.contains("<script"));
}

#[tokio::test]
async fn without_email_the_sign_in_page_asks_for_a_token() {
    let (mail, _) = Mailer::capture();
    let page = get(mail, None, "h", "/oauth/apps/new").await;
    assert!(page.contains("Email me a code") && page.contains("<summary>Use a token instead"), "{page}");
    let page = get(Mailer::None, None, "h", "/oauth/apps/new").await;
    assert!(!page.contains("Email me a code") && !page.contains("<details") && page.contains("id=\"token-form\""), "{page}");
}

#[test]
fn a_server_on_every_address_names_one_that_works() {
    use tangent_server::compat::reachable;
    assert_eq!(reachable("0.0.0.0:7878"), "127.0.0.1:7878");
    assert_eq!(reachable("[::]:80"), "127.0.0.1:80");
    for same in ["127.0.0.1:7878", "192.168.1.4:7878", "tangent.lan:7878"] {
        assert_eq!(reachable(same), same);
    }
}

#[test]
fn commands_use_the_database_that_is_there() {
    let dir = std::env::temp_dir().join(format!("tangent-first-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let run = |args: &[&str]| -> Output {
        Command::new(env!("CARGO_BIN_EXE_tangent-server")).args(args).current_dir(&dir).env_remove("TANGENT_DB").env_remove("TANGENT_DB_KEY").output().unwrap()
    };
    for args in [&["api-key"][..], &["token", "--db", "other.db"], &["import-csv", "x.csv", "--team", "A"]] {
        let out = run(args);
        assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("there is no Tangent database at"), "{out:?}");
    }
    assert!(run(&["import-csv", "--template"]).status.success());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nothing was made");

    let store = Store::open(dir.join("tangent.db").to_str().unwrap()).unwrap();
    store.create_user("Owner", None, "#777").unwrap();
    drop(store);
    // An owner without an email needs no --user.
    let key = run(&["api-key"]);
    assert!(key.status.success() && String::from_utf8_lossy(&key.stdout).starts_with("tangent_"), "{key:?}");
    // The server's own file beside the database is read: a key it cannot use says so.
    std::fs::write(dir.join("instance.env"), "TANGENT_TRUSTED_PROXIES=not an address\n").unwrap();
    assert!(!run(&["api-key"]).status.success());
    std::fs::remove_dir_all(&dir).unwrap();
}
