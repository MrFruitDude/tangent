//! Sign-in methods and session security (docs/security.md): sessions, sign-out everywhere,
//! idle expiry, the IP allowlist, passkeys with a software authenticator, Google sign-in
//! against a mock OpenID provider, and built-in TLS.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::BodyExt;
use ring::signature::KeyPair;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use tangent_server::auth::{self, AuthConfig, Email, Mailer};
use tangent_server::compat::Config;
use tangent_server::security::cbor::{Cbor, encode};
use tangent_server::security::oidc::GoogleConfig;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const T0: i64 = 1_800_000_000_000;
const MAC_UA: &str = "Tangent-macOS/1.0 (Mac mini; macOS 27.0)";
const SAFARI_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";

struct App {
    router: Router,
    store: Arc<Store>,
    sent: Arc<Mutex<Vec<Email>>>,
    owner: String,
    owner_token: String,
    admin_token: String,
}

fn app_with(public: &str, google: Option<GoogleConfig>) -> App {
    let (mailer, sent) = Mailer::capture();
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let owner = store.create_user("Olive Owner", Some("olive@example.com"), "#123").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#456").unwrap();
    auth::set_role(&store, &admin, "admin").unwrap();
    let member = store.create_user("Max Member", Some("max@example.com"), "#789").unwrap();
    auth::set_role(&store, &member, "member").unwrap();
    seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let owner_token = store.create_token(&owner, "native").unwrap();
    let admin_token = store.create_token(&admin, "native").unwrap();
    let store = Arc::new(store);
    let mut config = AuthConfig::new(Some(public.into()), "http://tangent.test", mailer).with_server_name("Acme");
    config.google = google;
    App { router: router_full(store.clone(), Config::new(public), config), store, sent, owner, owner_token, admin_token }
}

fn app() -> App {
    app_with("https://tangent.example", None)
}

/// Where a test request comes from. `ip` is a client connecting directly (the socket peer);
/// `peer` is a socket peer that also sends `headers` (a proxy, or a client forging them).
#[derive(Default, Clone)]
struct Via<'a> {
    ip: Option<&'a str>,
    ua: Option<&'a str>,
    device: Option<&'a str>,
    cookie: Option<&'a str>,
    host: Option<&'a str>,
    peer: Option<&'a str>,
    headers: &'a [(&'a str, &'a str)],
}

