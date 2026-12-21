//! INS-12 to INS-18: dashboards and their tiles (`dashboards.rs`) and the spreadsheet analytics
//! feed (`analytics_feed.rs`).
//!
//! - Dashboard-wide filters and per-tile filters are resolved when saved: "My teams" and
//!   "Current user" become the saver's teams and id, never re-resolved per viewer.
//! - The tile data is computed on the server, once, and cached until someone refreshes it.
//! - A dashboard lives in the workspace, in a team or in its owner's personal area; workspace
//!   (and public-team) dashboards leave out private-team data.
//! - The analytics feed is an hourly-refreshed CSV/XLSX copy of public-team issues and projects.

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

const MIN_MS: i64 = 60 * 1000;
const T0: i64 = 1_800_000_000_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) {
    store.mutate(actor, None, &[m(entity, id, kind, data)]).map_err(|e| e.message).unwrap();
}

fn refused(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> String {
    store.mutate(actor, None, &[m(entity, id, kind, data)]).err().map(|e| e.message).expect("the write should be refused")
}

fn row(store: &Store, entity: &str, id: &str) -> Value {
    store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null)
}

fn sees(store: &Store, user: &str, entity: &str, id: &str) -> bool {
    store.bootstrap_for(user).unwrap()["entities"][entity].as_array().into_iter().flatten().any(|r| r["id"] == id)
}

async fn call(store: &Arc<Store>, user: Option<&str>, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(u) = user {
        let token = store.create_token(u, "native").unwrap();
        req = req.header("authorization", format!("Bearer {token}"));
    }
    let req = req.header("content-type", "application/json").body(body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty)).unwrap();
    let res = router.oneshot(req).await.unwrap();
    let status = res.status();
    (status, res.into_body().collect().await.unwrap().to_bytes().to_vec())
}

