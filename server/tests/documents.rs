//! Documents (DOC-01..06, DOC-12..14, PROJ-12, INIT-11): pages with a Markdown body, a location
//! that decides who sees them, nesting, direct sharing, followers, inline comments, and
//! initiative resources. See `server/src/documents.rs`.

use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth;
use tangent_server::store::{Mutation, Op};
use tangent_server::{Store, seed};

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Olga the owner (also in the private team SEC, which she created), Adam an admin in TNG, Mia a
/// member of TNG, Gus a guest of TNG, Pia a member of the private team SEC.
struct W {
    store: Arc<Store>,
    owner: String,
    adam: String,
    mia: String,
    gus: String,
    pia: String,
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
    let adam = user("Adam Admin", "adam@example.com", "admin");
    let mia = user("Mia Member", "mia@example.com", "member");
    let gus = user("Gus Guest", "gus@example.com", "guest");
    let pia = user("Pia Private", "pia@example.com", "member");
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, u) in [(&tng, &mia), (&tng, &gus), (&sec, &pia), (&tng, &adam)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": u}))]).unwrap();
    }
    W { store: Arc::new(store), owner, adam, mia, gus, pia, tng, sec }
}

impl W {
    fn one(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map_err(|e| e.message)
    }

    fn ids(&self, viewer: &str, entity: &str) -> Vec<String> {
        let b = self.store.bootstrap_for(viewer).unwrap();
        let mut v: Vec<String> = b["entities"][entity].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    }

    fn sees(&self, viewer: &str, doc: &str) -> bool {
        self.ids(viewer, "documents").contains(&doc.to_string())
    }

    fn seq(&self) -> i64 {
        self.store.ops_since(0, 1_000_000).unwrap().last().map(|o| o.seq).unwrap_or(0)
    }

    /// What `viewer`'s replica receives for row `id` after `since`: "upsert" or "delete", in order.
    fn got(&self, viewer: &str, since: i64, id: &str) -> Vec<String> {
        self.store.ops_for(since, 10_000, viewer).unwrap().into_iter().filter(|o| o.id == id).map(|o| o.kind).collect()
    }

    fn doc(&self, id: &str) -> Value {
        let b = self.store.bootstrap().unwrap();
        b["entities"]["documents"].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null)
    }

    fn kinds(&self, user: &str) -> Vec<String> {
        let b = self.store.bootstrap_for(user).unwrap();
        let mut k: Vec<String> = b["entities"]["notifications"].as_array().unwrap().iter().map(|n| n["kind"].as_str().unwrap().to_string()).collect();
        k.sort();
        k
    }

    fn page(&self, actor: &str, id: &str, data: Value) {
        self.one(actor, "documents", id, "create", data).unwrap();
    }
}

// MARK: DOC-01 personal pages, DOC-06 visibility by location

#[test]
fn personal_pages_are_private_to_their_creator() {
    let w = world();
    let before = w.seq();
    w.page(&w.mia, "d1", json!({"title": "My plan", "body": "Notes for **me**"}));
    let d = w.doc("d1");
    assert_eq!(d["creator_id"], w.mia.as_str());
    assert_eq!(d["location"], "personal");
    assert!(w.sees(&w.mia, "d1"));
    for other in [&w.owner, &w.adam, &w.gus, &w.pia] {
        assert!(!w.sees(other, "d1"), "a personal page stays with its creator");
        assert!(w.got(other, before, "d1").is_empty(), "nobody else's replica receives it");
    }
    assert_eq!(w.got(&w.mia, before, "d1"), vec!["upsert"]);
    // Nobody else can write it, even knowing its id.
    let e = w.one(&w.owner, "documents", "d1", "update", json!({"title": "Mine now"})).unwrap_err();
    assert!(e.contains("does not exist") || e.contains("access"), "{e}");
    let e = w.one(&w.owner, "documents", "child", "create", json!({"title": "Under it", "parent_id": "d1"})).unwrap_err();
    assert!(e.contains("access") || e.contains("does not exist"), "{e}");
    // A page needs a title.
    assert!(w.one(&w.mia, "documents", "d2", "create", json!({"title": "  "})).is_err());
}

