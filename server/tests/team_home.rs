//! Team home and workspace home (NAV-05, NAV-13, DOC-02, DOC-03), cycle documents and links
//! (CYC-23), and project alerts when a page is added (INBOX-29). See `server/src/team_home.rs`.

use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth;
use tangent_server::store::{Mutation, Op};
use tangent_server::{Store, seed};

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Olga the owner (also in the private team SEC), Mia a member of TNG, Gus a guest of TNG, Pia a
/// member of the private team SEC, Ben a member of TNG.
struct W {
    store: Arc<Store>,
    owner: String,
    mia: String,
    gus: String,
    pia: String,
    ben: String,
    tng: String,
    sec: String,
}

fn world() -> W {
    let store = Store::open_memory().unwrap();
    let user = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let owner = user("Olga Owner", "olga@example.com", "owner");
    let mia = user("Mia Member", "mia@example.com", "member");
    let gus = user("Gus Guest", "gus@example.com", "guest");
    let pia = user("Pia Private", "pia@example.com", "member");
    let ben = user("Ben Member", "ben@example.com", "member");
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, u) in [(&tng, &mia), (&tng, &gus), (&sec, &pia), (&tng, &ben)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": u}))]).unwrap();
    }
    W { store: Arc::new(store), owner, mia, gus, pia, ben, tng, sec }
}

impl W {
    fn one(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map_err(|e| e.message)
    }

    fn rows(&self, viewer: &str, entity: &str) -> Vec<Value> {
        let b = self.store.bootstrap_for(viewer).unwrap();
        b["entities"][entity].as_array().cloned().unwrap_or_default()
    }

    fn ids(&self, viewer: &str, entity: &str) -> Vec<String> {
        let mut v: Vec<String> = self.rows(viewer, entity).iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    }

    fn row(&self, entity: &str, id: &str) -> Value {
        let b = self.store.bootstrap().unwrap();
        b["entities"][entity].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null)
    }

    /// The pinned resources of a home (`team` None: the workspace), in pin order.
    fn pinned(&self, team: Option<&str>) -> Vec<String> {
        let b = self.store.bootstrap().unwrap();
        let mut v: Vec<(f64, String)> = b["entities"]["home_resources"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["pinned"] == true && r["team_id"].as_str() == team && r["cycle_id"].is_null())
            .map(|r| (r["pin_order"].as_f64().unwrap(), r["id"].as_str().unwrap().to_string()))
            .collect();
        v.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        v.into_iter().map(|(_, id)| id).collect()
    }

    fn alerts(&self, user: &str, kind: &str) -> Vec<Value> {
        self.rows(user, "notifications").into_iter().filter(|n| n["kind"] == kind).collect()
    }
}

// MARK: NAV-05 / NAV-13 pins and their order