async fn json_call(store: &Arc<Store>, user: Option<&str>, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (s, b) = call(store, user, method, uri, body).await;
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

/// Tile id → sorted issue ids, as `GET /api/dashboards/{id}/data` returns them.
async fn data(store: &Arc<Store>, user: &str, dashboard: &str) -> Value {
    let (s, body) = json_call(store, Some(user), "GET", &format!("/api/dashboards/{dashboard}/data"), None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    body
}

fn ids(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = v.as_array().unwrap_or(&vec![]).iter().filter_map(|i| i.as_str().map(str::to_string)).collect();
    out.sort();
    out
}

struct World {
    store: Store,
    ann: String,
    bob: String,
    gus: String,
    eng: String,
    sec: String,
    eng_states: Vec<(String, String)>,
    sec_states: Vec<(String, String)>,
}

/// Ann (owner) is in ENG and the private SEC; Bob (member) is in ENG only; Gus is a guest of ENG.
fn world() -> World {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let ann = store.create_user("Ann", Some("ann@example.com"), "#123").unwrap();
    auth::set_role(&store, &ann, "owner").unwrap();
    let bob = store.create_user("Bob", Some("bob@example.com"), "#123").unwrap();
    auth::set_role(&store, &bob, "member").unwrap();
    let gus = store.create_user("Gus", Some("gus@example.com"), "#123").unwrap();
    auth::set_role(&store, &gus, "guest").unwrap();
    let (eng, eng_states) = seed::create_team(&store, &ann, "ENG", "Engineering", "#000").unwrap();
    let (sec, sec_states) = seed::create_team(&store, &ann, "SEC", "Secret", "#000").unwrap();
    one(&store, &ann, "teams", &sec, "update", json!({"private": true}));
    one(&store, &ann, "team_members", "bob-eng", "create", json!({"team_id": eng, "user_id": bob}));
    one(&store, &ann, "team_members", "gus-eng", "create", json!({"team_id": eng, "user_id": gus}));
    World { store, ann, bob, gus, eng, sec, eng_states, sec_states }
}

fn state(states: &[(String, String)], name: &str) -> String {
    states.iter().find(|(n, _)| n == name).unwrap().1.clone()
}

// MARK: INS-14, INS-15: filters resolved at save time

#[test]
fn dashboard_and_tile_filters_resolve_my_teams_and_the_current_user_when_saved() {
    let w = world();
    let s = &w.store;
    let dynamic = json!({"match": "all", "conditions": [
        {"field": "team", "op": "in", "values": ["@myTeams"]},
        {"field": "assignee", "op": "in", "values": ["@me"]},
    ]});
    one(s, &w.ann, "dashboards", "d1", "create", json!({"name": "Delivery", "filters": dynamic}));
    let d = row(s, "dashboards", "d1");
    let teams = ids(&d["filters"]["conditions"][0]["values"]);
    let mut ann_teams = vec![w.eng.clone(), w.sec.clone()];
    ann_teams.sort();
    assert_eq!(teams, ann_teams, "My teams became Ann's teams when she saved: {d}");
    assert_eq!(d["filters"]["conditions"][1]["values"], json!([w.ann]), "Current user became Ann");
    assert_eq!(d["owner_id"], json!(w.ann), "the creator owns it");
    assert_eq!(d["creator_id"], json!(w.ann));

    // A tile's own filters (copied from a view) are resolved the same way, for whoever saves.
    one(s, &w.bob, "dashboard_tiles", "t1", "create", json!({"dashboard_id": "d1", "title": "Mine", "spec": {"measure": "count", "slice": "status"}, "filters": {"conditions": [{"field": "team", "op": "in", "values": ["@myTeams"]}]}}));
    let t = row(s, "dashboard_tiles", "t1");
    assert_eq!(t["filters"]["conditions"][0]["values"], json!([w.eng]), "Bob saved it: his teams, not Ann's: {t}");
    assert_eq!(t["format"], json!("chart"), "a tile is a chart unless told otherwise");

    // Bob edits the dashboard filters: they now hold Bob's values.
    one(s, &w.bob, "dashboards", "d1", "update", json!({"filters": {"conditions": [{"field": "assignee", "op": "in", "values": ["@me"]}]}}));
    assert_eq!(row(s, "dashboards", "d1")["filters"]["conditions"][0]["values"], json!([w.bob]));

    // Hidden once saved: a flag; the filters still apply.
    one(s, &w.ann, "dashboards", "d1", "update", json!({"filters_hidden": true}));
    assert_eq!(row(s, "dashboards", "d1")["filters_hidden"], json!(true));

    // Bad shapes are refused.
    assert!(refused(s, &w.ann, "dashboards", "d2", "create", json!({"name": "X", "filters": {"conditions": [{"field": "nope", "op": "in"}]}})).contains("filter"));
    assert!(refused(s, &w.ann, "dashboard_tiles", "t2", "create", json!({"dashboard_id": "d1", "format": "pie"})).contains("format"));
    assert!(refused(s, &w.ann, "dashboards", "d3", "create", json!({"name": "  "})).contains("name"));
    assert!(refused(s, &w.ann, "dashboard_tiles", "t3", "create", json!({"dashboard_id": "missing"})).contains("does not exist"));
}

#[tokio::test]
async fn per_tile_filters_layer_on_top_of_the_dashboard_filters() {
    let w = world();
    let s = &w.store;
    one(s, &w.ann, "labels", "bug", "create", json!({"name": "Bug", "color": "#f00"}));
    let todo = state(&w.eng_states, "Todo");
    one(s, &w.ann, "issues", "a", "create", json!({"team_id": w.eng, "title": "Crash", "state_id": todo, "priority": 1, "label_ids": ["bug"]}));
    one(s, &w.ann, "issues", "b", "create", json!({"team_id": w.eng, "title": "Glitch", "state_id": todo, "priority": 3, "label_ids": ["bug"]}));
    one(s, &w.ann, "issues", "c", "create", json!({"team_id": w.eng, "title": "Idea", "state_id": todo, "priority": 1}));
    one(s, &w.ann, "dashboards", "d", "create", json!({"name": "Bugs", "filters": {"conditions": [{"field": "label", "op": "in", "values": ["bug"]}]}}));
    one(s, &w.ann, "dashboard_tiles", "all", "create", json!({"dashboard_id": "d", "title": "All bugs", "spec": {"measure": "count", "slice": "status"}}));
    one(s, &w.ann, "dashboard_tiles", "urgent", "create", json!({"dashboard_id": "d", "title": "Urgent bugs", "format": "metric", "spec": {"measure": "count", "slice": "none"}, "filters": {"conditions": [{"field": "priority", "op": "in", "values": ["1"]}]}}));
    let store = Arc::new(w.store);
    let body = data(&store, &w.bob, "d").await;
    assert_eq!(ids(&body["tiles"]["all"]), vec!["a", "b"], "the dashboard filter applies to every tile: {body}");
    assert_eq!(ids(&body["tiles"]["urgent"]), vec!["a"], "a tile's own filter narrows only that tile");
}

// MARK: INS-16, INS-17: placement, owner, private-team data

#[tokio::test]
async fn workspace_dashboards_leave_out_private_team_data_unless_in_that_team_or_personal() {
    let w = world();
    let s = &w.store;
    one(s, &w.ann, "issues", "pub", "create", json!({"team_id": w.eng, "title": "Public", "state_id": state(&w.eng_states, "Todo")}));
    one(s, &w.ann, "issues", "priv", "create", json!({"team_id": w.sec, "title": "Secret", "state_id": state(&w.sec_states, "Todo")}));
    one(s, &w.ann, "dashboards", "d", "create", json!({"name": "Everything"}));
    one(s, &w.ann, "dashboard_tiles", "t", "create", json!({"dashboard_id": "d", "spec": {"measure": "count", "slice": "team"}}));
    let store = Arc::new(w.store);
    assert_eq!(ids(&data(&store, &w.ann, "d").await["tiles"]["t"]), vec!["pub"], "a workspace dashboard leaves SEC out, even for Ann who is in it");

    // A public team's dashboard leaves it out too.
    one(&store, &w.ann, "dashboards", "d", "update", json!({"team_id": w.eng}));
    assert_eq!(ids(&data(&store, &w.ann, "d").await["tiles"]["t"]), vec!["pub"]);

    // In SEC: SEC's data is in (only SEC's members see the dashboard).
    one(&store, &w.ann, "dashboards", "d", "update", json!({"team_id": w.sec}));
    assert_eq!(ids(&data(&store, &w.ann, "d").await["tiles"]["t"]), vec!["priv", "pub"]);
    assert!(!sees(&store, &w.bob, "dashboards", "d"), "Bob is not in SEC");
    assert!(!sees(&store, &w.bob, "dashboard_tiles", "t"), "nor its tiles");
    let (code, _) = json_call(&store, Some(&w.bob), "GET", "/api/dashboards/d/data", None).await;
    assert_eq!(code, StatusCode::NOT_FOUND, "Bob can't read its data either");

    // Personal: Ann's own private teams are in.
    one(&store, &w.ann, "dashboards", "d", "update", json!({"team_id": null, "personal": true}));
    assert_eq!(ids(&data(&store, &w.ann, "d").await["tiles"]["t"]), vec!["priv", "pub"]);
}

#[test]
fn placement_decides_who_sees_a_dashboard_and_the_owner_can_be_reassigned() {
    let w = world();
    let s = &w.store;
    one(s, &w.ann, "dashboards", "d", "create", json!({"name": "Mine", "personal": true}));
    one(s, &w.ann, "dashboard_tiles", "t", "create", json!({"dashboard_id": "d", "spec": {}}));
    assert!(sees(s, &w.ann, "dashboards", "d") && sees(s, &w.ann, "dashboard_tiles", "t"));
    assert!(!sees(s, &w.bob, "dashboards", "d"), "a personal dashboard is its owner's alone");
    assert!(!sees(s, &w.bob, "dashboard_tiles", "t"), "and so are its tiles");
    assert!(refused(s, &w.bob, "dashboards", "d", "update", json!({"name": "Hijack"})).contains("does not exist"));
    assert!(refused(s, &w.bob, "dashboard_tiles", "t2", "create", json!({"dashboard_id": "d"})).contains("does not exist"));
    assert!(refused(s, &w.ann, "dashboards", "d", "update", json!({"owner_id": w.bob})).contains("personal"));
    assert!(refused(s, &w.ann, "dashboards", "d", "update", json!({"personal": true, "team_id": w.eng})).contains("personal"));

    // Move to the workspace: everyone but guests sees it and its tiles.
    one(s, &w.ann, "dashboards", "d", "update", json!({"personal": false}));
    assert!(sees(s, &w.bob, "dashboards", "d") && sees(s, &w.bob, "dashboard_tiles", "t"));
    assert!(!sees(s, &w.gus, "dashboards", "d"), "workspace dashboards are kept from guests");
    // Move to ENG: still not guests (a dashboard spans teams).
    one(s, &w.ann, "dashboards", "d", "update", json!({"team_id": w.eng}));
    assert!(sees(s, &w.bob, "dashboards", "d"));
    assert!(!sees(s, &w.gus, "dashboards", "d"));
    assert_eq!(row(s, "dashboard_tiles", "t")["team_id"], json!(w.eng), "a tile follows its dashboard's place");
    // Only its owner makes it personal again (it becomes hers).
    assert!(refused(s, &w.bob, "dashboards", "d", "update", json!({"team_id": null, "personal": true})).contains("owner"));

    // Reassign: Bob is not the owner nor an admin.
    assert!(refused(s, &w.bob, "dashboards", "d", "update", json!({"owner_id": w.bob})).contains("owner"));
    assert!(refused(s, &w.ann, "dashboards", "d", "update", json!({"owner_id": w.gus})).contains("member"));
    one(s, &w.ann, "dashboards", "d", "update", json!({"owner_id": w.bob}));
    assert_eq!(row(s, "dashboards", "d")["owner_id"], json!(w.bob));
    // The new owner must see the team it lives in.
    one(s, &w.bob, "dashboards", "d", "update", json!({"owner_id": w.ann}));
    one(s, &w.ann, "dashboards", "d", "update", json!({"team_id": w.sec}));
    assert_eq!(row(s, "dashboards", "d")["team_id"], json!(w.sec));
    assert!(refused(s, &w.ann, "dashboards", "d", "update", json!({"owner_id": w.bob})).contains("cannot see"));

    // Deleting: the owner or an admin; tiles go with it.
    one(s, &w.ann, "dashboards", "d", "update", json!({"team_id": null}));
    assert!(refused(s, &w.bob, "dashboards", "d", "delete", json!({})).contains("owner"));
    one(s, &w.ann, "dashboards", "d", "delete", json!({}));
    assert!(row(s, "dashboard_tiles", "t").is_null());
}

// MARK: INS-16: manual refresh

#[tokio::test]
async fn tile_data_is_computed_once_and_kept_until_someone_refreshes_it() {
    let w = world();
    let todo = state(&w.eng_states, "Todo");
    one(&w.store, &w.ann, "issues", "a", "create", json!({"team_id": w.eng, "title": "One", "state_id": todo}));
    one(&w.store, &w.ann, "dashboards", "d", "create", json!({"name": "Load"}));
    one(&w.store, &w.ann, "dashboard_tiles", "t", "create", json!({"dashboard_id": "d", "spec": {"measure": "count", "slice": "none"}}));
    let store = Arc::new(w.store);
    let first = data(&store, &w.bob, "d").await;
    assert_eq!(ids(&first["tiles"]["t"]), vec!["a"]);
    let computed = first["computed_at"].as_str().unwrap().to_string();

    store.set_now(Some(T0 + 5 * MIN_MS));
    one(&store, &w.ann, "issues", "b", "create", json!({"team_id": w.eng, "title": "Two", "state_id": todo}));
    let cached = data(&store, &w.ann, "d").await;
    assert_eq!(ids(&cached["tiles"]["t"]), vec!["a"], "not per viewer, not live: the data waits for a refresh");
    assert_eq!(cached["computed_at"].as_str(), Some(computed.as_str()));

    // Refresh data: any value sent becomes the server's time; the next read recomputes.
    one(&store, &w.bob, "dashboards", "d", "update", json!({"refreshed_at": "1999-01-01T00:00:00.000Z"}));
    let at = row(&store, "dashboards", "d")["refreshed_at"].as_str().unwrap().to_string();
    assert_eq!(tangent_server::time::parse_ts(&at), Some(T0 + 5 * MIN_MS), "stamped by the server");
    let fresh = data(&store, &w.ann, "d").await;
    assert_eq!(ids(&fresh["tiles"]["t"]), vec!["a", "b"]);
    assert_ne!(fresh["computed_at"].as_str(), Some(computed.as_str()));

    // Changing a tile's filters recomputes at once (it is a different question).
    one(&store, &w.ann, "dashboard_tiles", "t", "update", json!({"filters": {"conditions": [{"field": "title", "op": "contains", "values": ["Two"]}]}}));
    assert_eq!(ids(&data(&store, &w.ann, "d").await["tiles"]["t"]), vec!["b"]);
}

// MARK: INS-18: the analytics feed

#[tokio::test]
async fn the_analytics_feed_is_an_hourly_copy_of_public_issues_and_projects() {
    let w = world();
    let todo = state(&w.eng_states, "Todo");
    one(&w.store, &w.ann, "issues", "a", "create", json!({"team_id": w.eng, "title": "Crash on save", "state_id": todo}));
    one(&w.store, &w.ann, "issues", "s", "create", json!({"team_id": w.sec, "title": "Secret thing", "state_id": state(&w.sec_states, "Todo")}));
    one(&w.store, &w.ann, "projects", "p1", "create", json!({"name": "Native apps", "team_ids": [w.eng]}));
    one(&w.store, &w.ann, "projects", "p2", "create", json!({"name": "Hidden plan", "team_ids": [w.sec]}));
    let store = Arc::new(w.store);

    // Admins only.
    let (code, _) = json_call(&store, Some(&w.bob), "POST", "/api/admin/analytics-feed", Some(json!({"enabled": true}))).await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    let (code, on) = json_call(&store, Some(&w.ann), "POST", "/api/admin/analytics-feed", Some(json!({"enabled": true, "include_projects": true}))).await;
    assert_eq!(code, StatusCode::OK, "{on}");
    assert_eq!(on["issues"], json!(1), "one public issue: {on}");
    assert_eq!(on["projects"], json!(1));
    let issues_url = on["urls"]["issues_csv"].as_str().unwrap().to_string();
    let path = |u: &str| u.trim_start_matches("http://tangent.test").to_string();

    let (code, csv) = call(&store, None, "GET", &path(&issues_url), None).await;
    assert_eq!(code, StatusCode::OK);
    let csv = String::from_utf8(csv).unwrap();
    assert!(csv.starts_with("ID,Team,Title"), "{csv}");
    assert!(csv.contains("Crash on save"));
    assert!(!csv.contains("Secret thing"), "private-team issues never leave");
    let (_, pcsv) = call(&store, None, "GET", &path(on["urls"]["projects_csv"].as_str().unwrap()), None).await;
    let pcsv = String::from_utf8(pcsv).unwrap();
    assert!(pcsv.contains("Native apps") && !pcsv.contains("Hidden plan"), "{pcsv}");
    let (code, xlsx) = call(&store, None, "GET", &path(on["urls"]["xlsx"].as_str().unwrap()), None).await;
    assert_eq!(code, StatusCode::OK);
    assert!(xlsx.starts_with(b"PK\x03\x04"), "an XLSX is a zip");
    let text = String::from_utf8_lossy(&xlsx);
    assert!(text.contains("xl/worksheets/sheet1.xml") && text.contains("Crash on save") && text.contains("Native apps"));

    // A change waits for the hourly refresh.
    store.set_now(Some(T0 + 10 * MIN_MS));
    one(&store, &w.ann, "issues", "a", "update", json!({"title": "Crash on export"}));
    store.tick().unwrap();
    let (_, csv) = call(&store, None, "GET", &path(&issues_url), None).await;
    assert!(String::from_utf8(csv).unwrap().contains("Crash on save"), "within the hour the copy stays as it was");
    store.set_now(Some(T0 + 61 * MIN_MS));
    store.tick().unwrap();
    let (_, csv) = call(&store, None, "GET", &path(&issues_url), None).await;
    assert!(String::from_utf8(csv).unwrap().contains("Crash on export"), "an hour later the tick refreshed it");
    let (_, status) = json_call(&store, Some(&w.ann), "GET", "/api/admin/analytics-feed", None).await;
    let refreshed = status["refreshed_at"].as_str().unwrap().to_string();
    assert_eq!(tangent_server::time::parse_ts(&refreshed), Some(T0 + 61 * MIN_MS));
    // Nothing changed: another hour passes without a refresh.
    store.set_now(Some(T0 + 125 * MIN_MS));
    store.tick().unwrap();
    let (_, status) = json_call(&store, Some(&w.ann), "GET", "/api/admin/analytics-feed", None).await;
    assert_eq!(status["refreshed_at"].as_str(), Some(refreshed.as_str()), "skipped when nothing in the workspace changed");

    // Update now.
    one(&store, &w.ann, "issues", "a", "update", json!({"title": "Crash on print"}));
    let (code, _) = json_call(&store, Some(&w.ann), "POST", "/api/admin/analytics-feed/refresh", None).await;
    assert_eq!(code, StatusCode::OK);
    let (_, csv) = call(&store, None, "GET", &path(&issues_url), None).await;
    assert!(String::from_utf8(csv).unwrap().contains("Crash on print"));

    // A new address: the old one stops working.
    let (_, rotated) = json_call(&store, Some(&w.ann), "POST", "/api/admin/analytics-feed/rotate", None).await;
    assert_ne!(rotated["urls"]["issues_csv"].as_str(), Some(issues_url.as_str()));
    assert_eq!(call(&store, None, "GET", &path(&issues_url), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&store, None, "GET", &path(rotated["urls"]["issues_csv"].as_str().unwrap()), None).await.0, StatusCode::OK);

    // Off: the address answers 404.
    let (_, off) = json_call(&store, Some(&w.ann), "POST", "/api/admin/analytics-feed", Some(json!({"enabled": false}))).await;
    assert_eq!(off["enabled"], json!(false));
    assert_eq!(call(&store, None, "GET", &path(rotated["urls"]["issues_csv"].as_str().unwrap()), None).await.0, StatusCode::NOT_FOUND);

    let types: Vec<String> = store
        .with_conn(|c| c.prepare("SELECT type FROM audit_events WHERE type LIKE 'analytics_feed.%' ORDER BY id")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>())
        .unwrap();
    assert_eq!(types, vec!["analytics_feed.enabled", "analytics_feed.refreshed", "analytics_feed.rotated", "analytics_feed.disabled"]);
}

// MARK: wave 19 fixes

/// Only the owner or an admin moves a dashboard, and only to a place its owner sees: anyone who
/// saw it could otherwise move it into a team its owner isn't in, and the owner lost it.
#[test]
fn only_the_owner_or_an_admin_moves_a_dashboard_and_only_where_its_owner_sees() {
    let w = world();
    let s = &w.store;
    let cy = s.create_user("Cy", Some("cy@example.com"), "#123").unwrap();
    auth::set_role(s, &cy, "member").unwrap();
    one(s, &w.ann, "team_members", "cy-eng", "create", json!({"team_id": w.eng, "user_id": cy}));
    one(s, &w.ann, "team_members", "cy-sec", "create", json!({"team_id": w.sec, "user_id": cy}));
    one(s, &w.bob, "dashboards", "d", "create", json!({"name": "Bob's"}));
    assert!(sees(s, &cy, "dashboards", "d"), "Cy sees Bob's workspace dashboard");
    // The verifier's repro: Cy moves it into SEC, which Bob can't see.
    assert!(refused(s, &cy, "dashboards", "d", "update", json!({"team_id": w.sec})).contains("only the owner or an admin"));
    assert!(refused(s, &cy, "dashboards", "d", "update", json!({"team_id": w.eng})).contains("only the owner or an admin"));
    assert!(sees(s, &w.bob, "dashboards", "d"));
    // An admin may move it, but not where its owner can't follow; nor may the owner.
    assert!(refused(s, &w.ann, "dashboards", "d", "update", json!({"team_id": w.sec})).contains("owner cannot see"));
    let why = refused(s, &w.bob, "dashboards", "d", "update", json!({"team_id": w.sec}));
    assert!(why.contains("cannot see") || why.contains("access to that team"), "{why}");
    one(s, &w.ann, "dashboards", "d", "update", json!({"team_id": w.eng}));
    assert_eq!(row(s, "dashboards", "d")["team_id"], json!(w.eng));
    one(s, &w.bob, "dashboards", "d", "update", json!({"team_id": null}));
    // Handing it to someone who sees SEC and moving it there in one write is fine for an admin.
    one(s, &w.ann, "dashboards", "d", "update", json!({"team_id": w.sec, "owner_id": cy}));
    assert_eq!(row(s, "dashboards", "d")["owner_id"], json!(cy));
    // Renaming stays open to everyone who sees it.
    one(s, &cy, "dashboards", "d", "update", json!({"name": "Renamed"}));
}

/// The cached data goes with its dashboard, and an issue moved into a private team leaves the
/// data at once, before any refresh.
#[tokio::test]
async fn cached_data_goes_with_its_dashboard_and_rechecks_each_issues_team() {
    let w = world();
    let todo = state(&w.eng_states, "Todo");
    one(&w.store, &w.ann, "issues", "a", "create", json!({"team_id": w.eng, "title": "One", "state_id": todo}));
    one(&w.store, &w.ann, "issues", "b", "create", json!({"team_id": w.eng, "title": "Two", "state_id": todo}));
    one(&w.store, &w.ann, "dashboards", "d", "create", json!({"name": "Load"}));
    one(&w.store, &w.ann, "dashboard_tiles", "t", "create", json!({"dashboard_id": "d", "spec": {"measure": "count", "slice": "none"}}));
    one(&w.store, &w.ann, "dashboards", "e", "create", json!({"name": "In ENG", "team_id": w.eng}));
    one(&w.store, &w.ann, "dashboard_tiles", "te", "create", json!({"dashboard_id": "e", "spec": {}}));
    let store = Arc::new(w.store);
    assert_eq!(ids(&data(&store, &w.bob, "d").await["tiles"]["t"]), vec!["a", "b"]);
    data(&store, &w.bob, "e").await;
    let cached = |id: &str| -> i64 { store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM dashboard_data WHERE dashboard_id = ?1", [id], |r| r.get(0))).unwrap() };
    assert_eq!((cached("d"), cached("e")), (1, 1));

    // b moves into the private SEC: gone for Bob, who isn't in SEC, and for Ann, who is (a
    // workspace dashboard never shows private-team issues), without a refresh.
    one(&store, &w.ann, "issues", "b", "update", json!({"team_id": w.sec, "state_id": state(&w.sec_states, "Todo")}));
    assert_eq!(ids(&data(&store, &w.bob, "d").await["tiles"]["t"]), vec!["a"], "the cached team map was stale");
    assert_eq!(ids(&data(&store, &w.ann, "d").await["tiles"]["t"]), vec!["a"]);

    // Deleting the dashboard, or its team, deletes its cached data.
    one(&store, &w.ann, "dashboards", "d", "delete", json!({}));
    assert_eq!(cached("d"), 0, "no cache row outlives its dashboard");
    store.with_conn(|c| c.execute("DELETE FROM dashboards WHERE id = 'e'", [])).unwrap();
    assert_eq!(cached("e"), 0);
}

/// "My teams" resolved when saved names the saver's private teams; a reader who can't see one
/// gets the row without it.
#[test]
fn saved_filters_name_only_the_teams_each_reader_sees() {
    let w = world();
    let s = &w.store;
    let mine = json!({"conditions": [{"field": "team", "op": "in", "values": ["@myTeams"]}]});
    one(s, &w.ann, "dashboards", "d", "create", json!({"name": "Delivery", "filters": mine}));
    one(s, &w.ann, "dashboard_tiles", "t", "create", json!({"dashboard_id": "d", "spec": {}, "filters": {"match": "any", "conditions": [], "groups": [mine]}}));
    let mut both = vec![w.eng.clone(), w.sec.clone()];
    both.sort();
    assert_eq!(ids(&row(s, "dashboards", "d")["filters"]["conditions"][0]["values"]), both, "stored as saved");
    let read = |user: &str, entity: &str, id: &str| -> Value { s.bootstrap_for(user).unwrap()["entities"][entity].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap() };
    assert_eq!(read(&w.bob, "dashboards", "d")["filters"]["conditions"][0]["values"], json!([w.eng]), "Bob isn't in SEC: its id never reaches him");
    assert_eq!(read(&w.bob, "dashboard_tiles", "t")["filters"]["groups"][0]["conditions"][0]["values"], json!([w.eng]), "nor through a tile's nested group");
    assert_eq!(ids(&read(&w.ann, "dashboards", "d")["filters"]["conditions"][0]["values"]), both, "Ann sees both");
    // The ops Bob syncs are trimmed the same way.
    one(s, &w.ann, "dashboards", "d", "update", json!({"name": "Delivery 2"}));
    let ops = s.ops_for(0, 100_000, &w.bob).unwrap();
    let op = ops.iter().rev().find(|o| o.entity == "dashboards" && o.id == "d").unwrap();
    assert!(!op.data.as_ref().unwrap().to_string().contains(&w.sec), "{:?}", op.data);
}

/// Turning the feed off revokes its secret address; on again, it has a new one.
#[tokio::test]
async fn turning_the_analytics_feed_off_revokes_its_address() {
    let w = world();
    one(&w.store, &w.ann, "issues", "a", "create", json!({"team_id": w.eng, "title": "Crash", "state_id": state(&w.eng_states, "Todo")}));
    let store = Arc::new(w.store);
    let path = |u: &Value| u["urls"]["issues_csv"].as_str().unwrap().trim_start_matches("http://tangent.test").to_string();
    let (_, on) = json_call(&store, Some(&w.ann), "POST", "/api/admin/analytics-feed", Some(json!({"enabled": true}))).await;
    let first = path(&on);
    assert_eq!(call(&store, None, "GET", &first, None).await.0, StatusCode::OK);
    json_call(&store, Some(&w.ann), "POST", "/api/admin/analytics-feed", Some(json!({"enabled": false}))).await;
    let (_, again) = json_call(&store, Some(&w.ann), "POST", "/api/admin/analytics-feed", Some(json!({"enabled": true}))).await;
    let second = path(&again);
    assert_ne!(first, second, "a new address after turning it back on");
    assert_eq!(call(&store, None, "GET", &first, None).await.0, StatusCode::NOT_FOUND, "the old address stays dead");
    assert_eq!(call(&store, None, "GET", &second, None).await.0, StatusCode::OK);
}

/// MEM-07 (wave 28 fix): the analytics feed publishes a live copy of every public issue, so it
/// is a workspace export and owner-only. Admins can neither read its addresses nor change it.
#[tokio::test]
async fn mem_07_only_owners_run_the_analytics_feed() {
    let w = world();
    let cal = w.store.create_user("Cal Admin", Some("cal@example.com"), "#123").unwrap();
    auth::set_role(&w.store, &cal, "admin").unwrap();
    let store = Arc::new(w.store);
    for (method, path, body) in [
        ("GET", "/api/admin/analytics-feed", None),
        ("POST", "/api/admin/analytics-feed", Some(json!({"enabled": true}))),
        ("POST", "/api/admin/analytics-feed/refresh", None),
        ("POST", "/api/admin/analytics-feed/rotate", None),
    ] {
        let (code, v) = json_call(&store, Some(&cal), method, path, body).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "admin {method} {path}: {v}");
        assert!(v.to_string().contains("only workspace owners"), "{v}");
    }
    let (code, on) = json_call(&store, Some(&w.ann), "POST", "/api/admin/analytics-feed", Some(json!({"enabled": true}))).await;
    assert_eq!(code, StatusCode::OK, "{on}");
}
