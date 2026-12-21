//! VIEW-07, 09, 10, 11, 12, 13, 16, 17, 42, 43: saved views beyond their filters
//! (`saved_views.rs`, `links.rs`): following a view, owners, scopes, team tabs, display
//! preferences and the addresses that open views and lists in the app.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const T0: i64 = 1_800_000_000_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}-{}", uuid()), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uuid() -> String {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    format!("{}", N.fetch_add(1, Ordering::Relaxed))
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
    store.mutate(actor, None, &[m(entity, id, kind, data)]).map(|_| ()).map_err(|e| e.message)
}

fn rows(store: &Store, viewer: &str, entity: &str) -> Vec<Value> {
    store.bootstrap_for(viewer).unwrap()["entities"][entity].as_array().cloned().unwrap_or_default()
}

fn row(store: &Store, viewer: &str, entity: &str, id: &str) -> Option<Value> {
    rows(store, viewer, entity).into_iter().find(|r| r["id"] == id)
}

/// (kind, issue, view name) of `user`'s view notifications, sorted (the test clock stands still).
fn alerts(store: &Store, user: &str) -> Vec<(String, String, String)> {
    let mut list = rows(store, user, "notifications");
    list.sort_by(|a, b| a["created_at"].as_str().cmp(&b["created_at"].as_str()).then(a["id"].as_str().cmp(&b["id"].as_str())));
    list.iter()
        .filter(|n| n["kind"].as_str().is_some_and(|k| k.starts_with("view_")))
        .map(|n| {
            let data: Value = match &n["data"] {
                Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                v => v.clone(),
            };
            (n["kind"].as_str().unwrap().to_string(), n["issue_id"].as_str().unwrap().to_string(), data["view_name"].as_str().unwrap_or_default().to_string())
        })
        .collect::<Vec<_>>()
        .into_iter()
        .fold(vec![], |mut v, x| {
            v.push(x);
            v.sort();
            v
        })
}

/// Ann owns the workspace and is in ENG and OPS (private); Bob is in ENG; Gus is a guest of ENG.
struct World {
    store: Store,
    ann: String,
    bob: String,
    gus: String,
    eng: String,
    ops: String,
    /// ENG's statuses: (id, type).
    states: Vec<(String, String)>,
}

impl World {
    fn state(&self, ty: &str) -> String {
        self.states.iter().find(|(_, t)| t == ty).unwrap().0.clone()
    }
}