#[test]
fn moving_into_a_team_or_project_grants_access_and_moving_back_makes_it_private() {
    let w = world();
    w.page(&w.mia, "d1", json!({"title": "Roadmap"}));
    w.page(&w.mia, "c1", json!({"title": "Q1 details", "parent_id": "d1"}));
    assert_eq!(w.doc("c1")["location"], "child");

    // Into the public team TNG: everyone but guests outside it sees the page and its child.
    let before = w.seq();
    w.one(&w.mia, "documents", "d1", "update", json!({"team_id": w.tng})).unwrap();
    assert_eq!(w.doc("d1")["location"], "team");
    for viewer in [&w.adam, &w.gus, &w.pia, &w.owner] {
        assert!(w.sees(viewer, "d1") && w.sees(viewer, "c1"), "the team's audience sees the page and its child pages");
        assert_eq!(w.got(viewer, before, "d1"), vec!["upsert"]);
        assert_eq!(w.got(viewer, before, "c1"), vec!["upsert"], "child pages reach the new audience too");
    }
    // The team's audience edits by default.
    w.one(&w.adam, "documents", "d1", "update", json!({"body": "Edited by Adam"})).unwrap();
    w.one(&w.gus, "documents", "c1", "update", json!({"body": "Guest edit"})).unwrap();

    // Back to private: everyone else's replica drops the page and its child.
    let before = w.seq();
    w.one(&w.mia, "documents", "d1", "update", json!({"team_id": null})).unwrap();
    assert_eq!(w.doc("d1")["location"], "personal");
    for viewer in [&w.adam, &w.gus, &w.pia, &w.owner] {
        assert!(!w.sees(viewer, "d1") && !w.sees(viewer, "c1"));
        assert_eq!(w.got(viewer, before, "d1"), vec!["delete"], "{viewer} drops the page");
        assert_eq!(w.got(viewer, before, "c1"), vec!["delete"], "{viewer} drops the child page");
    }
    assert!(w.sees(&w.mia, "d1") && w.sees(&w.mia, "c1"));

    // Into a project: the project's teams' audience.
    w.one(&w.owner, "projects", "p1", "create", json!({"name": "Sync", "team_ids": [w.tng]})).unwrap();
    w.one(&w.mia, "documents", "d1", "update", json!({"project_id": "p1"})).unwrap();
    assert_eq!(w.doc("d1")["location"], "project");
    assert!(w.sees(&w.adam, "d1") && w.sees(&w.gus, "c1"));

    // Workspace-wide: everyone but guests.
    w.one(&w.mia, "documents", "d1", "update", json!({"project_id": null, "workspace": true})).unwrap();
    assert_eq!(w.doc("d1")["location"], "workspace");
    assert!(w.sees(&w.pia, "d1") && w.sees(&w.adam, "c1"));
    assert!(!w.sees(&w.gus, "d1"), "guests never see workspace pages");

    // One place at a time, and only a place the mover can see.
    let e = w.one(&w.mia, "documents", "d1", "update", json!({"team_id": w.tng})).unwrap_err();
    assert!(e.contains("one place"), "{e}");
    let e = w.one(&w.mia, "documents", "d1", "update", json!({"workspace": false, "team_id": w.sec})).unwrap_err();
    assert!(e.contains("can't see") || e.contains("access"), "{e}");

    // A private team's page stays inside it; admins outside it do not see it.
    w.page(&w.pia, "s1", json!({"title": "Incident notes", "team_id": w.sec}));
    assert!(w.sees(&w.owner, "s1"), "SEC's members see it");
    for outsider in [&w.adam, &w.mia, &w.gus] {
        assert!(!w.sees(outsider, "s1"));
    }
    // A guest cannot place a page workspace-wide.
    let e = w.one(&w.gus, "documents", "g1", "create", json!({"title": "Guest page", "workspace": true})).unwrap_err();
    assert!(e.contains("can't see") || e.contains("guest"), "{e}");
}

#[test]
fn pages_attach_to_projects_initiatives_and_issues() {
    let w = world();
    w.one(&w.owner, "projects", "p1", "create", json!({"name": "Sync", "team_ids": [w.sec]})).unwrap();
    w.page(&w.owner, "pd", json!({"title": "Spec", "project_id": "p1"}));
    assert!(w.sees(&w.pia, "pd"));
    assert!(!w.sees(&w.mia, "pd"), "a private team's project keeps its pages inside");

    let (tng_issue, _) = (uuid::Uuid::new_v4().to_string(), ());
    w.one(&w.mia, "issues", &tng_issue, "create", json!({"team_id": w.tng, "title": "Bug"})).unwrap();
    w.page(&w.mia, "id1", json!({"title": "Investigation", "issue_id": tng_issue}));
    assert_eq!(w.doc("id1")["location"], "issue");
    assert!(w.sees(&w.gus, "id1") && w.sees(&w.adam, "id1"));

    // Initiatives: workspace-wide resources, never guests.
    w.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    w.one(&w.owner, "initiatives", "i1", "create", json!({"name": "Grow"})).unwrap();
    w.page(&w.mia, "in1", json!({"title": "Strategy", "initiative_id": "i1"}));
    assert_eq!(w.doc("in1")["location"], "initiative");
    assert!(w.sees(&w.pia, "in1"));
    assert!(!w.sees(&w.gus, "in1"));
}

