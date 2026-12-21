//! Email Asks and the request portal (ASK-24 to ASK-36; server/src/ask_email.rs and
//! ask_portal.rs). Mail arrives as `.eml` fixtures through the raw intake webhook; outgoing mail
//! goes to an in-memory transport; DNS answers come from a stub resolver; the portal's identity
//! provider signs SAML responses with the test key in `fixtures/identity/`.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use tangent_server::ask_email::{self, AskMailer, Outgoing};
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::identity::dns::Static;
use tangent_server::identity::xmldsig;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const PUBLIC: &str = "https://tangent.example";
const DOMAIN: &str = "intake.tangent.test";
const SECRET: &str = "s3cret";
const IDP: &str = "https://idp.acme.test/saml";

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn fixture(dir: &str, name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/{dir}/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// 2027-01-15T10:01:00Z, a minute after the identity fixtures were issued.
fn t0() -> i64 {
    tangent_server::time::parse_ts("2027-01-15T10:01:00Z").unwrap()
}

struct App {
    store: Arc<Store>,
    router: Router,
    config: Arc<Config>,
    dns: Arc<Static>,
    mailer: AskMailer,
    sent: Arc<Mutex<Vec<Outgoing>>>,
    olga: String,
    mia: String,
    tng: String,
    olga_t: String,
    mia_t: String,
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(t0()));
    let user = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let olga = user("Olga Owner", "olga@example.com", "owner");
    let mia = user("Mia Member", "mia@example.com", "member");
    let (tng, _) = seed::create_team(&store, &olga, "TNG", "Tangent", "#000").unwrap();
    store.mutate(&olga, None, &[m("team_members", &uid(), "create", json!({"team_id": tng, "user_id": mia}))]).unwrap();
    store.mutate(&olga, None, &[m("asks_settings", "asks", "update", json!({"enabled": true}))]).unwrap();
    let olga_t = store.create_token(&olga, "native").unwrap();
    let mia_t = store.create_token(&mia, "native").unwrap();
    let store = Arc::new(store);
    let mut config = Config::new(PUBLIC);
    config.inbound_email_domain = Some(DOMAIN.into());
    config.inbound_email_secret = Some(SECRET.into());
    let dns = Arc::new(Static::new());
    let (mail, _) = Mailer::capture();
    let mut auth_config = AuthConfig::new(Some(PUBLIC.into()), "http://tangent.test", mail);
    auth_config.dns = Some(dns.clone());
    let router = router_full(store.clone(), config.clone(), auth_config);
    let (mailer, sent) = AskMailer::capture();
    App { store, router, config: Arc::new(config), dns, mailer, sent, olga, mia, tng, olga_t, mia_t }
}

