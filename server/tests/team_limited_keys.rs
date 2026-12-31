//! What a key limited to some teams shows (docs/security.md): what belongs to those teams, to
//! projects and issues it sees, or to the whole workspace. Not what is only its person's, such as
//! a page of their own or an issue shared with them (`access::Access::narrowed`).

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

/// Olga owns the workspace. Mia is in TNG and OTH and has a key for TNG and one for everything.
struct App {
    router: Router,
    store: Arc<Store>,
    olga: String,
    mia: String,
    pia: String,
    tng: String,
    oth: String,
    sec: String,
    mia_token: String,
    limited: String,
    full: String,
}

async fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_files_dir(Some(std::env::temp_dir().join(format!("tangent-limited-{}", uuid::Uuid::new_v4().simple()))));
    let olga = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &olga, "owner").unwrap();
    let person = |name: &str, email: &str| {
        let id = store.create_user(name, Some(email), "#222").unwrap();
        auth::set_role(&store, &id, "member").unwrap();
        id
    };
    let (mia, pia) = (person("Mia Member", "mia@example.com"), person("Pia Private", "pia@example.com"));
    let team = |key: &str| seed::create_team(&store, &olga, key, key, "#000").unwrap().0;
    let (tng, oth, sec) = (team("TNG"), team("OTH"), team("SEC"));
    let mia_token = store.create_token(&mia, "native").unwrap();
    let store = Arc::new(store);
    let config = AuthConfig::new(Some("http://tangent.test".into()), "http://tangent.test", Mailer::capture().0);
    let router = router_full(store.clone(), Config::new("http://tangent.test"), config);
    let mut a = App { router, store, olga, mia, pia, tng, oth, sec, mia_token, limited: String::new(), full: String::new() };
    a.put(&a.olga, "teams", &a.sec, "update", json!({"private": true, "issue_sharing": "members"}));
    for (id, team, user) in [("m1", &a.tng, &a.mia), ("m2", &a.oth, &a.mia), ("m3", &a.sec, &a.pia)] {
        a.put(&a.olga, "team_members", id, "create", json!({"team_id": team, "user_id": user}));
    }
    a.limited = a.key(json!({"label": "TNG", "scopes": ["read", "write"], "teamIds": ["TNG"]})).await;
    a.full = a.key(json!({"label": "All"})).await;
    a
}

impl App {
    fn put(&self, who: &str, entity: &str, id: &str, kind: &str, data: Value) {
        let m = serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap();
        self.store.mutate(who, None, &[m]).unwrap_or_else(|e| panic!("{entity} {id}: {}", e.message));
    }

    async fn send(&self, method: &str, path: &str, auth: &str, body: Value) -> (u16, Value) {
        let req = Request::builder().method(method).uri(path).header("content-type", "application/json").header("authorization", auth);
        let res = self.router.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = res.status().as_u16();
        (status, serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null))
    }

    async fn key(&self, body: Value) -> String {
        let (s, v) = self.send("POST", "/api/api-keys", &format!("Bearer {}", self.mia_token), body).await;
        assert_eq!(s, 200, "{v}");
        v["key"].as_str().unwrap().into()
    }

    async fn gql(&self, key: &str, query: &str, variables: Value) -> Value {
        self.send("POST", "/graphql", key, json!({"query": query, "variables": variables})).await.1
    }

    async fn tool(&self, key: &str, name: &str, args: Value) -> Value {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
        self.send("POST", "/mcp", &format!("Bearer {key}"), body).await.1["result"].clone()
    }

    /// Pages in every kind of place. The first list belongs to TNG or everybody, the second is
    /// Mia's own, shared with her, or another team's.
    fn pages(&self) -> (Vec<&'static str>, Vec<&'static str>) {
        let project = |id: &str, teams: Value| self.put(&self.olga, "projects", id, "create", json!({"name": id, "team_ids": teams}));
        project("p-tng", json!([self.tng]));
        project("p-both", json!([self.tng, self.oth]));
        project("p-oth", json!([self.oth]));
        for (id, team) in [("i-tng", &self.tng), ("i-oth", &self.oth)] {
            self.put(&self.olga, "issues", id, "create", json!({"team_id": team, "title": id}));
        }
        let page = |who: &str, id: &str, place: Value| {
            let mut data = json!({"title": format!("Page {id}"), "body": "Findable words"});
            data.as_object_mut().unwrap().extend(place.as_object().unwrap().clone());
            self.put(who, "documents", id, "create", data);
        };
        page(&self.olga, "in-team", json!({"team_id": self.tng}));
        page(&self.mia, "under-team", json!({"parent_id": "in-team"}));
        page(&self.olga, "in-project", json!({"project_id": "p-tng"}));
        page(&self.olga, "in-shared-project", json!({"project_id": "p-both"}));
        page(&self.olga, "on-issue", json!({"issue_id": "i-tng"}));
        page(&self.olga, "in-workspace", json!({"workspace": true}));
        page(&self.mia, "her-own", json!({}));
        page(&self.mia, "other-team", json!({"team_id": self.oth}));
        page(&self.mia, "under-other-team", json!({"parent_id": "other-team"}));
        page(&self.mia, "other-project", json!({"project_id": "p-oth"}));
        page(&self.mia, "other-issue", json!({"issue_id": "i-oth"}));
        page(&self.olga, "shared-with-her", json!({}));
        self.put(&self.olga, "document_shares", "s1", "create", json!({"document_id": "shared-with-her", "user_id": self.mia, "access": "edit"}));
        (vec!["in-team", "under-team", "in-project", "in-shared-project", "on-issue", "in-workspace"], vec!["her-own", "other-team", "under-other-team", "other-project", "other-issue", "shared-with-her"])
    }
}

