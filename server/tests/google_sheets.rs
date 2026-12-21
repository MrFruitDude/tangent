//! Google Sheets export (INT-67, INT-68, INT-69, `google_sheets.rs`), against a local mock of
//! Google's OAuth token endpoint and the Sheets API. No Google account is contacted.
//!
//! - INT-67: connecting creates "Tangent Issues" and writes every public-team issue (never a
//!   private team's) with the sheet's columns; the hourly job rewrites it only when the
//!   workspace changed, an hour after the last update.
//! - INT-68: the projects and initiatives switches add a spreadsheet each; projects only when
//!   linked to a public team.
//! - INT-69: admins update at once (`POST …/sync`), whether or not anything changed; members
//!   cannot.

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use base64::Engine;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, auth, google_sheets, router_with, seed};

const T0: i64 = 1_900_000_000_000;
const HOUR: i64 = 3_600_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// What the mock saw, and how it should answer.
#[derive(Clone, Default)]
struct Google {
    /// `(path, bearer, body)`, in order.
    calls: Arc<Mutex<Vec<(String, Option<String>, Value)>>>,
    /// Spreadsheet id → its first sheet's values (as written).
    sheets: Arc<Mutex<Vec<(String, String, Value)>>>,
    /// Spreadsheets "deleted in Drive": writes answer 404.
    gone: Arc<Mutex<Vec<String>>>,
    /// The token endpoint refuses (a revoked grant).
    revoked: Arc<Mutex<bool>>,
    next_token: Arc<Mutex<u32>>,
}

impl Google {
    fn values(&self, title: &str) -> Value {
        self.sheets.lock().unwrap().iter().rev().find(|s| s.1 == title).map(|s| s.2.clone()).unwrap_or(Value::Null)
    }
    fn paths(&self) -> Vec<String> {
        self.calls.lock().unwrap().iter().map(|c| c.0.clone()).collect()
    }
}

async fn mock(State(g): State<Google>, uri: Uri, headers: HeaderMap, body: axum::body::Bytes) -> axum::response::Response {
    let path = uri.path().to_string();
    let bearer = headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).map(str::to_string);
    let parsed: Value = if path == "/token" {
        json!(serde_urlencoded::from_bytes::<Vec<(String, String)>>(&body).unwrap().into_iter().collect::<std::collections::BTreeMap<_, _>>())
    } else {
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    };
    g.calls.lock().unwrap().push((path.clone(), bearer.clone(), parsed.clone()));
    if path == "/token" {
        if *g.revoked.lock().unwrap() {
            return (StatusCode::BAD_REQUEST, "SECRET-LEAK: invalid_grant for ada@example.com").into_response();
        }
        assert_eq!(parsed["client_id"], "gclient");
        assert_eq!(parsed["client_secret"], "gsecret");
        let mut n = g.next_token.lock().unwrap();
        *n += 1;
        let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"email":"ada@example.com","sub":"1"}"#);
        return axum::Json(match parsed["grant_type"].as_str() {
            Some("authorization_code") => {
                assert_eq!(parsed["code"], "the-code");
                json!({"access_token": format!("at-{n}"), "refresh_token": "rt-1", "expires_in": 3599, "scope": google_sheets::SCOPES, "id_token": format!("h.{claims}.s")})
            }
            Some("refresh_token") => {
                assert_eq!(parsed["refresh_token"], "rt-1");
                json!({"access_token": format!("at-{n}"), "expires_in": 3599})
            }
            other => panic!("grant {other:?}"),
        })
        .into_response();
    }
    if bearer.is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if path == "/v4/spreadsheets" {
        let id = format!("sheet-{}", g.sheets.lock().unwrap().len() + 1);
        let title = parsed["properties"]["title"].as_str().unwrap().to_string();
        g.sheets.lock().unwrap().push((id.clone(), title, Value::Null));
        return axum::Json(json!({"spreadsheetId": id, "spreadsheetUrl": format!("https://docs.google.com/spreadsheets/d/{id}/edit")})).into_response();
    }
    let rest = path.strip_prefix("/v4/spreadsheets/").unwrap();
    let (id, op) = rest.split_once("/values:").unwrap();
    if g.gone.lock().unwrap().iter().any(|x| x == id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut sheets = g.sheets.lock().unwrap();
    let sheet = sheets.iter_mut().find(|s| s.0 == id).expect("a spreadsheet Tangent created");
    match op {
        "batchClear" => sheet.2 = json!([]),
        "batchUpdate" => {
            assert_eq!(parsed["valueInputOption"], "RAW", "cells are never run as formulas");
            assert_eq!(parsed["data"][0]["range"], "A1");
            sheet.2 = parsed["data"][0]["values"].clone();
        }
        other => panic!("op {other}"),
    }
    axum::Json(json!({})).into_response()
}

