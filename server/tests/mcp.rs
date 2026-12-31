//! The native MCP endpoint, driven over real HTTP on an ephemeral port.

use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

struct Client {
    http: reqwest::Client,
    url: String,
    token: String,
    next: i64,
}

impl Client {
    async fn raw(&self, body: Value, token: Option<&str>) -> (u16, String) {
        let mut req = self.http.post(&self.url).header("content-type", "application/json").header("accept", "application/json, text/event-stream");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let res = req.body(body.to_string()).send().await.unwrap();
        (res.status().as_u16(), res.text().await.unwrap())
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let (status, text) = self.raw(json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}), Some(&self.token.clone())).await;
        assert_eq!(status, 200, "{text}");
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["id"], self.next);
        v
    }

    /// Call a tool and return its structured result; the call must succeed.
    async fn tool(&mut self, name: &str, args: Value) -> Value {
        let v = self.rpc("tools/call", json!({"name": name, "arguments": args})).await;
        let result = &v["result"];
        assert_eq!(result["isError"], false, "{name} failed: {v}");
        // The text content carries the same JSON.
        let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        let structured = result["structuredContent"].clone();
        assert_eq!(if text.is_object() { text } else { json!({"items": text}) }, structured);
        structured
    }

    async fn tool_error(&mut self, name: &str, args: Value) -> String {
        let v = self.rpc("tools/call", json!({"name": name, "arguments": args})).await;
        assert_eq!(v["result"]["isError"], true, "{name} should fail: {v}");
        v["result"]["content"][0]["text"].as_str().unwrap().to_string()
    }
}

