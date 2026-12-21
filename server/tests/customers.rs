//! Customers and customer requests (CUST-01..22), their CSV export (IMP-05) and the agent's
//! customer-request tool (AI-07). See `server/src/customers.rs`.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::{Mutation, Op};
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}-{}", uuid::Uuid::new_v4()), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Olga the owner, Adam an admin, Mia a member of TNG, Gus a guest of TNG, Pia a member of the
/// private team SEC. Issues: `bug` in TNG, `secret` in SEC; `proj` a TNG project.
struct W {
    store: Arc<Store>,
    router: Router,
    adam: String,
    mia: String,
    gus: String,
    pia: String,
    olga: String,
    tng: String,
    bug: String,
    secret: String,
    proj: String,
    states: Vec<(String, String)>,
    tok: std::collections::HashMap<String, String>,
}

fn world() -> W {
    let store = Store::open_memory().unwrap();
    let user = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let olga = user("Olga Owner", "olga@example.com", "owner");
    let adam = user("Adam Admin", "adam@example.com", "admin");
    let mia = user("Mia Member", "mia@example.com", "member");
    let gus = user("Gus Guest", "gus@example.com", "guest");
    let pia = user("Pia Private", "pia@example.com", "member");
    let (tng, states) = seed::create_team(&store, &olga, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &olga, "SEC", "Secret", "#000").unwrap();
    store.mutate(&olga, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, u) in [(&tng, &mia), (&tng, &gus), (&sec, &pia), (&tng, &adam)] {
        store.mutate(&olga, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": u}))]).unwrap();
    }
    let (bug, secret, proj) = (uid(), uid(), uid());
    store.mutate(&mia, None, &[m("issues", &bug, "create", json!({"team_id": tng, "title": "Exports drop custom fields"}))]).unwrap();
    store.mutate(&pia, None, &[m("issues", &secret, "create", json!({"team_id": sec, "title": "Secret thing"}))]).unwrap();
    store.mutate(&mia, None, &[m("projects", &proj, "create", json!({"name": "Exports v2", "team_ids": [tng]}))]).unwrap();
    let mut tok = std::collections::HashMap::new();
    for u in [&olga, &adam, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    W { store, router, adam, mia, gus, pia, olga, tng, bug, secret, proj, states, tok }
}

impl W {
    fn one(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map_err(|e| e.message)
    }

    fn rows(&self, viewer: Option<&str>, entity: &str) -> Vec<Value> {
        let b = match viewer {
            Some(v) => self.store.bootstrap_for(v).unwrap(),
            None => self.store.bootstrap().unwrap(),
        };
        b["entities"][entity].as_array().cloned().unwrap_or_default()
    }

    fn row(&self, entity: &str, id: &str) -> Value {
        self.rows(None, entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
    }

    fn enable(&self) {
        self.one(&self.adam, "customer_settings", "customers", "update", json!({"enabled": true})).unwrap();
    }

    fn customer(&self, name: &str, domains: Value) -> String {
        let id = uid();
        self.one(&self.mia, "customers", &id, "create", json!({"name": name, "domains": domains})).unwrap();
        id
    }

    fn request(&self, actor: &str, data: Value) -> Result<String, String> {
        let id = uid();
        self.one(actor, "customer_requests", &id, "create", data).map(|_| id)
    }

    /// `user`'s notifications as (kind, issue, project, data.customer_name).
    fn inbox(&self, user: &str) -> Vec<(String, Value, Value, Value)> {
        self.rows(Some(user), "notifications")
            .into_iter()
            .map(|n| (n["kind"].as_str().unwrap().to_string(), n["issue_id"].clone(), n["project_id"].clone(), n["data"]["customer_name"].clone()))
            .collect()
    }

    fn kinds(&self, user: &str) -> Vec<String> {
        let mut k: Vec<String> = self.inbox(user).into_iter().map(|n| n.0).filter(|k| k.starts_with("customer")).collect();
        k.sort();
        k
    }

    fn state(&self, name: &str) -> String {
        self.states.iter().find(|(n, _)| n == name).map(|(_, id)| id.clone()).unwrap()
    }

    async fn http(&self, user: &str, path: &str) -> (StatusCode, String) {
        let req = Request::builder().method("GET").uri(path).header("authorization", format!("Bearer {}", self.tok[user])).body(Body::empty()).unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }
}

#[test]
fn cust01_the_switch_is_off_by_default_admin_only_and_adds_default_tiers_and_statuses() {
    let w = world();
    let s = w.row("customer_settings", "customers");
    assert_eq!(s["enabled"], json!(false));
    assert!(s["excluded_domains"].as_array().unwrap().contains(&json!("gmail.com")), "free mail is excluded by default: {s}");
    // Off: nobody creates customers.
    let e = w.one(&w.mia, "customers", &uid(), "create", json!({"name": "Acme"})).unwrap_err();
    assert!(e.contains("turned off"), "{e}");
    // Only admins switch it.
    let e = w.one(&w.mia, "customer_settings", "customers", "update", json!({"enabled": true})).unwrap_err();
    assert!(e.contains("only admins"), "{e}");
    w.enable();
    assert_eq!(w.rows(None, "customer_statuses").len(), 3);
    assert_eq!(w.rows(None, "customer_tiers").len(), 3);
    // Turning it off and on again adds nothing more.
    w.one(&w.adam, "customer_settings", "customers", "update", json!({"enabled": false})).unwrap();
    w.enable();
    assert_eq!(w.rows(None, "customer_tiers").len(), 3);
    // The settings row cannot be created or deleted.
    assert!(w.one(&w.adam, "customer_settings", "x", "create", json!({"enabled": true})).is_err());
    assert!(w.one(&w.adam, "customer_settings", "customers", "delete", json!({})).is_err());
}

#[test]
fn cust02_cust13_customers_have_unique_normalized_domains_external_ids_and_attributes() {
    let w = world();
    w.enable();
    let tier = w.rows(None, "customer_tiers")[0]["id"].as_str().unwrap().to_string();
    let status = w.rows(None, "customer_statuses")[0]["id"].as_str().unwrap().to_string();
    let acme = uid();
    w.one(
        &w.mia,
        "customers",
        &acme,
        "create",
        json!({"name": "  Acme  ", "domains": ["https://www.Acme.com/about", "acme.io"], "external_ids": ["crm-1"], "revenue": 120000, "size": 400,
               "tier_id": tier, "status_id": status, "owner_id": w.mia, "logo_url": "/api/files/logo"}),
    )
    .unwrap();
    let row = w.row("customers", &acme);
    assert_eq!(row["name"], "Acme");
    assert_eq!(row["domains"], json!(["acme.com", "acme.io"]));
    assert_eq!(row["external_ids"], json!(["crm-1"]));
    assert_eq!(row["revenue"], 120000);
    assert_eq!(row["tier_id"], json!(tier));
    // Domains and external IDs are unique across customers.
    let e = w.one(&w.mia, "customers", &uid(), "create", json!({"name": "Acme 2", "domains": ["ACME.com"]})).unwrap_err();
    assert!(e.contains("already belongs to Acme"), "{e}");
    let e = w.one(&w.mia, "customers", &uid(), "create", json!({"name": "Acme 3", "external_ids": ["crm-1"]})).unwrap_err();
    assert!(e.contains("external ID crm-1"), "{e}");
    // Not a domain, a negative revenue, a guest owner, an unknown tier.
    assert!(w.one(&w.mia, "customers", &uid(), "create", json!({"name": "X", "domains": ["not a domain"]})).is_err());
    assert!(w.one(&w.mia, "customers", &acme, "update", json!({"revenue": -3})).is_err());
    assert!(w.one(&w.mia, "customers", &acme, "update", json!({"owner_id": w.gus})).unwrap_err().contains("guests"));
    assert!(w.one(&w.mia, "customers", &acme, "update", json!({"tier_id": "nope"})).is_err());
    // Only admins configure tiers; deleting a tier clears it on customers.
    assert!(w.one(&w.mia, "customer_tiers", &uid(), "create", json!({"name": "Gold"})).unwrap_err().contains("only admins"));
    let gold = uid();
    w.one(&w.adam, "customer_tiers", &gold, "create", json!({"name": "Gold", "color": "#fc0"})).unwrap();
    assert_eq!(w.row("customer_tiers", &gold)["position"], json!(4.0));
    w.one(&w.adam, "customer_tiers", &tier, "delete", json!({})).unwrap();
    assert_eq!(w.row("customers", &acme)["tier_id"], Value::Null);
    // Revenue unit is a setting.
    w.one(&w.adam, "customer_settings", "customers", "update", json!({"revenue_unit": "monthly"})).unwrap();
    assert!(w.one(&w.adam, "customer_settings", "customers", "update", json!({"revenue_unit": "weekly"})).is_err());
}

#[test]
fn cust21_excluded_domains_and_emails_never_create_or_match_customers() {
    let w = world();
    w.enable();
    // Free mail is excluded by default: no customer may claim it.
    let e = w.one(&w.mia, "customers", &uid(), "create", json!({"name": "Gmail", "domains": ["gmail.com"]})).unwrap_err();
    assert!(e.contains("excluded"), "{e}");
    let acme = w.customer("Acme", json!(["acme.com"]));
    // A requester's email picks the customer by domain (subdomains too).
    let r = w.request(&w.mia, json!({"issue_id": w.bug, "body": "Need SSO", "requester_email": "Dana@EU.Acme.com"})).unwrap();
    assert_eq!(w.row("customer_requests", &r)["customer_id"], json!(acme));
    assert_eq!(w.row("customer_requests", &r)["requester_email"], "dana@eu.acme.com");
    // An excluded address matches nothing; neither does an excluded domain.
    w.one(&w.adam, "customer_settings", "customers", "update", json!({"excluded_emails": ["Bot@Acme.com"], "excluded_domains": ["gmail.com", "partner.acme.com"]})).unwrap();
    let e = w.request(&w.mia, json!({"issue_id": w.bug, "requester_email": "bot@acme.com"})).unwrap_err();
    assert!(e.contains("no customer matches"), "{e}");
    assert!(w.request(&w.mia, json!({"issue_id": w.bug, "requester_email": "x@partner.acme.com"})).is_err());
    assert!(w.request(&w.mia, json!({"issue_id": w.bug, "requester_email": "x@gmail.com"})).is_err());
    let s = w.row("customer_settings", "customers");
    assert_eq!(s["excluded_emails"], json!(["bot@acme.com"]));
    // Admins only, and the list is checked.
    assert!(w.one(&w.mia, "customer_settings", "customers", "update", json!({"excluded_domains": []})).is_err());
    assert!(w.one(&w.adam, "customer_settings", "customers", "update", json!({"excluded_emails": ["nope"]})).is_err());
}

#[test]
fn cust08_cust09_cust12_requests_sit_on_one_issue_or_project_with_quote_source_requester_and_flag() {
    let w = world();
    w.enable();
    let acme = w.customer("Acme", json!(["acme.com"]));
    let r = w
        .request(&w.mia, json!({"customer_id": acme, "issue_id": w.bug, "body": "> We lose fields\n![shot](/api/files/abc)", "source_url": "https://support.example.com/t/1", "requester_name": "Dana", "important": true}))
        .unwrap();
    let row = w.row("customer_requests", &r);
    assert_eq!(row["important"], json!(true));
    assert_eq!(row["creator_id"], json!(w.mia));
    assert!(row["created_at"].is_string());
    assert_eq!(row["requester_name"], "Dana");
    // A project request.
    let p = w.request(&w.mia, json!({"customer_id": acme, "project_id": w.proj, "body": "Renewal depends on it"})).unwrap();
    assert_eq!(w.row("customer_requests", &p)["important"], json!(false));
    // Exactly one target; a web source; a customer that exists.
    assert!(w.request(&w.mia, json!({"customer_id": acme})).unwrap_err().contains("exactly one"));
    assert!(w.request(&w.mia, json!({"customer_id": acme, "issue_id": w.bug, "project_id": w.proj})).unwrap_err().contains("exactly one"));
    assert!(w.request(&w.mia, json!({"customer_id": acme, "issue_id": w.bug, "source_url": "javascript:alert(1)"})).is_err());
    assert!(w.request(&w.mia, json!({"customer_id": "nope", "issue_id": w.bug})).is_err());
    // Editable: flag off, move to the project (the issue side is cleared).
    w.one(&w.mia, "customer_requests", &r, "update", json!({"important": false, "body": "edited"})).unwrap();
    w.one(&w.mia, "customer_requests", &r, "update", json!({"project_id": w.proj, "issue_id": null})).unwrap();
    let row = w.row("customer_requests", &r);
    assert_eq!((row["issue_id"].clone(), row["project_id"].clone(), row["body"].clone()), (Value::Null, json!(w.proj), json!("edited")));
    // Deleting an issue for good takes its requests along.
    let q = w.request(&w.mia, json!({"customer_id": acme, "issue_id": w.bug})).unwrap();
    w.one(&w.olga, "issues", &w.bug, "delete", json!({})).unwrap();
    assert_eq!(w.row("customer_requests", &q), Value::Null);
}

#[test]
fn cust20_merge_moves_requests_followers_domains_and_favorites_then_deletes_the_duplicate() {
    let w = world();
    w.enable();
    let acme = w.customer("Acme", json!(["acme.com"]));
    let dup = uid();
    w.one(&w.mia, "customers", &dup, "create", json!({"name": "ACME Inc", "domains": ["acme.io"], "external_ids": ["crm-9"], "revenue": 5000})).unwrap();
    let r = w.request(&w.mia, json!({"customer_id": dup, "issue_id": w.bug, "body": "from dup"})).unwrap();
    w.one(&w.adam, "customer_subscriptions", &uid(), "create", json!({"customer_id": dup})).unwrap();
    w.one(&w.mia, "customer_subscriptions", &uid(), "create", json!({"customer_id": dup})).unwrap();
    w.one(&w.mia, "customer_subscriptions", &uid(), "create", json!({"customer_id": acme})).unwrap();
    let fav = uid();
    w.one(&w.adam, "favorites", &fav, "create", json!({"kind": "customer", "target_id": dup})).unwrap();
    // Sent with other fields, or into itself, it is refused.
    assert!(w.one(&w.mia, "customers", &dup, "update", json!({"merge_into": acme, "name": "x"})).is_err());
    assert!(w.one(&w.mia, "customers", &dup, "update", json!({"merge_into": dup})).is_err());
    w.one(&w.mia, "customers", &dup, "update", json!({"merge_into": acme})).unwrap();
    assert_eq!(w.row("customers", &dup), Value::Null);
    assert_eq!(w.row("customer_requests", &r)["customer_id"], json!(acme));
    let target = w.row("customers", &acme);
    assert_eq!(target["domains"], json!(["acme.com", "acme.io"]));
    assert_eq!(target["external_ids"], json!(["crm-9"]));
    assert_eq!(target["revenue"], 5000, "attributes the target lacked are kept");
    let subs: Vec<Value> = w.rows(None, "customer_subscriptions").into_iter().filter(|s| s["customer_id"] == json!(acme)).collect();
    assert_eq!(subs.len(), 2, "Adam moved over, Mia once: {subs:?}");
    assert_eq!(w.row("favorites", &fav)["target_id"], json!(acme));
    // The merged domain still matches requesters.
    let r2 = w.request(&w.mia, json!({"issue_id": w.bug, "requester_email": "a@acme.io"})).unwrap();
    assert_eq!(w.row("customer_requests", &r2)["customer_id"], json!(acme));
}

#[test]
fn cust22_guests_see_and_change_no_customer_data_including_views_that_filter_on_customers() {
    let w = world();
    w.enable();
    let acme = w.customer("Acme", json!(["acme.com"]));
    w.request(&w.mia, json!({"customer_id": acme, "issue_id": w.bug, "body": "q"})).unwrap();
    w.request(&w.mia, json!({"customer_id": acme, "project_id": w.proj, "body": "p"})).unwrap();
    // Gus is a guest of TNG: he sees the issue but nothing of customers.
    assert!(w.rows(Some(&w.gus), "issues").iter().any(|i| i["id"] == json!(w.bug)));
    for e in ["customers", "customer_requests", "customer_tiers", "customer_statuses", "customer_settings", "customer_subscriptions"] {
        assert!(w.rows(Some(&w.gus), e).is_empty(), "guest sees {e}");
    }
    assert_eq!(w.rows(Some(&w.mia), "customer_requests").len(), 2);
    assert_eq!(w.rows(Some(&w.mia), "customer_settings").len(), 1);
    // Every write is refused.
    for (e, data) in [
        ("customers", json!({"name": "G"})),
        ("customer_requests", json!({"customer_id": acme, "issue_id": w.bug})),
        ("customer_subscriptions", json!({"customer_id": acme})),
    ] {
        let err = w.one(&w.gus, e, &uid(), "create", data).unwrap_err();
        assert!(err.contains("guests"), "{e}: {err}");
    }
    assert!(w.one(&w.gus, "favorites", &uid(), "create", json!({"kind": "customer", "target_id": acme})).is_err());
    // A team view that filters on customers is kept from the guest; a plain one is not.
    let (plain, cust, grouped) = (uid(), uid(), uid());
    w.one(&w.mia, "views", &plain, "create", json!({"name": "Plain", "team_id": w.tng, "shared": true, "filters": {"match": "all", "conditions": []}})).unwrap();
    w.one(&w.mia, "views", &cust, "create", json!({"name": "Acme asks", "team_id": w.tng, "shared": true, "filters": {"match": "all", "conditions": [{"field": "customer", "op": "in", "values": [acme]}]}})).unwrap();
    w.one(&w.mia, "views", &grouped, "create", json!({"name": "By customer", "team_id": w.tng, "shared": true, "display": {"grouping": "customer"}})).unwrap();
    let seen: Vec<Value> = w.rows(Some(&w.gus), "views").into_iter().map(|v| v["id"].clone()).collect();
    assert!(seen.contains(&json!(plain)));
    assert!(!seen.contains(&json!(cust)) && !seen.contains(&json!(grouped)), "{seen:?}");
    let seen: Vec<Value> = w.rows(Some(&w.mia), "views").into_iter().map(|v| v["id"].clone()).collect();
    assert!(seen.contains(&json!(cust)) && seen.contains(&json!(grouped)));
    // The op stream follows the same rule.
    let ops = w.store.ops_for(0, 10_000, &w.gus).unwrap();
    assert!(!ops.iter().any(|o| o.entity.starts_with("customer")), "guest got a customer op");
    assert!(!ops.iter().any(|o| o.id == cust));
}

#[test]
fn requests_on_a_private_team_issue_stay_with_its_members() {
    let w = world();
    w.enable();
    let acme = w.customer("Acme", json!(["acme.com"]));
    let r = w.request(&w.pia, json!({"customer_id": acme, "issue_id": w.secret, "body": "secret ask"})).unwrap();
    assert!(w.rows(Some(&w.pia), "customer_requests").iter().any(|x| x["id"] == json!(r)));
    assert!(!w.rows(Some(&w.mia), "customer_requests").iter().any(|x| x["id"] == json!(r)), "a non-member sees a private team's request");
    // Mia cannot add one there either.
    assert!(w.request(&w.mia, json!({"customer_id": acme, "issue_id": w.secret})).is_err());
}

#[test]
fn cust18_a_new_request_alerts_who_follows_the_issue_or_project_never_guests() {
    let w = world();
    w.enable();
    let acme = w.customer("Acme", json!(["acme.com"]));
    // Mia created the bug (follows it); Gus the guest and Adam follow it too.
    w.one(&w.gus, "issue_subscriptions", &uid(), "create", json!({"issue_id": w.bug})).unwrap();
    w.one(&w.adam, "issue_subscriptions", &uid(), "create", json!({"issue_id": w.bug})).unwrap();
    w.request(&w.olga, json!({"customer_id": acme, "issue_id": w.bug, "body": "please"})).unwrap();
    assert_eq!(w.kinds(&w.mia), vec!["customer_request"]);
    assert_eq!(w.kinds(&w.adam), vec!["customer_request"]);
    assert!(w.kinds(&w.gus).is_empty(), "a guest heard about a customer");
    let n = w.inbox(&w.mia).into_iter().find(|n| n.0 == "customer_request").unwrap();
    assert_eq!((n.1, n.3), (json!(w.bug), json!("Acme")));
    // The one who adds it hears nothing.
    w.request(&w.mia, json!({"customer_id": acme, "issue_id": w.bug})).unwrap();
    assert_eq!(w.kinds(&w.mia), vec!["customer_request"]);
    // A project request: the project's followers (its creator, Mia).
    w.request(&w.olga, json!({"customer_id": acme, "project_id": w.proj})).unwrap();
    let mine: Vec<_> = w.inbox(&w.mia).into_iter().filter(|n| n.0 == "customer_request" && n.2 == json!(w.proj)).collect();
    assert_eq!(mine.len(), 1);
}

#[test]
fn cust19_customer_followers_hear_of_added_important_completed_and_canceled_requests() {
    let w = world();
    w.enable();
    let acme = w.customer("Acme", json!(["acme.com"]));
    w.one(&w.adam, "customer_subscriptions", &uid(), "create", json!({"customer_id": acme})).unwrap();
    assert!(w.one(&w.adam, "customer_subscriptions", &uid(), "create", json!({"customer_id": acme})).unwrap_err().contains("already"));
    assert!(w.one(&w.adam, "customer_subscriptions", &uid(), "create", json!({"customer_id": acme, "user_id": w.mia})).is_err());
    let r = w.request(&w.mia, json!({"customer_id": acme, "issue_id": w.bug, "body": "q"})).unwrap();
    assert_eq!(w.kinds(&w.adam), vec!["customer_request_added"]);
    w.one(&w.mia, "customer_requests", &r, "update", json!({"important": true})).unwrap();
    assert_eq!(w.kinds(&w.adam), vec!["customer_request_added", "customer_request_important"]);
    // Flagging again, or editing the text, says nothing.
    w.one(&w.mia, "customer_requests", &r, "update", json!({"important": true, "body": "x"})).unwrap();
    assert_eq!(w.kinds(&w.adam).len(), 2);
    // The issue is completed, reopened and canceled.
    w.one(&w.mia, "issues", &w.bug, "update", json!({"state_id": w.state("Done")})).unwrap();
    w.one(&w.mia, "issues", &w.bug, "update", json!({"state_id": w.state("Todo")})).unwrap();
    w.one(&w.mia, "issues", &w.bug, "update", json!({"state_id": w.state("Canceled")})).unwrap();
    assert_eq!(w.kinds(&w.adam), vec!["customer_request_added", "customer_request_canceled", "customer_request_completed", "customer_request_important"]);
    // A project request, and the project completes.
    w.request(&w.mia, json!({"customer_id": acme, "project_id": w.proj})).unwrap();
    w.one(&w.mia, "projects", &w.proj, "update", json!({"status": "completed"})).unwrap();
    let done: Vec<_> = w.inbox(&w.adam).into_iter().filter(|n| n.0 == "customer_request_completed" && n.2 == json!(w.proj)).collect();
    assert_eq!(done.len(), 1);
    // Unfollowing stops it; nobody else may unfollow for you.
    let sub = w.rows(None, "customer_subscriptions")[0]["id"].as_str().unwrap().to_string();
    assert!(w.one(&w.mia, "customer_subscriptions", &sub, "delete", json!({})).is_err());
    w.one(&w.adam, "customer_subscriptions", &sub, "delete", json!({})).unwrap();
    w.request(&w.mia, json!({"customer_id": acme, "issue_id": w.bug})).unwrap();
    assert_eq!(w.kinds(&w.adam).len(), 6, "added, important, completed, canceled, the project request, its completion; nothing after");
}

#[test]
fn cust05_customers_are_favorites_and_the_customers_page_too() {
    let w = world();
    w.enable();
    let acme = w.customer("Acme", json!(["acme.com"]));
    let fav = uid();
    w.one(&w.mia, "favorites", &fav, "create", json!({"kind": "customer", "target_id": acme})).unwrap();
    w.one(&w.mia, "favorites", &uid(), "create", json!({"kind": "page", "target_id": "customers"})).unwrap();
    assert!(w.one(&w.mia, "favorites", &uid(), "create", json!({"kind": "customer", "target_id": "nope"})).is_err());
    // Deleting the customer drops the favorite.
    w.one(&w.mia, "customers", &acme, "delete", json!({})).unwrap();
    assert_eq!(w.row("favorites", &fav), Value::Null);
}

#[tokio::test]
async fn imp05_customer_requests_export_as_csv_for_an_issue_project_or_customer() {
    let w = world();
    w.enable();
    let acme = w.customer("Acme, Inc", json!(["acme.com"]));
    w.request(&w.mia, json!({"customer_id": acme, "issue_id": w.bug, "body": "Need \"SSO\"", "requester_name": "Dana", "important": true, "source_url": "https://help.example.com/1"})).unwrap();
    w.request(&w.mia, json!({"customer_id": acme, "project_id": w.proj, "body": "Renewal"})).unwrap();
    let secret = w.request(&w.pia, json!({"customer_id": acme, "issue_id": w.secret, "body": "hidden"})).unwrap();
    let (s, csv) = w.http(&w.mia, &format!("/api/customer-requests.csv?issue={}", w.bug)).await;
    assert_eq!(s, StatusCode::OK);
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines[0], "Customer,Tier,Customer status,Request,Important,Requester,Requester email,Source,Issue or project,Status,Created");
    assert_eq!(lines.len(), 2);
    assert!(lines[1].starts_with("\"Acme, Inc\",,,\"Need \"\"SSO\"\"\",Yes,Dana,,https://help.example.com/1,TNG-1 Exports drop custom fields,"), "{}", lines[1]);
    let (_, csv) = w.http(&w.mia, &format!("/api/customer-requests.csv?project={}", w.proj)).await;
    assert!(csv.contains("Renewal") && csv.contains("Exports v2"));
    // A customer's export lists what the viewer may see: Mia not the private team's.
    let (_, csv) = w.http(&w.mia, &format!("/api/customer-requests.csv?customer={acme}")).await;
    assert_eq!(csv.lines().count(), 3, "{csv}");
    assert!(!csv.contains("hidden"));
    let (_, csv) = w.http(&w.pia, &format!("/api/customer-requests.csv?customer={acme}")).await;
    assert!(csv.contains("hidden"), "{csv} {secret}");
    // Guests are refused; nonsense is a 400; a hidden issue is a 404.
    assert_eq!(w.http(&w.gus, &format!("/api/customer-requests.csv?issue={}", w.bug)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.http(&w.mia, "/api/customer-requests.csv").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(w.http(&w.mia, &format!("/api/customer-requests.csv?issue={}", w.secret)).await.0, StatusCode::NOT_FOUND);
}

#[test]
fn ai07_the_agent_summarizes_customer_requests_as_the_asker() {
    let w = world();
    w.enable();
    let acme = w.customer("Acme", json!(["acme.com"]));
    w.request(&w.mia, json!({"customer_id": acme, "issue_id": w.bug, "body": "Need SSO", "important": true})).unwrap();
    w.request(&w.mia, json!({"customer_id": acme, "project_id": w.proj, "body": "Renewal depends on exports"})).unwrap();
    w.request(&w.pia, json!({"customer_id": acme, "issue_id": w.secret, "body": "hidden"})).unwrap();
    let args = |k: &str, v: &str| -> Map<String, Value> { serde_json::from_value(json!({ k: v })).unwrap() };
    let call = |user: &str, a: Map<String, Value>| tangent_server::agent::tools::call(&w.store, user, "http://tangent.test", "get_customer_requests", &a, true);
    // Read-only and in the catalog.
    assert!(tangent_server::agent::tools::catalog(true).iter().any(|t| t["name"] == "get_customer_requests"));
    let out = call(&w.mia, args("customer", "acme.com")).unwrap();
    assert_eq!(out["count"], 2, "{out}");
    assert_eq!(out["important"], 1);
    assert_eq!(out["customers"], json!(["Acme"]));
    assert!(out.to_string().contains("Need SSO") && !out.to_string().contains("hidden"));
    let out = call(&w.mia, args("issue", "TNG-1")).unwrap();
    assert_eq!(out["requests"][0]["quote"], "Need SSO");
    assert_eq!(out["requests"][0]["on"], "TNG-1 Exports drop custom fields");
    let out = call(&w.mia, args("project", "Exports v2")).unwrap();
    assert_eq!(out["count"], 1);
    // Guests are refused.
    assert!(call(&w.gus, args("customer", "Acme")).unwrap_err().contains("guests"));
    // Switched off: refused too.
    w.one(&w.adam, "customer_settings", "customers", "update", json!({"enabled": false})).unwrap();
    assert!(call(&w.mia, args("customer", "Acme")).unwrap_err().contains("turned off"));
}

#[test]
fn cust11_the_default_team_for_requests_is_a_setting() {
    let w = world();
    w.enable();
    w.one(&w.adam, "customer_settings", "customers", "update", json!({"default_team_id": w.tng})).unwrap();
    assert_eq!(w.row("customer_settings", "customers")["default_team_id"], json!(w.tng));
    assert!(w.one(&w.adam, "customer_settings", "customers", "update", json!({"default_team_id": "nope"})).is_err());
}

#[test]
fn the_demo_workspace_has_customers_and_requests() {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", Some("admin@tangent.local"), "#111").unwrap();
    auth::set_role(&store, &admin, "owner").unwrap();
    seed::demo(&store, &admin).unwrap();
    let b = store.bootstrap().unwrap();
    assert_eq!(b["entities"]["customers"].as_array().unwrap().len(), 3);
    assert!(b["entities"]["customer_requests"].as_array().unwrap().len() >= 4);
    assert_eq!(b["entities"]["customer_settings"][0]["enabled"], json!(true));
}

#[test]
fn cust15_source_preferences_are_admin_only_and_validate_the_whole_list() {
    let w = world();
    w.enable();
    let settings = || w.row("customer_settings", "customers")["disabled_sources"].clone();
    assert_eq!(settings(), json!([]));
    let off = json!({"disabled_sources":["slack","intercom","slack"]});
    assert!(w.one(&w.mia, "customer_settings", "customers", "update", off.clone()).unwrap_err().contains("only admins"));
    w.one(&w.adam, "customer_settings", "customers", "update", off).unwrap();
    for bad in [json!(["slack","anything"]), json!([false]), json!("slack"), Value::Null] {
        assert!(w.one(&w.adam, "customer_settings", "customers", "update", json!({"disabled_sources":bad})).is_err());
    }
    assert_eq!(settings(), json!(["slack","intercom"]));
    w.one(&w.adam, "customer_settings", "customers", "update", json!({"enabled":false})).unwrap();
    w.enable();
    assert_eq!(settings(), json!(["slack","intercom"]));
}