// MARK: DOC-04 nested pages

#[test]
fn pages_nest_five_levels_and_move_or_detach_from_their_menu() {
    let w = world();
    w.page(&w.mia, "l1", json!({"title": "Level 1", "team_id": w.tng}));
    for (child, parent) in [("l2", "l1"), ("l3", "l2"), ("l4", "l3"), ("l5", "l4")] {
        w.page(&w.mia, child, json!({"title": child, "parent_id": parent}));
    }
    let e = w.one(&w.mia, "documents", "l6", "create", json!({"title": "Too deep", "parent_id": "l5"})).unwrap_err();
    assert!(e.contains("five levels"), "{e}");
    // A child cannot carry a place of its own: it lives where its top page lives.
    let e = w.one(&w.mia, "documents", "x", "create", json!({"title": "Both", "parent_id": "l1", "team_id": w.tng})).unwrap_err();
    assert!(e.contains("parent"), "{e}");

    // Re-parent: never under itself or its own sub-pages, and the moved subtree counts.
    let e = w.one(&w.mia, "documents", "l2", "update", json!({"parent_id": "l4"})).unwrap_err();
    assert!(e.contains("inside itself"), "{e}");
    let e = w.one(&w.mia, "documents", "l1", "update", json!({"parent_id": "l1"})).unwrap_err();
    assert!(e.contains("inside itself") || e.contains("own parent"), "{e}");
    w.page(&w.mia, "other", json!({"title": "Other", "team_id": w.tng}));
    w.page(&w.mia, "o2", json!({"title": "Other 2", "parent_id": "other"}));
    // l3 brings l4 and l5 (3 levels); under o2 (level 2) that makes 5: allowed.
    w.one(&w.mia, "documents", "l3", "update", json!({"parent_id": "o2"})).unwrap();
    assert_eq!(w.doc("l5")["parent_id"], "l4");
    // Under l5 (now level 5) nothing more fits.
    let e = w.one(&w.mia, "documents", "l2", "update", json!({"parent_id": "l5"})).unwrap_err();
    assert!(e.contains("five levels") || e.contains("inside itself"), "{e}");

    // Detach: the page becomes a top page where its old top page lives, keeping its sub-pages.
    w.one(&w.mia, "documents", "l3", "update", json!({"parent_id": null})).unwrap();
    let d = w.doc("l3");
    assert_eq!(d["parent_id"], Value::Null);
    assert_eq!(d["team_id"], w.tng.as_str());
    assert_eq!(d["location"], "team");
    assert!(w.sees(&w.adam, "l5"), "its sub-pages keep their audience");

    // A detached page of a private top page stays private.
    w.page(&w.pia, "p1", json!({"title": "Private"}));
    w.page(&w.pia, "p2", json!({"title": "Private child", "parent_id": "p1"}));
    w.one(&w.pia, "documents", "p2", "update", json!({"parent_id": null})).unwrap();
    assert_eq!(w.doc("p2")["location"], "personal");
    assert!(!w.sees(&w.owner, "p2"));

    // Deleting a page takes its sub-pages with it.
    w.one(&w.mia, "documents", "l3", "delete", json!({})).unwrap();
    assert!(w.doc("l4").is_null() && w.doc("l5").is_null());
}

// MARK: DOC-05 direct sharing