#[tokio::test]
async fn agent_session_over_http() {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123").unwrap();
    let sam = store.create_user("Sam Lee", Some("sam@example.com"), "#456").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    store.mutate(&admin, None, &[m("labels", "bug", "create", json!({"team_id": team, "name": "Bug"})), m("projects", "p1", "create", json!({"name": "Sync v2"}))]).unwrap();
    let token = tangent_server::compat::create_personal_key(&store, &admin, "agent").unwrap();
    let store = Arc::new(store);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router_with(store.clone(), Config::new(format!("http://{addr}")));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut c = Client { http: reqwest::Client::new(), url: format!("http://{addr}/mcp"), token, next: 0 };

    // Without a token: 401 and a Bearer challenge.
    let (status, _) = c.raw(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}), None).await;
    assert_eq!(status, 401);
    let (status, _) = c.raw(json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}), Some("nope")).await;
    assert_eq!(status, 401);

    // initialize -> notifications/initialized -> tools/list
    let init = c.rpc("initialize", json!({"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}})).await;
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26", "a supported version is echoed");
    assert_eq!(init["result"]["serverInfo"]["name"], "tangent");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    let instructions = init["result"]["instructions"].as_str().unwrap();
    for skill in [include_str!("../src/skills/tangent-issues.md"), include_str!("../src/skills/tangent-collaboration.md")] {
        assert!(instructions.contains(skill));
    }
    let (status, body) = c.raw(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), Some(&c.token.clone())).await;
    assert_eq!((status, body.as_str()), (202, ""));

    let list = c.rpc("tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in [
        "list_teams", "list_states", "list_labels", "list_users", "list_projects", "list_cycles", "search_issues", "get_issue", "create_issue", "update_issue",
        "add_comment",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object", "{t}");
        assert!(!t["description"].as_str().unwrap().is_empty());
    }

    // create_issue with names instead of ids.
    let created = c
        .tool("create_issue", json!({"team": "tng", "title": "Bootstrap is slow on large workspaces", "description": "Takes 9s with 50k issues.",
            "priority": "high", "assignee": "sam@example.com", "labels": ["bug"], "state": "In Progress", "project": "Sync v2"}))
        .await;
    assert_eq!(created["identifier"], "TNG-1");
    assert_eq!(created["state"], "In Progress");
    assert_eq!(created["priority"], 2);
    assert_eq!(created["assignee"]["email"], "sam@example.com");
    assert_eq!(created["labels"], json!(["Bug"]));
    assert_eq!(created["project"], "Sync v2");
    assert_eq!(created["url"], format!("http://{addr}/issue/TNG-1"));
    let issue_id = created["id"].as_str().unwrap().to_string();

    // search_issues finds it by words, team, state and assignee; filters combine.
    let found = c.tool("search_issues", json!({"text": "large workspaces", "team": "TNG", "state": "started", "assignee": "Sam Lee"})).await;
    assert_eq!(found["count"], 1);
    assert_eq!(found["issues"][0]["identifier"], "TNG-1");
    assert_eq!(c.tool("search_issues", json!({"text": "TNG-1"})).await["count"], 1, "an identifier works as search text");
    assert_eq!(c.tool("search_issues", json!({"assignee": "me"})).await["count"], 0);
    assert_eq!(c.tool("search_issues", json!({"assignee": "none"})).await["count"], 0);

    // update_issue: state by name, clear the assignee, change priority.
    let updated = c.tool("update_issue", json!({"issue": "tng-1", "state": "Done", "assignee": null, "priority": 4})).await;
    assert_eq!(updated["state"], "Done");
    assert_eq!(updated["state_type"], "completed");
    assert!(updated["assignee"].is_null());
    assert!(updated["completed_at"].is_string());

    let comment = c.tool("add_comment", json!({"issue": "TNG-1", "body": "Fixed by caching the bootstrap snapshot."})).await;
    assert_eq!(comment["issue"], "TNG-1");

    let issue = c.tool("get_issue", json!({"issue": "TNG-1"})).await;
    assert_eq!(issue["id"], issue_id.as_str());
    assert_eq!(issue["priority_label"], "Low");
    assert_eq!(issue["description"], "Takes 9s with 50k issues.");
    // An agent wrote it through Ada's connection: hers, but not passed off as her.
    assert_eq!((issue["creator"]["kind"].as_str(), issue["creator"]["owner"]["email"].as_str()), (Some("agent"), Some("ada@example.com")));
    assert_eq!(issue["comments"][0]["body"], "Fixed by caching the bootstrap snapshot.");
    assert_eq!((issue["comments"][0]["author"]["name"].as_str(), issue["comments"][0]["author"]["owner"]["email"].as_str()), (Some("Unnamed agent"), Some("ada@example.com")));

    // The writes went through the op log as the token's user, so the apps receive them.
    let ops = store.ops_since(0, 100_000).unwrap();
    let mcp_ops: Vec<_> = ops.iter().filter(|o| o.client_id.as_deref() == Some("mcp")).collect();
    assert!(mcp_ops.iter().any(|o| o.entity == "issues" && o.id == issue_id));
    assert!(mcp_ops.iter().any(|o| o.entity == "comments"));
    assert!(mcp_ops.iter().all(|o| o.actor_id.as_deref() == Some(admin.as_str())));
    // Sam was assigned, so Sam has a notification from Ada.
    let boot = store.bootstrap().unwrap();
    assert!(boot["entities"]["notifications"].as_array().unwrap().iter().any(|n| n["user_id"] == sam && n["kind"] == "assigned"));

    // Reads.
    assert_eq!(c.tool("list_teams", json!({})).await["items"][0]["key"], "TNG");
    assert_eq!(c.tool("list_states", json!({"team": "TNG"})).await["items"].as_array().unwrap().len(), seed::DEFAULT_STATES.len());
    assert_eq!(c.tool("list_labels", json!({"team": "TNG"})).await["items"][0]["name"], "Bug");
    assert_eq!(c.tool("list_users", json!({})).await["items"].as_array().unwrap().len(), 2);
    assert_eq!(c.tool("list_projects", json!({})).await["items"][0]["teams"], json!(["TNG"]));
    assert_eq!(c.tool("list_cycles", json!({"team": "TNG"})).await["items"], json!([]));

    // Failures are tool results the model can read, not protocol errors.
    assert!(c.tool_error("update_issue", json!({"issue": "TNG-1", "state": "Shipped"})).await.contains("Shipped"));
    assert!(c.tool_error("get_issue", json!({"issue": "TNG-99"})).await.contains("TNG-99"));
    assert!(c.tool_error("create_issue", json!({"team": "TNG"})).await.contains("title"));
    assert!(c.tool_error("update_issue", json!({"issue": "TNG-1", "parent": "TNG-1"})).await.contains("own parent"));

    // Protocol errors.
    assert_eq!(c.rpc("tools/call", json!({"name": "drop_database"})).await["error"]["code"], -32602);
    assert_eq!(c.rpc("completion/complete", json!({})).await["error"]["code"], -32601);
    // Clients that list resources whatever the server advertises get an empty list.
    assert_eq!(c.rpc("resources/list", json!({})).await["result"]["resources"], json!([]));
    let (status, text) = c.raw(json!("not json-rpc"), Some(&c.token.clone())).await;
    assert_eq!(status, 200);
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap()["error"]["code"], -32600);
    let res = c.http.post(&c.url).header("authorization", format!("Bearer {}", c.token)).body("{oops").send().await.unwrap();
    assert_eq!(res.status().as_u16(), 400);
    assert_eq!(serde_json::from_str::<Value>(&res.text().await.unwrap()).unwrap()["error"]["code"], -32700);
    let res = c.http.get(&c.url).header("authorization", format!("Bearer {}", c.token)).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 405);
}

async fn serve(store: Arc<Store>, user: &str) -> Client {
    let token = tangent_server::compat::create_personal_key(&store, user, "agent").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router_with(store, Config::new(format!("http://{addr}")));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Client { http: reqwest::Client::new(), url: format!("http://{addr}/mcp"), token, next: 0 }
}

