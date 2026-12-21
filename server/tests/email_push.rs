//! Email intake, email notifications, phone push and server mail (ISS-04, ISS-05, INBOX-15,
//! INBOX-18, INBOX-19, INBOX-21). Nothing here reaches a real mail server or Apple: intake mail
//! goes to the server's own SMTP listener, outbound mail to a local SMTP capture
//! (`smtp_intake::CaptureSink`), and push to an in-memory service or a local stand-in for APNs.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use lettre::message::{Attachment, MultiPart, SinglePart, header::ContentType};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::apns::{Apns, Device, Outcome, Push};
use tangent_server::auth::{AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::notify_delivery::Dispatcher;
use tangent_server::smtp_intake::CaptureSink;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tower::ServiceExt;

#[path = "shared/agents.rs"]
mod template_agents;

const T0: i64 = 1_800_000_000_000; // 2027-01-15T08:00:00Z, a Friday
const MIN: i64 = 60_000;
const DOMAIN: &str = "intake.test";

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

struct App {
    store: Arc<Store>,
    router: Router,
    config: Arc<Config>,
    owner: String,
    owner_token: String,
    mia: String,
    mia_token: String,
    pia: String,
    team: String,
    states: Vec<(String, String)>,
    /// What the server's own (sign-in and server-news) mailer sent.
    sent: Option<Arc<Mutex<Vec<tangent_server::auth::Email>>>>,
}

fn app_with(mailer: Mailer, sent: Option<Arc<Mutex<Vec<tangent_server::auth::Email>>>>) -> App {
    app_full(mailer, sent, None)
}

/// `app`, with the device routes using `push` for the device check.
fn app_with_push(push: Push) -> App {
    let (mailer, sent) = Mailer::capture();
    app_full(mailer, Some(sent), Some(Arc::new(push)))
}

fn app_full(mailer: Mailer, sent: Option<Arc<Mutex<Vec<tangent_server::auth::Email>>>>, push: Option<Arc<Push>>) -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    store.set_files_dir(Some(std::env::temp_dir().join(format!("tangent-email-push-{}", uid()))));
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    tangent_server::auth::set_role(&store, &owner, "owner").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&store, &mia, "member").unwrap();
    let pia = store.create_user("Pia Person", Some("pia@example.com"), "#333").unwrap();
    tangent_server::auth::set_role(&store, &pia, "member").unwrap();
    let (team, states) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    for u in [&mia, &pia] {
        store.mutate(&owner, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": u}))]).unwrap();
    }
    let owner_token = store.create_token(&owner, "t").unwrap();
    let mia_token = store.create_token(&mia, "t").unwrap();
    let store = Arc::new(store);
    let mut config = Config::new("http://tangent.test");
    config.inbound_email_domain = Some(DOMAIN.into());
    config.inbound_email_secret = Some("intake-secret".into());
    let mut auth = AuthConfig::new(Some("http://tangent.test".into()), "http://tangent.test", mailer);
    if let Some(p) = push {
        auth = auth.with_push(p);
    }
    let router = router_full(store.clone(), config.clone(), auth);
    App { store, router, config: Arc::new(config), owner, owner_token, mia, mia_token, pia, team, states, sent }
}

fn app() -> App {
    let (mailer, sent) = Mailer::capture();
    app_with(mailer, Some(sent))
}

impl App {
    async fn call(&self, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        let req = Request::builder().method(method).uri(path).header("content-type", "application/json").header("authorization", format!("Bearer {token}"));
        let res = self.router.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
    fn write(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).unwrap_or_else(|e| panic!("{entity} {kind}: {}", e.message));
    }
    fn create(&self, actor: &str, entity: &str, data: Value) -> String {
        let id = uid();
        self.write(actor, entity, &id, kind_create(), data);
        id
    }
    fn state(&self, name: &str) -> String {
        self.states.iter().find(|(n, _)| n == name).unwrap_or_else(|| panic!("no state {name}")).1.clone()
    }
    fn rows(&self, entity: &str) -> Vec<Value> {
        self.store.bootstrap().unwrap()["entities"][entity].as_array().cloned().unwrap_or_default()
    }
    fn issues_titled(&self, title: &str) -> Vec<Value> {
        self.rows("issues").into_iter().filter(|i| i["title"] == title).collect()
    }
    fn prefs(&self, user: &str, value: Value) {
        self.create(user, "user_preferences", json!({"key": "notification_channels", "value": value}));
    }
    fn notifications(&self, user: &str) -> Vec<Value> {
        self.rows("notifications").into_iter().filter(|n| n["user_id"] == user).collect()
    }
    fn delivery(&self, notification: &str, channel: &str) -> Option<(String, Option<String>)> {
        self.store.with_conn(|c| {
            c.query_row("SELECT state, reason FROM notification_deliveries WHERE notification_id = ?1 AND channel = ?2", [notification, channel], |r| Ok((r.get(0)?, r.get(1)?))).ok()
        })
    }
    fn count(&self, sql: &str) -> i64 {
        self.store.with_conn(|c| c.query_row(sql, [], |r| r.get(0)).unwrap())
    }
}

fn kind_create() -> &'static str {
    "create"
}

async fn smtp_listener(a: &App) -> String {
    let at = tangent_server::smtp_intake::spawn("127.0.0.1:0", a.store.clone(), a.config.clone()).await.unwrap();
    at.to_string()
}

fn transport(addr: &str) -> AsyncSmtpTransport<Tokio1Executor> {
    let (host, port) = addr.rsplit_once(':').unwrap();
    AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host).port(port.parse().unwrap()).build()
}

/// Talk SMTP by hand: each line is sent and the reply's code returned.
async fn raw_smtp(addr: &str, lines: &[&str]) -> Vec<String> {
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (rd, mut wr) = stream.into_split();
    let mut rd = BufReader::new(rd);
    let mut replies = vec![];
    let read_reply = async |rd: &mut BufReader<tokio::net::tcp::OwnedReadHalf>| {
        let mut out = String::new();
        loop {
            let mut l = String::new();
            rd.read_line(&mut l).await.unwrap();
            out.push_str(&l);
            if l.len() < 4 || l.as_bytes()[3] != b'-' {
                break;
            }
        }
        out
    };
    read_reply(&mut rd).await; // greeting
    for l in lines {
        wr.write_all(format!("{l}\r\n").as_bytes()).await.unwrap();
        replies.push(read_reply(&mut rd).await);
    }
    replies
}