impl App {
    async fn raw(&self, method: &str, path: &str, token: Option<&str>, body: Option<Value>, from: &Via<'_>) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        for (k, v) in from.headers {
            req = req.header(*k, *v);
        }
        if let Some(ua) = from.ua {
            req = req.header("user-agent", ua);
        }
        if let Some(d) = from.device {
            req = req.header("x-tangent-device", d);
        }
        if let Some(c) = from.cookie {
            req = req.header("cookie", c);
        }
        if let Some(h) = from.host {
            req = req.header("host", h);
        }
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let mut req = req.body(Body::from(body)).unwrap();
        if let Some(peer) = from.peer.or(from.ip) {
            let ip: std::net::IpAddr = peer.parse().unwrap();
            req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::new(ip, 50_000)));
        }
        let res = self.router.clone().oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn send(&self, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        self.send_from(method, path, token, body, &Via::default()).await
    }

    async fn send_from(&self, method: &str, path: &str, token: Option<&str>, body: Option<Value>, from: &Via<'_>) -> (StatusCode, Value) {
        let (status, _, text) = self.raw(method, path, token, body, from).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn me(&self, token: &str) -> StatusCode {
        self.send("GET", "/api/me", Some(token), None).await.0
    }

    /// Sign in by emailed code, from `from`; the new session token.
    async fn sign_in(&self, email: &str, from: &Via<'_>) -> String {
        let before = self.sent.lock().unwrap().len();
        let (s, _) = self.send_from("POST", "/api/auth/email/start", None, Some(json!({ "email": email })), from).await;
        assert_eq!(s, StatusCode::OK);
        let mail = loop {
            if let Some(m) = self.sent.lock().unwrap().get(before).cloned() {
                break m;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        };
        let at = mail.body.find("code is ").unwrap() + "code is ".len();
        let code = &mail.body[at..at + 6];
        let (s, body) = self.send_from("POST", "/api/auth/email/verify", None, Some(json!({ "email": email, "code": code })), from).await;
        assert_eq!(s, StatusCode::OK, "{body}");
        body["token"].as_str().unwrap().to_string()
    }

    async fn sessions(&self, token: &str) -> Vec<Value> {
        let (s, body) = self.send("GET", "/api/sessions", Some(token), None).await;
        assert_eq!(s, StatusCode::OK, "{body}");
        body["sessions"].as_array().unwrap().clone()
    }
}

// ---- sessions (SEC-08) -------------------------------------------------------------------

#[tokio::test]
async fn sessions_list_place_ip_and_last_use_and_revoke_one_or_all_but_current() {
    let a = app();
    let mac = a.sign_in("olive@example.com", &Via { ip: Some("203.0.113.9"), ua: Some(MAC_UA), device: Some("Olive's Mac mini"), ..Default::default() }).await;
    a.store.set_now(Some(T0 + 60_000));
    let web = a.sign_in("olive@example.com", &Via { ip: Some("198.51.100.20"), ua: Some(SAFARI_UA), ..Default::default() }).await;
    a.store.set_now(Some(T0 + 3 * 60_000));
    let phone = a.sign_in("olive@example.com", &Via { ip: Some("192.0.2.44"), ua: Some("Tangent-iOS/1.0 (iPhone)"), device: Some("Olive's iPhone"), ..Default::default() }).await;

    // The Mac uses its session later from another address: last use and address follow.
    a.store.set_now(Some(T0 + 10 * 60_000));
    let (s, _) = a.send_from("GET", "/api/me", Some(&mac), None, &Via { ip: Some("203.0.113.10"), ..Default::default() }).await;
    assert_eq!(s, StatusCode::OK);

    let list = a.sessions(&mac).await;
    assert_eq!(list.len(), 3, "API tokens are not sessions: {list:?}");
    let current = &list[0];
    assert_eq!(current["current"], true);
    assert_eq!(current["device_name"], "Olive's Mac mini");
    assert_eq!(current["client"], "Tangent for macOS");
    assert_eq!(current["ip"], "203.0.113.10");
    assert_eq!(current["method"], "email");
    assert_eq!(current["created_at"], "2027-01-15T08:00:00.000Z");
    assert_eq!(current["last_used_at"], "2027-01-15T08:10:00.000Z");
    assert_eq!(current["expires_at"], "2027-02-14T08:10:00.000Z");
    let browser = list.iter().find(|s| s["client"] == "Safari on macOS").expect("browser session");
    assert_eq!(browser["ip"], "198.51.100.20");
    assert_eq!(browser["current"], false);
    assert!(list.iter().any(|s| s["device_name"] == "Olive's iPhone" && s["client"] == "Tangent for iOS"));

    // Revoke one: that token stops working at once; the others keep working.
    let id = browser["id"].as_str().unwrap();
    let (s, _) = a.send("DELETE", &format!("/api/sessions/{id}"), Some(&mac), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(a.me(&web).await, StatusCode::UNAUTHORIZED);
    assert_eq!(a.me(&phone).await, StatusCode::OK);
    assert_eq!(a.send("DELETE", &format!("/api/sessions/{id}"), Some(&mac), None).await.0, StatusCode::NOT_FOUND);

    // Someone else cannot revoke your sessions, even knowing the id.
    let phone_id = a.sessions(&phone).await[0]["id"].as_str().unwrap().to_string();
    assert_eq!(a.send("DELETE", &format!("/api/sessions/{phone_id}"), Some(&a.admin_token), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.me(&phone).await, StatusCode::OK);

    // Revoke all: every other session ends, the current one stays.
    let (s, body) = a.send("POST", "/api/sessions/revoke-others", Some(&mac), None).await;
    assert_eq!((s, body["revoked"].as_i64()), (StatusCode::OK, Some(1)));
    assert_eq!(a.me(&phone).await, StatusCode::UNAUTHORIZED);
    assert_eq!(a.me(&mac).await, StatusCode::OK);
    assert_eq!(a.sessions(&mac).await.len(), 1);

    // Both are in the audit log.
    let (_, audit) = a.send("GET", "/api/audit?type=auth.session_revoked", Some(&a.owner_token), None).await;
    assert_eq!(audit["events"].as_array().unwrap().len(), 2, "{audit}");
}

// ---- sign-out everywhere (SEC-07) --------------------------------------------------------

#[tokio::test]
async fn signing_out_in_one_place_ends_every_session_of_that_account() {
    let a = app();
    let mac = a.sign_in("olive@example.com", &Via { ua: Some(MAC_UA), ..Default::default() }).await;
    let web = a.sign_in("olive@example.com", &Via { ua: Some(SAFARI_UA), ..Default::default() }).await;
    let other = a.sign_in("ada@example.com", &Via::default()).await;
    let api_key = tangent_server::compat::create_personal_key(&a.store, &a.owner, "CI").unwrap();

    let (s, body) = a.send("POST", "/api/auth/sign-out", Some(&web), None).await;
    assert_eq!((s, body["revoked"].as_i64()), (StatusCode::OK, Some(2)));
    assert_eq!(a.me(&web).await, StatusCode::UNAUTHORIZED);
    assert_eq!(a.me(&mac).await, StatusCode::UNAUTHORIZED, "the other device must sign in again");
    assert_eq!(a.me(&other).await, StatusCode::OK, "other people stay signed in");
    assert_eq!(a.me(&a.owner_token).await, StatusCode::OK, "tokens made on purpose (API keys, CLI tokens) are not sessions");
    let (st, _) = a.send("POST", "/graphql", Some(&api_key), Some(json!({ "query": "{ viewer { id } }" }))).await;
    assert_eq!(st, StatusCode::OK, "personal API keys survive signing out");
    let (_, audit) = a.send("GET", "/api/audit?type=auth.signout", Some(&a.owner_token), None).await;
    assert_eq!(audit["events"][0]["data"]["sessions"], 2, "{audit}");
}

// ---- idle expiry (SEC-09) ----------------------------------------------------------------

#[tokio::test]
async fn sessions_unused_for_30_days_lapse() {
    let a = app();
    let token = a.sign_in("olive@example.com", &Via::default()).await;
    let busy = a.sign_in("olive@example.com", &Via::default()).await;
    let forgotten = a.sign_in("ada@example.com", &Via::default()).await;

    // Used on day 29: still fine, and the clock restarts from that use.
    a.store.set_now(Some(T0 + 29 * DAY_MS));
    assert_eq!(a.me(&token).await, StatusCode::OK);
    assert_eq!(a.me(&busy).await, StatusCode::OK);
    a.store.set_now(Some(T0 + 58 * DAY_MS));
    assert_eq!(a.me(&busy).await, StatusCode::OK, "29 days after its last use");
    // 30 days and a minute after its last use: lapsed.
    a.store.set_now(Some(T0 + 59 * DAY_MS + 60_000));
    assert_eq!(a.me(&token).await, StatusCode::UNAUTHORIZED);
    let left: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM tokens WHERE kind = 'session'", [], |r| r.get(0))).unwrap();
    assert_eq!(left, 2, "the lapsed session is deleted on use, the busy one stays (and Ada's forgotten one until a sweep)");
    // Listing sessions sweeps every lapsed session, also ones nobody uses again.
    assert_eq!(a.sessions(&busy).await.len(), 1);
    let left: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM tokens WHERE kind = 'session'", [], |r| r.get(0))).unwrap();
    assert_eq!(left, 1, "Ada's unused session is gone without anyone using it");
    assert_eq!(a.me(&forgotten).await, StatusCode::UNAUTHORIZED);
    assert_eq!(a.me(&busy).await, StatusCode::OK);
    // The never-idle CLI token is not a session and keeps working.
    assert_eq!(a.me(&a.owner_token).await, StatusCode::OK);
    // The sync socket's `?token=` path is refused the same way.
    a.store.set_now(Some(T0 + 200 * DAY_MS));
    assert_eq!(a.send("GET", &format!("/api/bootstrap?token={busy}"), None, None).await.0, StatusCode::UNAUTHORIZED);
}

#[test]
fn older_sign_in_tokens_become_sessions_with_a_fresh_30_days() {
    let dir = std::env::temp_dir().join(format!("tangent-sessions-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.db");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(
            "CREATE TABLE users (id TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT, color TEXT, created_at TEXT NOT NULL);
             CREATE TABLE tokens (token_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, label TEXT, created_at TEXT NOT NULL);
             INSERT INTO tokens VALUES ('h1', 'u', 'email sign-in', '2026-01-01T00:00:00.000Z'), ('h2', 'u', 'cli', '2026-01-01T00:00:00.000Z');",
        )
        .unwrap();
    }
    let _ = Store::open(path.to_str().unwrap());
    let c = rusqlite::Connection::open(&path).unwrap();
    let rows: Vec<(String, Option<String>, Option<i64>)> =
        c.prepare("SELECT token_hash, kind, last_used_ms FROM tokens ORDER BY token_hash").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(rows[0].1.as_deref(), Some("session"));
    assert!(rows[0].2.unwrap() > T0 - 400 * DAY_MS, "idle from the upgrade, not from 2026-01-01");
    assert_eq!(rows[1].1, None);
    let _ = std::fs::remove_dir_all(dir);
}

// ---- IP allowlist (SEC-05) ---------------------------------------------------------------

#[tokio::test]
async fn ip_allowlist_limits_every_client_with_owner_fallback() {
    let a = app();
    let office = Via { ip: Some("203.0.113.40"), ..Default::default() };
    let cafe = Via { ip: Some("198.51.100.7"), ..Default::default() };
    let member = a.sign_in("max@example.com", &office).await;

    // Members can't see or change it.
    assert_eq!(a.send_from("GET", "/api/workspace/ip-allowlist", Some(&member), None, &office).await.0, StatusCode::FORBIDDEN);
    // Bad entries are refused.
    let (s, body) = a.send_from("PUT", "/api/workspace/ip-allowlist", Some(&a.owner_token), Some(json!({ "ranges": ["10.0.0.0/33"] })), &office).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
    // Only owners save it (MEM-07): an admin is refused (mem_07_only_owners_change_the_ip_allowlist).
    // A list is saved, canonicalised and deduplicated.
    let (s, body) = a.send_from("PUT", "/api/workspace/ip-allowlist", Some(&a.owner_token), Some(json!({ "ranges": ["203.0.113.77/24", "203.0.113.0/24", "2001:db8::1"] })), &office).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["ranges"], json!(["203.0.113.0/24", "2001:db8::1"]));
    assert_eq!(body["your_ip"], "203.0.113.40");

    // Inside the list: everything works. Outside it: every client surface is refused.
    assert_eq!(a.send_from("GET", "/api/me", Some(&member), None, &office).await.0, StatusCode::OK);
    for (method, path) in [("GET", "/api/me"), ("GET", "/api/bootstrap"), ("GET", "/api/ops"), ("GET", "/api/sessions"), ("POST", "/graphql"), ("GET", "/api/sync")] {
        let (s, body) = a.send_from(method, path, Some(&member), Some(json!({ "query": "{ viewer { id } }" })), &cafe).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path}: {body}");
        assert_eq!(body["error"]["code"], "ip_restricted");
    }
    let (s, _) = a.send_from("GET", &format!("/api/bootstrap?token={member}"), None, None, &cafe).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // A refused request is not a use: the session's last use and address stay as they were.
    let seen: (String, i64) = a.store.with_conn(|c| c.query_row("SELECT ip, last_used_ms FROM tokens WHERE kind = 'session' AND label = 'email sign-in' ORDER BY created_ms LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!(seen, ("203.0.113.40".to_string(), T0));
    // IPv6 entries match, and IPv4-mapped IPv6 peers match IPv4 ranges.
    assert_eq!(a.send_from("GET", "/api/me", Some(&member), None, &Via { ip: Some("2001:db8::1"), ..Default::default() }).await.0, StatusCode::OK);
    assert_eq!(a.send_from("GET", "/api/me", Some(&member), None, &Via { ip: Some("::ffff:203.0.113.9"), ..Default::default() }).await.0, StatusCode::OK);

    // Owner fallback: the owner reaches the workspace from anywhere and can fix the list.
    assert_eq!(a.send_from("GET", "/api/me", Some(&a.owner_token), None, &cafe).await.0, StatusCode::OK);
    assert_eq!(a.send_from("GET", "/api/workspace/ip-allowlist", Some(&a.admin_token), None, &cafe).await.0, StatusCode::FORBIDDEN);
    // Health and sign-in stay reachable (a new session from outside is refused on first use).
    assert_eq!(a.send_from("GET", "/api/health", None, None, &cafe).await.0, StatusCode::OK);
    let outside = a.sign_in("max@example.com", &cafe).await;
    assert_eq!(a.send_from("GET", "/api/me", Some(&outside), None, &cafe).await.0, StatusCode::FORBIDDEN);

    // The owner empties the list from outside: the restriction is off.
    let (s, body) = a.send_from("PUT", "/api/workspace/ip-allowlist", Some(&a.owner_token), Some(json!({ "ranges": [] })), &cafe).await;
    assert_eq!((s, body["enabled"].clone()), (StatusCode::OK, json!(false)));
    assert_eq!(a.send_from("GET", "/api/me", Some(&member), None, &cafe).await.0, StatusCode::OK);
    let (_, audit) = a.send("GET", "/api/audit?type=security.ip_allowlist_changed", Some(&a.owner_token), None).await;
    assert_eq!(audit["events"].as_array().unwrap().len(), 2, "{audit}");
}

// ---- passkeys (SEC-03) -------------------------------------------------------------------

/// A software authenticator: one P-256 credential per instance, counting signatures.
struct SoftKey {
    pair: ring::signature::EcdsaKeyPair,
    id: Vec<u8>,
    count: u32,
    rp_id: String,
    origin: String,
}

fn b64(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}

impl SoftKey {
    fn new(rp_id: &str, origin: &str) -> Self {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::EcdsaKeyPair::generate_pkcs8(&ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let pair = ring::signature::EcdsaKeyPair::from_pkcs8(&ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        SoftKey { pair, id: uuid::Uuid::new_v4().as_bytes().to_vec(), count: 0, rp_id: rp_id.into(), origin: origin.into() }
    }

    fn cose(&self) -> Vec<u8> {
        let p = self.pair.public_key().as_ref();
        encode(&Cbor::Map(vec![
            (Cbor::Int(1), Cbor::Int(2)),
            (Cbor::Int(3), Cbor::Int(-7)),
            (Cbor::Int(-1), Cbor::Int(1)),
            (Cbor::Int(-2), Cbor::Bytes(p[1..33].to_vec())),
            (Cbor::Int(-3), Cbor::Bytes(p[33..65].to_vec())),
        ]))
    }

    fn auth_data(&self, attested: bool, flags: u8) -> Vec<u8> {
        let mut d = Sha256::digest(self.rp_id.as_bytes()).to_vec();
        d.push(flags | if attested { 0x40 } else { 0 });
        d.extend(self.count.to_be_bytes());
        if attested {
            d.extend([0u8; 16]);
            d.extend((self.id.len() as u16).to_be_bytes());
            d.extend(&self.id);
            d.extend(self.cose());
        }
        d
    }

    fn client_data(&self, kind: &str, challenge: &str) -> Vec<u8> {
        json!({ "type": kind, "challenge": challenge, "origin": self.origin, "crossOrigin": false }).to_string().into_bytes()
    }

    /// `navigator.credentials.create` for `options` (the server's `publicKey`).
    fn create(&mut self, options: &Value) -> Value {
        let cd = self.client_data("webauthn.create", options["challenge"].as_str().unwrap());
        let att = encode(&Cbor::Map(vec![
            (Cbor::Text("fmt".into()), Cbor::Text("none".into())),
            (Cbor::Text("attStmt".into()), Cbor::Map(vec![])),
            (Cbor::Text("authData".into()), Cbor::Bytes(self.auth_data(true, 0x05))),
        ]));
        json!({ "id": b64(&self.id), "rawId": b64(&self.id), "type": "public-key", "response": { "clientDataJSON": b64(&cd), "attestationObject": b64(&att) } })
    }

    /// `navigator.credentials.get` for `options`, as the passkey of `user_id`.
    fn get(&mut self, options: &Value, user_id: &str) -> Value {
        self.count += 1;
        let cd = self.client_data("webauthn.get", options["challenge"].as_str().unwrap());
        let ad = self.auth_data(false, 0x05);
        let mut msg = ad.clone();
        msg.extend(Sha256::digest(&cd));
        let sig = self.pair.sign(&ring::rand::SystemRandom::new(), &msg).unwrap();
        json!({ "id": b64(&self.id), "rawId": b64(&self.id), "type": "public-key",
                "response": { "clientDataJSON": b64(&cd), "authenticatorData": b64(&ad), "signature": b64(sig.as_ref()), "userHandle": b64(user_id.as_bytes()) } })
    }
}

impl App {
    async fn add_passkey(&self, token: &str, key: &mut SoftKey, name: &str) -> (StatusCode, Value) {
        let (s, start) = self.send("POST", "/api/passkeys/register/start", Some(token), None).await;
        assert_eq!(s, StatusCode::OK, "{start}");
        let cred = key.create(&start["publicKey"]);
        self.send("POST", "/api/passkeys/register/finish", Some(token), Some(json!({ "flow": start["flow"], "name": name, "credential": cred }))).await
    }

    async fn passkey_sign_in(&self, key: &mut SoftKey, user: &str) -> (StatusCode, Value) {
        let (s, start) = self.send("POST", "/api/auth/passkey/start", None, None).await;
        assert_eq!(s, StatusCode::OK, "{start}");
        let cred = key.get(&start["publicKey"], user);
        self.send_from("POST", "/api/auth/passkey/finish", None, Some(json!({ "flow": start["flow"], "credential": cred })), &Via { ua: Some(SAFARI_UA), ..Default::default() }).await
    }
}

#[tokio::test]
async fn several_passkeys_per_account_sign_in_without_a_password() {
    let a = app();
    let rp = ("tangent.example", "https://tangent.example");
    let mut laptop = SoftKey::new(rp.0, rp.1);
    let mut phone = SoftKey::new(rp.0, rp.1);

    // Registration options name the server and ask for a discoverable, verified credential.
    let (_, start) = a.send("POST", "/api/passkeys/register/start", Some(&a.owner_token), None).await;
    assert_eq!(start["publicKey"]["rp"], json!({ "id": "tangent.example", "name": "Acme" }));
    assert_eq!(start["publicKey"]["authenticatorSelection"]["residentKey"], "required");
    assert_eq!(start["publicKey"]["user"]["name"], "olive@example.com");

    let (s, body) = a.add_passkey(&a.owner_token, &mut laptop, "MacBook").await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let (s, body) = a.add_passkey(&a.owner_token, &mut phone, "iPhone").await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    // The same credential twice is refused, and the second start lists the first in excludeCredentials.
    let (s, _) = a.add_passkey(&a.owner_token, &mut phone, "again").await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (_, start) = a.send("POST", "/api/passkeys/register/start", Some(&a.owner_token), None).await;
    assert_eq!(start["publicKey"]["excludeCredentials"].as_array().unwrap().len(), 2);

    let (_, list) = a.send("GET", "/api/passkeys", Some(&a.owner_token), None).await;
    let names: Vec<&str> = list["passkeys"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["MacBook", "iPhone"]);

    // Either passkey signs in: a new session with a working token and a tangent:// link.
    let (s, body) = a.passkey_sign_in(&mut laptop, &a.owner).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let token = body["token"].as_str().unwrap().to_string();
    assert!(body["connect_url"].as_str().unwrap().starts_with("tangent://connect?server=https%3A%2F%2Ftangent.example&token=tangent_"));
    assert_eq!(a.me(&token).await, StatusCode::OK);
    let sessions = a.sessions(&token).await;
    assert_eq!((sessions[0]["method"].as_str(), sessions[0]["client"].as_str()), (Some("passkey"), Some("Safari on macOS")));
    // The app that opens the connect link names its device: only name and client change.
    let (s, body) = a.send_from("PATCH", "/api/sessions/current", Some(&token), None, &Via { ua: Some(MAC_UA), device: Some("Olive's Mac mini"), ..Default::default() }).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!((body["session"]["device_name"].as_str(), body["session"]["client"].as_str(), body["session"]["method"].as_str()), (Some("Olive's Mac mini"), Some("Tangent for macOS"), Some("passkey")));
    assert_eq!(a.send("PATCH", "/api/sessions/current", Some(&a.owner_token), None).await.0, StatusCode::NO_CONTENT, "API tokens are not sessions");
    let (s, _) = a.passkey_sign_in(&mut phone, &a.owner).await;
    assert_eq!(s, StatusCode::OK);
    let (_, list) = a.send("GET", "/api/passkeys", Some(&a.owner_token), None).await;
    assert!(list["passkeys"].as_array().unwrap().iter().all(|p| p["last_used_at"].is_string()));

    // A replayed assertion (counter not moving) or one from another site is refused.
    let (_, start) = a.send("POST", "/api/auth/passkey/start", None, None).await;
    laptop.count -= 1;
    let cred = laptop.get(&start["publicKey"], &a.owner);
    let (s, _) = a.send("POST", "/api/auth/passkey/finish", None, Some(json!({ "flow": start["flow"], "credential": cred }))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let mut phish = SoftKey { origin: "https://tangent.example.evil".into(), ..SoftKey::new(rp.0, rp.1) };
    phish.id = laptop.id.clone();
    let (s, _) = a.passkey_sign_in(&mut phish, &a.owner).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // A flow is used once.
    let (_, start) = a.send("POST", "/api/auth/passkey/start", None, None).await;
    let cred = laptop.get(&start["publicKey"], &a.owner);
    let finish = json!({ "flow": start["flow"], "credential": cred });
    assert_eq!(a.send("POST", "/api/auth/passkey/finish", None, Some(finish.clone())).await.0, StatusCode::OK);
    assert_eq!(a.send("POST", "/api/auth/passkey/finish", None, Some(finish)).await.0, StatusCode::UNAUTHORIZED);

    // Rename and remove; a removed passkey no longer signs in. Suspended people can't sign in.
    let id = list["passkeys"][1]["id"].as_str().unwrap().to_string();
    let (s, body) = a.send("PATCH", &format!("/api/passkeys/{id}"), Some(&a.owner_token), Some(json!({ "name": "Work iPhone" }))).await;
    assert_eq!((s, body["passkey"]["name"].as_str()), (StatusCode::OK, Some("Work iPhone")));
    assert_eq!(a.send("DELETE", &format!("/api/passkeys/{id}"), Some(&a.admin_token), None).await.0, StatusCode::NOT_FOUND, "only your own");
    assert_eq!(a.send("DELETE", &format!("/api/passkeys/{id}"), Some(&a.owner_token), None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(a.passkey_sign_in(&mut phone, &a.owner).await.0, StatusCode::UNAUTHORIZED);
    let (_, audit) = a.send("GET", "/api/audit?type=auth.passkey_added,auth.passkey_removed", Some(&a.owner_token), None).await;
    assert_eq!(audit["events"].as_array().unwrap().len(), 3, "{audit}");
}

#[tokio::test]
async fn passkey_pages_register_in_the_browser_and_sign_in() {
    let a = app();
    // The sign-in page: a self-contained page with the passkey button and a strict CSP.
    let (s, headers, html) = a.raw("GET", "/auth/passkey", None, None, &Via::default()).await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("Sign in with a passkey") && html.contains("navigator.credentials.get") && html.contains("/api/auth/passkey/finish"), "{html}");
    assert!(headers["content-security-policy"].to_str().unwrap().contains("connect-src 'self'"));

    // The app asks for a one-time "add a passkey" page for the signed-in person.
    let (s, link) = a.send("POST", "/api/passkeys/register/link", Some(&a.owner_token), None).await;
    assert_eq!(s, StatusCode::OK, "{link}");
    let url = link["url"].as_str().unwrap();
    assert!(url.starts_with("https://tangent.example/account/passkeys/add/tangent_pk_"), "{url}");
    let path = url.trim_start_matches("https://tangent.example");
    let ticket = path.rsplit('/').next().unwrap();
    let (s, _, html) = a.raw("GET", path, None, None, &Via::default()).await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("olive@example.com") && html.contains("Create passkey") && html.contains("navigator.credentials.create"), "{html}");

    // The page's script: start and finish with the ticket instead of a token.
    let mut key = SoftKey::new("tangent.example", "https://tangent.example");
    let (s, start) = a.send("POST", "/api/passkeys/register/start", None, Some(json!({ "ticket": ticket }))).await;
    assert_eq!(s, StatusCode::OK, "{start}");
    let cred = key.create(&start["publicKey"]);
    let (s, body) = a.send("POST", "/api/passkeys/register/finish", None, Some(json!({ "ticket": ticket, "flow": start["flow"], "name": "Browser", "credential": cred }))).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    // The ticket worked once.
    assert_eq!(a.raw("GET", path, None, None, &Via::default()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.send("POST", "/api/passkeys/register/start", None, Some(json!({ "ticket": ticket }))).await.0, StatusCode::UNAUTHORIZED);
    let (s, body) = a.passkey_sign_in(&mut key, &a.owner).await;
    assert_eq!(s, StatusCode::OK, "{body}");

    // A browser that reached the page by another address goes to the public one first, since the
    // passkey's origin is the public address.
    let (s, headers, _) = a.raw("GET", "/auth/passkey", None, None, &Via { host: Some("127.0.0.1:7878"), ..Default::default() }).await;
    assert_eq!((s, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "https://tangent.example/auth/passkey"));
    assert_eq!(a.raw("GET", "/auth/passkey", None, None, &Via { host: Some("tangent.example"), ..Default::default() }).await.0, StatusCode::OK);

    // What the connect screen asks: which methods this server offers.
    let (_, methods) = a.send("GET", "/api/auth/methods", None, None).await;
    assert_eq!(methods, json!({ "email": true, "google": false, "passkey": true, "passkey_page": "/auth/passkey", "google_start": null }));
}

// ---- Google sign-in against a mock OpenID provider (SEC-02) -----------------------------

struct Idp {
    issuer: String,
    /// The authorize request the browser was sent to, and what the token endpoint should put in the ID token.
    seen: Arc<Mutex<Value>>,
}

fn rsa_key() -> ring::signature::RsaKeyPair {
    ring::signature::RsaKeyPair::from_pkcs8(include_bytes!("fixtures/security/oidc-rsa.pk8")).unwrap()
}

fn jwt(claims: &Value) -> String {
    let key = rsa_key();
    let head = b64(json!({ "alg": "RS256", "kid": "k1", "typ": "JWT" }).to_string().as_bytes());
    let body = b64(claims.to_string().as_bytes());
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), format!("{head}.{body}").as_bytes(), &mut sig).unwrap();
    format!("{head}.{body}.{}", b64(&sig))
}

async fn mock_idp() -> Idp {
    use axum::routing::{get, post};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(json!({})));
    let (iss, iss2, s2) = (issuer.clone(), issuer.clone(), seen.clone());
    let app = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(move || {
                let i = iss.clone();
                async move { axum::Json(json!({ "issuer": i, "authorization_endpoint": format!("{i}/authorize"), "token_endpoint": format!("{i}/token"), "jwks_uri": format!("{i}/jwks") })) }
            }),
        )
        .route(
            "/jwks",
            get(|| async {
                let key = rsa_key();
                let pk = key.public();
                let parts = ring::rsa::PublicKeyComponents::<Vec<u8>>::from(pk);
                let (n, e) = (parts.n, parts.e);
                axum::Json(json!({ "keys": [{ "kty": "RSA", "kid": "k1", "alg": "RS256", "use": "sig", "n": b64(&n), "e": b64(&e) }] }))
            }),
        )
        .route(
            "/token",
            post(move |body: String| {
                let (seen, iss) = (s2.clone(), iss2.clone());
                async move {
                    let form: std::collections::HashMap<String, String> = serde_urlencoded::from_str(&body).unwrap();
                    let st = seen.lock().unwrap().clone();
                    // PKCE: the verifier must hash to the challenge the browser carried.
                    let challenge = b64(&Sha256::digest(form["code_verifier"].as_bytes()));
                    let ok = form["code"] == "good-code" && form["client_id"] == "client-1" && form["client_secret"] == "secret-1" && Some(challenge.as_str()) == st["code_challenge"].as_str();
                    if !ok {
                        return (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": "invalid_grant" })));
                    }
                    let now = T0 / 1000;
                    let mut claims = json!({ "iss": iss, "aud": "client-1", "sub": "1234", "email": st["email"], "email_verified": true, "iat": now, "exp": now + 3600, "nonce": st["nonce"] });
                    if let Some(over) = st["override"].as_object() {
                        for (k, v) in over {
                            claims[k] = v.clone();
                        }
                    }
                    (StatusCode::OK, axum::Json(json!({ "access_token": "at", "token_type": "Bearer", "id_token": jwt(&claims) })))
                }
            }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Idp { issuer, seen }
}

impl App {
    /// `/auth/google/start`: (the provider's authorize query, the browser cookie).
    async fn google_start(&self) -> (std::collections::HashMap<String, String>, String) {
        let (s, headers, _) = self.raw("GET", "/auth/google/start", None, None, &Via::default()).await;
        assert_eq!(s, StatusCode::SEE_OTHER);
        let location = headers["location"].to_str().unwrap().to_string();
        let query: std::collections::HashMap<String, String> = serde_urlencoded::from_str(location.split_once('?').unwrap().1).unwrap();
        let cookie = headers["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
        assert!(headers["set-cookie"].to_str().unwrap().contains("HttpOnly"));
        (query, cookie)
    }
}

#[tokio::test]
async fn google_sign_in_with_the_authorization_code_flow() {
    let idp = mock_idp().await;
    let a = app_with("https://tangent.example", Some(GoogleConfig::new("client-1", "secret-1", &idp.issuer)));
    let (_, methods) = a.send("GET", "/api/auth/methods", None, None).await;
    assert_eq!((methods["google"].clone(), methods["google_start"].clone()), (json!(true), json!("/auth/google/start")));

    // Started from the app's typed address, the browser moves to the public address first, so
    // the cookie and the callback share one host.
    let (s, headers, _) = a.raw("GET", "/auth/google/start", None, None, &Via { host: Some("127.0.0.1:7878"), ..Default::default() }).await;
    assert_eq!((s, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "https://tangent.example/auth/google/start"));
    assert!(headers.get("set-cookie").is_none());

    let (q, cookie) = a.google_start().await;
    assert_eq!(q["client_id"], "client-1");
    assert_eq!(q["redirect_uri"], "https://tangent.example/auth/google/callback");
    assert_eq!(q["scope"], "openid email profile");
    assert_eq!((q["response_type"].as_str(), q["code_challenge_method"].as_str()), ("code", "S256"));
    *idp.seen.lock().unwrap() = json!({ "code_challenge": q["code_challenge"], "nonce": q["nonce"], "email": "Olive@Example.com" });

    let from = Via { cookie: Some(&cookie), ua: Some(SAFARI_UA), ip: Some("203.0.113.5"), ..Default::default() };
    let (s, headers, html) = a.raw("GET", &format!("/auth/google/callback?code=good-code&state={}", q["state"]), None, None, &from).await;
    assert_eq!(s, StatusCode::OK, "{html}");
    assert!(headers.get_all("set-cookie").iter().any(|c| c.to_str().unwrap().contains("Max-Age=0")), "the cookie is cleared");
    assert!(html.contains("Signed in with Google as <strong>olive@example.com</strong>") && html.contains("Open in Tangent"), "{html}");
    let link = html.split("href=\"").nth(1).unwrap().split('"').next().unwrap().replace("&amp;", "&");
    assert!(link.starts_with("tangent://connect?server="), "{link}");
    let token = link.split("token=").nth(1).unwrap().to_string();
    assert_eq!(a.me(&token).await, StatusCode::OK);
    let sessions = a.sessions(&token).await;
    assert_eq!((sessions[0]["method"].as_str(), sessions[0]["ip"].as_str()), (Some("google"), Some("203.0.113.5")));
    let (_, audit) = a.send("GET", "/api/audit?type=auth.signin", Some(&a.owner_token), None).await;
    assert_eq!(audit["events"][0]["data"]["method"], "google");

    // The state works once.
    let (s, _, _) = a.raw("GET", &format!("/auth/google/callback?code=good-code&state={}", q["state"]), None, None, &from).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn google_sign_in_refuses_what_it_must() {
    let idp = mock_idp().await;
    let a = app_with("https://tangent.example", Some(GoogleConfig::new("client-1", "secret-1", &idp.issuer)));
    let callback = |q: &std::collections::HashMap<String, String>| format!("/auth/google/callback?code=good-code&state={}", q["state"]);

    // Another browser (no cookie) can't finish someone's sign-in.
    let (q, _) = a.google_start().await;
    *idp.seen.lock().unwrap() = json!({ "code_challenge": q["code_challenge"], "nonce": q["nonce"], "email": "olive@example.com" });
    assert_eq!(a.raw("GET", &callback(&q), None, None, &Via::default()).await.0, StatusCode::BAD_REQUEST);

    for (over, want) in [
        (json!({ "nonce": "replayed" }), StatusCode::UNAUTHORIZED),
        (json!({ "aud": "someone-else" }), StatusCode::UNAUTHORIZED),
        (json!({ "iss": "https://evil.example" }), StatusCode::UNAUTHORIZED),
        (json!({ "exp": T0 / 1000 - 3600 }), StatusCode::UNAUTHORIZED),
        (json!({ "email_verified": false }), StatusCode::UNAUTHORIZED),
        (json!({ "email": "nobody@example.com" }), StatusCode::FORBIDDEN),
    ] {
        let (q, cookie) = a.google_start().await;
        *idp.seen.lock().unwrap() = json!({ "code_challenge": q["code_challenge"], "nonce": q["nonce"], "email": "olive@example.com", "override": over });
        let (s, _, html) = a.raw("GET", &callback(&q), None, None, &Via { cookie: Some(&cookie), ..Default::default() }).await;
        assert_eq!(s, want, "{over}: {html}");
        assert!(!html.contains("tangent://connect"));
    }
    // A cancelled consent screen.
    let (q, cookie) = a.google_start().await;
    let (s, _, html) = a.raw("GET", &format!("/auth/google/callback?error=access_denied&state={}", q["state"]), None, None, &Via { cookie: Some(&cookie), ..Default::default() }).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{html}");
    // A wrong code (or verifier) is refused by the provider.
    let (q, cookie) = a.google_start().await;
    *idp.seen.lock().unwrap() = json!({ "code_challenge": "not-it", "nonce": q["nonce"], "email": "olive@example.com" });
    assert_eq!(a.raw("GET", &callback(&q), None, None, &Via { cookie: Some(&cookie), ..Default::default() }).await.0, StatusCode::UNAUTHORIZED);
    let sessions: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM tokens WHERE kind = 'session'", [], |r| r.get(0))).unwrap();
    assert_eq!(sessions, 0);

    // Without a configured client the routes explain that.
    let plain = app();
    assert_eq!(plain.raw("GET", "/auth/google/start", None, None, &Via::default()).await.0, StatusCode::NOT_FOUND);
}

// ---- built-in TLS (SEC-21) ---------------------------------------------------------------

#[tokio::test]
async fn serves_the_api_over_tls_with_http2() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/security");
    let config = tangent_server::security::tls::load_config(&dir.join("tls-cert.pem"), &dir.join("tls-key.pem")).unwrap();
    let a = app();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(tangent_server::security::tls::serve(listener, a.router.clone(), config));

    let ca = reqwest::Certificate::from_pem(&std::fs::read(dir.join("tls-cert.pem")).unwrap()).unwrap();
    let client = reqwest::Client::builder().add_root_certificate(ca).build().unwrap();
    let res = client.get(format!("https://localhost:{port}/api/health")).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.version(), reqwest::Version::HTTP_2, "ALPN picks HTTP/2");
    let res = client.get(format!("https://localhost:{port}/api/me")).bearer_auth(&a.owner_token).send().await.unwrap();
    assert_eq!(res.status(), 200);
    // The peer address reaches the audit log and sessions over TLS too.
    let token = a.sign_in("olive@example.com", &Via::default()).await;
    client.get(format!("https://localhost:{port}/api/me")).bearer_auth(&token).send().await.unwrap();
    let sessions = a.sessions(&token).await;
    assert_eq!(sessions[0]["ip"], "127.0.0.1");
    // Plain HTTP to the TLS port gets no answer, and a client that doesn't trust the certificate fails.
    assert!(reqwest::Client::new().get(format!("https://localhost:{port}/api/health")).send().await.is_err());
    assert!(reqwest::Client::new().get(format!("http://127.0.0.1:{port}/api/health")).timeout(std::time::Duration::from_secs(3)).send().await.map(|r| r.status() != 200).unwrap_or(true));
    // A key that doesn't belong to the certificate is refused at start.
    let tmp = std::env::temp_dir().join(format!("tangent-tls-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let rng = ring::rand::SystemRandom::new();
    let other = ring::signature::EcdsaKeyPair::generate_pkcs8(&ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", base64::engine::general_purpose::STANDARD.encode(other.as_ref()));
    std::fs::write(tmp.join("k.pem"), pem).unwrap();
    assert!(tangent_server::security::tls::load_config(&dir.join("tls-cert.pem"), &tmp.join("k.pem")).is_err());
    let _ = std::fs::remove_dir_all(tmp);
}

// ---- encryption at rest (SEC-21) ---------------------------------------------------------

#[test]
fn a_database_key_is_refused_by_a_build_without_sqlcipher_rather_than_ignored() {
    if tangent_server::security::encryption::AVAILABLE {
        return;
    }
    let err = Store::open_keyed(":memory:", Some("correct horse")).err().expect("refused");
    assert!(err.to_string().contains("built without SQLCipher"), "{err}");
}

#[cfg(feature = "sqlcipher")]
#[test]
fn sqlcipher_builds_encrypt_every_page_on_disk() {
    let dir = std::env::temp_dir().join(format!("tangent-cipher-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("enc.db");
    let p = path.to_str().unwrap();
    {
        let store = Store::open_keyed(p, Some("correct horse")).unwrap();
        store.create_user("Secret Person", Some("secret@example.com"), "#123").unwrap();
    }
    let raw = std::fs::read(&path).unwrap();
    assert!(!raw.starts_with(b"SQLite format 3"), "no plain SQLite header");
    assert!(!raw.windows(18).any(|w| w == b"secret@example.com"), "no plain text on disk");
    assert!(Store::open(p).is_err(), "unreadable without the key");
    assert!(Store::open_keyed(p, Some("wrong")).is_err(), "unreadable with another key");
    let store = Store::open_keyed(p, Some("correct horse")).unwrap();
    assert_eq!(store.user_by_email("secret@example.com").is_some(), true);
    // An existing plain database is copied into an encrypted one.
    let plain = dir.join("plain.db");
    Store::open(plain.to_str().unwrap()).unwrap().create_user("Plain", Some("plain@example.com"), "#1").unwrap();
    let out = dir.join("plain-enc.db");
    tangent_server::security::encryption::encrypt_copy(plain.to_str().unwrap(), out.to_str().unwrap(), "k2").unwrap();
    assert!(Store::open_keyed(out.to_str().unwrap(), Some("k2")).unwrap().user_by_email("plain@example.com").is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_revoked_session_closes_its_open_sync_socket() {
    use futures_util::StreamExt;
    let a = app();
    let laptop = a.sign_in("olive@example.com", &Via::default()).await;
    let phone = a.sign_in("olive@example.com", &Via::default()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = a.router.clone();
    tokio::spawn(async move { axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
    let open = |t: String| async move {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/sync?since=0&token={t}")).await.unwrap();
        loop {
            let m = ws.next().await.unwrap().unwrap();
            if m.to_text().unwrap_or_default().contains("\"ready\"") {
                return ws;
            }
        }
    };
    let mut laptop_ws = open(laptop.clone()).await;
    let mut phone_ws = open(phone.clone()).await;

    // The laptop revokes every other session: the phone's socket closes, the laptop's stays.
    assert_eq!(a.send("POST", "/api/sessions/revoke-others", Some(&laptop), None).await.0, StatusCode::OK);
    let closed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match phone_ws.next().await {
                None | Some(Err(_)) => return true,
                Some(Ok(m)) if m.is_close() => return true,
                _ => {}
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(closed, "the revoked session's socket closes");
    assert!(tokio::time::timeout(std::time::Duration::from_millis(300), laptop_ws.next()).await.is_err(), "the laptop's socket stays open");
    // Signing out everywhere closes the last one too.
    assert_eq!(a.send("POST", "/api/auth/sign-out", Some(&laptop), None).await.0, StatusCode::OK);
    let closed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match laptop_ws.next().await {
                None | Some(Err(_)) => return true,
                Some(Ok(m)) if m.is_close() => return true,
                _ => {}
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(closed);
}

// ---- forwarding headers only from trusted proxies (SEC-05, wave 17 fixes) ----------------

/// Owner sets the list to 203.0.113.0/24; returns the member's session, signed in from inside.
async fn office_only(a: &App) -> String {
    let member = a.sign_in("max@example.com", &Via { ip: Some("203.0.113.40"), ..Default::default() }).await;
    let (s, body) = a.send_from("PUT", "/api/workspace/ip-allowlist", Some(&a.owner_token), Some(json!({ "ranges": ["203.0.113.0/24"] })), &Via { ip: Some("203.0.113.40"), ..Default::default() }).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    member
}

#[tokio::test]
async fn forged_forwarding_headers_do_not_pass_the_ip_allowlist() {
    let a = app();
    let member = office_only(&a).await;
    // The verifier's repros, from peers that are not trusted proxies. Loopback, private and
    // link-local peers are not trusted unless the operator lists them (TANGENT_TRUSTED_PROXIES).
    for peer in ["127.0.0.1", "10.0.0.5", "192.168.1.2", "169.254.1.1", "fd00::1", "::1", "198.51.100.7"] {
        for forged in [&[("x-forwarded-for", "203.0.113.9, 198.51.100.7")][..], &[("x-real-ip", "203.0.113.9")][..], &[("x-forwarded-for", "203.0.113.9")][..]] {
            let (s, body) = a.send_from("GET", "/api/me", Some(&member), None, &Via { peer: Some(peer), headers: forged, ..Default::default() }).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "from {peer} with {forged:?}: {body}");
            assert_eq!(body["error"]["code"], "ip_restricted");
        }
    }
    // A router served without the socket peer believes no header either.
    let (s, _) = a.send_from("GET", "/api/me", Some(&member), None, &Via { headers: &[("x-forwarded-for", "203.0.113.9")], ..Default::default() }).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // From inside, directly: fine.
    assert_eq!(a.send_from("GET", "/api/me", Some(&member), None, &Via { ip: Some("203.0.113.9"), ..Default::default() }).await.0, StatusCode::OK);
}

#[tokio::test]
async fn forged_forwarding_headers_do_not_set_a_sessions_address_or_country() {
    let a = app();
    let forged = [("x-forwarded-for", "203.0.113.99"), ("x-real-ip", "203.0.113.98"), ("cf-ipcountry", "CH")];
    let token = a.sign_in("olive@example.com", &Via { peer: Some("10.1.2.3"), headers: &forged, ..Default::default() }).await;
    let s = &a.sessions(&token).await[0];
    assert_eq!((s["ip"].clone(), s["country"].clone()), (json!("10.1.2.3"), Value::Null), "{s}");
    // The audit log records the peer too.
    let (_, audit) = a.send("GET", "/api/audit?type=auth.signin", Some(&a.owner_token), None).await;
    assert_eq!(audit["events"][0]["ip"], "10.1.2.3", "{audit}");
}

#[tokio::test]
async fn a_trusted_proxys_forwarded_address_is_read_from_the_right() {
    let a = app();
    let member = office_only(&a).await;
    a.store.set_trusted_proxies(vec![tangent_server::security::allowlist::Range::parse("10.0.0.0/8").unwrap()]);
    let me = |headers: &'static [(&'static str, &'static str)]| {
        let (a, member) = (&a, member.clone());
        async move { a.send_from("GET", "/api/me", Some(&member), None, &Via { peer: Some("10.0.0.5"), headers, ..Default::default() }).await.0 }
    };
    // The client put an allowed address first; the proxy appended the address it really saw.
    assert_eq!(me(&[("x-forwarded-for", "203.0.113.9, 198.51.100.7")]).await, StatusCode::FORBIDDEN);
    // Allowed client behind two trusted proxies (the inner one appended the outer one).
    assert_eq!(me(&[("x-forwarded-for", "198.51.100.7, 203.0.113.9, 10.0.0.9")]).await, StatusCode::OK);
    // Several headers count as one list, in order.
    assert_eq!(me(&[("x-forwarded-for", "203.0.113.9"), ("x-forwarded-for", "198.51.100.7")]).await, StatusCode::FORBIDDEN);
    // An entry that is not an address stops the walk: no client address, refused.
    assert_eq!(me(&[("x-forwarded-for", "203.0.113.9, unknown")]).await, StatusCode::FORBIDDEN);
    // Without X-Forwarded-For, X-Real-IP from a trusted proxy counts.
    assert_eq!(me(&[("x-real-ip", "203.0.113.9")]).await, StatusCode::OK);
    assert_eq!(me(&[("x-real-ip", "198.51.100.7")]).await, StatusCode::FORBIDDEN);
    // A trusted proxy that forwards nothing is the client itself.
    assert_eq!(me(&[]).await, StatusCode::FORBIDDEN);
    // The same headers from a peer outside the trusted ranges still count for nothing.
    let (s, _) = a.send_from("GET", "/api/me", Some(&member), None, &Via { peer: Some("192.168.1.2"), headers: &[("x-forwarded-for", "203.0.113.9")], ..Default::default() }).await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // Sessions record the forwarded address and the trusted proxy's country.
    let token = a.sign_in("olive@example.com", &Via { peer: Some("10.0.0.5"), headers: &[("x-forwarded-for", "203.0.113.50"), ("cf-ipcountry", "ch")], ..Default::default() }).await;
    let s = &a.sessions(&token).await[0];
    assert_eq!((s["ip"].clone(), s["country"].clone()), (json!("203.0.113.50"), json!("CH")), "{s}");
}

#[test]
fn resolve_client_walks_x_forwarded_for_from_the_right() {
    use tangent_server::audit::resolve_client;
    use tangent_server::security::allowlist::Range;
    let h = |pairs: &[(&str, &str)]| {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.append(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
        }
        m
    };
    let ip = |s: &str| Some(s.parse::<std::net::IpAddr>().unwrap());
    let trusted = [Range::parse("127.0.0.1").unwrap(), Range::parse("::1").unwrap(), Range::parse("10.0.0.0/8").unwrap()];
    let xff = h(&[("x-forwarded-for", "1.1.1.1, 2.2.2.2, 10.0.0.2")]);
    // Nothing trusted (the default): the peer is the client, loopback included.
    assert_eq!(resolve_client(ip("127.0.0.1"), &xff, &[]).ip, ip("127.0.0.1"));
    assert!(!resolve_client(ip("127.0.0.1"), &xff, &[]).via_proxy);
    assert_eq!(resolve_client(None, &xff, &trusted).ip, None);
    // Trusted: the rightmost address that isn't a trusted proxy.
    assert_eq!(resolve_client(ip("127.0.0.1"), &xff, &trusted).ip, ip("2.2.2.2"));
    assert_eq!(resolve_client(ip("::1"), &h(&[("x-forwarded-for", "[2001:db8::7]:443")]), &trusted).ip, ip("2001:db8::7"));
    assert_eq!(resolve_client(ip("::ffff:10.0.0.3"), &h(&[("x-forwarded-for", "203.0.113.7:51234")]), &trusted).ip, ip("203.0.113.7"));
    assert_eq!(resolve_client(ip("10.0.0.3"), &h(&[("x-forwarded-for", "10.0.0.8, 10.0.0.9")]), &trusted).ip, ip("10.0.0.8"));
    assert_eq!(resolve_client(ip("10.0.0.3"), &h(&[("x-forwarded-for", "garbage, 10.0.0.9")]), &trusted).ip, None);
    assert_eq!(resolve_client(ip("10.0.0.3"), &h(&[]), &trusted).ip, ip("10.0.0.3"));
}

// ---- idle expiry on /graphql and /mcp (SEC-09, wave 17 fixes) ----------------------------

#[tokio::test]
async fn the_compatible_api_and_mcp_refuse_idle_sessions_and_count_as_use() {
    let a = app();
    let gql = |token: String| {
        let a = &a;
        async move {
            let (s, body) = a.send("POST", "/graphql", Some(&token), Some(json!({ "query": "{ viewer { email } }" }))).await;
            (s, body["data"]["viewer"]["email"].as_str().map(str::to_string))
        }
    };
    let mcp = |token: String| {
        let a = &a;
        async move { a.send("POST", "/mcp", Some(&token), Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))).await.0 }
    };
    let last_used = |token: &str| -> Option<i64> {
        let hash = tangent_server::store::hash_token(token);
        a.store.with_conn(|c| c.query_row("SELECT last_used_ms FROM tokens WHERE token_hash = ?1", [hash], |r| r.get(0))).ok()
    };
    let graphql_session = a.sign_in("olive@example.com", &Via::default()).await;
    let mcp_session = a.sign_in("olive@example.com", &Via::default()).await;
    assert_eq!(gql(graphql_session.clone()).await, (StatusCode::OK, Some("olive@example.com".into())));

    // GraphQL use on day 20 counts as use: the session is still good 29 days later.
    a.store.set_now(Some(T0 + 20 * DAY_MS));
    assert_eq!(gql(graphql_session.clone()).await.0, StatusCode::OK);
    assert_eq!(last_used(&graphql_session), Some(T0 + 20 * DAY_MS), "GraphQL use refreshes last use");
    assert_eq!(mcp(mcp_session.clone()).await, StatusCode::OK);
    assert_eq!(last_used(&mcp_session), Some(T0 + 20 * DAY_MS), "MCP use refreshes last use");
    a.store.set_now(Some(T0 + 49 * DAY_MS));
    assert_eq!(gql(graphql_session.clone()).await.1.as_deref(), Some("olive@example.com"));

    // Aged 31 days since last use: refused on both, and the row is gone.
    a.store.set_now(Some(T0 + 49 * DAY_MS + 31 * DAY_MS));
    assert_eq!(gql(graphql_session.clone()).await.1, None, "/graphql refuses a session idle for 31 days");
    assert_eq!(last_used(&graphql_session), None);
    a.store.set_now(Some(T0 + 20 * DAY_MS + 31 * DAY_MS));
    assert_eq!(mcp(mcp_session.clone()).await, StatusCode::UNAUTHORIZED, "/mcp refuses a session idle for 31 days");
    assert_eq!(last_used(&mcp_session), None);
    // API keys are not sessions and never lapse.
    let key = tangent_server::compat::create_personal_key(&a.store, &a.owner, "CI").unwrap();
    a.store.set_now(Some(T0 + 400 * DAY_MS));
    assert_eq!(gql(key).await.0, StatusCode::OK);
}

// ---- the public-host redirect behind a proxy (wave 17 fixes) -----------------------------

#[tokio::test]
async fn sign_in_pages_honour_a_trusted_proxys_forwarded_host() {
    let idp = mock_idp().await;
    let a = app_with("https://tangent.example", Some(GoogleConfig::new("client-1", "secret-1", &idp.issuer)));
    // A proxy that rewrites Host to the backend's address and says what the browser asked for.
    let proxied: &[(&str, &str)] = &[("x-forwarded-host", "tangent.example"), ("x-forwarded-proto", "https")];
    let via_proxy = Via { peer: Some("127.0.0.1"), host: Some("127.0.0.1:7878"), headers: proxied, ..Default::default() };
    a.store.set_trusted_proxies(vec![tangent_server::security::allowlist::Range::parse("127.0.0.1").unwrap()]);
    let (s, headers, html) = a.raw("GET", "/auth/passkey", None, None, &via_proxy).await;
    assert_eq!(s, StatusCode::OK, "served, not sent to itself again: {:?}", headers.get("location"));
    assert!(html.contains("Sign in with a passkey"));
    let (s, headers, _) = a.raw("GET", "/auth/google/start", None, None, &via_proxy).await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    let to = headers["location"].to_str().unwrap();
    assert!(to.starts_with(&idp.issuer), "on to the provider, not back to {to}");
    // The default port is the same address.
    let (s, _, _) = a.raw("GET", "/auth/passkey", None, None, &Via { host: Some("tangent.example:443"), ..Default::default() }).await;
    assert_eq!(s, StatusCode::OK);

    // The same headers from a peer that isn't a trusted proxy count for nothing.
    let forged = Via { peer: Some("198.51.100.7"), host: Some("127.0.0.1:7878"), headers: proxied, ..Default::default() };
    let (s, headers, _) = a.raw("GET", "/auth/passkey", None, None, &forged).await;
    assert_eq!((s, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "https://tangent.example/auth/passkey"));
    // A trusted proxy forwarding another host is still sent to the public one.
    let other = Via { peer: Some("127.0.0.1"), host: Some("127.0.0.1:7878"), headers: &[("x-forwarded-host", "tangent.lan")], ..Default::default() };
    let (s, headers, _) = a.raw("GET", "/auth/passkey", None, None, &other).await;
    assert_eq!((s, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "https://tangent.example/auth/passkey"));
}

// ---- open sync sockets follow the allowlist and idle expiry (wave 17 fixes) --------------

async fn open_socket(addr: std::net::SocketAddr, token: &str) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    use futures_util::StreamExt;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/sync?since=0&token={token}")).await.unwrap();
    loop {
        let m = ws.next().await.unwrap().unwrap();
        if m.to_text().unwrap_or_default().contains("\"ready\"") {
            return ws;
        }
    }
}

async fn closes(ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, within: std::time::Duration) -> bool {
    use futures_util::StreamExt;
    tokio::time::timeout(within, async {
        loop {
            match ws.next().await {
                None | Some(Err(_)) => return true,
                Some(Ok(m)) if m.is_close() => return true,
                _ => {}
            }
        }
    })
    .await
    .unwrap_or(false)
}

#[tokio::test]
async fn allowlist_changes_and_idle_lapse_close_open_sync_sockets() {
    let a = app();
    let member = a.sign_in("max@example.com", &Via::default()).await;
    let olive = a.sign_in("olive@example.com", &Via::default()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = a.router.clone();
    tokio::spawn(async move { axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
    let mut member_ws = open_socket(addr, &member).await;
    let mut owner_ws = open_socket(addr, &olive).await;

    // The owner limits the workspace to an office network: the member's socket from 127.0.0.1
    // closes; the owner's stays (owner fallback).
    let (s, body) = a.send_from("PUT", "/api/workspace/ip-allowlist", Some(&a.owner_token), Some(json!({ "ranges": ["203.0.113.0/24"] })), &Via { ip: Some("203.0.113.40"), ..Default::default() }).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(closes(&mut member_ws, std::time::Duration::from_secs(5)).await, "a socket from an address the new list leaves out closes");
    assert!(!closes(&mut owner_ws, std::time::Duration::from_millis(300)).await, "the owner's socket stays");
    let (s, _) = a.send_from("PUT", "/api/workspace/ip-allowlist", Some(&a.owner_token), Some(json!({ "ranges": [] })), &Via { ip: Some("203.0.113.40"), ..Default::default() }).await;
    assert_eq!(s, StatusCode::OK);

    // Idle lapse: 31 days without use. The server's minute tick sweeps the session and its
    // socket closes; a socket on a token that is not a session stays.
    let mut member_ws = open_socket(addr, &member).await;
    let mut cli_ws = open_socket(addr, &a.admin_token).await;
    a.store.set_now(Some(T0 + 31 * DAY_MS));
    a.store.tick().unwrap();
    assert!(closes(&mut member_ws, std::time::Duration::from_secs(5)).await, "the lapsed session's socket closes");
    assert!(!closes(&mut cli_ws, std::time::Duration::from_millis(300)).await, "a non-session token's socket stays");
    assert_eq!(a.me(&member).await, StatusCode::UNAUTHORIZED);
}

// ---- passkey sign-in starts are limited (wave 17 fixes) -----------------------------------

#[tokio::test]
async fn passkey_sign_in_starts_are_limited_per_address_and_overall() {
    use tangent_server::security::passkeys::{LOGIN_STARTS_PER_ADDRESS, MAX_PENDING_LOGINS};
    let a = app();
    let from = Via { ip: Some("203.0.113.5"), ..Default::default() };
    for i in 0..LOGIN_STARTS_PER_ADDRESS {
        let (s, body) = a.send_from("POST", "/api/auth/passkey/start", None, None, &from).await;
        assert_eq!(s, StatusCode::OK, "start {i}: {body}");
    }
    let (s, headers, _) = a.raw("POST", "/api/auth/passkey/start", None, None, &from).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "start {} from one address", LOGIN_STARTS_PER_ADDRESS + 1);
    assert_eq!(headers["retry-after"], "300");
    // Another address still starts; the first one can again once its flows expire.
    assert_eq!(a.send_from("POST", "/api/auth/passkey/start", None, None, &Via { ip: Some("198.51.100.7"), ..Default::default() }).await.0, StatusCode::OK);
    a.store.set_now(Some(T0 + 5 * 60_000 + 1));
    assert_eq!(a.send_from("POST", "/api/auth/passkey/start", None, None, &from).await.0, StatusCode::OK);

    // Overall: once the server holds the cap of pending starts, a new address waits too.
    let now = T0 + 5 * 60_000 + 1;
    a.store
        .with_conn(|c| -> rusqlite::Result<()> {
            for i in 0..MAX_PENDING_LOGINS {
                c.execute("INSERT INTO webauthn_flows (id, kind, challenge, expires_ms, ip) VALUES (?1, 'login', x'00', ?2, ?3)", rusqlite::params![format!("bulk{i}"), now + 60_000, format!("192.0.2.{}", i % 250)])?;
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(a.send_from("POST", "/api/auth/passkey/start", None, None, &Via { ip: Some("192.0.2.251"), ..Default::default() }).await.0, StatusCode::TOO_MANY_REQUESTS);
    let pending: i64 = a.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM webauthn_flows", [], |r| r.get(0))).unwrap();
    assert!(pending <= MAX_PENDING_LOGINS + LOGIN_STARTS_PER_ADDRESS + 2, "{pending}");
}

// ---- uploads encrypted at rest (SEC-21, wave 17 fixes) -----------------------------------

fn files_under(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() { out.extend(files_under(&p)) } else { out.push(p) }
    }
    out
}

#[tokio::test]
async fn uploads_are_encrypted_at_rest_with_the_database_key() {
    let a = app();
    let dir = std::env::temp_dir().join(format!("tangent-files-{}", uuid::Uuid::new_v4()));
    a.store.set_files_dir(Some(dir.clone()));
    let upload = |bytes: &'static [u8]| {
        let a = &a;
        async move {
            let req = Request::post("/api/files").header("authorization", format!("Bearer {}", a.owner_token)).header("content-type", "text/plain").header("x-filename", "plan.txt").body(Body::from(bytes)).unwrap();
            let res = a.router.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::CREATED);
            serde_json::from_slice::<Value>(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
        }
    };
    let download = |id: String| {
        let a = &a;
        async move {
            let req = Request::get(format!("/api/files/{id}")).header("authorization", format!("Bearer {}", a.owner_token)).body(Body::empty()).unwrap();
            let res = a.router.clone().oneshot(req).await.unwrap();
            (res.status(), res.into_body().collect().await.unwrap().to_bytes().to_vec())
        }
    };
    // Stored before a key was set: plain, and stays readable afterwards.
    let before = upload(b"the old plan, stored plain").await;
    a.store.set_file_key(Some(tangent_server::security::encryption::file_key("correct horse")));

    let secret: &[u8] = b"secret plan: launch on Tuesday, tell nobody";
    let file = upload(secret).await;
    let sha = file["sha256"].as_str().unwrap();
    assert_eq!(sha, Sha256::digest(secret).iter().map(|b| format!("{b:02x}")).collect::<String>(), "the API still reports the content's hash");
    let on_disk = files_under(&dir);
    assert_eq!(on_disk.len(), 2, "{on_disk:?}");
    for path in &on_disk {
        let raw = std::fs::read(path).unwrap();
        assert!(!raw.windows(secret.len()).any(|w| w == secret), "plain text on disk at {}", path.display());
        assert!(!raw.windows(11).any(|w| w == b"secret plan"), "no part of it either");
    }
    assert!(on_disk.iter().all(|p| p.file_name().unwrap() != sha), "the blob isn't named by the content's plain hash");
    // Round trip through the API.
    assert_eq!(download(file["id"].as_str().unwrap().to_string()).await, (StatusCode::OK, secret.to_vec()));
    assert_eq!(download(before["id"].as_str().unwrap().to_string()).await, (StatusCode::OK, b"the old plan, stored plain".to_vec()));
    // With another key the encrypted blob can't be read (and isn't served as garbage).
    a.store.set_file_key(Some(tangent_server::security::encryption::file_key("wrong")));
    assert_eq!(download(file["id"].as_str().unwrap().to_string()).await.0, StatusCode::NOT_FOUND);
    a.store.set_file_key(Some(tangent_server::security::encryption::file_key("correct horse")));
    // Removing the blobs removes the encrypted one too.
    tangent_server::files::remove_blobs(&dir, &[sha.to_string()], a.store.file_key());
    assert_eq!(files_under(&dir).len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

// ---- certificate reload (SEC-21, wave 17 fixes) ------------------------------------------

#[tokio::test]
async fn tls_certificates_reload_when_the_files_change_and_on_sighup() {
    use tangent_server::security::tls::{Reloading, serve_reloading};
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/security");
    let tmp = std::env::temp_dir().join(format!("tangent-tls-reload-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let (cert, key) = (tmp.join("cert.pem"), tmp.join("key.pem"));
    let install = |n: &str| {
        // Like a renewal client: write each file to the side, then move it into place.
        for (from, to) in [(format!("tls-key{n}.pem"), &key), (format!("tls-cert{n}.pem"), &cert)] {
            let side = tmp.join(format!(".{}", uuid::Uuid::new_v4()));
            std::fs::copy(fixtures.join(from), &side).unwrap();
            std::fs::rename(&side, to).unwrap();
        }
    };
    install("");
    let tls = Reloading::load(&cert, &key).unwrap();
    let a = app();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(serve_reloading(listener, a.router.clone(), tls.clone()));
    // A fresh client per request (no pooled connection), trusting only the certificate given.
    let served = |n: &'static str| {
        let fixtures = fixtures.clone();
        async move {
            let ca = reqwest::Certificate::from_pem(&std::fs::read(fixtures.join(format!("tls-cert{n}.pem"))).unwrap()).unwrap();
            let client = reqwest::Client::builder().add_root_certificate(ca).pool_max_idle_per_host(0).build().unwrap();
            client.get(format!("https://localhost:{port}/api/health")).send().await.is_ok_and(|r| r.status() == 200)
        }
    };
    let wait_for = |n: &'static str| {
        let served = &served;
        async move {
            for _ in 0..100 {
                if served(n).await {
                    return true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            false
        }
    };
    assert!(served("").await && !served("-2").await);

    // A renewed certificate on disk is picked up without a restart.
    let watcher = tls.watch(Some(std::time::Duration::from_millis(100)));
    install("-2");
    assert!(wait_for("-2").await, "the new certificate is served after the files change");
    assert!(!served("").await, "the old one is gone");
    watcher.abort();

    // SIGHUP reloads at once (no file polling here).
    #[cfg(unix)]
    {
        // Install the handler before raising the signal, so it never takes the default action.
        let _keep = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).unwrap();
        let watcher = tls.watch(None);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        install("");
        assert!(!served("").await, "nothing reloads until the signal");
        let mut ok = false;
        for _ in 0..20 {
            std::process::Command::new("kill").args(["-HUP", &std::process::id().to_string()]).status().unwrap();
            if wait_for("").await {
                ok = true;
                break;
            }
        }
        assert!(ok, "SIGHUP reloads the certificate");
        watcher.abort();
    }
    // A broken pair keeps the current one.
    std::fs::write(&key, "not a key").unwrap();
    assert!(tls.reload().is_err());
    assert!(served("").await);
    let _ = std::fs::remove_dir_all(tmp);
}

/// MEM-07 (wave 28 fix): admins see the IP allowlist but only owners change it.
#[tokio::test]
async fn mem_07_only_owners_change_the_ip_allowlist() {
    let a = app();
    let office = Via { ip: Some("203.0.113.40"), ..Default::default() };
    let (s, _) = a.send_from("GET", "/api/workspace/ip-allowlist", Some(&a.admin_token), None, &office).await;
    assert_eq!(s, StatusCode::OK, "admins read it");
    let (s, body) = a.send_from("PUT", "/api/workspace/ip-allowlist", Some(&a.admin_token), Some(json!({ "ranges": ["203.0.113.0/24"] })), &office).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert!(body.to_string().contains("only workspace owners"), "{body}");
    let (s, body) = a.send_from("PUT", "/api/workspace/ip-allowlist", Some(&a.owner_token), Some(json!({ "ranges": ["203.0.113.0/24"] })), &office).await;
    assert_eq!(s, StatusCode::OK, "{body}");
}
