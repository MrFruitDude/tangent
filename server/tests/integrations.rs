//! The integration directory (INT-83), its submission checks (INT-84) and the connector core:
//! encrypted connection credentials, the retrying outbound client and connector health.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, connections, integrations, outbound, router_full, seed};
use tower::ServiceExt;

const T0: i64 = 1_800_000_000_000;

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

// ---- INT-84: every listing is checked ---------------------------------------------------------

/// GitHub-style heading anchors of a Markdown file.
fn anchors(path: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| l.starts_with('#'))
        .map(|l| {
            l.trim_start_matches('#')
                .trim()
                .to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-')
                .collect::<String>()
                .replace(' ', "-")
        })
        .collect()
}

#[test]
fn catalog_entries_are_valid() {
    let catalog = integrations::catalog();
    let problems = integrations::validate(&catalog);
    assert!(problems.is_empty(), "catalog problems:\n{}", problems.join("\n"));
    let entries = catalog["entries"].as_array().unwrap();
    assert!(entries.len() >= 10);

    // Checks that need the repository: docs and anchors exist, DIR rows exist and pass.
    let manifest: Value = serde_json::from_slice(&std::fs::read(root().join("docs/integrations/directory.json")).unwrap()).unwrap();
    let dir: std::collections::HashMap<&str, &Value> = manifest["rows"].as_array().unwrap().iter().map(|r| (r["id"].as_str().unwrap(), r)).collect();
    let mut problems = vec![];
    for e in entries {
        let id = e["id"].as_str().unwrap();
        let mut paths = vec![e["docs"].as_str().unwrap()];
        if e["install"]["kind"] == "docs" {
            paths.push(e["install"]["target"].as_str().unwrap());
        }
        for p in paths {
            let (file, anchor) = p.split_once('#').map_or((p, None), |(f, a)| (f, Some(a)));
            let path = root().join(file);
            if !path.exists() {
                problems.push(format!("{id}: {file} does not exist"));
            } else if let Some(a) = anchor
                && !anchors(&path).iter().any(|h| h == a)
            {
                problems.push(format!("{id}: {file} has no heading #{a}"));
            }
        }
        if let Some(d) = e["dir"].as_str() {
            match dir.get(d) {
                None => problems.push(format!("{id}: {d} is not a row of directory.json")),
                Some(row) if row["status"] != "have" || !row["test"].is_string() => {
                    problems.push(format!("{id}: {d} is not proven yet (status {}, test {})", row["status"], row["test"]))
                }
                Some(row) if e["party"] == "third" && row["name"].as_str().map(str::to_lowercase) != e["name"].as_str().map(str::to_lowercase) => {
                    problems.push(format!("{id}: {d} is {}, not {}", row["name"], e["name"]))
                }
                _ => {}
            }
        }
    }
    assert!(problems.is_empty(), "catalog problems:\n{}", problems.join("\n"));
    // The submission guide exists and covers all three requests.
    let guide = std::fs::read_to_string(root().join("docs/integrations/submit.md")).unwrap();
    for section in ["## Submit a listing", "## Update a listing", "## Remove a listing", "catalog_entries_are_valid"] {
        assert!(guide.contains(section), "submit.md lacks {section}");
    }
}

