//! Lean sync (details.rs): a lean bootstrap leaves the heavy parts out and says so, details
//! return exactly those parts, lookup finds text in them, and none of it shows a caller more
//! than the full bootstrap would.
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::store::Mutation;
use tangent_server::{Store, router, seed};

fn create(entity: &str, id: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}"), "entity": entity, "id": id, "kind": "create", "data": data})).unwrap()
}

struct Server {
    store: Arc<Store>,
    base: String,
    http: reqwest::Client,
}

impl Server {
    async fn start() -> (Self, String, String) {
        let store = Arc::new(Store::open_memory().unwrap());
        let admin = store.create_user("Admin", None, "#000").unwrap();
        let token = store.create_token(&admin, "test").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = router(store.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (Server { store, base, http: reqwest::Client::new() }, admin, token)
    }
    async fn get(&self, path: &str, token: &str) -> Value {
        self.http.get(format!("{}{path}", self.base)).bearer_auth(token).send().await.unwrap().text().await.map(|t| serde_json::from_str(&t).unwrap()).unwrap()
    }
    async fn post(&self, path: &str, token: &str, body: Value) -> (u16, Value) {
        let r = self.http.post(format!("{}{path}", self.base)).bearer_auth(token).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
        (r.status().as_u16(), serde_json::from_str(&r.text().await.unwrap()).unwrap_or(Value::Null))
    }
}

fn row<'a>(rows: &'a Value, id: &str) -> &'a Value {
    rows.as_array().unwrap().iter().find(|r| r["id"] == id).unwrap_or(&Value::Null)
}