fn identifiers(found: &Value) -> Vec<String> {
    found["issues"].as_array().unwrap().iter().map(|i| i["identifier"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn search_matches_descriptions_comments_identifiers_and_phrases_within_access() {
    let store = Store::open_memory().unwrap();
    let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#123").unwrap();
    tangent_server::auth::set_role(&store, &ada, "owner").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#456").unwrap();
    tangent_server::auth::set_role(&store, &mia, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &ada, "SEC", "Secret", "#000").unwrap();
    store.mutate(&ada, None, &[m("teams", &sec, "update", json!({"private": true})), m("team_members", "mia-tng", "create", json!({"team_id": tng, "user_id": mia}))]).unwrap();
    let titles = [
        ("Bootstrap is slow", "Takes 9s on large workspaces."),
        ("Login button misaligned", ""),
        ("Board view filters", ""),
        ("View of the board from the inbox", ""),
    ];
    let mut writes: Vec<Mutation> = titles.iter().enumerate().map(|(i, (t, d))| m("issues", &format!("t{}", i + 1), "create", json!({"team_id": tng, "title": t, "description": d}))).collect();
    for n in 5..=12 {
        writes.push(m("issues", &format!("t{n}"), "create", json!({"team_id": tng, "title": format!("Filler {n}")})));
    }
    writes.push(m("comments", "c1", "create", json!({"issue_id": "t2", "body": "Probably the websocket reconnect loop again."})));
    writes.push(m("issues", "s1", "create", json!({"team_id": sec, "title": "Key rotation"})));
    writes.push(m("comments", "c2", "create", json!({"issue_id": "s1", "body": "The websocket reconnect loop leaks the key."})));
    store.mutate(&ada, None, &writes).unwrap();
    let store = Arc::new(store);
    let mut mia_c = serve(store.clone(), &mia).await;
    let mut ada_c = serve(store.clone(), &ada).await;

    // Comment bodies, only on issues the caller may see.
    assert_eq!(identifiers(&mia_c.tool("search_issues", json!({"text": "reconnect loop"})).await), vec!["TNG-2"]);
    let mut all = identifiers(&ada_c.tool("search_issues", json!({"text": "websocket"})).await);
    all.sort();
    assert_eq!(all, vec!["SEC-1", "TNG-2"]);
    // Descriptions, every word somewhere in the issue.
    assert_eq!(identifiers(&mia_c.tool("search_issues", json!({"text": "slow workspaces"})).await), vec!["TNG-1"]);
    assert_eq!(mia_c.tool("search_issues", json!({"text": "slow inbox"})).await["count"], 0);
    // Identifier shorthand: the exact issue first, then the identifiers it starts.
    assert_eq!(identifiers(&mia_c.tool("search_issues", json!({"text": "tng2"})).await), vec!["TNG-2"]);
    let ones = identifiers(&mia_c.tool("search_issues", json!({"text": "tng1"})).await);
    assert_eq!(ones[0], "TNG-1", "{ones:?}");
    let mut rest = ones[1..].to_vec();
    rest.sort();
    assert_eq!(rest, vec!["TNG-10", "TNG-11", "TNG-12"]);
    assert_eq!(identifiers(&mia_c.tool("search_issues", json!({"text": "Tng 3"})).await), vec!["TNG-3"]);
    // A hidden team's identifier finds nothing.
    assert_eq!(mia_c.tool("search_issues", json!({"text": "sec1"})).await["count"], 0);
    // Quoted words match only together and in order; loose words match anywhere.
    assert_eq!(identifiers(&mia_c.tool("search_issues", json!({"text": "\"board view\""})).await), vec!["TNG-3"]);
    let mut loose = identifiers(&mia_c.tool("search_issues", json!({"text": "board view"})).await);
    loose.sort();
    assert_eq!(loose, vec!["TNG-3", "TNG-4"]);
    // Words match from their start ("boot" finds "Bootstrap"), and filters still combine.
    assert_eq!(identifiers(&mia_c.tool("search_issues", json!({"text": "boot", "team": "TNG"})).await), vec!["TNG-1"]);
}

/// ISS-19: the MCP tools treat a trashed issue as gone: search, get, update and comment.
#[tokio::test]
async fn trashed_issues_are_gone_from_mcp() {
    let store = Store::open_memory().unwrap();
    let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#123").unwrap();
    let (team, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    store
        .mutate(&ada, None, &[
            m("issues", "keep", "create", json!({"team_id": team, "title": "Zebra keep"})),
            m("issues", "gone", "create", json!({"team_id": team, "title": "Zebra gone"})),
            m("issues", "child", "create", json!({"team_id": team, "title": "Zebra child", "parent_id": "keep"})),
        ])
        .unwrap();
    store.mutate(&ada, None, &[m("issues", "gone", "update", json!({"trashed_at": "now"})), m("issues", "child", "update", json!({"trashed_at": "now"}))]).unwrap();
    let mut c = serve(Arc::new(store), &ada).await;
    assert_eq!(identifiers(&c.tool("search_issues", json!({})).await), vec!["TNG-1"]);
    assert_eq!(identifiers(&c.tool("search_issues", json!({"text": "zebra"})).await), vec!["TNG-1"]);
    let keep = c.tool("get_issue", json!({"issue": "TNG-1"})).await;
    assert_eq!(keep["sub_issues"], json!([]), "a trashed sub-issue is gone");
    for (tool, args) in [
        ("get_issue", json!({"issue": "TNG-2"})),
        ("update_issue", json!({"issue": "TNG-2", "title": "x"})),
        ("add_comment", json!({"issue": "TNG-2", "body": "hi"})),
        ("update_issue", json!({"issue": "TNG-1", "parent": "TNG-2"})),
    ] {
        let err = c.tool_error(tool, args).await;
        assert!(err.contains("no issue matches"), "{tool}: {err}");
    }
}

// ---- wave 11 (agent-platform): API-32 OAuth for MCP clients, API-33 team scoping, and the
// project and comment tools ---------------------------------------------------------------

fn qp(location: &str, key: &str) -> Option<String> {
    let q = location.split_once('?')?.1;
    serde_urlencoded::from_str::<Vec<(String, String)>>(q).ok()?.into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn input_value(html: &str, name: &str) -> Option<String> {
    let at = html.find(&format!("name=\"{name}\" value=\""))?;
    let rest = &html[at + name.len() + 15..];
    Some(rest[..rest.find('"')?].to_string())
}

/// Ada (owner) in TNG and OTH; Sam a member of TNG only. TNG-1 and OTH-1 exist.
async fn two_teams() -> (Arc<Store>, String, String, String, String) {
    let store = Store::open_memory().unwrap();
    let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#123").unwrap();
    tangent_server::auth::set_role(&store, &ada, "owner").unwrap();
    let sam = store.create_user("Sam Lee", Some("sam@example.com"), "#456").unwrap();
    tangent_server::auth::set_role(&store, &sam, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    let (oth, _) = seed::create_team(&store, &ada, "OTH", "Other", "#000").unwrap();
    store.mutate(&ada, None, &[m("team_members", "tm-sam", "create", json!({"team_id": tng, "user_id": sam}))]).unwrap();
    store.mutate(&ada, None, &[m("team_members", "tm-sam2", "create", json!({"team_id": oth, "user_id": sam}))]).unwrap();
    store.mutate(&ada, None, &[m("issues", "i-tng", "create", json!({"team_id": tng, "title": "Resume after sleep"})), m("issues", "i-oth", "create", json!({"team_id": oth, "title": "Other team's plan"}))]).unwrap();
    (Arc::new(store), ada, sam, tng, oth)
}

#[tokio::test]
async fn mcp_clients_discover_register_consent_and_connect_to_some_teams_only() {
    let (store, _ada, sam, tng, _oth) = two_teams().await;
    let sam_token = store.create_token(&sam, "native").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let app = router_with(store.clone(), Config::new(base.clone()));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();

    // 1. No token: 401 naming the protected resource metadata (RFC 9728).
    let res = http.post(format!("{base}/mcp")).header("content-type", "application/json").body(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}).to_string()).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 401);
    let challenge = res.headers()["www-authenticate"].to_str().unwrap().to_string();
    assert_eq!(challenge, format!("Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource\""));
    let meta: Value = http.get(format!("{base}/.well-known/oauth-protected-resource")).send().await.unwrap().text().await.map(|t| serde_json::from_str::<Value>(&t).unwrap()).unwrap();
    assert_eq!(meta["resource"], format!("{base}/mcp"));
    assert_eq!(meta["authorization_servers"], json!([base]));
    // 2. Authorization server metadata (RFC 8414).
    let asm: Value = http.get(format!("{base}/.well-known/oauth-authorization-server")).send().await.unwrap().text().await.map(|t| serde_json::from_str::<Value>(&t).unwrap()).unwrap();
    assert_eq!(asm["issuer"], base);
    assert_eq!(asm["registration_endpoint"], format!("{base}/oauth/register"));
    assert_eq!(asm["token_endpoint"], format!("{base}/oauth/token"));
    assert!(asm["code_challenge_methods_supported"].as_array().unwrap().contains(&json!("S256")));
    // 3. Dynamic client registration (RFC 7591): a public client, no secret.
    let callback = "http://127.0.0.1:33418/callback";
    let res = http.post(format!("{base}/oauth/register")).header("content-type", "application/json").body(json!({"client_name": "Desk Assistant", "redirect_uris": [callback], "token_endpoint_auth_method": "none", "grant_types": ["authorization_code", "refresh_token"]}).to_string()).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 201);
    let reg: Value = res.text().await.map(|t| serde_json::from_str::<Value>(&t).unwrap()).unwrap();
    let client_id = reg["client_id"].as_str().unwrap().to_string();
    assert!(reg["client_secret"].is_null());
    let bad = http.post(format!("{base}/oauth/register")).header("content-type", "application/json").body(json!({"redirect_uris": ["ftp://x"]}).to_string()).send().await.unwrap();
    assert_eq!(bad.status().as_u16(), 400);

    // 4. Consent with PKCE and the MCP resource: the page offers team scoping.
    use base64::Engine;
    use sha2::Digest;
    let verifier = format!("v-{}", uuid::Uuid::new_v4().simple());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    let flow: Vec<(&str, String)> = vec![
        ("client_id", client_id.clone()),
        ("redirect_uri", callback.into()),
        ("response_type", "code".into()),
        ("scope", "read write".into()),
        ("state", "st".into()),
        ("code_challenge", challenge.clone()),
        ("code_challenge_method", "S256".into()),
        ("resource", format!("{base}/mcp")),
    ];
    let cookie = format!("tangent_oauth={sam_token}");
    let page = http.get(format!("{base}/oauth/authorize?{}", serde_urlencoded::to_string(&flow).unwrap())).header("cookie", &cookie).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("Teams this connection can see") && page.contains(&format!("name=\"scope_team\" value=\"{tng}\"")), "{page}");
    // A resource that is not this server is refused (RFC 8707).
    let mut wrong = flow.clone();
    wrong.retain(|(k, _)| *k != "resource");
    wrong.push(("resource", "https://elsewhere.example/mcp".into()));
    let res = http.get(format!("{base}/oauth/authorize?{}", serde_urlencoded::to_string(&wrong).unwrap())).header("cookie", &cookie).send().await.unwrap();
    assert_eq!(qp(res.headers()["location"].to_str().unwrap(), "error").as_deref(), Some("invalid_target"));
    // Sam connects it to TNG only.
    let mut form = flow.clone();
    form.extend([("csrf", input_value(&page, "csrf").unwrap()), ("decision", "approve".into()), ("team_mode", "some".into()), ("scope_team", tng.clone())]);
    let res = http.post(format!("{base}/oauth/authorize")).header("cookie", &cookie).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(&form).unwrap()).send().await.unwrap();
    let code = qp(res.headers()["location"].to_str().unwrap(), "code").expect("a code");
    let res = http
        .post(format!("{base}/oauth/token"))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(serde_urlencoded::to_string([("grant_type", "authorization_code"), ("code", &code), ("client_id", &client_id), ("redirect_uri", callback), ("code_verifier", &verifier), ("resource", &format!("{base}/mcp"))]).unwrap())
        .send()
        .await
        .unwrap();
    let tokens: Value = res.text().await.map(|t| serde_json::from_str::<Value>(&t).unwrap()).unwrap();
    let access = tokens["access_token"].as_str().expect("an access token").to_string();

    // 5. The connection sees and changes TNG only.
    let mut c = Client { http: reqwest::Client::new(), url: format!("{base}/mcp"), token: access, next: 0 };
    let teams = c.tool("list_teams", json!({})).await;
    assert_eq!(teams["items"].as_array().unwrap().iter().map(|t| t["key"].as_str().unwrap()).collect::<Vec<_>>(), ["TNG"]);
    assert_eq!(identifiers(&c.tool("search_issues", json!({})).await), ["TNG-1"]);
    assert!(c.tool_error("get_issue", json!({"issue": "OTH-1"})).await.contains("no issue"));
    assert!(c.tool_error("create_issue", json!({"team": "OTH", "title": "Sneaky"})).await.contains("no team"));
    assert!(c.tool_error("add_comment", json!({"issue": "OTH-1", "body": "peek"})).await.contains("no issue"));
    let made = c.tool("create_issue", json!({"team": "TNG", "title": "Filed from the assistant"})).await;
    assert_eq!(made["identifier"], "TNG-2");
    let creator: String = store.with_conn(|cn| cn.query_row("SELECT creator_id FROM issues WHERE id = ?1", [made["id"].as_str().unwrap()], |r| r.get(0))).unwrap();
    assert_eq!(creator, sam, "the connection acts as the person who consented");
    // Refreshing keeps the team limit.
    let res = http
        .post(format!("{base}/oauth/token"))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(serde_urlencoded::to_string([("grant_type", "refresh_token"), ("refresh_token", tokens["refresh_token"].as_str().unwrap()), ("client_id", &client_id)]).unwrap())
        .send()
        .await
        .unwrap();
    let fresh: Value = res.text().await.map(|t| serde_json::from_str::<Value>(&t).unwrap()).unwrap();
    c.token = fresh["access_token"].as_str().unwrap().to_string();
    assert_eq!(c.tool("list_teams", json!({})).await["items"].as_array().unwrap().len(), 1);

    // 6. A read-only grant (another client: grants only widen) cannot write.
    let res = http.post(format!("{base}/oauth/register")).header("content-type", "application/json").body(json!({"client_name": "Reader", "redirect_uris": [callback], "token_endpoint_auth_method": "none"}).to_string()).send().await.unwrap();
    let reader_id = res.text().await.map(|t| serde_json::from_str::<Value>(&t).unwrap()).unwrap()["client_id"].as_str().unwrap().to_string();
    let client_id = reader_id;
    let mut ro = flow.clone();
    ro.retain(|(k, _)| *k != "scope" && *k != "client_id");
    ro.push(("scope", "read".into()));
    ro.push(("client_id", client_id.clone()));
    let page = http.get(format!("{base}/oauth/authorize?{}", serde_urlencoded::to_string(&ro).unwrap())).header("cookie", &cookie).send().await.unwrap().text().await.unwrap();
    let mut form = ro.clone();
    form.extend([("csrf", input_value(&page, "csrf").unwrap()), ("decision", "approve".into()), ("team_mode", "all".into())]);
    let res = http.post(format!("{base}/oauth/authorize")).header("cookie", &cookie).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(&form).unwrap()).send().await.unwrap();
    let code = qp(res.headers()["location"].to_str().unwrap(), "code").unwrap();
    let res = http
        .post(format!("{base}/oauth/token"))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(serde_urlencoded::to_string([("grant_type", "authorization_code"), ("code", &code), ("client_id", &client_id), ("redirect_uri", callback), ("code_verifier", &verifier)]).unwrap())
        .send()
        .await
        .unwrap();
    let t: Value = res.text().await.map(|t| serde_json::from_str::<Value>(&t).unwrap()).unwrap();
    let mut reader = Client { http: reqwest::Client::new(), url: format!("{base}/mcp"), token: t["access_token"].as_str().unwrap().to_string(), next: 0 };
    assert_eq!(reader.tool("list_teams", json!({})).await["items"].as_array().unwrap().len(), 2, "every team Sam sees");
    assert!(reader.tool_error("create_issue", json!({"team": "TNG", "title": "x"})).await.contains("read-only"));
}