#[test]
fn the_schema_rejects_broken_listings() {
    let good = integrations::catalog();
    let first = good["entries"].as_array().unwrap().iter().find(|e| e["party"] == "third").unwrap().clone();
    let check = |change: &dyn Fn(&mut Value)| {
        let mut e = first.clone();
        change(&mut e);
        let mut cat = good.clone();
        cat["entries"] = json!([e]);
        integrations::validate(&cat).join("; ")
    };
    assert_eq!(check(&|_| {}), "");
    assert!(check(&|e| e["id"] = json!("Bad Id")).contains("`id`"));
    assert!(check(&|e| e["category"] = json!("games")).contains("`category`"));
    assert!(check(&|e| e["party"] = json!("partner")).contains("`party`"));
    assert!(check(&|e| e["publisher"] = json!("Tangent")).contains("own publisher"));
    assert!(check(&|e| e["dir"] = Value::Null).contains("DIR row"));
    assert!(check(&|e| e["dir"] = json!("DIR-9")).contains("DIR-nnn"));
    assert!(check(&|e| e["via"] = json!(["carrier-pigeon"])).contains("`via`"));
    assert!(check(&|e| e["install"] = json!({"kind": "url", "target": "http://example.com"})).contains("`install`"));
    assert!(check(&|e| e["install"] = json!({"kind": "settings", "target": "billing"})).contains("`install`"));
    assert!(check(&|e| e["install"] = json!({"kind": "docs", "target": "../secrets.md"})).contains("`install`"));
    assert!(check(&|e| e["docs"] = json!("https://example.com/docs")).contains("`docs`"));
    assert!(check(&|e| e["website"] = json!("javascript:alert(1)")).contains("`website`"));
    assert!(check(&|e| e["health"] = json!("vibes")).contains("`health`"));
    assert!(check(&|e| e["summary"] = json!("x".repeat(200))).contains("`summary`"));
    assert!(check(&|e| e["tagline"] = json!("extra")).contains("unknown field"));
    // `clients`: the names and redirect URIs an app registers with, when not the listing's name.
    assert_eq!(check(&|e| e["clients"] = json!({"names": ["Attio"], "redirects": ["https://app.attio.com/", "myapp://"]})), "");
    assert!(check(&|e| e["clients"] = json!(["Attio"])).contains("`clients`"));
    assert!(check(&|e| e["clients"] = json!({})).contains("`clients`"));
    assert!(check(&|e| e["clients"] = json!({"names": []})).contains("`clients.names`"));
    assert!(check(&|e| e["clients"] = json!({"redirects": ["app.attio.com"]})).contains("`clients.redirects`"));
    assert!(check(&|e| e["clients"] = json!({"names": ["A"], "hosts": ["x"]})).contains("`clients`"));
    // `links` health is only for listings that just build links.
    assert!(check(&|e| e["health"] = json!("links")).contains("only build links"));
    assert_eq!(check(&|e| {
        e["health"] = json!("links");
        e["via"] = json!(["links"]);
    }), "");
    let mut dup = good.clone();
    dup["entries"] = json!([first.clone(), first.clone()]);
    assert!(integrations::validate(&dup).join(";").contains("duplicate id"));
    let mut first_party = first.clone();
    first_party["party"] = json!("first");
    let mut cat = good.clone();
    cat["entries"] = json!([first_party]);
    assert!(integrations::validate(&cat).join(";").contains("published by Tangent"));
}

// ---- INT-83: the directory with health --------------------------------------------------------

struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    mia: String,
    gus: String,
    pia: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
}

fn app_with(config: Config) -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#333").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let gus = store.create_user("Gus Guest", Some("gus@example.com"), "#444").unwrap();
    auth::set_role(&store, &gus, "guest").unwrap();
    let pia = store.create_user("Pia Private", Some("pia@example.com"), "#555").unwrap();
    auth::set_role(&store, &pia, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &gus), (&sec, &pia)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let auth = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    let router = router_full(store.clone(), config, auth);
    App { router, store, owner, mia, gus, pia, sec, tok }
}

fn app() -> App {
    app_with(Config::new("http://tangent.test"))
}

impl App {
    async fn send(&self, user: Option<&str>, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(u) = user {
            req = req.header("authorization", format!("Bearer {}", self.tok[u]));
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn directory(&self, user: &str) -> Value {
        let (s, body) = self.send(Some(user), "GET", "/api/integrations/directory", None).await;
        assert_eq!(s, StatusCode::OK, "{body}");
        body
    }
}

fn entry<'a>(dir: &'a Value, id: &str) -> &'a Value {
    dir["entries"].as_array().unwrap().iter().find(|e| e["id"] == id).unwrap_or_else(|| panic!("no {id}"))
}

