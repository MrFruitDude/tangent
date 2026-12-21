//! Cycles, projects, views, teams, sub-issues, subscriptions, notifications and files.

use futures_util::StreamExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::store::{Mutation, Op};
use tangent_server::time::{days_from_civil, format_ts, parse_ts, DAY_MS};
use tangent_server::{Store, router, seed};

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
    store.mutate(actor, None, &[mutation(entity, id, kind, data)]).map_err(|e| e.message)
}

fn setup() -> (Store, String, String, Vec<(String, String)>) {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    let (team, states) = seed::create_team(&store, &admin, "eng", "Engineering", "#123").unwrap();
    (store, admin, team, states)
}

fn state(states: &[(String, String)], name: &str) -> String {
    states.iter().find(|(n, _)| n == name).unwrap().1.clone()
}

fn rows(store: &Store, entity: &str) -> Vec<Value> {
    store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().clone()
}

fn row(store: &Store, entity: &str, id: &str) -> Value {
    rows(store, entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
}

/// Monday 2026-12-07, 10:00 UTC.
fn monday() -> i64 {
    days_from_civil(2026, 12, 7) * DAY_MS + 10 * 3_600_000
}

// MARK: cycles

#[test]
fn cycles_generate_idempotently_and_roll_over_with_injected_time() {
    let (store, admin, team, states) = setup();
    store.set_now(Some(monday()));
    one(&store, &admin, "teams", &team, "update", json!({"cycles_enabled": true, "cycle_duration_weeks": 1, "upcoming_cycle_count": 2})).unwrap();
    let mut cycles = rows(&store, "cycles");
    cycles.sort_by_key(|c| c["number"].as_i64());
    assert_eq!(cycles.len(), 3, "current + 2 upcoming");
    assert_eq!(cycles[0]["starts_at"], format_ts(days_from_civil(2026, 12, 7) * DAY_MS), "starts on the start day (Monday) at 00:00 UTC");
    assert_eq!(cycles[0]["ends_at"], cycles[1]["starts_at"]);
    assert_eq!(row(&store, "teams", &team)["cycles_enabled"], true, "bools sync as JSON booleans");
    assert!(store.tick().unwrap().is_empty(), "a second pass at the same time changes nothing");

    let (c1, c2) = (cycles[0]["id"].as_str().unwrap().to_string(), cycles[1]["id"].as_str().unwrap().to_string());
    store
        .mutate(&admin, None, &[
            mutation("issues", "doing", "create", json!({"team_id": team, "title": "Doing", "cycle_id": c1, "state_id": state(&states, "In Progress")})),
            mutation("issues", "todo", "create", json!({"team_id": team, "title": "Todo", "cycle_id": c1})),
            mutation("issues", "done", "create", json!({"team_id": team, "title": "Done", "cycle_id": c1, "state_id": state(&states, "Done")})),
            mutation("issues", "back", "create", json!({"team_id": team, "title": "Backlog", "cycle_id": c1, "state_id": state(&states, "Backlog")})),
        ])
        .unwrap();

    // Eight days later the first cycle is over.
    store.set_now(Some(monday() + 8 * DAY_MS));
    let ops = store.tick().unwrap();
    assert!(ops.iter().any(|o| o.entity == "cycles" && o.id == c1 && o.data.as_ref().unwrap()["completed_at"].is_string()));
    assert_eq!(row(&store, "issues", "doing")["cycle_id"], c2.as_str());
    assert_eq!(row(&store, "issues", "todo")["cycle_id"], c2.as_str());
    assert_eq!(row(&store, "issues", "done")["cycle_id"], c1.as_str(), "completed work stays");
    assert_eq!(row(&store, "issues", "back")["cycle_id"], c1.as_str(), "backlog stays");
    assert_eq!(rows(&store, "cycles").iter().filter(|c| parse_ts(c["starts_at"].as_str().unwrap()).unwrap() > monday() + 8 * DAY_MS).count(), 2, "still two upcoming");
    assert!(store.tick().unwrap().is_empty(), "idempotent after rollover too");

    // Adding to a completed cycle or another team's cycle is refused.
    let err = one(&store, &admin, "issues", "doing", "update", json!({"cycle_id": c1})).unwrap_err();
    assert!(err.contains("completed"), "{err}");

    // After a long outage, no backlog of past cycles is invented.
    store.set_now(Some(monday() + 60 * DAY_MS));
    store.tick().unwrap();
    let live = rows(&store, "cycles").into_iter().filter(|c| c["completed_at"].is_null()).count();
    assert_eq!(live, 3, "current + 2 upcoming, older ones completed");
    let doing = row(&store, "issues", "doing");
    let cycle = row(&store, "cycles", doing["cycle_id"].as_str().unwrap());
    assert!(cycle["completed_at"].is_null(), "unfinished work followed the rollovers into a live cycle");
}

#[test]
fn team_settings_are_validated() {
    let (store, admin, team, _) = setup();
    for (data, msg) in [
        (json!({"cycle_duration_weeks": 0}), "cycle_duration_weeks"),
        (json!({"cycle_start_day": 7}), "cycle_start_day"),
        (json!({"timezone": null}), "timezone"),
        (json!({"key": "has space"}), "key"),
    ] {
        let err = one(&store, &admin, "teams", &team, "update", data).unwrap_err();
        assert!(err.contains(msg), "{err} should mention {msg}");
    }
    one(&store, &admin, "teams", &team, "update", json!({"timezone": "Europe/Zurich", "icon": "rocket", "color": "#fff"})).unwrap();
    assert_eq!(row(&store, "teams", &team)["timezone"], "Europe/Zurich");
}

// MARK: teams

#[test]
fn creating_a_team_makes_default_states_and_key_changes_keep_old_keys() {
    let (store, admin, _, _) = setup();
    let ops = one(&store, &admin, "teams", "t2", "create", json!({"key": "des", "name": "Design"})).unwrap();
    let states: Vec<&Value> = ops.iter().filter(|o| o.entity == "workflow_states").filter_map(|o| o.data.as_ref()).collect();
    let names: Vec<&str> = states.iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Triage", "Backlog", "Todo", "In Progress", "In Review", "Done", "Canceled", "Duplicate"]);
    assert_eq!(states[7]["type"], "canceled", "Duplicate is a canceled state");
    assert!(ops.iter().filter(|o| o.entity == "workflow_states").all(|o| o.mutation_id.as_deref() == Some("m-t2")));
    assert_eq!(row(&store, "teams", "t2")["key"], "DES");

    assert!(one(&store, &admin, "teams", "t3", "create", json!({"key": "ENG", "name": "Dup"})).unwrap_err().contains("already used"));

    one(&store, &admin, "teams", "t2", "update", json!({"key": "UX"})).unwrap();
    let t2 = row(&store, "teams", "t2");
    assert_eq!(t2["key"], "UX");
    assert_eq!(t2["previous_keys"], json!(["DES"]));
    let err = one(&store, &admin, "teams", "t3", "create", json!({"key": "DES", "name": "Taken"})).unwrap_err();
    assert!(err.contains("already used"), "a former key stays reserved: {err}");
    one(&store, &admin, "teams", "t2", "update", json!({"key": "DES"})).unwrap();
    assert_eq!(row(&store, "teams", "t2")["previous_keys"], json!(["UX"]), "a team can take its own old key back");
}

// MARK: projects

#[test]
fn projects_validate_and_track_status() {
    let (store, admin, team, _) = setup();
    let lead = store.create_user("Lead", None, "#111").unwrap();
    one(&store, &admin, "projects", "p1", "create", json!({"name": "Launch", "lead_id": lead, "start_date": "2026-12-01", "target_date": "2027-01-15"})).unwrap();
    let p = row(&store, "projects", "p1");
    assert_eq!(p["status"], "backlog");
    assert_eq!(p["team_ids"], json!([]));
    for (data, msg) in [
        (json!({"status": "shipped"}), "status"),
        (json!({"target_date": "2026-11-01"}), "before"),
        (json!({"start_date": "soon"}), "start_date"),
        (json!({"team_ids": ["nope"]}), "does not exist"),
        (json!({"lead_id": "nobody"}), "referenced"),
    ] {
        let err = one(&store, &admin, "projects", "p1", "update", data).unwrap_err();
        assert!(err.contains(msg), "{err} should mention {msg}");
    }
    one(&store, &admin, "projects", "p1", "update", json!({"status": "completed"})).unwrap();
    assert!(row(&store, "projects", "p1")["completed_at"].is_string());
    one(&store, &admin, "projects", "p1", "update", json!({"status": "started"})).unwrap();
    assert!(row(&store, "projects", "p1")["completed_at"].is_null());

    // An issue joins the project and brings its team along; deleting the project clears it.
    one(&store, &admin, "issues", "i1", "create", json!({"team_id": team, "title": "Ship", "project_id": "p1"})).unwrap();
    assert_eq!(row(&store, "projects", "p1")["team_ids"], json!([team]));
    one(&store, &admin, "projects", "p1", "update", json!({"deleted_at": "now"})).unwrap();
    let ops = one(&store, &admin, "projects", "p1", "delete", json!({})).unwrap();
    assert!(ops.iter().any(|o| o.id == "i1" && o.data.as_ref().unwrap()["project_id"].is_null()), "the issue's change is an op");
}

// MARK: views

#[test]
fn private_views_reach_only_their_owner() {
    let (store, admin, team, _) = setup();
    let other = store.create_user("Other", None, "#222").unwrap();
    let filters = json!({"match": "all", "conditions": [{"field": "assignee", "op": "in", "values": [null, admin]}]});
    let ops = one(&store, &admin, "views", "v1", "create", json!({"name": "Mine", "team_id": team, "filters": filters, "display": {"layout": "board"}})).unwrap();
    assert_eq!(ops[0].audience.as_deref(), Some(admin.as_str()));
    assert!(store.bootstrap_for(&other).unwrap()["entities"]["views"].as_array().unwrap().is_empty());
    assert!(one(&store, &other, "views", "v1", "update", json!({"name": "x"})).is_err());

    // Sharing makes it public; unsharing first deletes it from everyone else's replica.
    one(&store, &admin, "views", "v1", "update", json!({"shared": true})).unwrap();
    assert_eq!(store.bootstrap_for(&other).unwrap()["entities"]["views"].as_array().unwrap().len(), 1);
    let ops = one(&store, &admin, "views", "v1", "update", json!({"shared": false})).unwrap();
    assert_eq!(ops.len(), 2);
    assert!(ops[0].kind == "delete" && ops[0].audience.is_none());
    assert!(ops[1].kind == "upsert" && ops[1].audience.as_deref() == Some(admin.as_str()));

    assert!(one(&store, &admin, "views", "v2", "create", json!({"name": "Bad", "filters": {"conditions": "x"}})).unwrap_err().contains("conditions"));
    assert!(one(&store, &other, "views", "v1", "delete", json!({})).unwrap_err().contains("owner"));
}

// MARK: sub-issues

#[test]
fn parent_chains_cannot_loop() {
    let (store, admin, team, _) = setup();
    store
        .mutate(&admin, None, &[
            mutation("issues", "a", "create", json!({"team_id": team, "title": "A"})),
            mutation("issues", "b", "create", json!({"team_id": team, "title": "B", "parent_id": "a"})),
            mutation("issues", "c", "create", json!({"team_id": team, "title": "C", "parent_id": "b"})),
        ])
        .unwrap();
    assert!(one(&store, &admin, "issues", "a", "update", json!({"parent_id": "c"})).unwrap_err().contains("loop"));
    assert!(one(&store, &admin, "issues", "a", "update", json!({"parent_id": "a"})).unwrap_err().contains("own parent"));
    assert!(one(&store, &admin, "issues", "x", "create", json!({"team_id": team, "title": "X", "parent_id": "missing"})).unwrap_err().contains("does not exist"));
    // Deleting a parent keeps its children, now top-level.
    let ops = one(&store, &admin, "issues", "b", "delete", json!({})).unwrap();
    assert!(ops.iter().any(|o| o.id == "c" && o.data.as_ref().unwrap()["parent_id"].is_null()));
}

// MARK: subscriptions and notifications

fn mention(name: &str, id: &str) -> String {
    format!("[@{name}](tangent://user/{id})")
}

#[test]
fn subscriptions_and_notifications_follow_the_rules() {
    let (store, alice, team, states) = setup();
    let bob = store.create_user("Bob", None, "#222").unwrap();
    let carol = store.create_user("Carol", None, "#333").unwrap();
    let dave = store.create_user("Dave", None, "#444").unwrap();

    // Alice creates an issue assigned to Bob that mentions Carol.
    let desc = format!("Please look, {}", mention("Carol", &carol));
    one(&store, &alice, "issues", "i1", "create", json!({"team_id": team, "title": "T", "assignee_id": bob, "description": desc})).unwrap();
    let mut subs: Vec<String> = rows(&store, "issue_subscriptions").iter().map(|s| s["user_id"].as_str().unwrap().to_string()).collect();
    subs.sort();
    let mut want = vec![alice.clone(), bob.clone(), carol.clone()];
    want.sort();
    assert_eq!(subs, want, "creator, assignee and mentioned person follow the issue");
    let kinds = |user: &str| -> Vec<String> {
        let mut k: Vec<String> = rows(&store, "notifications").iter().filter(|n| n["user_id"] == user).map(|n| n["kind"].as_str().unwrap().to_string()).collect();
        k.sort();
        k
    };
    assert_eq!(kinds(&bob), ["assigned"]);
    assert_eq!(kinds(&carol), ["mention"]);
    assert!(kinds(&alice).is_empty(), "your own changes never notify you");

    // Bob moves it to In Progress: Alice and Carol hear, Bob does not.
    one(&store, &bob, "issues", "i1", "update", json!({"state_id": state(&states, "In Progress")})).unwrap();
    assert_eq!(kinds(&alice), ["status"]);
    assert_eq!(kinds(&carol), ["mention", "status"]);
    assert_eq!(kinds(&bob), ["assigned"]);

    // Carol comments mentioning Dave: Dave gets a mention (and follows), the rest a comment.
    let body = format!("cc {}", mention("Dave", &dave));
    one(&store, &carol, "comments", "k1", "create", json!({"issue_id": "i1", "body": body})).unwrap();
    assert_eq!(kinds(&dave), ["mention"]);
    assert_eq!(kinds(&alice), ["comment", "status"]);
    assert_eq!(kinds(&carol), ["mention", "status"]);
    let n = rows(&store, "notifications").into_iter().find(|n| n["user_id"] == dave.as_str()).unwrap();
    assert_eq!(n["comment_id"], "k1");
    assert_eq!(n["actor_id"], carol.as_str());

    // Priority change after Dave unsubscribes: Dave hears nothing.
    let dave_sub = rows(&store, "issue_subscriptions").into_iter().find(|s| s["user_id"] == dave.as_str()).unwrap();
    one(&store, &dave, "issue_subscriptions", dave_sub["id"].as_str().unwrap(), "delete", json!({})).unwrap();
    one(&store, &alice, "issues", "i1", "update", json!({"priority": 1})).unwrap();
    assert_eq!(kinds(&dave), ["mention"]);
    assert_eq!(kinds(&bob), ["assigned", "comment", "priority"]);
    // A manual subscription is the subscriber's to make, and duplicates are refused.
    one(&store, &dave, "issue_subscriptions", "s-dave", "create", json!({"issue_id": "i1"})).unwrap();
    assert!(one(&store, &dave, "issue_subscriptions", "s-dave2", "create", json!({"issue_id": "i1"})).unwrap_err().contains("already exists"));
}

#[test]
fn notifications_are_private_and_only_their_owner_changes_them() {
    let (store, alice, team, _) = setup();
    let bob = store.create_user("Bob", None, "#222").unwrap();
    let ops = one(&store, &alice, "issues", "i1", "create", json!({"team_id": team, "title": "T", "assignee_id": bob})).unwrap();
    let note = ops.iter().find(|o| o.entity == "notifications").unwrap();
    assert_eq!(note.audience.as_deref(), Some(bob.as_str()));
    assert!(!note.visible_to(&alice));
    let id = note.id.clone();

    // Bootstrap and the op log hide it from Alice.
    let alice_boot = store.bootstrap_for(&alice).unwrap();
    assert!(alice_boot["entities"]["notifications"].as_array().unwrap().is_empty());
    assert_eq!(store.bootstrap_for(&bob).unwrap()["entities"]["notifications"].as_array().unwrap().len(), 1);
    assert!(store.ops_for(0, 1000, &alice).unwrap().iter().all(|o| o.entity != "notifications"));
    assert!(store.ops_for(0, 1000, &bob).unwrap().iter().any(|o| o.entity == "notifications"));

    // Clients cannot create notifications, and cannot touch someone else's.
    assert!(one(&store, &alice, "notifications", "n9", "create", json!({"read_at": "x"})).unwrap_err().contains("server"));
    assert!(one(&store, &alice, "notifications", &id, "update", json!({"read_at": "2026-12-07T10:00:00.000Z"})).is_err());
    assert!(one(&store, &alice, "notifications", &id, "delete", json!({})).is_err());

    // Bob reads, unreads, snoozes and deletes his own.
    one(&store, &bob, "notifications", &id, "update", json!({"read_at": "2026-12-07T10:00:00.000Z"})).unwrap();
    one(&store, &bob, "notifications", &id, "update", json!({"read_at": null, "snoozed_until": "2026-12-08T09:00:00.000Z"})).unwrap();
    let ops = one(&store, &bob, "notifications", &id, "delete", json!({})).unwrap();
    assert_eq!(ops[0].audience.as_deref(), Some(bob.as_str()), "the delete stays private too");

    // Deleting the issue removes the other notifications with recorded, private ops.
    one(&store, &alice, "issues", "i1", "update", json!({"priority": 2})).unwrap(); // Bob: priority
    let ops = one(&store, &alice, "issues", "i1", "delete", json!({})).unwrap();
    let gone: Vec<&Op> = ops.iter().filter(|o| o.entity == "notifications").collect();
    assert_eq!(gone.len(), 1);
    assert!(gone[0].kind == "delete" && gone[0].audience.as_deref() == Some(bob.as_str()));
    assert!(ops.iter().any(|o| o.entity == "issue_subscriptions" && o.kind == "delete"));
}

// MARK: HTTP: privacy across users, files

struct Http {
    base: String,
}

impl Http {
    async fn send(&self, method: &str, path: &str, token: Option<&str>, headers: &[(&str, &str)], body: &[u8]) -> (u16, Vec<(String, String)>, Vec<u8>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let host = self.base.trim_start_matches("http://").to_string();
        let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
        if let Some(t) = token {
            head.push_str(&format!("Authorization: Bearer {t}\r\n"));
        }
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        let mut s = tokio::net::TcpStream::connect(&host).await.unwrap();
        s.write_all(head.as_bytes()).await.unwrap();
        let _ = s.write_all(body).await; // the server may answer early (e.g. 413) and close
        let mut out = vec![];
        let _ = s.read_to_end(&mut out).await;
        let split = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&out[..split]).to_string();
        let status: u16 = head[9..12].parse().unwrap();
        let headers = head.lines().skip(1).filter_map(|l| l.split_once(": ")).map(|(k, v)| (k.to_ascii_lowercase(), v.to_string())).collect();
        let mut body = out[split + 4..].to_vec();
        if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
            body = dechunk(&body);
        }
        (status, headers, body)
    }

    async fn json(&self, method: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
        let (status, _, bytes) = self.send(method, path, Some(token), &[("Content-Type", "application/json")], body.to_string().as_bytes()).await;
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
}

