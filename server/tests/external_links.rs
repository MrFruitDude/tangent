//! External links (`external_links.rs`): attachments that point at a ticket, thread or alert in
//! another product carry a `source` and an `external_id`. An issue holds many of them, each
//! external record once; views filter on the source (INT-52); private teams' links stay hidden.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::store::external_links::{self, ExternalLink};
use tangent_server::viewfilter::{Snapshot, ViewFilter};
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const T0: i64 = 1_800_000_000_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Olga owns the workspace; Mia is a member and Gus a guest of the public team TNG; Pia is in
/// the private team SEC.
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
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
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let config = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    let router = router_full(store.clone(), Config::new("http://tangent.test"), config);
    App { router, store, owner, mia, gus, pia, tng, sec, tok }
}

impl App {
    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.tok[user]))
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn gql(&self, user: &str, query: &str) -> Value {
        self.send(user, "POST", "/graphql", Some(json!({"query": query}))).await.1
    }

    fn issue(&self, team: &str, title: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.store.mutate(&self.owner, None, &[m("issues", &id, "create", json!({"team_id": team, "title": title}))]).unwrap();
        id
    }

    /// Create an attachment as Olga; the error message when refused.
    fn attach(&self, data: Value) -> Result<String, String> {
        let id = uuid::Uuid::new_v4().to_string();
        self.store.mutate(&self.owner, None, &[m("attachments", &id, "create", data)]).map(|_| id).map_err(|e| e.message)
    }

    fn attachment(&self, id: &str) -> Value {
        self.store.bootstrap().unwrap()["entities"]["attachments"].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null)
    }

    fn count(&self, sql: &str) -> i64 {
        self.store.with_conn(|c| c.query_row(sql, [], |r| r.get(0))).unwrap()
    }
}