#[tokio::test]
async fn iss_04_team_intake_address_over_smtp() {
    let a = app();
    // Turning the team's address on generates one; asking again returns the same one.
    let (s, on) = a.call("PUT", &format!("/api/teams/{}/intake-email", a.team), &a.owner_token, json!({"enabled": true})).await;
    assert_eq!(s, StatusCode::OK, "{on}");
    let address = on["address"]["email_address"].as_str().unwrap().to_string();
    assert!(address.starts_with("tng-") && address.ends_with("@intake.test"), "{address}");
    let (_, again) = a.call("PUT", &format!("/api/teams/{}/intake-email", a.team), &a.owner_token, json!({"enabled": true})).await;
    assert_eq!(again["address"]["email_address"], address.as_str());
    let (_, list) = a.call("GET", "/api/intake-email", &a.mia_token, json!(null)).await;
    assert_eq!(list["addresses"].as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list["addresses"][0]["kind"], "team");
    assert_eq!(list["max_bytes"], 25 * 1024 * 1024);

    // A customer with no account mails it through the built-in SMTP listener, with a PDF.
    let smtp = smtp_listener(&a).await;
    let pdf = b"%PDF-1.4 invoice that renders blank".to_vec();
    let msg = Message::builder()
        .from("Casey Customer <casey@customer.example>".parse().unwrap())
        .to(address.parse().unwrap())
        .subject("Invoice PDF is blank")
        .message_id(Some("<first-1@customer.example>".into()))
        .multipart(
            MultiPart::mixed()
                .singlepart(SinglePart::plain("Every invoice I download is an empty page.\nSince Monday.".to_string()))
                .singlepart(Attachment::new("invoice.pdf".into()).body(pdf.clone(), ContentType::parse("application/pdf").unwrap())),
        )
        .unwrap();
    transport(&smtp).send(msg).await.unwrap();
    let filed = a.issues_titled("Invoice PDF is blank");
    assert_eq!(filed.len(), 1);
    let issue = &filed[0];
    assert!(issue["description"].as_str().unwrap().contains("Every invoice I download is an empty page."), "{issue}");
    assert!(issue["description"].as_str().unwrap().contains("Emailed by Casey Customer <casey@customer.example>"));
    assert_eq!(issue["source"], "email");
    assert_eq!(issue["creator_id"], tangent_server::inbound::INBOUND_USER_ID);
    assert_eq!(issue["team_id"], a.team.as_str());
    // The attachment was copied into the file store and attached.
    let att = a.store.with_conn(|c| tangent_server::compat::db::plain_rows(c, "SELECT * FROM attachments WHERE issue_id = ?1", [issue["id"].as_str().unwrap()])).unwrap();
    assert_eq!(att.len(), 1, "{att:?}");
    let size: i64 = a.store.with_conn(|c| c.query_row("SELECT size FROM files WHERE id = ?1", [att[0]["file_id"].as_str().unwrap()], |r| r.get(0)).unwrap());
    assert_eq!(size, pdf.len() as i64);

    // Nothing goes back to the sender: the server's mailer never sent anything.
    assert!(a.sent.as_ref().unwrap().lock().unwrap().is_empty());

    // Unknown addresses are refused at RCPT (never an open relay); oversized mail is refused.
    let r = raw_smtp(&smtp, &["EHLO test", "MAIL FROM:<x@y.example>", "RCPT TO:<nobody@intake.test>", "RCPT TO:<someone@elsewhere.example>"]).await;
    assert!(r[0].contains("SIZE 26214400"), "{r:?}");
    assert!(r[2].starts_with("550") && r[3].starts_with("550"), "{r:?}");
    let r = raw_smtp(&smtp, &["HELO test", &format!("MAIL FROM:<x@y.example> SIZE={}", 26 * 1024 * 1024)]).await;
    assert!(r[1].starts_with("552"), "{r:?}");
    // A message that only turns out too big while it streams is refused as it passes the
    // limit, and the connection closed (`smtp_refuses_an_oversized_message_as_it_arrives`).
    {
        let stream = tokio::net::TcpStream::connect(&smtp).await.unwrap();
        let (rd, mut wr) = stream.into_split();
        let mut rd = BufReader::new(rd);
        let mut line = String::new();
        rd.read_line(&mut line).await.unwrap();
        for cmd in ["HELO t", "MAIL FROM:<x@y.example>", &format!("RCPT TO:<{address}>"), "DATA"] {
            wr.write_all(format!("{cmd}\r\n").as_bytes()).await.unwrap();
            line.clear();
            rd.read_line(&mut line).await.unwrap();
        }
        assert!(line.starts_with("354"), "{line}");
        wr.write_all(b"Subject: Too big\r\n\r\n").await.unwrap();
        let chunk = vec![b'a'; 998];
        for _ in 0..(26 * 1024 * 1024 / 1000) {
            if wr.write_all(&chunk).await.is_err() || wr.write_all(b"\r\n").await.is_err() {
                break;
            }
        }
        let _ = wr.write_all(b".\r\n").await;
        line.clear();
        rd.read_line(&mut line).await.unwrap();
        assert!(line.starts_with("552"), "{line}");
        assert!(a.issues_titled("Too big").is_empty());
    }

    // Turning it off: the address stops taking mail.
    let (_, off) = a.call("PUT", &format!("/api/teams/{}/intake-email", a.team), &a.owner_token, json!({"enabled": false})).await;
    assert_eq!(off, json!({"enabled": false}));
    let r = raw_smtp(&smtp, &["HELO test", "MAIL FROM:<x@y.example>", &format!("RCPT TO:<{address}>")]).await;
    assert!(r[2].starts_with("550"), "{r:?}");
    // Guests cannot manage addresses.
    let guest = a.store.create_user("Gus Guest", Some("gus@example.com"), "#444").unwrap();
    tangent_server::auth::set_role(&a.store, &guest, "guest").unwrap();
    let gt = a.store.create_token(&guest, "t").unwrap();
    let (s, _) = a.call("PUT", &format!("/api/teams/{}/intake-email", a.team), &gt, json!({"enabled": true})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn iss_05_template_address_applies_the_template() {
    let a = app();
    let bug = a.create(&a.owner, "labels", json!({"name": "Bug", "team_id": a.team}));
    let template = a.create(
        &a.owner,
        "templates",
        json!({
            "name": "Bug report", "team_id": a.team, "title": "Bug: ", "body": "Steps to reproduce",
            "fields": {"priority": 2, "label_ids": [bug], "assignee_id": a.mia, "state_id": a.state("Todo")},
            "children": [{"title": "Reproduce it", "fields": {"priority": 3}}]
        }),
    );
    let (s, on) = a.call("PUT", &format!("/api/templates/{template}/intake-email"), &a.owner_token, json!({"enabled": true})).await;
    assert_eq!(s, StatusCode::OK, "{on}");
    let address = on["address"]["email_address"].as_str().unwrap().to_string();
    assert!(address.starts_with("tng-bug-report-"), "{address}");
    assert_eq!(on["address"]["template_name"], "Bug report");

    let smtp = smtp_listener(&a).await;
    let msg = |subject: &str, id: &str, reply_to: Option<&str>| {
        let mut b = Message::builder()
            .from("dev@customer.example".parse().unwrap())
            .to(address.parse().unwrap())
            .subject(subject)
            .message_id(Some(id.to_string()));
        if let Some(r) = reply_to {
            b = b.in_reply_to(r.to_string()).references(r.to_string());
        }
        b.body("Search crashes when the query has an emoji.".to_string()).unwrap()
    };
    transport(&smtp).send(msg("Search crashes on emoji", "<orig@customer.example>", None)).await.unwrap();
    let filed = a.issues_titled("Search crashes on emoji");
    assert_eq!(filed.len(), 1, "the email's subject replaces the template's title");
    let i = &filed[0];
    assert!(i["description"].as_str().unwrap().starts_with("Search crashes when the query has an emoji."));
    assert!(!i["description"].as_str().unwrap().contains("Steps to reproduce"), "the email's text replaces the template's body");
    assert_eq!(i["priority"], 2);
    assert_eq!(i["assignee_id"], a.mia.as_str());
    assert_eq!(i["state_id"], a.state("Todo").as_str());
    assert_eq!(i["template_id"], template.as_str());
    assert_eq!(i["label_ids"], json!([bug]));
    // The template's sub-issue comes along.
    let subs: Vec<Value> = a.rows("issues").into_iter().filter(|s| s["parent_id"] == i["id"]).collect();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0]["title"], "Reproduce it");
    assert_eq!(subs[0]["priority"], 3);

    // A reply in the same email thread files nothing new.
    let before = a.rows("issues").len();
    transport(&smtp).send(msg("Re: Search crashes on emoji", "<reply@customer.example>", Some("<orig@customer.example>"))).await.unwrap();
    assert_eq!(a.rows("issues").len(), before);

    // A workspace template needs a team; form templates have no address.
    let ws = a.create(&a.owner, "templates", json!({"name": "Anything", "fields": {"priority": 4}}));
    let (s, e) = a.call("PUT", &format!("/api/templates/{ws}/intake-email"), &a.owner_token, json!({"enabled": true})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    let (s, on) = a.call("PUT", &format!("/api/templates/{ws}/intake-email"), &a.owner_token, json!({"enabled": true, "team_id": a.team})).await;
    assert_eq!(s, StatusCode::OK, "{on}");
    // The same mail through a provider webhook (Postmark) works the same way.
    let ws_addr = on["address"]["email_address"].as_str().unwrap().to_string();
    let body = json!({"FromFull": {"Email": "a@b.example", "Name": "A"}, "OriginalRecipient": ws_addr, "Subject": "Webhook filed", "TextBody": "Via Postmark", "MessageID": "pm-1"});
    let req = Request::builder().method("POST").uri("/api/inbound-email/postmark?key=intake-secret").header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
    let res = a.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    assert_eq!(a.issues_titled("Webhook filed")[0]["priority"], 4);
    // Turning the template's address off removes it.
    let (_, off) = a.call("PUT", &format!("/api/templates/{template}/intake-email"), &a.owner_token, json!({"enabled": false})).await;
    assert_eq!(off["enabled"], false);
    assert_eq!(a.count("SELECT COUNT(*) FROM inbound_token_settings WHERE intake_kind = 'template'"), 1);
}

/// Wave 27 fix: mail to a template's address still files the issue (and its sub-issue) once the
/// template's agent is uninstalled, without the agent; the answer says it was skipped.
#[tokio::test]
async fn a_template_address_skips_an_agent_that_was_uninstalled() {
    let a = app();
    let coder = template_agents::install(&a.store, &a.owner, "Coder");
    let template = a.create(
        &a.owner,
        "templates",
        json!({"name": "Agent fix", "team_id": a.team, "fields": {"priority": 2, "delegate_id": coder}, "children": [{"title": "Follow up", "fields": {"delegate_id": coder}}]}),
    );
    let (s, on) = a.call("PUT", &format!("/api/templates/{template}/intake-email"), &a.owner_token, json!({"enabled": true})).await;
    assert_eq!(s, StatusCode::OK, "{on}");
    let address = on["address"]["email_address"].as_str().unwrap().to_string();
    template_agents::uninstall(&a.store, &a.owner, "Coder");
    let body = json!({"FromFull": {"Email": "a@b.example", "Name": "A"}, "OriginalRecipient": address, "Subject": "Agent gone", "TextBody": "Still file it", "MessageID": "pm-agent"});
    let req = Request::builder().method("POST").uri("/api/inbound-email/postmark?key=intake-secret").header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
    let res = a.router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let answer: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null);
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    assert_eq!(answer["ignored"]["agent"], "skipped the template's agent Coder: it is no longer installed");
    let i = &a.issues_titled("Agent gone")[0];
    assert_eq!(i["priority"], 2);
    assert!(i["delegate_id"].is_null(), "{i}");
    let subs: Vec<Value> = a.rows("issues").into_iter().filter(|s| s["parent_id"] == i["id"]).collect();
    assert_eq!(subs.len(), 1);
    assert!(subs[0]["delegate_id"].is_null());
}