#[tokio::test]
async fn the_directory_lists_every_listing_with_its_health() {
    let mut config = Config::new("http://tangent.test");
    config.github_webhook_secret = Some("s".into());
    let a = app_with(config);
    let dir = a.directory(&a.mia).await;
    let catalog = integrations::catalog();
    assert_eq!(dir["entries"].as_array().unwrap().len(), catalog["entries"].as_array().unwrap().len());
    assert_eq!(dir["categories"], catalog["categories"]);
    for listing in dir["entries"].as_array().unwrap() {
        let id = listing["id"].as_str().unwrap();
        match listing["install"]["kind"].as_str().unwrap() {
            "settings" => assert!(integrations::SETTINGS_TARGETS.contains(&listing["install"]["target"].as_str().unwrap())),
            "url" => assert!(listing["install"]["target"].as_str().unwrap().starts_with("https://")),
            "setup" => {
                assert_eq!(listing["install"]["target"], format!("/integrations/{id}"));
                assert!(listing["setup"]["instructions"].as_str().is_some_and(|text| !text.is_empty()));
                let method = listing["setup"]["method"].as_str().unwrap();
                assert!(["key", "webhooks", "mcp", "connectors", "figma", "oauth", "embed", "links"].contains(&method));
                if method == "oauth" {
                    assert!(listing["via"].as_array().unwrap().contains(&json!("oauth")), "{id}");
                    assert!(listing["setup"]["registrationPath"].as_str().unwrap().starts_with("/oauth/apps/new?name="));
                }
            }
            kind => panic!("{id} has no setup destination ({kind})"),
        }
    }
    let spike = entry(&dir, "spike");
    assert_eq!(spike["install"], json!({"kind":"settings","target":"monitoring"}));
    assert_eq!(spike["health"], json!({"key":"spike","state":"available","detail":"Not connected"}));
    let tally = entry(&dir, "tally");
    assert_eq!(tally["party"], "third");
    assert_eq!(tally["install"], json!({"kind": "settings", "target": "inbound"}));
    assert_eq!(tally["website"], "https://tally.so");
    assert_eq!(entry(&dir, "github")["party"], "first");
    // Fresh workspace: available, or unavailable where the server lacks configuration.
    assert_eq!(entry(&dir, "github")["health"]["state"], "available");
    assert_eq!(entry(&dir, "inbound")["health"]["state"], "available");
    assert_eq!(entry(&dir, "email")["health"]["state"], "unavailable");
    assert_eq!(entry(&dir, "webhooks")["health"]["state"], "available");
    assert_eq!(entry(&dir, "inbound")["health"]["key"], "inbound");

    // Setting things up changes their health.
    let (s, _) = a.send(Some(&a.owner), "POST", "/api/inbound-tokens", Some(json!({"team": "SEC", "label": "Secret intake"}))).await;
    assert_eq!(s, StatusCode::CREATED);
    a.store
        .with_conn(|c| {
            c.execute_batch(
                "INSERT INTO github_installations (id, installation_id, account_login, account_type, repository_selection, repositories, created_at, updated_at)
                   VALUES ('gi1', 1, 'acme', 'Organization', 'all', '[]', '2027-01-01', '2027-01-01');
                 INSERT INTO webhooks (id, url, secret, resource_types, created_at, updated_at) VALUES ('w1', 'https://hooks.acme.test/secret-path', 'x', '[]', '2027-01-01', '2027-01-01');",
            )
        })
        .unwrap();
    let failed_at = tangent_server::time::format_ts(T0 - 3_600_000);
    a.store
        .with_conn(|c| c.execute("INSERT INTO webhook_failures (id, webhook_id, execution_id, url, http_status, response_or_error, created_at) VALUES ('f1', 'w1', 'e', 'https://hooks.acme.test/secret-path', 500, 'boom', ?1)", [&failed_at]))
        .unwrap();
    let dir = a.directory(&a.mia).await;
    assert_eq!(entry(&dir, "github")["health"], json!({"key": "github", "state": "connected", "detail": "1 installation"}));
    assert_eq!(entry(&dir, "inbound")["health"]["state"], "connected");
    assert_eq!(entry(&dir, "tally")["health"]["state"], "connected", "inbound connectors share the inbound health");
    assert_eq!(entry(&dir, "tally")["health"]["detail"], "Through inbound addresses: 1 address, not used yet");
    assert_eq!(entry(&dir, "inbound")["health"]["detail"], "1 address, not used yet");
    assert_eq!(entry(&dir, "webhooks")["health"]["state"], "attention");
    // A day later the failure no longer counts.
    a.store.set_now(Some(T0 + 24 * 3_600_000));
    assert_eq!(entry(&a.directory(&a.mia).await, "webhooks")["health"]["state"], "connected");

    // Testmo only builds links that open Tangent: no API key makes it "connected".
    let (st, key) = a.send(Some(&a.owner), "POST", "/api/api-keys", Some(json!({"label": "Unrelated script"}))).await;
    assert!(st.is_success(), "{key}");
    let dir = a.directory(&a.mia).await;
    assert_eq!(entry(&dir, "testmo")["health"], json!({"key": "links", "state": "available", "detail": "Nothing to connect: its links open Tangent"}));
    // Listings that register under another name say which (Attio Agents registers as "Attio").
    assert_eq!(entry(&dir, "attio-agents")["clients"], json!({"names": ["Attio"], "redirects": ["https://app.attio.com/oauth/mcp/"]}));
    for id in ["notion-agents", "builder-io", "systemprompt"] {
        assert!(entry(&dir, id)["clients"]["names"].is_array() && entry(&dir, id)["clients"]["redirects"].is_array(), "{id}");
    }

    // Health is counts and states only: no private team, address label, URL or secret.
    let text = a.directory(&a.pia).await.to_string() + &a.directory(&a.mia).await.to_string();
    for leak in ["SEC", "Secret intake", "secret-path", "tangent_in_", "boom", &a.sec] {
        assert!(!text.contains(leak), "the directory shows {leak}");
    }
    // Guests and strangers get nothing.
    assert_eq!(a.send(Some(&a.gus), "GET", "/api/integrations/directory", None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(None, "GET", "/api/integrations/directory", None).await.0, StatusCode::UNAUTHORIZED);
}

// ---- wave 23 fixes: connector listings and help desks read their own health -------------------

#[tokio::test]
async fn connector_listings_read_their_own_health() {
    let a = app();
    let dir = a.directory(&a.mia).await;
    for (id, dir_row) in [("mixpanel-mcp", "DIR-100"), ("myeline", "DIR-071"), ("segwise", "DIR-081"), ("appdeploy", "DIR-331"), ("paper", "DIR-354")] {
        let e = entry(&dir, id);
        assert_eq!((e["category"].as_str(), e["dir"].as_str(), e["health"]["key"].as_str()), (Some("connectors"), Some(dir_row), Some("connectors")), "{e}");
    }
    assert!(entry(&dir, "paper")["health"]["detail"].as_str().unwrap().contains("MCP connectors are off"));
    assert!(tangent_server::agent::connectors::CATALOG.iter().any(|k| k.0 == "myeline" && k.2 == "https://cortex.myeline.si/mcp"));
    // Paper is in the connector catalog the add picker offers.
    assert!(tangent_server::agent::connectors::CATALOG.iter().any(|k| k.0 == "paper" && k.2.starts_with("https://")));

    // Switched on, added (Mixpanel from the catalog, Paper by its URL) and connected.
    a.store
        .with_conn(|c| -> rusqlite::Result<()> {
            tangent_server::audit::set_setting(c, "mcp_connectors_enabled", Some("1"))?;
            c.execute_batch(&format!(
                "INSERT INTO mcp_connectors (id, name, url, scope, owner_id, catalog_key, created_ms, updated_ms) VALUES ('k-mx', 'Mixpanel', 'https://mcp.mixpanel.com/mcp', 'workspace', '{o}', 'mixpanel', 1, 1);
                 INSERT INTO mcp_connectors (id, name, url, scope, owner_id, created_ms, updated_ms) VALUES ('k-pa', 'Design', 'https://mcp.paper.design', 'personal', '{m}', 1, 1);
                 INSERT INTO mcp_accounts (id, connector_id, user_id, status, created_ms, updated_ms) VALUES ('a1', 'k-mx', '{m}', 'connected', 1, 1), ('a2', 'k-mx', '{o}', 'connected', 1, 1), ('a3', 'k-pa', '{m}', 'expired', 1, 1);",
                o = a.owner,
                m = a.mia
            ))
        })
        .unwrap();
    let dir = a.directory(&a.mia).await;
    assert_eq!(entry(&dir, "mixpanel-mcp")["health"], json!({"key": "connectors", "state": "connected", "detail": "2 connected accounts"}));
    assert_eq!(entry(&dir, "paper")["health"]["state"], "attention");
    assert_eq!(entry(&dir, "segwise")["health"]["detail"], "Not added yet: add it from the connector catalog");
}

#[tokio::test]
async fn a_help_desk_reads_connected_only_when_its_own_app_is_installed() {
    let a = app();
    let now = tangent_server::time::format_ts(T0);
    // Some other app's webhook doesn't make every desk connected.
    a.store
        .with_conn(|c| c.execute("INSERT INTO webhooks (id, url, secret, resource_types, creator_id, created_at, updated_at) VALUES ('w-other', 'https://hooks.other.test/x', 'x', '[]', ?1, ?2, ?2)", [&a.owner, &now]))
        .unwrap();
    let dir = a.directory(&a.mia).await;
    for desk in ["pylon", "dixa", "help-scout", "unthread"] {
        assert_ne!(entry(&dir, desk)["health"]["state"], "connected", "{desk} isn't installed: {}", entry(&dir, desk));
    }
    // Pylon's own app is installed: Pylon reads connected, Dixa still doesn't.
    let actor = a.store.create_user("Pylon", None, "#777").unwrap();
    a.store
        .with_conn(|c| -> rusqlite::Result<()> {
            c.execute("INSERT INTO oauth_apps (client_id, secret_hash, name, redirect_uris, owner_id, created_at, actor_user_id) VALUES ('pylon-app', 'x', 'Pylon', '[]', ?1, ?2, ?3)", [&a.owner, &now, &actor])?;
            c.execute("INSERT INTO app_installs (client_id, actor_user_id, installer_id, scopes, team_ids, created_at, updated_at) VALUES ('pylon-app', ?1, ?2, 'read write', '[]', ?3, ?3)", [&actor, &a.owner, &now])?;
            Ok(())
        })
        .unwrap();
    let dir = a.directory(&a.mia).await;
    assert_eq!(entry(&dir, "pylon")["health"]["state"], "connected", "{}", entry(&dir, "pylon"));
    assert_ne!(entry(&dir, "dixa")["health"]["state"], "connected");
    // Its own webhook failing needs attention; another app's failure doesn't touch it.
    a.store
        .with_conn(|c| -> rusqlite::Result<()> {
            c.execute("INSERT INTO webhooks (id, url, secret, resource_types, creator_id, created_at, updated_at) VALUES ('w-pylon', 'https://hooks.pylon.test/x', 'x', '[]', ?1, ?2, ?2)", [&actor, &now])?;
            c.execute("INSERT INTO webhook_failures (id, webhook_id, execution_id, url, http_status, response_or_error, created_at) VALUES ('f-p', 'w-pylon', 'e', 'https://hooks.pylon.test/x', 500, 'boom', ?1)", [&now])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(entry(&a.directory(&a.mia).await, "pylon")["health"]["state"], "attention");
}

// ---- connector core: credentials -------------------------------------------------------------

#[tokio::test]
async fn connection_credentials_are_encrypted_and_never_leave_the_server() {
    let a = app();
    // Workspace connections need manage_integrations; make that admin-only.
    let (s, _) = a.send(Some(&a.owner), "PUT", "/api/workspace/permissions", Some(json!({"manage_integrations": "admin"}))).await;
    assert_eq!(s, StatusCode::OK);
    let body = json!({"provider": "zendesk", "account": "acme.zendesk.com", "credentials": {"token": "s3cret-token"}});
    assert_eq!(a.send(Some(&a.mia), "POST", "/api/integrations/connections", Some(body.clone())).await.0, StatusCode::FORBIDDEN);
    let (s, row) = a.send(Some(&a.owner), "POST", "/api/integrations/connections", Some(body.clone())).await;
    assert_eq!(s, StatusCode::CREATED, "{row}");
    let id = row["id"].as_str().unwrap().to_string();
    assert_eq!((row["scope"].as_str(), row["has_credentials"].as_bool(), row["status"].as_str()), (Some("workspace"), Some(true), Some("active")));
    assert!(!row.to_string().contains("s3cret"));
    // At rest: ciphertext only. In the connector: the original object.
    let stored: String = a.store.with_conn(|c| c.query_row("SELECT credentials FROM integration_connections WHERE id = ?1", [&id], |r| r.get(0))).unwrap();
    assert!(stored.starts_with("v1:") && !stored.contains("s3cret"));
    assert_eq!(connections::credentials(&a.store, &id).unwrap().unwrap(), json!({"token": "s3cret-token"}));
    // Saving again for the same provider and account replaces the credentials, same row.
    let (_, again) = a.send(Some(&a.owner), "POST", "/api/integrations/connections", Some(json!({"provider": "zendesk", "account": "acme.zendesk.com", "credentials": {"token": "new"}}))).await;
    assert_eq!(again["id"], id.as_str());
    assert_eq!(connections::credentials(&a.store, &id).unwrap().unwrap()["token"], "new");

    // Anyone but a guest links their own account; they see their own plus, if allowed, the workspace's.
    let (s, mine) = a.send(Some(&a.mia), "POST", "/api/integrations/connections", Some(json!({"provider": "discord", "scope": "user", "credentials": {"token": "mia-secret"}}))).await;
    assert_eq!(s, StatusCode::CREATED, "{mine}");
    let (_, list) = a.send(Some(&a.mia), "GET", "/api/integrations/connections", None).await;
    assert_eq!(list["connections"].as_array().unwrap().len(), 1);
    let (_, list) = a.send(Some(&a.owner), "GET", "/api/integrations/connections", None).await;
    assert_eq!(list["connections"].as_array().unwrap().iter().map(|c| c["provider"].as_str().unwrap()).collect::<Vec<_>>(), vec!["zendesk"]);
    assert!(!list.to_string().contains("mia-secret") && !list.to_string().contains("new\""));
    // Nobody removes another person's account, and members can't remove workspace ones.
    let mine = mine["id"].as_str().unwrap().to_string();
    assert_eq!(a.send(Some(&a.pia), "DELETE", &format!("/api/integrations/connections/{mine}"), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(a.send(Some(&a.mia), "DELETE", &format!("/api/integrations/connections/{id}"), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(Some(&a.gus), "GET", "/api/integrations/connections", None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(Some(&a.gus), "POST", "/api/integrations/connections", Some(json!({"provider": "x", "scope": "user", "credentials": {}}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(Some(&a.owner), "POST", "/api/integrations/connections", Some(json!({"provider": "Bad Provider", "credentials": {}}))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(a.send(Some(&a.owner), "POST", "/api/integrations/connections", Some(json!({"provider": "x", "credentials": "plain"}))).await.0, StatusCode::BAD_REQUEST);

    // No read surface carries the table: bootstrap, ops, GraphQL, MCP.
    for user in [&a.owner, &a.mia] {
        let (_, boot) = a.send(Some(user), "GET", "/api/bootstrap", None).await;
        let (_, ops) = a.send(Some(user), "GET", "/api/ops?since=0&limit=5000", None).await;
        let (_, gql) = a.send(Some(user), "POST", "/graphql", Some(json!({"query": "{ attachments { nodes { id } } integrations { nodes { id } } }"}))).await;
        let mcp = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "list_issues", "arguments": {}}});
        let (_, mcp) = a.send(Some(user), "POST", "/mcp", Some(mcp)).await;
        for text in [boot.to_string(), ops.to_string(), gql.to_string(), mcp.to_string()] {
            assert!(!text.contains(&id) && !text.contains(&mine) && !text.contains("v1:") && !text.contains("integration_connections"));
        }
    }
    assert_eq!(a.send(Some(&a.mia), "DELETE", &format!("/api/integrations/connections/{mine}"), None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(a.send(Some(&a.owner), "DELETE", &format!("/api/integrations/connections/{id}"), None).await.0, StatusCode::NO_CONTENT);
}

#[test]
fn credentials_survive_a_restart_with_the_key_file_and_not_without_it() {
    let dir = std::env::temp_dir().join(format!("tangent-conn-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("work.db");
    let db = db.to_str().unwrap();
    let id = {
        let store = Store::open(db).unwrap();
        let owner = store.create_user("Olga", Some("olga@example.com"), "#111").unwrap();
        let creds = json!({"token": "abc"});
        connections::save(&store, &connections::NewConnection { provider: "front", user_id: None, account: None, credentials: &creds, created_by: &owner }).unwrap()
    };
    let key = dir.join("work.key");
    assert!(key.exists(), "the key file sits next to the database");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&key).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let store = Store::open(db).unwrap();
    assert_eq!(connections::credentials(&store, &id).unwrap().unwrap(), json!({"token": "abc"}));
    drop(store);
    // A copied database without its key file cannot read them.
    std::fs::remove_file(&key).unwrap();
    let store = Store::open(db).unwrap();
    assert!(connections::credentials(&store, &id).is_err());
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- connector core: the outbound client -----------------------------------------------------

/// A local service answering `codes` in turn (then 200), counting calls.
async fn mock(codes: Vec<u16>) -> (String, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let app = Router::new().route(
        "/api",
        axum::routing::post(move || {
            let c = c.clone();
            let codes = codes.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                let code = codes.get(n).copied().unwrap_or(200);
                (StatusCode::from_u16(code).unwrap(), format!("answer {n}"))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/api"), calls)
}

#[tokio::test]
async fn outbound_calls_retry_with_backoff_and_record_connection_health() {
    let a = app();
    let creds = json!({"token": "t"});
    let conn = connections::save(&a.store, &connections::NewConnection { provider: "github", user_id: None, account: Some("acme"), credentials: &creds, created_by: &a.owner }).unwrap();
    let client = reqwest::Client::new();
    let delays = [Duration::from_millis(10), Duration::from_millis(10), Duration::from_millis(10)];
    let row = |a: &App| a.store.with_conn(|c| connections::public_row(c, &conn)).unwrap().unwrap();

    // 503, 429, then 200: three calls, and the connection is healthy.
    let (url, calls) = mock(vec![503, 429]).await;
    let res = outbound::send(&a.store, Some(&conn), &delays, || client.post(&url)).await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(row(&a)["status"], "active");
    assert_eq!(row(&a)["last_success_at"], tangent_server::time::format_ts(T0));

    // 401 is final at once: one call, the connection needs attention, and the directory says so.
    a.store.set_now(Some(T0 + 60_000));
    let (url, calls) = mock(vec![401]).await;
    let err = outbound::send(&a.store, Some(&conn), &delays, || client.post(&url)).await.unwrap_err();
    assert_eq!((err.status, err.attempts, calls.load(Ordering::SeqCst)), (Some(401), 1, 1));
    let r = row(&a);
    assert_eq!(r["status"], "error");
    assert!(r["last_error"].as_str().unwrap().contains("HTTP 401"), "{r}");
    assert_eq!(r["last_error_at"], tangent_server::time::format_ts(T0 + 60_000));
    let dir = a.directory(&a.mia).await;
    let gh = &entry(&dir, "github")["health"];
    assert_eq!(gh["state"], "attention");
    assert!(gh["detail"].as_str().unwrap().contains("HTTP 401"), "{gh}");
    // The error is the other service's own text: only people who manage integrations read it.
    let (s, _) = a.send(Some(&a.owner), "PUT", "/api/workspace/permissions", Some(json!({"manage_integrations": "admin"}))).await;
    assert_eq!(s, StatusCode::OK);
    let gh = entry(&a.directory(&a.mia).await, "github")["health"].clone();
    assert_eq!(gh, json!({"key": "github", "state": "attention", "detail": "A connection is failing"}));
    let gh = entry(&a.directory(&a.owner).await, "github")["health"].clone();
    assert!(gh["detail"].as_str().unwrap().contains("HTTP 401"), "{gh}");

    // A server that stays down: every delay is used, then it gives up.
    let (url, calls) = mock(vec![500, 500, 500, 500, 500]).await;
    let err = outbound::send(&a.store, Some(&conn), &delays, || client.post(&url)).await.unwrap_err();
    assert_eq!((err.status, err.attempts, calls.load(Ordering::SeqCst)), (Some(500), 4, 4));
    // Nothing listening: network errors retry too.
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let err = outbound::send(&a.store, None, &delays[..1], || client.post(format!("http://{closed}/api"))).await.unwrap_err();
    assert_eq!((err.status, err.attempts), (None, 2));

    // Recovery clears the error.
    let (url, _) = mock(vec![]).await;
    outbound::send(&a.store, Some(&conn), &delays, || client.post(&url)).await.unwrap();
    assert_eq!(row(&a)["status"], "active");
    assert_eq!(entry(&a.directory(&a.mia).await, "github")["health"]["state"], "connected");
}

// ---- clean room ----------------------------------------------------------------------------

/// Another product's brand colour, `#5e6ad2` in any letter case, is in no shipped page or stylesheet:
/// nothing under `integrations/` (the Figma plugin, Zapier, Airbyte) and no HTML or CSS in
/// `server/src` (files, and page or style text inside Rust sources). Tangent's accent is
/// `#6e79d6`.
#[test]
fn borrowed_brand_colour_is_not_in_shipped_pages() {
    const BRAND: &str = "5e6ad2";
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            if p.is_dir() {
                if !matches!(name.as_str(), "node_modules" | "dist" | "target" | ".git") {
                    walk(&p, out);
                }
            } else {
                out.push(p);
            }
        }
    }
    let css_context = |line: &str| {
        let l = line.to_ascii_lowercase();
        ["background", "color:", "border", "fill:", "stroke:", "fill=\"", "stroke=\"", "var(--", "<style", "style=\""].iter().any(|k| l.contains(k))
    };
    let mut found = vec![];
    let mut files = vec![];
    walk(&root().join("integrations"), &mut files);
    for f in &files {
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        for (n, line) in text.lines().enumerate() {
            if line.to_ascii_lowercase().contains(BRAND) {
                found.push(format!("{}:{}: {}", f.display(), n + 1, line.trim()));
            }
        }
    }
    let mut files = vec![];
    walk(&root().join("server/src"), &mut files);
    for f in &files {
        let ext = f.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        for (n, line) in text.lines().enumerate() {
            // Any shipped server source counts, not only pages: a default colour stored in the
            // database (a status, the system user, a palette) reaches every client.
            let shipped = matches!(ext.as_str(), "html" | "css" | "svg" | "rs") || css_context(line);
            if shipped && line.to_ascii_lowercase().contains(BRAND) {
                found.push(format!("{}:{}: {}", f.display(), n + 1, line.trim()));
            }
        }
    }
    // The apps: every Swift source that ships (tests may name the colour to assert its absence).
    for dir in ["apple/Shared", "apple/macOS", "apple/iOS", "apple/TangentKit/Sources"] {
        let mut files = vec![];
        walk(&root().join(dir), &mut files);
        for f in &files {
            if f.extension().map_or(true, |e| e != "swift") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(f) else { continue };
            for (n, line) in text.lines().enumerate() {
                if line.to_ascii_lowercase().contains(BRAND) {
                    found.push(format!("{}:{}: {}", f.display(), n + 1, line.trim()));
                }
            }
        }
    }
    assert!(found.is_empty(), "borrowed brand colour in shipped code:\n{}", found.join("\n"));
}

#[tokio::test]
async fn allquiet_address_has_its_own_health_and_keeps_credentials_private() {
    let a = app();
    let create = |config| a.send(Some(&a.owner), "POST", "/api/inbound-tokens", Some(config));
    let key = "fixture-api-key";
    let mut config = json!({"team":"TNG", "label":"All Quiet", "allquiet":{"region":"us", "api_key":key}});
    assert_eq!(create(config.clone()).await.0, StatusCode::BAD_REQUEST);
    config["signing_secret"] = json!(key);
    assert_eq!(create(config.clone()).await.0, StatusCode::BAD_REQUEST);
    config["signing_secret"] = json!("fixture-webhook-secret");
    config["allquiet"]["region"] = json!("https://example.org");
    assert_eq!(create(config.clone()).await.0, StatusCode::BAD_REQUEST);
    config["allquiet"]["region"] = json!("us");
    let (status, created) = create(config).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap();
    let sealed: String = a.store.with_conn(|c| c.query_row("SELECT allquiet_key FROM inbound_token_settings WHERE token_id=?1", [id], |r| r.get(0))).unwrap();
    assert!(!sealed.contains(key));
    let dir = a.directory(&a.owner).await;
    assert_eq!(entry(&dir, "allquiet")["health"]["state"], "connected");
    assert_eq!(entry(&dir, "inbound")["health"]["state"], "available");
    assert_eq!(entry(&dir, "tally")["health"]["state"], "available");
    let (status, listed) = a.send(Some(&a.owner), "GET", "/api/inbound-tokens", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["tokens"][0]["allquiet_region"], "us");
    for body in [&created, &listed, &dir] {
        let text = body.to_string();
        assert!(!text.contains(key) && !text.contains(&sealed) && !text.contains("fixture-webhook-secret"));
    }
    let (status, _) = a.send(Some(&a.owner), "DELETE", &format!("/api/inbound-tokens/{id}"), None).await;
    assert!(status.is_success());
    assert_eq!(entry(&a.directory(&a.owner).await, "allquiet")["health"]["state"], "available");
}

#[tokio::test]
async fn betterstack_reports_only_its_own_webhook_addresses() {
    let a = app();
    let create = |label| a.send(Some(&a.owner), "POST", "/api/inbound-tokens", Some(json!({
        "team":"TNG", "label":label, "signing_secret":"secret-for-testing"
    })));
    assert!(create("Better Stacked").await.0.is_success());
    assert_eq!(entry(&a.directory(&a.owner).await, "betterstack")["health"]["state"], "available");
    let (status, token) = create("Better Stack").await;
    assert!(status.is_success(), "{token}");
    let dir = a.directory(&a.owner).await;
    let row = entry(&dir, "betterstack");
    assert_eq!(row["dir"], "DIR-329");
    assert_eq!(row["health"]["state"], "connected");
    assert!(!row.to_string().contains("secret-for-testing"));
    let id = token["id"].as_str().unwrap();
    assert!(a.send(Some(&a.owner), "DELETE", &format!("/api/inbound-tokens/{id}"), None).await.0.is_success());
    assert_eq!(entry(&a.directory(&a.owner).await, "betterstack")["health"]["state"], "available");
}
