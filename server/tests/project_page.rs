//! PROJ-14, PROJ-15, PROJ-38: saved views as tabs on a project page and on the workspace
//! Projects page, and the progress graph's events (`project_page.rs`).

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

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const T0: i64 = 1_800_000_000_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
    store.mutate(actor, None, &[m(entity, id, kind, data)]).map(|_| ()).map_err(|e| e.message)
}

fn view(store: &Store, viewer: &str, id: &str) -> Option<Value> {
    store.bootstrap_for(viewer).unwrap()["entities"]["views"].as_array().unwrap().iter().find(|v| v["id"] == id).cloned()
}

/// Ann owns the workspace and is in ENG and SEC (private); Bob is in ENG only; Gus is a guest of OPS.
struct World {
    store: Store,
    ann: String,
    bob: String,
    gus: String,
    eng: String,
    sec: String,
    states: Vec<(String, String)>,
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
    let (sec, _) = seed::create_team(&store, &ann, "SEC", "Secret", "#000").unwrap();
    let (ops, _) = seed::create_team(&store, &ann, "OPS", "Ops", "#000").unwrap();
    one(&store, &ann, "teams", &sec, "update", json!({"private": true})).unwrap();
    one(&store, &ann, "team_members", "bob-eng", "create", json!({"team_id": eng, "user_id": bob})).unwrap();
    one(&store, &ann, "team_members", "gus-ops", "create", json!({"team_id": ops, "user_id": gus})).unwrap();
    World { store, ann, bob, gus, eng, sec, states }
}

#[test]
fn an_issue_view_saved_in_a_project_is_a_shared_tab_ordered_last_and_reorderable() {
    let w = world();
    one(&w.store, &w.ann, "projects", "p1", "create", json!({"name": "Sync", "team_ids": [w.eng]})).unwrap();
    let filters = json!({"match": "all", "conditions": [{"field": "priority", "op": "in", "values": [1]}]});
    // Saved in the project: shared even when the client did not say so, and first.
    one(&w.store, &w.bob, "views", "urgent", "create", json!({"name": "Urgent", "project_id": "p1", "filters": filters})).unwrap();
    one(&w.store, &w.bob, "views", "mine", "create", json!({"name": "Mine", "project_id": "p1"})).unwrap();
    let urgent = view(&w.store, &w.ann, "urgent").expect("Ann sees Bob's project tab");
    assert_eq!(urgent["shared"], json!(true));
    assert_eq!(urgent["kind"], json!("issues"));
    assert_eq!(urgent["project_id"], json!("p1"));
    assert_eq!(urgent["sort_order"], json!(1.0));
    assert_eq!(view(&w.store, &w.ann, "mine").unwrap()["sort_order"], json!(2.0), "a new tab goes last");
    // Another project's tabs count from their own start.
    one(&w.store, &w.ann, "projects", "p2", "create", json!({"name": "Other", "team_ids": [w.eng]})).unwrap();
    one(&w.store, &w.ann, "views", "other", "create", json!({"name": "Other", "project_id": "p2"})).unwrap();
    assert_eq!(view(&w.store, &w.ann, "other").unwrap()["sort_order"], json!(1.0));

    // Anyone who sees the page reorders the shared tabs; only the owner unshares one, and a tab
    // cannot be personal.
    one(&w.store, &w.ann, "views", "mine", "update", json!({"sort_order": 0.5})).unwrap();
    assert_eq!(view(&w.store, &w.bob, "mine").unwrap()["sort_order"], json!(0.5));
    assert!(one(&w.store, &w.bob, "views", "mine", "update", json!({"shared": false})).unwrap_err().contains("shared"));
    assert!(one(&w.store, &w.bob, "views", "x", "create", json!({"name": "X", "project_id": "p1", "shared": false})).unwrap_err().contains("shared"));

    // Rules: a project tab is an issue view, of a project that exists.
    assert!(one(&w.store, &w.bob, "views", "y", "create", json!({"name": "Y", "project_id": "nope"})).unwrap_err().contains("does not exist"));
    assert!(one(&w.store, &w.bob, "views", "z", "create", json!({"name": "Z", "kind": "projects", "project_id": "p1"})).unwrap_err().contains("issue view"));
    assert!(one(&w.store, &w.bob, "views", "k", "create", json!({"name": "K", "kind": "cycles"})).unwrap_err().contains("kind"));
    assert!(one(&w.store, &w.bob, "views", "mine", "update", json!({"kind": "projects"})).unwrap_err().contains("kind"));

    // A deleted project takes no new tabs; once purged from Recently deleted, its tabs go with it.
    one(&w.store, &w.ann, "projects", "p1", "update", json!({"deleted_at": "now"})).unwrap();
    assert!(one(&w.store, &w.bob, "views", "late", "create", json!({"name": "Late", "project_id": "p1"})).unwrap_err().contains("does not exist"));
    assert!(view(&w.store, &w.ann, "urgent").is_some(), "kept while the project can be restored");
    w.store.set_now(Some(T0 + 31 * DAY_MS));
    w.store.tick().unwrap();
    assert!(view(&w.store, &w.ann, "urgent").is_none(), "tabs go with their project");
    assert!(view(&w.store, &w.ann, "other").is_some());
}