fn dispatcher(a: &App, mailer: Mailer, push: Push) -> Dispatcher {
    Dispatcher { store: a.store.clone(), mailer: Arc::new(mailer), push: Arc::new(push), public_url: "http://tangent.test".into() }
}

#[tokio::test]
async fn inbox_19_digest_waits_by_urgency_batches_and_skips_read() {
    let a = app();
    let (sink, url) = CaptureSink::start().await.unwrap();
    let (push, _) = Push::capture(&[]);
    let d = dispatcher(&a, Mailer::from_settings(Some(&url), Some("Tangent <notify@tangent.test>"), None).unwrap(), push);
    assert_eq!(d.run_once().await.emails, 0); // first run: delivery starts now

    // Olga assigns Mia an issue (urgent group: 5 minutes) and comments on another Mia follows.
    let assigned = a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "Fix the login loop", "assignee_id": a.mia}));
    let followed = a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "Tidy the settings page", "assignee_id": a.mia}));
    let read_one = a.notifications(&a.mia).into_iter().find(|n| n["issue_id"] == followed.as_str()).unwrap();
    // Mia reads that one in the app right away.
    a.write(&a.mia, "notifications", read_one["id"].as_str().unwrap(), "update", json!({"read_at": "2027-01-15T08:00:30.000Z"}));
    a.store.set_now(Some(T0 + MIN));
    a.create(&a.owner, "comments", json!({"issue_id": assigned, "body": "Repro steps are in the doc."}));

    a.store.set_now(Some(T0 + 3 * MIN));
    assert_eq!(d.run_once().await.emails, 0, "nothing is due before 5 minutes");
    assert!(sink.messages().is_empty());

    a.store.set_now(Some(T0 + 6 * MIN));
    let r = d.run_once().await;
    assert_eq!(r.emails, 1);
    let got = sink.messages();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].recipients, vec!["mia@example.com"]);
    let text = String::from_utf8_lossy(&got[0].data).to_string();
    assert!(text.contains("Subject: 2 unread notifications in Tangent"), "{text}");
    assert!(text.contains("TNG-1 Fix the login loop"), "{text}");
    assert!(text.contains("Olga Owner assigned you"));
    assert!(text.contains("Olga Owner commented: Repro steps are in the doc."));
    assert!(!text.contains("Tidy the settings page"), "the alert read in the app is left out");
    assert_eq!(a.delivery(read_one["id"].as_str().unwrap(), "email").unwrap(), ("skipped".into(), Some("already read in the app".into())));
    assert_eq!(d.run_once().await.emails, 0, "nothing goes out twice");

    // A normal-urgency alert waits 30 minutes, and is never mailed if read before then.
    a.store.set_now(Some(T0 + 10 * MIN));
    a.create(&a.owner, "comments", json!({"issue_id": followed, "body": "Moved the toggles."}));
    let late = a.notifications(&a.mia).into_iter().find(|n| n["kind"] == "comment" && n["issue_id"] == followed.as_str()).unwrap();
    a.store.set_now(Some(T0 + 30 * MIN));
    assert_eq!(d.run_once().await.emails, 0);
    a.write(&a.mia, "notifications", late["id"].as_str().unwrap(), "update", json!({"read_at": "2027-01-15T08:35:00.000Z"}));
    a.store.set_now(Some(T0 + 45 * MIN));
    assert_eq!(d.run_once().await.emails, 0);
    assert_eq!(sink.messages().len(), 1);
    assert_eq!(a.delivery(late["id"].as_str().unwrap(), "email").unwrap().0, "skipped");

    // Finished work is low urgency: 3 hours.
    let done = a.state("Done");
    a.store.set_now(Some(T0 + 60 * MIN));
    a.write(&a.owner, "issues", &followed, "update", json!({"state_id": done}));
    a.store.set_now(Some(T0 + 120 * MIN));
    assert_eq!(d.run_once().await.emails, 0, "a status change on finished work waits three hours");
    a.store.set_now(Some(T0 + 241 * MIN));
    assert_eq!(d.run_once().await.emails, 1);
    let last = String::from_utf8_lossy(&sink.messages()[1].data).to_string();
    assert!(last.contains("Olga Owner moved it to Done"), "{last}");
}