fn ids(rows: &Value) -> Vec<&str> {
    let mut v: Vec<&str> = rows.as_array().unwrap().iter().filter_map(|r| r["id"].as_str()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn lean_bootstrap_details_and_lookup() {
    let (s, admin, token) = Server::start().await;
    tangent_server::auth::set_role(&s.store, &admin, "owner").unwrap();
    let (team, _) = seed::create_team(&s.store, &admin, "eng", "Engineering", "#123").unwrap();
    s.store
        .mutate(&admin, None, &[
            create("projects", "p", json!({"name": "Launch", "team_ids": [team]})),
            create("initiatives", "n", json!({"name": "Grow"})),
            create("home_layouts", "home", json!({"widgets": []})),
            create("issues", "i", json!({"team_id": team, "title": "Slow list", "description": "The résumé caches are retried by a brown fox"})),
            create("issues", "quiet", json!({"team_id": team, "title": "Nothing to say"})),
            create("comments", "c", json!({"issue_id": "i", "body": "Crashing on wake"})),
            create("comments", "pc", json!({"project_id": "p", "body": "On the project"})),
            create("home_resources", "pin", json!({"issue_id": "i", "pinned": true})),
            create("reactions", "rc", json!({"comment_id": "c", "emoji": "👍"})),
            create("reactions", "ri", json!({"issue_id": "i", "emoji": "🎉"})),
            create("reactions", "rp", json!({"comment_id": "pc", "emoji": "👍"})),
            create("documents", "d", json!({"title": "Notes", "workspace": true, "body": "See tangent://document/other for the plan"})),
            create("comments", "dc", json!({"document_id": "d", "body": "Page comment"})),
        ])
        .unwrap();

    // Following a thread is private: mine comes with the details, never someone else's.
    let other = s.store.create_user("Other", None, "#888").unwrap();
    tangent_server::auth::set_role(&s.store, &other, "admin").unwrap();
    s.store.mutate(&other, None, &[create("comments", "oc", json!({"issue_id": "i", "parent_id": "c", "body": "Me too"}))]).unwrap();
    let follows: Vec<String> = s.store.with_conn(|c| c.prepare("SELECT user_id FROM thread_subscriptions WHERE comment_id = 'c' ORDER BY user_id").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap());
    assert_eq!(follows.len(), 2, "both people follow the thread");

    // The app learns from this header that an update added fields to rows it already has.
    let me = s.http.get(format!("{}/api/me", s.base)).bearer_auth(&token).send().await.unwrap();
    assert_eq!(me.headers()["x-tangent-rows"].to_str().unwrap().len(), 16);

    let full = s.get("/api/bootstrap", &token).await;
    let lean = s.get("/api/bootstrap?lean=true&archive_index=true", &token).await;
    assert_eq!((&full["lean"], &lean["lean"]), (&Value::Null, &json!(true)));
    assert_eq!(full["seq"], lean["seq"]);
    // An older app's bootstrap is unchanged.
    assert_eq!(row(&full["entities"]["issues"], "i")["description"], "The résumé caches are retried by a brown fox");
    assert!(row(&full["entities"]["issues"], "i").as_object().unwrap().contains_key("due_date"));
    let e = &lean["entities"];
    // Projects and initiatives go whole: an empty value is sent as one, so absent only ever
    // means that a client's row is older than the field.
    for (entity, id, fields) in [("projects", "p", ["summary", "agent_ids", "agent_instructions", "member_ids"]), ("initiatives", "n", ["summary", "agent_ids", "agent_instructions", "member_ids"])] {
        for field in fields {
            let value = &row(&full["entities"][entity], id)[field];
            assert!(!value.is_null() && row(&e[entity], id).get(field) == Some(value), "{entity}.{field}");
        }
    }
    let issue = row(&e["issues"], "i");
    assert_eq!((issue["title"].as_str(), &issue["body_ref"], issue.get("description"), issue.get("due_date")), (Some("Slow list"), &json!(true), None, None));
    let page = row(&e["documents"], "d");
    assert_eq!((page["title"].as_str(), &page["body_ref"], page.get("body")), (Some("Notes"), &json!(true), None));
    assert!(page["revision"].is_number());
    assert_eq!((ids(&e["comments"]), ids(&e["reactions"])), (vec!["pc"], vec!["rp"]));
    // Everything else is the full copy's rows, only without nulls: whatever is synced next is
    // covered too, unless someone leaves it out on purpose.
    let slim = ["issues", "documents", "comments", "reactions", "thread_subscriptions", "media_captions", "agent_activities"];
    for (name, rows) in full["entities"].as_object().unwrap() {
        assert!(e[name].is_array(), "{name} is missing");
        if !slim.contains(&name.as_str()) {
            let mut rows = rows.as_array().unwrap().clone();
            rows.iter_mut().for_each(|r| r.as_object_mut().unwrap().retain(|_, v| !v.is_null()));
            assert_eq!(e[name], Value::Array(rows), "{name}");
        }
    }
    assert_eq!((ids(&e["home_layouts"]), ids(&e["home_resources"])), (vec!["home"], vec!["pin"]));

    // Details carry exactly what was left out.
    let (code, d) = s.post("/api/details", &token, json!({"issues": ["i", "gone"], "documents": ["d"]})).await;
    assert_eq!((code, &d["seq"], &d["missing"]), (200, &lean["seq"], &json!([{"entity": "issues", "id": "gone"}])));
    let part = |id: &str| d["details"].as_array().unwrap().iter().find(|x| x["id"] == id).unwrap()["rows"].clone();
    assert_eq!(row(&part("i")["issues"], "i")["description"], "The résumé caches are retried by a brown fox");
    assert_eq!((ids(&part("i")["comments"]), ids(&part("i")["reactions"])), (vec!["c", "oc"], vec!["rc", "ri"]));
    let mine = part("i")["thread_subscriptions"].as_array().unwrap().clone();
    assert_eq!((mine.len(), &mine[0]["user_id"]), (1, &json!(admin)));
    assert!(!e["thread_subscriptions"].as_array().unwrap().iter().any(|r| r["comment_id"] == "c"));
    assert_eq!(row(&part("d")["documents"], "d")["body"], "See tangent://document/other for the plan");
    assert_eq!(ids(&part("d")["comments"]), vec!["dc"]);
    // A comment's link finds what it is on.
    let (_, d) = s.post("/api/details", &token, json!({"comments": ["dc", "pc"]})).await;
    assert_eq!((d["details"].as_array().unwrap().len(), &d["details"][0]["id"], &d["missing"]), (1, &json!("d"), &json!([{"entity": "comments", "id": "pc"}])));
    assert_eq!(s.post("/api/details", &token, json!({"issues": vec!["i"; 65]})).await.0, 400);
    assert_eq!(s.post("/api/details", &token, json!({})).await.0, 200, "an empty request is how an app asks whether the server can do this");
    assert_eq!(s.post("/api/details", "wrong", json!({})).await.0, 401);

    // Words, stems, accents, comments and phrases; each says which part of the query it met.
    let (_, r) = s.post("/api/lookup", &token, json!({"terms": ["resume", "crashes", "absent"], "phrases": [["brown", "fox"], ["fox", "brown"]]})).await;
    assert_eq!(ids(&r["issues"]), vec!["i"]);
    let mut terms: Vec<i64> = r["issues"][0]["terms"].as_array().unwrap().iter().filter_map(Value::as_i64).collect();
    terms.sort();
    assert_eq!((terms, &r["issues"][0]["phrases"], &r["issues"][0]["snippet"]["source"]), (vec![0, 1], &json!([0]), &json!("description")));
    let (_, r) = s.post("/api/lookup", &token, json!({"contains": "tangent://document/other"})).await;
    assert_eq!((ids(&r["issues"]), ids(&r["documents"])), (vec![], vec!["d"]));
    assert_eq!(s.post("/api/lookup", &token, json!({})).await.0, 400);

    // Archived issues keep their compact row; their comments still load, their text does not.
    let archive: Mutation = serde_json::from_value(json!({"mutation_id": "a", "entity": "issues", "id": "i", "kind": "update", "data": {"archived_at": "2026-12-12T00:00:00.000Z"}})).unwrap();
    s.store.mutate(&admin, None, &[archive]).unwrap();
    let lean = s.get("/api/bootstrap?lean=true&archive_index=true", &token).await;
    assert_eq!(row(&lean["entities"]["issues"], "i")["archive_ref"], true);
    let (_, d) = s.post("/api/details", &token, json!({"issues": ["i"]})).await;
    let rows = &d["details"][0]["rows"];
    assert_eq!((&rows["issues"][0]["archive_ref"], rows["issues"][0].get("description"), ids(&rows["comments"])), (&json!(true), None, vec!["c", "oc"]));
}

#[tokio::test]
async fn lean_reads_show_only_what_the_caller_may_see() {
    let (s, admin, _) = Server::start().await;
    let member = s.store.create_user("Member", None, "#888").unwrap();
    tangent_server::auth::set_role(&s.store, &member, "member").unwrap();
    let token = s.store.create_token(&member, "test").unwrap();
    let (team, _) = seed::create_team(&s.store, &admin, "sec", "Secret", "#123").unwrap();
    let private: Mutation = serde_json::from_value(json!({"mutation_id": "t", "entity": "teams", "id": team, "kind": "update", "data": {"private": true}})).unwrap();
    s.store
        .mutate(&admin, None, &[
            private,
            create("issues", "hidden", json!({"team_id": team, "title": "Hidden", "description": "classified words"})),
            create("comments", "hc", json!({"issue_id": "hidden", "body": "classified comment"})),
            create("documents", "mine", json!({"title": "Diary", "body": "classified diary"})),
        ])
        .unwrap();
    let lean = s.get("/api/bootstrap?lean=true&archive_index=true", &token).await;
    assert_eq!((ids(&lean["entities"]["issues"]), ids(&lean["entities"]["documents"])), (vec![], vec![]));
    let (_, d) = s.post("/api/details", &token, json!({"issues": ["hidden"], "documents": ["mine"], "comments": ["hc"]})).await;
    assert_eq!((d["details"].as_array().unwrap().len(), d["missing"].as_array().unwrap().len()), (0, 3));
    // Not even which issue the comment is on.
    assert_eq!(s.post("/api/details", &token, json!({"comments": ["hc"]})).await.1["missing"], json!([{"entity": "comments", "id": "hc"}]));
    let (_, r) = s.post("/api/lookup", &token, json!({"terms": ["classified"]})).await;
    assert_eq!((&r["issues"], &r["documents"]), (&json!([]), &json!([])));
    let (_, r) = s.post("/api/lookup", &token, json!({"contains": "classified"})).await;
    assert_eq!((&r["issues"], &r["documents"]), (&json!([]), &json!([])));
}