fn ids(boot: &Value, entity: &str) -> Vec<String> {
    boot["entities"][entity].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn external_links_take_their_source_from_the_url_or_the_writer() {
    let a = app();
    let issue = a.issue(&a.tng, "Checkout fails on Safari");
    let link = |url: &str| a.attach(json!({"issue_id": issue, "kind": "link", "url": url, "title": "x"})).unwrap();

    for (url, source) in [
        ("https://acme.zendesk.com/agent/tickets/4512", Some("zendesk")),
        ("https://app.intercom.com/a/inbox/abc/inbox/conversation/77", Some("intercom")),
        ("https://app.frontapp.com/open/cnv_9", Some("front")),
        ("https://discord.com/channels/1/2/3", Some("discord")),
        ("https://github.com/acme/web/pull/7", Some("github")),
        // Only whole host names or their subdomains count.
        ("https://zendesk.com.evil.io/agent/tickets/1", None),
        ("https://notzendesk.com/x", None),
        ("https://example.com/?next=https://acme.zendesk.com", None),
    ] {
        let id = link(url);
        assert_eq!(a.attachment(&id)["source"].as_str(), source, "{url}");
    }

    // A writer may name a source the server does not know by host; it must be a plain id.
    let id = a.attach(json!({"issue_id": issue, "kind": "link", "url": "https://support.acme.test/t/1", "source": "acme-desk", "external_id": "1"})).unwrap();
    assert_eq!(a.attachment(&id)["source"], "acme-desk");
    assert_eq!(a.attachment(&id)["external_id"], "1");
    let err = a.attach(json!({"issue_id": issue, "kind": "link", "url": "https://x.test", "source": "Zendesk!"})).unwrap_err();
    assert!(err.contains("source must be"), "{err}");
    let err = a.attach(json!({"issue_id": issue, "kind": "link", "url": "https://x.test/1", "external_id": "1"})).unwrap_err();
    assert!(err.contains("needs a source"), "{err}");

    // Files have no source.
    let file = "f-notes";
    a.store
        .with_conn(|c| c.execute("INSERT INTO files (id, sha256, size, content_type, filename, created_at) VALUES (?1, 'x', 2, 'text/plain', 'notes.txt', '2027-01-01')", [file]))
        .unwrap();
    let id = a.attach(json!({"issue_id": issue, "kind": "file", "file_id": file})).unwrap();
    assert!(a.attachment(&id)["source"].is_null());

    // A URL change carries a derived source along; an explicit one stays.
    let id = link("https://acme.zendesk.com/agent/tickets/1");
    a.store.mutate(&a.owner, None, &[m("attachments", &id, "update", json!({"url": "https://app.intercom.com/a/1"}))]).unwrap();
    assert_eq!(a.attachment(&id)["source"], "intercom");
    a.store.mutate(&a.owner, None, &[m("attachments", &id, "update", json!({"url": "https://example.com/x"}))]).unwrap();
    assert!(a.attachment(&id)["source"].is_null());
    let explicit = a.attach(json!({"issue_id": issue, "kind": "link", "url": "https://support.acme.test/t/2", "source": "acme-desk"})).unwrap();
    a.store.mutate(&a.owner, None, &[m("attachments", &explicit, "update", json!({"url": "https://github.com/acme/x"}))]).unwrap();
    assert_eq!(a.attachment(&explicit)["source"], "acme-desk");

    // Integrations on the GraphQL API get sources too: every writer passes the store.
    let ident = a.store.bootstrap().unwrap()["entities"]["issues"][0]["identifier"].as_str().map(str::to_string);
    let issue_ref = ident.unwrap_or_else(|| issue.clone());
    let body = a
        .gql(&a.owner, &format!("mutation {{ attachmentCreate(input: {{ issueId: \"{issue_ref}\", url: \"https://acme.zendesk.com/agent/tickets/99\", title: \"Ticket 99\" }}) {{ success attachment {{ id }} }} }}"))
        .await;
    let id = body["data"]["attachmentCreate"]["attachment"]["id"].as_str().unwrap_or_else(|| panic!("{body}")).to_string();
    assert_eq!(a.attachment(&id)["source"], "zendesk");
}

#[tokio::test]
async fn one_issue_holds_many_external_records_but_each_once() {
    let a = app();
    let issue = a.issue(&a.tng, "Refund button missing");
    let other = a.issue(&a.tng, "Refund email wrong");
    let ticket = |n: &str, title: &str| ExternalLink {
        issue_id: issue.clone(),
        source: "zendesk".into(),
        external_id: n.into(),
        url: format!("https://acme.zendesk.com/agent/tickets/{n}"),
        title: Some(title.into()),
        subtitle: Some("Open".into()),
        metadata: Some(json!({"requester": "pat@example.com"})),
    };

    // Two tickets and a chat thread on one issue: three links.
    let (t1, created) = external_links::upsert(&a.store, &a.owner, None, &ticket("4512", "Refund button missing")).unwrap();
    assert!(created);
    let (t2, created) = external_links::upsert(&a.store, &a.owner, None, &ticket("4513", "No refund option")).unwrap();
    assert!(created && t2 != t1);
    let thread = ExternalLink { source: "discord".into(), external_id: "998".into(), url: "https://discord.com/channels/1/2/998".into(), ..ticket("x", "Thread") };
    external_links::upsert(&a.store, &a.owner, None, &thread).unwrap();
    assert_eq!(a.count(&format!("SELECT COUNT(*) FROM attachments WHERE issue_id = '{issue}'")), 3);

    // The same ticket again updates the first link: one row, new title, nothing else written.
    let ops_before = a.count("SELECT COUNT(*) FROM ops");
    let (again, created) = external_links::upsert(&a.store, &a.owner, None, &ticket("4512", "Refund button missing on iOS")).unwrap();
    assert_eq!((again.as_str(), created), (t1.as_str(), false));
    assert_eq!(a.count(&format!("SELECT COUNT(*) FROM attachments WHERE issue_id = '{issue}'")), 3);
    assert_eq!(a.attachment(&t1)["title"], "Refund button missing on iOS");
    assert_eq!(a.count("SELECT COUNT(*) FROM ops"), ops_before + 1);
    // A redelivery with nothing new writes nothing.
    external_links::upsert(&a.store, &a.owner, None, &ticket("4512", "Refund button missing on iOS")).unwrap();
    assert_eq!(a.count("SELECT COUNT(*) FROM ops"), ops_before + 1);

    // A plain create of the same record is refused with a clear message, on create and update.
    let err = a
        .attach(json!({"issue_id": issue, "kind": "link", "url": "https://acme.zendesk.com/agent/tickets/4512", "source": "zendesk", "external_id": "4512"}))
        .unwrap_err();
    assert!(err.contains("already links zendesk record 4512"), "{err}");
    let err = a.store.mutate(&a.owner, None, &[m("attachments", &t2, "update", json!({"external_id": "4512"}))]).unwrap_err().message;
    assert!(err.contains("already links zendesk record 4512"), "{err}");

    // The same ticket may sit on another issue.
    let (on_other, created) = external_links::upsert(&a.store, &a.owner, None, &ExternalLink { issue_id: other.clone(), ..ticket("4512", "Refund") }).unwrap();
    assert!(created && on_other != t1);
}

#[tokio::test]
async fn views_filter_issues_by_linked_source() {
    let a = app();
    let zendesk = a.issue(&a.tng, "From a Zendesk ticket");
    let both = a.issue(&a.tng, "From Intercom and Discord");
    let plain = a.issue(&a.tng, "No links");
    let pr_only = a.issue(&a.tng, "Only a pull request");
    a.attach(json!({"issue_id": zendesk, "kind": "link", "url": "https://acme.zendesk.com/agent/tickets/1"})).unwrap();
    a.attach(json!({"issue_id": both, "kind": "link", "url": "https://app.intercom.com/a/inbox/1"})).unwrap();
    a.attach(json!({"issue_id": both, "kind": "link", "url": "https://discordapp.com/channels/1/2/3"})).unwrap();
    a.attach(json!({"issue_id": pr_only, "kind": "pull_request", "url": "https://github.com/acme/web/pull/1"})).unwrap();

    let snap = Snapshot::from_entities(&a.store.bootstrap().unwrap()["entities"], Some(&a.owner));
    let matching = |filter: Value| {
        let f = ViewFilter::parse(&filter).unwrap();
        snap.matching(&f, T0, &jiff::tz::TimeZone::UTC)
    };
    let cond = |op: &str, values: Value| json!({"match": "all", "conditions": [{"field": "source", "op": op, "values": values}]});
    let mut want = vec![zendesk.clone(), both.clone()];
    want.sort();
    assert_eq!(matching(cond("in", json!(["zendesk", "intercom"]))), want);
    assert_eq!(matching(cond("in", json!(["discord"]))), vec![both.clone()]);
    assert_eq!(matching(cond("includesAll", json!(["intercom", "discord"]))), vec![both.clone()]);
    assert_eq!(matching(cond("in", json!(["github"]))), vec![pr_only.clone()]);
    assert!(matching(cond("empty", json!([]))).contains(&plain));
    assert!(!matching(cond("empty", json!([]))).contains(&zendesk));

    // A saved view with the condition is accepted and evaluated for API clients too.
    let view = uuid::Uuid::new_v4().to_string();
    a.store
        .mutate(&a.owner, None, &[m("views", &view, "create", json!({"name": "Support escalations", "filters": cond("in", json!(["zendesk", "intercom", "front", "discord"]))}))])
        .unwrap();
    let body = a.gql(&a.owner, &format!("{{ customView(id: \"{view}\") {{ issues {{ nodes {{ id }} }} }} }}")).await;
    let mut got: Vec<String> = body["data"]["customView"]["issues"]["nodes"].as_array().unwrap_or_else(|| panic!("{body}")).iter().map(|n| n["id"].as_str().unwrap().to_string()).collect();
    got.sort();
    assert_eq!(got, want);
}

#[tokio::test]
async fn guests_and_outsiders_never_see_a_private_teams_external_links() {
    let a = app();
    let secret = a.issue(&a.sec, "Breach report");
    let public = a.issue(&a.tng, "Public bug");
    let hidden = a.attach(json!({"issue_id": secret, "kind": "link", "url": "https://acme.zendesk.com/agent/tickets/666", "external_id": "666", "source": "zendesk"})).unwrap();
    let shown = a.attach(json!({"issue_id": public, "kind": "link", "url": "https://acme.zendesk.com/agent/tickets/1"})).unwrap();

    for user in [&a.mia, &a.gus] {
        let (s, boot) = a.send(user, "GET", "/api/bootstrap", None).await;
        assert_eq!(s, StatusCode::OK);
        let rows = ids(&boot, "attachments");
        assert!(!rows.contains(&hidden), "{user} sees the private link in bootstrap");
        assert!(rows.contains(&shown));
        let (_, ops) = a.send(user, "GET", "/api/ops?since=0&limit=5000", None).await;
        assert!(!ops.to_string().contains("tickets/666"), "{user} sees the private link in ops");
        let body = a.gql(user, "{ attachments { nodes { id url } } }").await;
        assert!(!body.to_string().contains("tickets/666"), "{user} sees the private link over GraphQL: {body}");
        if user == &a.mia {
            assert!(body.to_string().contains("tickets/1\""), "the member sees public links over GraphQL: {body}");
        }
        let body = a.gql(user, "{ attachmentsForURL(url: \"https://acme.zendesk.com/agent/tickets/666\") { nodes { id } } }").await;
        assert!(!body.to_string().contains(&hidden), "{user} finds the private link by URL: {body}");
    }
    let (_, boot) = a.send(&a.pia, "GET", "/api/bootstrap", None).await;
    assert!(ids(&boot, "attachments").contains(&hidden));

    // A source filter over an outsider's own data never reaches the private issue.
    let (_, boot) = a.send(&a.mia, "GET", "/api/bootstrap", None).await;
    let snap = Snapshot::from_entities(&boot["entities"], Some(&a.mia));
    let f = ViewFilter::parse(&json!({"match": "all", "conditions": [{"field": "source", "op": "in", "values": ["zendesk"]}]})).unwrap();
    assert_eq!(snap.matching(&f, T0, &jiff::tz::TimeZone::UTC), vec![public]);
}

#[test]
fn upgrading_fills_in_sources_once() {
    let path = std::env::temp_dir().join(format!("tangent-links-upgrade-{}.db", uuid::Uuid::new_v4()));
    let path = path.to_str().unwrap().to_string();
    let (zendesk, other) = {
        let store = Store::open(&path).unwrap();
        let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
        let (team, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
        let issue = uuid::Uuid::new_v4().to_string();
        store.mutate(&owner, None, &[m("issues", &issue, "create", json!({"team_id": team, "title": "Old"}))]).unwrap();
        let (zendesk, other) = (uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string());
        store.mutate(&owner, None, &[m("attachments", &zendesk, "create", json!({"issue_id": issue, "kind": "link", "url": "https://acme.zendesk.com/agent/tickets/7"}))]).unwrap();
        store.mutate(&owner, None, &[m("attachments", &other, "create", json!({"issue_id": issue, "kind": "link", "url": "https://example.com/x"}))]).unwrap();
        // Turn it into a database from before external links: no source or external_id column.
        store
            .with_conn(|c| {
                c.execute_batch(
                    "DROP INDEX attachments_external; DROP INDEX attachments_source;
                     ALTER TABLE attachments DROP COLUMN source; ALTER TABLE attachments DROP COLUMN external_id;",
                )
            })
            .unwrap();
        (zendesk, other)
    };
    let ops_on = |store: &Store, id: &str| -> i64 {
        store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM ops WHERE entity = 'attachments' AND entity_id = ?1", [id], |r| r.get(0))).unwrap()
    };
    let source = |store: &Store, id: &str| -> Option<String> { store.with_conn(|c| c.query_row("SELECT source FROM attachments WHERE id = ?1", [id], |r| r.get(0))).unwrap() };

    let store = Store::open(&path).unwrap();
    assert_eq!(source(&store, &zendesk).as_deref(), Some("zendesk"));
    assert_eq!(source(&store, &other), None);
    // The filled-in row went out as an op, so cached clients learn the source.
    assert_eq!(ops_on(&store, &zendesk), 2);
    assert_eq!(ops_on(&store, &other), 1);
    let last = store.ops_since(0, 100_000).unwrap().into_iter().rev().find(|o| o.id == zendesk).unwrap();
    assert_eq!(last.data.as_ref().unwrap()["source"], "zendesk");
    drop(store);

    // Opening again changes nothing.
    let store = Store::open(&path).unwrap();
    assert_eq!(ops_on(&store, &zendesk), 2);
    assert_eq!(ops_on(&store, &other), 1);
    drop(store);
    let _ = std::fs::remove_file(&path);
}