#[tokio::test]
async fn inbox_19_per_alert_format_and_groups_switched_off() {
    let a = app();
    let (sink, url) = CaptureSink::start().await.unwrap();
    let (push, _) = Push::capture(&[]);
    let d = dispatcher(&a, Mailer::from_settings(Some(&url), None, None).unwrap(), push);
    d.run_once().await;
    // Mia wants every alert on its own; Pia turned email off for comments.
    a.prefs(&a.mia, json!({"email": {"format": "each"}}));
    a.prefs(&a.pia, json!({"email": {"off": ["comments"]}}));
    let issue = a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "Rate limit the API", "assignee_id": a.mia}));
    a.write(&a.owner, "issues", &issue, "update", json!({"priority": 1}));
    a.create(&a.pia, "issue_subscriptions", json!({"issue_id": issue}));
    a.create(&a.owner, "comments", json!({"issue_id": issue, "body": "Started on this."}));
    a.store.set_now(Some(T0 + 10_000));
    let r = d.run_once().await;
    // Mia: assigned, priority, comment, each mailed at once. Pia: the comment is skipped.
    assert_eq!(r.emails, 3, "{r:?}");
    let subjects: Vec<String> = sink.messages().iter().map(|e| String::from_utf8_lossy(&e.data).lines().find(|l| l.starts_with("Subject:")).unwrap_or("").to_string()).collect();
    assert!(subjects.iter().all(|s| s.contains("TNG-1 Rate limit the API")), "{subjects:?}");
    assert!(sink.messages().iter().all(|e| e.recipients == vec!["mia@example.com"]));
    let pia_comment = a.notifications(&a.pia).into_iter().find(|n| n["kind"] == "comment").unwrap();
    assert_eq!(a.delivery(pia_comment["id"].as_str().unwrap(), "email").unwrap().1.as_deref(), Some("email is off for this group"));
}

