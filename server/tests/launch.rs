//! Launch a team server (docs/self-hosting.md): the keyless first start, the single-use claim,
//! the tunnel token handed over once, the sign-in relay's round trip, the mail relay's
//! authentication, each hosting target's calls, the tick that finishes a launch, and the six
//! wizard screens. Every outside service is a mock on 127.0.0.1 (Google's OpenID provider,
//! Cloudflare, Google Cloud, Railway, Gmail); time comes from the store's clock.
//!
//! With `TANGENT_LAUNCH_CAPTURE=<dir>`, `wizard_screens` also writes each screen's HTML there
//! for the screenshots in `.dev/launch/`.

use axum::Router;
use axum::body::Bytes;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::IntoResponse;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tangent_server::auth::{AuthConfig, Email, Mailer};
use tangent_server::compat::Config;
use tangent_server::launch::{self, CloudflareSettings, Endpoints, HostConfig, HostSetup, LaunchHost, bootstrap, relay, store as lstore};
use tangent_server::security::oidc::GoogleConfig;
use tangent_server::{Store, router_full, seed};

#[path = "shared/alone.rs"]
mod alone;

const T0: i64 = 1_800_000_000_000;
const TUNNEL_TOKEN: &str = "TUNNEL-RUN-TOKEN-abcdef0123456789";

// ---- the mock of every outside service --------------------------------------------------------------

#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
    auth: String,
    body: String,
}

#[derive(Clone)]
struct Mock {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    /// What Google's token endpoint vouches for next: email, name, nonce, scope.
    google: Arc<Mutex<Value>>,
    custom_active: Arc<AtomicBool>,
    railway_status: Arc<Mutex<String>>,
}

impl Mock {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn calls(&self, prefix: &str) -> Vec<Seen> {
        self.seen().into_iter().filter(|s| s.path.starts_with(prefix)).collect()
    }
}

fn rsa_key() -> ring::signature::RsaKeyPair {
    ring::signature::RsaKeyPair::from_pkcs8(include_bytes!("fixtures/security/oidc-rsa.pk8")).unwrap()
}

fn b64(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}

fn rs256(claims: &Value) -> String {
    let key = rsa_key();
    let head = b64(json!({ "alg": "RS256", "kid": "k1", "typ": "JWT" }).to_string().as_bytes());
    let body = b64(claims.to_string().as_bytes());
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), format!("{head}.{body}").as_bytes(), &mut sig).unwrap();
    format!("{head}.{body}.{}", b64(&sig))
}

async fn answer(State(m): State<Mock>, method: Method, OriginalUri(uri): OriginalUri, headers: HeaderMap, body: Bytes) -> axum::response::Response {
    let path = uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_default();
    let body = String::from_utf8_lossy(&body).into_owned();
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    m.seen.lock().unwrap().push(Seen { method: method.to_string(), path: path.clone(), auth, body: body.clone() });
    let p = path.split('?').next().unwrap_or("").to_string();
    let b = &m.base;
    let ok = |v: Value| (StatusCode::OK, axum::Json(v)).into_response();
    let cf = |v: Value| (StatusCode::OK, axum::Json(json!({ "success": true, "errors": [], "result": v }))).into_response();
    let m_ = method.as_str();
    match (m_, p.as_str()) {
        ("GET", "/.well-known/openid-configuration") => ok(json!({ "issuer": b, "authorization_endpoint": format!("{b}/authorize"), "token_endpoint": format!("{b}/token"), "jwks_uri": format!("{b}/jwks") })),
        ("GET", "/jwks") => {
            let parts = ring::rsa::PublicKeyComponents::<Vec<u8>>::from(rsa_key().public());
            ok(json!({ "keys": [{ "kty": "RSA", "kid": "k1", "alg": "RS256", "n": b64(&parts.n), "e": b64(&parts.e) }] }))
        }
        ("POST", "/token") => {
            let form: HashMap<String, String> = serde_urlencoded::from_str(&body).unwrap_or_default();
            if form.get("grant_type").map(String::as_str) == Some("refresh_token") {
                return ok(json!({ "access_token": "google-at-refreshed", "expires_in": 3600 }));
            }
            let g = m.google.lock().unwrap().clone();
            let now = T0 / 1000;
            let claims = json!({ "iss": b, "aud": form.get("client_id"), "sub": format!("g-{}", g["email"].as_str().unwrap_or("")), "email": g["email"], "email_verified": true, "name": g["name"], "nonce": g["nonce"], "iat": now, "exp": now + 3600 });
            ok(json!({ "access_token": "google-at", "refresh_token": "google-rt", "expires_in": 3600, "scope": g["scope"].as_str().unwrap_or("openid email profile"), "id_token": rs256(&claims) }))
        }
        // Cloudflare
        ("GET", p) if p.ends_with("/cfd_tunnel") => cf(json!([])),
        ("POST", p) if p.ends_with("/cfd_tunnel") => cf(json!({ "id": "tun-1" })),
        ("PUT", p) if p.ends_with("/configurations") => cf(json!({})),
        ("GET", p) if p.ends_with("/cfd_tunnel/tun-1/token") => cf(json!(TUNNEL_TOKEN)),
        ("GET", p) if p.ends_with("/dns_records") => cf(json!([])),
        ("POST", p) if p.ends_with("/dns_records") => cf(json!({ "id": "rec-1" })),
        ("GET", p) if p.ends_with("/custom_hostnames") => cf(json!([])),
        ("POST", p) if p.ends_with("/custom_hostnames") => cf(json!({ "id": "ch-1" })),
        ("GET", p) if p.ends_with("/custom_hostnames/ch-1") => {
            let on = if m.custom_active.load(Ordering::SeqCst) { "active" } else { "pending" };
            cf(json!({ "status": on, "ssl": { "status": on } }))
        }
        // Google Cloud
        ("GET", "/billing/billingAccounts") => ok(json!({ "billingAccounts": [{ "name": "billingAccounts/closed", "open": false }, { "name": "billingAccounts/0X-1", "open": true }] })),
        ("POST", "/projects/projects") => ok(json!({ "name": "operations/cp.1", "done": false })),
        ("GET", "/projects/operations/cp.1") => ok(json!({ "name": "operations/cp.1", "done": true, "response": {} })),
        ("PUT", p) if p.starts_with("/billing/projects/") => ok(json!({ "billingEnabled": true })),
        ("POST", p) if p.ends_with("compute.googleapis.com:enable") => ok(json!({ "name": "operations/acf.1", "done": true })),
        ("GET", p) if p.ends_with("/global/networks/default") => (StatusCode::NOT_FOUND, axum::Json(json!({ "error": { "code": 404, "message": "not found" } }))).into_response(),
        ("POST", p) if p.starts_with("/compute/") && p.ends_with("/instances") => ok(json!({ "status": "RUNNING", "selfLink": format!("{b}/compute/ops/instance") })),
        ("GET", "/compute/ops/instance") => ok(json!({ "status": "DONE" })),
        ("POST", p) if p.starts_with("/compute/") => ok(json!({ "status": "DONE", "selfLink": format!("{b}/compute/ops/x") })),
        ("GET", p) if p.ends_with("/instances/tangent") => ok(json!({ "status": "RUNNING" })),
        // Railway
        ("POST", "/railway/oauth/token") => ok(json!({ "access_token": "rw-token", "token_type": "Bearer" })),
        ("GET", "/railway/oauth/me") => ok(json!({ "email": "sam@northwind.dev", "name": "Sam" })),
        ("POST", "/railway/graphql") => {
            let q: Value = serde_json::from_str(&body).unwrap_or_default();
            let query = q["query"].as_str().unwrap_or("");
            let data = if query.contains("me {") {
                json!({ "me": { "workspaces": [{ "id": "ws-1", "name": "Northwind" }] } })
            } else if query.contains("projectCreate") {
                json!({ "projectCreate": { "id": "p-1", "environments": { "edges": [{ "node": { "id": "e-1", "name": "production" } }] } } })
            } else if query.contains("serviceCreate") {
                json!({ "serviceCreate": { "id": "s-1" } })
            } else if query.contains("volumeCreate") {
                json!({ "volumeCreate": { "id": "v-1" } })
            } else if query.contains("serviceInstanceDeployV2") {
                json!({ "serviceInstanceDeployV2": "d-1" })
            } else if query.contains("serviceInstance(") {
                json!({ "serviceInstance": { "latestDeployment": { "id": "d-1", "status": m.railway_status.lock().unwrap().clone() } } })
            } else {
                json!({ "ok": true })
            };
            ok(json!({ "data": data }))
        }
        ("POST", "/gmail/users/me/messages/send") => ok(json!({ "id": "m-1" })),
        _ => (StatusCode::NOT_FOUND, axum::Json(json!({ "error": "no mock for this" }))).into_response(),
    }
}