#[test]
fn sharing_gives_edit_or_view_and_guests_cannot_change_sharing_on_others_pages() {
    let w = world();
    w.page(&w.mia, "d1", json!({"title": "Draft", "body": "Hello"}));
    w.page(&w.mia, "c1", json!({"title": "Child", "parent_id": "d1"}));

    // View access: Pia reads the page and its sub-pages, comments, but cannot edit.
    let before = w.seq();
    w.one(&w.mia, "document_shares", "s1", "create", json!({"document_id": "d1", "user_id": w.pia, "access": "view"})).unwrap();
    assert!(w.sees(&w.pia, "d1") && w.sees(&w.pia, "c1"), "a share covers the page's sub-pages");
    assert_eq!(w.got(&w.pia, before, "d1"), vec!["upsert"]);
    assert!(w.ids(&w.pia, "document_shares").contains(&"s1".to_string()));
    assert!(!w.sees(&w.adam, "d1"), "only the person it was shared with");
    let e = w.one(&w.pia, "documents", "d1", "update", json!({"body": "Pia was here"})).unwrap_err();
    assert!(e.contains("view"), "{e}");
    let e = w.one(&w.pia, "documents", "c1", "update", json!({"body": "Pia was here"})).unwrap_err();
    assert!(e.contains("view"), "{e}");
    w.one(&w.pia, "comments", "k1", "create", json!({"document_id": "d1", "body": "Looks good"})).unwrap();
    let e = w.one(&w.pia, "document_shares", "s2", "create", json!({"document_id": "d1", "user_id": w.adam, "access": "view"})).unwrap_err();
    assert!(e.contains("edit"), "{e}");
    assert_eq!(w.kinds(&w.pia), vec!["document_share"]);

    // Edit access: now she can.
    w.one(&w.mia, "document_shares", "s1", "update", json!({"access": "edit"})).unwrap();
    w.one(&w.pia, "documents", "d1", "update", json!({"body": "Pia was here"})).unwrap();
    assert!(w.one(&w.mia, "document_shares", "bad", "create", json!({"document_id": "d1", "user_id": w.adam, "access": "admin"})).is_err());
    assert!(w.one(&w.mia, "document_shares", "dup", "create", json!({"document_id": "d1", "user_id": w.pia, "access": "view"})).is_err());

    // Guests: invited with edit access they edit, but never change sharing on others' pages.
    w.one(&w.mia, "document_shares", "s3", "create", json!({"document_id": "d1", "user_id": w.gus, "access": "edit"})).unwrap();
    assert!(w.sees(&w.gus, "d1"));
    w.one(&w.gus, "documents", "d1", "update", json!({"title": "Draft v2"})).unwrap();
    let e = w.one(&w.gus, "document_shares", "s4", "create", json!({"document_id": "d1", "user_id": w.adam, "access": "view"})).unwrap_err();
    assert!(e.contains("guest"), "{e}");
    let e = w.one(&w.gus, "document_shares", "s1", "update", json!({"access": "view"})).unwrap_err();
    assert!(e.contains("guest"), "{e}");
    let e = w.one(&w.gus, "document_shares", "s1", "delete", json!({})).unwrap_err();
    assert!(e.contains("guest"), "{e}");
    let e = w.one(&w.gus, "documents", "d1", "update", json!({"team_id": w.tng})).unwrap_err();
    assert!(e.contains("guest"), "{e}");
    // ...but they share their own pages.
    w.page(&w.gus, "g1", json!({"title": "Guest notes"}));
    w.one(&w.gus, "document_shares", "s5", "create", json!({"document_id": "g1", "user_id": w.mia, "access": "view"})).unwrap();
    assert!(w.sees(&w.mia, "g1"));

    // Removing a share takes the page away again.
    let before = w.seq();
    w.one(&w.mia, "document_shares", "s1", "delete", json!({})).unwrap();
    assert!(!w.sees(&w.pia, "d1") && !w.sees(&w.pia, "c1"));
    assert_eq!(w.got(&w.pia, before, "d1"), vec!["delete"]);
    assert_eq!(w.got(&w.pia, before, "c1"), vec!["delete"]);
    assert!(!w.ids(&w.pia, "comments").contains(&"k1".to_string()), "comments on it go too");
    // Anyone may leave a page shared with them.
    w.one(&w.gus, "document_shares", "s3", "delete", json!({})).unwrap();
    assert!(!w.sees(&w.gus, "d1"));
}

// MARK: DOC-12 subscriptions

#[test]
fn followers_hear_about_comments_and_big_edits() {
    let w = world();
    w.page(&w.mia, "d1", json!({"title": "Design doc", "team_id": w.tng, "body": "Intro"}));
    let subs = |u: &str| w.ids(u, "document_subscriptions");
    assert_eq!(subs(&w.mia).len(), 1, "the creator follows the page");
    // Adam adds Pia as a follower; Gus follows himself.
    w.one(&w.adam, "document_subscriptions", "f1", "create", json!({"document_id": "d1", "user_id": w.pia})).unwrap();
    w.one(&w.gus, "document_subscriptions", "f2", "create", json!({"document_id": "d1"})).unwrap();
    assert!(w.one(&w.gus, "document_subscriptions", "f3", "create", json!({"document_id": "d1"})).is_err(), "once each");
    // Nobody follows a page they cannot see.
    w.page(&w.mia, "priv", json!({"title": "Private"}));
    let e = w.one(&w.mia, "document_subscriptions", "f4", "create", json!({"document_id": "priv", "user_id": w.adam})).unwrap_err();
    assert!(e.contains("cannot see"), "{e}");

    // A comment reaches followers (not its author).
    w.one(&w.adam, "comments", "k1", "create", json!({"document_id": "d1", "body": "Question"})).unwrap();
    assert_eq!(w.kinds(&w.mia), vec!["document_comment"]);
    assert_eq!(w.kinds(&w.pia), vec!["document_comment"]);
    assert_eq!(w.kinds(&w.gus), vec!["document_comment"]);
    assert!(w.kinds(&w.adam).is_empty());

    // A small edit is quiet; a big one tells followers, once per editor while unread.
    w.one(&w.adam, "documents", "d1", "update", json!({"body": "Intro, fixed typo"})).unwrap();
    assert_eq!(w.kinds(&w.mia), vec!["document_comment"]);
    let big = "A long new section. ".repeat(20);
    w.one(&w.adam, "documents", "d1", "update", json!({"body": format!("Intro\n\n{big}")})).unwrap();
    w.one(&w.adam, "documents", "d1", "update", json!({"body": format!("Intro\n\n{big}\n\n{big}")})).unwrap();
    assert_eq!(w.kinds(&w.mia), vec!["document_comment", "document_edit"]);
    assert_eq!(w.kinds(&w.pia), vec!["document_comment", "document_edit"]);

    // A mention in the page reaches that person.
    w.one(&w.adam, "documents", "d1", "update", json!({"body": format!("Ping [@Olga](tangent://user/{})", w.owner)})).unwrap();
    assert!(w.kinds(&w.owner).contains(&"document_mention".to_string()));

    // Unfollow stops it.
    let mine = subs(&w.pia).into_iter().find(|s| s == "f1").unwrap();
    w.one(&w.pia, "document_subscriptions", &mine, "delete", json!({})).unwrap();
    w.one(&w.adam, "comments", "k2", "create", json!({"document_id": "d1", "body": "Another"})).unwrap();
    assert_eq!(w.kinds(&w.pia).iter().filter(|k| *k == "document_comment").count(), 1);
}