#[tokio::test]
async fn inbox_18_push_honours_reachable_hours_and_groups() {
    let a = app();
    let (push, pushed) = Push::capture(&["dead00000000000000000000000000000000000000000000000000000000beef"]);
    let d = dispatcher(&a, Mailer::None, push);
    d.run_once().await;
    // Mia registers her phone (and an old one Apple no longer knows).
    let phone = "ab".repeat(32);
    let (s, _) = a.call("POST", "/api/push/devices", &a.mia_token, json!({"token": phone, "environment": "sandbox", "name": "Mia's iPhone"})).await;
    assert_eq!(s, StatusCode::CREATED);
    a.call("POST", "/api/push/devices", &a.mia_token, json!({"token": "dead00000000000000000000000000000000000000000000000000000000beef"})).await;
    let (_, st) = a.call("GET", "/api/notification-channels/status", &a.mia_token, json!(null)).await;
    // The route reports the server's own push setup (none in tests; this test pushes through a capture).
    assert_eq!(st["push"], "not_configured");
    assert_eq!(st["push_devices"], 2);
    assert_eq!(st["email"], "test");
    // Reachable on weekdays 09:00-18:00 Zurich time, and no pushes for comments.
    a.prefs(&a.mia, json!({"mobile": {"off": ["comments"]}, "schedule": {"enabled": true, "days": [1,2,3,4,5], "start": "09:00", "end": "18:00", "timezone": "Europe/Zurich"}}));

    // Friday 08:00 UTC is 09:00 in Zurich: reachable.
    let issue = a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "Payments page is slow", "assignee_id": a.mia}));
    let r = d.run_once().await;
    assert_eq!(r.pushed, 1, "{r:?}");
    let sent = pushed.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].device.token, phone);
    assert_eq!(sent[0].device.environment, "sandbox");
    assert_eq!(sent[0].payload["aps"]["alert"]["title"], "TNG-1 Payments page is slow");
    assert_eq!(sent[0].payload["aps"]["alert"]["body"], "Olga Owner assigned you");
    assert_eq!(sent[0].payload["issue_id"], issue.as_str());
    // The token Apple called unregistered is forgotten.
    assert_eq!(a.count("SELECT COUNT(*) FROM push_devices"), 1);

    // A comment: mobile is off for that group.
    a.create(&a.owner, "comments", json!({"issue_id": issue, "body": "Profiling now"}));
    d.run_once().await;
    assert_eq!(pushed.lock().unwrap().len(), 1);
    // Saturday: outside reachable hours, the alert stays in the inbox only.
    a.store.set_now(Some(T0 + 24 * 60 * MIN + 2 * 60 * MIN));
    a.write(&a.owner, "issues", &issue, "update", json!({"priority": 1}));
    d.run_once().await;
    assert_eq!(pushed.lock().unwrap().len(), 1);
    let sat = a.notifications(&a.mia).into_iter().find(|n| n["kind"] == "priority").unwrap();
    assert_eq!(a.delivery(sat["id"].as_str().unwrap(), "push").unwrap().1.as_deref(), Some("outside reachable hours"));
    // Monday 10:00 Zurich: pushed again.
    a.store.set_now(Some(T0 + 3 * 24 * 60 * MIN + 60 * MIN));
    a.write(&a.owner, "issues", &issue, "update", json!({"priority": 2}));
    d.run_once().await;
    assert_eq!(pushed.lock().unwrap().len(), 2);
    assert_eq!(pushed.lock().unwrap()[1].payload["aps"]["alert"]["body"], "Olga Owner set the priority to High");
    // This server has no mail set up: email is marked skipped, so nothing piles up to send later.
    assert_eq!(a.delivery(sat["id"].as_str().unwrap(), "email").unwrap().1.as_deref(), Some("email is not configured on this server"));
    // Removing the phone.
    let (s, _) = a.call("DELETE", &format!("/api/push/devices/{phone}"), &a.mia_token, json!(null)).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn inbox_18_apns_client_speaks_http2_with_a_signed_token() {
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair, UnparsedPublicKey};
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let public = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap().public_key().as_ref().to_vec();
    // A local stand-in for APNs, HTTP/2 only: it records each request and answers like Apple.
    let seen: Arc<Mutex<Vec<(String, axum::http::HeaderMap, Value, axum::http::Version)>>> = Arc::default();
    let rec = seen.clone();
    let mock = Router::new().route(
        "/3/device/{token}",
        axum::routing::post(move |axum::extract::Path(token): axum::extract::Path<String>, req: Request<Body>| {
            let rec = rec.clone();
            async move {
                let (parts, body) = req.into_parts();
                let body: Value = serde_json::from_slice(&body.collect().await.unwrap().to_bytes()).unwrap_or(Value::Null);
                rec.lock().unwrap().push((token.clone(), parts.headers, body, parts.version));
                if token.starts_with("dead") {
                    (StatusCode::GONE, axum::Json(json!({"reason": "Unregistered"})))
                } else {
                    (StatusCode::OK, axum::Json(json!({})))
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, pkcs8.as_ref())
    );
    let apns = Apns::new(pem.as_bytes(), "KEY1234567", "TEAM123456", "org.tangent.Tangent", Some(base)).unwrap();
    let phone = Device { token: "ab".repeat(32), environment: "production".into(), topic: None };
    let payload = json!({"aps": {"alert": {"title": "TNG-1 Hello", "body": "Olga assigned you"}}});
    let now = T0 / 1000;
    assert_eq!(apns.send(&phone, &payload, Some("n-1"), now).await, Outcome::Sent);
    let gone = Device { token: "dead".repeat(16), environment: "production".into(), topic: None };
    assert_eq!(apns.send(&gone, &payload, None, now + 60).await, Outcome::Gone("Unregistered".into()));

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    let (token, headers, body, version) = &seen[0];
    assert_eq!(token, &"ab".repeat(32));
    assert_eq!(*version, axum::http::Version::HTTP_2);
    assert_eq!(body, &payload);
    assert_eq!(headers["apns-topic"], "org.tangent.Tangent");
    assert_eq!(headers["apns-push-type"], "alert");
    assert_eq!(headers["apns-priority"], "10");
    assert_eq!(headers["apns-collapse-id"], "n-1");
    // The provider token is an ES256 JWT for our key id and team, signed with the key.
    let jwt = headers["authorization"].to_str().unwrap().strip_prefix("bearer ").unwrap().to_string();
    let parts: Vec<&str> = jwt.split('.').collect();
    let dec = |s: &str| base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, s).unwrap();
    let header: Value = serde_json::from_slice(&dec(parts[0])).unwrap();
    let claims: Value = serde_json::from_slice(&dec(parts[1])).unwrap();
    assert_eq!(header, json!({"alg": "ES256", "kid": "KEY1234567"}));
    assert_eq!(claims, json!({"iss": "TEAM123456", "iat": now}));
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &public).verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &dec(parts[2])).expect("signature verifies");
    // The token is reused within its lifetime.
    assert_eq!(seen[1].1["authorization"], headers["authorization"]);
}