#[test]
fn a_project_tab_is_visible_only_to_people_who_see_the_project() {
    let w = world();
    one(&w.store, &w.ann, "projects", "secret", "create", json!({"name": "Secret", "team_ids": [w.sec]})).unwrap();
    one(&w.store, &w.ann, "projects", "open", "create", json!({"name": "Open", "team_ids": [w.eng]})).unwrap();
    one(&w.store, &w.ann, "views", "sv", "create", json!({"name": "Secret bugs", "project_id": "secret"})).unwrap();
    one(&w.store, &w.ann, "views", "ov", "create", json!({"name": "Open bugs", "project_id": "open"})).unwrap();
    assert!(view(&w.store, &w.ann, "sv").is_some());
    assert!(view(&w.store, &w.bob, "sv").is_none(), "Bob is not in the private team");
    assert!(view(&w.store, &w.bob, "ov").is_some());
    assert!(view(&w.store, &w.gus, "ov").is_none(), "a guest of another team does not see it");
    // Nor the op that created it.
    let ops = w.store.ops_for(0, 100_000, &w.bob).unwrap();
    assert!(!ops.iter().any(|o| o.entity == "views" && o.id == "sv"));
    assert!(ops.iter().any(|o| o.entity == "views" && o.id == "ov"));
}

#[test]
fn project_list_views_pin_to_the_workspace_projects_page_in_order() {
    let w = world();
    let filters = json!({"match": "all", "conditions": [{"field": "projectStatus", "op": "in", "values": ["started"]}]});
    one(&w.store, &w.ann, "views", "active", "create", json!({"name": "Active", "kind": "projects", "pinned": true, "filters": filters})).unwrap();
    one(&w.store, &w.bob, "views", "late", "create", json!({"name": "Late", "kind": "projects", "filters": filters})).unwrap();
    let active = view(&w.store, &w.bob, "active").unwrap();
    assert_eq!((active["kind"].clone(), active["pinned"].clone(), active["shared"].clone(), active["sort_order"].clone()), (json!("projects"), json!(true), json!(true), json!(1.0)));
    // An unpinned project view stays personal until it is pinned; pinning puts it last and shares it.
    assert!(view(&w.store, &w.ann, "late").is_none());
    one(&w.store, &w.bob, "views", "late", "update", json!({"pinned": true})).unwrap();
    let late = view(&w.store, &w.ann, "late").unwrap();
    assert_eq!((late["shared"].clone(), late["sort_order"].clone()), (json!(true), json!(2.0)));
    // An issue view cannot be pinned to the Projects page.
    assert!(one(&w.store, &w.ann, "views", "iv", "create", json!({"name": "Issues", "pinned": true})).unwrap_err().contains("project-list"));
    // Kind defaults to issues for older clients.
    one(&w.store, &w.ann, "views", "plain", "create", json!({"name": "Plain"})).unwrap();
    assert_eq!(view(&w.store, &w.ann, "plain").unwrap()["kind"], json!("issues"));
}

