//! Airbyte export (INT-80): the open-source Airbyte source in `integrations/airbyte/` (a
//! declarative manifest over the GraphQL API) is run stream by stream against
//! a test server, with the read-only key an owner gets from Settings › Integrations › Airbyte.
//!
//! The runner below interprets the parts of Airbyte's declarative format the manifest uses:
//! `HttpRequester` (POST, `ApiKeyAuthenticator` in a header, `request_body_json`),
//! `DpathExtractor` (with `*`), `DefaultPaginator` + `CursorPagination`, `CheckStream`, the
//! `DefaultErrorHandler` filters, `InlineSchemaLoader`, and the Jinja expressions the manifest
//! writes. It refuses anything else, so the manifest cannot drift into constructs this test
//! doesn't run. The Airbyte CDK itself is not run here (see docs/integrations/data-export.md).

use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, auth, router_with, seed};

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn manifest() -> Value {
    let path = format!("{}/../integrations/airbyte/manifest.yaml", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap();
    let json: String = text.lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>().join("\n");
    serde_json::from_str(&json).expect("manifest.yaml is JSON (valid YAML)")
}

// ---- the declarative runner -------------------------------------------------------------------

struct Ctx<'a> {
    config: &'a Value,
    next_page_token: Option<&'a Value>,
    response: Option<&'a Value>,
}

/// One Jinja expression, of the forms the manifest uses.
fn eval(expr: &str, cx: &Ctx) -> Value {
    let e = expr.trim();
    if let Some(rest) = e.strip_prefix("not ") {
        return json!(!truthy(&eval(rest, cx)));
    }
    if e == "next_page_token['next_page_token'] if next_page_token else None" {
        return cx.next_page_token.and_then(|t| t.get("next_page_token")).cloned().unwrap_or(Value::Null);
    }
    if e == "'errors' in response and response['errors'][0]['extensions']['code'] == 'AUTHENTICATION_ERROR'" {
        return json!(cx.response.is_some_and(|r| r["errors"][0]["extensions"]["code"] == "AUTHENTICATION_ERROR"));
    }
    if e == "'errors' in response" {
        return json!(cx.response.is_some_and(|r| r.get("errors").is_some()));
    }
    if let Some(inner) = e.strip_prefix("config.get(").and_then(|r| r.strip_suffix(')')) {
        let (key, default) = inner.split_once(',').unwrap();
        let key = key.trim().trim_matches('\'');
        return cx.config.get(key).cloned().unwrap_or_else(|| serde_json::from_str(default.trim()).unwrap());
    }
    let (base, mut rest) = if let Some(r) = e.strip_prefix("config") {
        (cx.config, r)
    } else if let Some(r) = e.strip_prefix("response") {
        (cx.response.expect("response in scope"), r)
    } else {
        panic!("the runner doesn't know the expression `{e}`")
    };
    let mut v = base.clone();
    while let Some(r) = rest.strip_prefix("['") {
        let (key, after) = r.split_once("']").unwrap();
        v = v.get(key).cloned().unwrap_or(Value::Null);
        rest = after;
    }
    match rest {
        "" => v,
        ".rstrip('/')" => json!(v.as_str().unwrap().trim_end_matches('/')),
        other => panic!("the runner doesn't know `{other}` in `{e}`"),
    }
}

fn truthy(v: &Value) -> bool {
    !matches!(v, Value::Null | Value::Bool(false)) && v != &json!("") && v != &json!(0)
}

/// A template string: a whole `{{ … }}` is evaluated (Airbyte's literal evaluation keeps its
/// type); anything else stays text.
fn render(s: &str, cx: &Ctx) -> Value {
    match s.trim().strip_prefix("{{").and_then(|r| r.strip_suffix("}}")) {
        Some(expr) => eval(expr, cx),
        None => {
            assert!(!s.contains("{{"), "only whole-string templates are used: {s}");
            json!(s)
        }
    }
}