#[tokio::test]
async fn inbox_21_server_mail_goes_only_to_people_who_opted_in() {
    let (sink, url) = CaptureSink::start().await.unwrap();
    let a = app_with(Mailer::from_settings(Some(&url), None, None).unwrap(), None);
    a.prefs(&a.mia, json!({"news": {"changelog": true}}));
    a.prefs(&a.pia, json!({"news": {"announcements": false}}));
    // Changelog mail is opt-in: only Mia.
    let (s, r) = a.call("POST", "/api/server-news", &a.owner_token, json!({"kind": "changelog", "subject": "Tangent 0.9 is installed", "body": "Email notifications and push are here."})).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["recipients"], json!(["mia@example.com"]));
    assert_eq!(r["opted_out"], 2);
    // Announcements are on unless turned off: Olga and Mia, not Pia.
    let (_, r) = a.call("POST", "/api/server-news", &a.owner_token, json!({"kind": "announcements", "subject": "Maintenance Sunday 02:00", "body": "The server restarts for ten minutes."})).await;
    assert_eq!(r["recipients"], json!(["mia@example.com", "olga@example.com"]));
    assert_eq!(r["sent"], 2);
    let got = sink.messages();
    assert_eq!(got.len(), 3);
    assert_eq!(got[0].recipients, vec!["mia@example.com"]);
    assert!(String::from_utf8_lossy(&got[0].data).contains("Subject: Tangent 0.9 is installed"));
    // Members cannot send it; unknown kinds are refused.
    let (s, _) = a.call("POST", "/api/server-news", &a.mia_token, json!({"kind": "changelog", "subject": "x", "body": "y"})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = a.call("POST", "/api/server-news", &a.owner_token, json!({"kind": "marketing", "subject": "x", "body": "y"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let _ = (&a.owner, &a.pia);
}


// ---- wave 9: the SMTP listener bounds what one peer can cost ---------------------------------------

/// Read one SMTP reply (all its lines), or `None` when nothing comes within `secs`.
async fn reply_within(rd: &mut BufReader<tokio::net::tcp::OwnedReadHalf>, secs: u64) -> Option<String> {
    tokio::time::timeout(std::time::Duration::from_secs(secs), async {
        let mut out = String::new();
        loop {
            let mut l = String::new();
            if rd.read_line(&mut l).await.unwrap_or(0) == 0 {
                break;
            }
            out.push_str(&l);
            if l.len() < 4 || l.as_bytes()[3] != b'-' {
                break;
            }
        }
        out
    })
    .await
    .ok()
}

/// A line far past the limit, with no line ending, is refused at once and the connection
/// closed: the listener never buffers it whole.
#[tokio::test]
async fn smtp_refuses_an_endless_line_without_buffering_it() {
    let (sink, url) = CaptureSink::start().await.unwrap();
    let addr = url.trim_start_matches("smtp://").to_string();
    let stream = tokio::net::TcpStream::connect(&addr).await.unwrap();
    let (rd, mut wr) = stream.into_split();
    let mut rd = BufReader::new(rd);
    reply_within(&mut rd, 5).await.unwrap();
    // 1 MB of "EHLO aaaa…" and no newline.
    let mut junk = b"EHLO ".to_vec();
    junk.extend(std::iter::repeat_n(b'a', 1 << 20));
    let _ = wr.write_all(&junk).await;
    let r = reply_within(&mut rd, 5).await.expect("a reply before the line ends");
    assert!(r.starts_with("500 "), "{r}");
    // Closed: nothing more is read.
    assert_eq!(reply_within(&mut rd, 5).await.as_deref(), Some(""));
    assert!(sink.messages().is_empty());
}

/// A message past the size limit is refused as soon as it passes it, not after the peer
/// decides to stop, and nothing past the limit is kept.
#[tokio::test]
async fn smtp_refuses_an_oversized_message_as_it_arrives() {
    let (sink, url) = CaptureSink::start().await.unwrap();
    let addr = url.trim_start_matches("smtp://").to_string();
    let stream = tokio::net::TcpStream::connect(&addr).await.unwrap();
    let (rd, mut wr) = stream.into_split();
    let mut rd = BufReader::new(rd);
    reply_within(&mut rd, 5).await.unwrap();
    for cmd in ["EHLO test", "MAIL FROM:<a@b.example>", "RCPT TO:<bugs@intake.test>", "DATA"] {
        wr.write_all(format!("{cmd}\r\n").as_bytes()).await.unwrap();
        reply_within(&mut rd, 5).await.unwrap();
    }
    // Lines of 1000 bytes, well past 25 MB, and never the closing dot.
    let writer = tokio::spawn(async move {
        let line = [b"x".repeat(998), b"\r\n".to_vec()].concat();
        for _ in 0..40_000 {
            if wr.write_all(&line).await.is_err() {
                return;
            }
        }
    });
    let r = reply_within(&mut rd, 30).await.expect("refused before the message ends");
    assert!(r.starts_with("552 "), "{r}");
    writer.abort();
    assert!(sink.messages().is_empty());
}

/// Each IP address gets a few connections per minute, and a connection that stays open past
/// the session limit is closed.
#[tokio::test]
async fn smtp_limits_connections_per_address_and_their_lifetime() {
    use tangent_server::smtp_intake::{Limits, serve_with};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let limits = Limits { idle: std::time::Duration::from_secs(5), session: std::time::Duration::from_millis(400), per_ip_open: 2, per_ip_per_minute: 3 };
    tokio::spawn(serve_with(listener, Arc::new(CaptureSink::default()), limits));
    let connect = async || {
        let s = tokio::net::TcpStream::connect(&addr).await.unwrap();
        let (rd, wr) = s.into_split();
        (BufReader::new(rd), wr)
    };
    let (mut a, _wa) = connect().await;
    assert!(reply_within(&mut a, 5).await.unwrap().starts_with("220"));
    let (mut b, _wb) = connect().await;
    assert!(reply_within(&mut b, 5).await.unwrap().starts_with("220"));
    // Two open at once is the most.
    let (mut c, _wc) = connect().await;
    assert!(reply_within(&mut c, 5).await.unwrap().starts_with("421"));
    // The session limit closes the first two.
    assert!(reply_within(&mut a, 5).await.unwrap().starts_with("421"));
    assert!(reply_within(&mut b, 5).await.unwrap().starts_with("421"));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    // With both closed a third may connect; then three were let in this minute, so the next is
    // refused even with one open.
    let (mut d, _wd) = connect().await;
    assert!(reply_within(&mut d, 5).await.unwrap().starts_with("220"));
    let (mut e, _we) = connect().await;
    assert!(reply_within(&mut e, 5).await.unwrap().starts_with("421"));
}

// ---- wave 9: device tokens and access at send time ---------------------------------------------------

/// Registering a phone never changes someone else's registration. A registration that would
/// take a token from another person's live session is pending: the server sends the phone a
/// silent push with a one-time code, the owner keeps the alerts, and the phone is the new
/// person's only once their app echoes the code.
#[tokio::test]
async fn inbox_18_device_tokens_cannot_be_taken_from_their_owner() {
    let (check, checks) = Push::capture(&[]);
    let a = app_with_push(check);
    let (push, pushed) = Push::capture(&[]);
    let d = dispatcher(&a, Mailer::None, push);
    d.run_once().await;
    let phone = "cd".repeat(32);
    let pia_token = a.store.create_token(&a.pia, "t").unwrap();
    let (s, r) = a.call("POST", "/api/push/devices", &a.mia_token, json!({"token": phone})).await;
    assert_eq!((s, r["status"].as_str()), (StatusCode::CREATED, Some("active")), "{r}");
    assert!(checks.lock().unwrap().is_empty(), "a free token needs no check");
    // Pia registers Mia's token: pending, and a silent push with a code goes to the phone.
    a.store.set_now(Some(T0 + MIN));
    let (s, r) = a.call("POST", "/api/push/devices", &pia_token, json!({"token": phone})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    assert_eq!(r["status"], "pending_verification");
    let sent = checks.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].background && sent[0].device.token == phone, "{:?}", sent[0]);
    assert_eq!(sent[0].payload["aps"], json!({"content-available": 1}));
    let code = sent[0].payload["tangent_device_check"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 32);
    // Mia's registration is untouched; while Pia's waits, Mia's alerts reach the phone and Pia's don't.
    assert_eq!(a.count(&format!("SELECT COUNT(*) FROM push_devices WHERE token = '{phone}' AND user_id = '{}' AND verify_hash IS NULL", a.mia)), 1);
    let (_, mine) = a.call("GET", "/api/push/devices", &pia_token, json!(null)).await;
    assert_eq!(mine["devices"][0]["status"], "pending_verification");
    a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "For Mia", "assignee_id": a.mia}));
    a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "For Pia", "assignee_id": a.pia}));
    d.run_once().await;
    let titles = |p: &Arc<Mutex<Vec<tangent_server::apns::Sent>>>| p.lock().unwrap().iter().map(|p| p.payload["aps"]["alert"]["title"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(titles(&pushed), vec!["TNG-1 For Mia".to_string()], "the pending registration gets nothing");
    // The wrong code is refused, and changes nothing; someone else cannot answer Pia's check.
    let verify = format!("/api/push/devices/{phone}/verify");
    let (s, _) = a.call("POST", &verify, &pia_token, json!({"code": "00".repeat(16)})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = a.call("POST", &verify, &a.owner_token, json!({"code": code})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "Still Pia's own", "assignee_id": a.pia}));
    d.run_once().await;
    assert_eq!(pushed.lock().unwrap().len(), 1);
    // The right code: the phone is Pia's, and Mia's old registration on it is forgotten.
    let (s, r) = a.call("POST", &verify, &pia_token, json!({"code": code})).await;
    assert_eq!((s, r["status"].as_str()), (StatusCode::OK, Some("active")), "{r}");
    assert_eq!(a.count(&format!("SELECT COUNT(*) FROM push_devices WHERE token = '{phone}'")), 1);
    a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "Pia now", "assignee_id": a.pia}));
    a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "Mia now", "assignee_id": a.mia}));
    d.run_once().await;
    assert_eq!(titles(&pushed), vec!["TNG-1 For Mia".to_string(), "TNG-4 Pia now".to_string()]);
    // A code is good for ten minutes: Mia's app registering again needs a check of its own,
    // and answering it late is refused.
    let (s, _) = a.call("POST", "/api/push/devices", &a.mia_token, json!({"token": phone})).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let late = checks.lock().unwrap()[1].payload["tangent_device_check"].as_str().unwrap().to_string();
    a.store.set_now(Some(T0 + 12 * MIN));
    let (s, _) = a.call("POST", &verify, &a.mia_token, json!({"code": late})).await;
    assert_eq!(s, StatusCode::GONE);
}