#[tokio::test]
async fn team_limited_api_keys_are_scoped_on_mcp_too() {
    let (store, ada, _sam, tng, _oth) = two_teams().await;
    let (key, _) = tangent_server::compat::keys::create(&store, &ada, "mcp", &tangent_server::compat::keys::Limits { scopes: None, teams: Some(vec![tng.clone()]) }).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router_with(store.clone(), Config::new(format!("http://{addr}")));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut c = Client { http: reqwest::Client::new(), url: format!("http://{addr}/mcp"), token: key, next: 0 };
    assert_eq!(identifiers(&c.tool("search_issues", json!({})).await), ["TNG-1"]);
    assert!(c.tool_error("update_issue", json!({"issue": "OTH-1", "title": "x"})).await.contains("no issue"));
    // Admin Ada sees OTH in the apps, but this key does not.
    assert!(c.tool_error("get_project", json!({"project": "nothing"})).await.contains("project"));
}

#[tokio::test]
async fn an_issue_moves_to_the_team_it_belongs_to() {
    let (store, ada, _sam, tng, _oth) = two_teams().await;
    let mut c = serve(store.clone(), &ada).await;
    c.tool("update_issue", json!({"issue": "TNG-1", "state": "In Progress"})).await;
    c.tool("add_comment", json!({"issue": "TNG-1", "body": "Filed with the wrong team"})).await;
    let moved = c.tool("update_issue", json!({"issue": "TNG-1", "team": "Other", "priority": "high"})).await;
    assert_eq!((&moved["identifier"], &moved["team"], &moved["state_type"], &moved["priority"]), (&json!("OTH-2"), &json!("OTH"), &json!("started"), &json!(2)));
    // The same issue: its comments came along, and its old identifier finds it.
    let old = c.tool("get_issue", json!({"issue": "TNG-1"})).await;
    assert_eq!((&old["identifier"], old["comments"].as_array().unwrap().len()), (&json!("OTH-2"), 1));
    // A state is one of the new team's. The team it is already in changes nothing.
    assert_eq!(c.tool("update_issue", json!({"issue": "OTH-2", "team": "TNG", "state": "completed"})).await["state_type"], "completed");
    assert_eq!(c.tool("update_issue", json!({"issue": "TNG-1", "team": "TNG"})).await["identifier"], "TNG-1");
    assert!(c.tool_error("update_issue", json!({"issue": "TNG-1", "team": null})).await.contains("every issue is in one"));
    assert!(c.tool_error("update_issue", json!({"issue": "TNG-1", "team": "NOPE"})).await.contains("team"));

    // Its project takes in the new team, unless the issue leaves the project.
    c.tool("create_project", json!({"name": "Offline mode", "teams": ["TNG"]})).await;
    c.tool("update_issue", json!({"issue": "TNG-1", "project": "Offline mode"})).await;
    let out = c.tool("update_issue", json!({"issue": "TNG-1", "team": "OTH", "project": null})).await;
    assert_eq!((&out["team"], &out["project"]), (&json!("OTH"), &Value::Null));

    // A key limited to one team moves nothing out of it, and doesn't learn of the other.
    let (key, _) = tangent_server::compat::keys::create(&store, &ada, "mcp", &tangent_server::compat::keys::Limits { scopes: None, teams: Some(vec![tng]) }).unwrap();
    c.tool("create_issue", json!({"team": "TNG", "title": "Stays"})).await;
    c.token = key;
    assert!(c.tool_error("update_issue", json!({"issue": "TNG-2", "team": "OTH"})).await.contains("no team"));
    assert_eq!(c.tool("get_issue", json!({"issue": "TNG-2"})).await["team"], "TNG");
}