fn render_nested(v: &Value, cx: &Ctx) -> Value {
    match v {
        Value::String(s) => render(s, cx),
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), render_nested(x, cx))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(|x| render_nested(x, cx)).collect()),
        other => other.clone(),
    }
}

/// `DpathExtractor`: follow `path`, `*` fanning out over arrays (and object values).
fn extract(v: &Value, path: &[Value]) -> Vec<Value> {
    let Some((head, rest)) = path.split_first() else {
        return match v {
            Value::Array(a) => a.clone(),
            Value::Null => vec![],
            other => vec![other.clone()],
        };
    };
    match head.as_str().unwrap() {
        "*" => match v {
            Value::Array(a) => a.iter().flat_map(|x| extract(x, rest)).collect(),
            Value::Object(o) => o.values().flat_map(|x| extract(x, rest)).collect(),
            _ => vec![],
        },
        key => extract(v.get(key).unwrap_or(&Value::Null), rest),
    }
}

fn known(obj: &Value, keys: &[&str], what: &str) {
    for k in obj.as_object().unwrap().keys() {
        assert!(keys.contains(&k.as_str()), "the runner doesn't run `{k}` in {what}");
    }
}

/// Read one stream: `(records, requests made)`, or the error Airbyte would fail the sync with.
async fn read(http: &reqwest::Client, stream: &Value, config: &Value) -> Result<(Vec<Value>, usize), String> {
    known(stream, &["type", "name", "primary_key", "retriever", "schema_loader"], "a stream");
    let r = &stream["retriever"];
    known(r, &["type", "requester", "record_selector", "paginator"], "a retriever");
    assert_eq!(r["type"], "SimpleRetriever");
    let q = &r["requester"];
    known(q, &["type", "url_base", "path", "http_method", "authenticator", "request_headers", "request_body_json", "error_handler"], "a requester");
    assert_eq!(q["type"], "HttpRequester");
    assert_eq!(q["http_method"], "POST");
    assert_eq!(q["authenticator"]["type"], "ApiKeyAuthenticator");
    assert_eq!(q["authenticator"]["inject_into"]["inject_into"], "header");
    assert_eq!(r["record_selector"]["extractor"]["type"], "DpathExtractor");
    if !r["paginator"].is_null() {
        assert_eq!(r["paginator"]["type"], "DefaultPaginator");
        assert_eq!(r["paginator"]["pagination_strategy"]["type"], "CursorPagination");
        known(&r["paginator"], &["type", "pagination_strategy"], "a paginator");
    }
    let mut out = Vec::new();
    let mut token: Option<Value> = None;
    let mut requests = 0;
    loop {
        let cx = Ctx { config, next_page_token: token.as_ref(), response: None };
        let url = format!("{}{}", render(q["url_base"].as_str().unwrap(), &cx).as_str().unwrap(), q["path"].as_str().unwrap());
        let auth = render(q["authenticator"]["api_token"].as_str().unwrap(), &cx);
        let body = render_nested(&q["request_body_json"], &cx);
        let mut req = http.post(&url).header(q["authenticator"]["inject_into"]["field_name"].as_str().unwrap(), auth.as_str().unwrap()).body(body.to_string());
        for (k, v) in q["request_headers"].as_object().unwrap() {
            req = req.header(k, v.as_str().unwrap());
        }
        let res = req.send().await.unwrap();
        requests += 1;
        let status = res.status().as_u16();
        let resp: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap_or(Value::Null);
        let rcx = Ctx { config, next_page_token: token.as_ref(), response: Some(&resp) };
        for f in q["error_handler"]["response_filters"].as_array().unwrap() {
            let by_code = f["http_codes"].as_array().is_some_and(|c| c.contains(&json!(status)));
            let by_pred = f["predicate"].as_str().is_some_and(|p| truthy(&render(p, &rcx)));
            if (by_code || by_pred) && f["action"] == "FAIL" {
                return Err(format!("{} ({status}: {resp})", f["error_message"].as_str().unwrap()));
            }
        }
        if status >= 400 {
            return Err(format!("HTTP {status}"));
        }
        out.extend(extract(&resp, r["record_selector"]["extractor"]["field_path"].as_array().unwrap()));
        if r["paginator"].is_null() {
            break;
        }
        let ps = &r["paginator"]["pagination_strategy"];
        if truthy(&render(ps["stop_condition"].as_str().unwrap(), &rcx)) {
            break;
        }
        token = Some(json!({"next_page_token": render(ps["cursor_value"].as_str().unwrap(), &rcx)}));
        assert!(requests < 100, "pagination ends");
    }
    Ok((out, requests))
}