// MARK: DOC-13 inline comments

#[test]
fn inline_comments_quote_the_page_reply_and_resolve() {
    let w = world();
    w.page(&w.mia, "d1", json!({"title": "RFC", "team_id": w.tng, "body": "We ship on Friday. Rollback plan below."}));
    let e = w.one(&w.adam, "comments", "k0", "create", json!({"document_id": "d1", "body": "?", "anchor_quote": "Tuesday"})).unwrap_err();
    assert!(e.contains("not in"), "{e}");
    w.one(&w.adam, "comments", "k1", "create", json!({"document_id": "d1", "body": "Which Friday?", "anchor_quote": "ship on Friday", "anchor_offset": 3})).unwrap();
    w.one(&w.mia, "comments", "r1", "create", json!({"document_id": "d1", "parent_id": "k1", "body": "The 12th"})).unwrap();
    let e = w.one(&w.mia, "comments", "r2", "create", json!({"document_id": "d1", "parent_id": "k1", "body": "x", "anchor_quote": "Rollback"})).unwrap_err();
    assert!(e.contains("first comment"), "{e}");
    assert!(w.kinds(&w.adam).contains(&"document_comment".to_string()), "the thread's author hears about the reply");
    w.one(&w.gus, "comments", "k1", "update", json!({"resolved_at": "now", "resolving_comment_id": "r1"})).unwrap();
    let b = w.store.bootstrap().unwrap();
    let k1 = b["entities"]["comments"].as_array().unwrap().iter().find(|c| c["id"] == "k1").unwrap().clone();
    assert_eq!(k1["resolved_by"], w.gus.as_str());
    assert_eq!(k1["anchor_quote"], "ship on Friday");
    // Reopen.
    w.one(&w.mia, "comments", "k1", "update", json!({"resolved_at": null})).unwrap();
    // People who cannot see the page never see its comments.
    w.page(&w.pia, "p", json!({"title": "Private", "body": "secret"}));
    w.one(&w.pia, "comments", "pk", "create", json!({"document_id": "p", "body": "note to self", "anchor_quote": "secret"})).unwrap();
    for outsider in [&w.owner, &w.adam, &w.mia] {
        assert!(!w.ids(outsider, "comments").contains(&"pk".to_string()));
        assert!(w.got(outsider, 0, "pk").is_empty());
    }
    let e = w.one(&w.mia, "comments", "pk2", "create", json!({"document_id": "p", "body": "peek"})).unwrap_err();
    assert!(e.contains("access") || e.contains("exist"), "{e}");
}

// MARK: INIT-11 initiative resources, PROJ-12 project documents