/// With no APNs key nothing can be checked, so a registration that would take a token from
/// another person's live session is refused with a reason.
#[tokio::test]
async fn inbox_18_takeover_without_apns_is_refused() {
    let a = app();
    let phone = "12".repeat(32);
    let pia_token = a.store.create_token(&a.pia, "t").unwrap();
    let (s, _) = a.call("POST", "/api/push/devices", &a.mia_token, json!({"token": phone})).await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, r) = a.call("POST", "/api/push/devices", &pia_token, json!({"token": phone})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert!(r["error"]["message"].as_str().unwrap().contains("APNs"), "{r}");
    assert_eq!(a.count(&format!("SELECT COUNT(*) FROM push_devices WHERE token = '{phone}'")), 1);
    // Mia's own app registering again is fine: the token is hers.
    let (s, _) = a.call("POST", "/api/push/devices", &a.mia_token, json!({"token": phone})).await;
    assert_eq!(s, StatusCode::CREATED);
}

/// Signing out of the app removes the caller's registration of the token, and only theirs.
#[tokio::test]
async fn inbox_18_removing_a_device_removes_only_the_callers_registration() {
    let (check, _) = Push::capture(&[]);
    let a = app_with_push(check);
    let phone = "34".repeat(32);
    let pia_token = a.store.create_token(&a.pia, "t").unwrap();
    a.call("POST", "/api/push/devices", &a.mia_token, json!({"token": phone})).await;
    let (s, _) = a.call("POST", "/api/push/devices", &pia_token, json!({"token": phone})).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let path = format!("/api/push/devices/{phone}");
    let (s, _) = a.call("DELETE", &path, &pia_token, json!(null)).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(a.count(&format!("SELECT COUNT(*) FROM push_devices WHERE token = '{phone}' AND user_id = '{}'", a.mia)), 1, "Mia's stays");
    assert_eq!(a.count(&format!("SELECT COUNT(*) FROM push_devices WHERE token = '{phone}'")), 1);
    let (s, _) = a.call("DELETE", &path, &pia_token, json!(null)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Mia signs out of the phone: her row goes, and the next person registers without a check.
    let (s, _) = a.call("DELETE", &path, &a.mia_token, json!(null)).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, r) = a.call("POST", "/api/push/devices", &pia_token, json!({"token": phone})).await;
    assert_eq!((s, r["status"].as_str()), (StatusCode::CREATED, Some("active")), "{r}");
}

/// A session that ends (here: an admin suspends the person, which ends every session) stops its
/// registrations delivering, even after the person is let back in, and frees the token.
#[tokio::test]
async fn inbox_18_an_ended_session_stops_its_registration() {
    let a = app();
    let (push, pushed) = Push::capture(&[]);
    let d = dispatcher(&a, Mailer::None, push);
    d.run_once().await;
    let phone = "56".repeat(32);
    a.call("POST", "/api/push/devices", &a.mia_token, json!({"token": phone})).await;
    a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "Before", "assignee_id": a.mia}));
    d.run_once().await;
    assert_eq!(pushed.lock().unwrap().len(), 1);
    for active in [false, true] {
        let (s, r) = a.call("PATCH", &format!("/api/users/{}", a.mia), &a.owner_token, json!({"active": active})).await;
        assert_eq!(s, StatusCode::OK, "{r}");
    }
    assert_eq!(a.count(&format!("SELECT COUNT(*) FROM tokens WHERE user_id = '{}'", a.mia)), 0, "her sessions ended");
    a.store.set_now(Some(T0 + MIN));
    let after = a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "After", "assignee_id": a.mia}));
    d.run_once().await;
    assert_eq!(pushed.lock().unwrap().len(), 1);
    let n = a.notifications(&a.mia).into_iter().find(|n| n["issue_id"] == after.as_str()).unwrap();
    assert_eq!(a.delivery(n["id"].as_str().unwrap(), "push").unwrap().1.as_deref(), Some("no phone registered"));
    // Nobody's live session holds the token now: Pia registers it without a check, even with no APNs.
    let pia_token = a.store.create_token(&a.pia, "t").unwrap();
    let (s, _) = a.call("POST", "/api/push/devices", &pia_token, json!({"token": phone})).await;
    assert_eq!(s, StatusCode::CREATED);
}

/// A digest and a push are built at send time from what the person can still see: alerts
/// about a private team they left meanwhile are dropped.
#[tokio::test]
async fn inbox_19_digest_and_push_drop_what_the_person_can_no_longer_see() {
    let (mailer, outbox) = Mailer::capture();
    let a = app();
    let (push, pushed) = Push::capture(&[]);
    let d = dispatcher(&a, mailer, push);
    d.run_once().await;
    let (sec, _) = seed::create_team(&a.store, &a.owner, "SEC", "Secret", "#000").unwrap();
    a.write(&a.owner, "teams", &sec, "update", json!({"private": true}));
    let member = uid();
    a.write(&a.owner, "team_members", &member, "create", json!({"team_id": sec, "user_id": a.mia}));
    a.call("POST", "/api/push/devices", &a.mia_token, json!({"token": "ef".repeat(32)})).await;
    // Push waits for reachable hours; the digest waits by urgency.
    a.prefs(&a.mia, json!({"schedule": {"enabled": true, "days": [6], "start": "09:00", "end": "18:00", "timezone": "UTC"}}));
    let cve = a.create(&a.owner, "issues", json!({"team_id": sec, "title": "Embargoed CVE", "assignee_id": a.mia}));
    a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "Public bug", "assignee_id": a.mia}));
    // Friday: outside Mia's reachable hours, so nothing is pushed; the digest is held 5 minutes.
    d.run_once().await;
    assert!(outbox.lock().unwrap().is_empty());
    // Mia leaves SEC before the digest goes out.
    a.write(&a.owner, "team_members", &member, "delete", json!({}));
    a.store.set_now(Some(T0 + 6 * MIN));
    d.run_once().await;
    let mails = outbox.lock().unwrap().clone();
    assert_eq!(mails.len(), 1);
    assert!(mails[0].body.contains("Public bug") && !mails[0].body.contains("Embargoed"), "{}", mails[0].body);
    let cve = a.notifications(&a.mia).into_iter().find(|n| n["issue_id"] == cve.as_str()).unwrap();
    assert_eq!(a.delivery(cve["id"].as_str().unwrap(), "email").unwrap().1.as_deref(), Some("no longer visible to them"));
    // Push: an alert made while she was in SEC (Saturday, reachable), sent after she left: not pushed.
    a.store.set_now(Some(T0 + 26 * 60 * MIN));
    let member = uid();
    a.write(&a.owner, "team_members", &member, "create", json!({"team_id": sec, "user_id": a.mia}));
    let issue = a.create(&a.owner, "issues", json!({"team_id": sec, "title": "Second CVE", "assignee_id": a.mia}));
    a.write(&a.owner, "team_members", &member, "delete", json!({}));
    let public = a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "Second public bug", "assignee_id": a.mia}));
    d.run_once().await;
    let sent: Vec<Value> = pushed.lock().unwrap().iter().map(|p| p.payload["issue_id"].clone()).collect();
    assert_eq!(sent, vec![json!(public)], "only what she still sees is pushed");
    let second = a.notifications(&a.mia).into_iter().find(|n| n["issue_id"] == issue.as_str()).unwrap();
    assert_eq!(a.delivery(second["id"].as_str().unwrap(), "push").unwrap().1.as_deref(), Some("no longer visible to them"));
}