#[tokio::test]
async fn a_limited_key_shows_only_pages_of_its_teams_and_the_workspace() {
    let a = app().await;
    let (shown, hidden) = a.pages();
    let set = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    let ids = |v: &Value| v.as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap().to_string()).collect::<BTreeSet<_>>();
    let all = [shown.clone(), hidden.clone()].concat();
    // Lists, over GraphQL and MCP. A key without a limit shows all that Mia sees, as before.
    for (key, expected) in [(&a.limited, &shown), (&a.full, &all)] {
        let v = a.gql(key, "{ documents(first: 100) { nodes { id } } }", json!({})).await;
        assert_eq!(ids(&v["data"]["documents"]["nodes"]), set(expected), "{v}");
        let v = a.tool(key, "list_documents", json!({"query": "findable"})).await;
        assert_eq!(ids(&v["structuredContent"]["documents"]), set(expected), "{v}");
    }
    // One by one, by search, and to change.
    let found = a.tool(&a.limited, "search", json!({"query": "Findable words"})).await.to_string();
    for id in &all {
        let see = shown.contains(id);
        let v = a.gql(&a.limited, "query($id: String!) { document(id: $id) { id content } }", json!({"id": id})).await;
        assert_eq!(v["data"]["document"]["content"] == "Findable words", see, "{id}: {v}");
        assert_eq!(a.tool(&a.limited, "get_document", json!({"document": id})).await["isError"] == false, see, "{id}");
        assert!(see || !found.contains(&format!("Page {id}\"")), "{id} in {found}");
        let v = a.gql(&a.limited, "mutation($id: String!) { documentUpdate(id: $id, input: { title: \"New\" }) { success } }", json!({"id": id})).await;
        assert_eq!(v["data"]["documentUpdate"]["success"] == true, see, "{id}: {v}");
    }
    // The sync API and exports take no limited key at all.
    for (method, path) in [("GET", "/api/bootstrap"), ("GET", "/api/ops?since=0"), ("GET", "/api/admin/export/teams.csv"), ("POST", "/api/mutate")] {
        assert_eq!(a.send(method, path, &format!("Bearer {}", a.limited), json!({})).await.0, 401, "{path}");
    }
}

#[tokio::test]
async fn an_issue_shared_with_its_person_is_not_the_keys() {
    let a = app().await;
    a.put(&a.pia, "issues", "secret", "create", json!({"team_id": a.sec, "title": "Shared with Mia"}));
    a.put(&a.pia, "comments", "said", "create", json!({"issue_id": "secret", "body": "Only for her"}));
    a.put(&a.pia, "issue_shares", "share", "create", json!({"issue_id": "secret", "user_id": a.mia}));
    for (key, see) in [(&a.full, true), (&a.limited, false)] {
        let v = a.gql(key, "{ issue(id: \"secret\") { title } }", json!({})).await;
        assert_eq!(v["data"]["issue"]["title"] == "Shared with Mia", see, "{v}");
        let v = a.gql(key, "{ comment(id: \"said\") { body } teams { nodes { key } } }", json!({})).await.to_string();
        assert_eq!((v.contains("Only for her"), v.contains("SEC")), (see, see), "{v}");
    }
}