#[tokio::test]
async fn mcp_edits_projects_and_comments() {
    let (store, ada, sam, _tng, _oth) = two_teams().await;
    let mut c = serve(store.clone(), &ada).await;
    let names: Vec<String> = c.rpc("tools/list", json!({})).await["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    for t in ["get_project", "create_project", "update_project", "list_comments", "update_comment", "delete_comment"] {
        assert!(names.iter().any(|n| n == t), "missing {t}");
    }
    // Projects: create, change, read back.
    let p = c.tool("create_project", json!({"name": "Offline mode", "teams": ["TNG"], "lead": "sam@example.com", "status": "planned", "target_date": "2027-03-31", "priority": "high"})).await;
    assert_eq!(p["name"], "Offline mode");
    assert_eq!(p["lead"], "Sam Lee");
    let p = c.tool("update_project", json!({"project": "Offline mode", "status": "started", "description": "Work without a connection."})).await;
    assert_eq!(p["status"], "started");
    let got = c.tool("get_project", json!({"project": p["identifier"]})).await;
    assert_eq!(got["description"], "Work without a connection.");
    assert_eq!(got["target_date"], "2027-03-31");
    let ops = store.ops_since(0, 100_000).unwrap();
    assert!(ops.iter().any(|o| o.entity == "projects" && o.client_id.as_deref() == Some("mcp")));
    // Comments: thread, list, edit (author only), delete.
    let root = c.tool("add_comment", json!({"issue": "TNG-1", "body": "Repro on 14.2"})).await;
    let reply = c.tool("add_comment", json!({"issue": "TNG-1", "body": "And on 15.0", "parent": root["id"]})).await;
    let list = c.tool("list_comments", json!({"issue": "TNG-1"})).await;
    assert_eq!(list["comments"].as_array().unwrap().len(), 2);
    assert_eq!(list["comments"][1]["parent"], root["id"]);
    let edited = c.tool("update_comment", json!({"id": reply["id"], "body": "And on 15.0 beta 2"})).await;
    assert_eq!(edited["body"], "And on 15.0 beta 2");
    store.mutate(&sam, None, &[m("comments", "c-sam", "create", json!({"issue_id": "i-tng", "body": "Sam's note"}))]).unwrap();
    assert!(c.tool_error("update_comment", json!({"id": "c-sam", "body": "rewrite"})).await.contains("author"));
    let del = c.tool("delete_comment", json!({"id": reply["id"]})).await;
    assert_eq!(del["deleted"], true);
    assert_eq!(c.tool("list_comments", json!({"issue": "TNG-1"})).await["comments"].as_array().unwrap().len(), 2);
    let mut sam_c = serve(store.clone(), &sam).await;
    assert!(sam_c.tool_error("delete_comment", json!({"id": root["id"]})).await.contains("author or an admin"));
}