#[test]
fn initiatives_and_projects_hold_links_and_pages() {
    let w = world();
    w.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    w.one(&w.owner, "initiatives", "i1", "create", json!({"name": "Grow", "description": "Double weekly users"})).unwrap();
    w.one(&w.mia, "project_links", "l1", "create", json!({"initiative_id": "i1", "url": "https://example.com/okr", "label": "OKRs"})).unwrap();
    assert!(w.ids(&w.pia, "project_links").contains(&"l1".to_string()));
    assert!(!w.ids(&w.gus, "project_links").contains(&"l1".to_string()), "guests never see initiatives' resources");
    let e = w.one(&w.mia, "project_links", "l2", "create", json!({"url": "https://example.com"})).unwrap_err();
    assert!(e.contains("exactly one"), "{e}");
    let e = w.one(&w.mia, "project_links", "l1", "update", json!({"project_id": "p"})).unwrap_err();
    assert!(e.contains("cannot move"), "{e}");
    // Deleting the initiative removes its links; its pages fall back to private.
    w.page(&w.mia, "ip", json!({"title": "Plan", "initiative_id": "i1"}));
    w.one(&w.owner, "initiatives", "i1", "update", json!({"deleted_at":"now"})).unwrap();
    w.one(&w.owner, "initiatives", "i1", "delete", json!({})).unwrap();
    assert!(!w.ids(&w.mia, "project_links").contains(&"l1".to_string()));
    assert_eq!(w.doc("ip")["location"], "personal");
    assert!(!w.sees(&w.pia, "ip"));

    // A project's links keep working.
    w.one(&w.owner, "projects", "p1", "create", json!({"name": "Sync", "team_ids": [w.tng]})).unwrap();
    w.one(&w.mia, "project_links", "pl", "create", json!({"project_id": "p1", "url": "https://example.com/spec"})).unwrap();
    assert!(w.ids(&w.gus, "project_links").contains(&"pl".to_string()));
    w.page(&w.mia, "pd", json!({"title": "Spec", "project_id": "p1", "body": "See [Plan](tangent://document/ip)"}));
    assert!(w.sees(&w.gus, "pd"));
}

