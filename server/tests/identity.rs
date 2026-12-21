//! Enterprise identity (docs/identity.md): SAML single sign-on against a local test identity
//! provider (SEC-11), domain claiming with a DNS stub (SEC-12), login-method restrictions
//! (SEC-04), SCIM 2.0 users, groups, role groups and admin overrides (SEC-13 to SEC-16, request
//! bodies from RFC 7643 and RFC 7644), and enterprise-managed MCP sign-in (API-34).
//!
//! The SAML fixtures in `fixtures/identity/` were signed by `make-saml.py` with libxml2's
//! exclusive canonicalization and OpenSSL, not by the server's own code.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use tangent_server::auth::{self, AuthConfig, Email, Mailer};
use tangent_server::compat::Config;
use tangent_server::identity::dns::Static;
use tangent_server::identity::xmldsig;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const PUBLIC: &str = "https://tangent.example";
const IDP: &str = "https://idp.acme.test/saml";

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/identity/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

struct App {
    router: Router,
    store: Arc<Store>,
    dns: Arc<Static>,
    sent: Arc<Mutex<Vec<Email>>>,
    owner: String,
    owner_token: String,
    #[allow(dead_code)]
    admin: String,
    admin_token: String,
    member: String,
    member_token: String,
    team: String,
}

fn app() -> App {
    let (mailer, sent) = Mailer::capture();
    let store = Store::open_memory().unwrap();
    store.set_now(Some(t0()));
    store.set_allow_private_outbound(true);
    let owner = store.create_user("Olive Owner", Some("olive@example.com"), "#123").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#456").unwrap();
    auth::set_role(&store, &admin, "admin").unwrap();
    let member = store.create_user("Max Member", Some("max@example.com"), "#789").unwrap();
    auth::set_role(&store, &member, "member").unwrap();
    let (team, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let owner_token = store.create_token(&owner, "native").unwrap();
    let admin_token = store.create_token(&admin, "native").unwrap();
    let member_token = store.create_token(&member, "native").unwrap();
    let store = Arc::new(store);
    let dns = Arc::new(Static::new());
    let mut config = AuthConfig::new(Some(PUBLIC.into()), "http://tangent.test", mailer).with_server_name("Acme");
    config.dns = Some(dns.clone());
    App { router: router_full(store.clone(), Config::new(PUBLIC), config), store, dns, sent, owner, owner_token, admin, admin_token, member, member_token, team }
}

/// 2027-01-15T10:01:00Z: a minute after the fixtures were issued.
fn t0() -> i64 {
    tangent_server::time::parse_ts("2027-01-15T10:01:00Z").unwrap()
}

impl App {
    async fn raw(&self, method: &str, path: &str, token: Option<&str>, content_type: &str, body: String) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", content_type);
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let mut req = req.body(Body::from(body)).unwrap();
        req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::from(([203, 0, 113, 5], 50_000))));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn send(&self, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        let (s, _, text) = self.raw(method, path, token, "application/json", body.map(|b| b.to_string()).unwrap_or_default()).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn scim(&self, method: &str, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, h, text) = self.raw(method, &format!("/scim/v2{path}"), Some(token), "application/scim+json", body.map(|b| b.to_string()).unwrap_or_default()).await;
        if !text.is_empty() {
            assert_eq!(h["content-type"], "application/scim+json", "{path}: {text}");
        }
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// Post a SAML response to the ACS: (status, page HTML).
    async fn acs(&self, xml: &str) -> (StatusCode, String) {
        let form = serde_urlencoded::to_string([("SAMLResponse", STANDARD.encode(xml)), ("RelayState", String::new())]).unwrap();
        let (s, _, text) = self.raw("POST", "/auth/saml/acs", None, "application/x-www-form-urlencoded", form).await;
        (s, text)
    }

    /// Add the test identity provider, claim acme.test for it and turn SAML on.
    async fn saml_ready(&self) -> String {
        let (s, v) = self.send("POST", "/api/identity/idps", Some(&self.owner_token), Some(json!({ "name": "Acme Okta", "metadata_xml": fixture("idp-metadata.xml") }))).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let idp = v["identity_providers"][0]["id"].as_str().unwrap().to_string();
        self.claim("acme.test", Some(&idp)).await;
        let (s, v) = self.send("PUT", "/api/identity/settings", Some(&self.owner_token), Some(json!({ "saml_enabled": true }))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        idp
    }

    async fn claim(&self, domain: &str, idp: Option<&str>) {
        let (s, v) = self.send("POST", "/api/identity/domains", Some(&self.owner_token), Some(json!({ "domain": domain, "idp_id": idp }))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let record = v["domains"].as_array().unwrap().iter().find(|d| d["domain"] == domain).unwrap()["record"]["value"].as_str().unwrap().to_string();
        self.dns.set(domain, &["v=spf1 -all", &record]);
        let (s, v) = self.send("POST", &format!("/api/identity/domains/{domain}/verify"), Some(&self.owner_token), None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }

    /// Sign in by emailed code: the status and body of the verify call. Someone the sign-in
    /// method policy refuses gets the same answer from start as an unknown address and no code:
    /// then 403 `no_code_sent`.
    async fn email_sign_in(&self, email: &str) -> (StatusCode, Value) {
        let before = self.sent.lock().unwrap().len();
        let (s, v) = self.send("POST", "/api/auth/email/start", None, Some(json!({ "email": email }))).await;
        assert_eq!(s, StatusCode::OK);
        static UNKNOWN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = UNKNOWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (_, unknown) = self.send("POST", "/api/auth/email/start", None, Some(json!({ "email": format!("nobody-{n}@unknown.invalid") }))).await;
        assert_eq!(v, unknown, "the answer never reveals whether {email} has an account or is refused");
        let pending: i64 = self.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM email_logins l JOIN users u ON u.id = l.user_id WHERE lower(u.email) = ?1 AND l.used_at IS NULL", [email], |r| r.get(0))).unwrap();
        if pending == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            assert_eq!(self.sent.lock().unwrap().len(), before, "no email for {email}");
            return (StatusCode::FORBIDDEN, json!({ "error": { "code": "no_code_sent" } }));
        }
        let mut code = None;
        for _ in 0..400 {
            if let Some(m) = self.sent.lock().unwrap().get(before) {
                let at = m.body.find("code is ").expect("a code") + "code is ".len();
                code = Some(m.body[at..at + 6].to_string());
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let code = code.expect("a sign-in email");
        self.send("POST", "/api/auth/email/verify", None, Some(json!({ "email": email, "code": code }))).await
    }

    fn user_by_email(&self, email: &str) -> Option<(String, String, String, bool, Option<String>, Option<String>)> {
        self.store.with_conn(|c| {
            c.query_row("SELECT id, name, role, active, avatar_url, handle FROM users WHERE lower(email) = ?1", [email], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).ok()
        })
    }

    /// The JWT bearer grant at `/oauth/token` (API-34).
    async fn exchange(&self, assertion: String, client: String) -> (StatusCode, Value) {
        let form = serde_urlencoded::to_string([("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", assertion.as_str()), ("client_id", client.as_str())]).unwrap();
        let (s, _, text) = self.raw("POST", "/oauth/token", None, "application/x-www-form-urlencoded", form).await;
        (s, serde_json::from_str::<Value>(&text).unwrap_or(Value::Null))
    }

    fn audit_kinds(&self) -> Vec<String> {
        self.store.with_conn(|c| c.prepare("SELECT type FROM audit_events ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap())
    }
}

fn token_from_page(html: &str) -> String {
    let at = html.find("<span>Token</span><code>").expect("a token on the page") + "<span>Token</span><code>".len();
    html[at..].split('<').next().unwrap().to_string()
}

/// Inflate the stored blocks `deflate_stored` writes.
fn inflate_stored(mut d: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    loop {
        let last = d[0] & 1 == 1;
        let len = u16::from_le_bytes([d[1], d[2]]) as usize;
        out.extend_from_slice(&d[5..5 + len]);
        d = &d[5 + len..];
        if last {
            return out;
        }
    }
}

// ---- a test identity provider that signs at run time --------------------------------------

const SAMLP: &str = "urn:oasis:names:tc:SAML:2.0:protocol";
const SAML: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
const DS: &str = "http://www.w3.org/2000/09/xmldsig#";

struct Assert<'a> {
    id: &'a str,
    email: &'a str,
    in_response_to: Option<&'a str>,
    audience: &'a str,
    issuer: &'a str,
    attrs: &'a [(&'a str, &'a str)],
    not_after: &'a str,
}

impl Default for Assert<'_> {
    fn default() -> Self {
        Assert { id: "_rt1", email: "zoe@acme.test", in_response_to: None, audience: "https://tangent.example/auth/saml/metadata", issuer: IDP, attrs: &[], not_after: "2027-01-15T10:05:00Z" }
    }
}

fn assertion_xml(a: &Assert<'_>, ns: bool, sig: &str) -> String {
    let irt = a.in_response_to.map(|i| format!(r#" InResponseTo="{i}""#)).unwrap_or_default();
    let xmlns = if ns { format!(r#" xmlns:saml="{SAML}""#) } else { String::new() };
    let attrs: String = a.attrs.iter().map(|(k, v)| format!(r#"<saml:Attribute Name="{k}"><saml:AttributeValue>{v}</saml:AttributeValue></saml:Attribute>"#)).collect();
    format!(
        r#"<saml:Assertion{xmlns} Version="2.0" ID="{id}" IssueInstant="2027-01-15T10:00:00Z"><saml:Issuer>{issuer}</saml:Issuer>{sig}<saml:Subject><saml:NameID>{email}</saml:NameID><saml:SubjectConfirmation Method="urn:oasis:names:tc:SAML:2.0:cm:bearer"><saml:SubjectConfirmationData NotOnOrAfter="{na}" Recipient="https://tangent.example/auth/saml/acs"{irt}/></saml:SubjectConfirmation></saml:Subject><saml:Conditions NotBefore="2027-01-15T09:59:00Z" NotOnOrAfter="{na}"><saml:AudienceRestriction><saml:Audience>{aud}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:AttributeStatement>{attrs}</saml:AttributeStatement></saml:Assertion>"#,
        id = a.id,
        issuer = a.issuer,
        email = a.email,
        na = a.not_after,
        aud = a.audience,
    )
}

fn c14n_root(xml: &str) -> String {
    let doc = xmldsig::parse(xml).unwrap();
    xmldsig::exc_c14n(xml, doc.root_element(), None, &[], false)
}

fn sign_rsa(data: &[u8]) -> String {
    let key = ring::signature::RsaKeyPair::from_pkcs8(&std::fs::read(format!("{}/tests/fixtures/identity/idp-key.pk8", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), data, &mut sig).unwrap();
    STANDARD.encode(sig)
}

fn signed_response(a: &Assert<'_>) -> String {
    let digest = STANDARD.encode(Sha256::digest(c14n_root(&assertion_xml(a, true, "")).as_bytes()));
    let si = format!(
        r##"<ds:SignedInfo xmlns:ds="{DS}"><ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/><ds:SignatureMethod Algorithm="http://www.w3.org/2001/04/xmldsig-more#rsa-sha256"/><ds:Reference URI="#{id}"><ds:Transforms><ds:Transform Algorithm="http://www.w3.org/2000/09/xmldsig#enveloped-signature"/><ds:Transform Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/></ds:Transforms><ds:DigestMethod Algorithm="http://www.w3.org/2001/04/xmlenc#sha256"/><ds:DigestValue>{digest}</ds:DigestValue></ds:Reference></ds:SignedInfo>"##,
        id = a.id
    );
    let value = sign_rsa(c14n_root(&si).as_bytes());
    let sig = format!(r#"<ds:Signature xmlns:ds="{DS}">{}<ds:SignatureValue>{value}</ds:SignatureValue></ds:Signature>"#, si.replacen(&format!(r#" xmlns:ds="{DS}""#), "", 1));
    format!(
        r#"<samlp:Response xmlns:samlp="{SAMLP}" xmlns:saml="{SAML}" ID="_r{id}" Version="2.0" IssueInstant="2027-01-15T10:00:00Z" Destination="https://tangent.example/auth/saml/acs"><saml:Issuer>{issuer}</saml:Issuer><samlp:Status><samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Success"/></samlp:Status>{body}</samlp:Response>"#,
        id = a.id,
        issuer = a.issuer,
        body = assertion_xml(a, false, &sig)
    )
}

// ---- SEC-11: SAML single sign-on ----------------------------------------------------------

#[tokio::test]
async fn saml_signs_in_through_the_identity_provider_for_the_domain_and_creates_accounts() {
    let app = app();
    // The service provider's details and metadata.
    let (s, v) = app.send("GET", "/api/identity", Some(&app.admin_token), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["sp"]["acs_url"], "https://tangent.example/auth/saml/acs");
    assert_eq!(v["sp"]["entity_id"], "https://tangent.example/auth/saml/metadata");
    assert_eq!(app.send("GET", "/api/identity", Some(&app.member_token), None).await.0, StatusCode::FORBIDDEN);
    let (s, _, meta) = app.raw("GET", "/auth/saml/metadata", None, "text/plain", String::new()).await;
    assert_eq!(s, StatusCode::OK);
    assert!(meta.contains(r#"entityID="https://tangent.example/auth/saml/metadata""#) && meta.contains(r#"Location="https://tangent.example/auth/saml/acs""#), "{meta}");
    // SAML can't be turned on without an identity provider.
    assert_eq!(app.send("PUT", "/api/identity/settings", Some(&app.owner_token), Some(json!({ "saml_enabled": true }))).await.0, StatusCode::BAD_REQUEST);

    let idp = app.saml_ready().await;
    let (_, v) = app.send("GET", "/api/identity", Some(&app.admin_token), None).await;
    let p = &v["identity_providers"][0];
    assert_eq!(p["entity_id"], IDP);
    assert_eq!(p["sso_url"], "https://idp.acme.test/sso", "HTTP-Redirect is preferred");
    assert_eq!(p["domains"], json!(["acme.test"]));
    assert!(p["certificates"][0]["sha256"].as_str().unwrap().len() == 95);
    // A second identity provider for another domain (several IdPs mapped by email domain).
    let beta_meta = fixture("idp-metadata.xml").replace(IDP, "https://idp.beta.test/saml").replace("https://idp.acme.test/sso", "https://login.beta.test/sso");
    let (s, v) = app.send("POST", "/api/identity/idps", Some(&app.owner_token), Some(json!({ "name": "Beta Entra", "metadata_xml": beta_meta }))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let beta = v["identity_providers"].as_array().unwrap().iter().find(|p| p["name"] == "Beta Entra").unwrap()["id"].as_str().unwrap().to_string();
    app.claim("beta.test", Some(&beta)).await;
    assert_eq!(app.send("POST", "/api/identity/idps", Some(&app.owner_token), Some(json!({ "name": "Dup", "metadata_xml": fixture("idp-metadata.xml") }))).await.0, StatusCode::CONFLICT);
    assert_eq!(app.send("POST", "/api/identity/idps", Some(&app.owner_token), Some(json!({ "name": "Bad", "metadata_xml": "<x/>" }))).await.0, StatusCode::BAD_REQUEST);

    // Continue with single sign-on: the address's domain picks the identity provider.
    let (s, h, _) = app.raw("GET", "/auth/saml/start?email=Zoe%40Acme.test", None, "text/plain", String::new()).await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    let location = h["location"].to_str().unwrap().to_string();
    assert!(location.starts_with("https://idp.acme.test/sso?SAMLRequest="), "{location}");
    let q: std::collections::HashMap<String, String> = serde_urlencoded::from_str(location.split_once('?').unwrap().1).unwrap();
    let request = String::from_utf8(inflate_stored(&STANDARD.decode(&q["SAMLRequest"]).unwrap())).unwrap();
    assert!(request.contains(r#"AssertionConsumerServiceURL="https://tangent.example/auth/saml/acs""#) && request.contains("<saml:Issuer>https://tangent.example/auth/saml/metadata</saml:Issuer>"), "{request}");
    let request_id = request.split(r#" ID=""#).nth(1).unwrap().split('"').next().unwrap().to_string();
    let (s, h, _) = app.raw("GET", "/auth/saml/start?email=kim%40beta.test", None, "text/plain", String::new()).await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    assert!(h["location"].to_str().unwrap().starts_with("https://login.beta.test/sso?SAMLRequest="));
    let (s, _, page) = app.raw("GET", "/auth/saml/start?email=kim%40nowhere.test", None, "text/plain", String::new()).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(page.contains("Single sign-on isn"));
    let (s, _, page) = app.raw("GET", "/auth/saml", None, "text/plain", String::new()).await;
    assert_eq!(s, StatusCode::OK);
    assert!(page.contains("Continue with single sign-on") && page.contains("Work email"));
    let (_, methods) = app.send("GET", "/api/auth/methods", None, None).await;
    assert_eq!(methods["saml"], true);

    // An IdP-initiated response, signed by libxml2 + OpenSSL: the first sign-in creates the account.
    let (s, page) = app.acs(&fixture("response-signed-assertion.xml")).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert!(page.contains("Your account was created with single sign-on as") && page.contains("zoe@acme.test"), "{page}");
    let token = token_from_page(&page);
    let (s, me) = app.send("GET", "/api/me", Some(&token), None).await;
    assert_eq!(s, StatusCode::OK, "{me}");
    let (zoe, name, role, active, avatar, handle) = app.user_by_email("zoe@acme.test").unwrap();
    assert_eq!((name.as_str(), role.as_str(), active), ("Zoë Krämer & Co", "member", true), "firstName + lastName, a member");
    assert_eq!(avatar.as_deref(), Some("https://img.acme.test/zoe.png"));
    assert!(handle.as_deref().is_some_and(|h| h.starts_with("zo.kr")), "{handle:?}");
    let (_, sessions) = app.send("GET", "/api/sessions", Some(&token), None).await;
    assert_eq!(sessions["sessions"][0]["method"], "saml");
    // The same assertion again is refused.
    let (s, page) = app.acs(&fixture("response-signed-assertion.xml")).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert!(page.contains("already used"));
    // Tampered, wrapped and unsigned responses are refused and create nobody.
    for (f, why) in [("response-tampered.xml", "changed after signing"), ("response-wrapped.xml", "exactly one assertion"), ("response-unsigned.xml", "not signed")] {
        let (s, page) = app.acs(&fixture(f)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{f}");
        assert!(page.contains(why), "{f}: {page}");
    }
    assert!(app.user_by_email("mallory@acme.test").is_none());
    // A whole-response signature works too; `name` and then `displayName` fill the name.
    let (s, page) = app.acs(&fixture("response-signed-response.xml")).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert_eq!(app.user_by_email("ola@acme.test").unwrap().1, "Ola Nordmann");
    let (s, _) = app.acs(&fixture("response-display-name.xml")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(app.user_by_email("sam@acme.test").unwrap().1, "Sam Rivera");

    // An SP-initiated sign-in answers the request Tangent sent; later sign-ins don't change the profile.
    let xml = signed_response(&Assert { id: "_rt-sp", in_response_to: Some(&request_id), attrs: &[("name", "Zoe Renamed")], ..Default::default() });
    let (s, page) = app.acs(&xml).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert!(page.contains("Signed in with single sign-on as"));
    assert_eq!(app.user_by_email("zoe@acme.test").unwrap().1, "Zoë Krämer & Co");
    // The request was answered once.
    let xml = signed_response(&Assert { id: "_rt-sp2", in_response_to: Some(&request_id), ..Default::default() });
    let (s, page) = app.acs(&xml).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert!(page.contains("answers a request Tangent didn"));
    // Wrong audience, expired, another provider's domain.
    let (s, page) = app.acs(&signed_response(&Assert { id: "_rt-aud", audience: "https://other.example", ..Default::default() })).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert!(page.contains("another audience"));
    let (s, page) = app.acs(&signed_response(&Assert { id: "_rt-old", not_after: "2027-01-15T09:30:00Z", ..Default::default() })).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{page}");
    let (s, page) = app.acs(&signed_response(&Assert { id: "_rt-beta", email: "kim@beta.test", ..Default::default() })).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "acme's IdP can't sign in beta.test people");
    assert!(page.contains("tied to this identity provider"));
    assert!(app.user_by_email("kim@beta.test").is_none());
    // A suspended person can't sign in.
    app.store.with_conn(|c| c.execute("UPDATE users SET active = 0 WHERE id = ?1", [&zoe])).unwrap();
    let (s, _) = app.acs(&signed_response(&Assert { id: "_rt-susp", ..Default::default() })).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // Removing the identity provider: its domain stays claimed, but SSO no longer applies there.
    let (s, _) = app.send("DELETE", &format!("/api/identity/idps/{idp}"), Some(&app.owner_token), None).await;
    assert_eq!(s, StatusCode::OK);
    let kinds = app.audit_kinds();
    for k in ["security.idp_added", "security.domain_verified", "security.login_methods_changed", "member.joined", "auth.signin", "security.idp_removed"] {
        assert!(kinds.iter().any(|x| x == k), "{k} in {kinds:?}");
    }
}

// ---- SEC-12: domain claiming --------------------------------------------------------------

#[tokio::test]
async fn domains_are_claimed_by_dns_txt_and_unclaimed_domains_keep_other_sign_in() {
    let app = app();
    let (s, v) = app.send("POST", "/api/identity/domains", Some(&app.owner_token), Some(json!({ "domain": "@Acme.Test." }))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let d = &v["domains"][0];
    assert_eq!(d["domain"], "acme.test");
    assert_eq!(d["verified"], false);
    assert_eq!(d["record"]["type"], "TXT");
    let value = d["record"]["value"].as_str().unwrap().to_string();
    assert!(value.starts_with("tangent-domain-verification="), "{value}");
    assert_eq!(app.send("POST", "/api/identity/domains", Some(&app.owner_token), Some(json!({ "domain": "acme.test" }))).await.0, StatusCode::CONFLICT);
    assert_eq!(app.send("POST", "/api/identity/domains", Some(&app.owner_token), Some(json!({ "domain": "not a domain" }))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(app.send("POST", "/api/identity/domains", Some(&app.member_token), Some(json!({ "domain": "x.test" }))).await.0, StatusCode::FORBIDDEN);
    // No record yet, then a wrong one: not claimed.
    let (s, v) = app.send("POST", "/api/identity/domains/acme.test/verify", Some(&app.owner_token), None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"]["message"].as_str().unwrap().contains("No TXT record"));
    app.dns.set("acme.test", &["tangent-domain-verification=someone-else"]);
    assert_eq!(app.send("POST", "/api/identity/domains/acme.test/verify", Some(&app.owner_token), None).await.0, StatusCode::CONFLICT);
    let (_, v) = app.send("GET", "/api/identity", Some(&app.admin_token), None).await;
    assert!(v["domains"][0]["check_error"].as_str().unwrap().contains("No TXT record"));
    // The right record among others: claimed.
    app.dns.set("acme.test", &["google-site-verification=abc", &value]);
    let (s, v) = app.send("POST", "/api/identity/domains/acme.test/verify", Some(&app.owner_token), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["domains"][0]["verified"], true);
    assert!(v["domains"][0]["verified_at"].is_string());

    // A claimed domain tied to an identity provider: with SAML on, its people must use SAML.
    let (_, v) = app.send("POST", "/api/identity/idps", Some(&app.owner_token), Some(json!({ "name": "Acme", "metadata_xml": fixture("idp-metadata.xml") }))).await;
    let idp = v["identity_providers"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(app.send("PATCH", "/api/identity/domains/acme.test", Some(&app.owner_token), Some(json!({ "idp_id": idp }))).await.0, StatusCode::OK);
    let pat = app.store.create_user("Pat Acme", Some("pat@acme.test"), "#111").unwrap();
    assert_eq!(app.email_sign_in("pat@acme.test").await.0, StatusCode::OK, "SAML still off");
    assert_eq!(app.send("PUT", "/api/identity/settings", Some(&app.owner_token), Some(json!({ "saml_enabled": true }))).await.0, StatusCode::OK);
    let (s, v) = app.email_sign_in("pat@acme.test").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    let why = app.store.with_conn(|c| tangent_server::identity::policy::refusal(c, &pat, "email")).unwrap().unwrap();
    assert!(why.contains("acme.test sign in with single sign-on"), "{why}");
    // Other (unclaimed) domains: refused unless the admin permits non-SSO logins for them.
    let (s, v) = app.email_sign_in("max@example.com").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(app.send("PUT", "/api/identity/settings", Some(&app.owner_token), Some(json!({ "allow_other_domains": true }))).await.0, StatusCode::OK);
    assert_eq!(app.email_sign_in("max@example.com").await.0, StatusCode::OK);
    assert_eq!(app.email_sign_in("pat@acme.test").await.0, StatusCode::FORBIDDEN, "claimed domains stay SSO-only");
    // Owners keep every method.
    assert_eq!(app.email_sign_in("olive@example.com").await.0, StatusCode::OK);
    let _ = pat;
    // An unverified domain tied to an IdP doesn't force SSO.
    assert_eq!(app.send("POST", "/api/identity/domains", Some(&app.owner_token), Some(json!({ "domain": "gamma.test", "idp_id": idp }))).await.0, StatusCode::OK);
    app.store.create_user("Gil Gamma", Some("gil@gamma.test"), "#222").unwrap();
    assert_eq!(app.email_sign_in("gil@gamma.test").await.0, StatusCode::OK);
    // Removing the claim.
    assert_eq!(app.send("DELETE", "/api/identity/domains/acme.test", Some(&app.owner_token), None).await.0, StatusCode::OK);
    assert_eq!(app.email_sign_in("pat@acme.test").await.0, StatusCode::OK);
    let kinds = app.audit_kinds();
    for k in ["security.domain_added", "security.domain_changed", "security.domain_verified", "security.domain_removed"] {
        assert!(kinds.iter().any(|x| x == k), "{k}");
    }
}

// ---- SEC-04: restrict login methods -------------------------------------------------------

#[tokio::test]
async fn admins_restrict_sign_in_methods_and_owners_keep_every_method() {
    let app = app();
    let (_, v) = app.send("GET", "/api/identity", Some(&app.admin_token), None).await;
    assert_eq!(v["methods"], json!({ "email": true, "google": true, "passkey": true, "saml": true }));
    assert_eq!(app.send("PUT", "/api/identity/settings", Some(&app.member_token), Some(json!({ "methods": { "email": false } }))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(app.send("PUT", "/api/identity/settings", Some(&app.owner_token), Some(json!({ "methods": { "email": false, "google": false, "passkey": false, "saml": false } }))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(app.send("PUT", "/api/identity/settings", Some(&app.owner_token), Some(json!({ "methods": { "fax": true } }))).await.0, StatusCode::BAD_REQUEST);
    let (s, v) = app.send("PUT", "/api/identity/settings", Some(&app.owner_token), Some(json!({ "methods": { "email": false } }))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["methods"]["email"], false);
    // A member and an admin may no longer sign in by email; the owner (top role) still may.
    let (s, v) = app.email_sign_in("max@example.com").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    let why = app.store.with_conn(|c| tangent_server::identity::policy::refusal(c, &app.member, "email")).unwrap().unwrap();
    assert!(why.contains("an emailed code or link"), "{why}");
    assert_eq!(app.email_sign_in("ada@example.com").await.0, StatusCode::FORBIDDEN);
    assert_eq!(app.email_sign_in("olive@example.com").await.0, StatusCode::OK);
    // Existing sessions keep working (the rule applies to the next sign-in).
    assert_eq!(app.send("GET", "/api/me", Some(&app.member_token), None).await.0, StatusCode::OK);
    // Guests invited directly are outside the restriction.
    let guest = app.store.create_user("Gus Guest", Some("gus@outside.test"), "#333").unwrap();
    auth::set_role(&app.store, &guest, "guest").unwrap();
    assert_eq!(app.email_sign_in("gus@outside.test").await.0, StatusCode::OK);
    // An invite is an email sign-in too: refused for a member, fine for a guest.
    for (email, role, want) in [("new@example.com", "member", StatusCode::FORBIDDEN), ("newguest@example.com", "guest", StatusCode::OK)] {
        let (s, v) = app.send("POST", "/api/invites", Some(&app.admin_token), Some(json!({ "emails": [email], "role": role }))).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let code = v["invites"][0]["link"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
        let (s, v) = app.send("POST", &format!("/api/invites/{code}/accept"), None, Some(json!({ "name": "New" }))).await;
        assert_eq!(s, want, "{email}: {v}");
    }
    // The rule for each method, as the sign-in paths ask it.
    app.store
        .with_conn(|c| {
            use tangent_server::identity::policy::refusal;
            assert!(refusal(c, &app.member, "email")?.is_some());
            assert!(refusal(c, &app.member, "passkey")?.is_none());
            assert!(refusal(c, &app.owner, "email")?.is_none());
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();
    // Allowing it again.
    assert_eq!(app.send("PUT", "/api/identity/settings", Some(&app.owner_token), Some(json!({ "methods": { "email": true } }))).await.0, StatusCode::OK);
    assert_eq!(app.email_sign_in("max@example.com").await.0, StatusCode::OK);
    assert!(app.audit_kinds().iter().filter(|k| *k == "security.login_methods_changed").count() >= 2);
}

// ---- SEC-13: SCIM users -------------------------------------------------------------------

async fn scim_on(app: &App) -> String {
    app.claim("example.com", None).await;
    let (s, v) = app.send("POST", "/api/identity/scim/token", Some(&app.owner_token), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let token = v["token"].as_str().unwrap().to_string();
    assert!(token.starts_with("tangent_scim_"));
    assert_eq!(v["scim"]["base_url"], "https://tangent.example/scim/v2");
    let (s, _) = app.scim("GET", "/Users", &token, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "SCIM is off until turned on");
    assert_eq!(app.send("PUT", "/api/identity/scim", Some(&app.owner_token), Some(json!({ "enabled": true }))).await.0, StatusCode::OK);
    token
}

/// RFC 7643 section 8.2's full user, adapted to a claimed domain.
fn bjensen() -> Value {
    json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User", "urn:ietf:params:scim:schemas:extension:enterprise:2.0:User"],
        "externalId": "701984",
        "userName": "bjensen@example.com",
        "name": { "formatted": "Ms. Barbara J Jensen, III", "familyName": "Jensen", "givenName": "Barbara", "middleName": "Jane", "honorificPrefix": "Ms.", "honorificSuffix": "III" },
        "displayName": "Babs Jensen",
        "nickName": "Babs",
        "emails": [{ "value": "bjensen@example.com", "type": "work", "primary": true }, { "value": "babs@jensen.org", "type": "home" }],
        "photos": [{ "value": "https://photos.example.com/profilephoto/72930000000Ccne/F", "type": "photo" }],
        "userType": "Employee",
        "title": "Tour Guide",
        "active": true,
        "urn:ietf:params:scim:schemas:extension:enterprise:2.0:User": { "employeeNumber": "701984", "department": "Tour Operations" }
    })
}

#[tokio::test]
async fn scim_creates_updates_and_deactivates_people() {
    let app = app();
    assert_eq!(app.scim("GET", "/Users", "nope", None).await.0, StatusCode::UNAUTHORIZED);
    let token = scim_on(&app).await;
    let (s, cfg) = app.scim("GET", "/ServiceProviderConfig", &token, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(cfg["patch"]["supported"], true);
    assert_eq!(app.scim("GET", "/ResourceTypes", &token, None).await.1["totalResults"], 2);
    // Default teams for provisioned people.
    assert_eq!(app.send("PUT", "/api/identity/scim", Some(&app.owner_token), Some(json!({ "default_teams": [app.team] }))).await.0, StatusCode::OK);

    let (s, u) = app.scim("POST", "/Users", &token, Some(bjensen())).await;
    assert_eq!(s, StatusCode::CREATED, "{u}");
    let id = u["id"].as_str().unwrap().to_string();
    assert_eq!(u["userName"], "bjensen@example.com");
    assert_eq!(u["name"]["givenName"], "Barbara");
    assert_eq!(u["externalId"], "701984");
    assert_eq!(u["displayName"], "babs.jensen");
    assert_eq!(u["active"], true);
    assert_eq!(u["photos"][0]["value"], "https://photos.example.com/profilephoto/72930000000Ccne/F");
    let (_, name, role, active, avatar, handle) = app.user_by_email("bjensen@example.com").unwrap();
    assert_eq!((name.as_str(), role.as_str(), active, handle.as_deref()), ("Barbara Jensen", "member", true, Some("babs.jensen")));
    assert!(avatar.is_some());
    let in_team: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM team_members WHERE team_id = ?1 AND user_id = ?2", [&app.team, &id], |r| r.get(0))).unwrap();
    assert_eq!(in_team, 1, "joined the default team");
    // Unclaimed domain, duplicate, missing userName.
    let (s, e) = app.scim("POST", "/Users", &token, Some(json!({ "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"], "userName": "x@unclaimed.test" }))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(e["schemas"][0], "urn:ietf:params:scim:api:messages:2.0:Error");
    assert!(e["detail"].as_str().unwrap().contains("not a claimed domain"));
    let (s, e) = app.scim("POST", "/Users", &token, Some(bjensen())).await;
    assert_eq!((s, e["scimType"].as_str()), (StatusCode::CONFLICT, Some("uniqueness")));
    // Filters identity providers use to match people.
    let (s, list) = app.scim("GET", "/Users?filter=userName%20eq%20%22BJensen%40example.com%22", &token, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list["schemas"][0], "urn:ietf:params:scim:api:messages:2.0:ListResponse");
    assert_eq!(list["totalResults"], 1);
    assert_eq!(list["Resources"][0]["id"], id.as_str());
    assert_eq!(app.scim("GET", "/Users?filter=externalId%20eq%20%22701984%22", &token, None).await.1["totalResults"], 1);
    assert_eq!(app.scim("GET", "/Users?filter=userName%20eq%20%22nobody%40example.com%22", &token, None).await.1["totalResults"], 0);
    assert_eq!(app.scim("GET", "/Users?filter=title%20eq%20%22x%22", &token, None).await.0, StatusCode::BAD_REQUEST);
    let (_, all) = app.scim("GET", "/Users?startIndex=1&count=2", &token, None).await;
    assert_eq!(all["itemsPerPage"], 2);
    assert_eq!(all["totalResults"], 3, "bjensen, Ada and Max: not the owner");
    // RFC 7644 PATCH: replace the name and photo, then the email.
    let (s, u) = app
        .scim("PATCH", &format!("/Users/{id}"), &token, Some(json!({ "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"], "Operations": [
            { "op": "replace", "path": "name.familyName", "value": "Jensen-Smith" },
            { "op": "replace", "value": { "photos": [{ "value": "https://photos.example.com/new.jpg", "primary": true }] } },
            { "op": "replace", "path": "emails[type eq \"work\"].value", "value": "barbara@example.com" }
        ]})))
        .await;
    assert_eq!(s, StatusCode::OK, "{u}");
    assert_eq!(u["userName"], "barbara@example.com");
    let (_, name, _, _, avatar, _) = app.user_by_email("barbara@example.com").unwrap();
    assert_eq!(name, "Barbara Jensen-Smith");
    assert_eq!(avatar.as_deref(), Some("https://photos.example.com/new.jpg"));
    // A move to an unclaimed domain is refused.
    let (s, _) = app.scim("PATCH", &format!("/Users/{id}"), &token, Some(json!({ "Operations": [{ "op": "replace", "path": "userName", "value": "b@unclaimed.test" }] }))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // A session to show deactivation ends it.
    let session = app.store.create_token(&id, "email sign-in").unwrap();
    assert_eq!(app.send("GET", "/api/me", Some(&session), None).await.0, StatusCode::OK);
    // Okta deactivates with `{"active": false}` in a value object.
    let (s, u) = app.scim("PATCH", &format!("/Users/{id}"), &token, Some(json!({ "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"], "Operations": [{ "op": "replace", "value": { "active": false } }] }))).await;
    assert_eq!((s, u["active"].as_bool()), (StatusCode::OK, Some(false)));
    assert_eq!(app.send("GET", "/api/me", Some(&session), None).await.0, StatusCode::UNAUTHORIZED, "suspension ends their sessions");
    assert!(!app.user_by_email("barbara@example.com").unwrap().3);
    // Entra reactivates with a path and a string boolean.
    let (s, u) = app.scim("PATCH", &format!("/Users/{id}"), &token, Some(json!({ "Operations": [{ "op": "Replace", "path": "active", "value": "True" }] }))).await;
    assert_eq!((s, u["active"].as_bool()), (StatusCode::OK, Some(true)));
    // PUT replaces the resource.
    let mut full = bjensen();
    full["userName"] = json!("barbara@example.com");
    full["name"] = json!({ "givenName": "Barb", "familyName": "Jensen" });
    full["emails"] = json!([]);
    let (s, u) = app.scim("PUT", &format!("/Users/{id}"), &token, Some(full)).await;
    assert_eq!(s, StatusCode::OK, "{u}");
    assert_eq!(app.user_by_email("barbara@example.com").unwrap().1, "Barb Jensen");
    // DELETE suspends; nothing is deleted.
    let (s, _, _) = app.raw("DELETE", &format!("/scim/v2/Users/{id}"), Some(&token), "application/scim+json", String::new()).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let after = app.user_by_email("barbara@example.com").unwrap();
    assert!(!after.3, "suspended, not deleted");
    assert_eq!(app.scim("GET", &format!("/Users/{id}"), &token, None).await.1["active"], false);
    assert_eq!(app.scim("GET", "/Users/does-not-exist", &token, None).await.0, StatusCode::NOT_FOUND);
    let kinds = app.audit_kinds();
    for k in ["scim.enabled", "scim.token_generated", "scim.user_provisioned", "scim.user_updated", "scim.user_suspended", "scim.user_reactivated"] {
        assert!(kinds.iter().any(|x| x == k), "{k}");
    }
    // A new token stops the old one.
    let (_, v) = app.send("POST", "/api/identity/scim/token", Some(&app.owner_token), None).await;
    assert_eq!(app.scim("GET", "/Users", &token, None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.scim("GET", "/Users", v["token"].as_str().unwrap(), None).await.0, StatusCode::OK);
}

// ---- SEC-14: group push to teams ----------------------------------------------------------

#[tokio::test]
async fn scim_groups_become_teams_by_import_or_name_mapping() {
    let app = app();
    let token = scim_on(&app).await;
    let mk = |user: &str| json!({ "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"], "userName": user, "name": { "givenName": user.split('@').next().unwrap(), "familyName": "Test" } });
    let mut ids = vec![];
    for u in ["ann@example.com", "ben@example.com", "cat@example.com"] {
        let (s, v) = app.scim("POST", "/Users", &token, Some(mk(u))).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        ids.push(v["id"].as_str().unwrap().to_string());
    }
    let (ann, ben, cat) = (ids[0].clone(), ids[1].clone(), ids[2].clone());
    let members_of = |team: &str| -> Vec<String> {
        let mut v: Vec<String> = app.store.with_conn(|c| c.prepare("SELECT user_id FROM team_members WHERE team_id = ?1").unwrap().query_map([team], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap());
        v.sort();
        v
    };
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };

    // Import: every team is listed as a group with its id.
    let (s, groups) = app.scim("GET", "/Groups?excludedAttributes=members", &token, None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(groups["Resources"].as_array().unwrap().iter().any(|g| g["id"] == app.team.as_str() && g["displayName"] == "Tangent" && g.get("members").is_none()));
    // Pushing to an imported team (PATCH on its id) links it; its members then follow the group.
    let (s, g) = app.scim("PATCH", &format!("/Groups/{}", app.team), &token, Some(json!({ "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"], "Operations": [{ "op": "replace", "path": "members", "value": [{ "value": ann }, { "value": ben }] }] }))).await;
    assert_eq!(s, StatusCode::OK, "{g}");
    assert_eq!(members_of(&app.team), sorted(vec![ann.clone(), ben.clone(), app.owner.clone()]), "the directory's list, plus the owner it can't see");
    // Every app learns the team is managed (synced `idp_group`), so it can hide Join and Leave.
    let synced = |team: &str| -> Value { app.store.bootstrap_for(&app.member).unwrap()["entities"]["teams"].as_array().unwrap().iter().find(|t| t["id"] == team).unwrap()["idp_group"].clone() };
    assert_eq!(synced(&app.team), json!("Tangent"));
    let op = app.store.ops_for(0, 100_000, &app.member).unwrap().into_iter().rev().find(|o| o.entity == "teams" && o.id == app.team).unwrap();
    assert_eq!(op.data.unwrap()["idp_group"], "Tangent", "sent as an op too");
    // Membership is now the identity provider's: joining or leaving by hand is refused.
    let m = json!({ "mutations": [{ "entity": "team_members", "id": "tm-manual", "kind": "create", "data": { "team_id": app.team, "user_id": app.member } }] });
    let (_, v) = app.send("POST", "/api/mutate", Some(&app.admin_token), Some(m)).await;
    assert!(v.to_string().contains("come from your identity provider"), "{v}");
    // RFC 7644 PATCH add and remove (Okta) and remove by filter (Entra).
    let (s, _) = app.scim("PATCH", &format!("/Groups/{}", app.team), &token, Some(json!({ "Operations": [{ "op": "add", "path": "members", "value": [{ "value": cat, "display": "Cat" }] }] }))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(members_of(&app.team).len(), 4);
    let (s, _) = app.scim("PATCH", &format!("/Groups/{}", app.team), &token, Some(json!({ "Operations": [{ "op": "remove", "path": format!("members[value eq \"{ann}\"]") }] }))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(members_of(&app.team), sorted(vec![ben.clone(), cat.clone(), app.owner.clone()]));
    // Name changes follow displayName.
    let (s, g) = app.scim("PATCH", &format!("/Groups/{}", app.team), &token, Some(json!({ "Operations": [{ "op": "replace", "value": { "id": app.team, "displayName": "Core Engineering" } }] }))).await;
    assert_eq!((s, g["displayName"].as_str()), (StatusCode::OK, Some("Core Engineering")));
    assert_eq!(synced(&app.team), json!("Core Engineering"));

    // A pushed group with no matching team creates one.
    let (s, g) = app.scim("POST", "/Groups", &token, Some(json!({ "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"], "displayName": "Design", "members": [{ "value": ann }] }))).await;
    assert_eq!(s, StatusCode::CREATED, "{g}");
    let design = g["id"].as_str().unwrap().to_string();
    assert_eq!(members_of(&design), vec![ann.clone()]);
    let (_, key): (String, String) = app.store.with_conn(|c| c.query_row("SELECT name, key FROM teams WHERE id = ?1", [&design], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert_eq!(key, "DESI");
    // A name that is taken gets a suffix.
    let (s, g) = app.scim("POST", "/Groups", &token, Some(json!({ "displayName": "Design" }))).await;
    assert_eq!((s, g["displayName"].as_str()), (StatusCode::CREATED, Some("Design (2)")));

    // Name mapping: a team's SCIM group mapping links it when that group is pushed.
    let (_, ops_team) = app.send("POST", "/api/mutate", Some(&app.owner_token), Some(json!({ "mutations": [{ "entity": "teams", "id": "team-ops", "kind": "create", "data": { "key": "OPS", "name": "Operations" } }] }))).await;
    assert!(ops_team.to_string().contains("team-ops"), "{ops_team}");
    assert_eq!(app.send("PUT", "/api/identity/scim/teams/team-ops", Some(&app.owner_token), Some(json!({ "group_name": "okta-ops-all" }))).await.0, StatusCode::OK);
    assert_eq!(app.send("PUT", &format!("/api/identity/scim/teams/{design}"), Some(&app.owner_token), Some(json!({ "group_name": "OKTA-OPS-ALL" }))).await.0, StatusCode::CONFLICT);
    let (s, g) = app.scim("POST", "/Groups", &token, Some(json!({ "displayName": "okta-ops-all", "externalId": "00g1", "members": [{ "value": cat }] }))).await;
    assert_eq!(s, StatusCode::CREATED, "{g}");
    assert_eq!(g["id"], "team-ops", "linked to the mapped team, not a new one");
    assert_eq!(members_of("team-ops"), sorted(vec![cat.clone(), app.owner.clone()]), "the owner who made it stays: SCIM can't see them");
    let (_, v) = app.send("GET", "/api/identity", Some(&app.admin_token), None).await;
    let row = v["scim"]["teams"].as_array().unwrap().iter().find(|t| t["team_id"] == "team-ops").unwrap().clone();
    assert_eq!((row["linked"].as_bool(), row["group_mapping"].as_str()), (Some(true), Some("okta-ops-all")));
    // PUT replaces the members.
    let (s, _) = app.scim("PUT", "/Groups/team-ops", &token, Some(json!({ "displayName": "okta-ops-all", "members": [{ "value": ann }, { "value": ben }] }))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(members_of("team-ops"), sorted(vec![ann.clone(), ben.clone(), app.owner.clone()]));

    // Deleting the group empties the team and makes it private; issues stay.
    let (s, _, _) = app.raw("DELETE", &format!("/scim/v2/Groups/{design}"), Some(&token), "application/scim+json", String::new()).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(members_of(&design).is_empty());
    let private: bool = app.store.with_conn(|c| c.query_row("SELECT private FROM teams WHERE id = ?1", [&design], |r| r.get(0))).unwrap();
    assert!(private);
    let as_admin: Value = app.store.bootstrap_for(&app.admin).unwrap()["entities"]["teams"].as_array().unwrap().iter().find(|t| t["id"] == design.as_str()).unwrap()["idp_group"].clone();
    assert!(as_admin.is_null(), "a deleted group's team (now private) is managed by hand again");
    // Disconnected without a delete: an admin unlinks it; the team keeps its members.
    assert_eq!(synced("team-ops"), json!("okta-ops-all"));
    assert_eq!(app.send("POST", "/api/identity/scim/teams/team-ops/unlink", Some(&app.owner_token), None).await.0, StatusCode::OK);
    assert!(synced("team-ops").is_null());
    assert_eq!(members_of("team-ops").len(), 3);
    let m = json!({ "mutations": [{ "entity": "team_members", "id": "tm-manual2", "kind": "create", "data": { "team_id": "team-ops", "user_id": app.member } }] });
    let (s, v) = app.send("POST", "/api/mutate", Some(&app.admin_token), Some(m)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(!v.to_string().contains("identity provider"), "managed by hand again: {v}");
    let kinds = app.audit_kinds();
    for k in ["scim.team_linked", "scim.team_unlinked", "scim.team_mapping_changed"] {
        assert!(kinds.iter().any(|x| x == k), "{k}");
    }
}

// ---- SEC-15: role groups ------------------------------------------------------------------

#[tokio::test]
async fn scim_role_groups_grant_owner_admin_and_guest_with_configurable_names() {
    let app = app();
    let token = scim_on(&app).await;
    let mut ids = vec![];
    for u in ["ann@example.com", "ben@example.com", "cat@example.com"] {
        let (_, v) = app.scim("POST", "/Users", &token, Some(json!({ "userName": u }))).await;
        ids.push(v["id"].as_str().unwrap().to_string());
    }
    let role = |id: &str| -> String { app.store.with_conn(|c| c.query_row("SELECT role FROM users WHERE id = ?1", [id], |r| r.get(0))).unwrap() };
    let teams_before: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM teams", [], |r| r.get(0))).unwrap();
    // Custom name for the admin group, set before it is first pushed.
    let (s, v) = app.send("PUT", "/api/identity/scim", Some(&app.owner_token), Some(json!({ "role_names": { "admin": "Okta Tangent Admins" } }))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let groups = v["scim"]["role_groups"].as_array().unwrap();
    assert_eq!(groups.iter().map(|g| g["group_name"].as_str().unwrap()).collect::<Vec<_>>(), vec!["tangent-owners", "Okta Tangent Admins", "tangent-guests"]);
    assert_eq!(app.send("PUT", "/api/identity/scim", Some(&app.owner_token), Some(json!({ "role_names": { "member": "x" } }))).await.0, StatusCode::BAD_REQUEST);

    let (s, g) = app.scim("POST", "/Groups", &token, Some(json!({ "displayName": "Okta Tangent Admins", "members": [{ "value": ids[0] }, { "value": ids[2] }] }))).await;
    assert_eq!(s, StatusCode::CREATED, "{g}");
    assert_eq!(g["id"], "role-admin");
    assert_eq!((role(&ids[0]).as_str(), role(&ids[2]).as_str()), ("admin", "admin"));
    let (s, g) = app.scim("POST", "/Groups", &token, Some(json!({ "displayName": "tangent-guests", "members": [{ "value": ids[1] }, { "value": ids[2] }] }))).await;
    assert_eq!(s, StatusCode::CREATED, "{g}");
    assert_eq!(role(&ids[1]), "guest");
    assert_eq!(role(&ids[2]), "admin", "the highest role group wins");
    let (s, _) = app.scim("POST", "/Groups", &token, Some(json!({ "displayName": "tangent-owners", "members": [{ "value": ids[0] }] }))).await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(role(&ids[0]), "owner");
    // Role groups don't create teams.
    let teams_after: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM teams", [], |r| r.get(0))).unwrap();
    assert_eq!(teams_before, teams_after);
    // Once linked, the name can't change in Tangent and roles can't be edited by hand.
    assert_eq!(app.send("PUT", "/api/identity/scim", Some(&app.owner_token), Some(json!({ "role_names": { "admin": "Other" } }))).await.0, StatusCode::BAD_REQUEST);
    let (s, v) = app.send("PATCH", &format!("/api/users/{}", app.member), Some(&app.owner_token), Some(json!({ "role": "admin" }))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("role groups"));
    // Renaming the group in the identity provider keeps the role.
    let (s, g) = app.scim("PATCH", "/Groups/role-admin", &token, Some(json!({ "Operations": [{ "op": "replace", "path": "displayName", "value": "Renamed Admins" }] }))).await;
    assert_eq!((s, g["displayName"].as_str()), (StatusCode::OK, Some("Renamed Admins")));
    assert_eq!(role(&ids[2]), "admin");
    // Leaving a group drops its role: cat stays a guest via the guests group.
    let (s, _) = app.scim("PATCH", "/Groups/role-admin", &token, Some(json!({ "Operations": [{ "op": "remove", "path": "members", "value": [{ "value": ids[2] }] }] }))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(role(&ids[2]), "guest");
    // Deleting the guests group makes its members members again.
    let (s, _, _) = app.raw("DELETE", "/scim/v2/Groups/role-guest", Some(&token), "application/scim+json", String::new()).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!((role(&ids[1]).as_str(), role(&ids[2]).as_str()), ("member", "member"));
    // A user's groups show their role groups.
    let (_, u) = app.scim("GET", &format!("/Users/{}", ids[0]), &token, None).await;
    assert!(u["groups"].as_array().unwrap().iter().any(|g| g["value"] == "role-owner"), "{u}");
    let kinds = app.audit_kinds();
    for k in ["scim.role_group_linked", "scim.role_changed", "scim.role_group_unlinked", "scim.settings_changed"] {
        assert!(kinds.iter().any(|x| x == k), "{k}");
    }
}

// ---- SEC-16: admin overrides --------------------------------------------------------------

#[tokio::test]
async fn scim_overrides_manual_suspension_default_teams_and_guests_outside_the_idp() {
    let app = app();
    let token = scim_on(&app).await;
    // While SCIM is on, admins can't suspend by hand...
    let (s, v) = app.send("PATCH", &format!("/api/users/{}", app.member), Some(&app.admin_token), Some(json!({ "active": false }))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("manual suspension override"));
    // ...until an owner turns on the override (SCIM settings are an owner's, MEM-07), which lets
    // only that owner do it.
    let (s, v) = app.send("PUT", "/api/identity/scim", Some(&app.owner_token), Some(json!({ "override": true }))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["scim"]["override_by_name"], "Olive Owner");
    assert_eq!(app.send("PATCH", &format!("/api/users/{}", app.member), Some(&app.admin_token), Some(json!({ "active": false }))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(app.send("PATCH", &format!("/api/users/{}", app.member), Some(&app.owner_token), Some(json!({ "active": false }))).await.0, StatusCode::OK);
    assert_eq!(app.send("PUT", "/api/identity/scim", Some(&app.owner_token), Some(json!({ "override": false }))).await.0, StatusCode::OK);
    assert_eq!(app.send("PATCH", &format!("/api/users/{}", app.member), Some(&app.admin_token), Some(json!({ "active": true }))).await.0, StatusCode::FORBIDDEN);

    // Members come from the identity provider; guests can still be invited.
    let (s, v) = app.send("POST", "/api/invites", Some(&app.admin_token), Some(json!({ "emails": ["new@example.com"], "role": "member" }))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(app.send("POST", "/api/invites", Some(&app.admin_token), Some(json!({ "emails": ["contractor@agency.test"], "role": "guest" }))).await.0, StatusCode::CREATED);

    // Default teams: only public teams.
    app.store.with_conn(|c| c.execute("UPDATE teams SET private = 1 WHERE id = ?1", [&app.team])).unwrap();
    assert_eq!(app.send("PUT", "/api/identity/scim", Some(&app.owner_token), Some(json!({ "default_teams": [app.team] }))).await.0, StatusCode::BAD_REQUEST);

    // A SCIM-provisioned guest signs in only with SSO; unlinked, they are managed in Tangent.
    let (_, v) = app.scim("POST", "/Users", &token, Some(json!({ "userName": "gwen@example.com" }))).await;
    let gwen = v["id"].as_str().unwrap().to_string();
    let (_, _) = app.scim("POST", "/Groups", &token, Some(json!({ "displayName": "tangent-guests", "members": [{ "value": gwen }] }))).await;
    let (s, v) = app.email_sign_in("gwen@example.com").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    let why = app.store.with_conn(|c| tangent_server::identity::policy::refusal(c, &gwen, "email")).unwrap().unwrap();
    assert!(why.contains("single sign-on"), "{why}");
    let (s, v) = app.send("POST", &format!("/api/identity/scim/users/{gwen}/unlink"), Some(&app.owner_token), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let row = v["scim"]["guests"].as_array().unwrap().iter().find(|g| g["id"] == gwen.as_str()).unwrap().clone();
    assert_eq!((row["unlinked"].as_bool(), row["provisioned"].as_bool()), (Some(true), Some(false)));
    assert_eq!(app.scim("GET", &format!("/Users/{gwen}"), &token, None).await.0, StatusCode::NOT_FOUND, "the identity provider no longer sees them");
    assert_eq!(app.email_sign_in("gwen@example.com").await.0, StatusCode::OK, "outside the IdP, a guest uses any method");
    assert_eq!(app.send("PATCH", &format!("/api/users/{gwen}"), Some(&app.admin_token), Some(json!({ "active": false }))).await.0, StatusCode::OK, "suspended by hand without the override");
    assert_eq!(app.send("POST", &format!("/api/identity/scim/users/{}/unlink", app.member), Some(&app.owner_token), None).await.0, StatusCode::BAD_REQUEST, "only guests");

    // Turning SCIM off: requests are refused, links dropped, restrictions lifted.
    let (_, v) = app.scim("POST", "/Groups", &token, Some(json!({ "displayName": "Support" }))).await;
    assert!(v["id"].is_string());
    assert_eq!(app.send("PUT", "/api/identity/scim", Some(&app.owner_token), Some(json!({ "enabled": false }))).await.0, StatusCode::OK);
    assert_eq!(app.scim("GET", "/Users", &token, None).await.0, StatusCode::FORBIDDEN);
    let linked: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM scim_teams", [], |r| r.get(0))).unwrap();
    assert_eq!(linked, 0);
    let managed: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM teams WHERE idp_group IS NOT NULL", [], |r| r.get(0))).unwrap();
    assert_eq!(managed, 0, "no team shows as managed once SCIM is off");
    assert_eq!(app.send("PATCH", &format!("/api/users/{}", app.member), Some(&app.admin_token), Some(json!({ "active": true }))).await.0, StatusCode::OK);
    let kinds = app.audit_kinds();
    for k in ["scim.override_on", "scim.override_off", "scim.guest_unlinked", "scim.disabled"] {
        assert!(kinds.iter().any(|x| x == k), "{k}");
    }
}

// ---- wave 19 fixes: what SCIM may reach -----------------------------------------------------

const PATCH_OP: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";

fn rename_to(email: &str) -> Value {
    json!({ "schemas": [PATCH_OP], "Operations": [{ "op": "replace", "path": "userName", "value": email }] })
}

fn email_of(app: &App, id: &str) -> (String, bool) {
    app.store.with_conn(|c| c.query_row("SELECT email, active FROM users WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap()
}

/// SEC-13 (security): the verifier's account takeover. The SCIM token renamed a never-provisioned
/// admin on an unclaimed domain into a claimed one, and a signed SAML assertion for the new
/// address then signed in as that admin. SCIM now reaches only the people it
/// provisioned or took over plus people on claimed (verified) domains, never the workspace owner.
#[tokio::test]
async fn scim_reaches_only_people_it_provisioned_or_on_claimed_domains_and_never_the_owner() {
    let app = app();
    let maya = app.store.create_user("Maya Admin", Some("maya@tangent.local"), "#999").unwrap();
    auth::set_role(&app.store, &maya, "admin").unwrap();
    app.saml_ready().await;
    let token = scim_on(&app).await;

    // The exact repro: PATCH, then the SAML assertion for the new address.
    let (s, v) = app.scim("PATCH", &format!("/Users/{maya}"), &token, Some(rename_to("maya.taken@acme.test"))).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "a never-provisioned admin on an unclaimed domain: {v}");
    assert_eq!(email_of(&app, &maya), ("maya@tangent.local".to_string(), true));
    let (s, page) = app.acs(&signed_response(&Assert { id: "_rt-maya", email: "maya.taken@acme.test", ..Default::default() })).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    let (_, me) = app.send("GET", "/api/me", Some(&token_from_page(&page)), None).await;
    assert_ne!(me["id"], maya.as_str(), "the assertion signs in a new account, not Maya");
    assert_eq!(me["role"], "member");
    // PUT and DELETE are refused for her too, and nothing changes.
    let (s, _) = app.scim("PUT", &format!("/Users/{maya}"), &token, Some(json!({ "userName": "maya2@acme.test", "active": false }))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = app.raw("DELETE", &format!("/scim/v2/Users/{maya}"), Some(&token), "application/scim+json", String::new()).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(email_of(&app, &maya), ("maya@tangent.local".to_string(), true));
    let linked: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM scim_users WHERE user_id = ?1", [&maya], |r| r.get(0))).unwrap();
    assert_eq!(linked, 0, "SCIM didn't take her over");

    // The workspace owner is on a claimed domain (example.com) but out of reach all the same.
    let owner = app.owner.clone();
    let (s, _) = app.scim("PATCH", &format!("/Users/{owner}"), &token, Some(rename_to("olive@acme.test"))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = app.scim("PATCH", &format!("/Users/{owner}"), &token, Some(json!({ "Operations": [{ "op": "replace", "value": { "active": false } }] }))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = app.scim("PUT", &format!("/Users/{owner}"), &token, Some(json!({ "userName": "olive@example.com", "active": false }))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = app.raw("DELETE", &format!("/scim/v2/Users/{owner}"), Some(&token), "application/scim+json", String::new()).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(email_of(&app, &owner), ("olive@example.com".to_string(), true));
    // Nor can a role group take the owner role away, or a team push remove them.
    let (s, g) = app.scim("POST", "/Groups", &token, Some(json!({ "displayName": "tangent-owners", "members": [{ "value": owner }, { "value": app.member }] }))).await;
    assert_eq!(s, StatusCode::CREATED, "{g}");
    assert_eq!(g["members"].as_array().unwrap().len(), 1, "only Max, whom SCIM can see: {g}");
    let (s, _, _) = app.raw("DELETE", "/scim/v2/Groups/role-owner", Some(&token), "application/scim+json", String::new()).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let role: String = app.store.with_conn(|c| c.query_row("SELECT role FROM users WHERE id = ?1", [&owner], |r| r.get(0))).unwrap();
    assert_eq!(role, "owner");
    let (s, _) = app.scim("PATCH", &format!("/Groups/{}", app.team), &token, Some(json!({ "Operations": [{ "op": "replace", "path": "members", "value": [] }] }))).await;
    assert_eq!(s, StatusCode::OK);
    let in_team: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM team_members WHERE team_id = ?1 AND user_id = ?2", [&app.team, &owner], |r| r.get(0))).unwrap();
    assert_eq!(in_team, 1, "the owner stays on the team the identity provider manages");

    // Someone SCIM can reach still can't be moved to an unclaimed or unverified domain (PATCH, PUT).
    let member = app.member.clone();
    let (s, e) = app.scim("PATCH", &format!("/Users/{member}"), &token, Some(rename_to("max@unclaimed.test"))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    assert!(e["detail"].as_str().unwrap().contains("not a claimed domain"), "{e}");
    let (s, _) = app.scim("PUT", &format!("/Users/{member}"), &token, Some(json!({ "userName": "max@unclaimed.test" }))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(app.send("POST", "/api/identity/domains", Some(&app.owner_token), Some(json!({ "domain": "pending.test" }))).await.0, StatusCode::OK);
    let (s, _) = app.scim("PATCH", &format!("/Users/{member}"), &token, Some(rename_to("max@pending.test"))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a claim that isn't verified doesn't count");
    assert_eq!(email_of(&app, &member).0, "max@example.com");

    // A person SCIM only took over can't be moved off an address the workspace no longer vouches
    // for; one SCIM created can.
    let (s, v) = app.scim("POST", "/Users", &token, Some(json!({ "userName": "nia@example.com" }))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let nia = v["id"].as_str().unwrap().to_string();
    let (s, _) = app.scim("PATCH", &format!("/Users/{member}"), &token, Some(json!({ "Operations": [{ "op": "replace", "path": "displayName", "value": "Max M" }] }))).await;
    assert_eq!(s, StatusCode::OK, "Max is on a claimed domain, so SCIM may take him over");
    assert_eq!(app.send("DELETE", "/api/identity/domains/example.com", Some(&app.owner_token), None).await.0, StatusCode::OK);
    let (s, e) = app.scim("PATCH", &format!("/Users/{member}"), &token, Some(rename_to("max@acme.test"))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    assert!(e["detail"].as_str().unwrap().contains("isn't on a claimed domain"), "{e}");
    let (s, v) = app.scim("PATCH", &format!("/Users/{nia}"), &token, Some(rename_to("nia@acme.test"))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, page) = app.acs(&signed_response(&Assert { id: "_rt-nia", email: "nia@acme.test", ..Default::default() })).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert_eq!(app.send("GET", "/api/me", Some(&token_from_page(&page)), None).await.1["id"], nia.as_str());

    // SAML never signs in an account renamed into its domain from an unverified address (a
    // database written before this fix, as the verifier left it).
    app.store
        .with_conn(|c| {
            c.execute("UPDATE users SET email = 'maya.legacy@acme.test' WHERE id = ?1", [&maya])?;
            c.execute("INSERT INTO scim_users (user_id, email_moved_from, created_at, updated_at) VALUES (?1, 'maya@tangent.local', 'x', 'x')", [&maya])
        })
        .unwrap();
    let (s, page) = app.acs(&signed_response(&Assert { id: "_rt-legacy", email: "maya.legacy@acme.test", ..Default::default() })).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{page}");
    assert!(page.contains("changed from one on a domain"), "{page}");
}

/// SEC-13 (privacy): every read applies the same reach: the list, a get by id and each filter.
#[tokio::test]
async fn scim_reads_show_only_the_people_it_can_reach() {
    let app = app();
    let maya = app.store.create_user("Maya Admin", Some("maya@tangent.local"), "#999").unwrap();
    auth::set_role(&app.store, &maya, "admin").unwrap();
    let token = scim_on(&app).await;
    let (s, v) = app.scim("POST", "/Users", &token, Some(bjensen())).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (_, all) = app.scim("GET", "/Users", &token, None).await;
    let mut emails: Vec<String> = all["Resources"].as_array().unwrap().iter().map(|u| u["userName"].as_str().unwrap().to_string()).collect();
    emails.sort();
    assert_eq!(emails, vec!["ada@example.com", "bjensen@example.com", "max@example.com"], "not the owner, not people on unclaimed domains");
    assert_eq!(all["totalResults"], 3);
    for who in [&app.owner, &maya] {
        assert_eq!(app.scim("GET", &format!("/Users/{who}"), &token, None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(app.scim("GET", &format!("/Users?filter=id%20eq%20%22{who}%22"), &token, None).await.1["totalResults"], 0);
    }
    for email in ["olive%40example.com", "maya%40tangent.local"] {
        assert_eq!(app.scim("GET", &format!("/Users?filter=userName%20eq%20%22{email}%22"), &token, None).await.1["totalResults"], 0, "{email}");
        assert_eq!(app.scim("GET", &format!("/Users?filter=emails.value%20eq%20%22{email}%22"), &token, None).await.1["totalResults"], 0, "{email}");
    }
    assert_eq!(app.scim("GET", "/Users?filter=userName%20eq%20%22max%40example.com%22", &token, None).await.1["totalResults"], 1);
    // A group's member list doesn't name them either.
    let (_, g) = app.scim("GET", &format!("/Groups/{}", app.team), &token, None).await;
    assert!(!g["members"].as_array().unwrap().iter().any(|m| m["value"] == app.owner.as_str()), "{g}");
}

/// SEC-04: email sign-in refuses at the start, with the answer an unknown address gets and no
/// email, instead of sending a code that verify would then refuse.
#[tokio::test]
async fn email_sign_in_refused_by_policy_sends_no_code_and_looks_like_an_unknown_address() {
    let app = app();
    assert_eq!(app.send("PUT", "/api/identity/settings", Some(&app.owner_token), Some(json!({ "methods": { "email": false } }))).await.0, StatusCode::OK);
    let (s1, refused) = app.send("POST", "/api/auth/email/start", None, Some(json!({ "email": "max@example.com" }))).await;
    let (s2, unknown) = app.send("POST", "/api/auth/email/start", None, Some(json!({ "email": "nobody@example.com" }))).await;
    assert_eq!((s1, s2), (StatusCode::OK, StatusCode::OK));
    assert_eq!(refused, unknown);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(app.sent.lock().unwrap().is_empty(), "no email for a refused person");
    let codes: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM email_logins WHERE user_id = ?1", [&app.member], |r| r.get(0))).unwrap();
    assert_eq!(codes, 0, "no code to guess either");
    // The owner still gets one.
    assert_eq!(app.email_sign_in("olive@example.com").await.0, StatusCode::OK);
    assert_eq!(app.sent.lock().unwrap().len(), 1);
}

// ---- API-34: enterprise-managed MCP sign-in ------------------------------------------------

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn jwk_key() -> ring::signature::RsaKeyPair {
    ring::signature::RsaKeyPair::from_pkcs8(include_bytes!("fixtures/security/oidc-rsa.pk8")).unwrap()
}

fn id_jag(claims: &Value, typ: &str) -> String {
    let key = jwk_key();
    let head = b64(json!({ "alg": "RS256", "kid": "k1", "typ": typ }).to_string().as_bytes());
    let body = b64(claims.to_string().as_bytes());
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), format!("{head}.{body}").as_bytes(), &mut sig).unwrap();
    format!("{head}.{body}.{}", b64(&sig))
}

/// An authorization server that publishes its keys (an identity provider or an AI vendor).
async fn issuer() -> String {
    use axum::routing::get;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let iss = format!("http://{}", listener.local_addr().unwrap());
    let i2 = iss.clone();
    let app = Router::new()
        .route("/.well-known/oauth-authorization-server", get(move || {
            let i = i2.clone();
            async move { axum::Json(json!({ "issuer": i, "jwks_uri": format!("{i}/keys") })) }
        }))
        .route("/keys", get(|| async {
            let parts = ring::rsa::PublicKeyComponents::<Vec<u8>>::from(jwk_key().public());
            axum::Json(json!({ "keys": [{ "kty": "RSA", "kid": "k1", "alg": "RS256", "n": b64(&parts.n), "e": b64(&parts.e) }] }))
        }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    iss
}

#[tokio::test]
async fn ai_clients_connect_to_mcp_with_an_identity_provider_assertion_and_no_consent() {
    let app = app();
    let idp = app.saml_ready().await;
    let zoe = app.store.create_user("Zoe Acme", Some("zoe@acme.test"), "#444").unwrap();
    let okta = issuer().await;
    let vendor = issuer().await;
    // An MCP client (registered as MCP clients do).
    let (s, reg) = app.send("POST", "/oauth/register", None, Some(json!({ "client_name": "Claude", "redirect_uris": ["https://claude.ai/api/mcp/auth_callback"], "token_endpoint_auth_method": "none" }))).await;
    assert_eq!(s, StatusCode::CREATED, "{reg}");
    let client = reg["client_id"].as_str().unwrap().to_string();
    let (_, meta) = app.send("GET", "/.well-known/oauth-authorization-server", None, None).await;
    assert!(meta["grant_types_supported"].as_array().unwrap().iter().any(|g| g == "urn:ietf:params:oauth:grant-type:jwt-bearer"));

    let now = t0() / 1000;
    let claims = |jti: &str, email: &str, iss: &str| json!({ "iss": iss, "sub": "00u1", "aud": PUBLIC, "client_id": client, "email": email, "jti": jti, "iat": now, "exp": now + 300, "resource": "https://tangent.example/mcp", "scope": "read write" });

    // Not turned on yet: the issuer isn't trusted.
    let (s, v) = app.exchange(id_jag(&claims("j0", "zoe@acme.test", &okta), "oauth-id-jag+jwt"), client.clone()).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_grant")), "{v}");
    // MCP enterprise-managed sign-in on the Okta identity provider, with its issuer URI.
    assert_eq!(app.send("PATCH", &format!("/api/identity/idps/{idp}"), Some(&app.owner_token), Some(json!({ "mcp_enabled": true }))).await.0, StatusCode::BAD_REQUEST, "needs the issuer");
    let (s, v) = app.send("PATCH", &format!("/api/identity/idps/{idp}"), Some(&app.owner_token), Some(json!({ "mcp_enabled": true, "mcp_issuer": okta }))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["identity_providers"][0]["mcp"]["enabled"], true);

    let (s, v) = app.exchange(id_jag(&claims("j1", "zoe@acme.test", &okta), "oauth-id-jag+jwt"), client.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v.get("refresh_token").is_none(), "no refresh token: {v}");
    assert_eq!(v["token_type"], "Bearer");
    let access = v["access_token"].as_str().unwrap().to_string();
    // The token works on /mcp as Zoe, with her own access.
    let rpc = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }).to_string();
    let mut req = Request::builder().method("POST").uri("/mcp").header("content-type", "application/json").header("accept", "application/json, text/event-stream").header("authorization", format!("Bearer {access}")).body(Body::from(rpc)).unwrap();
    req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::from(([203, 0, 113, 5], 50_000))));
    let res = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(body.contains("\"tools\""), "{body}");
    let holder: String = app.store.with_conn(|c| c.query_row("SELECT user_id FROM oauth_tokens WHERE kind = 'access' AND client_id = ?1", [&client], |r| r.get(0))).unwrap();
    assert_eq!(holder, zoe);
    let grants: i64 = app.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM oauth_grants WHERE user_id = ?1 AND client_id = ?2", [&zoe, &client], |r| r.get(0))).unwrap();
    assert_eq!(grants, 1, "listed under her authorized apps, revocable");

    // Refusals.
    let cases: Vec<(String, &str)> = vec![
        (id_jag(&claims("j1", "zoe@acme.test", &okta), "oauth-id-jag+jwt"), "already used"),
        (id_jag(&claims("j2", "zoe@acme.test", &okta), "JWT"), "typ"),
        (id_jag(&{ let mut c = claims("j3", "zoe@acme.test", &okta); c["aud"] = json!("https://other.example"); c }, "oauth-id-jag+jwt"), "another server"),
        (id_jag(&{ let mut c = claims("j4", "zoe@acme.test", &okta); c["client_id"] = json!("someone-else"); c }, "oauth-id-jag+jwt"), "another client"),
        (id_jag(&{ let mut c = claims("j5", "zoe@acme.test", &okta); c["exp"] = json!(now - 600); c }, "oauth-id-jag+jwt"), "expired"),
        (id_jag(&claims("j6", "kim@beta.test", &okta), "oauth-id-jag+jwt"), "not a claimed domain"),
        (id_jag(&claims("j7", "nobody@acme.test", &okta), "oauth-id-jag+jwt"), "no active member"),
        (id_jag(&claims("j8", "zoe@acme.test", &vendor), "oauth-id-jag+jwt"), "not an issuer"),
    ];
    for (assertion, why) in cases {
        let (s, v) = app.exchange(assertion, client.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{why}: {v}");
        assert!(v["error_description"].as_str().unwrap_or_default().contains(why), "{why}: {v}");
    }
    // A forged signature.
    let good = id_jag(&claims("j9", "zoe@acme.test", &okta), "oauth-id-jag+jwt");
    let mut parts: Vec<String> = good.split('.').map(str::to_string).collect();
    parts[1] = b64(claims("j9", "olive@example.com", &okta).to_string().as_bytes());
    let (_, v) = app.exchange(parts.join("."), client.clone()).await;
    assert!(v["error_description"].as_str().unwrap().contains("signature"), "{v}");

    // AI-vendor-issued sign-in, bound to this workspace's tenant id.
    let (s, v) = app.send("PUT", "/api/identity/mcp-vendor", Some(&app.owner_token), Some(json!({ "enabled": true, "issuer": vendor }))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let tenant = app.send("GET", "/api/identity", Some(&app.admin_token), None).await.1["mcp_vendor"]["tenant_id"].as_str().unwrap().to_string();
    let mut c = claims("v1", "max@example.com", &vendor);
    c["tenant"] = json!("another-workspace");
    let (_, v) = app.exchange(id_jag(&c, "oauth-id-jag+jwt"), client.clone()).await;
    assert!(v["error_description"].as_str().unwrap().contains("tenant"), "{v}");
    c["jti"] = json!("v2");
    c["tenant"] = json!(tenant);
    let (s, v) = app.exchange(id_jag(&c, "oauth-id-jag+jwt"), client.clone()).await;
    assert_eq!(s, StatusCode::OK, "a member on any domain, by the vendor's assertion: {v}");
    // Turning it off stops it.
    app.send("PUT", "/api/identity/mcp-vendor", Some(&app.owner_token), Some(json!({ "enabled": false }))).await;
    c["jti"] = json!("v3");
    assert_eq!(app.exchange(id_jag(&c, "oauth-id-jag+jwt"), client.clone()).await.0, StatusCode::BAD_REQUEST);
    let kinds = app.audit_kinds();
    assert_eq!(kinds.iter().filter(|k| *k == "auth.mcp_managed_sign_in").count(), 2);
    assert!(kinds.iter().any(|k| k == "security.mcp_auth_changed"));
}

/// MEM-07 (wave 28 fix): sign-in security is an owner power. Admins can read the Identity page
/// but every change to SAML, SCIM, sign-in methods, the AI vendor, domains or team mappings is
/// refused; owners make the same changes.
#[tokio::test]
async fn mem_07_only_owners_change_sign_in_security() {
    let app = app();
    let (s, _) = app.send("GET", "/api/identity", Some(&app.admin_token), None).await;
    assert_eq!(s, StatusCode::OK, "admins still read the page");
    let writes: Vec<(&str, String, Option<Value>)> = vec![
        ("PUT", "/api/identity/settings".into(), Some(json!({ "allow_other_domains": true }))),
        ("PUT", "/api/identity/mcp-vendor".into(), Some(json!({ "enabled": false, "issuer": null }))),
        ("POST", "/api/identity/idps".into(), Some(json!({ "name": "Acme Okta", "metadata_xml": fixture("idp-metadata.xml") }))),
        ("PATCH", "/api/identity/idps/x".into(), Some(json!({ "name": "Renamed" }))),
        ("DELETE", "/api/identity/idps/x".into(), None),
        ("POST", "/api/identity/domains".into(), Some(json!({ "domain": "acme.test" }))),
        ("PATCH", "/api/identity/domains/acme.test".into(), Some(json!({ "idp_id": null }))),
        ("POST", "/api/identity/domains/acme.test/verify".into(), None),
        ("DELETE", "/api/identity/domains/acme.test".into(), None),
        ("PUT", "/api/identity/scim".into(), Some(json!({ "enabled": true }))),
        ("POST", "/api/identity/scim/token".into(), None),
        ("PUT", format!("/api/identity/scim/teams/{}", app.team), Some(json!({ "group": "Engineering" }))),
        ("POST", format!("/api/identity/scim/teams/{}/unlink", app.team), None),
        ("POST", format!("/api/identity/scim/users/{}/unlink", app.member), None),
    ];
    for (method, path, body) in &writes {
        let (s, v) = app.send(method, path, Some(&app.admin_token), body.clone()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "admin {method} {path}: {v}");
        assert!(v.to_string().contains("only workspace owners"), "{method} {path}: {v}");
    }
    let (s, v) = app.send("POST", "/api/identity/idps", Some(&app.owner_token), Some(json!({ "name": "Acme Okta", "metadata_xml": fixture("idp-metadata.xml") }))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (s, v) = app.send("POST", "/api/identity/scim/token", Some(&app.owner_token), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}