// ---- wave 11 fixes ---------------------------------------------------------------------------

/// Dynamic client registration stays open (the MCP authorization spec), but each address gets
/// 10 an hour, at most 200 clients wait for someone to authorize them, Settings › API never
/// lists them as the workspace's apps, and those nobody authorizes in a day (or nobody uses for
/// 90 days) are removed.
#[tokio::test]
async fn dynamic_registration_is_rate_limited_capped_hidden_and_pruned() {
    let (store, ada, sam, _tng, _oth) = two_teams().await;
    let ada_key = tangent_server::compat::create_personal_key(&store, &ada, "settings").unwrap();
    let sam_key = tangent_server::compat::create_personal_key(&store, &sam, "settings").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let app = router_with(store.clone(), Config::new(base.clone()));
    // The test client stands behind a proxy on loopback that the operator trusts.
    store.set_trusted_proxies(vec![tangent_server::security::allowlist::Range::parse("127.0.0.1").unwrap()]);
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
    let http = reqwest::Client::new();
    let register = |ip: String, name: String| {
        let (http, base) = (http.clone(), base.clone());
        async move {
            let res = http
                .post(format!("{base}/oauth/register"))
                .header("content-type", "application/json")
                .header("x-forwarded-for", ip)
                .body(json!({"client_name": name, "redirect_uris": ["http://127.0.0.1:9/cb"], "token_endpoint_auth_method": "none"}).to_string())
                .send()
                .await
                .unwrap();
            let status = res.status().as_u16();
            (status, serde_json::from_str::<Value>(&res.text().await.unwrap()).unwrap_or(Value::Null))
        }
    };
    let mut ids = vec![];
    for n in 0..10 {
        let (s, reg) = register("203.0.113.5".into(), format!("Tool {n}")).await;
        assert_eq!(s, 201, "{reg}");
        ids.push(reg["client_id"].as_str().unwrap().to_string());
    }
    let (s, reg) = register("203.0.113.5".into(), "One too many".into()).await;
    assert_eq!(s, 429, "the 11th from one address in an hour: {reg}");
    assert_eq!(register("198.51.100.7".into(), "Elsewhere".into()).await.0, 201, "another address may");

    // Settings › API lists the workspace's own apps, never self-registered clients.
    let res = http.get(format!("{base}/api/oauth/apps")).header("authorization", format!("Bearer {ada_key}")).send().await.unwrap();
    let apps: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
    assert_eq!(apps["apps"], json!([]), "{apps}");
    // Sam authorizes one: it shows under his Authorized apps, marked as registered by itself.
    let kept = ids[0].clone();
    let ts = tangent_server::time::format_ts(store.now_ms());
    store.with_conn(|c| c.execute("INSERT INTO oauth_grants (user_id, client_id, scopes, created_at, updated_at) VALUES (?1, ?2, 'read', ?3, ?3)", rusqlite::params![sam, kept, ts])).unwrap();
    let res = http.get(format!("{base}/api/oauth/authorizations")).header("authorization", format!("Bearer {sam_key}")).send().await.unwrap();
    let auths: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
    assert_eq!(auths["authorizations"][0]["clientId"], json!(kept), "{auths}");
    assert_eq!(auths["authorizations"][0]["dynamic"], true);

    // A day later, the ones nobody authorized are gone; the authorized one stays.
    let count = || store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM oauth_apps", [], |r| r.get::<_, i64>(0))).unwrap();
    assert_eq!(count(), 11);
    let now = store.now_ms();
    store.set_now(Some(now + 25 * 3600 * 1000));
    store.tick().unwrap();
    assert_eq!(count(), 1, "unauthorized clients are pruned after a day");
    // Unused for 90 days, it goes too, with its grant.
    store.set_now(Some(now + 92 * 24 * 3600 * 1000));
    store.tick().unwrap();
    assert_eq!(count(), 0, "a client unused for 90 days is pruned");
    let grants: i64 = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM oauth_grants", [], |r| r.get(0))).unwrap();
    assert_eq!(grants, 0);

    // At most 200 clients wait for anyone to authorize them, from however many addresses.
    for n in 0..200 {
        assert_eq!(register(format!("192.0.2.{}", n / 10), format!("Flood {n}")).await.0, 201);
    }
    assert_eq!(register("192.0.2.250".into(), "Flood 201".into()).await.0, 429, "the pending cap");
}

