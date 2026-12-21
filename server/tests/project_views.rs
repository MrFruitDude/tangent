//! VIEW-02, VIEW-03, VIEW-52..54, INBOX-27: project and initiative views, their display options
//! and following a project view (`server/src/project_views.rs`).

use axum::Router;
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
const DAY_MS: i64 = 86_400_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}-{}", uuid::Uuid::new_v4()), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Ann the owner (ENG, SEC), Bob a member of ENG, Cat a member of ENG, Gus a guest of ENG.
struct W {
    store: Arc<Store>,
    router: Router,
    ann: String,
    bob: String,
    cat: String,
    gus: String,
    eng: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
}

fn world() -> W {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let person = |name: &str, role: &str| {
        let id = store.create_user(name, Some(&format!("{}@example.com", name.to_lowercase())), "#123").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let ann = person("Ann", "owner");
    let bob = person("Bob", "member");
    let cat = person("Cat", "member");
    let gus = person("Gus", "guest");
    let (eng, _) = seed::create_team(&store, &ann, "ENG", "Engineering", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &ann, "SEC", "Secret", "#000").unwrap();
    store.mutate(&ann, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (id, u) in [("bob-eng", &bob), ("cat-eng", &cat), ("gus-eng", &gus)] {
        store.mutate(&ann, None, &[m("team_members", id, "create", json!({"team_id": eng, "user_id": u}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&ann, &bob, &cat, &gus] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    W { store, router, ann, bob, cat, gus, eng, sec, tok }
}

impl W {
    fn one(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map(|_| ()).map_err(|e| e.message)
    }

    fn rows(&self, viewer: &str, entity: &str) -> Vec<Value> {
        self.store.bootstrap_for(viewer).unwrap()["entities"][entity].as_array().unwrap().clone()
    }

    fn row(&self, viewer: &str, entity: &str, id: &str) -> Option<Value> {
        self.rows(viewer, entity).into_iter().find(|r| r["id"] == id)
    }

    /// `user`'s project-view notifications as (kind, project, view, changed fields), oldest first.
    fn alerts(&self, user: &str) -> Vec<(String, String, String, Vec<String>)> {
        let mut list: Vec<Value> = self.rows(user, "notifications").into_iter().filter(|n| n["kind"].as_str().is_some_and(|k| k.starts_with("project_view"))).collect();
        list.sort_by(|a, b| a["created_at"].as_str().cmp(&b["created_at"].as_str()));
        list.into_iter()
            .map(|n| {
                let d: Value = match &n["data"] {
                    Value::String(s) => serde_json::from_str(s).unwrap(),
                    v => v.clone(),
                };
                let fields = d["fields"].as_array().map(|f| f.iter().map(|x| x.as_str().unwrap().to_string()).collect()).unwrap_or_default();
                (n["kind"].as_str().unwrap().into(), n["project_id"].as_str().unwrap_or("").into(), d["view_id"].as_str().unwrap_or("").into(), fields)
            })
            .collect()
    }

    fn tick(&self, ms: i64) {
        self.store.set_now(Some(self.store.now_ms() + ms));
    }

    async fn enable_initiatives(&self) {
        let req = Request::builder()
            .method("PUT")
            .uri("/api/workspace/initiatives")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.tok[&self.ann]))
            .body(Body::from(json!({"enabled": true}).to_string()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    }
}

// MARK: VIEW-02, VIEW-03 view kinds

#[tokio::test]
async fn views_list_issues_projects_or_initiatives_and_an_initiative_view_stands_alone() {
    let w = world();
    w.enable_initiatives().await;
    w.one(&w.ann, "projects", "p1", "create", json!({"name": "Sync", "team_ids": [w.eng]})).unwrap();
    // A project view and an initiative view, workspace-wide.
    w.one(&w.bob, "views", "pv", "create", json!({"name": "Started", "kind": "projects", "shared": true,
        "filters": {"match": "all", "conditions": [{"field": "projectStatus", "op": "in", "values": ["started"]}]}})).unwrap();
    w.one(&w.bob, "views", "iv", "create", json!({"name": "Active goals", "kind": "initiatives", "shared": true,
        "filters": {"match": "all", "conditions": [{"field": "initiativeStatus", "op": "in", "values": ["active"]}]}})).unwrap();
    assert_eq!(w.row(&w.cat, "views", "iv").expect("Cat sees the shared initiative view")["kind"], json!("initiatives"));
    assert!(w.row(&w.gus, "views", "iv").is_none(), "guests never see initiative views");
    // The kind is fixed and known.
    assert!(w.one(&w.bob, "views", "iv", "update", json!({"kind": "issues"})).unwrap_err().contains("kind cannot change"));
    assert!(w.one(&w.bob, "views", "bad", "create", json!({"name": "x", "kind": "documents"})).unwrap_err().contains("issues, projects, initiatives"));
    // An initiative view is not a project tab, not on a team and not pinned; guests cannot make one.
    assert!(w.one(&w.bob, "views", "iv2", "create", json!({"name": "x", "kind": "initiatives", "project_id": "p1"})).is_err());
    assert!(w.one(&w.bob, "views", "iv3", "create", json!({"name": "x", "kind": "initiatives", "team_id": w.eng})).unwrap_err().contains("workspace"));
    assert!(w.one(&w.gus, "views", "iv4", "create", json!({"name": "x", "kind": "initiatives"})).unwrap_err().contains("guest"));
    // A project or initiative filter names fields of its own kind.
    let bad = w.one(&w.bob, "views", "pv2", "create", json!({"name": "x", "kind": "projects",
        "filters": {"conditions": [{"field": "assignee", "op": "in", "values": []}]}})).unwrap_err();
    assert!(bad.contains("assignee"), "{bad}");
    let bad = w.one(&w.bob, "views", "pv3", "create", json!({"name": "x", "kind": "projects",
        "filters": {"conditions": [{"field": "lead", "op": "sometimes", "values": []}]}})).unwrap_err();
    assert!(bad.contains("sometimes"), "{bad}");
}

// MARK: VIEW-52, VIEW-53, VIEW-54, VIEW-29..31 display options

#[test]
fn project_view_display_options_are_checked_and_kept() {
    let w = world();
    let display = json!({
        "layout": "timeline", "grouping": "initiative", "ordering": "created", "reverse": true, "completed": "pastMonth",
        "timelineZoom": "quarter", "timelineProperties": ["lead", "health", "milestones"], "cycleTeamId": w.eng,
    });
    w.one(&w.bob, "views", "pv", "create", json!({"name": "Roadmap", "kind": "projects", "display": display})).unwrap();
    assert_eq!(w.row(&w.bob, "views", "pv").unwrap()["display"], display);
    for (bad, word) in [
        (json!({"grouping": "assignee"}), "grouping"),
        (json!({"ordering": "random"}), "ordering"),
        (json!({"reverse": "yes"}), "reverse"),
        (json!({"completed": "pastDecade"}), "completed"),
        (json!({"timelineZoom": "decade"}), "timelineZoom"),
        (json!({"timelineProperties": ["lead", "mood"]}), "mood"),
        (json!({"cycleTeamId": "nope"}), "cycleTeamId"),
        (json!({"layout": "calendar"}), "layout"),
    ] {
        let e = w.one(&w.bob, "views", "pv", "update", json!({"display": bad})).unwrap_err();
        assert!(e.contains(word), "{word}: {e}");
    }
    // Initiative views group by what initiatives have: no members, no start date.
    w.one(&w.ann, "views", "iv", "create", json!({"name": "Goals", "kind": "initiatives", "display": {"grouping": "lead", "ordering": "priority"}})).unwrap();
    assert!(w.one(&w.ann, "views", "iv", "update", json!({"display": {"grouping": "member"}})).unwrap_err().contains("grouping"));
    w.one(&w.ann, "views", "iv", "update", json!({"display": {"grouping": "initiative"}})).unwrap();
    // Issue views keep their own display format, unchecked here.
    w.one(&w.bob, "views", "issues", "create", json!({"name": "Mine", "display": {"grouping": "assignee"}})).unwrap();
}

// MARK: INBOX-27 following a project view

#[tokio::test]
async fn following_a_project_view_tells_you_when_matching_projects_change() {
    let w = world();
    w.one(&w.ann, "projects", "p1", "create", json!({"name": "Sync", "team_ids": [w.eng], "status": "planned"})).unwrap();
    w.one(&w.ann, "projects", "p2", "create", json!({"name": "Docs", "team_ids": [w.eng], "status": "backlog"})).unwrap();
    w.one(&w.ann, "projects", "hidden", "create", json!({"name": "Secret", "team_ids": [w.sec], "status": "planned"})).unwrap();
    let started = json!({"match": "all", "conditions": [{"field": "projectStatus", "op": "in", "values": ["started"]}]});
    w.one(&w.bob, "views", "pv", "create", json!({"name": "In progress", "kind": "projects", "shared": true, "filters": started})).unwrap();
    w.one(&w.bob, "view_subscriptions", "bob-pv", "create", json!({"view_id": "pv"})).unwrap();
    w.one(&w.ann, "view_subscriptions", "ann-pv", "create", json!({"view_id": "pv"})).unwrap();

    // Sync starts: it enters the view.
    w.tick(1000);
    w.one(&w.ann, "projects", "p1", "update", json!({"status": "started"})).unwrap();
    assert_eq!(w.alerts(&w.bob), vec![("project_view_entered".into(), "p1".into(), "pv".into(), vec!["status".to_string()])]);
    assert!(w.alerts(&w.ann).is_empty(), "your own changes never notify you");

    // A watched property of a project in the view changes.
    w.tick(1000);
    w.one(&w.ann, "projects", "p1", "update", json!({"target_date": "2027-03-01", "lead_id": w.cat})).unwrap();
    let last = w.alerts(&w.bob).pop().unwrap();
    assert_eq!((last.0.as_str(), last.3.clone()), ("project_view_changed", vec!["lead_id".to_string(), "target_date".to_string()]));
    // Its description is not news; nor is a project outside the view.
    w.tick(1000);
    w.one(&w.ann, "projects", "p1", "update", json!({"description": "Longer text"})).unwrap();
    w.one(&w.ann, "projects", "p2", "update", json!({"lead_id": w.cat})).unwrap();
    assert_eq!(w.alerts(&w.bob).len(), 2);

    // A new update's health counts as a change.
    w.tick(1000);
    w.one(&w.cat, "project_updates", "u1", "create", json!({"project_id": "p1", "health": "at_risk", "body": "Slipping"})).unwrap();
    let last = w.alerts(&w.bob).pop().unwrap();
    assert_eq!((last.0.as_str(), last.3.clone()), ("project_view_changed", vec!["health".to_string()]));
    // Cat's change notifies Ann too (she follows), but not Cat.
    assert_eq!(w.alerts(&w.ann).len(), 1);

    // Completing it is a change of a project that was in the view.
    w.tick(1000);
    w.one(&w.ann, "projects", "p1", "update", json!({"status": "completed"})).unwrap();
    assert_eq!(w.alerts(&w.bob).pop().unwrap().3, vec!["status".to_string()]);

    // Bob cannot see the private team's project: nothing about it reaches him.
    w.tick(1000);
    w.one(&w.ann, "projects", "hidden", "update", json!({"status": "started"})).unwrap();
    assert!(w.alerts(&w.bob).iter().all(|a| a.1 != "hidden"));

    // Unfollowing stops the alerts.
    w.one(&w.bob, "view_subscriptions", "bob-pv", "delete", json!({})).unwrap();
    let before = w.alerts(&w.bob).len();
    w.tick(1000);
    w.one(&w.ann, "projects", "p2", "update", json!({"status": "started"})).unwrap();
    assert_eq!(w.alerts(&w.bob).len(), before);
}

#[tokio::test]
async fn a_project_view_on_an_initiative_notices_projects_joining_it_and_honours_its_completed_window() {
    let w = world();
    w.enable_initiatives().await;
    w.one(&w.ann, "initiatives", "i1", "create", json!({"name": "Ship apps"})).unwrap();
    w.one(&w.ann, "projects", "p1", "create", json!({"name": "Sync", "team_ids": [w.eng], "status": "started"})).unwrap();
    let filters = json!({"match": "all", "conditions": [{"field": "initiative", "op": "in", "values": ["i1"]}]});
    w.one(&w.bob, "views", "pv", "create", json!({"name": "Ship apps projects", "kind": "projects", "filters": filters, "display": {"completed": "none"}})).unwrap();
    w.one(&w.bob, "view_subscriptions", "bob-pv", "create", json!({"view_id": "pv"})).unwrap();
    w.tick(1000);
    w.one(&w.ann, "initiative_projects", "l1", "create", json!({"initiative_id": "i1", "project_id": "p1"})).unwrap();
    assert_eq!(w.alerts(&w.bob), vec![("project_view_entered".into(), "p1".into(), "pv".into(), vec!["initiative".to_string()])]);
    // With completed projects hidden, a project completed earlier does not enter the view.
    w.one(&w.ann, "projects", "p2", "create", json!({"name": "Old", "team_ids": [w.eng], "status": "completed"})).unwrap();
    w.tick(10 * DAY_MS);
    w.one(&w.ann, "initiative_projects", "l2", "create", json!({"initiative_id": "i1", "project_id": "p2"})).unwrap();
    assert_eq!(w.alerts(&w.bob).len(), 1);
    // Taking a project out of the initiative is a change of a project that was in the view.
    w.one(&w.ann, "initiative_projects", "l1", "delete", json!({})).unwrap();
    assert_eq!(w.alerts(&w.bob).pop().unwrap(), ("project_view_changed".into(), "p1".into(), "pv".into(), vec!["initiative".to_string()]));
    // Initiative views cannot be followed (only issue and project views).
    w.one(&w.bob, "views", "iv", "create", json!({"name": "Goals", "kind": "initiatives"})).unwrap();
    assert!(w.one(&w.bob, "view_subscriptions", "bob-iv", "create", json!({"view_id": "iv"})).unwrap_err().contains("issue and project views"));
}

#[test]
fn the_evaluator_matches_each_project_field() {
    use tangent_server::project_views::{Kind, RowFilter};
    let p = json!({
        "id": "p", "name": "Sync engine", "status": "started", "priority": 2, "lead_id": "u1", "member_ids": ["u2", "u3"],
        "team_ids": ["t1"], "label_ids": [], "health": "at_risk", "start_date": "2027-01-04", "target_date": "2027-03-31",
        "completed_at": null, "canceled_at": null,
    });
    let initiatives = vec!["i1".to_string()];
    let check = |conds: Value| -> bool {
        let f = RowFilter::parse(Kind::Projects, &json!({"match": "all", "conditions": conds})).unwrap();
        f.matches(&p, &initiatives)
    };
    assert!(check(json!([{"field": "projectStatus", "op": "in", "values": ["started", "planned"]}])));
    assert!(check(json!([{"field": "priority", "op": "in", "values": ["2"]}])));
    assert!(check(json!([{"field": "priority", "op": "in", "values": [2]}])), "numbers and strings both name a priority");
    assert!(check(json!([{"field": "lead", "op": "notIn", "values": ["u9"]}])));
    assert!(check(json!([{"field": "member", "op": "in", "values": ["u3"]}])));
    assert!(check(json!([{"field": "label", "op": "in", "values": [null]}])), "no labels matches “none”");
    assert!(check(json!([{"field": "health", "op": "in", "values": ["at_risk"]}])));
    assert!(check(json!([{"field": "startDate", "op": "after", "values": ["2027-01-01"]}])));
    assert!(check(json!([{"field": "targetDate", "op": "before", "values": ["2027-04-01"]}])));
    assert!(check(json!([{"field": "name", "op": "contains", "values": ["ENGINE"]}])));
    assert!(check(json!([{"field": "initiative", "op": "in", "values": ["i1"]}])));
    assert!(!check(json!([{"field": "initiative", "op": "empty"}])));
    assert!(!check(json!([{"field": "projectStatus", "op": "in", "values": ["started"]}, {"field": "lead", "op": "in", "values": ["u9"]}])));
    let any = RowFilter::parse(Kind::Projects, &json!({"match": "any", "conditions": [
        {"field": "projectStatus", "op": "in", "values": ["backlog"]}, {"field": "lead", "op": "in", "values": ["u1"]}]})).unwrap();
    assert!(any.matches(&p, &initiatives));
}

/// A project view on an initiative is one of the initiative's tabs (INIT-14): shared, last in
/// order, and never with a team. Error messages use the right article.
#[tokio::test]
async fn project_views_on_an_initiative_are_its_tabs() {
    let w = world();
    w.enable_initiatives().await;
    w.one(&w.ann, "initiatives", "i1", "create", json!({"name": "Ship apps"})).unwrap();
    w.one(&w.bob, "views", "pv", "create", json!({"name": "x", "kind": "projects", "initiative_id": "i1"})).unwrap();
    assert_eq!(w.row(&w.bob, "views", "pv").unwrap()["shared"], true);
    let e = w.one(&w.bob, "views", "pt", "create", json!({"name": "x", "kind": "projects", "initiative_id": "i1", "team_id": w.eng})).unwrap_err();
    assert!(e.contains("no team") || e.contains("initiative alone"), "{e}");
    // Issue views keep their initiative scope (VIEW-09).
    w.one(&w.bob, "views", "v1", "create", json!({"name": "Ship apps issues", "initiative_id": "i1"})).unwrap();
    // "an initiative filter", not "a initiative filter".
    let e = w.one(&w.bob, "views", "iv", "create", json!({"name": "x", "kind": "initiatives",
        "filters": {"conditions": [{"field": "lead", "op": "in", "values": []}]}})).unwrap_err();
    assert!(e.starts_with("an initiative filter cannot use field 'lead'"), "{e}");
}

/// A closed project with no completion time counts from its last update, as the apps do.
#[test]
fn closed_projects_without_a_completion_time_count_from_their_last_update() {
    use tangent_server::project_views::completed_shown;
    let now = 1_800_000_000_000_i64;
    let ts = |days: i64| tangent_server::time::format_ts(now - days * DAY_MS);
    let closed = |updated: i64| json!({"status": "completed", "completed_at": null, "canceled_at": null, "updated_at": ts(updated)});
    assert!(completed_shown("pastWeek", &closed(3), now));
    assert!(!completed_shown("pastWeek", &closed(10), now), "finished 10 days ago (by its last update): out of the past week");
    assert!(completed_shown("pastMonth", &closed(10), now));
    // A completion time still wins over the update time.
    let mut p = closed(1);
    p["completed_at"] = json!(ts(40));
    assert!(!completed_shown("pastMonth", &p, now));
}