#[test]
fn pinning_appends_to_the_home_and_keeps_its_order() {
    let w = world();
    w.one(&w.mia, "documents", "runbook", "create", json!({"title": "On-call runbook", "team_id": w.tng})).unwrap();
    w.one(&w.mia, "home_resources", "figma", "create", json!({"team_id": w.tng, "url": "https://figma.example.com/f/1", "label": "Design file"})).unwrap();
    w.one(&w.mia, "home_resources", "doc", "create", json!({"team_id": w.tng, "document_id": "runbook"})).unwrap();
    w.one(&w.mia, "home_resources", "dash", "create", json!({"team_id": w.tng, "url": "https://grafana.example.com", "pinned": true})).unwrap();
    // A link without a label shows its URL; sort order counts up within the home.
    assert_eq!(w.row("home_resources", "dash")["label"], "https://grafana.example.com");
    assert!(w.row("home_resources", "doc")["sort_order"].as_f64() > w.row("home_resources", "figma")["sort_order"].as_f64());
    assert_eq!(w.pinned(Some(&w.tng)), vec!["dash"]);

    // Pinning puts an item last among the pins.
    w.one(&w.mia, "home_resources", "doc", "update", json!({"pinned": true})).unwrap();
    w.one(&w.ben, "home_resources", "figma", "update", json!({"pinned": true})).unwrap();
    assert_eq!(w.pinned(Some(&w.tng)), vec!["dash", "doc", "figma"]);

    // Unpinning clears its place; pinning again puts it last.
    w.one(&w.mia, "home_resources", "dash", "update", json!({"pinned": false})).unwrap();
    assert!(w.row("home_resources", "dash")["pin_order"].is_null());
    assert_eq!(w.pinned(Some(&w.tng)), vec!["doc", "figma"]);
    w.one(&w.mia, "home_resources", "dash", "update", json!({"pinned": true})).unwrap();
    assert_eq!(w.pinned(Some(&w.tng)), vec!["doc", "figma", "dash"]);

    // Reordering sets pin_order between two neighbours.
    let doc = w.row("home_resources", "doc")["pin_order"].as_f64().unwrap();
    let figma = w.row("home_resources", "figma")["pin_order"].as_f64().unwrap();
    w.one(&w.mia, "home_resources", "dash", "update", json!({"pin_order": (doc + figma) / 2.0})).unwrap();
    assert_eq!(w.pinned(Some(&w.tng)), vec!["doc", "dash", "figma"]);
    // pin_order means nothing for an item that is not pinned.
    w.one(&w.mia, "home_resources", "figma", "update", json!({"pinned": false, "pin_order": 99.0})).unwrap();
    assert!(w.row("home_resources", "figma")["pin_order"].is_null());

    // The workspace home keeps its own pins, apart from the team's.
    w.one(&w.owner, "documents", "policy", "create", json!({"title": "Travel policy", "workspace": true})).unwrap();
    w.one(&w.owner, "home_resources", "w1", "create", json!({"document_id": "policy", "pinned": true})).unwrap();
    w.one(&w.mia, "home_resources", "w2", "create", json!({"url": "https://handbook.example.com", "pinned": true})).unwrap();
    assert_eq!(w.pinned(None), vec!["w1", "w2"]);
    assert_eq!(w.row("home_resources", "w1")["pin_order"].as_f64(), Some(1.0), "each home counts its own pins");
    assert_eq!(w.pinned(Some(&w.tng)), vec!["doc", "dash"]);
}

#[test]
fn sections_group_a_home_and_deleting_one_keeps_its_items() {
    let w = world();
    w.one(&w.owner, "home_sections", "s1", "create", json!({"name": "Onboarding"})).unwrap();
    w.one(&w.owner, "home_sections", "s2", "create", json!({"name": "Policies"})).unwrap();
    assert!(w.row("home_sections", "s2")["sort_order"].as_f64() > w.row("home_sections", "s1")["sort_order"].as_f64());
    assert!(w.one(&w.owner, "home_sections", "s3", "create", json!({"name": "  "})).is_err(), "a section needs a name");
    w.one(&w.owner, "home_sections", "t1", "create", json!({"name": "Runbooks", "team_id": w.tng})).unwrap();

    w.one(&w.owner, "home_resources", "r1", "create", json!({"url": "https://a.example.com", "section_id": "s1"})).unwrap();
    w.one(&w.owner, "home_resources", "r2", "create", json!({"url": "https://b.example.com", "section_id": "s1"})).unwrap();
    // A section of another home is refused, on create and on move.
    let e = w.one(&w.owner, "home_resources", "r3", "create", json!({"url": "https://c.example.com", "section_id": "t1"})).unwrap_err();
    assert!(e.contains("section"), "{e}");
    let e = w.one(&w.owner, "home_resources", "r1", "update", json!({"section_id": "t1"})).unwrap_err();
    assert!(e.contains("section"), "{e}");
    w.one(&w.owner, "home_resources", "r2", "update", json!({"section_id": "s2"})).unwrap();
    // A resource never moves to another home.
    let e = w.one(&w.owner, "home_resources", "r1", "update", json!({"team_id": w.tng})).unwrap_err();
    assert!(e.contains("home"), "{e}");
    let e = w.one(&w.owner, "home_sections", "s1", "update", json!({"team_id": w.tng})).unwrap_err();
    assert!(e.contains("home"), "{e}");

    // Deleting a section keeps its items, outside any section, each change sent as an op.
    let ops = w.one(&w.owner, "home_sections", "s1", "delete", json!({})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "home_resources" && o.id == "r1" && o.kind == "upsert"), "{ops:?}");
    assert!(w.row("home_resources", "r1")["section_id"].is_null());
    assert_eq!(w.row("home_resources", "r2")["section_id"], "s2");
}