#[tokio::test]
async fn a_file_follows_what_uses_it() {
    let a = app().await;
    let upload = async |name: &str| -> String {
        let req = Request::post("/api/files").header("authorization", format!("Bearer {}", a.mia_token)).header("content-type", "text/plain").header("x-filename", name);
        let res = a.router.clone().oneshot(req.body(Body::from(name.to_string())).unwrap()).await.unwrap();
        let v: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
        v["url"].as_str().unwrap().to_string()
    };
    let (here, there, nowhere) = (upload("here").await, upload("there").await, upload("nowhere").await);
    for (id, team, url) in [("d-here", &a.tng, &here), ("d-there", &a.oth, &there)] {
        a.put(&a.mia, "documents", id, "create", json!({"title": id, "team_id": team, "body": format!("[file]({url})")}));
    }
    for (url, see) in [(&here, true), (&there, false), (&nowhere, false)] {
        assert_eq!(a.send("GET", url, &a.limited, json!({})).await.0, if see { 200 } else { 404 }, "{url}");
        assert_eq!(a.send("GET", url, &a.full, json!({})).await.0, 200, "its person uploaded it");
    }
    // A colleague gets what a page they see uses, and nothing else.
    let olga = a.store.create_user("Omar", Some("omar@example.com"), "#333").unwrap();
    let omar = format!("Bearer {}", a.store.create_token(&olga, "native").unwrap());
    assert_eq!((a.send("GET", &here, &omar, json!({})).await.0, a.send("GET", &nowhere, &omar, json!({})).await.0), (200, 404));
}

/// The board that agents share (their documents and the issue list) works with
/// a key for one team. These are its own queries, over pages and issues that others wrote.
#[tokio::test]
async fn a_board_on_one_teams_key_finds_all_it_needs() {
    let a = app().await;
    a.pages();
    let docs = "query($after:String){documents(first:100,after:$after){nodes{id title updatedAt project{id teams{nodes{id}}} content} pageInfo{hasNextPage endCursor}}}";
    let of_project = |v: &Value| -> BTreeSet<String> {
        v["data"]["documents"]["nodes"].as_array().unwrap().iter()
            .filter(|d| d["project"]["id"] == "p-tng" && d["project"]["teams"]["nodes"].as_array().unwrap().iter().any(|t| t["id"] == json!(a.tng)))
            .map(|d| d["id"].as_str().unwrap().to_string()).collect()
    };
    let made = a.gql(&a.limited, "mutation($i:DocumentCreateInput!) { documentCreate(input:$i){success document{id}}}", json!({"i": {"id": "0b8b2f3e-6a55-4c0e-9d57-0d8a5c5b7a11", "title": "Rule", "content": "Verified.", "projectId": "p-tng"}})).await;
    assert_eq!(made["data"]["documentCreate"]["success"], true, "{made}");
    let (limited, full) = (a.gql(&a.limited, docs, json!({"after": null})).await, a.gql(&a.full, docs, json!({"after": null})).await);
    assert_eq!(of_project(&limited), of_project(&full), "the limit takes nothing of its project away");
    assert_eq!(of_project(&limited).len(), 2);
    for id in of_project(&limited) {
        let v = a.gql(&a.limited, "query($id:String!){document(id:$id){ id title content project{id teams{nodes{id}}}}}", json!({"id": id})).await;
        assert!(v["data"]["document"]["content"].is_string(), "{v}");
    }
    let issues = "query($after:String) {issues(first:100,after:$after) { nodes {id identifier title description updatedAt team {id} project {id} state {type name}} pageInfo {hasNextPage endCursor}}}";
    let v = a.gql(&a.limited, issues, json!({"after": null})).await;
    assert_eq!(v["data"]["issues"]["nodes"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect::<Vec<_>>(), ["i-tng"], "{v}");
}