async fn mock() -> Mock {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let m = Mock { base, seen: Default::default(), google: Arc::new(Mutex::new(json!({}))), custom_active: Arc::new(AtomicBool::new(false)), railway_status: Arc::new(Mutex::new("BUILDING".into())) };
    let app = Router::new().fallback(answer).with_state(m.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    m
}

// ---- servers on real sockets ---------------------------------------------------------------------------

async fn serve(listener: tokio::net::TcpListener, app: Router) {
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
}

struct Host {
    url: String,
    store: Arc<Store>,
    sent: Arc<Mutex<Vec<Email>>>,
    healthy: Arc<AtomicBool>,
    setup: HostSetup,
    mock: Mock,
}

impl Host {
    fn lh(&self) -> LaunchHost {
        LaunchHost::new(self.store.clone(), self.setup.clone())
    }

    fn launch(&self, id: &str) -> lstore::Launch {
        self.store.with_conn(|c| lstore::read(c, id)).unwrap().unwrap()
    }
}

async fn launch_host(m: &Mock) -> Host {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    store.set_allow_private_outbound(true);
    let store = Arc::new(store);
    let (mailer, sent) = Mailer::capture();
    let config = HostConfig {
        public_url: url.clone(),
        cloudflare: Some(CloudflareSettings { token: "cf-operator-token".into(), account_id: "A1".into(), zone_id: "Z1".into() }),
        shared_domain: "example.com".into(),
        suffix: "-tangent".into(),
        google: Some(GoogleConfig::new("launch-client", "launch-secret", &m.base)),
        image: "ghcr.io/example/tangent-server:test".into(),
        aws_template_url: Some("https://s3.example.com/tangent/aws-template.yaml".into()),
        railway: Some(("rw-client".into(), "rw-secret".into())),
        endpoints: Endpoints::mock(&m.base),
    };
    let healthy = Arc::new(AtomicBool::new(false));
    let mut setup = HostSetup::new(config, mailer, relay::Keys::generate());
    let h = healthy.clone();
    setup.probe = Arc::new(move |_url| {
        let h = h.clone();
        Box::pin(async move { h.load(Ordering::SeqCst) })
    });
    setup.sleep = Arc::new(|_| Box::pin(async {}));
    setup.suffix = Arc::new(|| "abc123".to_string());
    let auth = AuthConfig::new(Some(url.clone()), url.clone(), Mailer::None).with_launch(setup.clone());
    serve(listener, router_full(store.clone(), Config::new(&url), auth)).await;
    Host { url, store, sent, healthy, setup, mock: m.clone() }
}

/// A browser: no redirects followed, cookies kept by name.
struct Browser {
    client: reqwest::Client,
    cookies: Mutex<BTreeMap<String, String>>,
}

struct Page {
    status: u16,
    location: String,
    body: String,
}

impl Browser {
    fn new() -> Self {
        Browser { client: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(std::time::Duration::from_secs(30)).build().unwrap(), cookies: Default::default() }
    }

    fn cookie_header(&self) -> String {
        self.cookies.lock().unwrap().iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Page {
        let res = req.header("cookie", self.cookie_header()).send().await.unwrap();
        for c in res.headers().get_all("set-cookie") {
            let pair = c.to_str().unwrap().split(';').next().unwrap().to_string();
            if let Some((k, v)) = pair.split_once('=') {
                if v.is_empty() {
                    self.cookies.lock().unwrap().remove(k);
                } else {
                    self.cookies.lock().unwrap().insert(k.into(), v.into());
                }
            }
        }
        let status = res.status().as_u16();
        let location = res.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        Page { status, location, body: res.text().await.unwrap() }
    }

    async fn get(&self, url: &str) -> Page {
        self.send(self.client.get(url)).await
    }

    async fn post(&self, url: &str, form: &[(&str, &str)]) -> Page {
        self.send(self.client.post(url).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(form).unwrap())).await
    }
}

fn query(url: &str) -> HashMap<String, String> {
    serde_urlencoded::from_str(url.split_once('?').map(|x| x.1).unwrap_or("")).unwrap()
}

fn csrf(html: &str) -> String {
    let at = html.find("name=\"csrf\" value=\"").expect("a form with a csrf token") + "name=\"csrf\" value=\"".len();
    html[at..at + 64].to_string()
}

/// Google's side of a sign-in that went to the mock's consent screen: the redirect back.
async fn google_says(b: &Browser, m: &Mock, to_google: &str, email: &str, name: &str, scope: &str) -> Page {
    assert!(to_google.starts_with(&format!("{}/authorize", m.base)), "to Google: {to_google}");
    let q = query(to_google);
    *m.google.lock().unwrap() = json!({ "email": email, "name": name, "nonce": q["nonce"], "scope": scope });
    let back = format!("{}?{}", q["redirect_uri"], serde_urlencoded::to_string([("code", "google-code"), ("state", q["state"].as_str())]).unwrap());
    b.get(&back).await
}

async fn sign_in(h: &Host, b: &Browser, email: &str, name: &str) {
    let start = b.get(&format!("{}/launch/google/start", h.url)).await;
    assert_eq!(start.status, 303);
    let back = google_says(b, &h.mock, &start.location, email, name, "openid email profile").await;
    assert_eq!((back.status, back.location.as_str()), (303, "/launch"), "{}", back.body);
}

/// Team, then the target: the launch's id.
async fn new_launch(h: &Host, b: &Browser, team: &str, target: &str) -> String {
    let page = b.get(&format!("{}/launch", h.url)).await;
    assert!(page.body.contains("Name your team"));
    let made = b.post(&format!("{}/launch", h.url), &[("csrf", &csrf(&page.body)), ("team_name", team), ("join", "on")]).await;
    assert_eq!(made.status, 303);
    let id = made.location.trim_start_matches("/launch/").trim_end_matches("/host").to_string();
    let host_page = b.get(&format!("{}/launch/{id}/host", h.url)).await;
    let picked = b.post(&format!("{}/launch/{id}/host", h.url), &[("csrf", &csrf(&host_page.body)), ("target", target)]).await;
    assert_eq!(picked.location, format!("/launch/{id}/host"));
    id
}

async fn launch_now(h: &Host, b: &Browser, id: &str, extra: &[(&str, &str)]) -> Page {
    let page = b.get(&format!("{}/launch/{id}/signin", h.url)).await;
    let token = csrf(&page.body);
    let mut form = vec![("csrf", token.as_str()), ("google", "on"), ("email", "on"), ("invites", "us")];
    form.extend_from_slice(extra);
    b.post(&format!("{}/launch/{id}/start", h.url), &form).await
}

async fn until(mut f: impl FnMut() -> bool) {
    for _ in 0..400 {
        if f() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("timed out waiting");
}

fn code_of(action: &Value) -> String {
    let command = action["command"].as_str().expect("an installer command");
    command.rsplit(' ').next().unwrap().to_string()
}

trait JsonBody {
    fn json_body(self, v: &Value) -> Self;
}

impl JsonBody for reqwest::RequestBuilder {
    fn json_body(self, v: &Value) -> Self {
        self.header("content-type", "application/json").body(v.to_string())
    }
}

async fn json_of(res: reqwest::Response) -> Value {
    serde_json::from_str(&res.text().await.unwrap()).unwrap_or(Value::Null)
}

async fn claim(h: &Host, code: &str) -> (u16, Value) {
    let res = reqwest::Client::new().post(format!("{}/api/launch/claim", h.url)).json_body(&json!({ "code": code })).send().await.unwrap();
    (res.status().as_u16(), json_of(res).await)
}

// ---- 1. keyless first start ----------------------------------------------------------------------------

fn inputs(dir: &std::path::Path, env: &[(&str, &str)], sqlcipher: bool) -> bootstrap::Inputs {
    bootstrap::Inputs {
        env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        db: dir.join("tangent.db").to_string_lossy().into_owned(),
        sqlcipher,
        retry: bootstrap::Retry { attempts: 2, wait: std::time::Duration::from_millis(10), allow_private: true },
    }
}

fn tempdir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("tangent-launch-{name}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[tokio::test]
async fn a_first_start_makes_its_own_secrets_and_keeps_them() {
    let dir = tempdir("keyless");
    // Nothing asked: a source checkout sees no file.
    let quiet = bootstrap::run(inputs(&dir, &[], false)).await.unwrap();
    assert!(quiet.vars.is_empty() && !dir.join("instance.env").exists());

    let first = bootstrap::run(inputs(&dir, &[("TANGENT_KEYLESS", "1")], true)).await.unwrap();
    assert_eq!(first.made, vec!["TANGENT_TOKEN", "TANGENT_DB_KEY"]);
    let file = dir.join("instance.env");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let kept = bootstrap::read(&file);
    assert_eq!(kept["TANGENT_TOKEN"], first.vars["TANGENT_TOKEN"]);
    assert!(kept["TANGENT_TOKEN"].starts_with("tangent_") && kept["TANGENT_DB_KEY"].len() >= 40);

    // Read back on the next start, nothing new made.
    let again = bootstrap::run(inputs(&dir, &[("TANGENT_KEYLESS", "1")], true)).await.unwrap();
    assert!(again.made.is_empty());
    assert_eq!(again.vars["TANGENT_TOKEN"], first.vars["TANGENT_TOKEN"]);
    // A value the environment sets wins over the file.
    let pinned = bootstrap::run(inputs(&dir, &[("TANGENT_KEYLESS", "1"), ("TANGENT_TOKEN", "pinned")], true)).await.unwrap();
    assert!(!pinned.vars.contains_key("TANGENT_TOKEN"));

    // A database that exists already gets no new key (it would not open with one), and a build
    // without SQLCipher never gets one.
    let dir2 = tempdir("existing");
    std::fs::write(dir2.join("tangent.db"), b"").unwrap();
    let existing = bootstrap::run(inputs(&dir2, &[("TANGENT_KEYLESS", "1")], true)).await.unwrap();
    assert!(existing.made.is_empty());
    let dir3 = tempdir("plain");
    let plain = bootstrap::run(inputs(&dir3, &[("TANGENT_KEYLESS", "1")], false)).await.unwrap();
    assert_eq!(plain.made, vec!["TANGENT_TOKEN"]);
    // A launch host makes its relay's signing key, a P-256 key that parses.
    let dir4 = tempdir("host");
    let host = bootstrap::run(inputs(&dir4, &[("TANGENT_LAUNCH_HOST", "true")], false)).await.unwrap();
    assert!(relay::Keys::from_pkcs8_b64(&host.vars["TANGENT_LAUNCH_SIGNING_KEY"]).is_some());
    // A value never holds a line break.
    let mut bad = BTreeMap::new();
    bad.insert("A".to_string(), "x\ny".to_string());
    assert!(bootstrap::format(&bad).is_err());
    for d in [dir, dir2, dir3, dir4] {
        let _ = std::fs::remove_dir_all(d);
    }
}

// ---- 2. a launch end to end, with the claim -------------------------------------------------------------

#[tokio::test]
async fn a_launch_runs_from_team_to_ready_and_its_code_is_claimed_once() {
    let m = mock().await;
    let h = launch_host(&m).await;
    let b = Browser::new();
    // Not signed in: the first screen asks for Google.
    assert!(b.get(&format!("{}/launch", h.url)).await.body.contains("Continue with Google"));
    sign_in(&h, &b, "ada@northwind.dev", "Ada Lovelace").await;
    let id = new_launch(&h, &b, "Northwind", "server").await;
    let l = h.launch(&id);
    assert_eq!((l.slug.as_str(), l.join_domain.as_deref(), l.status.as_str()), ("northwind", Some("northwind.dev"), "draft"));

    let started = launch_now(&h, &b, &id, &[]).await;
    assert_eq!(started.location, format!("/launch/{id}"));
    until(|| !h.launch(&id).target_state["action"].is_null()).await;
    let l = h.launch(&id);
    assert_eq!(l.status, "launching");
    // The address first: a remotely managed tunnel, its ingress, and the shared name proxied to it.
    let cf = m.calls("/cf/");
    assert!(cf.iter().all(|s| s.auth == "Bearer cf-operator-token"));
    let made = cf.iter().find(|s| s.method == "POST" && s.path.ends_with("/cfd_tunnel")).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&made.body).unwrap()["config_src"], "cloudflare");
    let ingress: Value = serde_json::from_str(&cf.iter().find(|s| s.path.ends_with("/configurations")).unwrap().body).unwrap();
    assert_eq!(ingress["config"]["ingress"][0], json!({ "hostname": "northwind-tangent.example.com", "service": "http://localhost:7878" }));
    assert_eq!(ingress["config"]["ingress"][1], json!({ "service": "http_status:404" }));
    let dns: Value = serde_json::from_str(&cf.iter().find(|s| s.method == "POST" && s.path.ends_with("/dns_records")).unwrap().body).unwrap();
    assert_eq!((dns["type"].as_str(), dns["content"].as_str(), dns["proxied"].as_bool()), (Some("CNAME"), Some("tun-1.cfargotunnel.com"), Some(true)));
    // The tunnel token was not read yet: only the claim reads it.
    assert!(!cf.iter().any(|s| s.path.ends_with("/token")));

    // Launching shows the one line to run, with the code in it.
    let launching = b.get(&format!("{}/launch/{id}", h.url)).await;
    assert!(launching.body.contains("Launching Northwind") && launching.body.contains("Run this on the server:") && launching.body.contains("Email me instead"));
    let code = code_of(&l.target_state["action"]);
    assert!(launching.body.contains(&format!("{}/launch/run.sh | sh -s -- northwind {code}", h.url)));
    let ps = b.get(&format!("{}/launch/{id}?os=windows", h.url)).await;
    assert!(ps.body.contains("$env:TANGENT_NAME=&#39;northwind&#39;"));

    // The claim: once, with everything the server needs.
    let (status, answer) = claim(&h, &code).await;
    assert_eq!(status, 200, "{answer}");
    let env = &answer["env"];
    assert_eq!(env["TANGENT_PUBLIC_URL"], "https://northwind-tangent.example.com");
    assert_eq!((env["TANGENT_SERVER_NAME"].as_str(), env["TANGENT_ADMIN_EMAIL"].as_str(), env["TANGENT_ADMIN"].as_str()), (Some("Northwind"), Some("ada@northwind.dev"), Some("Ada Lovelace")));
    assert_eq!(env["TANGENT_TUNNEL_TOKEN"], TUNNEL_TOKEN);
    assert_eq!(env["TANGENT_GOOGLE_ISSUER"], format!("{}/launch/oidc", h.url));
    assert_eq!(env["TANGENT_GOOGLE_CLIENT_ID"], env["TANGENT_LAUNCH_RELAY_ID"]);
    assert_eq!((env["TANGENT_MAIL_RELAY"].as_str(), env["TANGENT_LAUNCH_JOIN_DOMAIN"].as_str(), env["TANGENT_LAUNCH_METHODS"].as_str()), (Some("launch"), Some("northwind.dev"), Some("google,email")));
    let secret = env["TANGENT_LAUNCH_RELAY_SECRET"].as_str().unwrap().to_string();
    // Single use: the same code again is refused, and so is any other.
    assert_eq!(claim(&h, &code).await.0, 410);
    assert_eq!(claim(&h, "0123456789abcdefghij").await.0, 410);
    assert_eq!(claim(&h, "short").await.0, 400);

    // The secrets were handed over in that one answer: not kept in the clear, not on any page,
    // not in the audit log.
    let l = h.launch(&id);
    assert!(l.code_hash.is_none() && l.pending_code.is_none() && l.claimed_ms.is_some());
    let dump: String = h.store.with_conn(|c| {
        let mut out = String::new();
        for table in ["launches", "audit_events", "launch_people", "settings"] {
            if let Ok(mut st) = c.prepare(&format!("SELECT * FROM {table}")) {
                let n = st.column_count();
                let rows = st.query_map([], |r| Ok((0..n).map(|i| r.get::<_, rusqlite::types::Value>(i).map(|v| format!("{v:?}")).unwrap_or_default()).collect::<Vec<_>>().join("|"))).unwrap();
                for row in rows {
                    out.push_str(&row.unwrap());
                }
            }
        }
        out
    });
    assert!(!dump.contains(TUNNEL_TOKEN) && !dump.contains(&secret), "a secret was stored in the clear");
    let page = b.get(&format!("{}/launch/{id}", h.url)).await;
    assert!(!page.body.contains(TUNNEL_TOKEN) && !page.body.contains(&secret) && !page.body.contains(&code));
    let kinds: Vec<String> = h.store.with_conn(|c| c.prepare("SELECT type FROM audit_events ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect());
    assert_eq!(kinds, vec!["launch.created", "launch.started", "launch.claimed"]);

    // Ready once the address answers; then "Email me instead" sends the notice.
    let page = b.get(&format!("{}/launch/{id}", h.url)).await;
    let notify = b.post(&format!("{}/launch/{id}/notify", h.url), &[("csrf", &csrf(&page.body))]).await;
    assert_eq!(notify.status, 303);
    assert!(b.get(&format!("{}/launch/{id}", h.url)).await.body.contains("We'll email ada@northwind.dev"));
    launch::orchestrator::tick(&h.lh()).await;
    assert_eq!(h.launch(&id).status, "launching", "not ready before it answers");
    h.healthy.store(true, Ordering::SeqCst);
    launch::orchestrator::tick(&h.lh()).await;
    let l = h.launch(&id);
    assert_eq!((l.status.as_str(), l.ready_ms), ("ready", Some(T0)));
    assert!(l.steps.iter().all(|s| s.state == "done"), "{:?}", l.steps);
    let sent = h.sent.lock().unwrap().clone();
    assert_eq!((sent.len(), sent[0].to.as_str(), sent[0].subject.as_str()), (1, "ada@northwind.dev", "Northwind is ready"));
    let ready = b.get(&format!("{}/launch/{id}", h.url)).await;
    assert!(ready.body.contains("Northwind is ready") && ready.body.contains("tangent://connect?server=https%3A%2F%2Fnorthwind-tangent.example.com&amp;signin=google"));
    assert!(ready.body.contains(&format!("https://northwind-tangent.example.com/join/{}", l.join_code.unwrap())));

    // Someone else's session sees no launch of Ada's.
    let eve = Browser::new();
    sign_in(&h, &eve, "eve@elsewhere.dev", "Eve").await;
    assert_eq!(eve.get(&format!("{}/launch/{id}", h.url)).await.status, 404);
    // A form without the session's token changes nothing.
    assert_eq!(b.post(&format!("{}/launch/{id}/notify", h.url), &[("csrf", "forged")]).await.status, 303);
}

#[tokio::test]
async fn an_unclaimed_launch_stops_after_the_timeout() {
    let m = mock().await;
    let h = launch_host(&m).await;
    let b = Browser::new();
    sign_in(&h, &b, "ada@northwind.dev", "Ada").await;
    let id = new_launch(&h, &b, "Late Team", "computer").await;
    launch_now(&h, &b, &id, &[]).await;
    until(|| h.launch(&id).status == "launching" && !h.launch(&id).target_state["action"].is_null()).await;
    let code = code_of(&h.launch(&id).target_state["action"]);
    h.store.set_now(Some(T0 + launch::orchestrator::CLAIM_TIMEOUT_MS + 1));
    launch::orchestrator::tick(&h.lh()).await;
    let l = h.launch(&id);
    assert_eq!(l.status, "failed");
    assert!(l.error.unwrap().contains("didn't start in time"));
    // Its code stops working.
    assert_eq!(claim(&h, &code).await.0, 410);
    let page = b.get(&format!("{}/launch/{id}", h.url)).await;
    assert!(page.body.contains("Late Team didn&#39;t launch") && page.body.contains("Try again"));
}

// ---- 3. the team server's side: claim at start, apply, relay sign-in and mail -----------------------------

async fn launched(m: &Mock) -> (Host, Browser, String, BTreeMap<String, String>) {
    let h = launch_host(m).await;
    let b = Browser::new();
    sign_in(&h, &b, "ada@northwind.dev", "Ada Lovelace").await;
    let id = new_launch(&h, &b, "Northwind", "computer").await;
    launch_now(&h, &b, &id, &[]).await;
    until(|| !h.launch(&id).target_state["action"].is_null()).await;
    let code = code_of(&h.launch(&id).target_state["action"]);
    // The team server's first start claims the code over HTTP, as the binary does.
    let dir = tempdir("team");
    let out = bootstrap::run(inputs(&dir, &[("TANGENT_LAUNCH_URL", &h.url), ("TANGENT_LAUNCH_CODE", &code)], false)).await.unwrap();
    assert!(out.claimed);
    let kept = bootstrap::read(&dir.join("instance.env"));
    assert_eq!(kept["TANGENT_TUNNEL_TOKEN"], TUNNEL_TOKEN);
    assert!(kept.contains_key("TANGENT_LAUNCH_CLAIMED") && kept.contains_key("TANGENT_TOKEN"));
    // A restart reads the file and never asks the launch host again (the code is spent).
    let again = bootstrap::run(inputs(&dir, &[("TANGENT_LAUNCH_URL", &h.url), ("TANGENT_LAUNCH_CODE", &code)], false)).await.unwrap();
    assert!(!again.claimed && again.vars["TANGENT_TUNNEL_TOKEN"] == TUNNEL_TOKEN);
    // Another server with the same code is refused, not retried.
    let other = tempdir("other");
    let refused = bootstrap::run(inputs(&other, &[("TANGENT_LAUNCH_URL", &h.url), ("TANGENT_LAUNCH_CODE", &code)], false)).await.unwrap_err();
    assert!(refused.to_string().contains("refused this launch code"), "{refused}");
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(other);
    (h, b, id, out.vars)
}

#[tokio::test]
async fn a_team_server_signs_in_through_the_launch_host_and_keeps_its_own_accounts() {
    let m = mock().await;
    let (h, _, id, vars) = launched(&m).await;
    // The team server, configured from its claim: Google sign-in points at the relay.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let team_url = format!("http://{}", listener.local_addr().unwrap());
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    store.set_allow_private_outbound(true);
    let admin = store.create_user("Ada Lovelace", Some("ada@northwind.dev"), "#6E79D6").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    seed::create_team(&store, &admin, "NOR", "Northwind", "#6E79D6").unwrap();
    let claimed = launch::team::Claimed { launch_id: Some(id.clone()), join_domain: vars.get("TANGENT_LAUNCH_JOIN_DOMAIN").cloned(), join_code: vars.get("TANGENT_LAUNCH_JOIN_CODE").cloned(), methods: vars.get("TANGENT_LAUNCH_METHODS").cloned() };
    assert!(launch::team::apply(&store, &claimed).unwrap());
    assert!(!launch::team::apply(&store, &claimed).unwrap(), "applied once");
    let store = Arc::new(store);
    let mut auth = AuthConfig::new(Some(team_url.clone()), team_url.clone(), Mailer::None);
    auth.google = Some(GoogleConfig::new(&vars["TANGENT_GOOGLE_CLIENT_ID"], &vars["TANGENT_GOOGLE_CLIENT_SECRET"], &vars["TANGENT_GOOGLE_ISSUER"]));
    serve(listener, router_full(store.clone(), Config::new(&team_url), auth)).await;
    // In the test the team server answers on 127.0.0.1, so the launch's addresses point there.
    let team_host = team_url.trim_start_matches("http://").to_string();
    h.store.with_conn(|c| c.execute("UPDATE launches SET address = ?1 WHERE id = ?2", rusqlite::params![json!({ "kind": "custom", "hostname": team_host }).to_string(), id])).unwrap();
    // The team answers on loopback over http here, which the relay allows for loopback only.
    let redirect = format!("{team_url}/auth/google/callback");

    let people = Browser::new();
    let start = people.get(&format!("{team_url}/auth/google/start")).await;
    assert_eq!(start.status, 303);
    assert!(start.location.starts_with(&format!("{}/launch/oidc/authorize?", h.url)), "{}", start.location);
    let q = query(&start.location);
    assert_eq!((q["client_id"].as_str(), q["code_challenge_method"].as_str(), q["redirect_uri"].as_str()), (vars["TANGENT_GOOGLE_CLIENT_ID"].as_str(), "S256", redirect.as_str()));
    // A redirect to somewhere the team doesn't answer is refused before anything else.
    let mut wrong = q.clone();
    wrong.insert("redirect_uri".into(), "https://evil.example/auth/google/callback".into());
    assert_eq!(people.get(&format!("{}/launch/oidc/authorize?{}", h.url, serde_urlencoded::to_string(&wrong).unwrap())).await.status, 400);
    // To the launch host's own Google sign-in, then back with a code for the team server.
    let to_google = people.get(&format!("{}/launch/oidc/authorize?{}", h.url, serde_urlencoded::to_string(&q).unwrap())).await;
    assert_eq!(to_google.status, 303);
    assert_eq!(query(&to_google.location)["client_id"], "launch-client");
    let back = google_says(&people, &m, &to_google.location, "ada@northwind.dev", "Ada Lovelace", "openid email profile").await;
    assert_eq!(back.status, 303);
    assert!(back.location.starts_with(&redirect), "{}", back.location);
    let rq = query(&back.location);
    assert_eq!((rq["state"].as_str(), rq["iss"].as_str()), (q["state"].as_str(), format!("{}/launch/oidc", h.url).as_str()));
    // The team server trades the code at the relay (client secret, PKCE), checks the ES256 ID
    // token, and signs in its own account.
    let done = people.get(&format!("{team_url}/auth/google/callback?{}", serde_urlencoded::to_string([("code", rq["code"].as_str()), ("state", rq["state"].as_str())]).unwrap())).await;
    assert_eq!(done.status, 200, "{}", done.body);
    assert!(done.body.contains("Signed in with Google as <strong>ada@northwind.dev</strong>"));
    // The code works once.
    let form = [("grant_type", "authorization_code"), ("code", rq["code"].as_str()), ("client_id", vars["TANGENT_GOOGLE_CLIENT_ID"].as_str()), ("client_secret", vars["TANGENT_GOOGLE_CLIENT_SECRET"].as_str())];
    let replay = reqwest::Client::new().post(format!("{}/launch/oidc/token", h.url)).form(&form).send().await.unwrap();
    assert_eq!(replay.status().as_u16(), 400);
    // A wrong client secret is refused at the token endpoint.
    let bad = reqwest::Client::new().post(format!("{}/launch/oidc/token", h.url)).form(&[("grant_type", "authorization_code"), ("code", "x"), ("client_id", vars["TANGENT_GOOGLE_CLIENT_ID"].as_str()), ("client_secret", "nope")]).send().await.unwrap();
    assert_eq!(bad.status().as_u16(), 401);
    let audit: Vec<String> = h.store.with_conn(|c| c.prepare("SELECT type FROM audit_events").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect());
    assert!(audit.contains(&"launch.relay_signin".to_string()));

    // Someone at the approved domain with no account joins as a member through the same relay;
    // someone elsewhere doesn't get in.
    for (email, joins) in [("grace@northwind.dev", true), ("mallory@elsewhere.dev", false)] {
        let p = Browser::new();
        let s = p.get(&format!("{team_url}/auth/google/start")).await;
        let q = query(&s.location);
        let g = p.get(&format!("{}/launch/oidc/authorize?{}", h.url, serde_urlencoded::to_string(&q).unwrap())).await;
        let back = google_says(&p, &m, &g.location, email, "Someone", "openid email profile").await;
        let rq = query(&back.location);
        let done = p.get(&format!("{team_url}/auth/google/callback?{}", serde_urlencoded::to_string([("code", rq["code"].as_str()), ("state", rq["state"].as_str())]).unwrap())).await;
        assert_eq!(done.status == 200, joins, "{email}: {}", done.body);
    }
    assert!(store.user_by_email("grace@northwind.dev").is_some() && store.user_by_email("mallory@elsewhere.dev").is_none());
    // The claim's workspace settings: the approved domain and the invite link.
    let domains = store.with_conn(tangent_server::workspace::approved_domains).unwrap();
    assert_eq!(domains, vec!["northwind.dev"]);
}

#[tokio::test]
async fn the_mail_relay_takes_mail_only_from_its_team_servers() {
    if alone::again(module_path!(), "the_mail_relay_takes_mail_only_from_its_team_servers") {
        return;
    }
    let m = mock().await;
    let (h, _, id, vars) = launched(&m).await;
    let url = format!("{}/api/launch/relay/mail", h.url);
    let mail = json!({ "to": "grace@northwind.dev", "subject": "Join Northwind on Tangent", "text": "Your code is 123456" });
    let c = reqwest::Client::new();
    let (rid, secret) = (vars["TANGENT_LAUNCH_RELAY_ID"].as_str(), vars["TANGENT_LAUNCH_RELAY_SECRET"].as_str());
    for (user, pass) in [(rid, "wrong"), ("tangent-launch-unknown", secret), ("someone", "else")] {
        let r = c.post(&url).basic_auth(user, Some(pass)).json_body(&mail).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 401, "{user}");
    }
    assert_eq!(c.post(&url).json_body(&mail).send().await.unwrap().status().as_u16(), 401);
    let bad = c.post(&url).basic_auth(rid, Some(secret)).json_body(&json!({ "to": "not an address", "subject": "x", "text": "y" })).send().await.unwrap();
    assert_eq!(bad.status().as_u16(), 400);
    assert!(h.sent.lock().unwrap().is_empty(), "nothing sent for a refused request");

    // The team server's own mailer sends through the relay.
    // SAFETY: this test has a process of its own.
    unsafe { std::env::set_var("TANGENT_ALLOW_PRIVATE_OUTBOUND", "1") };
    let relay = Mailer::Relay { url: h.url.clone(), client_id: rid.into(), secret: secret.into() };
    assert_eq!(relay.kind(), "launch_relay");
    relay.send(&Email { to: "grace@northwind.dev".into(), subject: "Join Northwind on Tangent".into(), body: "Your code is 123456".into() }).await.unwrap();
    let sent = h.sent.lock().unwrap().clone();
    assert_eq!((sent.len(), sent[0].to.as_str(), sent[0].body.as_str()), (1, "grace@northwind.dev", "Your code is 123456"));
    let wrong = Mailer::Relay { url: h.url.clone(), client_id: rid.into(), secret: "stale".into() };
    let err = wrong.send(&sent[0]).await.unwrap_err();
    assert!(err.contains("HTTP 401") && !err.contains("stale"), "{err}");

    // "From your Google": the admin's Gmail grant sends it instead.
    h.store.with_conn(|c| c.execute("UPDATE launches SET invites = 'google' WHERE id = ?1", [&id])).unwrap();
    let lh = h.lh();
    launch::google::remember(&lh, "ada@northwind.dev", "Ada", &launch::google::Tokens { claims: json!({}), access_token: Some("gmail-at".into()), refresh_token: Some("gmail-rt".into()), expires_in: Some(3600), scope: Some(launch::google::GMAIL_SCOPE.into()) }).unwrap();
    let r = c.post(&url).basic_auth(rid, Some(secret)).json_body(&mail).send().await.unwrap();
    assert_eq!(json_of(r).await["sent"], "gmail");
    let gmail = m.calls("/gmail/");
    assert_eq!((gmail.len(), gmail[0].auth.as_str()), (1, "Bearer gmail-at"));
    let raw = serde_json::from_str::<Value>(&gmail[0].body).unwrap()["raw"].as_str().unwrap().to_string();
    let message = String::from_utf8(URL_SAFE_NO_PAD.decode(raw).unwrap()).unwrap();
    assert!(message.contains("To: grace@northwind.dev") && message.contains("Reply-To: ada@northwind.dev"));
}

// ---- 4. each target's calls ---------------------------------------------------------------------------

#[tokio::test]
async fn google_cloud_makes_a_project_a_disk_and_a_machine_with_the_persons_grant() {
    let m = mock().await;
    let h = launch_host(&m).await;
    let b = Browser::new();
    sign_in(&h, &b, "ada@northwind.dev", "Ada").await;
    let id = new_launch(&h, &b, "Northwind", "gcp").await;
    // Picking Google Cloud asks for the cloud grant before Continue.
    let page = b.get(&format!("{}/launch/{id}/host", h.url)).await;
    assert!(page.body.contains("Sign in to Google Cloud") && page.body.contains("Continue</button>") && page.body.contains(" disabled>Continue"));
    let to_google = b.get(&format!("{}/launch/{id}/connect", h.url)).await;
    let q = query(&to_google.location);
    assert!(q["scope"].contains("cloud-platform") && q["access_type"] == "offline");
    let back = google_says(&b, &m, &to_google.location, "billing@northwind.dev", "Ada", "openid email https://www.googleapis.com/auth/cloud-platform").await;
    assert_eq!(back.location, format!("/launch/{id}/host"));
    let page = b.get(&format!("{}/launch/{id}/host", h.url)).await;
    assert!(page.body.contains("billing@northwind.dev") && !page.body.contains(" disabled>Continue"));
    let region = b.post(&format!("{}/launch/{id}/host", h.url), &[("csrf", &csrf(&page.body)), ("region", "europe-west3")]).await;
    assert_eq!(region.status, 303);

    launch_now(&h, &b, &id, &[]).await;
    until(|| h.launch(&id).target_state["instance"] == "tangent").await;
    let calls: Vec<Seen> = m.seen().into_iter().filter(|s| ["/billing", "/projects", "/services", "/compute"].iter().any(|p| s.path.starts_with(p))).collect();
    assert!(calls.iter().all(|s| s.auth == "Bearer google-at"), "every call carries the person's own token");
    let shape: Vec<String> = calls.iter().map(|s| format!("{} {}", s.method, s.path.split('?').next().unwrap())).collect();
    let pid = "tangent-northwind-abc123";
    assert_eq!(
        shape,
        vec![
            "GET /billing/billingAccounts".to_string(),
            "POST /projects/projects".into(),
            "GET /projects/operations/cp.1".into(),
            format!("PUT /billing/projects/{pid}/billingInfo"),
            format!("POST /services/projects/{pid}/services/compute.googleapis.com:enable"),
            format!("GET /compute/projects/{pid}/global/networks/default"),
            format!("POST /compute/projects/{pid}/global/networks"),
            format!("POST /compute/projects/{pid}/regions/europe-west3/resourcePolicies"),
            format!("POST /compute/projects/{pid}/zones/europe-west3-a/disks"),
            format!("POST /compute/projects/{pid}/zones/europe-west3-a/instances"),
            "GET /compute/ops/instance".into(),
        ]
    );
    let body = |i: usize| serde_json::from_str::<Value>(&calls[i].body).unwrap();
    assert_eq!(body(1)["projectId"], pid);
    assert_eq!(body(3)["billingAccountName"], "billingAccounts/0X-1");
    assert_eq!(body(7)["snapshotSchedulePolicy"]["retentionPolicy"]["maxRetentionDays"], 7);
    assert_eq!((body(8)["name"].as_str(), body(8)["sizeGb"].as_str()), (Some("tangent-data"), Some("10")));
    let vm = body(9);
    assert_eq!(vm["machineType"], "zones/europe-west3-a/machineTypes/e2-small");
    assert_eq!(vm["disks"][0]["initializeParams"]["sourceImage"], "projects/cos-cloud/global/images/family/cos-stable");
    assert_eq!(vm["disks"][1]["autoDelete"], false);
    let script = vm["metadata"]["items"][0]["value"].as_str().unwrap();
    let code = launch::orchestrator::open(&h.lh(), &id, h.launch(&id).pending_code.as_deref().unwrap()).unwrap();
    assert!(script.contains(&format!("-e TANGENT_LAUNCH_URL='{}'", h.url)) && script.contains(&format!("-e TANGENT_LAUNCH_CODE='{code}'")) && script.contains("ghcr.io/example/tangent-server:test"));
    assert!(script.contains("chown 10001:10001") && script.contains("tangent-update.timer"));
    let l = h.launch(&id);
    assert_eq!(l.steps.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["server", "backups", "address", "signin", "admin"]);
    assert!(b.get(&format!("{}/launch/{id}", h.url)).await.body.contains("Server in your Google Cloud"));
    // The machine is watched while the claim is awaited: running is fine.
    launch::orchestrator::tick(&h.lh()).await;
    assert_eq!(h.launch(&id).status, "launching");
}

#[tokio::test]
async fn aws_hands_over_a_quick_create_link() {
    let m = mock().await;
    let h = launch_host(&m).await;
    let b = Browser::new();
    sign_in(&h, &b, "ada@northwind.dev", "Ada").await;
    let id = new_launch(&h, &b, "Northwind", "aws").await;
    launch_now(&h, &b, &id, &[]).await;
    until(|| !h.launch(&id).target_state["action"].is_null()).await;
    let action = h.launch(&id).target_state["action"].clone();
    assert_eq!((action["kind"].as_str(), action["label"].as_str()), (Some("link"), Some("Open the AWS console")));
    let url = action["url"].as_str().unwrap();
    assert!(url.starts_with("https://us-east-1.console.aws.amazon.com/cloudformation/home?region=us-east-1#/stacks/create/review?templateURL=https%3A%2F%2Fs3.example.com%2Ftangent%2Faws-template.yaml&stackName=tangent-northwind&param_LaunchUrl="), "{url}");
    assert!(url.contains("&param_LaunchCode=") && url.contains("&param_Image=ghcr.io%2Fexample%2Ftangent-server%3Atest"));
    // The template it opens is served for the operator to upload.
    let t = reqwest::get(format!("{}/launch/aws-template.yaml", h.url)).await.unwrap().text().await.unwrap();
    assert!(t.contains("AWSTemplateFormatVersion") && t.contains("TANGENT_LAUNCH_CODE") && t.contains("-v /var/lib/tangent:/data") && !t.to_lowercase().contains("doop"));
}

#[tokio::test]
async fn railway_signs_in_and_makes_a_project_with_a_volume() {
    let m = mock().await;
    let h = launch_host(&m).await;
    let b = Browser::new();
    sign_in(&h, &b, "ada@northwind.dev", "Ada").await;
    let id = new_launch(&h, &b, "Northwind", "railway").await;
    let to_railway = b.get(&format!("{}/launch/{id}/connect", h.url)).await;
    assert!(to_railway.location.starts_with(&format!("{}/railway/oauth/auth?", m.base)));
    let q = query(&to_railway.location);
    assert_eq!((q["code_challenge_method"].as_str(), q["prompt"].as_str()), ("S256", "consent"));
    let back = b.get(&format!("{}/launch/railway/callback?{}", h.url, serde_urlencoded::to_string([("code", "rw-code"), ("state", q["state"].as_str())]).unwrap())).await;
    assert_eq!(back.location, format!("/launch/{id}/host"));
    let token_call = m.calls("/railway/oauth/token").pop().unwrap();
    assert_eq!(token_call.auth, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("rw-client:rw-secret")));
    assert!(token_call.body.contains("code_verifier="));
    let l = h.launch(&id);
    assert_eq!(l.target_account.as_deref(), Some("sam@northwind.dev"));
    assert!(l.target_token.as_deref().is_some_and(|t| t.starts_with("v1:")), "the token is sealed");

    launch_now(&h, &b, &id, &[]).await;
    until(|| h.launch(&id).target_state["deployment_id"] == "d-1").await;
    let gql: Vec<Value> = m.calls("/railway/graphql").iter().map(|s| serde_json::from_str(&s.body).unwrap()).collect();
    assert!(m.calls("/railway/graphql").iter().all(|s| s.auth == "Bearer rw-token"));
    let ops: Vec<&str> = gql
        .iter()
        .map(|g| {
            let q = g["query"].as_str().unwrap();
            ["me {", "projectCreate", "serviceCreate", "volumeCreate", "variableCollectionUpsert", "serviceInstanceUpdate", "environmentPatchCommit", "serviceInstanceDeployV2"].into_iter().find(|k| q.contains(k)).unwrap_or("?")
        })
        .collect();
    assert_eq!(ops, vec!["me {", "projectCreate", "serviceCreate", "volumeCreate", "variableCollectionUpsert", "serviceInstanceUpdate", "environmentPatchCommit", "serviceInstanceDeployV2"]);
    assert_eq!(gql[3]["variables"]["input"]["mountPath"], "/data");
    let vars = &gql[4]["variables"]["input"]["variables"];
    assert_eq!(vars["TANGENT_LAUNCH_URL"], h.url);
    assert!(vars["TANGENT_LAUNCH_CODE"].as_str().is_some_and(|c| c.len() >= 16));
    assert_eq!(gql[5]["variables"]["input"]["source"]["image"], "ghcr.io/example/tangent-server:test");
    // A crashed deployment fails the launch with Railway's state, in the person's words.
    *m.railway_status.lock().unwrap() = "CRASHED".into();
    launch::orchestrator::tick(&h.lh()).await;
    let l = h.launch(&id);
    assert_eq!((l.status.as_str(), l.error.as_deref()), ("failed", Some("The server crashed on Railway. Its logs are in the Railway project.")));
}

#[tokio::test]
async fn cloudflare_is_shown_but_not_offered() {
    let m = mock().await;
    let h = launch_host(&m).await;
    let b = Browser::new();
    sign_in(&h, &b, "ada@northwind.dev", "Ada").await;
    let id = new_launch(&h, &b, "Northwind", "cloudflare").await;
    assert!(h.launch(&id).target.is_none(), "picking the faded tile does nothing");
    let page = b.get(&format!("{}/launch/{id}/host", h.url)).await;
    assert!(page.body.contains("value=\"cloudflare\" aria-pressed=\"false\" disabled title=\"Cloudflare&#39;s containers forget their disk\""));
}

#[tokio::test]
async fn a_custom_domain_waits_for_its_cname() {
    let m = mock().await;
    let h = launch_host(&m).await;
    let b = Browser::new();
    sign_in(&h, &b, "ada@northwind.dev", "Ada").await;
    let id = new_launch(&h, &b, "Northwind", "server").await;
    let page = b.get(&format!("{}/launch/{id}/address", h.url)).await;
    assert!(page.body.contains("northwind-tangent.example.com"));
    // The shared domain itself isn't the team's to bring.
    let refused = b.post(&format!("{}/launch/{id}/address", h.url), &[("csrf", &csrf(&page.body)), ("kind", "custom"), ("hostname", "x.example.com")]).await;
    assert!(refused.body.contains("That isn&#39;t a domain the team can point here."));
    let picked = b.post(&format!("{}/launch/{id}/address", h.url), &[("csrf", &csrf(&page.body)), ("kind", "custom"), ("hostname", "Tracker.Northwind.dev")]).await;
    assert_eq!(picked.location, format!("/launch/{id}/address"));
    let page = b.get(&format!("{}/launch/{id}/address", h.url)).await;
    assert!(page.body.contains("tracker  CNAME  northwind-tangent.example.com"));
    let next = b.post(&format!("{}/launch/{id}/address", h.url), &[("csrf", &csrf(&page.body)), ("kind", "custom"), ("hostname", "tracker.northwind.dev")]).await;
    assert_eq!(next.location, format!("/launch/{id}/signin"));
    launch_now(&h, &b, &id, &[]).await;
    until(|| !h.launch(&id).target_state["action"].is_null()).await;
    let made: Value = serde_json::from_str(&m.calls("/cf/zones/Z1/custom_hostnames").into_iter().find(|s| s.method == "POST").unwrap().body).unwrap();
    assert_eq!((made["hostname"].as_str(), made["custom_origin_server"].as_str(), made["ssl"]["method"].as_str()), (Some("tracker.northwind.dev"), Some("northwind-tangent.example.com"), Some("http")));
    let code = code_of(&h.launch(&id).target_state["action"]);
    let (_, answer) = claim(&h, &code).await;
    assert_eq!(answer["env"]["TANGENT_PUBLIC_URL"], "https://tracker.northwind.dev");
    h.healthy.store(true, Ordering::SeqCst);
    launch::orchestrator::tick(&h.lh()).await;
    let l = h.launch(&id);
    assert_eq!(l.status, "launching", "not ready until Cloudflare has seen the CNAME");
    assert_eq!(l.steps.iter().find(|s| s.id == "address").unwrap().detail.as_deref(), Some("waiting for tracker.northwind.dev"));
    m.custom_active.store(true, Ordering::SeqCst);
    launch::orchestrator::tick(&h.lh()).await;
    assert_eq!(h.launch(&id).status, "ready");
}

// ---- 5. the team server's tunnel ------------------------------------------------------------------------

#[test]
fn the_tunnel_token_goes_to_cloudflared_in_its_environment_only() {
    let cmd = launch::team::tunnel_command("cloudflared", TUNNEL_TOKEN);
    let std = cmd.as_std();
    let args: Vec<String> = std.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    assert_eq!(args, vec!["tunnel", "--no-autoupdate", "run"]);
    assert!(!args.iter().any(|a| a.contains(TUNNEL_TOKEN)));
    let env: Vec<(String, String)> = std.get_envs().filter_map(|(k, v)| Some((k.to_string_lossy().into_owned(), v?.to_string_lossy().into_owned()))).collect();
    assert_eq!(env, vec![("TUNNEL_TOKEN".to_string(), TUNNEL_TOKEN.to_string())]);
    assert!(launch::team::worth_logging("2026-12-10T10:00:00Z INF Registered tunnel connection connIndex=0", TUNNEL_TOKEN));
    assert!(!launch::team::worth_logging("2026-12-10T10:00:00Z INF Starting metrics server", TUNNEL_TOKEN));
    assert!(!launch::team::worth_logging(&format!("ERR error with token {TUNNEL_TOKEN}"), TUNNEL_TOKEN));
    assert_eq!(launch::team::team_key("Northwind"), "NOR");
    assert_eq!(launch::team::team_key("42"), "TEAM");
}

#[test]
fn the_installer_takes_only_safe_names_and_codes() {
    assert!(launch::installer::command("https://launch.example", "northwind", "abc_DEF-123").is_ok());
    assert!(launch::installer::command("https://launch.example", "north wind", "abc").is_err());
    assert!(launch::installer::command("https://launch.example", "northwind", "abc;rm -rf").is_err());
    let sh = launch::installer::script("https://launch.example", "ghcr.io/example/tangent-server:test");
    assert!(sh.contains("-v \"$volume:/data\"") && sh.contains("TANGENT_LAUNCH_URL=\"https://launch.example\"") && sh.contains("crontab"));
    assert!(launch::installer::powershell("https://launch.example", "img").contains("$env:TANGENT_CODE"));
}

// ---- 6. the six screens ---------------------------------------------------------------------------------

#[tokio::test]
async fn wizard_screens() {
    let m = mock().await;
    let h = launch_host(&m).await;
    let b = Browser::new();
    let capture = std::env::var("TANGENT_LAUNCH_CAPTURE").ok();
    let fonts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../apple/Shared/Resources/Fonts").canonicalize().unwrap();
    let keep = |name: &str, html: &str| {
        // Each title is four words or fewer, and every screen keeps to one column.
        let t = html.split("<h1>").nth(1).map(|s| s.split("</h1>").next().unwrap()).unwrap_or("");
        assert!(t.split_whitespace().count() <= 4 || t.contains("Launching") || t.contains("is ready") || t.contains("launch"), "{name}: {t}");
        assert!(!html.to_lowercase().contains("#5e6ad2"), "{name}: Tangent's own accent");
        if let Some(dir) = &capture {
            std::fs::create_dir_all(dir).unwrap();
            let html = html
                .replace("/launch/assets/inter-regular.ttf", &format!("file://{}/Inter-Regular.ttf", fonts.display()))
                .replace("/launch/assets/inter-medium.ttf", &format!("file://{}/Inter-Medium.ttf", fonts.display()))
                .replace("/launch/assets/inter-semibold.ttf", &format!("file://{}/Inter-SemiBold.ttf", fonts.display()))
                .replace("<meta http-equiv=\"refresh\" content=\"3\">", "");
            std::fs::write(format!("{dir}/{name}.html"), html).unwrap();
        }
    };
    keep("0-sign-in", &b.get(&format!("{}/launch", h.url)).await.body);
    sign_in(&h, &b, "ada@northwind.dev", "Ada Lovelace").await;
    keep("1-team", &b.get(&format!("{}/launch", h.url)).await.body);
    let id = new_launch(&h, &b, "Northwind", "gcp").await;
    let to_google = b.get(&format!("{}/launch/{id}/connect", h.url)).await;
    google_says(&b, &m, &to_google.location, "ada@northwind.dev", "Ada", "openid email https://www.googleapis.com/auth/cloud-platform").await;
    let host_page = b.get(&format!("{}/launch/{id}/host", h.url)).await;
    b.post(&format!("{}/launch/{id}/host", h.url), &[("csrf", &csrf(&host_page.body)), ("region", "europe-west3")]).await;
    keep("2-where-it-runs", &b.get(&format!("{}/launch/{id}/host", h.url)).await.body);
    let page = b.get(&format!("{}/launch/{id}/address", h.url)).await;
    keep("3-address", &page.body);
    b.post(&format!("{}/launch/{id}/address", h.url), &[("csrf", &csrf(&page.body)), ("kind", "custom"), ("hostname", "tracker.northwind.dev")]).await;
    keep("3b-address-own-domain", &b.get(&format!("{}/launch/{id}/address", h.url)).await.body);
    let page = b.get(&format!("{}/launch/{id}/address", h.url)).await;
    b.post(&format!("{}/launch/{id}/address", h.url), &[("csrf", &csrf(&page.body)), ("kind", "shared")]).await;
    keep("4-sign-in-and-invites", &b.get(&format!("{}/launch/{id}/signin", h.url)).await.body);
    // Launching: the machine is up, the address is on its way.
    launch_now(&h, &b, &id, &[]).await;
    until(|| h.launch(&id).target_state["instance"] == "tangent").await;
    let mut l = h.launch(&id);
    l.steps = lstore::set_step(&lstore::set_step(&l.steps, "server", "done", None), "backups", "done", Some("every night"));
    h.store.with_conn(|c| lstore::save(c, &l, T0, None)).unwrap();
    keep("5-launching", &b.get(&format!("{}/launch/{id}", h.url)).await.body);
    // The installer's Launching, with its one line.
    let id2 = new_launch(&h, &b, "Northwind Labs", "computer").await;
    launch_now(&h, &b, &id2, &[]).await;
    until(|| !h.launch(&id2).target_state["action"].is_null()).await;
    keep("5b-launching-this-computer", &b.get(&format!("{}/launch/{id2}", h.url)).await.body);
    let code = launch::orchestrator::open(&h.lh(), &id, h.launch(&id).pending_code.as_deref().unwrap()).unwrap();
    claim(&h, &code).await;
    h.healthy.store(true, Ordering::SeqCst);
    launch::orchestrator::tick(&h.lh()).await;
    keep("6-ready", &b.get(&format!("{}/launch/{id}", h.url)).await.body);
    // The fonts the pages name are served.
    let font = reqwest::get(format!("{}/launch/assets/inter-semibold.ttf", h.url)).await.unwrap();
    assert_eq!(font.headers()["content-type"], "font/ttf");
}