impl App {
    async fn raw(&self, method: &str, path: &str, headers: &[(&str, String)], body: Vec<u8>) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().method(method).uri(path);
        for (k, v) in headers {
            req = req.header(*k, v);
        }
        let mut req = req.body(Body::from(body)).unwrap();
        req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::from(([203, 0, 113, 5], 50_000))));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let (s, h) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (s, h, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn api(&self, method: &str, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, _, text) = self.raw(method, path, &[("authorization", format!("Bearer {token}")), ("content-type", "application/json".into())], body.map(|b| b.to_string().into_bytes()).unwrap_or_default()).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// Deliver an email through the raw intake webhook, as a mail provider would.
    async fn deliver(&self, eml: &str, to: &str) -> (StatusCode, Value) {
        let path = format!("/api/inbound-email/raw?key={SECRET}&to={}", to.replace('@', "%40"));
        let (s, _, text) = self.raw("POST", &path, &[("content-type", "message/rfc822".into())], eml.as_bytes().to_vec()).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// Plan and send queued Asks mail; returns what went out this time.
    async fn flush(&self) -> Vec<Outgoing> {
        let before = self.sent.lock().unwrap().len();
        ask_email::run_once(&self.store, &self.config, &self.mailer).await;
        if std::env::var("DEBUG_ASK").is_ok() {
            let rows: Vec<String> = self.store.with_conn(|c| c.prepare("SELECT kind || ' ' || state || ' ' || COALESCE(error, '') || ' ' || COALESCE(from_addr,'') FROM ask_messages").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect());
            eprintln!("ASK {rows:?}");
        }
        self.sent.lock().unwrap()[before..].to_vec()
    }

    fn q<T: rusqlite::types::FromSql>(&self, sql: &str, p: &[&dyn rusqlite::ToSql]) -> T {
        self.store.with_conn(|c| c.query_row(sql, p, |r| r.get(0))).unwrap()
    }

    fn state_of(&self, kind: &str) -> String {
        self.q("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 ORDER BY position LIMIT 1", &[&self.tng, &kind])
    }

    fn issue_state_type(&self, issue: &str) -> String {
        self.q("SELECT s.type FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.id = ?1", &[&issue])
    }

    fn move_issue(&self, issue: &str, kind: &str) {
        let state = self.state_of(kind);
        self.store.mutate(&self.mia, None, &[m("issues", issue, "update", json!({"state_id": state}))]).unwrap();
    }

    fn template(&self, id: &str, data: Value) {
        let mut d = data;
        d["team_id"] = json!(self.tng);
        self.store.mutate(&self.olga, None, &[m("templates", id, "create", d)]).unwrap();
    }

    /// An intake address for TNG with the standard template `tpl-vpn`.
    async fn address(&self) -> (String, String) {
        self.template("tpl-vpn", json!({"name": "Network issue", "kind": "standard", "fields": {"priority": 2}}));
        let (s, v) = self.api("POST", "/api/asks/email", &self.olga_t, Some(json!({"name": "IT help", "team_id": self.tng, "template_id": "tpl-vpn"}))).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        (v["channel_id"].as_str().unwrap().to_string(), v["address"].as_str().unwrap().to_string())
    }
}

// ---- ASK-24: intake address -------------------------------------------------------------------

#[tokio::test]
async fn an_intake_address_files_each_email_as_an_ask_in_the_teams_triage() {
    let a = app();
    a.template("tpl-form", json!({"name": "Form", "kind": "form", "form": [{"id": "x", "label": "X", "type": "text"}]}));
    // Members can't add addresses; form templates are refused.
    let (s, _) = a.api("POST", "/api/asks/email", &a.mia_t, Some(json!({"name": "IT help", "team_id": a.tng}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, v) = a.api("POST", "/api/asks/email", &a.olga_t, Some(json!({"name": "IT help", "team_id": a.tng, "template_id": "tpl-form"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("standard templates"), "{v}");
    let (channel, address) = a.address().await;
    assert!(address.starts_with("it-help-") && address.ends_with(&format!("@{DOMAIN}")), "{address}");
    // A unique address per channel.
    let (_, v2) = a.api("POST", "/api/asks/email", &a.olga_t, Some(json!({"name": "IT help", "team_id": a.tng}))).await;
    assert_ne!(v2["address"], json!(address));

    let (s, v) = a.deliver(&fixture("asks_email", "request.eml"), &address).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let issue = v["issue_id"].as_str().unwrap().to_string();
    let (title, desc, prio, source): (String, String, i64, String) =
        a.store.with_conn(|c| c.query_row("SELECT title, description, priority, source FROM issues WHERE id = ?1", [&issue], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))).unwrap();
    assert_eq!(title, "VPN drops every hour");
    assert!(desc.starts_with("Hi,\n\nSince the office move my VPN connection drops"), "{desc}");
    assert_eq!(prio, 2, "the template's priority applies");
    assert_eq!(source, "email");
    assert_eq!(a.issue_state_type(&issue), "triage");
    let (req_email, req_name, ch, tpl): (String, String, String, String) =
        a.store.with_conn(|c| c.query_row("SELECT requester_email, requester_name, channel_id, template_id FROM asks WHERE issue_id = ?1", [&issue], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))).unwrap();
    assert_eq!((req_email.as_str(), req_name.as_str(), ch.as_str(), tpl.as_str()), ("bob@acme.test", "Bob Stone", channel.as_str(), "tpl-vpn"));
    // The same message again files nothing.
    let (s, v) = a.deliver(&fixture("asks_email", "request.eml"), &address).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["duplicate"], json!(true));

    // Members who see the team tune the address; only managers change auto-replies.
    let (s, v) = a.api("PUT", &format!("/api/asks/email/{channel}"), &a.mia_t, Some(json!({"template_id": null, "sync_replies": false, "customer_requests": true}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["template_id"].clone(), v["sync_replies"].clone(), v["customer_requests"].clone()), (Value::Null, json!(false), json!(true)));
    let (s, _) = a.api("PUT", &format!("/api/asks/email/{channel}"), &a.mia_t, Some(json!({"auto_replies": {"created": {"enabled": false}}}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let audit: i64 = a.q("SELECT COUNT(*) FROM audit_events WHERE type = 'asks.email_address_created'", &[]);
    assert_eq!(audit, 2);
}

// ---- ASK-25: forwarding -----------------------------------------------------------------------

#[tokio::test]
async fn forwarding_guidance_and_gmails_confirmation_code_are_shown_in_settings() {
    let a = app();
    let (channel, address) = a.address().await;
    let (s, v) = a.api("GET", "/api/asks/email", &a.mia_t, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let providers: Vec<&str> = v["guidance"].as_array().unwrap().iter().map(|g| g["provider"].as_str().unwrap()).collect();
    assert_eq!(providers, ["google_workspace", "microsoft_365", "gmail", "other"]);
    assert!(v["guidance"][1]["steps"].to_string().contains("anti-spam"), "Microsoft's forwarding policy is explained");
    assert_eq!(v["channels"][0]["address"], json!(address));
    // Gmail's confirmation mail is not filed; its code shows on the address.
    let (s, r) = a.deliver(&fixture("asks_email", "gmail-forwarding.eml"), &address).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["forwarding_confirmation"]["code"], json!("482913376"));
    let issues: i64 = a.q("SELECT COUNT(*) FROM issues", &[]);
    assert_eq!(issues, 0);
    let (_, v) = a.api("GET", "/api/asks/email", &a.olga_t, None).await;
    assert_eq!(v["channels"][0]["forwarding_confirmation"]["code"], json!("482913376"));
    // The company mailbox that forwards here becomes the Reply-To of replies.
    let (s, v) = a.api("PUT", &format!("/api/asks/email/{channel}"), &a.olga_t, Some(json!({"forwarding_address": "help@acme.test"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["replies_reply_to"], json!("help@acme.test"));
}

// ---- ASK-26: replies from the company domain --------------------------------------------------

#[tokio::test]
async fn replies_come_from_the_company_address_only_after_its_dns_checks_pass() {
    let a = app();
    let (channel, address) = a.address().await;
    let (s, v) = a.api("PUT", &format!("/api/asks/email/{channel}"), &a.olga_t, Some(json!({"sender_address": "help@acme.test"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let records = v["sender_domain"]["records"].as_array().unwrap().clone();
    let kinds: Vec<&str> = records.iter().map(|r| r["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["ownership", "spf", "dkim", "dmarc"]);
    assert_eq!(records[3]["value"], json!("v=DMARC1; p=none; aspf=r; adkim=r"));
    let ownership = records[0]["value"].as_str().unwrap().to_string();
    // Not verified yet: the default sender, Reply-To the intake address.
    assert_eq!(v["uses_company_sender"], json!(false));
    let (s, _) = a.deliver(&fixture("asks_email", "request.eml"), &address).await;
    assert_eq!(s, StatusCode::CREATED);
    let out = a.flush().await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].from, "\"IT help\" <tangent@localhost>");
    assert_eq!(out[0].reply_to.as_deref(), Some(address.as_str()));

    // Strict DMARC alignment fails the check.
    a.dns.set("_tangent-asks.acme.test", &[&ownership]);
    a.dns.set("acme.test", &["v=spf1 include:relay.example ~all"]);
    a.dns.set("tangent._domainkey.acme.test", &["v=DKIM1; k=rsa; p=MIIBIjANBgkq"]);
    a.dns.set("_dmarc.acme.test", &["v=DMARC1; p=reject; aspf=s; adkim=r"]);
    let (s, v) = a.api("POST", "/api/asks/sender-domains/acme.test/verify", &a.olga_t, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["verified"], json!(false));
    assert_eq!(v["records"][3]["status"], json!("strict"));
    assert!(v["records"][3]["note"].as_str().unwrap().contains("relaxed"));
    // Relaxed alignment (and any policy) passes.
    a.dns.set("_dmarc.acme.test", &["v=DMARC1; p=quarantine; aspf=r; adkim=r"]);
    let (_, v) = a.api("POST", "/api/asks/sender-domains/acme.test/verify", &a.olga_t, None).await;
    assert_eq!(v["verified"], json!(true), "{v}");
    let (_, v) = a.api("GET", "/api/asks/email", &a.olga_t, None).await;
    assert_eq!(v["channels"][0]["uses_company_sender"], json!(true));
    // A comment in the thread now goes out from the company address.
    let root: String = a.q("SELECT root_comment_id FROM ask_threads", &[]);
    let issue: String = a.q("SELECT issue_id FROM ask_threads", &[]);
    a.store.mutate(&a.mia, None, &[m("comments", &uid(), "create", json!({"issue_id": issue, "parent_id": root, "body": "Can you try the new profile?"}))]).unwrap();
    let out = a.flush().await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].from, "\"IT help\" <help@acme.test>");
    // Removing the DMARC record again falls back to the default sender on the next check.
    a.dns.set("_dmarc.acme.test", &[]);
    let (_, v) = a.api("POST", "/api/asks/sender-domains/acme.test/verify", &a.olga_t, None).await;
    assert_eq!(v["verified"], json!(false));
    let verified: i64 = a.q("SELECT COUNT(*) FROM audit_events WHERE type = 'asks.sender_domain_verified'", &[]);
    assert_eq!(verified, 1);
}

// ---- ASK-27: two-way thread sync --------------------------------------------------------------

#[tokio::test]
async fn email_replies_become_thread_comments_and_thread_comments_are_emailed_back() {
    let a = app();
    let (_, address) = a.address().await;
    let (_, v) = a.deliver(&fixture("asks_email", "request.eml"), &address).await;
    let issue = v["issue_id"].as_str().unwrap().to_string();
    let root = v["thread_comment_id"].as_str().unwrap().to_string();
    // The thread opens with the requester's message, written for them.
    let (body, created_as): (String, String) = a.store.with_conn(|c| c.query_row("SELECT body, created_as FROM comments WHERE id = ?1", [&root], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap();
    assert!(body.contains("drops every hour on the hour"));
    assert_eq!(serde_json::from_str::<Value>(&created_as).unwrap()["name"], json!("Bob Stone"));
    let created = a.flush().await;
    assert_eq!(created.len(), 1, "the creation auto-reply");
    let first = created[0].clone();
    assert_eq!(first.to, "bob@acme.test");
    assert_eq!(first.subject, "Re: VPN drops every hour");

    // A member's reply in the synced thread is emailed, in the same email thread.
    let reply_id = uid();
    a.store.mutate(&a.mia, None, &[m("comments", &reply_id, "create", json!({"issue_id": issue, "parent_id": root, "body": "Could you tell us when it happens next?"}))]).unwrap();
    // A comment outside the thread stays internal.
    a.store.mutate(&a.mia, None, &[m("comments", &uid(), "create", json!({"issue_id": issue, "body": "Internal: probably the DHCP lease."}))]).unwrap();
    let out = a.flush().await;
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(out[0].body.starts_with("Could you tell us when it happens next?"));
    assert!(out[0].body.contains("Mia Member"));
    assert_eq!(out[0].in_reply_to.as_deref(), Some(first.message_id.as_str()));
    assert!(out[0].references.contains(&"req-1@mail.acme.test".to_string()));

    // The requester answers by email: a reply in the thread, quoted history trimmed.
    let eml = fixture("asks_email", "reply.eml").replace("{IN_REPLY_TO}", &out[0].message_id);
    let (s, v) = a.deliver(&eml, &address).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let comment = v["comment_id"].as_str().unwrap().to_string();
    let (body, parent, created_as): (String, String, String) =
        a.store.with_conn(|c| c.query_row("SELECT body, parent_id, created_as FROM comments WHERE id = ?1", [&comment], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))).unwrap();
    assert_eq!(body, "It happened again at 10:15, right after I reconnected.");
    assert_eq!(parent, root);
    assert_eq!(serde_json::from_str::<Value>(&created_as).unwrap()["email"], json!("bob@acme.test"));
    // It is not mailed back to the requester, and a redelivery adds nothing.
    assert!(a.flush().await.is_empty());
    let (s, v) = a.deliver(&eml, &address).await;
    assert_eq!((s, v["duplicate"].clone()), (StatusCode::OK, json!(true)));
    // Someone else replying in the thread is not added.
    let eve = fixture("asks_email", "stranger-reply.eml").replace("{IN_REPLY_TO}", &out[0].message_id);
    let (s, v) = a.deliver(&eve, &address).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["skipped"].as_str().unwrap().contains("requester"));
    // Outlook's quoted header block is trimmed too.
    let outlook = fixture("asks_email", "reply-outlook.eml").replace("{IN_REPLY_TO}", &first.message_id);
    let (_, v) = a.deliver(&outlook, &address).await;
    let body: String = a.q("SELECT body FROM comments WHERE id = ?1", &[&v["comment_id"].as_str().unwrap()]);
    assert_eq!(body, "Sorry, it is still dropping.");
    let replies: i64 = a.q("SELECT COUNT(*) FROM comments WHERE parent_id = ?1", &[&root]);
    assert_eq!(replies, 3);
}

// ---- ASK-28: auto-replies ---------------------------------------------------------------------

#[tokio::test]
async fn auto_replies_on_creation_completion_and_cancellation_can_be_edited_and_turned_off() {
    let a = app();
    let (channel, address) = a.address().await;
    let (s, v) = a
        .api(
            "PUT",
            &format!("/api/asks/email/{channel}"),
            &a.olga_t,
            Some(json!({"auto_replies": {"created": {"text": "Hello {requester_name}, {identifier} ({issue_title}) is with {team}."}, "canceled": {"enabled": false}}})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["auto_replies"]["created"]["custom"], json!(true));
    assert_eq!(v["auto_replies"]["canceled"]["enabled"], json!(false));
    assert_eq!(v["auto_replies"]["completed"]["text"], json!(ask_email::DEFAULT_COMPLETED));
    let (_, r) = a.deliver(&fixture("asks_email", "request.eml"), &address).await;
    let issue = r["issue_id"].as_str().unwrap().to_string();
    let out = a.flush().await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].body, "Hello Bob Stone, TNG-1 (VPN drops every hour) is with Tangent.");
    assert!(out[0].auto);
    // Completion: the default completion text, filled in.
    a.move_issue(&issue, "completed");
    let out = a.flush().await;
    assert_eq!(out.len(), 1);
    assert!(out[0].body.contains("TNG-1 (VPN drops every hour) is done."), "{}", out[0].body);
    // Cancellation is off for this address.
    a.store.set_now(Some(t0() + 60_000));
    a.move_issue(&issue, "canceled");
    assert!(a.flush().await.is_empty());
    // Turning creation off sends nothing for the next request; empty text restores the default.
    let (_, v) = a.api("PUT", &format!("/api/asks/email/{channel}"), &a.olga_t, Some(json!({"auto_replies": {"created": {"enabled": false, "text": ""}}}))).await;
    assert_eq!(v["auto_replies"]["created"]["text"], json!(ask_email::DEFAULT_CREATED));
    let eml = fixture("asks_email", "request.eml").replace("req-1@", "req-2@").replace("VPN drops every hour", "Printer jam");
    let (s, _) = a.deliver(&eml, &address).await;
    assert_eq!(s, StatusCode::CREATED);
    assert!(a.flush().await.is_empty());
}

// ---- ASK-29: customers ------------------------------------------------------------------------

#[tokio::test]
async fn the_senders_domain_links_an_emailed_ask_to_the_matching_customer() {
    let a = app();
    let (channel, address) = a.address().await;
    a.store.mutate(&a.olga, None, &[m("customer_settings", "customers", "update", json!({"enabled": true}))]).unwrap();
    a.store.mutate(&a.olga, None, &[m("customers", "cust-acme", "create", json!({"name": "Acme", "domains": ["acme.test"]}))]).unwrap();
    // Off by default: no customer request.
    let (_, v) = a.deliver(&fixture("asks_email", "request.eml"), &address).await;
    assert_eq!(v["customer_id"], Value::Null);
    let (s, _) = a.api("PUT", &format!("/api/asks/email/{channel}"), &a.mia_t, Some(json!({"customer_requests": true}))).await;
    assert_eq!(s, StatusCode::OK);
    let eml = fixture("asks_email", "request.eml").replace("req-1@", "req-3@");
    let (s, v) = a.deliver(&eml, &address).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["customer_id"], json!("cust-acme"));
    let (customer, email, body): (String, String, String) = a
        .store
        .with_conn(|c| c.query_row("SELECT customer_id, requester_email, body FROM customer_requests WHERE issue_id = ?1", [v["issue_id"].as_str().unwrap()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))))
        .unwrap();
    assert_eq!((customer.as_str(), email.as_str()), ("cust-acme", "bob@acme.test"));
    assert!(body.contains("VPN connection drops"));
    // A new company gets its first request. The workspace switch can
    // pause even a channel that opted in, without stopping Asks.
    let other = eml.replace("req-3@", "req-4@").replace("bob@acme.test", "kim@unknown.test");
    let (_, v) = a.deliver(&other, &address).await;
    assert!(v["customer_id"].is_string(), "{v}");
    a.store.mutate(&a.olga, None, &[m("customer_settings","customers","update",json!({"disabled_sources":["email"]}))]).unwrap();
    let (s,v) = a.deliver(&eml.replace("req-3@", "req-5@"), &address).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["customer_id"], Value::Null);
}

// ---- ASK-36: reopen on reply ------------------------------------------------------------------

#[tokio::test]
async fn a_closed_request_reopens_when_the_requester_replies() {
    let a = app();
    let (_, address) = a.address().await;
    let (_, v) = a.deliver(&fixture("asks_email", "request.eml"), &address).await;
    let issue = v["issue_id"].as_str().unwrap().to_string();
    let first = a.flush().await.remove(0);
    a.move_issue(&issue, "completed");
    let done = a.flush().await.remove(0);
    assert_eq!(a.issue_state_type(&issue), "completed");
    let eml = fixture("asks_email", "reply-outlook.eml").replace("{IN_REPLY_TO}", &done.message_id);
    let (s, v) = a.deliver(&eml, &address).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["reopened"], json!(true));
    assert_eq!(a.issue_state_type(&issue), "triage");
    // Canceled requests reopen too; an open one is left where it is.
    a.store.set_now(Some(t0() + 120_000));
    a.move_issue(&issue, "canceled");
    let eml = fixture("asks_email", "reply.eml").replace("{IN_REPLY_TO}", &first.message_id);
    let (_, v) = a.deliver(&eml, &address).await;
    assert_eq!(v["reopened"], json!(true));
    a.move_issue(&issue, "started");
    let eml2 = eml.replace("reply-1@", "reply-9@");
    let (_, v) = a.deliver(&eml2, &address).await;
    assert_eq!(v["reopened"], json!(false));
    assert_eq!(a.issue_state_type(&issue), "started");
}

// ---- the portal (ASK-30 to ASK-35) ------------------------------------------------------------

const SAMLP: &str = "urn:oasis:names:tc:SAML:2.0:protocol";
const SAML: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
const DS: &str = "http://www.w3.org/2000/09/xmldsig#";

struct Assert<'a> {
    id: &'a str,
    email: &'a str,
    in_response_to: Option<&'a str>,
    base: &'a str,
}

thread_local! {
    /// Issue, not-before and not-on-or-after instants, when not the fixtures' (the evidence signer).
    static TIMES: std::cell::RefCell<Option<[String; 3]>> = const { std::cell::RefCell::new(None) };
}

fn assertion_xml(a: &Assert<'_>, ns: bool, sig: &str) -> String {
    let [issued, not_before, not_after] = TIMES.with(|t| t.borrow().clone()).unwrap_or_else(|| ["2027-01-15T10:00:00Z".into(), "2027-01-15T09:59:00Z".into(), "2027-01-15T10:05:00Z".into()]);
    let irt = a.in_response_to.map(|i| format!(r#" InResponseTo="{i}""#)).unwrap_or_default();
    let xmlns = if ns { format!(r#" xmlns:saml="{SAML}""#) } else { String::new() };
    format!(
        r#"<saml:Assertion{xmlns} Version="2.0" ID="{id}" IssueInstant="{issued}"><saml:Issuer>{IDP}</saml:Issuer>{sig}<saml:Subject><saml:NameID>{email}</saml:NameID><saml:SubjectConfirmation Method="urn:oasis:names:tc:SAML:2.0:cm:bearer"><saml:SubjectConfirmationData NotOnOrAfter="{not_after}" Recipient="{base}/asks/saml/acs"{irt}/></saml:SubjectConfirmation></saml:Subject><saml:Conditions NotBefore="{not_before}" NotOnOrAfter="{not_after}"><saml:AudienceRestriction><saml:Audience>{base}/asks/saml/metadata</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:AttributeStatement><saml:Attribute Name="firstName"><saml:AttributeValue>Zoe</saml:AttributeValue></saml:Attribute><saml:Attribute Name="lastName"><saml:AttributeValue>Quinn</saml:AttributeValue></saml:Attribute></saml:AttributeStatement></saml:Assertion>"#,
        id = a.id,
        email = a.email,
        base = a.base,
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

/// A SAML response whose assertion is signed by the test identity provider's key.
fn signed_response(a: &Assert<'_>) -> String {
    let digest = STANDARD.encode(Sha256::digest(c14n_root(&assertion_xml(a, true, "")).as_bytes()));
    let si = format!(
        r##"<ds:SignedInfo xmlns:ds="{DS}"><ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/><ds:SignatureMethod Algorithm="http://www.w3.org/2001/04/xmldsig-more#rsa-sha256"/><ds:Reference URI="#{id}"><ds:Transforms><ds:Transform Algorithm="http://www.w3.org/2000/09/xmldsig#enveloped-signature"/><ds:Transform Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/></ds:Transforms><ds:DigestMethod Algorithm="http://www.w3.org/2001/04/xmlenc#sha256"/><ds:DigestValue>{digest}</ds:DigestValue></ds:Reference></ds:SignedInfo>"##,
        id = a.id
    );
    let value = sign_rsa(c14n_root(&si).as_bytes());
    let sig = format!(r#"<ds:Signature xmlns:ds="{DS}">{}<ds:SignatureValue>{value}</ds:SignatureValue></ds:Signature>"#, si.replacen(&format!(r#" xmlns:ds="{DS}""#), "", 1));
    format!(
        r#"<samlp:Response xmlns:samlp="{SAMLP}" xmlns:saml="{SAML}" ID="_r{id}" Version="2.0" IssueInstant="2027-01-15T10:00:00Z" Destination="{base}/asks/saml/acs"><saml:Issuer>{IDP}</saml:Issuer><samlp:Status><samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Success"/></samlp:Status>{body}</samlp:Response>"#,
        id = a.id,
        base = a.base,
        body = assertion_xml(a, false, &sig)
    )
}

fn inflate_stored(mut d: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    loop {
        let last = d[0] & 1;
        let len = u16::from_le_bytes([d[1], d[2]]) as usize;
        out.extend_from_slice(&d[5..5 + len]);
        d = &d[5 + len..];
        if last == 1 {
            return out;
        }
    }
}

impl App {
    /// Advanced Asks with web forms, the identity provider's metadata, and two pages.
    async fn portal(&self) -> (String, String) {
        self.store.mutate(&self.olga, None, &[m("asks_settings", "asks", "update", json!({"level": "advanced", "web_forms": true}))]).unwrap();
        self.template(
            "tpl-laptop",
            json!({"name": "New laptop", "description": "Order a work laptop", "kind": "form", "form": [
                {"id": "intro", "type": "instructions", "label": "Laptops ship within a week."},
                {"id": "model", "type": "dropdown", "label": "Model", "options": ["13-inch", "15-inch"], "required": true},
                {"id": "why", "type": "textarea", "label": "Why do you need it?", "maps_to": "description"},
                {"id": "urgency", "type": "dropdown", "label": "Urgency", "options": ["Urgent", "High", "Low"], "maps_to": "priority"},
                {"id": "extras", "type": "checkboxes", "label": "Extras", "options": ["Dock", "Mouse"]}
            ]}),
        );
        self.template("tpl-access", json!({"name": "Access request", "kind": "standard", "body": "Which system?"}));
        let (s, v) = self.api("PUT", "/api/asks/portal", &self.olga_t, Some(json!({"metadata_xml": fixture("identity", "idp-metadata.xml")}))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let (s, v) = self
            .api("POST", "/api/asks/portal/pages", &self.olga_t, Some(json!({"name": "IT", "description": "Laptops, accounts and access", "template_ids": ["tpl-laptop", "tpl-access"], "reply_format": "Thanks {requester_name}! {identifier} is in."})))
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        (v["id"].as_str().unwrap().to_string(), v["slug"].as_str().unwrap().to_string())
    }

    /// Sign in to the portal through the identity provider: the session cookie.
    async fn portal_sign_in(&self, email: &str, base: &str) -> String {
        let (s, h, _) = self.raw("GET", "/asks/sign-in?to=/asks", &[], vec![]).await;
        assert_eq!(s, StatusCode::SEE_OTHER);
        let loc = h["location"].to_str().unwrap().to_string();
        assert!(loc.starts_with("https://idp.acme.test/sso?") || loc.starts_with("https://idp.acme.test/"), "{loc}");
        let query = loc.split_once('?').unwrap().1;
        let params: std::collections::HashMap<String, String> = serde_urlencoded::from_str(query).unwrap();
        let xml = String::from_utf8(inflate_stored(&STANDARD.decode(&params["SAMLRequest"]).unwrap())).unwrap();
        assert!(xml.contains(&format!(r#"AssertionConsumerServiceURL="{base}/asks/saml/acs""#)), "{xml}");
        assert!(xml.contains(&format!("<saml:Issuer>{base}/asks/saml/metadata</saml:Issuer>")), "{xml}");
        let id = xml.split("ID=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
        let response = signed_response(&Assert { id: &format!("_a{}", uid().replace('-', "")), email, in_response_to: Some(&id), base });
        let (s, h, text) = self.acs(&response, "/asks").await;
        assert_eq!(s, StatusCode::SEE_OTHER, "{text}");
        let set = h["set-cookie"].to_str().unwrap();
        assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax") && set.contains("Secure"), "{set}");
        set.split(';').next().unwrap().to_string()
    }

    async fn acs(&self, xml: &str, relay: &str) -> (StatusCode, HeaderMap, String) {
        let form = serde_urlencoded::to_string([("SAMLResponse", STANDARD.encode(xml)), ("RelayState", relay.to_string())]).unwrap();
        self.raw("POST", "/asks/saml/acs", &[("content-type", "application/x-www-form-urlencoded".into())], form.into_bytes()).await
    }

    async fn page(&self, path: &str, cookie: &str) -> (StatusCode, String) {
        let (s, _, text) = self.raw("GET", path, &[("cookie", cookie.to_string())], vec![]).await;
        (s, text)
    }

    async fn submit(&self, path: &str, cookie: &str, fields: &[(&str, &str)]) -> (StatusCode, String) {
        let body = serde_urlencoded::to_string(fields).unwrap();
        let (s, _, text) = self.raw("POST", path, &[("cookie", cookie.to_string()), ("content-type", "application/x-www-form-urlencoded".into())], body.into_bytes()).await;
        (s, text)
    }
}

fn csrf(html: &str) -> String {
    html.split(r#"name="csrf" value=""#).nth(1).unwrap().split('"').next().unwrap().to_string()
}

#[tokio::test]
async fn portal_pages_hold_up_to_thirty_forms_from_team_templates_and_the_portal_has_thirty_pages() {
    let a = app();
    // Web forms are an advanced feature.
    let (s, v) = a.api("POST", "/api/asks/portal/pages", &a.olga_t, Some(json!({"name": "IT"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (page, slug) = a.portal().await;
    assert_eq!(slug, "it");
    let (s, v) = a.api("GET", "/api/asks/portal", &a.olga_t, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["pages"][0]["forms"].as_array().unwrap().iter().map(|f| f["kind"].as_str().unwrap()).collect::<Vec<_>>(), ["form", "standard"]);
    assert_eq!(v["pages"][0]["description"], json!("Laptops, accounts and access"));
    assert_eq!(v["limits"], json!({"pages": 30, "forms_per_page": 30}));
    // Members can't change the portal.
    let (s, _) = a.api("GET", "/api/asks/portal", &a.mia_t, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // Name, description, URL, forms and reply format are edited per page.
    let (s, v) = a.api("PUT", &format!("/api/asks/portal/pages/{page}"), &a.olga_t, Some(json!({"name": "IT help", "slug": "it-help", "template_ids": ["tpl-access"], "reply_format": "Got it."}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["name"].clone(), v["slug"].clone(), v["forms"].as_array().unwrap().len(), v["reply_format"].clone()), (json!("IT help"), json!("it-help"), 1, json!("Got it.")));
    // At most 30 forms on a page.
    let ids: Vec<String> = (0..31).map(|i| format!("tpl-{i}")).collect();
    for id in &ids {
        a.template(id, json!({"name": id, "kind": "standard"}));
    }
    let (s, v) = a.api("PUT", &format!("/api/asks/portal/pages/{page}"), &a.olga_t, Some(json!({"template_ids": ids}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = a.api("PUT", &format!("/api/asks/portal/pages/{page}"), &a.olga_t, Some(json!({"template_ids": &ids[..30]}))).await;
    assert_eq!(s, StatusCode::OK);
    // Workspace templates are not forms.
    a.store.mutate(&a.olga, None, &[m("templates", "tpl-ws", "create", json!({"name": "Workspace", "kind": "standard"}))]).unwrap();
    let (s, _) = a.api("POST", "/api/asks/portal/pages", &a.olga_t, Some(json!({"name": "Other", "template_ids": ["tpl-ws"]}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // At most 30 pages.
    for i in 1..30 {
        let (s, v) = a.api("POST", "/api/asks/portal/pages", &a.olga_t, Some(json!({"name": format!("Page {i}")}))).await;
        assert_eq!(s, StatusCode::CREATED, "{i}: {v}");
    }
    let (s, v) = a.api("POST", "/api/asks/portal/pages", &a.olga_t, Some(json!({"name": "One too many"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("30 pages"));
    let (s, _) = a.api("DELETE", &format!("/api/asks/portal/pages/{page}"), &a.olga_t, None).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn the_portal_signs_people_in_with_its_own_saml_app_and_refuses_other_assertions() {
    let a = app();
    let (s, _, _) = a.raw("GET", "/asks", &[], vec![]).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "closed until web forms are on");
    a.portal().await;
    // The values for the identity provider, and SP metadata to import.
    let (_, v) = a.api("GET", "/api/asks/portal", &a.olga_t, None).await;
    assert_eq!(v["saml"]["service_provider"]["acs_url"], json!(format!("{PUBLIC}/asks/saml/acs")));
    assert_eq!(v["saml"]["service_provider"]["entity_id"], json!(format!("{PUBLIC}/asks/saml/metadata")));
    assert_eq!(v["saml"]["idp_entity_id"], json!(IDP));
    let (s, _, xml) = a.raw("GET", "/asks/saml/metadata", &[], vec![]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(xml.contains(&format!(r#"Location="{PUBLIC}/asks/saml/acs""#)));
    // Unsigned-in visitors are sent to sign in, and come back where they were going.
    let (s, h, _) = a.raw("GET", "/asks/it", &[], vec![]).await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    assert!(h["location"].to_str().unwrap().starts_with("/asks/sign-in?to="));
    // An assertion for workspace sign-in (another audience) is refused.
    let wrong = signed_response(&Assert { id: "_wrong1", email: "zoe@acme.test", in_response_to: None, base: &format!("{PUBLIC}/auth") });
    let (s, _, text) = a.acs(&wrong, "/asks").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{text}");
    // A tampered assertion is refused.
    let tampered = signed_response(&Assert { id: "_tamper1", email: "zoe@acme.test", in_response_to: None, base: PUBLIC }).replace("zoe@acme.test", "mallory@acme.test");
    let (s, _, _) = a.acs(&tampered, "/asks").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // An answer to a request this portal never sent is refused.
    let stray = signed_response(&Assert { id: "_stray1", email: "zoe@acme.test", in_response_to: Some("_nope"), base: PUBLIC });
    let (s, _, _) = a.acs(&stray, "/asks").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // The full flow; replaying the same assertion is refused.
    let cookie = a.portal_sign_in("zoe@acme.test", PUBLIC).await;
    let idp_initiated = signed_response(&Assert { id: "_idp1", email: "zoe@acme.test", in_response_to: None, base: PUBLIC });
    let (s, _, _) = a.acs(&idp_initiated, "/asks").await;
    assert_eq!(s, StatusCode::SEE_OTHER, "sign-in from the identity provider's dashboard works");
    let (s, _, _) = a.acs(&idp_initiated, "/asks").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "an assertion is used once");
    let (s, html) = a.page("/asks", &cookie).await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("Zoe Quinn") && html.contains(r#"href="/asks/it""#) && html.contains("Laptops, accounts and access"), "{html}");
    // Signing out needs the session's CSRF token, which the page's sign-out form carries: a
    // cross-site post without it (or with another) changes nothing.
    let (s, _) = a.submit("/asks/sign-out", &cookie, &[]).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = a.submit("/asks/sign-out", &cookie, &[("csrf", "forged")]).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = a.page("/asks", &cookie).await;
    assert_eq!(s, StatusCode::OK, "still signed in");
    let token = csrf(&html);
    assert!(html.contains(r#"action="/asks/sign-out""#) && html.contains(&format!(r#"name="csrf" value="{token}""#)), "the header form carries the token");
    let (s, _) = a.submit("/asks/sign-out", &cookie, &[("csrf", &token)]).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = a.page("/asks", &cookie).await;
    assert_eq!(s, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_portal_form_files_an_ask_sends_a_confirmation_and_then_syncs_the_thread() {
    let a = app();
    let (page, _) = a.portal().await;
    let cookie = a.portal_sign_in("zoe@acme.test", PUBLIC).await;
    let (s, html) = a.page("/asks/it", &cookie).await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains(r#"href="/asks/it/tpl-laptop""#) && html.contains("Order a work laptop"));
    let (s, form) = a.page("/asks/it/tpl-laptop", &cookie).await;
    assert_eq!(s, StatusCode::OK);
    for bit in ["Laptops ship within a week.", r#"name="f.model""#, "<option>15-inch</option>", r#"name="f.extras" value="Dock""#, r#"name="title""#] {
        assert!(form.contains(bit), "{bit}: {form}");
    }
    let token = csrf(&form);
    // Without the form's token: refused.
    let (s, _) = a.submit("/asks/it/tpl-laptop", &cookie, &[("csrf", "forged"), ("f.model", "13-inch")]).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // A required input left empty: the form again, with the error.
    let (s, html) = a.submit("/asks/it/tpl-laptop", &cookie, &[("csrf", &token), ("title", "Laptop for Zoe"), ("f.why", "Mine broke")]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(html.contains("Fill in: Model") && html.contains("Laptop for Zoe"), "{html}");
    let (s, html) = a
        .submit("/asks/it/tpl-laptop", &cookie, &[("csrf", &token), ("title", "Laptop for Zoe"), ("f.model", "15-inch"), ("f.why", "Mine broke"), ("f.urgency", "High"), ("f.extras", "Dock"), ("f.extras", "Mouse")])
        .await;
    assert_eq!(s, StatusCode::CREATED, "{html}");
    assert!(html.contains("TNG-1") && html.contains("zoe@acme.test"), "{html}");
    let issue: String = a.q("SELECT issue_id FROM asks", &[]);
    let (title, desc, prio, source): (String, String, i64, String) =
        a.store.with_conn(|c| c.query_row("SELECT title, description, priority, source FROM issues WHERE id = ?1", [&issue], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))).unwrap();
    assert_eq!((title.as_str(), prio, source.as_str()), ("Laptop for Zoe", 2, "form"));
    assert!(desc.starts_with("Mine broke") && desc.contains("**Model**\n15-inch") && desc.contains("- Dock\n- Mouse"), "{desc}");
    assert_eq!(a.issue_state_type(&issue), "triage");
    let (email, name, channel): (String, String, String) = a.store.with_conn(|c| c.query_row("SELECT requester_email, requester_name, channel_id FROM asks", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))).unwrap();
    assert_eq!((email.as_str(), name.as_str(), channel.as_str()), ("zoe@acme.test", "Zoe Quinn", page.as_str()));
    // The confirmation, in the page's reply format.
    let out = a.flush().await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].to, "zoe@acme.test");
    assert_eq!(out[0].body, "Thanks Zoe Quinn! TNG-1 is in.");
    assert_eq!(out[0].subject, "Laptop for Zoe [TNG-1]");
    let portal_alias: String = a.q("SELECT alias FROM ask_portal", &[]);
    assert_eq!(out[0].reply_to.as_deref(), Some(format!("{portal_alias}@{DOMAIN}").as_str()));
    // The portal home lists the requester's own requests.
    let (_, home) = a.page("/asks", &cookie).await;
    assert!(home.contains("Your requests") && home.contains("Laptop for Zoe"), "{home}");
    // Then the thread syncs: a team reply goes out, the requester's answer comes back.
    let root: String = a.q("SELECT root_comment_id FROM ask_threads", &[]);
    a.store.mutate(&a.mia, None, &[m("comments", &uid(), "create", json!({"issue_id": issue, "parent_id": root, "body": "Which keyboard layout?"}))]).unwrap();
    let out2 = a.flush().await;
    assert_eq!(out2.len(), 1);
    assert_eq!(out2[0].in_reply_to.as_deref(), Some(out[0].message_id.as_str()));
    let eml = fixture("asks_email", "reply.eml").replace("bob@acme.test", "zoe@acme.test").replace("{IN_REPLY_TO}", &out2[0].message_id);
    let (s, v) = a.deliver(&eml, &format!("{portal_alias}@{DOMAIN}")).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let parent: String = a.q("SELECT parent_id FROM comments WHERE id = ?1", &[&v["comment_id"].as_str().unwrap()]);
    assert_eq!(parent, root);
    // Mail to the portal address that is not a reply files nothing.
    let (s, v) = a.deliver(&fixture("asks_email", "request.eml"), &format!("{portal_alias}@{DOMAIN}")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["skipped"].is_string());
}

#[tokio::test]
async fn a_custom_domain_is_verified_by_dns_and_moves_the_portal_and_its_sender() {
    let a = app();
    a.portal().await;
    let (s, v) = a.api("PUT", "/api/asks/portal", &a.olga_t, Some(json!({"domain": "asks.acme.test", "sender_address": "requests@acme.test"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["domain_verified"], json!(false));
    let record = v["domain_record"].clone();
    assert_eq!(record["name"], json!("_tangent-portal.asks.acme.test"));
    assert_eq!(v["portal_url"], json!(format!("{PUBLIC}/asks")), "the default address until verified");
    // Wrong record: still pending.
    a.dns.set("_tangent-portal.asks.acme.test", &["tangent-portal-verification=nope"]);
    let (_, v) = a.api("POST", "/api/asks/portal/domain/verify", &a.olga_t, None).await;
    assert_eq!(v["domain_verified"], json!(false), "{v}");
    a.dns.set("_tangent-portal.asks.acme.test", &[record["value"].as_str().unwrap()]);
    // The sender domain's records as well.
    let sender_records = v["sender_domain"]["records"].as_array().unwrap().clone();
    a.dns.set("_tangent-asks.acme.test", &[sender_records[0]["value"].as_str().unwrap()]);
    a.dns.set("acme.test", &["v=spf1 include:relay.example ~all"]);
    a.dns.set("tangent._domainkey.acme.test", &["v=DKIM1; k=rsa; p=MIIBIjANBgkq"]);
    a.dns.set("_dmarc.acme.test", &["v=DMARC1; p=none"]);
    let (s, v) = a.api("POST", "/api/asks/portal/domain/verify", &a.olga_t, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["domain_verified"], json!(true), "{v}");
    assert_eq!(v["sender_domain"]["verified"], json!(true), "{v}");
    assert_eq!(v["portal_url"], json!("https://asks.acme.test/asks"));
    assert_eq!(v["saml"]["service_provider"]["acs_url"], json!("https://asks.acme.test/asks/saml/acs"));
    assert_eq!(v["replies_from"], json!("requests@acme.test"));
    // Sign-in now runs on the custom domain; an assertion for the old address is refused.
    let old = signed_response(&Assert { id: "_old1", email: "zoe@acme.test", in_response_to: None, base: PUBLIC });
    let (s, _, _) = a.acs(&old, "/asks").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let cookie = a.portal_sign_in("zoe@acme.test", "https://asks.acme.test").await;
    let (_, form) = a.page("/asks/it/tpl-access", &cookie).await;
    let (s, html) = a.submit("/asks/it/tpl-access", &cookie, &[("csrf", &csrf(&form)), ("title", "Access to the finance share"), ("description", "Read only, please")]).await;
    assert_eq!(s, StatusCode::CREATED, "{html}");
    let out = a.flush().await;
    assert_eq!(out.len(), 1);
    assert!(out[0].from.ends_with("<requests@acme.test>"), "{}", out[0].from);
    assert_eq!(out[0].reply_to.as_deref(), Some("requests@acme.test"));
    let audit: i64 = a.q("SELECT COUNT(*) FROM audit_events WHERE type IN ('asks.portal_domain_verified', 'asks.portal_saml_configured')", &[]);
    assert_eq!(audit, 2);
}

/// The evidence scripts' identity provider: signs a response for the running portal.
/// `ASK_SAML_BASE`, `ASK_SAML_IRT` (the AuthnRequest ID), `ASK_SAML_EMAIL`, `ASK_SAML_OUT`.
#[test]
#[ignore]
fn sign_portal_response_for_evidence() {
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
    let now = tangent_server::time::system_ms();
    let iso = |ms: i64| tangent_server::time::format_ts(ms).split('.').next().unwrap().to_string() + "Z";
    TIMES.with(|t| *t.borrow_mut() = Some([iso(now), iso(now - 60_000), iso(now + 5 * 60_000)]));
    let (base, irt, email) = (var("ASK_SAML_BASE"), var("ASK_SAML_IRT"), var("ASK_SAML_EMAIL"));
    let id = format!("_ev{}", uid().replace('-', ""));
    let xml = signed_response(&Assert { id: &id, email: &email, in_response_to: Some(&irt), base: &base });
    std::fs::write(var("ASK_SAML_OUT"), xml).unwrap();
}

// ---- wave 22 defects --------------------------------------------------------------------------

/// The request, its creation auto-reply sent, and the thread's ids: (issue, root comment, the
/// auto-reply's Message-ID).
async fn filed(a: &App, address: &str) -> (String, String, String) {
    let (s, v) = a.deliver(&fixture("asks_email", "request.eml"), address).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let out = a.flush().await;
    assert_eq!(out.len(), 1, "the creation auto-reply");
    (v["issue_id"].as_str().unwrap().to_string(), v["thread_comment_id"].as_str().unwrap().to_string(), out[0].message_id.clone())
}

fn thread_replies(a: &App, root: &str) -> i64 {
    a.q("SELECT COUNT(*) FROM comments WHERE parent_id = ?1", &[&root])
}

#[tokio::test]
async fn with_sync_replies_off_nothing_posted_in_the_thread_is_emailed() {
    let a = app();
    let (channel, address) = a.address().await;
    let (issue, root, _) = filed(&a, &address).await;
    let (s, v) = a.api("PUT", &format!("/api/asks/email/{channel}"), &a.mia_t, Some(json!({"sync_replies": false}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    a.store.mutate(&a.mia, None, &[m("comments", &uid(), "create", json!({"issue_id": issue, "parent_id": root, "body": "Internal now: let's check the lease."}))]).unwrap();
    let out = a.flush().await;
    assert!(out.is_empty(), "sync off: the requester gets nothing from the thread: {out:?}");
    // Back on, the next reply goes out (the one written while off stays internal).
    a.api("PUT", &format!("/api/asks/email/{channel}"), &a.mia_t, Some(json!({"sync_replies": true}))).await;
    a.store.mutate(&a.mia, None, &[m("comments", &uid(), "create", json!({"issue_id": issue, "parent_id": root, "body": "Could you try again?"}))]).unwrap();
    let out = a.flush().await;
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(out[0].body.starts_with("Could you try again?"));
}

#[tokio::test]
async fn automatic_replies_never_become_requests_or_thread_replies_or_reopen_them() {
    let a = app();
    let (_, address) = a.address().await;
    let (issue, root, auto_id) = filed(&a, &address).await;
    a.move_issue(&issue, "completed");
    assert_eq!(a.flush().await.len(), 1, "the completion auto-reply");
    // An out-of-office answer to our auto-reply (Auto-Submitted: auto-replied).
    let ooo = fixture("asks_email", "ooo-reply.eml").replace("{IN_REPLY_TO}", &auto_id);
    let (s, v) = a.deliver(&ooo, &address).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["skipped"].as_str().unwrap().contains("automatic"), "{v}");
    // X-Autoreply, also in the thread.
    let x = fixture("asks_email", "x-autoreply.eml").replace("{IN_REPLY_TO}", &auto_id);
    let (s, v) = a.deliver(&x, &address).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(thread_replies(&a, &root), 0, "no thread reply");
    assert_eq!(a.issue_state_type(&issue), "completed", "not reopened");
    // Bulk mail to the address files nothing.
    let (s, v) = a.deliver(&fixture("asks_email", "bulk-request.eml"), &address).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let issues: i64 = a.q("SELECT COUNT(*) FROM issues", &[]);
    assert_eq!(issues, 1);
    assert!(a.flush().await.is_empty(), "nothing is answered");
    // Auto-Submitted: no is a person's mail.
    let person = fixture("asks_email", "reply.eml").replace("{IN_REPLY_TO}", &auto_id).replace("MIME-Version: 1.0", "Auto-Submitted: no\nMIME-Version: 1.0");
    let (s, v) = a.deliver(&person, &address).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(a.issue_state_type(&issue), "triage", "a person's reply reopens");
}

#[test]
fn automatic_headers_are_recognised() {
    use tangent_server::email_intake::is_automatic;
    let h = |pairs: &'static [(&'static str, &'static str)]| move |n: &str| pairs.iter().find(|(k, _)| *k == n).map(|(_, v)| *v);
    assert!(is_automatic(h(&[("auto-submitted", "auto-replied")])));
    assert!(is_automatic(h(&[("auto-submitted", "auto-generated; type=bounce")])));
    assert!(!is_automatic(h(&[("auto-submitted", "no")])));
    assert!(!is_automatic(h(&[("auto-submitted", "auto-forwarded")])), "a forwarded company mailbox is the documented setup");
    for p in ["bulk", "list", "junk", "Bulk"] {
        let pairs: &'static [(&'static str, &'static str)] = Box::leak(Box::new([("precedence", p)]));
        assert!(is_automatic(h(pairs)), "{p}");
    }
    assert!(!is_automatic(h(&[("precedence", "first-class")])));
    assert!(is_automatic(h(&[("x-autoreply", "yes")])));
    assert!(is_automatic(h(&[("x-autorespond", "Out of office")])));
    assert!(!is_automatic(h(&[])));
}

#[tokio::test]
async fn a_wildcard_tag_or_another_addresss_thread_never_matches() {
    let a = app();
    let (_, address) = a.address().await;
    let (_, root, auto_id) = filed(&a, &address).await;
    let ask: String = a.q("SELECT ask_id FROM ask_threads", &[]);
    let (alias, domain) = address.split_once('@').unwrap();
    // `%` (and `_`) in the tag are not wildcards.
    for (i, tag) in ["%25%25%25%25%25%25%25%25", "________"].iter().enumerate() {
        let eml = fixture("asks_email", "tagged-reply.eml").replace("tagged-1@", &format!("wild-{i}@"));
        let (s, v) = a.deliver(&eml, &format!("{alias}%2B{tag}@{domain}")).await;
        assert_eq!(s, StatusCode::CREATED, "{tag}: {v}");
        assert!(v["comment_id"].is_null() && v["issue_id"].is_string(), "{tag}: filed as a new request, not a reply: {v}");
        assert_eq!(thread_replies(&a, &root), 0, "{tag}");
    }
    // The real tag still works.
    let eml = fixture("asks_email", "tagged-reply.eml").replace("tagged-1@", "tagged-2@");
    let (s, v) = a.deliver(&eml, &format!("{alias}%2B{}@{domain}", &ask[..8])).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert!(v["comment_id"].is_string(), "{v}");
    assert_eq!(thread_replies(&a, &root), 1);

    // A reply that names this thread but went to another address is not a reply here.
    let (s, v) = a.api("POST", "/api/asks/email", &a.olga_t, Some(json!({"name": "HR", "team_id": a.tng}))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let other = v["address"].as_str().unwrap().to_string();
    let eml = fixture("asks_email", "reply.eml").replace("{IN_REPLY_TO}", &auto_id);
    let (s, v) = a.deliver(&eml, &other).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert!(v["comment_id"].is_null(), "{v}");
    assert_eq!(thread_replies(&a, &root), 1, "the other address's mail did not join this thread");
}

#[tokio::test]
async fn a_members_address_settings_are_written_as_them_and_checked_by_the_store() {
    let a = app();
    let (channel, _) = a.address().await;
    let (s, v) = a.api("PUT", &format!("/api/asks/email/{channel}"), &a.mia_t, Some(json!({"template_id": null}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let actor: String = a.q("SELECT COALESCE(actor_id, '') FROM ops WHERE entity = 'intake_channels' AND entity_id = ?1 ORDER BY seq DESC LIMIT 1", &[&channel]);
    assert_eq!(actor, a.mia, "the op log names the member");
    // The store lets a member change team and template only.
    let e = a.store.mutate(&a.mia, None, &[m("intake_channels", &channel, "update", json!({"name": "Renamed"}))]).unwrap_err();
    assert!(e.message.contains("only admins"), "{}", e.message);
    let e = a.store.mutate(&a.mia, None, &[m("intake_channels", &channel, "update", json!({"auto_create": true}))]).unwrap_err();
    assert!(e.message.contains("only admins"), "{}", e.message);
    // A member who doesn't see the address's team can't change it.
    let id = a.store.create_user("Ned Outsider", Some("ned@example.com"), "#111").unwrap();
    tangent_server::auth::set_role(&a.store, &id, "member").unwrap();
    let (other, _) = tangent_server::seed::create_team(&a.store, &a.olga, "OPS", "Ops", "#000").unwrap();
    a.store.mutate(&a.olga, None, &[m("teams", &a.tng, "update", json!({"private": true}))]).unwrap();
    let e = a.store.mutate(&id, None, &[m("intake_channels", &channel, "update", json!({"default_team_id": other, "teams": [{"team_id": other, "template_ids": []}]}))]).unwrap_err();
    assert!(e.message.contains("only admins"), "{}", e.message);
}

#[tokio::test]
async fn managers_rename_and_delete_an_address() {
    let a = app();
    let (channel, address) = a.address().await;
    let (s, v) = a.api("PUT", &format!("/api/asks/email/{channel}"), &a.olga_t, Some(json!({"name": "Helpdesk"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["name"], json!("Helpdesk"));
    let (s, _) = a.api("DELETE", &format!("/api/asks/email/{channel}"), &a.mia_t, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, v) = a.api("DELETE", &format!("/api/asks/email/{channel}"), &a.olga_t, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, v) = a.api("GET", "/api/asks/email", &a.olga_t, None).await;
    assert_eq!(v["channels"], json!([]));
    // Mail to it is no longer taken.
    let (s, _) = a.deliver(&fixture("asks_email", "request.eml"), &address).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let audit: i64 = a.q("SELECT COUNT(*) FROM audit_events WHERE type = 'asks.email_address_deleted'", &[]);
    assert_eq!(audit, 1);
    let (s, _) = a.api("DELETE", &format!("/api/asks/email/{channel}"), &a.olga_t, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}