// MARK: who sees and edits a home

#[test]
fn a_home_is_seen_and_edited_by_its_audience() {
    let w = world();
    w.one(&w.mia, "home_resources", "tng1", "create", json!({"team_id": w.tng, "url": "https://tng.example.com"})).unwrap();
    w.one(&w.pia, "home_resources", "sec1", "create", json!({"team_id": w.sec, "url": "https://sec.example.com"})).unwrap();
    w.one(&w.pia, "home_sections", "secs", "create", json!({"team_id": w.sec, "name": "Secret runbooks"})).unwrap();
    w.one(&w.mia, "home_resources", "ws1", "create", json!({"url": "https://handbook.example.com"})).unwrap();

    // A private team's home stays with its members.
    assert!(!w.ids(&w.mia, "home_resources").contains(&"sec1".into()));
    assert!(!w.ids(&w.mia, "home_sections").contains(&"secs".into()));
    assert!(w.ids(&w.pia, "home_resources").contains(&"sec1".into()));
    assert!(w.one(&w.mia, "home_resources", "x", "create", json!({"team_id": w.sec, "url": "https://x.example.com"})).is_err());
    // A guest sees the home of the team they are in, not the workspace home, and cannot add to it.
    let gus = w.ids(&w.gus, "home_resources");
    assert!(gus.contains(&"tng1".into()) && !gus.contains(&"ws1".into()), "{gus:?}");
    let e = w.one(&w.gus, "home_resources", "g1", "create", json!({"url": "https://g.example.com"})).unwrap_err();
    assert!(e.contains("guest") || e.contains("access"), "{e}");
    assert!(w.one(&w.gus, "home_sections", "g2", "create", json!({"name": "Mine"})).is_err());
    // Every member sees the workspace home.
    assert!(w.ids(&w.pia, "home_resources").contains(&"ws1".into()));
}

#[test]
fn a_home_holds_only_pages_that_belong_to_it() {
    let w = world();
    w.one(&w.mia, "documents", "private", "create", json!({"title": "Scratch"})).unwrap();
    w.one(&w.mia, "documents", "tngdoc", "create", json!({"title": "Runbook", "team_id": w.tng})).unwrap();
    w.one(&w.pia, "documents", "secdoc", "create", json!({"title": "Secret", "team_id": w.sec})).unwrap();
    w.one(&w.owner, "documents", "wsdoc", "create", json!({"title": "Policies", "workspace": true})).unwrap();
    w.one(&w.owner, "projects", "p1", "create", json!({"name": "Sync", "team_ids": [w.tng]})).unwrap();
    w.one(&w.mia, "documents", "pdoc", "create", json!({"title": "Sync spec", "project_id": "p1"})).unwrap();

    // Team home: what everyone in the team can open; never someone's own page or a private team's.
    w.one(&w.mia, "home_resources", "a", "create", json!({"team_id": w.tng, "document_id": "tngdoc"})).unwrap();
    w.one(&w.mia, "home_resources", "b", "create", json!({"team_id": w.tng, "document_id": "pdoc"})).unwrap();
    w.one(&w.mia, "home_resources", "handbook", "create", json!({"team_id": w.tng, "document_id": "wsdoc"})).unwrap();
    let e = w.one(&w.mia, "home_resources", "x-private", "create", json!({"team_id": w.tng, "document_id": "private"})).unwrap_err();
    assert!(e.contains("page"), "{e}");
    let e = w.one(&w.owner, "home_resources", "x-sec", "create", json!({"team_id": w.tng, "document_id": "secdoc"})).unwrap_err();
    assert!(e.contains("page"), "{e}");
    // Workspace home: what every member can open.
    w.one(&w.mia, "home_resources", "c", "create", json!({"document_id": "wsdoc"})).unwrap();
    w.one(&w.mia, "home_resources", "ws-tng", "create", json!({"document_id": "tngdoc"})).unwrap();
    assert!(w.one(&w.owner, "home_resources", "x-ws", "create", json!({"document_id": "secdoc"})).is_err());
    // A page shows once per home; a resource is a page or a link, not both.
    let e = w.one(&w.mia, "home_resources", "dup", "create", json!({"team_id": w.tng, "document_id": "tngdoc"})).unwrap_err();
    assert!(e.contains("already"), "{e}");
    assert!(w.one(&w.mia, "home_resources", "both", "create", json!({"team_id": w.tng, "document_id": "tngdoc", "url": "https://x.example.com"})).is_err());
    assert!(w.one(&w.mia, "home_resources", "none", "create", json!({"team_id": w.tng})).is_err());
    assert!(w.one(&w.mia, "home_resources", "bad", "create", json!({"team_id": w.tng, "url": "not a url"})).is_err());

    // A page made private leaves the homes; a deleted page leaves every home.
    let ops = w.one(&w.mia, "documents", "tngdoc", "update", json!({"team_id": null})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "home_resources" && o.id == "a" && o.kind == "delete"), "{ops:?}");
    assert!(w.row("home_resources", "a").is_null() && w.row("home_resources", "ws-tng").is_null());
    w.one(&w.owner, "documents", "wsdoc", "delete", json!({})).unwrap();
    assert!(w.row("home_resources", "c").is_null());
    assert!(!w.row("home_resources", "b").is_null());
}

