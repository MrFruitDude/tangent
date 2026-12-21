//! Sub-initiatives with several parents (INIT-20, INIT-21), initiative labels and groups
//! (INIT-07), who sees initiatives (INIT-13, INIT-17), changes carried by a new update (INIT-24)
//! and project views as tabs on an initiative (INIT-14). See `server/src/initiative_tree.rs`.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::{Mutation, Op};
use tangent_server::time::{DAY_MS, days_from_civil};
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const HOUR: i64 = 3_600_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn t0() -> i64 {
    days_from_civil(2027, 1, 4) * DAY_MS + 10 * HOUR
}

/// Olga the owner, Adam an admin, Mia a member of TNG, Gus a guest of TNG, Pia a member of the
/// private team SEC.
struct W {
    store: Arc<Store>,
    router: Router,
    owner: String,
    adam: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
}

fn world() -> W {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(t0()));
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
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &adam, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    W { store, router, owner, adam, mia, gus, pia, tng, sec, tok }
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

    fn ids(&self, viewer: &str, entity: &str) -> Vec<String> {
        let mut v: Vec<String> = self.rows(Some(viewer), entity).into_iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    }

    /// (child, parent) pairs of `initiative_parents`, sorted.
    fn edges(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = self
            .rows(None, "initiative_parents")
            .into_iter()
            .map(|r| (r["initiative_id"].as_str().unwrap().to_string(), r["parent_id"].as_str().unwrap().to_string()))
            .collect();
        v.sort();
        v
    }

    async fn http(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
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

    async fn enable(&self) {
        let (s, j) = self.http(&self.adam, "PUT", "/api/workspace/initiatives", Some(json!({"enabled": true}))).await;
        assert_eq!(s, StatusCode::OK, "{j}");
    }

    fn link(&self, actor: &str, child: &str, parent: &str) -> Result<Vec<Op>, String> {
        self.one(actor, "initiative_parents", &format!("{child}>{parent}"), "create", json!({"initiative_id": child, "parent_id": parent}))
    }
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

// MARK: INIT-20 / INIT-21 nesting

#[tokio::test]
async fn initiatives_nest_under_several_parents_five_levels_deep_without_loops() {
    let w = world();
    w.enable().await;
    for id in ["a", "b", "c", "d", "e", "f", "x", "y"] {
        w.one(&w.mia, "initiatives", id, "create", json!({"name": format!("Goal {id}")})).unwrap();
    }
    // A chain of five levels: a > b > c > d > e.
    for (child, parent) in [("b", "a"), ("c", "b"), ("d", "c"), ("e", "d")] {
        w.link(&w.mia, child, parent).unwrap();
    }
    // The first parent is mirrored in `parent_id`.
    assert_eq!(w.row("initiatives", "e")["parent_id"], "d");
    // A sixth level is refused, whichever way it is attached.
    let deep = w.link(&w.mia, "f", "e").unwrap_err();
    assert!(deep.contains("5 levels"), "{deep}");
    w.link(&w.mia, "a", "x").unwrap_err();
    let up = w.one(&w.mia, "initiatives", "a", "update", json!({"parent_id": "x"})).unwrap_err();
    assert!(up.contains("5 levels"), "{up}");
    // No loops: not itself, not one of its own descendants.
    assert!(w.link(&w.mia, "a", "a").unwrap_err().contains("own parent"));
    assert!(w.link(&w.mia, "a", "d").unwrap_err().contains("inside itself"));
    assert!(w.one(&w.mia, "initiatives", "b", "update", json!({"parent_id": "e"})).unwrap_err().contains("inside itself"));
    // Several parents: c also sits under x. The mirror stays on the first one.
    w.link(&w.mia, "c", "x").unwrap();
    assert_eq!(w.row("initiatives", "c")["parent_id"], "b");
    assert!(w.link(&w.mia, "c", "x").unwrap_err().contains("already"), "one link per pair");
    // A second parent counts for depth too: y > x > c > d > e is five levels, so nothing more
    // may go above y.
    w.link(&w.mia, "x", "y").unwrap();
    assert!(w.link(&w.mia, "y", "f").unwrap_err().contains("5 levels"));
    // Writing `parent_id` replaces only the first parent; the extra link stays.
    w.one(&w.mia, "initiatives", "c", "update", json!({"parent_id": "a"})).unwrap();
    assert_eq!(w.edges(), vec![pair("b", "a"), pair("c", "a"), pair("c", "x"), pair("d", "c"), pair("e", "d"), pair("x", "y")]);
    assert_eq!(w.row("initiatives", "c")["parent_id"], "a");
    // Removing the link behind the mirror moves the mirror to the remaining parent.
    let link_id = w.rows(None, "initiative_parents").into_iter().find(|r| r["initiative_id"] == "c" && r["parent_id"] == "a").unwrap()["id"].as_str().unwrap().to_string();
    w.one(&w.mia, "initiative_parents", &link_id, "delete", json!({})).unwrap();
    assert_eq!(w.row("initiatives", "c")["parent_id"], "x");
    // Clearing `parent_id` removes the first parent's link only.
    w.one(&w.mia, "initiatives", "c", "update", json!({"parent_id": null})).unwrap();
    assert!(w.rows(None, "initiative_parents").iter().all(|r| r["initiative_id"] != "c"));
    // Creating an initiative with a parent makes the link.
    w.one(&w.mia, "initiatives", "g", "create", json!({"name": "Goal g", "parent_id": "a"})).unwrap();
    assert!(w.edges().contains(&pair("g", "a")));
    // A link cannot move; deleting a parent removes its links and moves the mirror.
    w.link(&w.mia, "g", "y").unwrap();
    assert!(w.one(&w.mia, "initiative_parents", "g>y", "update", json!({"parent_id": "x"})).unwrap_err().contains("cannot move"));
    w.one(&w.mia, "initiatives", "a", "update", json!({"deleted_at":"now"})).unwrap();
    w.one(&w.mia, "initiatives", "a", "delete", json!({})).unwrap();
    assert!(w.edges().iter().all(|(c, p)| c != "a" && p != "a"));
    assert_eq!(w.row("initiatives", "g")["parent_id"], "y");
    assert!(w.row("initiatives", "b")["parent_id"].is_null());
    // Guests never see links.
    assert!(w.rows(Some(&w.gus), "initiative_parents").is_empty());
    assert!(!w.rows(Some(&w.mia), "initiative_parents").is_empty());
}

// MARK: INIT-13 / INIT-17 who sees initiatives

#[tokio::test]
async fn guests_never_see_initiatives_and_private_projects_stay_hidden_inside_them() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow"})).unwrap();
    w.one(&w.mia, "initiatives", "j", "create", json!({"name": "Child", "parent_id": "i"})).unwrap();
    w.one(&w.mia, "initiative_updates", "u", "create", json!({"initiative_id": "i", "body": "Going well."})).unwrap();
    w.one(&w.mia, "comments", "c", "create", json!({"initiative_id": "i", "body": "Who owns the plan?"})).unwrap();
    w.one(&w.mia, "projects", "p", "create", json!({"name": "Open P", "team_ids": [w.tng]})).unwrap();
    w.one(&w.pia, "projects", "s", "create", json!({"name": "Secret P", "team_ids": [w.sec]})).unwrap();
    w.one(&w.mia, "initiative_projects", "l1", "create", json!({"initiative_id": "i", "project_id": "p"})).unwrap();
    w.one(&w.pia, "initiative_projects", "l2", "create", json!({"initiative_id": "i", "project_id": "s"})).unwrap();
    // The guest sees none of it, and cannot write any of it.
    for e in ["initiatives", "initiative_updates", "initiative_parents", "initiative_projects"] {
        assert!(w.rows(Some(&w.gus), e).is_empty(), "{e}");
    }
    assert!(w.rows(Some(&w.gus), "comments").iter().all(|c| c["initiative_id"].is_null()));
    assert!(w.one(&w.gus, "initiatives", "g", "create", json!({"name": "Guest goal"})).is_err());
    assert!(w.link(&w.gus, "j", "i").is_err());
    assert!(w.one(&w.gus, "initiative_labels", "gl", "create", json!({"name": "Guest label"})).is_err());
    // Members see the initiative, but a private team's project stays hidden inside it.
    assert_eq!(w.ids(&w.mia, "initiatives"), vec!["i".to_string(), "j".to_string()]);
    let projects_of = |u: &str| -> Vec<String> {
        let mut v: Vec<String> = w.rows(Some(u), "initiative_projects").into_iter().map(|r| r["project_id"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    };
    assert_eq!(projects_of(&w.mia), vec!["p".to_string()]);
    assert_eq!(projects_of(&w.pia), vec!["p".to_string(), "s".to_string()]);
    let (s, _) = w.http(&w.gus, "GET", "/api/initiatives/i/activity", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_initiative_led_by_a_private_team_is_hidden_from_outsiders() {
    let w = world();
    w.enable().await;
    w.one(&w.pia, "initiatives", "t", "create", json!({"name": "Secret plan", "lead_team_id": w.sec})).unwrap();
    w.one(&w.pia, "initiative_updates", "tu", "create", json!({"initiative_id": "t", "body": "Quiet progress."})).unwrap();
    w.one(&w.mia, "initiatives", "o", "create", json!({"name": "Open plan", "lead_team_id": w.tng})).unwrap();
    assert_eq!(w.ids(&w.pia, "initiatives"), vec!["o".to_string(), "t".to_string()]);
    assert_eq!(w.ids(&w.mia, "initiatives"), vec!["o".to_string()], "outsiders don't see a private team's initiative");
    assert!(w.rows(Some(&w.mia), "initiative_updates").iter().all(|u| u["initiative_id"] != "t"), "nor its updates");
    // Like a private team's issues, admins outside the team don't see it either.
    assert_eq!(w.ids(&w.adam, "initiatives"), vec!["o".to_string()]);
    // Handing it to a public team shows it; handing an open one to the private team hides it,
    // and outsiders' replicas are told to drop it.
    w.one(&w.pia, "initiatives", "t", "update", json!({"lead_team_id": w.tng})).unwrap();
    assert!(w.ids(&w.mia, "initiatives").contains(&"t".to_string()));
    let ops = w.one(&w.pia, "initiatives", "o", "update", json!({"lead_team_id": w.sec})).unwrap();
    assert!(!w.ids(&w.mia, "initiatives").contains(&"o".to_string()));
    assert!(ops.iter().any(|op| op.entity == "initiatives" && op.id == "o" && op.kind == "delete" && op.audience.as_deref() == Some(w.mia.as_str())), "{ops:?}");
    // The team sidebar's list is the initiatives a team leads (the apps filter on lead_team_id).
    let led: Vec<String> = w.rows(Some(&w.pia), "initiatives").into_iter().filter(|r| r["lead_team_id"] == json!(w.sec)).map(|r| r["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(led, vec!["o".to_string()]);
}

// MARK: INIT-07 labels

#[tokio::test]
async fn initiative_labels_use_groups_with_single_or_multi_choice() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "initiative_labels", "okr", "create", json!({"name": "  OKR  ", "color": "#5E6AD2"})).unwrap();
    assert_eq!(w.row("initiative_labels", "okr")["name"], "OKR");
    assert!(w.one(&w.mia, "initiative_labels", "okr2", "create", json!({"name": "okr"})).unwrap_err().contains("already exists"));
    // A single-choice group (new groups are single-choice unless they say otherwise) and a
    // multi-choice one.
    w.one(&w.mia, "initiative_labels", "half", "create", json!({"name": "Half", "is_group": true})).unwrap();
    assert_eq!(w.row("initiative_labels", "half")["exclusive"], true);
    w.one(&w.mia, "initiative_labels", "h1", "create", json!({"name": "H1", "parent_id": "half"})).unwrap();
    w.one(&w.mia, "initiative_labels", "h2", "create", json!({"name": "H2", "parent_id": "half"})).unwrap();
    w.one(&w.mia, "initiative_labels", "area", "create", json!({"name": "Area", "is_group": true, "exclusive": false})).unwrap();
    w.one(&w.mia, "initiative_labels", "a1", "create", json!({"name": "Growth", "parent_id": "area"})).unwrap();
    w.one(&w.mia, "initiative_labels", "a2", "create", json!({"name": "Platform", "parent_id": "area"})).unwrap();
    assert!(w.one(&w.mia, "initiative_labels", "n", "create", json!({"name": "Nested", "is_group": true, "parent_id": "area"})).unwrap_err().contains("cannot be nested"));
    assert!(w.one(&w.mia, "initiative_labels", "n", "create", json!({"name": "Under a label", "parent_id": "okr"})).unwrap_err().contains("not a label group"));
    assert!(w.one(&w.mia, "initiative_labels", "n", "create", json!({"name": "Solo", "exclusive": true})).unwrap_err().contains("only a label group"));

    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow", "label_ids": ["okr", "h1", "a1", "a2"]})).unwrap();
    assert_eq!(w.row("initiatives", "i")["label_ids"], json!(["okr", "h1", "a1", "a2"]));
    let two = w.one(&w.mia, "initiatives", "i", "update", json!({"label_ids": ["h1", "h2"]})).unwrap_err();
    assert!(two.contains("one label per initiative"), "{two}");
    assert!(w.one(&w.mia, "initiatives", "i", "update", json!({"label_ids": ["area"]})).unwrap_err().contains("label group"));
    assert!(w.one(&w.mia, "initiatives", "i", "update", json!({"label_ids": ["ghost"]})).unwrap_err().contains("does not exist"));
    // Turning the multi-choice group single-choice is refused while an initiative has two of it.
    assert!(w.one(&w.mia, "initiative_labels", "area", "update", json!({"exclusive": true})).unwrap_err().contains("more than one label"));
    // Deleting a label takes it off initiatives; deleting a group leaves its labels ungrouped.
    w.one(&w.mia, "initiative_labels", "okr", "delete", json!({})).unwrap();
    assert_eq!(w.row("initiatives", "i")["label_ids"], json!(["h1", "a1", "a2"]));
    w.one(&w.mia, "initiative_labels", "half", "delete", json!({})).unwrap();
    assert!(w.row("initiative_labels", "h1")["parent_id"].is_null());
    // Guests see none of them.
    assert!(w.rows(Some(&w.gus), "initiative_labels").is_empty());
}

// MARK: INIT-24 changes since the last update

#[tokio::test]
async fn a_new_update_carries_owner_target_and_status_changes_since_the_last_one() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow", "status": "planned", "target_date": "2027-03-31"})).unwrap();
    w.one(&w.mia, "initiative_updates", "u1", "create", json!({"initiative_id": "i", "body": "Kickoff."})).unwrap();
    assert_eq!(w.row("initiative_updates", "u1")["changes"], json!([]), "the first update has nothing to compare with");
    w.store.set_now(Some(t0() + DAY_MS));
    w.one(&w.mia, "initiatives", "i", "update", json!({"status": "active"})).unwrap();
    w.one(&w.mia, "initiatives", "i", "update", json!({"target_date": "2027-06-30"})).unwrap();
    // A change undone before the next update is not news.
    w.one(&w.mia, "initiatives", "i", "update", json!({"priority": 2})).unwrap();
    w.one(&w.mia, "initiatives", "i", "update", json!({"owner_id": w.adam})).unwrap();
    w.one(&w.mia, "initiatives", "i", "update", json!({"owner_id": w.mia})).unwrap();
    w.store.set_now(Some(t0() + 2 * DAY_MS));
    w.one(&w.mia, "initiative_updates", "u2", "create", json!({"initiative_id": "i", "body": "Moving."})).unwrap();
    assert_eq!(
        w.row("initiative_updates", "u2")["changes"],
        json!([
            {"field": "status", "from": "planned", "to": "active"},
            {"field": "target_date", "from": "2027-03-31", "to": "2027-06-30"},
        ])
    );
    w.store.set_now(Some(t0() + 3 * DAY_MS));
    w.one(&w.mia, "initiatives", "i", "update", json!({"owner_id": w.adam})).unwrap();
    w.one(&w.adam, "initiative_updates", "u3", "create", json!({"initiative_id": "i", "body": "Handover."})).unwrap();
    assert_eq!(w.row("initiative_updates", "u3")["changes"], json!([{"field": "owner_id", "from": w.mia, "to": w.adam}]));
    // The server owns the list.
    assert!(w.one(&w.adam, "initiative_updates", "u3", "update", json!({"changes": []})).unwrap_err().contains("read-only"));
}

// MARK: INIT-14 views as tabs on an initiative

#[tokio::test]
async fn project_views_are_shared_tabs_on_an_initiative() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "initiatives", "i", "create", json!({"name": "Grow"})).unwrap();
    let filters = json!({"match": "all", "conditions": [{"field": "health", "op": "in", "values": ["at_risk"]}]});
    w.one(&w.mia, "views", "v1", "create", json!({"name": "At risk", "kind": "projects", "initiative_id": "i", "filters": filters, "display": {}})).unwrap();
    w.one(&w.mia, "views", "v2", "create", json!({"name": "Mine", "kind": "projects", "initiative_id": "i", "filters": {"match": "all", "conditions": []}, "display": {}})).unwrap();
    let v1 = w.row("views", "v1");
    let v2 = w.row("views", "v2");
    assert_eq!(v1["shared"], true, "a tab is shared with everyone who sees the initiative");
    assert!(v2["sort_order"].as_f64().unwrap() > v1["sort_order"].as_f64().unwrap(), "a new tab goes last");
    assert!(w.one(&w.mia, "views", "v1", "update", json!({"shared": false})).unwrap_err().contains("shared"));
    assert!(w.one(&w.mia, "views", "v3", "create", json!({"name": "Pinned", "kind": "projects", "initiative_id": "i", "pinned": true, "filters": {}, "display": {}})).is_err());
    // Guests never see them; a private team's initiative keeps its tabs to its members.
    assert!(w.rows(Some(&w.gus), "views").iter().all(|v| v["initiative_id"].is_null()));
    w.one(&w.pia, "initiatives", "t", "create", json!({"name": "Secret plan", "lead_team_id": w.sec})).unwrap();
    w.one(&w.pia, "views", "vt", "create", json!({"name": "Secret tab", "kind": "projects", "initiative_id": "t", "filters": {}, "display": {}})).unwrap();
    assert!(w.ids(&w.pia, "views").contains(&"vt".to_string()));
    assert!(!w.ids(&w.mia, "views").contains(&"vt".to_string()));
    // Deleted with the initiative.
    w.one(&w.mia, "initiatives", "i", "update", json!({"deleted_at":"now"})).unwrap();
    w.one(&w.mia, "initiatives", "i", "delete", json!({})).unwrap();
    assert!(w.row("views", "v1").is_null());
    let _ = (&w.owner, &w.tng);
}

// MARK: wave 16 fixes: parent links need sight of both ends (INIT-17, INIT-20)

/// A parent the writer can't see reads exactly like one that doesn't exist; a loop or depth that
/// only hidden links explain is refused without naming them; and a link reaches only people who
/// see both of its initiatives.
#[tokio::test]
async fn parent_links_need_sight_of_both_ends() {
    let w = world();
    w.enable().await;
    w.one(&w.pia, "initiatives", "t", "create", json!({"name": "Secret plan", "lead_team_id": w.sec})).unwrap();
    for id in ["o", "q", "a", "b", "c"] {
        w.one(&w.mia, "initiatives", id, "create", json!({"name": format!("Open {id}")})).unwrap();
    }
    // Mia can't see t: linking under it, or writing it as parent_id, answers like a missing id.
    let same = |hidden: String, missing: String| assert_eq!(hidden.replace("'t'", "'?'"), missing.replace("'nope'", "'?'"));
    same(w.link(&w.mia, "o", "t").unwrap_err(), w.link(&w.mia, "o", "nope").unwrap_err());
    same(
        w.one(&w.mia, "initiatives", "o", "update", json!({"parent_id": "t"})).unwrap_err(),
        w.one(&w.mia, "initiatives", "o", "update", json!({"parent_id": "nope"})).unwrap_err(),
    );
    same(
        w.one(&w.mia, "initiatives", "n", "create", json!({"name": "New", "parent_id": "t"})).unwrap_err(),
        w.one(&w.mia, "initiatives", "n", "create", json!({"name": "New", "parent_id": "nope"})).unwrap_err(),
    );
    // As the child, too.
    same(w.link(&w.mia, "t", "o").unwrap_err(), w.link(&w.mia, "nope", "o").unwrap_err());
    assert!(w.edges().is_empty());

    // Pia sees everything: o > t > q.
    w.link(&w.pia, "t", "o").unwrap();
    w.link(&w.pia, "q", "t").unwrap();
    // Neither link reaches Mia (she sees o and q, not t), nor the guest.
    assert!(w.rows(Some(&w.mia), "initiative_parents").is_empty(), "{:?}", w.rows(Some(&w.mia), "initiative_parents"));
    assert_eq!(w.rows(Some(&w.pia), "initiative_parents").len(), 2);
    // A loop through t: Pia is told why; Mia is refused without a word about the hidden link.
    assert!(w.link(&w.pia, "o", "q").unwrap_err().contains("inside itself"));
    let hidden_loop = w.link(&w.mia, "o", "q").unwrap_err();
    assert!(!hidden_loop.contains("inside itself") && !hidden_loop.contains("levels") && !hidden_loop.contains("'t'"), "{hidden_loop}");

    // Depth through hidden levels: t2 > t1 > t > a > b is five, so c can't go under b.
    w.one(&w.pia, "initiatives", "t1", "create", json!({"name": "Secret 1", "lead_team_id": w.sec})).unwrap();
    w.one(&w.pia, "initiatives", "t2", "create", json!({"name": "Secret 2", "lead_team_id": w.sec})).unwrap();
    for (child, parent) in [("b", "a"), ("a", "t"), ("t", "t1"), ("t1", "t2")] {
        w.link(&w.pia, child, parent).unwrap();
    }
    assert!(w.link(&w.pia, "c", "b").unwrap_err().contains("5 levels"));
    let hidden_depth = w.link(&w.mia, "c", "b").unwrap_err();
    assert!(!hidden_depth.contains("levels") && !hidden_depth.contains("inside itself"), "{hidden_depth}");
    assert_eq!(hidden_loop.replace("'q'", "'?'"), hidden_depth.replace("'b'", "'?'"), "one neutral answer");
    // Mia sees only a > b, the link whose two ends she sees.
    let mine: Vec<(String, String)> =
        w.rows(Some(&w.mia), "initiative_parents").into_iter().map(|r| (r["initiative_id"].as_str().unwrap().into(), r["parent_id"].as_str().unwrap().into())).collect();
    assert_eq!(mine, vec![pair("b", "a")]);
}

/// INIT-17: moving the lead team resends, or takes back, everything hanging off the initiative:
/// project links, resources, updates, comments on the updates, reactions on those updates and
/// comments, thread subscriptions and parent links.
#[tokio::test]
async fn moving_the_lead_team_resends_what_hangs_off_the_initiative() {
    let w = world();
    w.enable().await;
    w.one(&w.mia, "initiatives", "o", "create", json!({"name": "Open plan"})).unwrap();
    w.one(&w.mia, "initiatives", "up", "create", json!({"name": "Above"})).unwrap();
    w.link(&w.mia, "o", "up").unwrap();
    w.one(&w.mia, "projects", "p", "create", json!({"name": "Open P", "team_ids": [w.tng]})).unwrap();
    w.one(&w.mia, "initiative_projects", "ip", "create", json!({"initiative_id": "o", "project_id": "p"})).unwrap();
    w.one(&w.mia, "project_links", "res", "create", json!({"initiative_id": "o", "url": "https://example.com/brief", "label": "Brief"})).unwrap();
    w.one(&w.mia, "initiative_updates", "u", "create", json!({"initiative_id": "o", "body": "On track."})).unwrap();
    w.one(&w.adam, "comments", "c", "create", json!({"initiative_update_id": "u", "body": "Nice."})).unwrap();
    w.one(&w.mia, "reactions", "ru", "create", json!({"initiative_update_id": "u", "emoji": "🎉"})).unwrap();
    w.one(&w.mia, "reactions", "rc", "create", json!({"comment_id": "c", "emoji": "👍"})).unwrap();
    let _ = w.one(&w.mia, "thread_subscriptions", "ts", "create", json!({"comment_id": "c"}));
    let ts = w.rows(None, "thread_subscriptions").into_iter().find(|r| r["comment_id"] == "c" && r["user_id"] == json!(w.mia)).unwrap()["id"].as_str().unwrap().to_string();
    let link = w.rows(None, "initiative_parents")[0]["id"].as_str().unwrap().to_string();
    let rows: Vec<(&str, String)> = vec![
        ("initiative_projects", "ip".into()),
        ("project_links", "res".into()),
        ("initiative_updates", "u".into()),
        ("comments", "c".into()),
        ("reactions", "ru".into()),
        ("reactions", "rc".into()),
        ("thread_subscriptions", ts),
        ("initiative_parents", link),
    ];
    let has = |viewer: &str, entity: &str, id: &str| w.rows(Some(viewer), entity).iter().any(|r| r["id"] == id);
    for (e, id) in &rows {
        assert!(has(&w.mia, e, id), "Mia sees {e} {id} while the initiative is open");
    }
    let seq = |viewer: &str| w.store.ops_for(0, 100_000, viewer).unwrap().last().map(|o| o.seq).unwrap_or(0);

    // To the private team: Mia loses sight of all of it, and her replica is told to drop each row.
    let since = seq(&w.mia);
    w.one(&w.pia, "initiatives", "o", "update", json!({"lead_team_id": w.sec})).unwrap();
    let ops = w.store.ops_for(since, 100_000, &w.mia).unwrap();
    for (e, id) in &rows {
        assert!(!has(&w.mia, e, id), "Mia no longer sees {e} {id}");
        assert!(ops.iter().any(|o| o.entity == *e && o.id == *id && o.kind == "delete"), "Mia is told to drop {e} {id}: {ops:?}");
    }
    assert!(ops.iter().any(|o| o.entity == "initiatives" && o.id == "o" && o.kind == "delete"));
    for (e, id) in &rows {
        if *e != "thread_subscriptions" {
            assert!(has(&w.pia, e, id), "Pia, in the lead team, sees {e} {id}");
        }
    }

    // Back to no lead team: Mia gets every row again, through ops and a fresh bootstrap.
    let since = seq(&w.mia);
    w.one(&w.pia, "initiatives", "o", "update", json!({"lead_team_id": null})).unwrap();
    let ops = w.store.ops_for(since, 100_000, &w.mia).unwrap();
    for (e, id) in &rows {
        assert!(has(&w.mia, e, id), "Mia sees {e} {id} again");
        assert!(ops.iter().any(|o| o.entity == *e && o.id == *id && o.kind == "upsert"), "Mia receives {e} {id}: {ops:?}");
    }
    // A delete after the move reaches her too (the rows' ops carry their new scope).
    let since = seq(&w.mia);
    w.one(&w.mia, "reactions", "ru", "delete", json!({})).unwrap();
    assert!(w.store.ops_for(since, 100_000, &w.mia).unwrap().iter().any(|o| o.entity == "reactions" && o.id == "ru" && o.kind == "delete"));
}

/// INIT-20 through the GraphQL API: `subInitiatives` lists every initiative linked
/// under this one (not only those whose first parent it is), and `initiativeRelations` lists the
/// parent links (`initiative` the parent, `relatedInitiative` the child) the caller sees both
/// ends of.
#[tokio::test]
async fn graphql_serves_every_parent_link() {
    let w = world();
    w.enable().await;
    for id in ["a", "b", "c"] {
        w.one(&w.mia, "initiatives", id, "create", json!({"name": format!("Goal {id}")})).unwrap();
    }
    w.one(&w.pia, "initiatives", "t", "create", json!({"name": "Secret plan", "lead_team_id": w.sec})).unwrap();
    w.link(&w.mia, "c", "a").unwrap();
    w.link(&w.mia, "c", "b").unwrap();
    w.link(&w.pia, "c", "t").unwrap();
    let gql = |user: String, query: &'static str| {
        let key = tangent_server::compat::create_personal_key(&w.store, &user, "test").unwrap();
        let router = w.router.clone();
        async move {
            let req = Request::post("/graphql")
                .header("content-type", "application/json")
                .header("authorization", key)
                .body(Body::from(json!({ "query": query }).to_string()))
                .unwrap();
            let res = router.oneshot(req).await.unwrap();
            serde_json::from_slice::<Value>(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
        }
    };
    let ids = |v: &Value| -> Vec<String> {
        let mut out: Vec<String> = v.as_array().unwrap().iter().map(|n| n["id"].as_str().unwrap().to_string()).collect();
        out.sort();
        out
    };
    let body = gql(w.mia.clone(), "{ a: initiative(id: \"a\") { subInitiatives { nodes { id } } } b: initiative(id: \"b\") { subInitiatives { nodes { id } } } c: initiative(id: \"c\") { parentInitiative { id } } }").await;
    assert!(body.get("errors").is_none(), "{body}");
    assert_eq!(ids(&body["data"]["a"]["subInitiatives"]["nodes"]), ["c"]);
    assert_eq!(ids(&body["data"]["b"]["subInitiatives"]["nodes"]), ["c"], "c's second parent lists it too");
    assert_eq!(body["data"]["c"]["parentInitiative"]["id"], "a", "the first parent");

    let pairs = |body: &Value| -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = body["data"]["initiativeRelations"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| (n["initiative"]["id"].as_str().unwrap().to_string(), n["relatedInitiative"]["id"].as_str().unwrap().to_string()))
            .collect();
        out.sort();
        out
    };
    const RELATIONS: &str = "{ initiativeRelations { nodes { id initiative { id } relatedInitiative { id } sortOrder user { id } } } }";
    let body = gql(w.mia.clone(), RELATIONS).await;
    assert!(body.get("errors").is_none(), "{body}");
    assert_eq!(pairs(&body), vec![pair("a", "c"), pair("b", "c")], "Mia doesn't see the link to the private team's initiative");
    let body = gql(w.pia.clone(), RELATIONS).await;
    assert_eq!(pairs(&body), vec![pair("a", "c"), pair("b", "c"), pair("t", "c")]);
    let nodes = body["data"]["initiativeRelations"]["nodes"].as_array().unwrap().clone();
    let one = nodes.iter().find(|n| n["initiative"]["id"] == "a").unwrap();
    assert_eq!(one["user"]["id"], json!(w.mia), "who made the link");
    assert_eq!(nodes.iter().find(|n| n["initiative"]["id"] == "t").unwrap()["user"]["id"], json!(w.pia));
    let link = one["id"].as_str().unwrap().to_string();
    let q: &'static str = Box::leak(format!("{{ initiativeRelation(id: \"{link}\") {{ initiative {{ id }} relatedInitiative {{ id }} }} }}").into_boxed_str());
    let body = gql(w.mia.clone(), q).await;
    assert_eq!(body["data"]["initiativeRelation"]["relatedInitiative"]["id"], "c", "{body}");
}