struct App {
    base: String,
    store: Arc<Store>,
    google: Google,
    http: reqwest::Client,
    ada: String,
    mia_tok: String,
    tok: String,
    tng: String,
    sec: String,
    gbase: String,
}

impl App {
    async fn req(&self, method: &str, path: &str, token: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(method.parse().unwrap(), format!("{}{path}", self.base)).bearer_auth(token);
        if let Some(b) = body {
            r = r.header("content-type", "application/json").body(b.to_string());
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let text = res.text().await.unwrap();
        (s, serde_json::from_str(&text).unwrap_or(json!(text)))
    }
    fn issue(&self, team: &str, title: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.store.mutate(&self.ada, None, &[m("issues", &id, "create", json!({"team_id": team, "title": title}))]).unwrap();
        id
    }
}

async fn start() -> App {
    let google = Google::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gbase = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(mock).with_state(google.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let store = Store::open_memory().unwrap();
    store.set_allow_private_outbound(true);
    store.set_now(Some(T0));
    let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#111").unwrap();
    auth::set_role(&store, &ada, "owner").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#222").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &ada, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &ada, "SEC", "Secret", "#000").unwrap();
    store.mutate(&ada, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    let tok = store.create_token(&ada, "native").unwrap();
    let mia_tok = store.create_token(&mia, "native").unwrap();
    let store = Arc::new(store);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut config = Config::new(base.clone());
    config.google = google_sheets::GoogleConfig {
        client_id: Some("gclient".into()),
        client_secret: Some("gsecret".into()),
        auth_url: format!("{gbase}/auth"),
        token_url: format!("{gbase}/token"),
        sheets_url: gbase.clone(),
    };
    let router = router_with(store.clone(), config);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    App { base, store, google, http: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap(), ada, mia_tok, tok, tng, sec, gbase }
}

/// Go through Google's consent: `connect` gives the page, Google sends the browser back.
async fn connect(a: &App) -> String {
    let (s, out) = a.req("POST", "/api/integrations/google-sheets/connect", &a.tok, None).await;
    assert_eq!(s, 200, "{out}");
    let url = reqwest::Url::parse(out["url"].as_str().unwrap()).unwrap();
    let q: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
    assert!(url.path().ends_with("/auth"));
    assert_eq!(q["client_id"], "gclient");
    assert_eq!(q["scope"], google_sheets::SCOPES, "drive.file: only files Tangent creates");
    assert_eq!(q["access_type"], "offline");
    assert_eq!(q["redirect_uri"], format!("{}/api/integrations/google-sheets/callback", a.base));
    let state = q["state"].clone();
    let page = a.http.get(format!("{}/api/integrations/google-sheets/callback?code=the-code&state={state}", a.base)).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("Google Sheets connected"), "{page}");
    assert!(page.contains("ada@example.com"));
    state
}

fn ids(values: &Value) -> Vec<String> {
    values.as_array().unwrap().iter().skip(1).map(|r| r[0].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn int_67_public_team_issues_go_to_a_sheet_refreshed_hourly_when_something_changed() {
    let a = start().await;
    a.issue(&a.tng, "Crash on launch");
    a.issue(&a.tng, "=HYPERLINK(\"http://evil\")");
    a.issue(&a.sec, "Private security fix");

    // Members can't see or connect it; nothing is connected yet.
    assert_eq!(a.req("GET", "/api/integrations/google-sheets", &a.mia_tok, None).await.0, 403);
    assert_eq!(a.req("POST", "/api/integrations/google-sheets/connect", &a.mia_tok, None).await.0, 403);
    let (_, st) = a.req("GET", "/api/integrations/google-sheets", &a.tok, None).await;
    assert_eq!(st["configured"], true);
    assert_eq!(st["connected"], false);
    assert_eq!(a.req("POST", "/api/integrations/google-sheets/sync", &a.tok, None).await.0, 404);

    let state = connect(&a).await;
    // The state works once.
    let again = a.http.get(format!("{}/api/integrations/google-sheets/callback?code=the-code&state={state}", a.base)).send().await.unwrap().text().await.unwrap();
    assert!(again.contains("expired or was already used"));

    // "Tangent Issues" was created and written: header, then TNG's issues only.
    let v = a.google.values("Tangent Issues");
    let header: Vec<&str> = v[0].as_array().unwrap().iter().map(|c| c.as_str().unwrap()).collect();
    assert_eq!(header, google_sheets::ISSUE_COLUMNS);
    assert_eq!(ids(&v), vec!["TNG-1", "TNG-2"]);
    assert_eq!(v[1][1], "Tangent");
    assert_eq!(v[1][2], "Crash on launch");
    assert_eq!(v[2][2], "=HYPERLINK(\"http://evil\")", "written RAW, so Sheets shows the text");
    assert!(!v.to_string().contains("Private security fix"), "private teams never reach the sheet");
    let created = v[1][header.iter().position(|h| *h == "Created").unwrap()].as_str().unwrap();
    assert!(created.ends_with('Z'), "times are UTC: {created}");
    let calls = a.google.calls.lock().unwrap().clone();
    assert!(calls.iter().filter(|c| c.0.starts_with("/v4/")).all(|c| c.1.as_deref() == Some("at-1")), "Sheets calls use the access token");
    let create = calls.iter().find(|c| c.0 == "/v4/spreadsheets").unwrap();
    assert_eq!(create.2["sheets"][0]["properties"]["gridProperties"]["frozenRowCount"], 1);

    let (_, st) = a.req("GET", "/api/integrations/google-sheets", &a.tok, None).await;
    assert_eq!(st["connected"], true);
    assert_eq!(st["account"], "ada@example.com");
    assert_eq!(st["sheets"][0]["kind"], "issues");
    assert_eq!(st["sheets"][0]["rows"], 2);
    assert_eq!(st["sheets"][0]["url"], "https://docs.google.com/spreadsheets/d/sheet-1/edit");
    assert!(!st.to_string().contains("rt-1") && !st.to_string().contains("at-1"), "no tokens in the answer");
    assert_eq!(st["next_sync_at"], tangent_server::time::format_ts(T0 + HOUR));

    let cfg = google_sheets::GoogleConfig { token_url: format!("{}/token", a.gbase), sheets_url: a.gbase.clone(), client_id: Some("gclient".into()), client_secret: Some("gsecret".into()), auth_url: String::new() };
    let writes = || a.google.paths().iter().filter(|p| p.ends_with(":batchUpdate")).count();
    assert_eq!(writes(), 1);

    // Within the hour: nothing, even after a change.
    a.store.set_now(Some(T0 + 30 * 60_000));
    a.issue(&a.tng, "Half-hour issue");
    assert!(google_sheets::tick(&a.store, &cfg, &a.base).await.is_none());
    // An hour on, with a change: rewritten (token refreshed: the first expired after 3599 s).
    a.store.set_now(Some(T0 + HOUR + 1000));
    let r = google_sheets::tick(&a.store, &cfg, &a.base).await.expect("due").unwrap();
    assert_eq!(r.sheets, vec![("issues", 3, false)]);
    assert_eq!(ids(&a.google.values("Tangent Issues")), vec!["TNG-1", "TNG-2", "TNG-3"]);
    assert!(a.google.calls.lock().unwrap().iter().any(|c| c.0 == "/token" && c.2["grant_type"] == "refresh_token"));
    assert_eq!(writes(), 2);
    // Another hour with nothing changed: no update.
    a.store.set_now(Some(T0 + 2 * HOUR + 2000));
    assert!(google_sheets::tick(&a.store, &cfg, &a.base).await.is_none(), "nothing changed, nothing written");
    assert_eq!(writes(), 2);
    // A change: due again, and someone's edit in the sheet is overwritten.
    a.google.sheets.lock().unwrap()[0].2 = json!([["edited by hand"]]);
    let first = a.store.with_conn(|c| tangent_server::lookup::issue(c, "TNG-1")).unwrap()["id"].as_str().unwrap().to_string();
    a.store.mutate(&a.ada, None, &[m("issues", &first, "update", json!({"title": "Crash on launch (macOS 27)"}))]).unwrap();
    a.store.set_now(Some(T0 + 3 * HOUR));
    google_sheets::tick(&a.store, &cfg, &a.base).await.expect("due").unwrap();
    let v = a.google.values("Tangent Issues");
    assert_eq!(v[1][2], "Crash on launch (macOS 27)");

    // Deleted in Drive: the next update makes a new spreadsheet.
    a.google.gone.lock().unwrap().push("sheet-1".into());
    let (s, out) = a.req("POST", "/api/integrations/google-sheets/sync", &a.tok, None).await;
    assert_eq!(s, 200, "{out}");
    assert_eq!(out["sync"]["sheets"][0]["created"], true);
    assert_eq!(out["sheets"][0]["spreadsheet_id"], "sheet-2");

    // A revoked grant: by status only, never Google's text; the directory shows attention.
    a.store.set_now(Some(T0 + 5 * HOUR));
    *a.google.revoked.lock().unwrap() = true;
    let (s, out) = a.req("POST", "/api/integrations/google-sheets/sync", &a.tok, None).await;
    assert_eq!(s, 502);
    let msg = out["error"]["message"].as_str().unwrap();
    assert!(msg.contains("connect Google Sheets again"), "{msg}");
    assert!(!out.to_string().contains("SECRET-LEAK"));
    let (_, st) = a.req("GET", "/api/integrations/google-sheets", &a.tok, None).await;
    assert!(st["last_error"].as_str().unwrap().contains("connect Google Sheets again"));
    let (_, dir) = a.req("GET", "/api/integrations/directory", &a.tok, None).await;
    let entry = dir["entries"].as_array().unwrap().iter().find(|e| e["id"] == "google-sheets").unwrap().clone();
    assert_eq!(entry["health"]["state"], "attention", "{entry}");

    // Disconnect: the spreadsheets stay in Drive; Tangent forgets them.
    assert_eq!(a.req("DELETE", "/api/integrations/google-sheets", &a.mia_tok, None).await.0, 403);
    assert_eq!(a.req("DELETE", "/api/integrations/google-sheets", &a.tok, None).await.0, 204);
    let (_, st) = a.req("GET", "/api/integrations/google-sheets", &a.tok, None).await;
    assert_eq!(st["connected"], false);
    assert!(google_sheets::tick(&a.store, &cfg, &a.base).await.is_none());

    let kinds: Vec<String> = a.store.with_conn(|c| {
        c.prepare("SELECT type FROM audit_events WHERE type LIKE 'integration.google_sheets%' ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    });
    assert_eq!(kinds, vec!["integration.google_sheets_connected", "integration.google_sheets_refreshed", "integration.google_sheets_refreshed", "integration.google_sheets_disconnected"]);
}

#[tokio::test]
async fn int_68_projects_and_initiatives_get_their_own_sheets() {
    let a = start().await;
    let (pub_p, priv_p, init) = (uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string());
    assert_eq!(a.req("PUT", "/api/workspace/initiatives", &a.tok, Some(json!({"enabled": true}))).await.0, 200);
    a.store
        .mutate(
            &a.ada,
            None,
            &[
                m("projects", &pub_p, "create", json!({"name": "Sync engine", "team_ids": [a.tng, a.sec], "lead_id": a.ada, "priority": 2, "target_date": "2030-04-01", "target_date_resolution": "quarter"})),
                m("projects", &priv_p, "create", json!({"name": "Pen test", "team_ids": [a.sec]})),
                m("milestones", &uuid::Uuid::new_v4().to_string(), "create", json!({"project_id": pub_p, "name": "Beta"})),
                m("initiatives", &init, "create", json!({"name": "Faster everything", "owner_id": a.ada, "status": "active"})),
                m("initiative_projects", &uuid::Uuid::new_v4().to_string(), "create", json!({"initiative_id": init, "project_id": pub_p})),
            ],
        )
        .unwrap();
    connect(&a).await;
    assert!(a.google.values("Tangent Projects").is_null(), "off until switched on");

    assert_eq!(a.req("PUT", "/api/integrations/google-sheets/settings", &a.mia_tok, Some(json!({"projects": true}))).await.0, 403);
    let (s, st) = a.req("PUT", "/api/integrations/google-sheets/settings", &a.tok, Some(json!({"projects": true, "initiatives": true}))).await;
    assert_eq!(s, 200, "{st}");
    assert_eq!(st["settings"], json!({"projects": true, "initiatives": true}));
    let (s, out) = a.req("POST", "/api/integrations/google-sheets/sync", &a.tok, None).await;
    assert_eq!(s, 200, "{out}");
    assert_eq!(out["sync"]["sheets"], json!([{"kind": "issues", "rows": 0, "created": false}, {"kind": "projects", "rows": 1, "created": true}, {"kind": "initiatives", "rows": 1, "created": true}]));

    let p = a.google.values("Tangent Projects");
    let ph: Vec<&str> = p[0].as_array().unwrap().iter().map(|c| c.as_str().unwrap()).collect();
    assert_eq!(ph, google_sheets::PROJECT_COLUMNS);
    assert_eq!(p.as_array().unwrap().len(), 2, "only the project linked to a public team");
    let col = |h: &str| ph.iter().position(|x| *x == h).unwrap();
    assert_eq!(p[1][col("Name")], "Sync engine");
    assert_eq!(p[1][col("Lead")], "Ada Admin");
    assert_eq!(p[1][col("Priority")], "High");
    assert_eq!(p[1][col("Milestones")], "Beta");
    assert_eq!(p[1][col("Teams")], "Tangent", "the private team is not named");
    assert_eq!(p[1][col("Initiatives")], "Faster everything");
    assert_eq!(p[1][col("Target Date (Start)")], "2030-04-01");
    assert_eq!(p[1][col("Target Date (End)")], "2030-06-30");
    assert!(p[1][col("URL")].as_str().unwrap().starts_with(&format!("{}/project/", a.base)));

    let i = a.google.values("Tangent Initiatives");
    let ih: Vec<&str> = i[0].as_array().unwrap().iter().map(|c| c.as_str().unwrap()).collect();
    assert_eq!(ih, google_sheets::INITIATIVE_COLUMNS);
    let col = |h: &str| ih.iter().position(|x| *x == h).unwrap();
    assert_eq!(i[1][col("Name")], "Faster everything");
    assert_eq!(i[1][col("Owner")], "Ada Admin");
    assert_eq!(i[1][col("Teams")], "Tangent", "the private team is not named");

    let (_, st) = a.req("GET", "/api/integrations/google-sheets", &a.tok, None).await;
    let kinds: Vec<&str> = st["sheets"].as_array().unwrap().iter().map(|s| s["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, vec!["issues", "projects", "initiatives"]);
    // Switching projects off stops its updates; the spreadsheet is remembered, not deleted.
    a.req("PUT", "/api/integrations/google-sheets/settings", &a.tok, Some(json!({"projects": false}))).await;
    let (_, out) = a.req("POST", "/api/integrations/google-sheets/sync", &a.tok, None).await;
    let kinds: Vec<&str> = out["sync"]["sheets"].as_array().unwrap().iter().map(|s| s["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, vec!["issues", "initiatives"]);
    assert_eq!(out["sheets"][1]["enabled"], false);
}

#[tokio::test]
async fn int_69_admins_update_now_even_when_nothing_changed() {
    let a = start().await;
    a.issue(&a.tng, "One");
    connect(&a).await;
    let before = a.google.paths().iter().filter(|p| p.ends_with(":batchUpdate")).count();
    assert_eq!(a.req("POST", "/api/integrations/google-sheets/sync", &a.mia_tok, None).await.0, 403, "members can't");
    let (s, out) = a.req("POST", "/api/integrations/google-sheets/sync", &a.tok, None).await;
    assert_eq!(s, 200, "{out}");
    assert_eq!(out["sync"]["sheets"][0]["rows"], 1);
    assert_eq!(a.google.paths().iter().filter(|p| p.ends_with(":batchUpdate")).count(), before + 1, "written although nothing changed");
    assert!(out["last_sync_at"].is_string());
    // Without the operator's Google client the directory says why.
    let (_, dir) = a.req("GET", "/api/integrations/directory", &a.tok, None).await;
    let entry = dir["entries"].as_array().unwrap().iter().find(|e| e["id"] == "google-sheets").unwrap().clone();
    assert_eq!(entry["health"]["state"], "connected");
}

#[tokio::test]
async fn private_teams_never_reach_the_sheets_through_teams_customers_or_parents() {
    let a = start().await;
    assert_eq!(a.req("PUT", "/api/workspace/initiatives", &a.tok, Some(json!({"enabled": true}))).await.0, 200);
    let (proj, init) = (uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string());
    a.store
        .mutate(
            &a.ada,
            None,
            &[
                m("projects", &proj, "create", json!({"name": "Shared work", "team_ids": [a.tng, a.sec]})),
                m("initiatives", &init, "create", json!({"name": "Shared goal", "owner_id": a.ada, "status": "active"})),
                m("initiative_projects", &uuid::Uuid::new_v4().to_string(), "create", json!({"initiative_id": init, "project_id": proj})),
                m("customer_settings", "customers", "update", json!({"enabled": true})),
                m("customers", "acme", "create", json!({"name": "Acme", "revenue": 5000})),
            ],
        )
        .unwrap();
    // A request on a private-team issue of the project, and a public sub-issue of that private issue.
    let secret = a.issue(&a.sec, "Secret fix");
    a.store.mutate(&a.ada, None, &[m("issues", &secret, "update", json!({"project_id": proj}))]).unwrap();
    a.store.mutate(&a.ada, None, &[m("customer_requests", &uuid::Uuid::new_v4().to_string(), "create", json!({"customer_id": "acme", "issue_id": secret, "body": "Please"}))]).unwrap();
    let child = uuid::Uuid::new_v4().to_string();
    a.store.mutate(&a.ada, None, &[m("issues", &child, "create", json!({"team_id": a.tng, "title": "Public child", "parent_id": secret}))]).unwrap();
    connect(&a).await;
    a.req("PUT", "/api/integrations/google-sheets/settings", &a.tok, Some(json!({"projects": true, "initiatives": true}))).await;
    let (s, out) = a.req("POST", "/api/integrations/google-sheets/sync", &a.tok, None).await;
    assert_eq!(s, 200, "{out}");
    let col = |v: &Value, h: &str| v[0].as_array().unwrap().iter().position(|x| x == h).unwrap();
    let p = a.google.values("Tangent Projects");
    assert_eq!(p[1][col(&p, "Teams")], "Tangent");
    assert_eq!(p[1][col(&p, "Customer Count")], "", "a request on a private-team issue isn't counted");
    assert_eq!(p[1][col(&p, "Customer Revenue")], "");
    let i = a.google.values("Tangent Initiatives");
    assert_eq!(i[1][col(&i, "Teams")], "Tangent");
    let issues = a.google.values("Tangent Issues");
    let row = issues.as_array().unwrap().iter().find(|r| r[col(&issues, "Title")] == "Public child").unwrap().clone();
    assert_eq!(row[col(&issues, "Parent issue")], "", "a private parent is not named");
    assert!(!issues.to_string().contains("SEC-"), "{issues}");
}

/// MEM-07 (wave 28 fix): the Sheets sync copies every public issue into a spreadsheet, so it is
/// a workspace export and owner-only.
#[tokio::test]
async fn mem_07_only_owners_run_the_google_sheets_export() {
    let a = start().await;
    let cal = a.store.create_user("Cal Admin", Some("cal@example.com"), "#333").unwrap();
    auth::set_role(&a.store, &cal, "admin").unwrap();
    let cal_tok = a.store.create_token(&cal, "native").unwrap();
    for (method, path, body) in [
        ("GET", "/api/integrations/google-sheets", None),
        ("POST", "/api/integrations/google-sheets/connect", None),
        ("PUT", "/api/integrations/google-sheets/settings", Some(json!({"include_projects": true}))),
        ("POST", "/api/integrations/google-sheets/sync", None),
        ("DELETE", "/api/integrations/google-sheets", None),
    ] {
        let (s, v) = a.req(method, path, &cal_tok, body).await;
        assert_eq!(s, 403, "admin {method} {path}: {v}");
        assert!(v.to_string().contains("only workspace owners"), "{v}");
    }
    connect(&a).await;
}