/// Databases from before initiative resources: project links survive the rebuild that lets a link
/// belong to an initiative.
#[test]
fn project_links_from_older_databases_survive_the_upgrade() {
    let dir = std::env::temp_dir().join(format!("tangent-doc-upgrade-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.db");
    {
        let store = Store::open(path.to_str().unwrap()).unwrap();
        let admin = store.create_user("Admin", Some("a@example.com"), "#111").unwrap();
        auth::set_role(&store, &admin, "owner").unwrap();
        let (tng, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
        store.mutate(&admin, None, &[m("projects", "p1", "create", json!({"name": "Sync", "team_ids": [tng]}))]).unwrap();
        store.mutate(&admin, None, &[m("project_links", "l1", "create", json!({"project_id": "p1", "url": "https://example.com"}))]).unwrap();
        // Put the old shape back: project_id NOT NULL and no initiative_id.
        store.with_conn(|c| {
            c.execute_batch(
                "PRAGMA foreign_keys = OFF;
                 CREATE TABLE pl_old (id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE, label TEXT NOT NULL, url TEXT NOT NULL, sort_order REAL NOT NULL DEFAULT 0, created_at TEXT NOT NULL);
                 INSERT INTO pl_old SELECT id, project_id, label, url, sort_order, created_at FROM project_links;
                 DROP TABLE project_links; ALTER TABLE pl_old RENAME TO project_links;
                 PRAGMA foreign_keys = ON;",
            )
        })
        .unwrap();
    }
    let store = Store::open(path.to_str().unwrap()).unwrap();
    let b = store.bootstrap().unwrap();
    let links = b["entities"]["project_links"].as_array().unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["project_id"], "p1");
    assert_eq!(links[0]["initiative_id"], Value::Null);
    let _ = std::fs::remove_dir_all(&dir);
}

// MARK: pages follow their host (wave 7 defects)

/// Pages on an issue follow it to another team: the new team's people get the page, its sub-page
/// and its comment; people who lose it get per-person deletes, and their alerts about it go too.
#[test]
fn issue_pages_follow_the_issue_to_another_team() {
    let w = world();
    let issue = uuid::Uuid::new_v4().to_string();
    w.one(&w.owner, "issues", &issue, "create", json!({"team_id": w.sec, "title": "Bug"})).unwrap();
    w.page(&w.owner, "d1", json!({"title": "Investigation", "issue_id": issue}));
    w.page(&w.owner, "c1", json!({"title": "Logs", "parent_id": "d1"}));
    w.one(&w.owner, "comments", "k1", "create", json!({"document_id": "d1", "body": "Found it"})).unwrap();
    assert!(w.sees(&w.pia, "d1"));
    assert!(!w.sees(&w.mia, "d1"));

    // Out of the private team SEC into TNG: TNG's people gain the page, its sub-page and comment.
    let before = w.seq();
    w.one(&w.owner, "issues", &issue, "update", json!({"team_id": w.tng})).unwrap();
    for viewer in [&w.mia, &w.adam, &w.gus] {
        assert!(w.sees(viewer, "d1") && w.sees(viewer, "c1"));
        for id in ["d1", "c1", "k1"] {
            assert_eq!(w.got(viewer, before, id), vec!["upsert"], "{viewer}'s replica receives {id}");
        }
    }
    w.one(&w.owner, "documents", "d1", "update", json!({"body": format!("cc [@Mia](tangent://user/{})", w.mia)})).unwrap();
    assert_eq!(w.kinds(&w.mia), vec!["document_mention"]);
    let alert = w.ids(&w.mia, "notifications")[0].clone();

    // Back into SEC: TNG's people lose it, by per-person deletes, children first.
    let before = w.seq();
    w.one(&w.owner, "issues", &issue, "update", json!({"team_id": w.sec})).unwrap();
    for viewer in [&w.mia, &w.adam, &w.gus] {
        assert!(!w.sees(viewer, "d1"));
        for id in ["d1", "c1", "k1"] {
            assert_eq!(w.got(viewer, before, id), vec!["delete"], "{viewer} drops {id}");
        }
    }
    assert!(w.sees(&w.pia, "d1"));
    // Mia's alert about the page is gone, from the server and from her replica.
    assert!(w.kinds(&w.mia).is_empty(), "the alert is deleted");
    assert_eq!(w.got(&w.mia, before, &alert), vec!["delete"]);
    let n: i64 = w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM notifications WHERE id = ?1", [&alert], |r| r.get(0))).unwrap();
    assert_eq!(n, 0);
}

/// Pages on a project follow its teams: adding a team sends them to its people, removing it sends
/// those people deletes.
#[test]
fn project_pages_follow_the_projects_teams() {
    let w = world();
    w.one(&w.owner, "projects", "p1", "create", json!({"name": "Sync", "team_ids": [w.sec]})).unwrap();
    w.page(&w.owner, "d1", json!({"title": "Spec", "project_id": "p1"}));
    w.page(&w.owner, "c1", json!({"title": "Appendix", "parent_id": "d1"}));
    w.one(&w.owner, "comments", "k1", "create", json!({"document_id": "d1", "body": "Draft"})).unwrap();
    assert!(!w.sees(&w.mia, "d1"));

    let before = w.seq();
    w.one(&w.owner, "projects", "p1", "update", json!({"team_ids": [w.sec, w.tng]})).unwrap();
    for id in ["d1", "c1", "k1"] {
        assert_eq!(w.got(&w.mia, before, id), vec!["upsert"], "Mia's replica receives {id}");
    }
    assert!(w.sees(&w.mia, "d1") && w.sees(&w.gus, "c1"));

    let before = w.seq();
    w.one(&w.owner, "projects", "p1", "update", json!({"team_ids": [w.sec]})).unwrap();
    for id in ["d1", "c1", "k1"] {
        assert_eq!(w.got(&w.mia, before, id), vec!["delete"], "Mia drops {id}");
    }
    assert!(!w.sees(&w.mia, "d1"));
    assert!(w.sees(&w.pia, "d1"), "SEC keeps it");

    // An issue from another team joining the project brings that team in, and its pages with it.
    let issue = uuid::Uuid::new_v4().to_string();
    let before = w.seq();
    w.one(&w.owner, "issues", &issue, "create", json!({"team_id": w.tng, "title": "Task", "project_id": "p1"})).unwrap();
    assert_eq!(w.got(&w.mia, before, "d1"), vec!["upsert"]);
}

/// Someone who loses a page loses their alerts about it (a share removed here), so nothing stale
/// lingers in their inbox.
#[test]
fn alerts_about_a_page_go_when_someone_loses_it() {
    let w = world();
    w.page(&w.owner, "d1", json!({"title": "Plan"}));
    w.one(&w.owner, "document_shares", "s1", "create", json!({"document_id": "d1", "user_id": w.mia, "access": "view"})).unwrap();
    w.one(&w.owner, "comments", "k1", "create", json!({"document_id": "d1", "body": format!("[@Mia](tangent://user/{})", w.mia)})).unwrap();
    assert_eq!(w.kinds(&w.mia), vec!["document_mention", "document_share"]);
    let alerts = w.ids(&w.mia, "notifications");
    let before = w.seq();
    w.one(&w.owner, "document_shares", "s1", "delete", json!({})).unwrap();
    assert!(w.kinds(&w.mia).is_empty());
    for a in &alerts {
        assert_eq!(w.got(&w.mia, before, a), vec!["delete"], "Mia's replica drops alert {a}");
    }
    // Deleting the issue a page lives on makes the page private: its audience drops it.
    let issue = uuid::Uuid::new_v4().to_string();
    w.one(&w.owner, "issues", &issue, "create", json!({"team_id": w.tng, "title": "Bug"})).unwrap();
    w.page(&w.owner, "d2", json!({"title": "Notes", "issue_id": issue}));
    assert!(w.sees(&w.mia, "d2"));
    let before = w.seq();
    w.one(&w.owner, "issues", &issue, "delete", json!({})).unwrap();
    assert_eq!(w.got(&w.mia, before, "d2"), vec!["delete"]);
}

#[test]
fn team_trash_is_private_and_restores_a_tree_once() {
    use tangent_server::documents::{deleted_pages, restore_pages};
    let w = world();
    w.page(&w.owner, "plan", json!({"title":"Release","team_id":w.sec,"body":"Team plan"}));
    w.page(&w.pia, "steps", json!({"title":"Steps","parent_id":"plan","body":"Ship it"}));
    w.one(&w.owner, "documents", "plan", "delete", json!({})).unwrap();
    assert!(!w.sees(&w.pia, "steps"));
    let pages = deleted_pages(&w.store, &w.pia, &w.sec).unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0]["page_count"], 2);
    assert!(!pages[0].to_string().contains("Team plan"));
    let ticket = pages[0]["id"].as_str().unwrap();
    assert!(deleted_pages(&w.store, &w.adam, &w.sec).unwrap().is_empty());
    assert_eq!(restore_pages(&w.store, &w.adam, &w.sec, ticket).unwrap(), None);
    assert_eq!(restore_pages(&w.store, &w.pia, &w.tng, ticket).unwrap(), None);
    assert_eq!(restore_pages(&w.store, &w.pia, &w.sec, ticket).unwrap().as_deref(), Some("plan"));
    assert_eq!(restore_pages(&w.store, &w.pia, &w.sec, ticket).unwrap(), None);
    assert_eq!(w.doc("steps")["parent_id"], "plan");
    assert_eq!(w.doc("steps")["body"], "Ship it");
    assert_eq!(w.doc("plan")["body"], "Team plan");
    assert!(!w.sees(&w.adam, "steps"));
}