/// What became of each notification is forgotten after 30 days (the tick), and delivery never
/// looks at alerts that old, so pruning never mails an old alert again.
#[tokio::test]
async fn notification_deliveries_are_pruned_after_30_days() {
    let (mailer, outbox) = Mailer::capture();
    let a = app();
    let d = dispatcher(&a, mailer, Push::capture(&[]).0);
    d.run_once().await;
    a.create(&a.owner, "issues", json!({"team_id": a.team, "title": "Old news", "assignee_id": a.mia}));
    a.store.set_now(Some(T0 + 10 * MIN));
    d.run_once().await;
    assert_eq!(outbox.lock().unwrap().len(), 1);
    assert_eq!(a.count("SELECT COUNT(*) FROM notification_deliveries"), 2, "push and email");
    // 29 days on: kept. 31 days on: gone, and the old unread alert is not mailed again.
    a.store.set_now(Some(T0 + 29 * 24 * 60 * MIN));
    a.store.tick().unwrap();
    assert_eq!(a.count("SELECT COUNT(*) FROM notification_deliveries"), 2);
    a.store.set_now(Some(T0 + 31 * 24 * 60 * MIN));
    a.store.tick().unwrap();
    assert_eq!(a.count("SELECT COUNT(*) FROM notification_deliveries"), 0);
    d.run_once().await;
    assert_eq!(outbox.lock().unwrap().len(), 1);
    assert_eq!(a.count("SELECT COUNT(*) FROM notification_deliveries"), 0);
}

/// A template's address goes when the template is deleted; an address left over
/// from before takes no mail and the tick removes it.
#[tokio::test]
async fn template_addresses_go_with_their_template() {
    let a = app();
    let tpl = |name: &str| a.create(&a.owner, "templates", json!({"name": name, "team_id": a.team, "fields": {"priority": 1}}));
    let (one, two) = (tpl("Outage"), tpl("Feature"));
    let mut addresses = vec![];
    for t in [&one, &two] {
        let (s, on) = a.call("PUT", &format!("/api/templates/{t}/intake-email"), &a.owner_token, json!({"enabled": true})).await;
        assert_eq!(s, StatusCode::OK, "{on}");
        addresses.push(on["address"]["email_address"].as_str().unwrap().to_string());
    }
    a.write(&a.owner, "templates", &one, "delete", json!({}));
    let (_, list) = a.call("GET", "/api/intake-email", &a.owner_token, json!(null)).await;
    assert!(!list.to_string().contains(&addresses[0]), "{list}");
    assert!(list.to_string().contains(&addresses[1]));
    let smtp = smtp_listener(&a).await;
    let r = raw_smtp(&smtp, &["HELO t", "MAIL FROM:<x@y.example>", &format!("RCPT TO:<{}>", addresses[0])]).await;
    assert!(r[2].starts_with("550"), "{r:?}");
    // Left over from before (the template row removed behind the server's back): no mail, and
    // the tick deletes it.
    a.store.with_conn(|c| c.execute("DELETE FROM templates WHERE id = ?1", [&two])).unwrap();
    let r = raw_smtp(&smtp, &["HELO t", "MAIL FROM:<x@y.example>", &format!("RCPT TO:<{}>", addresses[1])]).await;
    assert!(r[2].starts_with("550"), "{r:?}");
    assert_eq!(a.count("SELECT COUNT(*) FROM inbound_token_settings WHERE intake_kind = 'template'"), 1);
    a.store.tick().unwrap();
    assert_eq!(a.count("SELECT COUNT(*) FROM inbound_token_settings WHERE intake_kind = 'template'"), 0);
}

/// An update summary reads as one in email and push: "Daily update summary" with the count and
/// the top items, never another product's name.
#[tokio::test]
async fn update_summaries_read_as_summaries_in_email_and_push() {
    let a = app();
    let (sink, url) = CaptureSink::start().await.unwrap();
    let (push, pushed) = Push::capture(&[]);
    let d = dispatcher(&a, Mailer::from_settings(Some(&url), Some("Tangent <notify@tangent.test>"), None).unwrap(), push);
    d.run_once().await;
    a.call("POST", "/api/push/devices", &a.mia_token, json!({"token": "ab".repeat(32), "environment": "sandbox", "name": "Mia's iPhone"})).await;
    let item = |name: &str, health: &str| json!({"kind": "project", "update_id": format!("u-{name}"), "target_id": name, "target_name": name, "user_id": a.owner, "health": health, "excerpt": "…"});
    let data = json!({"schedule": "daily", "local_date": "2027-01-15", "timezone": "UTC", "count": 4, "health": {"on_track": 2, "at_risk": 1, "off_track": 1},
        "items": [item("Integrations", "off_track"), item("Sync engine", "on_track"), item("Billing", "at_risk"), item("Docs", "on_track")]});
    a.store
        .with_conn(|c| c.execute("INSERT INTO notifications (id, user_id, actor_id, kind, data, created_at) VALUES ('sum-1', ?1, NULL, 'pulse_digest', ?2, '2027-01-15T08:00:01.000Z')", rusqlite::params![a.mia, data.to_string()]))
        .unwrap();
    a.store.set_now(Some(T0 + MIN));
    d.run_once().await;
    a.store.set_now(Some(T0 + 60 * MIN));
    d.run_once().await;
    let sent = pushed.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "{sent:?} {:?}", a.delivery("sum-1", "push"));
    assert_eq!(sent[0].payload["aps"]["alert"]["title"], "Daily update summary");
    assert_eq!(sent[0].payload["aps"]["alert"]["body"], "4 updates you follow: Integrations (off track), Sync engine (on track), Billing (at risk) and 1 more");
    let text: String = sink.messages().iter().map(|m| String::from_utf8_lossy(&m.data).to_string()).collect();
    assert!(text.contains("Daily update summary") && text.contains("4 updates you follow: Integrations (off track)"), "{text}");
    assert!(!text.contains("Pulse") && !sent[0].payload.to_string().contains("Pulse"), "{text}");
}