fn world() -> World {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let person = |name: &str, role: &str| {
        let id = store.create_user(name, Some(&format!("{}@example.com", name.to_lowercase())), "#123").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let ann = person("Ann", "owner");
    let bob = person("Bob", "member");
    let gus = person("Gus", "guest");
    let (eng, states) = seed::create_team(&store, &ann, "ENG", "Engineering", "#000").unwrap();
    let (ops, _) = seed::create_team(&store, &ann, "OPS", "Ops", "#000").unwrap();
    one(&store, &ann, "teams", &ops, "update", json!({"private": true})).unwrap();
    one(&store, &ann, "team_members", "bob-eng", "create", json!({"team_id": eng, "user_id": bob})).unwrap();
    one(&store, &ann, "team_members", "gus-eng", "create", json!({"team_id": eng, "user_id": gus})).unwrap();
    // Stored as (id, type) so tests pick a status by its category.
    let states = states
        .into_iter()
        .map(|(_, id)| {
            let ty = store.bootstrap_for(&ann).unwrap()["entities"]["workflow_states"].as_array().unwrap().iter().find(|s| s["id"] == id).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_string();
            (id, ty)
        })
        .collect();
    World { store, ann, bob, gus, eng, ops, states }
}

fn urgent_filter() -> Value {
    json!({"match": "all", "conditions": [{"field": "priority", "op": "in", "values": ["1"]}]})
}

#[test]
fn following_a_view_notifies_when_an_issue_enters_it_or_closes_in_it_but_never_for_your_own_change() {
    let w = world();
    one(&w.store, &w.ann, "views", "urgent", "create", json!({"name": "Urgent", "team_id": w.eng, "shared": true, "filters": urgent_filter()})).unwrap();
    one(&w.store, &w.bob, "view_subscriptions", "bob-urgent", "create", json!({"view_id": "urgent"})).unwrap();
    let todo = w.state("unstarted");
    let done = w.state("completed");

    // Created outside the view, then moved into it by Ann: Bob hears it entered.
    one(&w.store, &w.ann, "issues", "i1", "create", json!({"team_id": w.eng, "title": "Crash", "state_id": todo, "priority": 3})).unwrap();
    assert!(alerts(&w.store, &w.bob).is_empty(), "not in the view yet");
    one(&w.store, &w.ann, "issues", "i1", "update", json!({"priority": 1})).unwrap();
    assert_eq!(alerts(&w.store, &w.bob), vec![("view_entered".into(), "i1".into(), "Urgent".into())]);
    // Another change that keeps it in the view says nothing new.
    one(&w.store, &w.ann, "issues", "i1", "update", json!({"title": "Crash on launch"})).unwrap();
    assert_eq!(alerts(&w.store, &w.bob).len(), 1);

    // Created straight into the view: entered.
    one(&w.store, &w.ann, "issues", "i2", "create", json!({"team_id": w.eng, "title": "Data loss", "state_id": todo, "priority": 1})).unwrap();
    // Bob's own change never notifies Bob.
    one(&w.store, &w.bob, "issues", "i3", "create", json!({"team_id": w.eng, "title": "Mine", "state_id": todo, "priority": 1})).unwrap();
    one(&w.store, &w.bob, "issues", "i3", "update", json!({"state_id": done})).unwrap();
    // Closed while in the view (Ann's change): closed, even though the view still lists it.
    one(&w.store, &w.ann, "issues", "i1", "update", json!({"state_id": done})).unwrap();
    // Another team's urgent issue is outside a team view.
    one(&w.store, &w.ann, "issues", "o1", "create", json!({"team_id": w.ops, "title": "Elsewhere", "priority": 1})).unwrap();
    assert_eq!(
        alerts(&w.store, &w.bob),
        vec![
            ("view_closed".into(), "i1".into(), "Urgent".into()),
            ("view_entered".into(), "i1".into(), "Urgent".into()),
            ("view_entered".into(), "i2".into(), "Urgent".into()),
        ]
    );
    // Ann, who made every change and does not follow the view, has no view alerts.
    assert!(alerts(&w.store, &w.ann).is_empty());

    // Closing an issue that was never in the view, and leaving the view, say nothing.
    one(&w.store, &w.ann, "issues", "i4", "create", json!({"team_id": w.eng, "title": "Low", "state_id": todo, "priority": 4})).unwrap();
    one(&w.store, &w.ann, "issues", "i4", "update", json!({"state_id": done})).unwrap();
    one(&w.store, &w.ann, "issues", "i2", "update", json!({"priority": 2})).unwrap();
    assert_eq!(alerts(&w.store, &w.bob).len(), 3);

    // Unfollowing stops the alerts.
    one(&w.store, &w.bob, "view_subscriptions", "bob-urgent", "delete", json!({})).unwrap();
    one(&w.store, &w.ann, "issues", "i2", "update", json!({"priority": 1})).unwrap();
    assert_eq!(alerts(&w.store, &w.bob).len(), 3);
}

#[test]
fn a_view_subscription_is_private_and_needs_a_view_you_can_see() {
    let w = world();
    one(&w.store, &w.ann, "views", "mine", "create", json!({"name": "Ann only", "filters": urgent_filter()})).unwrap();
    one(&w.store, &w.ann, "views", "shared", "create", json!({"name": "Shared", "team_id": w.eng, "shared": true, "filters": urgent_filter()})).unwrap();
    assert!(one(&w.store, &w.bob, "view_subscriptions", "s1", "create", json!({"view_id": "mine"})).unwrap_err().contains("does not exist"));
    assert!(one(&w.store, &w.bob, "view_subscriptions", "s2", "create", json!({"view_id": "shared", "user_id": w.ann})).unwrap_err().contains("yourself"));
    one(&w.store, &w.bob, "view_subscriptions", "s3", "create", json!({"view_id": "shared"})).unwrap();
    assert!(one(&w.store, &w.bob, "view_subscriptions", "s4", "create", json!({"view_id": "shared"})).unwrap_err().contains("already"));
    assert!(row(&w.store, &w.bob, "view_subscriptions", "s3").is_some());
    assert!(row(&w.store, &w.ann, "view_subscriptions", "s3").is_none(), "nobody else sees who follows a view");
    assert!(one(&w.store, &w.ann, "view_subscriptions", "s3", "delete", json!({})).is_err());

    // A view that turns personal stops notifying its other followers.
    one(&w.store, &w.ann, "views", "shared", "update", json!({"shared": false})).unwrap();
    let todo = w.state("unstarted");
    one(&w.store, &w.ann, "issues", "i1", "create", json!({"team_id": w.eng, "title": "Crash", "state_id": todo, "priority": 1})).unwrap();
    assert!(alerts(&w.store, &w.bob).is_empty());
    // Deleting the view takes its followers with it.
    one(&w.store, &w.ann, "views", "shared", "delete", json!({})).unwrap();
    assert!(row(&w.store, &w.bob, "view_subscriptions", "s3").is_none());
}

#[test]
fn a_view_is_owned_by_its_creator_and_a_shared_one_can_be_handed_over() {
    let w = world();
    // The client cannot pick someone else as the owner of a new view.
    one(&w.store, &w.bob, "views", "v", "create", json!({"name": "Bugs", "team_id": w.eng, "shared": true, "owner_id": w.ann})).unwrap();
    assert_eq!(row(&w.store, &w.ann, "views", "v").unwrap()["owner_id"], json!(w.bob));
    // Only the owner (or an admin) hands it over, only to an active member who is not a guest.
    one(&w.store, &w.ann, "team_members", "x", "create", json!({"team_id": w.ops, "user_id": w.bob})).unwrap();
    let cat = w.store.create_user("Cat", Some("cat@example.com"), "#123").unwrap();
    auth::set_role(&w.store, &cat, "member").unwrap();
    one(&w.store, &w.ann, "team_members", "cat-eng", "create", json!({"team_id": w.eng, "user_id": cat})).unwrap();
    assert!(one(&w.store, &cat, "views", "v", "update", json!({"owner_id": cat})).unwrap_err().contains("owner or an admin"));
    assert!(one(&w.store, &w.bob, "views", "v", "update", json!({"owner_id": w.gus})).unwrap_err().contains("active member"));
    one(&w.store, &w.bob, "views", "v", "update", json!({"owner_id": cat})).unwrap();
    assert_eq!(row(&w.store, &w.bob, "views", "v").unwrap()["owner_id"], json!(cat));
    // The new owner now owns it: Bob can no longer delete it, Cat can.
    assert!(one(&w.store, &w.bob, "views", "v", "delete", json!({})).unwrap_err().contains("owner"));
    // An admin hands it back.
    one(&w.store, &w.ann, "views", "v", "update", json!({"owner_id": w.bob})).unwrap();
    assert_eq!(row(&w.store, &w.ann, "views", "v").unwrap()["owner_id"], json!(w.bob));
    // A personal view stays with its owner.
    one(&w.store, &w.bob, "views", "p", "create", json!({"name": "Mine"})).unwrap();
    assert!(one(&w.store, &w.bob, "views", "p", "update", json!({"owner_id": w.ann})).unwrap_err().contains("personal"));
}

#[test]
fn duplicating_a_shared_view_makes_a_copy_owned_by_whoever_copied_it() {
    let w = world();
    let display = json!({"grouping": "assignee", "layout": "board"});
    one(&w.store, &w.ann, "views", "v", "create", json!({"name": "Urgent", "team_id": w.eng, "shared": true, "filters": urgent_filter(), "display": display})).unwrap();
    // A copy is a new view with the same filters and display (TangentKit `duplicateView`).
    let src = row(&w.store, &w.bob, "views", "v").unwrap();
    one(&w.store, &w.bob, "views", "copy", "create", json!({"name": "Urgent copy", "team_id": src["team_id"], "filters": src["filters"], "display": src["display"], "shared": false})).unwrap();
    let copy = row(&w.store, &w.bob, "views", "copy").unwrap();
    assert_eq!((copy["owner_id"].clone(), copy["filters"]["conditions"].clone(), copy["display"].clone()), (json!(w.bob), urgent_filter()["conditions"].clone(), display));
    assert!(row(&w.store, &w.ann, "views", "copy").is_none(), "the copy starts personal");
}

#[test]
fn views_are_scoped_to_the_workspace_a_team_or_a_project_and_moving_one_drops_it_from_the_old_scope() {
    let w = world();
    one(&w.store, &w.ann, "projects", "p1", "create", json!({"name": "Launch", "team_ids": [w.ops]})).unwrap();
    one(&w.store, &w.ann, "views", "ws", "create", json!({"name": "Everything", "shared": true})).unwrap();
    one(&w.store, &w.ann, "views", "team", "create", json!({"name": "Ops work", "team_id": w.ops, "shared": true})).unwrap();
    one(&w.store, &w.ann, "views", "proj", "create", json!({"name": "Launch bugs", "project_id": "p1"})).unwrap();
    // Bob (ENG only) sees the workspace view, not OPS's or its project's; a guest no workspace view.
    let names = |u: &str| {
        let mut n: Vec<String> = rows(&w.store, u, "views").iter().map(|v| v["name"].as_str().unwrap().to_string()).collect();
        n.sort();
        n
    };
    assert_eq!(names(&w.bob), vec!["Everything"]);
    assert_eq!(names(&w.ann), vec!["Everything", "Launch bugs", "Ops work"]);
    assert!(names(&w.gus).is_empty());
    // Moving the ENG view to OPS: Bob's replica receives a delete for it, then never the row.
    one(&w.store, &w.ann, "views", "eng", "create", json!({"name": "Eng work", "team_id": w.eng, "shared": true})).unwrap();
    let seq = w.store.ops_for(0, 100_000, &w.bob).unwrap().last().unwrap().seq;
    one(&w.store, &w.ann, "views", "eng", "update", json!({"team_id": w.ops})).unwrap();
    let after: Vec<_> = w.store.ops_for(seq, 1000, &w.bob).unwrap().into_iter().filter(|o| o.entity == "views" && o.id == "eng").collect();
    assert_eq!(after.len(), 1, "{after:?}");
    assert!(after[0].data.is_none(), "Bob's replica drops the moved view");
    assert!(!names(&w.bob).contains(&"Eng work".to_string()));
    assert!(names(&w.ann).contains(&"Eng work".to_string()));
}

#[test]
fn a_teams_view_pins_next_to_its_issue_tabs_shared_and_last() {
    let w = world();
    one(&w.store, &w.bob, "views", "a", "create", json!({"name": "Bugs", "team_id": w.eng, "pinned": true})).unwrap();
    one(&w.store, &w.bob, "views", "b", "create", json!({"name": "Mine", "team_id": w.eng})).unwrap();
    let a = row(&w.store, &w.ann, "views", "a").expect("a team tab is shared");
    assert_eq!((a["pinned"].clone(), a["shared"].clone(), a["sort_order"].clone()), (json!(true), json!(true), json!(1.0)));
    // Pinning a personal team view shares it and puts it last.
    one(&w.store, &w.bob, "views", "b", "update", json!({"pinned": true})).unwrap();
    let b = row(&w.store, &w.ann, "views", "b").unwrap();
    assert_eq!((b["shared"].clone(), b["sort_order"].clone()), (json!(true), json!(2.0)));
    assert!(one(&w.store, &w.bob, "views", "b", "update", json!({"shared": false})).unwrap_err().contains("shared"));
    // A workspace issue view has no team tabs to sit next to.
    assert!(one(&w.store, &w.bob, "views", "c", "create", json!({"name": "X", "pinned": true})).unwrap_err().contains("project-list"));
    // Unpinning takes it off the tabs and keeps it a shared team view.
    one(&w.store, &w.bob, "views", "a", "update", json!({"pinned": false})).unwrap();
    assert_eq!(row(&w.store, &w.ann, "views", "a").unwrap()["pinned"], json!(false));
}

#[test]
fn display_preferences_are_private_and_the_workspace_default_is_everyones() {
    let w = world();
    let key = format!("team/{}", w.eng);
    one(&w.store, &w.bob, "view_preferences", "bob-pref", "create", json!({"view_key": key, "display": {"layout": "board"}})).unwrap();
    let mine = row(&w.store, &w.bob, "view_preferences", "bob-pref").unwrap();
    assert_eq!((mine["user_id"].clone(), mine["display"]["layout"].clone()), (json!(w.bob), json!("board")));
    assert!(row(&w.store, &w.ann, "view_preferences", "bob-pref").is_none(), "Bob's tweaks are his alone");
    assert!(one(&w.store, &w.bob, "view_preferences", "again", "create", json!({"view_key": key})).unwrap_err().contains("update"));
    assert!(one(&w.store, &w.ann, "view_preferences", "bob-pref", "update", json!({"display": {}})).unwrap_err().contains("does not exist"));
    assert!(one(&w.store, &w.ann, "view_preferences", "x", "create", json!({"view_key": key, "user_id": w.bob})).unwrap_err().contains("your own"));

    // The workspace default has no owner: everyone but guests sees and sets it.
    one(&w.store, &w.ann, "view_preferences", "default", "create", json!({"view_key": key, "user_id": null, "display": {"grouping": "assignee"}})).unwrap();
    assert_eq!(row(&w.store, &w.bob, "view_preferences", "default").unwrap()["display"]["grouping"], json!("assignee"));
    one(&w.store, &w.bob, "view_preferences", "default", "update", json!({"display": {"grouping": "priority"}})).unwrap();
    assert!(one(&w.store, &w.gus, "view_preferences", "default", "update", json!({"display": {}})).is_err());
    assert!(one(&w.store, &w.gus, "view_preferences", "g", "create", json!({"view_key": "mine/assigned"})).is_ok(), "a guest keeps their own options");
    assert!(one(&w.store, &w.gus, "view_preferences", "g2", "create", json!({"view_key": "mine/created", "user_id": null})).unwrap_err().contains("guests"));
    // Reset: deleting your own row falls back to the default.
    one(&w.store, &w.bob, "view_preferences", "bob-pref", "delete", json!({})).unwrap();
    assert!(row(&w.store, &w.bob, "view_preferences", "bob-pref").is_none());
    assert!(one(&w.store, &w.bob, "view_preferences", "default", "update", json!({"view_key": "other"})).unwrap_err().contains("keep"));
}

#[tokio::test]
async fn view_filter_and_issue_list_addresses_redirect_to_the_app() {
    let store = Arc::new(Store::open_memory().unwrap());
    let (mailer, _) = Mailer::capture();
    let router = router_full(store, Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    let get = |path: &str| {
        let router = router.clone();
        let req = Request::builder().uri(path).body(Body::empty()).unwrap();
        async move {
            let res = router.oneshot(req).await.unwrap();
            let (s, h) = (res.status(), res.headers().clone());
            let body = String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned();
            (s, h.get("location").map(|l| l.to_str().unwrap().to_string()), body)
        }
    };
    let (s, loc, body) = get("/view/0f6c-9a?ref=chat").await;
    assert_eq!((s, loc.as_deref()), (StatusCode::FOUND, Some("tangent://view/0f6c-9a?ref=chat")));
    assert!(body.contains("Open this view in Tangent"));
    let filter = "%7B%22match%22%3A%22all%22%2C%22conditions%22%3A%5B%5D%7D";
    let (_, loc, _) = get(&format!("/team/TNG/active?filter={filter}")).await;
    assert_eq!(loc.as_deref(), Some(format!("tangent://team/TNG/active?filter={filter}").as_str()));
    let (_, loc, body) = get("/issues?ids=TNG-1,TNG-4").await;
    assert_eq!(loc.as_deref(), Some("tangent://issues?ids=TNG-1,TNG-4"));
    assert!(body.contains("Open these issues in Tangent"));
    // The new-issue route still wins over a team page called "new".
    let (_, loc, _) = get("/team/TNG/new?title=X").await;
    assert_eq!(loc.as_deref(), Some("tangent://new?team=TNG&title=X"));
    // Nothing from the path breaks out of the link.
    let (_, loc, _) = get("/view/a%22b").await;
    assert_eq!(loc.as_deref(), Some("tangent://view/a%22b"));
}

/// VIEW-11: a shared view goes only to someone who can see its team or project.
#[test]
fn a_view_is_handed_only_to_someone_who_sees_its_scope() {
    let w = world();
    one(&w.store, &w.ann, "views", "ops-view", "create", json!({"name": "Ops board", "team_id": w.ops, "shared": true})).unwrap();
    let err = one(&w.store, &w.ann, "views", "ops-view", "update", json!({"owner_id": w.bob})).unwrap_err();
    assert!(err.contains("cannot see"), "{err}");
    // Moving it to a team the new owner sees in the same write is fine.
    one(&w.store, &w.ann, "views", "ops-view", "update", json!({"owner_id": w.bob, "team_id": w.eng})).unwrap();
    assert_eq!(row(&w.store, &w.bob, "views", "ops-view").unwrap()["owner_id"], json!(w.bob));
}

/// VIEW-43: a workspace default for a team's page follows the team: people outside a private
/// team never receive it, and only admins or those allowed to configure the team write it.
#[test]
fn a_teams_page_default_is_scoped_to_the_team_and_its_configurers() {
    let w = world();
    let ops_key = format!("team/{}", w.ops);
    let ops = w.store.mutate(&w.ann, None, &[m("view_preferences", "ops-default", "create", json!({"view_key": ops_key, "user_id": null, "display": {"layout": "board"}}))]).unwrap();
    let op = ops.iter().find(|o| o.entity == "view_preferences").unwrap();
    let sees = |u: &str| w.store.with_conn(|c| tangent_server::access::Access::for_user(c, u).unwrap().sees_op(op));
    assert!(!sees(&w.bob), "Bob is outside the private team");
    assert!(sees(&w.ann));
    assert!(w.store.ops_for(0, 10_000, &w.bob).unwrap().iter().all(|o| o.id != "ops-default"), "nor does his sync");
    assert!(row(&w.store, &w.bob, "view_preferences", "ops-default").is_none());
    assert!(row(&w.store, &w.ann, "view_preferences", "ops-default").is_some());
    assert!(one(&w.store, &w.bob, "view_preferences", "ops-default", "update", json!({"display": {}})).is_err());
    assert!(one(&w.store, &w.bob, "view_preferences", "bob-ops", "create", json!({"view_key": ops_key, "user_id": null})).is_err());
    // A project page default follows the project.
    one(&w.store, &w.ann, "projects", "secret", "create", json!({"name": "Secret", "team_ids": [w.ops]})).unwrap();
    one(&w.store, &w.ann, "view_preferences", "p-default", "create", json!({"view_key": "project/secret/view/x", "user_id": null})).unwrap();
    assert!(row(&w.store, &w.bob, "view_preferences", "p-default").is_none());

    // With owner-only configuration, members no longer set the team's page default.
    let eng_key = format!("team/{}", w.eng);
    one(&w.store, &w.bob, "view_preferences", "eng-default", "create", json!({"view_key": eng_key, "user_id": null})).unwrap();
    one(&w.store, &w.ann, "teams", &w.eng, "update", json!({"owner_only_config": true})).unwrap();
    let err = one(&w.store, &w.bob, "view_preferences", "eng-default", "update", json!({"display": {"layout": "list"}})).unwrap_err();
    assert!(err.contains("only admins and team owners"), "{err}");
    assert!(one(&w.store, &w.bob, "view_preferences", "eng-default", "delete", json!({})).is_err());
    one(&w.store, &w.ann, "view_preferences", "eng-default", "update", json!({"display": {"layout": "list"}})).unwrap();
    // Other keys are not a team's configuration.
    one(&w.store, &w.bob, "view_preferences", "mine-default", "create", json!({"view_key": "mine/assigned", "user_id": null})).unwrap();
}

/// VIEW-10: a pinned view moved to another team goes last among that team's tabs.
#[test]
fn a_pinned_view_moved_to_another_team_goes_last_there() {
    let w = world();
    let (qa, _) = seed::create_team(&w.store, &w.ann, "QA", "Quality", "#000").unwrap();
    one(&w.store, &w.ann, "views", "q1", "create", json!({"name": "QA one", "team_id": qa, "pinned": true})).unwrap();
    one(&w.store, &w.ann, "views", "q2", "create", json!({"name": "QA two", "team_id": qa, "pinned": true})).unwrap();
    one(&w.store, &w.ann, "views", "e1", "create", json!({"name": "ENG one", "team_id": w.eng, "pinned": true})).unwrap();
    assert_eq!(row(&w.store, &w.ann, "views", "e1").unwrap()["sort_order"], json!(1.0));
    one(&w.store, &w.ann, "views", "e1", "update", json!({"team_id": qa})).unwrap();
    assert_eq!(row(&w.store, &w.ann, "views", "e1").unwrap()["sort_order"], json!(3.0), "last on QA's page");
}