// MARK: CYC-23 cycle documents and links

#[test]
fn cycles_hold_documents_and_links() {
    let w = world();
    w.one(&w.owner, "cycles", "c1", "create", json!({"team_id": w.tng, "starts_at": "2030-01-01T00:00:00Z", "ends_at": "2030-01-15T00:00:00Z"})).unwrap();
    w.one(&w.owner, "cycles", "c9", "create", json!({"team_id": w.sec, "starts_at": "2030-01-01T00:00:00Z", "ends_at": "2030-01-15T00:00:00Z"})).unwrap();
    // A team page attaches to one of the team's cycles.
    w.one(&w.mia, "documents", "plan", "create", json!({"title": "Cycle 1 plan", "team_id": w.tng, "cycle_id": "c1"})).unwrap();
    assert_eq!(w.row("documents", "plan")["cycle_id"], "c1");
    let e = w.one(&w.owner, "documents", "bad", "create", json!({"title": "Wrong team", "team_id": w.tng, "cycle_id": "c9"})).unwrap_err();
    assert!(e.contains("cycle"), "{e}");
    let e = w.one(&w.mia, "documents", "bad2", "create", json!({"title": "Private", "cycle_id": "c1"})).unwrap_err();
    assert!(e.contains("cycle"), "{e}");
    w.one(&w.mia, "documents", "notes", "create", json!({"title": "Retro notes", "team_id": w.tng})).unwrap();
    w.one(&w.mia, "documents", "notes", "update", json!({"cycle_id": "c1"})).unwrap();
    w.one(&w.mia, "documents", "notes", "update", json!({"cycle_id": null})).unwrap();
    assert!(w.row("documents", "notes")["cycle_id"].is_null());
    // A page that leaves the team leaves its cycle.
    w.one(&w.mia, "documents", "plan", "update", json!({"team_id": null})).unwrap();
    assert!(w.row("documents", "plan")["cycle_id"].is_null());

    // A cycle's links are resources of the cycle's team, seen by that team's audience.
    w.one(&w.mia, "home_resources", "l1", "create", json!({"cycle_id": "c1", "url": "https://board.example.com", "label": "Sprint board"})).unwrap();
    assert_eq!(w.row("home_resources", "l1")["team_id"].as_str(), Some(w.tng.as_str()));
    assert!(w.ids(&w.gus, "home_resources").contains(&"l1".into()));
    assert!(w.one(&w.mia, "home_resources", "l2", "create", json!({"cycle_id": "c9", "url": "https://x.example.com"})).is_err());
    assert!(w.one(&w.mia, "home_resources", "l3", "create", json!({"cycle_id": "c1", "team_id": w.sec, "url": "https://x.example.com"})).is_err());
    // A cycle's pages are its documents (cycle_id on the page), so a cycle resource is a link.
    assert!(w.one(&w.mia, "home_resources", "l4", "create", json!({"cycle_id": "c1", "document_id": "notes"})).is_err());
    // Archiving retains resources for inspection without permitting more writes.
    w.one(&w.owner, "cycles", "c1", "update", json!({"archived_at":"2026-12-12T00:00:00Z"})).unwrap();
    assert_eq!(w.row("home_resources", "l1")["label"], "Sprint board");
    for (entity, id, kind, data) in [
        ("home_resources", "l1", "update", json!({"label":"Changed"})),
        ("home_resources", "l1", "delete", json!({})),
        ("home_resources", "l5", "create", json!({"cycle_id":"c1","url":"https://example.com"})),
        ("documents", "notes", "update", json!({"cycle_id":"c1"})),
    ] {
        let error = w.one(&w.owner, entity, id, kind, data).unwrap_err();
        assert!(error.contains("Restore the archived cycle"), "{error}");
    }
    w.one(&w.owner, "cycles", "c1", "update", json!({"archived_at":null})).unwrap();
    // Deleting the cycle takes its links and frees its pages.
    w.one(&w.mia, "documents", "notes", "update", json!({"cycle_id": "c1"})).unwrap();
    w.one(&w.owner, "cycles", "c1", "delete", json!({})).unwrap();
    assert!(w.row("home_resources", "l1").is_null());
    assert!(w.row("documents", "notes")["cycle_id"].is_null());
}