// ---- the server -----------------------------------------------------------------------------

struct App {
    base: String,
    store: Arc<Store>,
    http: reqwest::Client,
    olga_tok: String,
    adam_tok: String,
    mia_tok: String,
}

impl App {
    async fn req(&self, method: &str, path: &str, token: &str) -> (u16, Value) {
        let res = self.http.request(method.parse().unwrap(), format!("{}{path}", self.base)).bearer_auth(token).send().await.unwrap();
        let s = res.status().as_u16();
        (s, serde_json::from_str(&res.text().await.unwrap()).unwrap_or(Value::Null))
    }
}

async fn start() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(1_900_000_000_000));
    let olga = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &olga, "owner").unwrap();
    let adam = store.create_user("Adam Admin", Some("adam@example.com"), "#222").unwrap();
    auth::set_role(&store, &adam, "admin").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#333").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let (tng, states) = seed::create_team(&store, &olga, "TNG", "Tangent", "#000").unwrap();
    let started = states.iter().find(|(n, _)| n == "In Progress").map(|(_, id)| id.clone()).unwrap();
    let (bug, project, cycle, i1, i2, i3) = (uid(), uid(), uid(), uid(), uid(), uid());
    store
        .mutate(
            &olga,
            None,
            &[
                m("labels", &bug, "create", json!({"team_id": tng, "name": "Bug"})),
                m("projects", &project, "create", json!({"name": "Sync engine", "team_ids": [tng], "lead_id": olga})),
                m("milestones", &uid(), "create", json!({"project_id": project, "name": "Beta"})),
                m("project_links", &uid(), "create", json!({"project_id": project, "label": "Spec", "url": "https://docs.example.com/spec"})),
                m("project_updates", &uid(), "create", json!({"project_id": project, "health": "on_track", "body": "Going well"})),
                m("cycles", &cycle, "create", json!({"team_id": tng, "starts_at": "2030-01-01", "ends_at": "2030-01-14"})),
                m("issues", &i1, "create", json!({"team_id": tng, "title": "Crash on launch", "label_ids": [bug], "project_id": project, "cycle_id": cycle})),
                m("issues", &i2, "create", json!({"team_id": tng, "title": "Slow search"})),
                m("issues", &i3, "create", json!({"team_id": tng, "title": "Dark mode"})),
                m("issue_relations", &uid(), "create", json!({"issue_id": i1, "related_issue_id": i2, "type": "blocks"})),
                m("comments", &uid(), "create", json!({"issue_id": i1, "body": "Seen on 27.1"})),
                m("attachments", &uid(), "create", json!({"issue_id": i1, "kind": "link", "title": "Crash log", "url": "https://logs.example.com/1"})),
                m("documents", &uid(), "create", json!({"title": "Release plan", "body": "# Plan\nShip it.", "project_id": project})),
            ],
        )
        .unwrap();
    store.set_now(Some(1_900_000_000_000 + 3_600_000)); // past the creation grace window
    store.mutate(&olga, None, &[m("issues", &i1, "update", json!({"state_id": started, "priority": 2}))]).unwrap();
    store.set_now(None);
    let olga_tok = store.create_token(&olga, "native").unwrap();
    let adam_tok = store.create_token(&adam, "native").unwrap();
    let mia_tok = store.create_token(&mia, "native").unwrap();
    let store = Arc::new(store);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = router_with(store.clone(), Config::new(base.clone()));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let a = App { base, store, http: reqwest::Client::new(), olga_tok, adam_tok, mia_tok };
    // Initiatives are a workspace switch.
    let res = a.http.put(format!("{}/api/workspace/initiatives", a.base)).bearer_auth(&a.olga_tok).header("content-type", "application/json").body(r#"{"enabled":true}"#).send().await.unwrap();
    assert_eq!(res.status(), 200);
    a.store.mutate(&olga, None, &[m("initiatives", &uid(), "create", json!({"name": "Faster everything", "owner_id": olga}))]).unwrap();
    a
}

