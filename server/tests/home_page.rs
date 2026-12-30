//! What the workspace's home and a team's overview show (`home/page.rs`), and who arranges their
//! widgets (`home/layout.rs`).

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::compat::{Config, create_personal_key};
use tangent_server::store::{Mutation, Op};
use tangent_server::{Store, auth, router_with, seed};
use tower::ServiceExt;

/// Wednesday 30 December 2026, 03:06 UTC.
const T0: i64 = 1_798_600_000_000;
const DAY: i64 = 86_400_000;

/// Olga the owner, Mia (TNG), Pia (the private team SEC, whose owner she is) and Gus, a guest of TNG.
struct W {
    store: Arc<Store>,
    router: Router,
    olga: String,
    mia: String,
    pia: String,
    gus: String,
    tng: String,
    sec: String,
    key: String,
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": uuid::Uuid::new_v4().to_string(), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

impl W {
    fn new() -> W {
        let store = Store::open_memory().unwrap();
        store.set_now(Some(T0 - 40 * DAY));
        let user = |name: &str, role: &str| {
            let id = store.create_user(name, Some(&format!("{}@example.com", name.to_lowercase())), "#111111").unwrap();
            auth::set_role(&store, &id, role).unwrap();
            id
        };
        let (olga, mia, pia, gus) = (user("Olga", "owner"), user("Mia", "member"), user("Pia", "member"), user("Gus", "guest"));
        let (tng, _) = seed::create_team(&store, &olga, "TNG", "Tangent", "#000000").unwrap();
        let (sec, _) = seed::create_team(&store, &olga, "SEC", "Secret", "#000000").unwrap();
        store.mutate(&olga, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
        for (team, who, role) in [(&tng, &mia, "member"), (&tng, &gus, "member"), (&sec, &pia, "owner")] {
            store.mutate(&olga, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": who, "role": role}))]).unwrap();
        }
        let key = create_personal_key(&store, &mia, "agents").unwrap();
        store.set_now(Some(T0));
        let store = Arc::new(store);
        let router = router_with(store.clone(), Config::new("http://tangent.test".to_string()));
        W { store, router, olga, mia, pia, gus, tng, sec, key }
    }

    fn at(&self, ms: i64) -> &W {
        self.store.set_now(Some(ms));
        self
    }

    fn one(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map_err(|e| e.message)
    }

    fn state(&self, team: &str, kind: &str) -> String {
        self.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 ORDER BY position LIMIT 1", [team, kind], |r| r.get(0))).unwrap()
    }

    fn issue(&self, actor: &str, team: &str, id: &str, kind: &str, more: Value) {
        let mut data = json!({"team_id": team, "title": id, "state_id": self.state(team, kind)});
        data.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.one(actor, "issues", id, "create", data).unwrap();
    }

    fn finish(&self, actor: &str, team: &str, id: &str) {
        self.one(actor, "issues", id, "update", json!({"state_id": self.state(team, "completed")})).unwrap();
    }

    async fn send(&self, method: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
        let req = Request::builder().method(method).uri(path).header("authorization", format!("Bearer {token}")).header("content-type", "application/json").header("accept", "application/json, text/event-stream");
        let res = self.router.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = res.status().as_u16();
        (status, serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null))
    }

    async fn page_or(&self, user: &str, team: Option<&str>) -> (u16, Value) {
        let token = self.store.create_token(user, "native").unwrap();
        self.send("GET", &format!("/api/home?time_zone=UTC{}", team.map(|t| format!("&team={t}")).unwrap_or_default()), &token, json!({})).await
    }

    async fn page(&self, user: &str, team: Option<&str>) -> Value {
        let (status, v) = self.page_or(user, team).await;
        assert_eq!(status, 200, "{v}");
        v
    }

    /// One of Mia's agents calls a tool.
    async fn call(&self, name: &str, args: Value) -> Value {
        let v = self.send("POST", "/mcp", &self.key, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}})).await.1;
        assert_ne!(v["result"]["isError"], true, "{v}");
        v["result"]["structuredContent"].clone()
    }

    async fn agent(&self, session: &str, name: &str) -> String {
        self.call("introduce_yourself", json!({"session": session, "name": name})).await["agent"].as_str().unwrap().to_string()
    }
}