#[test]
fn an_older_database_gains_the_view_tab_columns() {
    let dir = std::env::temp_dir().join(format!("tangent-viewtabs-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.db");
    {
        let store = Store::open(path.to_str().unwrap()).unwrap();
        let ann = store.create_user("Ann", None, "#000").unwrap();
        one(&store, &ann, "views", "v1", "create", json!({"name": "Old"})).unwrap();
    }
    {
        // Drop the new columns, as a database made before this change would lack them.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("DROP INDEX IF EXISTS views_project; ALTER TABLE views DROP COLUMN kind; ALTER TABLE views DROP COLUMN project_id; ALTER TABLE views DROP COLUMN pinned; ALTER TABLE views DROP COLUMN sort_order;").unwrap();
    }
    let store = Store::open(path.to_str().unwrap()).unwrap();
    let v = &store.bootstrap().unwrap()["entities"]["views"][0];
    assert_eq!(v["kind"], json!("issues"));
    assert_eq!(v["pinned"], json!(false));
    std::fs::remove_dir_all(&dir).ok();
}

async fn get(store: Arc<Store>, user: &str, path: &str) -> (StatusCode, Value) {
    let token = store.create_token(user, "native").unwrap();
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    let req = Request::builder().uri(path).header("authorization", format!("Bearer {token}")).body(Body::empty()).unwrap();
    let res = router.oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_progress_endpoint_replays_scope_start_and_completion_from_the_op_log() {
    let w = world();
    let state = |n: &str| w.states.iter().find(|(name, _)| name == n).unwrap().1.clone();
    one(&w.store, &w.ann, "teams", &w.eng, "update", json!({"estimates_enabled": true})).unwrap();
    one(&w.store, &w.ann, "projects", "p", "create", json!({"name": "Sync", "team_ids": [w.eng]})).unwrap();
    one(&w.store, &w.ann, "projects", "q", "create", json!({"name": "Secret", "team_ids": [w.eng, w.sec]})).unwrap();
    // Day 0: two issues in scope. Day 3: one starts. Day 8: it completes, a third joins.
    one(&w.store, &w.ann, "issues", "a", "create", json!({"team_id": w.eng, "title": "A", "state_id": state("Todo"), "project_id": "p", "estimate": 3})).unwrap();
    one(&w.store, &w.ann, "issues", "b", "create", json!({"team_id": w.eng, "title": "B", "state_id": state("Todo"), "project_id": "p"})).unwrap();
    one(&w.store, &w.ann, "issues", "elsewhere", "create", json!({"team_id": w.eng, "title": "Not in it", "state_id": state("Todo")})).unwrap();
    w.store.set_now(Some(T0 + 3 * DAY_MS));
    one(&w.store, &w.ann, "issues", "a", "update", json!({"state_id": state("In Progress")})).unwrap();
    one(&w.store, &w.ann, "issues", "a", "update", json!({"title": "A, renamed"})).unwrap();
    w.store.set_now(Some(T0 + 8 * DAY_MS));
    one(&w.store, &w.ann, "issues", "a", "update", json!({"state_id": state("Done")})).unwrap();
    one(&w.store, &w.ann, "issues", "elsewhere", "update", json!({"project_id": "p"})).unwrap();
    // Day 9: B leaves the project.
    w.store.set_now(Some(T0 + 9 * DAY_MS));
    one(&w.store, &w.ann, "issues", "b", "update", json!({"project_id": null})).unwrap();
    // A private-team issue in the shared project.
    let (sec_team, sec_states) = (w.sec.clone(), w.store.bootstrap().unwrap()["entities"]["workflow_states"].as_array().unwrap().iter().find(|s| s["team_id"] == w.sec && s["name"] == "Todo").unwrap()["id"].clone());
    one(&w.store, &w.ann, "issues", "hidden", "create", json!({"team_id": sec_team, "title": "Hidden", "state_id": sec_states, "project_id": "q"})).unwrap();
    one(&w.store, &w.ann, "issues", "shown", "create", json!({"team_id": w.eng, "title": "Shown", "state_id": state("Todo"), "project_id": "q"})).unwrap();

    let store = Arc::new(w.store);
    let (status, body) = get(store.clone(), &w.ann, "/api/projects/p/progress").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let events = body["events"].as_array().unwrap();
    let summary: Vec<(String, bool, bool, bool)> = events
        .iter()
        .map(|e| (e["issue_id"].as_str().unwrap().to_string(), e["in_scope"].as_bool().unwrap(), e["started"].as_bool().unwrap(), e["completed"].as_bool().unwrap()))
        .collect();
    // The rename is not an event; "elsewhere" starts when it joins.
    assert_eq!(
        summary,
        vec![
            ("a".into(), true, false, false),
            ("b".into(), true, false, false),
            ("a".into(), true, true, false),
            ("a".into(), true, true, true),
            ("elsewhere".into(), true, false, false),
            ("b".into(), false, false, false),
        ]
    );
    assert_eq!(events[0]["estimate"], json!(3));
    assert!(events[3]["at"].as_str().unwrap() > events[2]["at"].as_str().unwrap());

    // Bob sees project q but not the private team's issue in it.
    let (_, q) = get(store.clone(), &w.bob, "/api/projects/q/progress").await;
    let ids: Vec<&str> = q["events"].as_array().unwrap().iter().map(|e| e["issue_id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["shown"]);
    // A guest of another team does not see the project at all.
    let (status, _) = get(store.clone(), &w.gus, "/api/projects/p/progress").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_demo_apps_project_has_weeks_of_history_to_graph() {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    auth::set_role(&store, &admin, "owner").unwrap();
    seed::demo(&store, &admin).unwrap();
    let boot = store.bootstrap().unwrap();
    let pid = boot["entities"]["projects"].as_array().unwrap().iter().find(|p| p["name"] == "Native apps beta").unwrap()["id"].as_str().unwrap().to_string();
    let store = Arc::new(store);
    let (status, body) = get(store, &admin, &format!("/api/projects/{pid}/progress")).await;
    assert_eq!(status, StatusCode::OK);
    let events = body["events"].as_array().unwrap();
    let at = |e: &Value| tangent_server::time::parse_ts(e["at"].as_str().unwrap()).unwrap();
    // The seed plays the apps team's weeks forward after creating today's issues, so take the range.
    let span = events.iter().map(at).max().unwrap() - events.iter().map(at).min().unwrap();
    assert!(span >= 14 * DAY_MS, "the replay spans at least two weeks, got {} days", span / DAY_MS);
    assert!(events.iter().filter(|e| e["completed"] == json!(true)).count() >= 5, "work completed along the way");
}

#[test]
fn the_progress_lookup_reads_only_the_projects_issues() {
    let store = Store::open_memory().unwrap();
    let plan = store.with_conn(|c| {
        let mut stmt = c.prepare(&format!("EXPLAIN QUERY PLAN {}", tangent_server::project_page::PROGRESS_SQL)).unwrap();
        stmt.query_map(["p"], |r| r.get::<_, String>(3)).unwrap().map(Result::unwrap).collect::<Vec<_>>().join("\n")
    });
    // No pass over the op log (nor over all public or all issue ops): every read of it is by
    // (entity, entity_id), one issue at a time.
    let reads: Vec<&str> = plan.lines().filter(|l| l.contains(" ops ") || l.ends_with(" ops")).collect();
    assert!(!reads.is_empty(), "{plan}");
    for r in reads {
        assert!(r.contains("USING INDEX ops_entity (entity=? AND entity_id=?)"), "{plan}");
    }
}

#[tokio::test]
async fn an_issue_that_left_the_project_is_still_replayed_after_an_upgrade() {
    let dir = std::env::temp_dir().join(format!("tangent-progress-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    let ann = {
        let store = Store::open(path.to_str().unwrap()).unwrap();
        store.set_now(Some(T0));
        let ann = store.create_user("Ann", Some("ann@example.com"), "#123").unwrap();
        auth::set_role(&store, &ann, "owner").unwrap();
        let (eng, states) = seed::create_team(&store, &ann, "ENG", "Engineering", "#000").unwrap();
        let todo = states.iter().find(|(n, _)| n == "Todo").unwrap().1.clone();
        one(&store, &ann, "projects", "p", "create", json!({"name": "Sync", "team_ids": [eng]})).unwrap();
        one(&store, &ann, "issues", "gone", "create", json!({"team_id": eng, "title": "Gone", "state_id": todo, "project_id": "p"})).unwrap();
        store.set_now(Some(T0 + DAY_MS));
        one(&store, &ann, "issues", "gone", "update", json!({"project_id": null})).unwrap();
        ann
    };
    {
        // A database from before the lookup table.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("DROP TABLE IF EXISTS project_issue_history;").unwrap();
    }
    let store = Arc::new(Store::open(path.to_str().unwrap()).unwrap());
    let (status, body) = get(store.clone(), &ann, "/api/projects/p/progress").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let summary: Vec<(String, bool)> = body["events"].as_array().unwrap().iter().map(|e| (e["issue_id"].as_str().unwrap().to_string(), e["in_scope"].as_bool().unwrap())).collect();
    assert_eq!(summary, vec![("gone".into(), true), ("gone".into(), false)], "it joined, then left");
    std::fs::remove_dir_all(&dir).ok();
}