#[tokio::test]
async fn int_80_the_airbyte_source_reads_every_stream_with_the_owner_issued_key() {
    let a = start().await;
    let man = manifest();
    assert_eq!(man["type"], "DeclarativeSource");
    let spec = &man["spec"]["connection_specification"];
    assert_eq!(spec["required"], json!(["base_url", "api_key"]));
    assert_eq!(spec["properties"]["api_key"]["airbyte_secret"], true);

    // Only an owner turns it on; admins see the state.
    assert_eq!(a.req("POST", "/api/integrations/airbyte", &a.adam_tok).await.0, 403);
    assert_eq!(a.req("POST", "/api/integrations/airbyte", &a.mia_tok).await.0, 403);
    let (s, st) = a.req("GET", "/api/integrations/airbyte", &a.adam_tok).await;
    assert_eq!(s, 200);
    assert_eq!(st["enabled"], false);
    let (s, on) = a.req("POST", "/api/integrations/airbyte", &a.olga_tok).await;
    assert_eq!(s, 201, "{on}");
    let key = on["apiKey"].as_str().unwrap().to_string();
    assert_eq!(on["enabled"], true);
    assert_eq!(on["graphqlUrl"], format!("{}/graphql", a.base));
    let (_, st) = a.req("GET", "/api/integrations/airbyte", &a.olga_tok).await;
    assert!(st.get("apiKey").is_none() && !st.to_string().contains(&key), "the key is shown once");
    assert_eq!(st["key"]["userName"], "Olga Owner");

    // page_size 2 makes every stream with more than two rows page.
    let config = json!({"base_url": format!("{}/", a.base), "api_key": key, "page_size": 2});
    let check = man["check"]["stream_names"][0].as_str().unwrap();
    let streams = man["streams"].as_array().unwrap();
    let by_name = |n: &str| streams.iter().find(|s| s["name"] == n).unwrap().clone();
    read(&a.http, &by_name(check), &config).await.expect("check passes");

    let mut counts = std::collections::BTreeMap::new();
    for stream in streams {
        let name = stream["name"].as_str().unwrap();
        let (records, requests) = read(&a.http, stream, &config).await.unwrap_or_else(|e| panic!("{name}: {e}"));
        // Every record carries exactly the schema's fields and an id.
        let props: Vec<String> = stream["schema_loader"]["schema"]["properties"].as_object().unwrap().keys().cloned().collect();
        for r in &records {
            let keys: Vec<String> = r.as_object().unwrap_or_else(|| panic!("{name}: {r}")).keys().cloned().collect();
            assert_eq!(keys.iter().collect::<std::collections::BTreeSet<_>>(), props.iter().collect(), "{name}: {r}");
            assert!(r["id"].as_str().is_some_and(|i| !i.is_empty()), "{name}: {r}");
        }
        if records.len() > 2 && stream["retriever"]["paginator"].is_object() && name != "issue_history" && name != "project_links" {
            assert!(requests >= 2, "{name} paged ({requests} requests)");
        }
        counts.insert(name.to_string(), records.len());
    }
    let expect = |n: &str| counts[n];
    assert_eq!(expect("organization"), 1);
    assert_eq!(expect("teams"), 1);
    assert_eq!(expect("team_keys"), 1);
    assert_eq!(expect("users"), 3);
    assert_eq!(expect("issues"), 3);
    assert!(expect("issue_history") >= 1, "the state and priority change");
    assert_eq!(expect("issue_labels"), 1);
    assert_eq!(expect("issue_relations"), 1);
    assert!(expect("workflow_states") >= 5);
    assert_eq!(expect("cycles"), 1);
    assert_eq!(expect("comments"), 1);
    assert_eq!(expect("attachments"), 1);
    assert_eq!(expect("projects"), 1);
    assert_eq!(expect("project_milestones"), 1);
    assert_eq!(expect("project_updates"), 1);
    assert_eq!(expect("project_links"), 1);
    assert_eq!(expect("initiatives"), 1);
    assert_eq!(expect("documents"), 1);
    assert_eq!(expect("document_content"), 1);
    assert!(expect("audit_entries") >= 1, "the audit log, including the export being turned on");
    assert!(counts.len() >= 21, "{counts:?}");

    // Spot values.
    let (issues, _) = read(&a.http, &by_name("issues"), &config).await.unwrap();
    let crash = issues.iter().find(|i| i["title"] == "Crash on launch").unwrap();
    assert_eq!(crash["identifier"], "TNG-1");
    assert_eq!(crash["priority"], 2);
    assert!(crash["project"]["id"].is_string() && crash["cycle"]["id"].is_string());
    let (history, _) = read(&a.http, &by_name("issue_history"), &config).await.unwrap();
    assert!(history.iter().any(|h| h["toPriority"] == 2 && h["issue"]["id"] == crash["id"]), "{history:?}");
    let (content, _) = read(&a.http, &by_name("document_content"), &config).await.unwrap();
    assert!(content[0]["content"].as_str().unwrap().contains("Ship it."));
    let (audit, _) = read(&a.http, &by_name("audit_entries"), &config).await.unwrap();
    assert!(audit.iter().any(|e| e["type"] == "integration.airbyte_enabled"));

    // The key reads only: a write is refused.
    let res = a
        .http
        .post(format!("{}/graphql", a.base))
        .header("authorization", &key)
        .header("content-type", "application/json")
        .body(json!({"query": "mutation { issueCreate(input: {title: \"nope\", teamId: \"TNG\"}) { success } }"}).to_string())
        .send()
        .await
        .unwrap();
    let body: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
    assert!(body["errors"].is_array(), "a read key cannot write: {body}");

    // Regenerating replaces the key; turning it off revokes it, and the source says what to do.
    let (_, again) = a.req("POST", "/api/integrations/airbyte", &a.olga_tok).await;
    assert_eq!(again["regenerated"], true);
    let err = read(&a.http, &by_name("organization"), &config).await.expect_err("the old key stops working");
    assert!(err.contains("turn the Airbyte export on again"), "{err}");
    let fresh = json!({"base_url": a.base, "api_key": again["apiKey"]});
    read(&a.http, &by_name("teams"), &fresh).await.expect("the new key reads");
    assert_eq!(a.req("DELETE", "/api/integrations/airbyte", &a.adam_tok).await.0, 403);
    assert_eq!(a.req("DELETE", "/api/integrations/airbyte", &a.olga_tok).await.0, 204);
    assert!(read(&a.http, &by_name("teams"), &fresh).await.is_err());
    let (_, st) = a.req("GET", "/api/integrations/airbyte", &a.olga_tok).await;
    assert_eq!(st["enabled"], false);

    // Members can't read the audit log through GraphQL.
    let mia_key = tangent_server::compat::create_personal_key(&a.store, &a.store.with_conn(|c| c.query_row("SELECT id FROM users WHERE email = 'mia@example.com'", [], |r| r.get::<_, String>(0))).unwrap(), "x").unwrap();
    let err = read(&a.http, &by_name("audit_entries"), &json!({"base_url": a.base, "api_key": mia_key})).await.expect_err("admins only");
    assert!(err.contains("error"), "{err}");

    let kinds: Vec<String> = a.store.with_conn(|c| {
        c.prepare("SELECT type FROM audit_events WHERE type LIKE 'integration.airbyte%' ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    });
    assert_eq!(kinds, vec!["integration.airbyte_enabled", "integration.airbyte_enabled", "integration.airbyte_disabled"]);
}