fn ids(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn an_empty_workspace_has_a_page() {
    let w = W::new();
    let v = w.page(&w.olga, None).await;
    assert_eq!(v["glance"], json!({"open": 0, "started": 0, "overdue": 0, "due_soon": 0, "created": {"now": 0, "before": 0}, "completed": {"now": 0, "before": 0}}));
    assert_eq!((v["activity"]["days"]["starts"].as_array().unwrap().len(), v["activity"]["weeks"]["starts"].as_array().unwrap().len()), (30, 12));
    assert_eq!((&v["topics"], &v["projects"]["rows"], &v["updates"]), (&json!([]), &json!([]), &json!([])));
    assert!(v["agents"]["columns"].as_array().unwrap().iter().all(|c| c["count"] == 0), "{v}");
    assert_eq!(v["week_start"], "2026-12-28T00:00:00.000Z");
}

#[tokio::test]
async fn numbers_compare_this_week_with_last_week_so_far() {
    let w = W::new();
    // Last week: Monday counts, Thursday is later in the week than now.
    w.at(T0 - 8 * DAY).issue(&w.mia, &w.tng, "a", "unstarted", json!({"due_date": "2026-12-29"}));
    w.at(T0 - 5 * DAY).issue(&w.mia, &w.tng, "b", "started", json!({"due_date": "2027-01-02"}));
    w.finish(&w.mia, &w.tng, "a");
    // This week.
    w.at(T0 - DAY).issue(&w.mia, &w.tng, "c", "triage", json!({}));
    w.issue(&w.mia, &w.tng, "d", "unstarted", json!({"due_date": "2026-12-29"}));
    w.issue(&w.mia, &w.tng, "gone", "unstarted", json!({"due_date": "2026-12-01"}));
    w.one(&w.mia, "issues", "gone", "update", json!({"trashed_at": "2026-12-29T00:00:00.000Z"})).unwrap();
    w.finish(&w.mia, &w.tng, "b");
    w.at(T0);
    let v = w.page(&w.mia, None).await["glance"].clone();
    assert_eq!((&v["created"]["before"], &v["completed"]["now"], &v["completed"]["before"]), (&json!(1), &json!(1), &json!(0)), "{v}");
    // Open: c and d. Not a and b, which are done, nor the one in the trash.
    assert_eq!((&v["open"], &v["started"], &v["overdue"], &v["due_soon"]), (&json!(2), &json!(0), &json!(1), &json!(0)), "{v}");
}

#[tokio::test]
async fn people_and_agents_are_counted_apart() {
    let w = W::new();
    let agent = w.agent("session-0001", "Harbor").await;
    let made = w.call("create_issue", json!({"team": "TNG", "title": "By an agent", "agent": agent})).await["identifier"].clone();
    w.issue(&w.mia, &w.tng, "mine", "unstarted", json!({"assignee_id": w.olga}));
    w.at(T0 + 60_000);
    let done: String = w.store.with_conn(|c| c.query_row("SELECT name FROM workflow_states WHERE team_id = ?1 AND type = 'completed' LIMIT 1", [&w.tng], |r| r.get(0))).unwrap();
    w.call("update_issue", json!({"issue": made, "state": done, "agent": agent})).await;
    // Mia closes it, Olga did it.
    w.finish(&w.mia, &w.tng, "mine");
    let v = w.page(&w.olga, Some(&w.tng)).await;
    let last = |v: &Value, k: &str| v["activity"]["days"][k].as_array().unwrap().last().unwrap().clone();
    assert_eq!((last(&v, "created"), last(&v, "completed")), (json!([1, 1]), json!([1, 1])), "{}", v["contributions"]);
    let c = &v["contributions"];
    let people: Vec<_> = c["people"]["rows"].as_array().unwrap().iter().map(|r| (r["user_id"].as_str().unwrap(), r["completed"].as_i64().unwrap(), r["created"].as_i64().unwrap())).collect();
    assert_eq!(people, vec![(w.olga.as_str(), 1, 0), (w.mia.as_str(), 0, 1)]);
    assert_eq!(c["agents"]["rows"], json!([{"agent_id": agent, "user_id": null, "completed": 1, "created": 1}]));
    // On the workspace's page the same, per team.
    let c = w.page(&w.olga, None).await["contributions"].clone();
    assert_eq!(c["teams"], json!([{"team_id": w.tng, "completed": [1, 1], "created": [1, 1]}]));
    // A guest learns that agents did something, not which ones.
    let v = w.page(&w.gus, Some(&w.tng)).await;
    assert_eq!((&v["contributions"]["agents"]["rows"], &v["contributions"]["agents"]["completed"], &v["agents"]), (&json!([]), &json!(1), &Value::Null));
    assert_eq!(v["contributions"]["people"]["total"], 2);
}

/// The home and the board of agents say the same, whatever happens and however time passes.
#[tokio::test]
async fn agents_are_as_on_their_board() {
    let w = W::new();
    let (busy, asks, done) = (w.agent("session-0001", "Harbor").await, w.agent("session-0002", "Wren").await, w.agent("session-0003", "Moss").await);
    let issue = w.call("create_issue", json!({"team": "TNG", "title": "Sync drops edits", "agent": busy})).await;
    w.call("set_status", json!({"agent": asks, "text": "Which fix do you want?", "state": "waiting"})).await;
    w.at(T0 + 60_000);
    w.call("set_status", json!({"agent": busy, "text": "Fixing sync", "issue": issue["identifier"]})).await;
    w.call("set_status", json!({"agent": done, "text": "Wrote the docs", "state": "done"})).await;
    let token = w.store.create_token(&w.olga, "native").unwrap();
    let look = |v: &Value| -> Vec<(String, i64)> { v["columns"].as_array().unwrap().iter().map(|c| (c["state"].as_str().unwrap().to_string(), c["count"].as_i64().unwrap())).collect() };
    let mut seen = vec![];
    // Now, after ten quiet minutes, and after a week.
    for later in [0, 10 * 60_000, 8 * DAY] {
        w.at(T0 + 60_000 + later);
        for team in [None, Some(w.tng.as_str())] {
            let home = w.page(&w.olga, team).await["agents"].clone();
            let board = w.send("GET", &format!("/api/agent-board{}", team.map(|t| format!("?team={t}")).unwrap_or_default()), &token, json!({})).await.1;
            assert_eq!((look(&home), &home["recheck_in"]), (look(&board), &board["recheck_in"]), "{later} {team:?}");
            for i in [0, 1] {
                assert_eq!(home["columns"][i]["cards"], board["columns"][i]["cards"], "{later} {team:?}");
            }
            assert_eq!((&home["columns"][2]["cards"], &home["columns"][3]["cards"]), (&json!([]), &json!([])), "only how many");
            seen.push(look(&home).into_iter().map(|(_, n)| n).collect::<Vec<_>>());
        }
    }
    assert_eq!(seen[0], vec![1, 1, 0, 1], "working, waiting, idle, closed");
    assert_eq!(seen[1], vec![1, 0, 0, 0], "the team's issue");
    assert_eq!((&seen[2], &seen[4]), (&vec![0, 1, 1, 1], &vec![0, 0, 0, 3]));
}

/// A page has room for a few: the first ones, and how many there are.
#[tokio::test]
async fn hundreds_of_agents_are_a_few_rows() {
    let w = W::new();
    w.store.with_conn(|c| {
        for i in 0..300 {
            let (id, now) = (format!("agent-{i:03}"), tangent_server::time::format_ts(T0));
            c.execute("INSERT INTO agent_identities (id, owner_id, name, color, introduced, created_at, updated_at) VALUES (?1, ?2, ?1, '#123456', 1, ?3, ?3)", [&id, &w.mia, &now]).unwrap();
            c.execute("INSERT INTO agent_status (agent_id, text, state, since_ms, seen_ms) VALUES (?1, 'Working', 'working', ?2, ?2)", (&id, T0)).unwrap();
        }
    });
    let v = w.page(&w.olga, None).await["agents"]["columns"][0].clone();
    assert_eq!((&v["count"], v["cards"].as_array().unwrap().len()), (&json!(300), 6));
}

#[tokio::test]
async fn private_teams_stay_with_their_members() {
    let w = W::new();
    w.issue(&w.pia, &w.sec, "secret", "unstarted", json!({}));
    w.one(&w.pia, "comments", "c1", "create", json!({"issue_id": "secret", "body": "Hush"})).unwrap();
    w.one(&w.pia, "projects", "sp", "create", json!({"name": "Hidden", "status": "started", "team_ids": [w.sec]})).unwrap();
    w.one(&w.pia, "project_updates", "su", "create", json!({"project_id": "sp", "body": "Going well", "health": "on_track"})).unwrap();
    w.one(&w.pia, "documents", "sd", "create", json!({"title": "Plans", "team_id": w.sec})).unwrap();
    w.one(&w.pia, "documents", "own", "create", json!({"title": "Diary"})).unwrap();

    let v = w.page(&w.pia, None).await;
    assert_eq!((&v["glance"]["open"], ids(&v["topics"]), ids(&v["projects"]["rows"]), &v["documents"], ids(&v["updates"])), (&json!(1), vec!["secret"], vec!["sp"], &json!(["sd"]), vec!["su"]), "{v}");
    for user in [&w.mia, &w.gus] {
        let v = w.page(user, None).await;
        assert_eq!((&v["glance"]["open"], &v["topics"], &v["projects"]["rows"], &v["documents"], &v["updates"], &v["contributions"]["teams"]), (&json!(0), &json!([]), &json!([]), &json!([]), &json!([]), &json!([])), "{v}");
        // Not 404: the app would think that the server has no such page.
        assert_eq!(w.page_or(user, Some(&w.sec)).await.0, 403);
    }
    assert_eq!(w.page_or(&w.mia, Some("nope")).await.0, 403);
}

#[tokio::test]
async fn projects_in_trouble_and_talked_about_topics_come_first() {
    let w = W::new();
    for (id, more) in [("fine", json!({"target_date": "2027-06-01"})), ("late", json!({"target_date": "2026-12-01"})), ("off", json!({})), ("planned", json!({"status": "planned"}))] {
        let mut data = json!({"name": id, "status": "started", "team_ids": [w.tng]});
        data.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        w.one(&w.olga, "projects", id, "create", data).unwrap();
    }
    w.one(&w.olga, "project_updates", "u1", "create", json!({"project_id": "off", "body": "Stuck", "health": "off_track"})).unwrap();
    w.issue(&w.mia, &w.tng, "i1", "completed", json!({"project_id": "off"}));
    w.issue(&w.mia, &w.tng, "i2", "started", json!({"project_id": "off"}));
    w.issue(&w.mia, &w.tng, "i3", "canceled", json!({"project_id": "off"}));
    let v = w.page(&w.mia, Some(&w.tng)).await;
    assert_eq!(ids(&v["projects"]["rows"]), vec!["off", "late", "fine"], "{v}");
    assert_eq!(v["projects"]["rows"][0], json!({"id": "off", "trouble": "off_track", "total": 2, "completed": 1, "started": 1}));
    assert_eq!((&v["projects"]["total"], &v["projects"]["in_trouble"]), (&json!(3), &json!(2)));

    // Two people talking beats one person editing; a new issue alone is no topic.
    assert_eq!(v["topics"], json!([]));
    w.one(&w.mia, "comments", "c1", "create", json!({"issue_id": "i1", "body": "Why?"})).unwrap();
    w.one(&w.olga, "comments", "c2", "create", json!({"issue_id": "i1", "body": "Because"})).unwrap();
    for n in 0..5 {
        w.one(&w.mia, "issues", "i2", "update", json!({"title": format!("Draft {n}")})).unwrap();
    }
    let v = w.page(&w.mia, Some(&w.tng)).await["topics"].clone();
    assert_eq!(ids(&v), vec!["i1", "i2"], "{v}");
    assert_eq!((&v[0]["comments"], &v[0]["people"], &v[0]["agents"]), (&json!(2), &json!(2), &json!(0)));
    // A week later nobody talks about them.
    w.at(T0 + 8 * DAY);
    assert_eq!(w.page(&w.mia, Some(&w.tng)).await["topics"], json!([]));
}

#[test]
fn admins_arrange_the_workspace_page_and_owners_their_team() {
    let w = W::new();
    let layout = json!({"widgets": [{"kind": "glance", "width": "full"}, {"kind": "topics", "width": "half"}]});
    let team = |t: &str| json!({"team_id": t, "widgets": layout["widgets"]});
    assert!(w.one(&w.mia, "home_layouts", "home", "create", layout.clone()).unwrap_err().contains("only admins"));
    w.one(&w.olga, "home_layouts", "home", "create", layout.clone()).unwrap();
    // One layout per home, under an id both sides know.
    assert!(w.one(&w.olga, "home_layouts", "other", "create", layout.clone()).unwrap_err().contains("'home'"));
    assert!(w.one(&w.mia, "home_layouts", &format!("home-{}", w.tng), "create", team(&w.tng)).unwrap_err().contains("owners"));
    let sec = format!("home-{}", w.sec);
    w.one(&w.pia, "home_layouts", &sec, "create", team(&w.sec)).unwrap();
    // Everyone gets the workspace's, but guests; a private team's stays with the team.
    let seen = |user: &str| -> Vec<String> {
        let b = w.store.bootstrap_for(user).unwrap();
        b["entities"]["home_layouts"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!((seen(&w.mia), seen(&w.gus)), (vec!["home".to_string()], vec![]));
    assert!(seen(&w.pia).contains(&sec));

    for (bad, why) in [
        (json!([{"kind": "glance"}, {"kind": "glance"}]), "already"),
        (json!([{"width": "half"}]), "kind"),
        (json!([{"kind": "glance", "width": "third"}]), "half or full"),
        (json!({"kind": "glance"}), "list"),
    ] {
        let e = w.one(&w.olga, "home_layouts", "home", "update", json!({"widgets": bad})).unwrap_err();
        assert!(e.contains(why), "{e}");
    }
    // A widget only a newer app knows is kept; anything else in it is not.
    let ops = w.one(&w.olga, "home_layouts", "home", "update", json!({"widgets": [{"kind": "weather", "x": 1}]})).unwrap();
    assert_eq!(ops[0].data.as_ref().unwrap()["widgets"], json!([{"kind": "weather", "width": "full"}]));
    // Back to the standard one.
    assert!(w.one(&w.mia, "home_layouts", "home", "delete", json!({})).unwrap_err().contains("only admins"));
    w.one(&w.olga, "home_layouts", "home", "delete", json!({})).unwrap();
    assert_eq!(seen(&w.mia), Vec::<String>::new());
}

#[test]
fn issues_projects_and_views_can_be_pinned() {
    let w = W::new();
    w.issue(&w.mia, &w.tng, "i", "unstarted", json!({}));
    w.issue(&w.pia, &w.sec, "s", "unstarted", json!({}));
    w.one(&w.mia, "projects", "p", "create", json!({"name": "Sync", "team_ids": [w.tng]})).unwrap();
    w.one(&w.mia, "views", "v", "create", json!({"name": "Bugs", "shared": true})).unwrap();
    w.one(&w.mia, "views", "own", "create", json!({"name": "Mine", "shared": false})).unwrap();
    for (id, data) in [("r1", json!({"issue_id": "i", "pinned": true})), ("r2", json!({"project_id": "p", "pinned": true})), ("r3", json!({"view_id": "v", "team_id": w.tng}))] {
        w.one(&w.mia, "home_resources", id, "create", data).unwrap();
    }
    for (data, why) in [
        (json!({"issue_id": "i"}), "already"),
        (json!({"view_id": "own"}), "share the view"),
        (json!({"issue_id": "s"}), "access"),
        (json!({"issue_id": "i", "url": "https://x.example.com"}), "one thing"),
    ] {
        let e = w.one(&w.mia, "home_resources", "x", "create", data.clone()).unwrap_err();
        assert!(e.contains(why), "{data}: {e}");
    }
    // Pia may open her private issue; the workspace may not.
    let e = w.one(&w.pia, "home_resources", "x", "create", json!({"issue_id": "s"})).unwrap_err();
    assert!(e.contains("not everyone"), "{e}");
    w.one(&w.pia, "home_resources", "ok", "create", json!({"issue_id": "s", "team_id": w.sec})).unwrap();
    // The workspace's pins are kept from guests, also of issues they can open.
    let seen = |user: &str| -> usize { w.store.bootstrap_for(user).unwrap()["entities"]["home_resources"].as_array().unwrap().len() };
    assert_eq!((seen(&w.mia), seen(&w.gus)), (3, 1));
    // A deleted thing leaves, and replicas hear about it.
    let ops = w.one(&w.mia, "views", "v", "delete", json!({})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "home_resources" && o.id == "r3" && o.kind == "delete"), "{ops:?}");
}