#[test]
fn deleted_subpages_never_follow_a_moved_parent_and_expire_at_thirty_days() {
    use tangent_server::documents::{deleted_pages, restore_pages};
    use tangent_server::time::DAY_MS;
    let w = world();
    let now = w.store.now_ms();
    w.store.set_now(Some(now));
    w.page(&w.owner, "plan", json!({"title":"Release","team_id":w.sec}));
    w.page(&w.owner, "steps", json!({"title":"Steps","parent_id":"plan"}));
    w.one(&w.owner, "documents", "steps", "delete", json!({})).unwrap();
    let trash = || deleted_pages(&w.store, &w.owner, &w.sec).unwrap();
    let saved = trash();
    w.one(&w.owner, "documents", "plan", "update", json!({"team_id":w.tng})).unwrap();
    restore_pages(&w.store, &w.owner, &w.sec, saved[0]["id"].as_str().unwrap()).unwrap().unwrap();
    assert!(w.doc("steps")["parent_id"].is_null());
    assert_eq!(w.doc("steps")["team_id"], w.sec);
    w.one(&w.owner, "documents", "steps", "delete", json!({})).unwrap();
    w.store.set_now(Some(now + 30 * DAY_MS - 1));
    let saved = trash();
    let ticket = saved[0]["id"].as_str().unwrap();
    w.store.set_now(Some(now + 30 * DAY_MS));
    assert!(trash().is_empty());
    assert_eq!(restore_pages(&w.store, &w.owner, &w.sec, ticket).unwrap(), None);
    w.store.tick().unwrap();
    assert_eq!(w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM document_trash", [], |r| r.get::<_, i64>(0))).unwrap(), 0);
}

#[test]
fn conflicting_child_rolls_back_the_whole_restore_and_preserves_the_ticket() {
    use tangent_server::documents::{deleted_pages, restore_pages};
    let w = world();
    w.page(&w.owner, "root", json!({"title":"Release","team_id":w.sec}));
    w.page(&w.owner, "child", json!({"title":"Original","parent_id":"root"}));
    w.one(&w.owner, "documents", "root", "delete", json!({})).unwrap();
    let pages = deleted_pages(&w.store, &w.owner, &w.sec).unwrap();
    let ticket = pages[0]["id"].as_str().unwrap();
    w.page(&w.mia, "child", json!({"title":"Unrelated private page"}));
    assert!(restore_pages(&w.store, &w.owner, &w.sec, ticket).is_err());
    assert!(!w.sees(&w.owner, "root"));
    assert_eq!(deleted_pages(&w.store, &w.owner, &w.sec).unwrap(), pages);
    assert!(!w.sees(&w.owner, "child"));
    w.one(&w.mia, "documents", "child", "delete", json!({})).unwrap();
    assert!(deleted_pages(&w.store, &w.mia, &w.tng).unwrap().is_empty());
    assert_eq!(restore_pages(&w.store, &w.owner, &w.sec, ticket).unwrap().as_deref(), Some("root"));
    assert_eq!(w.doc("child")["title"], "Original");
}