// MARK: INBOX-29 document-added project alerts

#[test]
fn adding_a_page_to_a_project_alerts_its_followers() {
    let w = world();
    w.one(&w.owner, "projects", "p1", "create", json!({"name": "Sync", "team_ids": [w.tng], "lead_id": w.mia, "member_ids": [w.ben]})).unwrap();
    // The lead, a member and the creator follow the project; the creator adding a page alerts the others.
    w.one(&w.owner, "documents", "spec", "create", json!({"title": "Sync spec", "project_id": "p1"})).unwrap();
    for u in [&w.mia, &w.ben] {
        let a = w.alerts(u, "project_document");
        assert_eq!(a.len(), 1, "{a:?}");
        assert_eq!(a[0]["project_id"], "p1");
        assert_eq!(a[0]["document_id"], "spec");
        assert_eq!(a[0]["actor_id"].as_str(), Some(w.owner.as_str()));
    }
    assert!(w.alerts(&w.owner, "project_document").is_empty(), "your own page never alerts you");
    assert!(w.alerts(&w.pia, "project_document").is_empty(), "only followers hear about it");

    // A sub-page is not a page added to the project; editing the page alerts nobody new.
    w.one(&w.owner, "documents", "sub", "create", json!({"title": "Appendix", "parent_id": "spec"})).unwrap();
    w.one(&w.owner, "documents", "spec", "update", json!({"title": "Sync spec v2"})).unwrap();
    assert_eq!(w.alerts(&w.mia, "project_document").len(), 1);

    // Moving an existing page into the project alerts too; someone who unfollowed hears nothing.
    let sub: String = {
        let b = w.store.bootstrap().unwrap();
        b["entities"]["project_subscriptions"].as_array().unwrap().iter().find(|s| s["user_id"] == w.ben.as_str()).unwrap()["id"].as_str().unwrap().to_string()
    };
    w.one(&w.ben, "project_subscriptions", &sub, "delete", json!({})).unwrap();
    w.one(&w.owner, "documents", "notes", "create", json!({"title": "Meeting notes"})).unwrap();
    w.one(&w.owner, "documents", "notes", "update", json!({"project_id": "p1"})).unwrap();
    assert_eq!(w.alerts(&w.mia, "project_document").len(), 2);
    assert_eq!(w.alerts(&w.ben, "project_document").len(), 1);
    // Gus, a guest of the project's team who follows it, hears about pages too.
    w.one(&w.gus, "project_subscriptions", "gsub", "create", json!({"project_id": "p1"})).unwrap();
    w.one(&w.mia, "documents", "d3", "create", json!({"title": "Launch checklist", "project_id": "p1"})).unwrap();
    assert_eq!(w.alerts(&w.gus, "project_document").len(), 1);
    assert_eq!(w.alerts(&w.owner, "project_document").len(), 1);
}