/// A team-scoped connection's project tools stay inside its teams: a project it creates or
/// changes must belong only to those teams.
#[tokio::test]
async fn team_scoped_connections_create_and_change_projects_only_inside_their_teams() {
    let (store, ada, _sam, tng, oth) = two_teams().await;
    store.mutate(&ada, None, &[m("projects", "p-shared", "create", json!({"name": "Shared", "team_ids": [tng, oth]}))]).unwrap();
    let (key, _) = tangent_server::compat::keys::create(&store, &ada, "mcp", &tangent_server::compat::keys::Limits { scopes: None, teams: Some(vec![tng.clone()]) }).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router_with(store.clone(), Config::new(format!("http://{addr}")));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut c = Client { http: reqwest::Client::new(), url: format!("http://{addr}/mcp"), token: key, next: 0 };
    // A project shared with OTH is outside the connection, even though it can see it via TNG.
    assert!(c.tool_error("update_project", json!({"project": "Shared", "name": "Renamed"})).await.contains("limited to other teams"));
    assert!(c.tool_error("update_project", json!({"project": "Shared", "teams": ["TNG"]})).await.contains("limited to other teams"));
    // A project with no team belongs to the whole workspace: also outside.
    assert!(c.tool_error("create_project", json!({"name": "Everywhere"})).await.contains("limited to other teams"));
    let name: String = store.with_conn(|cn| cn.query_row("SELECT name FROM projects WHERE id = 'p-shared'", [], |r| r.get(0))).unwrap();
    assert_eq!(name, "Shared");
    // Inside TNG it works.
    let p = c.tool("create_project", json!({"name": "Just TNG", "teams": ["TNG"]})).await;
    assert_eq!(p["name"], "Just TNG");
    let p = c.tool("update_project", json!({"project": "Just TNG", "status": "started"})).await;
    assert_eq!(p["status"], "started");
}