fn dechunk(b: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    let mut i = 0;
    while let Some(end) = b[i..].windows(2).position(|w| w == b"\r\n") {
        let size = usize::from_str_radix(std::str::from_utf8(&b[i..i + end]).unwrap().trim(), 16).unwrap_or(0);
        if size == 0 {
            break;
        }
        let start = i + end + 2;
        out.extend_from_slice(&b[start..start + size]);
        i = start + size + 2;
    }
    out
}

async fn serve(store: Store) -> (Arc<Store>, Http, String) {
    let store = Arc::new(store);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, router(store.clone())).into_future());
    (store, Http { base: format!("http://{addr}") }, addr.to_string())
}

#[tokio::test]
async fn notifications_never_reach_another_user_over_http_or_websocket() {
    let (store, alice, team, _) = setup();
    let bob = store.create_user("Bob", None, "#222").unwrap();
    let (ta, tb) = (store.create_token(&alice, "a").unwrap(), store.create_token(&bob, "b").unwrap());
    let (_store, http, addr) = serve(store).await;

    let (_, boot) = http.json("GET", "/api/bootstrap", &ta, Value::Null).await;
    let seq = boot["seq"].as_i64().unwrap();
    let (mut ws_a, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/sync?since={seq}&token={ta}")).await.unwrap();
    let (mut ws_b, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/sync?since={seq}&token={tb}")).await.unwrap();
    for ws in [&mut ws_a, &mut ws_b] {
        let ready: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(ready["type"], "ready");
    }

    // Alice assigns Bob: Bob gets a notification; Alice's response and socket do not carry it.
    let (status, res) = http
        .json("POST", "/api/mutate", &ta, json!({"mutations": [{"entity": "issues", "id": "i1", "kind": "create", "data": {"team_id": team, "title": "T", "assignee_id": bob}}]}))
        .await;
    assert_eq!(status, 200, "{res}");
    assert!(res["ops"].as_array().unwrap().iter().all(|o| o["entity"] != "notifications"), "mutate response is filtered");
    assert!(res["ops"].as_array().unwrap().iter().all(|o| o.get("audience").is_none()), "audience never goes on the wire");

    let frame_b: Value = serde_json::from_str(ws_b.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert!(frame_b["ops"].as_array().unwrap().iter().any(|o| o["entity"] == "notifications" && o["data"]["user_id"] == bob.as_str()));
    let frame_a: Value = serde_json::from_str(ws_a.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert!(frame_a["ops"].as_array().unwrap().iter().all(|o| o["entity"] != "notifications"), "live fan-out is filtered");

    // Catch-up paths: /api/ops, a fresh socket's replay, and bootstrap.
    let (_, ops_a) = http.json("GET", &format!("/api/ops?since={seq}"), &ta, Value::Null).await;
    assert!(ops_a["ops"].as_array().unwrap().iter().all(|o| o["entity"] != "notifications"));
    let (_, ops_b) = http.json("GET", &format!("/api/ops?since={seq}"), &tb, Value::Null).await;
    assert!(ops_b["ops"].as_array().unwrap().iter().any(|o| o["entity"] == "notifications"));
    let (mut replay, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/sync?since={seq}&token={ta}")).await.unwrap();
    let first: Value = serde_json::from_str(replay.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert!(first["ops"].as_array().unwrap().iter().all(|o| o["entity"] != "notifications"));
    let (_, boot_a) = http.json("GET", "/api/bootstrap", &ta, Value::Null).await;
    assert!(boot_a["entities"]["notifications"].as_array().unwrap().is_empty());
    let (_, boot_b) = http.json("GET", "/api/bootstrap", &tb, Value::Null).await;
    assert_eq!(boot_b["entities"]["notifications"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn files_upload_and_download_with_auth() {
    let (store, admin, team, _) = setup();
    let dir = std::env::temp_dir().join(format!("tangent-files-test-{}", uuid::Uuid::new_v4().simple()));
    store.set_files_dir(Some(dir.clone()));
    store.set_max_upload(1024);
    let token = store.create_token(&admin, "t").unwrap();
    let (store, http, _) = serve(store).await;

    let png = b"\x89PNG\r\n\x1a\nnot really a png";
    let (status, _, body) = http.send("POST", "/api/files", None, &[("Content-Type", "image/png")], png).await;
    assert_eq!(status, 401, "uploads need a token: {}", String::from_utf8_lossy(&body));
    let (status, _, body) = http.send("POST", "/api/files", Some(&token), &[("Content-Type", "image/png"), ("X-Filename", "sh%C3%B6t.png")], png).await;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&body));
    let file: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(file["filename"], "shöt.png");
    assert_eq!(file["size"], png.len());
    let url = file["url"].as_str().unwrap().to_string();
    assert!(dir.join(&file["sha256"].as_str().unwrap()[..2]).join(file["sha256"].as_str().unwrap()).exists(), "stored by content hash");

    let (status, _, _) = http.send("GET", &url, None, &[], b"").await;
    assert_eq!(status, 401, "downloads need a token");
    let (status, headers, bytes) = http.send("GET", &url, Some(&token), &[], b"").await;
    assert_eq!(status, 200);
    assert_eq!(bytes, png);
    let header = |k: &str| headers.iter().find(|(h, _)| h == k).map(|(_, v)| v.clone()).unwrap_or_default();
    assert_eq!(header("content-type"), "image/png");
    assert!(header("content-disposition").starts_with("inline"));
    let (status, _, _) = http.send("GET", &format!("{url}?token={token}"), None, &[], b"").await;
    assert_eq!(status, 200, "?token= works for image tags");

    // HTML is never rendered inline; oversized files are refused.
    let (_, _, body) = http.send("POST", "/api/files", Some(&token), &[("Content-Type", "text/html")], b"<script>1</script>").await;
    let html: Value = serde_json::from_slice(&body).unwrap();
    let (_, headers, _) = http.send("GET", html["url"].as_str().unwrap(), Some(&token), &[], b"").await;
    assert!(headers.iter().any(|(k, v)| k == "content-disposition" && v.starts_with("attachment")));
    let (status, _, _) = http.send("POST", "/api/files", Some(&token), &[("Content-Type", "application/zip")], &[0u8; 4096]).await;
    assert_eq!(status, 413);

    // A file attachment on an issue points at the upload.
    store.mutate(&admin, None, &[mutation("issues", "i1", "create", json!({"team_id": team, "title": "T"}))]).unwrap();
    let ops = one(&store, &admin, "attachments", "a1", "create", json!({"issue_id": "i1", "kind": "file", "file_id": file["id"]})).unwrap();
    let a = ops[0].data.as_ref().unwrap();
    assert_eq!(a["url"], url.as_str());
    assert_eq!(a["title"], "shöt.png");
    assert!(one(&store, &admin, "attachments", "a2", "create", json!({"issue_id": "i1", "kind": "file", "file_id": "nope"})).unwrap_err().contains("upload"));
    assert!(one(&store, &admin, "attachments", "a3", "create", json!({"issue_id": "i1", "kind": "link"})).unwrap_err().contains("url"));
    one(&store, &admin, "attachments", "a4", "create", json!({"issue_id": "i1", "kind": "pull_request", "url": "https://github.com/o/r/pull/1", "title": "PR", "metadata": {"state": "open"}})).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn old_team_keys_still_resolve_in_the_graphql_api() {
    let (store, admin, team, _) = setup();
    one(&store, &admin, "issues", "i1", "create", json!({"team_id": team, "title": "Old"})).unwrap();
    one(&store, &admin, "teams", &team, "update", json!({"key": "CORE"})).unwrap();
    let key = tangent_server::compat::create_personal_key(&store, &admin, "t").unwrap();
    let (_store, http, _) = serve(store).await;
    for ident in ["ENG-1", "CORE-1"] {
        let (status, body) = http.json("POST", "/graphql", &key, json!({"query": format!("{{ issue(id: \"{ident}\") {{ id identifier }} }}")})).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["data"]["issue"]["identifier"], "CORE-1", "{ident}: {body}");
    }
}
